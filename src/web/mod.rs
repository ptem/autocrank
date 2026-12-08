pub mod assets;
pub mod views;

use crate::cook::{CookOptions, run_cook};
use crate::drivers::{
    PromptRole, compose_prompt, invoke_driver, load_drivers, parse_referee_output,
};
use crate::library::{
    add_arxiv_source, add_url_pdf, create_excerpt, fetch_arxiv_preview, find_arxiv_theorems,
    normalize_arxiv_id, search_library, set_excerpt_status, split_excerpt_frontmatter,
};
use crate::manuscript::verify_manuscript;
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::{current_check_file_hashes, evaluate_workspace, sha256_bytes};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::runners::{compile_pdf, run_bound_check};
use crate::workspace::{
    Workspace, add_convention, add_route, add_shared_convention, create_card_from_title,
    create_note, create_thread, is_valid_slug, lock_card_statement, safe_join, set_claim_lifecycle,
    slugify, split_frontmatter, unique_slug_in, update_claim_link, update_route,
};
use anyhow::Result;
use axum::{
    Form, Router,
    extract::{Path as AxPath, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{
        Html, IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use chrono::Utc;
use futures_core::Stream;
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_stream::wrappers::ReceiverStream;
use url::Url;
use views::AccessMode;

const MAX_JOBS_RETAINED: usize = 50;

type JobRecord = (Vec<String>, broadcast::Sender<String>);
type JobStore = (VecDeque<String>, HashMap<String, JobRecord>);

pub struct AppState {
    pub root: PathBuf,
    pub mode: AccessMode,
    pub csrf_token: String,
    pub allowed_hosts: Vec<String>,
    /// Serializes writes to `.evidence/` across concurrent async checks and web actions.
    pub evidence_lock: AsyncMutex<()>,
    /// Serializes Git sync operations independently from `.evidence/` check runs.
    pub sync_lock: AsyncMutex<()>,
    pub jobs: Mutex<JobStore>,
    pub last_sync: Mutex<Option<views::SyncWebReport>>,
    pub last_probe: Mutex<Option<crate::sync::UpstreamProbe>>,
}

impl AppState {
    pub fn new(
        root: PathBuf,
        mode: AccessMode,
        csrf_token: String,
        allowed_hosts: Vec<String>,
    ) -> Self {
        Self {
            root,
            mode,
            csrf_token,
            allowed_hosts,
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        }
    }
}

fn lock_jobs(state: &AppState) -> std::sync::MutexGuard<'_, JobStore> {
    state.jobs.lock().unwrap_or_else(|e| e.into_inner())
}

fn register_job(state: &AppState, job_id: String) -> broadcast::Sender<String> {
    let (tx, _) = broadcast::channel::<String>(256);
    let mut guard = lock_jobs(state);
    let (ref mut order, ref mut map) = *guard;
    while order.len() >= MAX_JOBS_RETAINED {
        if let Some(old) = order.pop_front() {
            map.remove(&old);
        }
    }
    order.push_back(job_id.clone());
    map.insert(job_id, (Vec::new(), tx.clone()));
    tx
}

fn append_job_line(state: &AppState, job_id: &str, line: String) {
    let mut guard = lock_jobs(state);
    if let Some((buf, tx)) = guard.1.get_mut(job_id) {
        buf.push(line.clone());
        let _ = tx.send(line);
    }
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn generate_csrf_token() -> String {
    let mut buf = [0u8; 24];
    getrandom::fill(&mut buf).expect("OS RNG failed");
    hex::encode(buf)
}

fn is_host_allowed(allowed_hosts: &[String], host: &str) -> bool {
    if allowed_hosts.is_empty() {
        return true;
    }
    allowed_hosts.iter().any(|a| {
        a.eq_ignore_ascii_case(host)
            || (!a.contains(':')
                && (host.eq_ignore_ascii_case(&format!("{a}:80"))
                    || host.eq_ignore_ascii_case(&format!("{a}:443"))))
    })
}

async fn security_headers_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !state.allowed_hosts.is_empty()
        && let Some(host) = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
        && !is_host_allowed(&state.allowed_hosts, host)
    {
        return (
            StatusCode::FORBIDDEN,
            format!("Disallowed Host header: {host}"),
        )
            .into_response();
    }

    let mut resp = next.run(req).await;
    let hdrs = resp.headers_mut();
    hdrs.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    hdrs.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    hdrs.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    hdrs.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; frame-src 'self'; frame-ancestors 'self'; object-src 'self'; base-uri 'self'; form-action 'self'",
        ),
    );
    resp
}

/// Strict localhost security check:
/// 1. Rejects all POSTs in ReadOnly mode (403).
/// 2. Validates `Host` header against bound host:port (and any `--allow-host` values).
/// 3. Validates `Origin` (or `Referer` if present) matches allowed host.
/// 4. Verifies per-launch CSRF token via `X-Autocrank-Csrf` header OR form field.
fn verify_mutation(
    state: &AppState,
    headers: &HeaderMap,
    form_csrf: Option<&str>,
) -> Result<(), (StatusCode, String)> {
    if state.mode.is_read_only() {
        return Err((
            StatusCode::FORBIDDEN,
            "Server is running in --read-only mode".into(),
        ));
    }

    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok())
        && !is_host_allowed(&state.allowed_hosts, host)
    {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Disallowed Host header: {host}"),
        ));
    }

    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let ok = Url::parse(origin)
            .ok()
            .and_then(|u| {
                let h = u.host_str()?;
                let hp = match u.port() {
                    Some(p) => format!("{h}:{p}"),
                    None => h.to_string(),
                };
                Some(is_host_allowed(&state.allowed_hosts, &hp))
            })
            .unwrap_or(false);
        if !ok {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Cross-origin POST rejected: {origin}"),
            ));
        }
    }

    let hdr_tok = headers
        .get("x-autocrank-csrf")
        .and_then(|v| v.to_str().ok());
    let matched =
        hdr_tok == Some(state.csrf_token.as_str()) || form_csrf == Some(state.csrf_token.as_str());
    if !matched {
        return Err((
            StatusCode::FORBIDDEN,
            "Missing or invalid CSRF token".into(),
        ));
    }

    Ok(())
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let read_routes = Router::new()
        .route("/", get(index_redirect))
        .route("/graph", get(workspace_graph_handler))
        .route("/t/{thread}", get(thread_workbench_handler))
        .route("/t/{thread}/graph", get(thread_graph_handler))
        .route("/t/{thread}/c/{claim}", get(workbench_handler))
        .route("/t/{thread}/c/{claim}/diff", get(claim_diff_handler))
        .route(
            "/t/{thread}/c/{claim}/referee-prompt",
            get(referee_prompt_handler),
        )
        .route("/t/{thread}/notes", get(notes_handler))
        .route("/t/{thread}/routes", get(routes_handler))
        .route("/t/{thread}/ledger", get(ledger_handler))
        .route("/t/{thread}/pdf/{*path}", get(pdf_handler))
        .route("/api/version", get(workspace_version_handler))
        .route("/library", get(library_index_handler))
        .route("/library/preview-arxiv", get(library_preview_arxiv_handler))
        .route("/library/{source}", get(library_source_handler))
        .route(
            "/library/{source}/e/{excerpt}",
            get(library_excerpt_handler),
        )
        .route("/library/pdf/{source}", get(library_pdf_handler))
        .route("/favicon.svg", get(serve_favicon_svg))
        .route("/apple-touch-icon.png", get(serve_apple_touch_icon))
        .route("/assets/favicon-32.png", get(serve_favicon_png))
        .route("/assets/wordmark.svg", get(serve_wordmark_svg))
        .route("/assets/icon.svg", get(serve_icon_svg))
        .route("/assets/babel.jpg", get(serve_babel_jpg))
        .route("/assets/app.css", get(serve_app_css))
        .route("/assets/htmx.min.js", get(serve_htmx))
        .route("/assets/katex.min.js", get(serve_katex_js))
        .route("/assets/katex.min.css", get(serve_katex_css))
        .route("/assets/auto-render.min.js", get(serve_katex_autorender))
        .route("/assets/fonts/{name}", get(serve_katex_font));

    let router = if state.mode.is_read_only() {
        read_routes
    } else {
        read_routes
            .route("/threads/new", post(new_thread_handler))
            .route("/library/add-arxiv", post(library_add_arxiv_handler))
            .route(
                "/library/{source}/excerpts/new",
                post(library_new_excerpt_handler),
            )
            .route(
                "/library/{source}/e/{excerpt}/save",
                post(library_save_excerpt_handler),
            )
            .route(
                "/library/{source}/e/{excerpt}/verify",
                post(library_verify_excerpt_handler),
            )
            .route("/t/{thread}/runs", get(runs_handler))
            .route("/t/{thread}/cards/new", post(new_claim_handler))
            .route("/t/{thread}/notes/new", post(new_note_handler))
            .route("/t/{thread}/routes/add", post(add_route_handler))
            .route("/t/{thread}/routes/update", post(update_route_handler))
            .route(
                "/t/{thread}/conventions/save",
                post(save_convention_handler),
            )
            .route("/t/{thread}/c/{claim}/save", post(save_claim_handler))
            .route(
                "/t/{thread}/c/{claim}/lifecycle",
                post(set_claim_lifecycle_handler),
            )
            .route(
                "/t/{thread}/c/{claim}/lock-statement",
                post(lock_statement_handler),
            )
            .route(
                "/t/{thread}/c/{claim}/links",
                post(update_claim_links_handler),
            )
            .route("/t/{thread}/c/{claim}/run-check", post(run_check_handler))
            .route(
                "/t/{thread}/c/{claim}/run-referee",
                post(run_referee_handler),
            )
            .route(
                "/t/{thread}/c/{claim}/referee",
                post(record_referee_handler),
            )
            .route("/t/{thread}/c/{claim}/verify", post(verify_claim_handler))
            .route("/t/{thread}/notes/save", post(save_note_handler))
            .route(
                "/t/{thread}/manuscript/verify",
                post(verify_manuscript_handler),
            )
            .route("/t/{thread}/compile-pdf", post(compile_pdf_handler))
            .route("/t/{thread}/api/preview", post(preview_claim_handler))
            .route("/t/{thread}/api/preview-md", post(preview_md_handler))
            .route("/t/{thread}/cook", post(start_cook_handler))
            .route("/api/jobs/{job_id}/stream", get(stream_job_handler))
            .route("/sync", get(sync_page_handler))
            .route("/sync/check", post(sync_check_handler))
            .route("/sync/run", post(sync_run_handler))
            .route("/sync/resolve", post(sync_resolve_handler))
            .route("/sync/abort", post(sync_abort_handler))
    };

    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_middleware,
        ))
        .with_state(state)
}

pub async fn serve(
    root: PathBuf,
    host: &str,
    port: u16,
    mode: AccessMode,
    extra_allow_hosts: &[String],
) -> Result<()> {
    let bind_addr = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    let actual_port = listener.local_addr()?.port();
    let csrf_token = generate_csrf_token();
    let mut allowed_hosts = vec![
        format!("{host}:{actual_port}"),
        format!("localhost:{actual_port}"),
        format!("127.0.0.1:{actual_port}"),
    ];
    for extra in extra_allow_hosts {
        let trimmed = extra.trim();
        if !trimmed.is_empty()
            && !allowed_hosts
                .iter()
                .any(|h| h.eq_ignore_ascii_case(trimmed))
        {
            allowed_hosts.push(trimmed.to_string());
        }
    }
    let state = Arc::new(AppState::new(
        root.canonicalize()?,
        mode,
        csrf_token,
        allowed_hosts,
    ));

    let app = build_router(state);
    println!(
        "autocrank server listening on http://{host}:{actual_port} ({})",
        if mode.is_read_only() {
            "READ-ONLY"
        } else {
            "local edit + CSRF protected"
        }
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------- Static vendored assets ----------

async fn serve_app_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        assets::APP_CSS,
    )
}
async fn serve_favicon_svg() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        assets::FAVICON_SVG,
    )
}
async fn serve_favicon_png() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], assets::FAVICON_PNG)
}
async fn serve_apple_touch_icon() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/png")],
        assets::APPLE_TOUCH_ICON,
    )
}
async fn serve_wordmark_svg() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        assets::WORDMARK_SVG,
    )
}
async fn serve_icon_svg() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], assets::ICON_SVG)
}
async fn serve_babel_jpg() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/jpeg")], assets::BABEL_JPG)
}
async fn serve_htmx() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        assets::HTMX_JS,
    )
}
async fn serve_katex_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        assets::KATEX_JS,
    )
}
async fn serve_katex_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        assets::KATEX_CSS,
    )
}
async fn serve_katex_autorender() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        assets::KATEX_AUTORENDER_JS,
    )
}
async fn serve_katex_font(AxPath(name): AxPath<String>) -> Response {
    match assets::katex_font(&name) {
        Some(bytes) => ([(header::CONTENT_TYPE, "font/woff2")], bytes).into_response(),
        None => (StatusCode::NOT_FOUND, "font not found").into_response(),
    }
}

// ---------- Read routes ----------

fn load_ws(state: &AppState) -> Result<Workspace, Response> {
    Workspace::load(&state.root).map_err(|e| {
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            Redirect::temporary("/sync").into_response()
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    })
}

fn require_thread<'a>(
    ws: &'a Workspace,
    thread: &str,
) -> Result<&'a crate::workspace::ThreadData, Response> {
    ws.threads.get(thread).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            format!("Thread `{thread}` not found"),
        )
            .into_response()
    })
}

fn require_default_thread(ws: &Workspace) -> Result<&crate::workspace::ThreadData, Response> {
    ws.threads
        .values()
        .next()
        .ok_or_else(|| (StatusCode::NOT_FOUND, "No threads initialized").into_response())
}

fn serve_pdf_file(path: &std::path::Path) -> Response {
    match fs::read(path) {
        Ok(bytes) => {
            let mut hdrs = HeaderMap::new();
            hdrs.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            );
            hdrs.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline"),
            );
            (hdrs, bytes).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn index_redirect(State(state): State<Arc<AppState>>) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    if let Some(first) = ws.threads.keys().next() {
        Ok(Redirect::temporary(&format!("/t/{first}")).into_response())
    } else {
        Ok(Html("<h1>autocrank</h1><p>No threads found. Run <code>autocrank new-thread &lt;slug&gt;</code>.</p>").into_response())
    }
}

#[derive(Deserialize, Default)]
struct QueueQuery {
    filter: Option<String>,
    inactive: Option<String>,
}

async fn thread_workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<QueueQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let first_claim = td.default_card_id();

    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        first_claim,
        q.filter.as_deref().unwrap_or("all"),
        q.inactive.is_some(),
        None,
        None,
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

#[derive(Deserialize, Default)]
struct FlashQuery {
    msg: Option<String>,
    job: Option<String>,
    filter: Option<String>,
    inactive: Option<String>,
}

async fn thread_graph_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Thread(&thread),
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

async fn workspace_graph_handler(State(state): State<Arc<AppState>>) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Workspace,
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

async fn workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            return Err(Redirect::temporary("/sync").into_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        Some(&claim),
        q.filter.as_deref().unwrap_or("all"),
        q.inactive.is_some(),
        q.msg.as_deref(),
        q.job.as_deref(),
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

#[derive(Deserialize, Default)]
struct NotesQuery {
    file: Option<String>,
    msg: Option<String>,
    job: Option<String>,
}

async fn referee_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            return Err(Redirect::temporary("/sync").into_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    match compose_prompt(&ws, &thread, Some(&claim), PromptRole::Referee) {
        Ok(prompt) => Ok((
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            prompt,
        )
            .into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()),
    }
}

async fn claim_diff_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Response {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let rel = format!("threads/{thread}/cards/{claim}.md");
    let claim_abs = state.root.join(&rel);
    if !claim_abs.is_file() {
        return (StatusCode::NOT_FOUND, "Claim file not found").into_response();
    }

    let git_out = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&state.root)
            .output()
    };

    let in_git = git_out(&["rev-parse", "--is-inside-work-tree"]).is_ok_and(|o| o.status.success());
    if !in_git {
        return Html(
            r#"<div class="diff-meta">Not a git repository yet. Initialize git (<code>git init</code>) to inspect claim diffs here.</div>"#
                .to_string(),
        )
        .into_response();
    }

    let (heading, raw_diff) = match git_out(&["diff", "HEAD", "--", &rel]) {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => (
            format!(
                "Uncommitted changes vs HEAD (<code>{}</code>)",
                escape_html(&rel)
            ),
            String::from_utf8_lossy(&o.stdout).to_string(),
        ),
        _ => match git_out(&["diff", "HEAD~1", "HEAD", "--", &rel]) {
            Ok(o) if o.status.success() && !o.stdout.is_empty() => (
                format!(
                    "Last commit diff (<code>HEAD~1..HEAD</code> on <code>{}</code>)",
                    escape_html(&rel)
                ),
                String::from_utf8_lossy(&o.stdout).to_string(),
            ),
            _ => (
                format!(
                    "No uncommitted or recent git changes on <code>{}</code>.",
                    escape_html(&rel)
                ),
                String::new(),
            ),
        },
    };

    if raw_diff.is_empty() {
        return Html(format!(r#"<div class="diff-meta">{heading}</div>"#)).into_response();
    }

    let mut lines_html = String::new();
    for line in raw_diff.lines() {
        let cls = if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            "diff-line muted"
        } else if line.starts_with("@@") {
            "diff-line diff-hunk"
        } else if line.starts_with('+') {
            "diff-line diff-add"
        } else if line.starts_with('-') {
            "diff-line diff-del"
        } else {
            "diff-line"
        };
        lines_html.push_str(&format!(
            r#"<div class="{cls}">{}</div>"#,
            escape_html(line)
        ));
    }

    Html(format!(
        r#"<div class="diff-meta">{heading}</div><div class="diff-view">{lines_html}</div>"#
    ))
    .into_response()
}

fn hash_dir_metadata(
    dir: &std::path::Path,
    hasher: &mut std::collections::hash_map::DefaultHasher,
) {
    use std::hash::Hash;
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            ".git" | "blobs" | "cache" | "target" | ".autocrank-worktrees"
        ) {
            continue;
        }
        name.hash(hasher);
        if let Ok(md) = fs::metadata(&p) {
            if md.is_dir() {
                hash_dir_metadata(&p, hasher);
            } else {
                md.len().hash(hasher);
                if let Ok(modified) = md.modified()
                    && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
                {
                    dur.as_secs().hash(hasher);
                    dur.subsec_nanos().hash(hasher);
                }
            }
        }
    }
}

fn workspace_fingerprint(root: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for rel in ["project.toml", "conventions.toml", "library/index.toml"] {
        let p = root.join(rel);
        if let Ok(md) = fs::metadata(&p) {
            rel.hash(&mut hasher);
            md.len().hash(&mut hasher);
            if let Ok(m) = md.modified()
                && let Ok(dur) = m.duration_since(std::time::UNIX_EPOCH)
            {
                dur.as_secs().hash(&mut hasher);
                dur.subsec_nanos().hash(&mut hasher);
            }
        }
    }
    for sub in ["threads", "library/excerpts", ".evidence"] {
        hash_dir_metadata(&root.join(sub), &mut hasher);
    }
    hasher.finish()
}

async fn workspace_version_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let fp = workspace_fingerprint(&state.root);
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!("{fp:016x}"),
    )
}

async fn notes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<NotesQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let eval = &ws_eval.threads[&thread];
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let html = views::render_notes_workbench(
        &ws,
        td,
        eval,
        &drivers,
        q.file.as_deref(),
        q.msg.as_deref(),
        q.job.as_deref(),
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

async fn ledger_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    Ok(Html(views::render_ledger_page(
        &ws,
        td,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct SaveConventionForm {
    csrf: String,
    #[serde(default)]
    scope: String,
    key: String,
    symbol: String,
    definition: String,
    #[serde(default)]
    source_notation: String,
    #[serde(default)]
    katex_macro: String,
}

async fn save_convention_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<SaveConventionForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let key = form.key.trim();
    let sym = form.symbol.trim();
    let def = form.definition.trim();
    if key.is_empty() || sym.is_empty() || def.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "Convention key, symbol, and definition are required",
        )
            .into_response();
    }
    let katex_macro = if form.katex_macro.trim().is_empty() {
        None
    } else if let Some((k, v)) = form.katex_macro.trim().split_once('=') {
        let kt = k.trim();
        let vt = v.trim();
        if kt.is_empty() || vt.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                "Invalid KaTeX macro (expected `\\macro=\\expansion`)",
            )
                .into_response();
        }
        Some((kt.to_string(), vt.to_string()))
    } else {
        return (
            StatusCode::BAD_REQUEST,
            "Invalid KaTeX macro (expected `\\macro=\\expansion`)",
        )
            .into_response();
    };
    let src_note = if form.source_notation.trim().is_empty() {
        None
    } else {
        Some(form.source_notation.trim().to_string())
    };
    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let res = if is_shared {
        add_shared_convention(&state.root, key, sym, def, katex_macro, src_note)
    } else {
        add_convention(&state.root, &thread, key, sym, def, katex_macro, src_note)
    };
    let anchor = if is_shared {
        format!("shared-conv-{}", percent_encode_query(key))
    } else {
        format!("conv-{}", percent_encode_query(key))
    };
    match res {
        Ok(()) => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Saved%20convention#{anchor}",
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct LockStatementForm {
    csrf: String,
    #[serde(default)]
    op: String,
}

async fn lock_statement_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<LockStatementForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let unlock = form.op.trim().eq_ignore_ascii_case("unlock");
    match lock_card_statement(&ws, &thread, &claim, unlock) {
        Ok(Some(_)) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20locked")).into_response(),
        ),
        Ok(None) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20unlocked"))
                .into_response(),
        ),
        Err(e) => Err((StatusCode::BAD_REQUEST, e.to_string()).into_response()),
    }
}

#[derive(Deserialize)]
struct SetLifecycleForm {
    csrf: String,
    lifecycle: String,
}

async fn set_claim_lifecycle_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SetLifecycleForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let Some(lc) = Lifecycle::parse(&form.lifecycle) else {
        return (
            StatusCode::BAD_REQUEST,
            format!("Invalid lifecycle `{}`", form.lifecycle.trim()),
        )
            .into_response();
    };
    match set_claim_lifecycle(&state.root, &thread, &claim, lc) {
        Ok(()) => {
            let extra = if lc == Lifecycle::Active {
                ""
            } else {
                "&inactive=1"
            };
            Redirect::to(&format!(
                "/t/{thread}/c/{claim}?msg=Lifecycle%20updated{extra}"
            ))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

/// Serve local PDFs inline for in-browser viewing (strictly confined to thread dir or repo root).
async fn pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, rel)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let clean = rel.trim_start_matches('/');
    let resolved = safe_join(&td.dir, clean)
        .ok()
        .filter(|p| p.is_file())
        .or_else(|| safe_join(&ws.root, clean).ok().filter(|p| p.is_file()));

    let Some(path) = resolved else {
        return Err((
            StatusCode::NOT_FOUND,
            "PDF not found (compile the .tex/.typ source first if not yet generated)",
        )
            .into_response());
    };
    if path.extension().and_then(|e| e.to_str()) != Some("pdf") {
        return Err((
            StatusCode::FORBIDDEN,
            "Only .pdf files are served on this endpoint",
        )
            .into_response());
    }
    Ok(serve_pdf_file(&path))
}

// ---------- Mutating routes (CSRF + Origin/Host protected; omitted in --read-only) ----------

#[derive(Deserialize)]
struct NewClaimForm {
    csrf: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    kind: String,
    title: String,
}

async fn new_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<NewClaimForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let kind = if form.kind.trim().is_empty() {
        CardKind::Claim
    } else {
        match CardKind::parse(&form.kind) {
            Some(k) => k,
            None => return (StatusCode::BAD_REQUEST, "Invalid card kind").into_response(),
        }
    };
    match create_card_from_title(
        &state.root,
        &thread,
        form.title.trim(),
        kind,
        form.slug.as_deref(),
    ) {
        Ok((slug, _)) => Redirect::to(&format!("/t/{thread}/c/{slug}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct NewNoteForm {
    csrf: String,
    name: String,
}

async fn new_note_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<NewNoteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    match create_note(&state.root, &thread, form.name.trim()) {
        Ok((fname, _)) => Redirect::to(&format!(
            "/t/{thread}/notes?file={}",
            percent_encode_query(&fname)
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct RunRefereeForm {
    csrf: String,
    driver: String,
}

async fn run_referee_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RunRefereeForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let job_id = format!("ref-{}", Utc::now().timestamp_millis());
    let _tx = register_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[referee] starting fresh-context pass via `{}` on `{thread}/{claim}` ...",
            form.driver
        ),
    );

    let state_bg = state;
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let driver_bg = form.driver;
    tokio::spawn(async move {
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] workspace load: {e:#}"));
                return;
            }
        };
        let Some(td) = ws.threads.get(&thread_bg) else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown thread `{thread_bg}`"),
            );
            return;
        };
        let ws_eval_pre = evaluate_workspace(&ws);
        let eval_pre = &ws_eval_pre.threads[&thread_bg];
        let pre = run_referee_prechecks(&ws, td, eval_pre, &claim_bg);
        let check_hashes_pre = td
            .claims
            .get(&claim_bg)
            .map(|doc| current_check_file_hashes(td, doc))
            .unwrap_or_default();
        for w in &pre.warnings {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[precheck:warn:{}] {}", w.code, w.message),
            );
        }
        if pre.has_blockers() {
            let notes = pre.format_blocker_notes();
            for b in &pre.blockers {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[precheck:blocker:{}] {}", b.code, b.message),
                );
            }
            let _guard = state_bg.evidence_lock.lock().await;
            if let Some(st) = eval_pre.states.get(&claim_bg) {
                let mut ev = td.evidence.get(&claim_bg).cloned().unwrap_or_default();
                ev.referee = Some(RefereeRecord {
                    verdict: RefereeVerdict::Gap,
                    claim_hash: st.merkle_hash.clone(),
                    reviewer: "precheck:deterministic".into(),
                    notes,
                    recorded_at: Utc::now(),
                    check_file_hashes: check_hashes_pre,
                });
                if let Err(e) = ws.save_evidence(&thread_bg, &claim_bg, &ev) {
                    append_job_line(&state_bg, &jid_bg, format!("[error] save evidence: {e:#}"));
                    return;
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[done] verdict=GAP (blocked by pre-check on {})",
                        st.short_hash
                    ),
                );
            }
            return;
        }

        let drivers = match load_drivers(&state_bg.root) {
            Ok(d) => d,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] drivers load: {e:#}"));
                return;
            }
        };
        let Some(drv) = drivers.drivers.get(&driver_bg).cloned() else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown driver `{driver_bg}`"),
            );
            return;
        };
        let Some(prompt_merkle_hash) = eval_pre
            .states
            .get(&claim_bg)
            .map(|st| st.merkle_hash.clone())
        else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown card `{thread_bg}/{claim_bg}`"),
            );
            return;
        };
        let prompt = match compose_prompt(&ws, &thread_bg, Some(&claim_bg), PromptRole::Referee) {
            Ok(p) => p,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] prompt build: {e:#}"));
                return;
            }
        };
        match invoke_driver(&drv, &prompt, &state_bg.root).await {
            Ok(out) => {
                let (verdict, notes) =
                    parse_referee_output(&out).unwrap_or((RefereeVerdict::Gap, out.clone()));
                let _guard = state_bg.evidence_lock.lock().await;
                let ws_now = match Workspace::load(&state_bg.root) {
                    Ok(w) => w,
                    Err(e) => {
                        append_job_line(&state_bg, &jid_bg, format!("[error] reload: {e:#}"));
                        return;
                    }
                };
                if let Some(td) = ws_now.threads.get(&thread_bg) {
                    let ws_eval_now = evaluate_workspace(&ws_now);
                    let eval = &ws_eval_now.threads[&thread_bg];
                    let changed_during_run = eval
                        .states
                        .get(&claim_bg)
                        .is_some_and(|st| st.merkle_hash != prompt_merkle_hash);
                    let mut ev = td.evidence.get(&claim_bg).cloned().unwrap_or_default();
                    ev.referee = Some(RefereeRecord {
                        verdict,
                        claim_hash: prompt_merkle_hash.clone(),
                        reviewer: format!("driver:{driver_bg}"),
                        notes: notes.clone(),
                        recorded_at: Utc::now(),
                        check_file_hashes: check_hashes_pre,
                    });
                    if let Err(e) = ws_now.save_evidence(&thread_bg, &claim_bg, &ev) {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[error] save evidence: {e:#}"),
                        );
                        return;
                    }
                    let short = &prompt_merkle_hash[..7.min(prompt_merkle_hash.len())];
                    if changed_during_run {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!(
                                "[warn] card changed while referee ran; recorded {verdict} against audited hash {short} (now Stale)"
                            ),
                        );
                    }
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!("[referee] verdict={verdict} bound to {short}"),
                    );
                    for line in notes.lines().take(25) {
                        append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                    }
                    append_job_line(&state_bg, &jid_bg, format!("[done] verdict={verdict}"));
                    return;
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    "[error] claim disappeared before save".into(),
                );
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] driver failed: {e:#}"));
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/c/{claim}?job={job_id}")).into_response()
}

#[derive(Deserialize)]
struct SaveClaimForm {
    csrf: String,
    expected_sha256: String,
    raw_text: String,
}

async fn save_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SaveClaimForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    // Validate frontmatter BEFORE writing to disk!
    if let Err(e) = split_frontmatter(&form.raw_text) {
        return (
            StatusCode::BAD_REQUEST,
            format!("Refusing to save invalid claim frontmatter: {e}"),
        )
            .into_response();
    }
    let path = state
        .root
        .join("threads")
        .join(&thread)
        .join("cards")
        .join(format!("{claim}.md"));
    if let Ok(existing) = fs::read(&path) {
        let cur_sha = sha256_bytes(&existing);
        if cur_sha != form.expected_sha256 {
            return (
                StatusCode::CONFLICT,
                "File changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.",
            )
                .into_response();
        }
    }
    if let Err(e) = fs::write(&path, form.raw_text.replace("\r\n", "\n")) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Saved")).into_response()
}

#[derive(Deserialize)]
struct PreviewForm {
    raw_text: String,
}

async fn preview_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<PreviewForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    match split_frontmatter(&form.raw_text) {
        Ok((_, body)) => {
            let html = render_markdown_with_math(&body);
            Html(format!(r#"<div class="prose">{html}</div>"#)).into_response()
        }
        Err(e) => Html(format!(
            r#"<div class="alert error">Frontmatter parse error: {}</div>"#,
            escape_html(&e.to_string())
        ))
        .into_response(),
    }
}

async fn preview_md_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<PreviewForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    Html(render_markdown_with_math(&form.raw_text)).into_response()
}

#[derive(Deserialize)]
struct RunCheckForm {
    csrf: String,
    check_id: String,
}

async fn run_check_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RunCheckForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let job_id = format!("check-{}", Utc::now().timestamp_millis());
    let _tx = register_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[check] starting `{}` on `{thread}/{claim}` ...",
            form.check_id
        ),
    );

    let state_bg = state;
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let check_bg = form.check_id;
    tokio::spawn(async move {
        let _guard = state_bg.evidence_lock.lock().await;
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[error] workspace load failed: {e:#}"),
                );
                return;
            }
        };
        match run_bound_check(&ws, &thread_bg, &claim_bg, &check_bg).await {
            Ok(rec) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[check] {} ({}) exit={} {}ms",
                        if rec.passed { "PASS" } else { "FAIL" },
                        rec.kind.label(),
                        rec.exit_code,
                        rec.duration_ms
                    ),
                );
                if let Some(ref ax) = rec.lean_axioms {
                    append_job_line(&state_bg, &jid_bg, format!("[lean] axioms: {ax:?}"));
                }
                if let Some(ref sig) = rec.lean_signature {
                    append_job_line(&state_bg, &jid_bg, format!("[lean] signature: {sig}"));
                }
                if !rec.stdout_tail.trim().is_empty() {
                    for line in rec.stdout_tail.trim().lines().take(25) {
                        append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                    }
                }
                if !rec.stderr_tail.trim().is_empty() {
                    for line in rec.stderr_tail.trim().lines().take(20) {
                        append_job_line(&state_bg, &jid_bg, format!("  [stderr] {line}"));
                    }
                }
                append_job_line(&state_bg, &jid_bg, format!("[done] passed={}", rec.passed));
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}"));
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/c/{claim}?job={job_id}")).into_response()
}

#[derive(Deserialize)]
struct RecordRefereeForm {
    csrf: String,
    verdict: String,
    reviewer: String,
    notes: String,
}

async fn record_referee_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RecordRefereeForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let Some(doc) = td.claims.get(&claim) else {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    };
    let (verdict, notes) = if form.verdict.eq_ignore_ascii_case("AUTO") {
        parse_referee_output(&form.notes)
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()).into_response())?
    } else {
        let Some(v) = RefereeVerdict::parse(&form.verdict) else {
            return Err((StatusCode::BAD_REQUEST, "Invalid verdict").into_response());
        };
        (v, form.notes.trim().to_string())
    };

    let ws_eval = evaluate_workspace(&ws);
    let eval = &ws_eval.threads[&thread];
    let claim_hash = eval.states[&claim].merkle_hash.clone();
    let check_file_hashes = current_check_file_hashes(td, doc);
    let mut ev = td.evidence.get(&claim).cloned().unwrap_or_default();
    ev.referee = Some(RefereeRecord {
        verdict,
        claim_hash,
        reviewer: form.reviewer.trim().to_string(),
        notes,
        recorded_at: Utc::now(),
        check_file_hashes,
    });
    ws.save_evidence(&thread, &claim, &ev)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    Ok(Redirect::to(&format!(
        "/t/{thread}/c/{claim}?msg=Referee%20verdict%20recorded"
    ))
    .into_response())
}

#[derive(Deserialize)]
struct VerifyForm {
    csrf: String,
    #[serde(default)]
    note: String,
}

async fn verify_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<VerifyForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let eval = &ws_eval.threads[&thread];
    let Some(st) = eval.states.get(&claim) else {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    };
    let mut warnings = st.taints.clone();
    if !st.referee_current {
        warnings.push("no current referee pass".into());
    }
    if st.has_failed_check {
        warnings.push("failed check present".into());
    }
    let mut ev = td.evidence.get(&claim).cloned().unwrap_or_default();
    ev.human_signoff = Some(HumanSignoff {
        claim_hash: st.merkle_hash.clone(),
        note: form.note.trim().to_string(),
        signed_at: Utc::now(),
        had_override_warnings: warnings,
    });
    ws.save_evidence(&thread, &claim, &ev)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    Ok(Redirect::to(&format!(
        "/t/{thread}/c/{claim}?msg=Human%20sign-off%20recorded"
    ))
    .into_response())
}

#[derive(Deserialize)]
struct SaveNoteForm {
    csrf: String,
    file: String,
    raw_text: String,
}

async fn save_note_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<SaveNoteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let notes_dir = state.root.join("threads").join(&thread).join("notes");
    let path = match safe_join(&notes_dir, &form.file) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    if let Err(e) = fs::write(&path, form.raw_text.replace("\r\n", "\n")) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    Redirect::to(&format!(
        "/t/{thread}/notes?file={}&msg=Saved",
        percent_encode_query(&form.file)
    ))
    .into_response()
}

#[derive(Deserialize)]
struct CompilePdfForm {
    source: String,
}

async fn compile_pdf_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<CompilePdfForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, None).map_err(IntoResponse::into_response)?;
    let ws = load_ws(&state)?;
    match compile_pdf(&ws, &thread, &form.source).await {
        Ok((pdf, _)) => {
            let mut hdrs = HeaderMap::new();
            hdrs.insert("HX-Refresh", HeaderValue::from_static("true"));
            Ok((
                hdrs,
                Html(format!(
                    r#"<span style="color:var(--success)">Compiled {}. Refreshing preview...</span>"#,
                    escape_html(pdf.file_name().unwrap_or_default().to_string_lossy().as_ref())
                )),
            )
                .into_response())
        }
        Err(e) => Ok(Html(format!(
            r#"<span style="color:var(--error)">{}</span>"#,
            escape_html(&e.to_string())
        ))
        .into_response()),
    }
}

#[derive(Deserialize, Default)]
struct RunsQuery {
    job: Option<String>,
}

async fn runs_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<RunsQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let drivers = load_drivers(&state.root).unwrap_or_default();
    Ok(Html(views::render_runs_page(
        &ws,
        td,
        &drivers,
        q.job.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct StartCookForm {
    csrf: String,
    claim: Option<String>,
    max_steps: usize,
    timeout_mins: u64,
    dev_driver: String,
    referee_driver: String,
}

async fn start_cook_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<StartCookForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let job_id = format!("cook-{}", Utc::now().timestamp_millis());
    let tx = register_job(&state, job_id.clone());

    let opts = CookOptions {
        thread: thread.clone(),
        claim: form.claim.filter(|s| !s.trim().is_empty()),
        max_steps: form.max_steps.clamp(1, 12),
        step_timeout_secs: form.timeout_mins.clamp(1, 60) * 60,
        dev_driver: form.dev_driver,
        referee_driver: form.referee_driver,
    };

    let state_bg = state;
    let jid_bg = job_id.clone();
    tokio::spawn(async move {
        let mut rx_store = tx.subscribe();
        let state_log = state_bg.clone();
        let jid_log = jid_bg.clone();
        tokio::spawn(async move {
            while let Ok(line) = rx_store.recv().await {
                if let Ok(mut guard) = state_log.jobs.lock()
                    && let Some((buf, _)) = guard.1.get_mut(&jid_log)
                {
                    buf.push(line);
                }
            }
        });

        match run_cook(&state_bg.root, opts, Some(tx.clone())).await {
            Ok(branch) => {
                let _ = tx.send(format!("[done] branch={branch}"));
            }
            Err(e) => {
                let _ = tx.send(format!("[error] {e:#}"));
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/runs?job={job_id}")).into_response()
}

async fn stream_job_handler(
    State(state): State<Arc<AppState>>,
    AxPath(job_id): AxPath<String>,
) -> Response {
    let (history, mut rx) = {
        let guard = lock_jobs(&state);
        match guard.1.get(&job_id) {
            Some((buf, tx)) => (buf.clone(), tx.subscribe()),
            None => return (StatusCode::NOT_FOUND, "Job not found").into_response(),
        }
    };

    let (mpsc_tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        for line in history {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                return;
            }
        }
        while let Ok(line) = rx.recv().await {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                break;
            }
        }
    });

    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(mpsc_rx));

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

// ---------- Library & New-Thread & Claim-Link handlers ----------

#[derive(Deserialize, Default)]
struct LibraryQuery {
    q: Option<String>,
    thm: Option<String>,
    msg: Option<String>,
}

async fn library_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let hits =
        q.q.as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| search_library(&state.root, s, None, 50))
            .unwrap_or_default();
    let (thm_query, thm_hits, thm_err) = if state.mode.is_read_only() {
        (None, Vec::new(), None)
    } else {
        match q.thm.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(tq) => match find_arxiv_theorems(tq, 8).await {
                Ok(list) => (Some(tq), list, None),
                Err(e) => (Some(tq), Vec::new(), Some(e.to_string())),
            },
            None => (None, Vec::new(), None),
        }
    };
    let has_search = !q.q.as_deref().unwrap_or("").trim().is_empty() || thm_query.is_some();
    let first_src = if !has_search {
        ws.library.index.sources.keys().next().map(|s| s.as_str())
    } else {
        None
    };
    Ok(Html(views::render_library_page(
        &ws,
        td,
        first_src,
        None,
        q.q.as_deref(),
        &hits,
        thm_query,
        &thm_hits,
        thm_err.as_deref(),
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct PreviewArxivQuery {
    id: String,
}

async fn library_preview_arxiv_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewArxivQuery>,
) -> Response {
    if state.mode.is_read_only() {
        return (
            StatusCode::FORBIDDEN,
            "Outbound arXiv preview is disabled in --read-only mode",
        )
            .into_response();
    }
    match fetch_arxiv_preview(&q.id).await {
        Ok(p) => {
            let authors = if p.authors.is_empty() {
                "Unknown authors".to_string()
            } else {
                p.authors.join(", ")
            };
            let aid_esc = escape_html(&p.arxiv_id);
            let abs_rendered = render_markdown_with_math(&p.summary);
            Html(format!(
                r#"<div class="excerpt-inline" style="margin-top:8px">
  <div class="small muted" style="margin-bottom:6px"><strong>{authors}</strong>{date} &middot; <a href="https://arxiv.org/abs/{aid_esc}" target="_blank" rel="noopener">arXiv abs &nearr;</a> &middot; <a href="https://arxiv.org/pdf/{aid_esc}.pdf" target="_blank" rel="noopener">Open PDF &nearr;</a></div>
  <div class="prose" style="font-size:13.5px">{abs_rendered}</div>
</div>"#,
                authors = escape_html(&authors),
                date = if p.published.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", escape_html(&p.published))
                },
            ))
            .into_response()
        }
        Err(e) => Html(format!(
            r#"<div class="alert inline error" style="margin-top:8px">{}</div>"#,
            escape_html(&e.to_string())
        ))
        .into_response(),
    }
}

async fn library_source_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    Ok(Html(views::render_library_page(
        &ws,
        td,
        Some(&source),
        None,
        None,
        &[],
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

async fn library_excerpt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    Ok(Html(views::render_library_page(
        &ws,
        td,
        Some(&source),
        Some(&excerpt),
        None,
        &[],
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let ws = load_ws(&state)?;
    let Some(rel) = ws
        .library
        .index
        .sources
        .get(&source)
        .and_then(|s| s.pdf_blob.as_deref())
    else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let lib_dir = state.root.join("library");
    let path = match safe_join(&lib_dir, rel) {
        Ok(p) if p.is_file() => p,
        _ => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path))
}

#[derive(Deserialize)]
struct NewThreadForm {
    csrf: String,
    title: String,
    mode: String,
    #[serde(default)]
    question: String,
}

async fn new_thread_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let mode = VerificationMode::parse(&form.mode).unwrap_or(VerificationMode::Hybrid);
    let threads_dir = state.root.join("threads");
    let _ = fs::create_dir_all(&threads_dir);
    let slug = unique_slug_in(&threads_dir, &slugify(form.title.trim()), "");
    let q = if form.question.trim().is_empty() {
        "State the main research question for this thread."
    } else {
        form.question.trim()
    };
    match create_thread(&state.root, &slug, form.title.trim(), q, mode) {
        Ok(_) => Redirect::to(&format!("/t/{slug}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct UpdateLinkForm {
    csrf: String,
    #[serde(default)]
    field: String,
    #[serde(default)]
    value: String,
    /// Optional unified `"<field>:<value>"` selector from the single `+ Link premise` picker.
    #[serde(default)]
    packed: Option<String>,
    op: String,
}

async fn update_claim_links_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<UpdateLinkForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let (field, value) = match form.packed.as_deref().and_then(|p| p.split_once(':')) {
        Some((f, v)) => (f, v),
        None => (form.field.as_str(), form.value.as_str()),
    };
    let add = form.op != "remove";
    match update_claim_link(&state.root, &thread, &claim, field, value, add) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/c/{claim}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct AddArxivForm {
    csrf: String,
    arxiv_id: String,
}

async fn library_add_arxiv_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AddArxivForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let target = form.arxiv_id.trim();
    if let Some(aid) = normalize_arxiv_id(target) {
        match add_arxiv_source(&state.root, &aid, None).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20arXiv%20source")).into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    } else if target.starts_with("https://") || target.starts_with("http://") {
        match add_url_pdf(&state.root, target, None, None).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20PDF%20source")).into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    } else {
        (
            StatusCode::BAD_REQUEST,
            "Expected an arXiv ID (e.g. 2412.04241) or direct http(s):// PDF URL",
        )
            .into_response()
    }
}

#[derive(Deserialize)]
struct NewExcerptForm {
    csrf: String,
    title: String,
    #[serde(default)]
    page_start: String,
}

async fn library_new_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<NewExcerptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let page_num = form.page_start.trim().parse::<u32>().ok();
    let pages_str = page_num.map(|p| p.to_string());
    match create_excerpt(
        &state.root,
        &source,
        form.title.trim(),
        pages_str.as_deref(),
        page_num,
        ExcerptStatus::Draft,
    ) {
        Ok((ex_slug, _)) => Redirect::to(&format!("/library/{source}/e/{ex_slug}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SaveExcerptForm {
    csrf: String,
    raw_text: String,
}

async fn library_save_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SaveExcerptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response();
    }
    if let Err(e) = split_excerpt_frontmatter(&form.raw_text) {
        return (
            StatusCode::BAD_REQUEST,
            format!("Invalid excerpt frontmatter: {e}"),
        )
            .into_response();
    }
    let path = state
        .root
        .join("library")
        .join("excerpts")
        .join(&source)
        .join(format!("{excerpt}.md"));
    if let Err(e) = fs::write(&path, form.raw_text.replace("\r\n", "\n")) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    Redirect::to(&format!("/library/{source}/e/{excerpt}?msg=Saved")).into_response()
}

#[derive(Deserialize)]
struct VerifyManuscriptForm {
    csrf: String,
    file: String,
    driver: String,
}

async fn verify_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<VerifyManuscriptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let rel_path = format!("notes/{}", form.file.trim_start_matches("notes/"));
    let job_id = format!("manuscript-{}", Utc::now().timestamp_millis());
    register_job(&state, job_id.clone());

    let state_bg = state;
    let thread_bg = thread.clone();
    let rel_bg = rel_path;
    let driver_bg = form.driver.clone();
    let jid_bg = job_id.clone();

    tokio::spawn(async move {
        let _guard = state_bg.evidence_lock.lock().await;
        append_job_line(
            &state_bg,
            &jid_bg,
            format!(
                "Starting standalone whole-manuscript seam audit on `{thread_bg}/{rel_bg}` via `{driver_bg}`..."
            ),
        );
        match Workspace::load(&state_bg.root) {
            Ok(ws) => match verify_manuscript(&ws, &thread_bg, &rel_bg, &driver_bg, false).await {
                Ok((pre, rec)) => {
                    for w in &pre.warnings {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[precheck:warn:{}] {}", w.code, w.message),
                        );
                    }
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!("Verdict: {} ({})", rec.verdict, rec.reviewer),
                    );
                    for m in &rec.must_fix {
                        append_job_line(&state_bg, &jid_bg, format!("[MUST_FIX] {m}"));
                    }
                    for ig in &rec.ignorable {
                        append_job_line(&state_bg, &jid_bg, format!("[IGNORABLE] {ig}"));
                    }
                    if !rec.summary.trim().is_empty() {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("Summary: {}", rec.summary.trim()),
                        );
                    }
                }
                Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
            },
            Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
        }
        append_job_line(
            &state_bg,
            &jid_bg,
            "[done] Reload page to see updated receipt.".into(),
        );
    });

    let f_enc = percent_encode_query(&form.file);
    Redirect::to(&format!("/t/{thread}/notes?file={f_enc}&job={job_id}")).into_response()
}

#[derive(Deserialize)]
struct SimpleCsrfForm {
    csrf: String,
}

async fn library_verify_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SimpleCsrfForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    match set_excerpt_status(&state.root, &source, &excerpt, ExcerptStatus::Verified) {
        Ok(_) => Redirect::to(&format!(
            "/library/{source}/e/{excerpt}?msg=Excerpt%20verified"
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct RoutesQuery {
    msg: Option<String>,
}

async fn routes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<RoutesQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    Ok(Html(views::render_routes_page(
        &ws,
        td,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
struct AddRouteForm {
    csrf: String,
    title: String,
    status: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    obstacle: String,
    #[serde(default)]
    revisit_when: String,
    #[serde(default)]
    claims: String,
}

async fn add_route_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<AddRouteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let Some(status) = RouteStatus::from_str(&form.status) else {
        return (StatusCode::BAD_REQUEST, "Invalid route status").into_response();
    };
    let claims: Vec<String> = form
        .claims
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let entry = RouteEntry {
        title: form.title.trim().to_string(),
        status,
        summary: form.summary.trim().to_string(),
        obstacle: form.obstacle.trim().to_string(),
        revisit_when: form.revisit_when.trim().to_string(),
        claims,
        updated_at: None,
    };
    match add_route(&state.root, &thread, None, entry) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/routes?msg=Route%20added")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct UpdateRouteForm {
    csrf: String,
    route_id: String,
    status: String,
    #[serde(default)]
    obstacle: String,
    #[serde(default)]
    revisit_when: String,
}

async fn update_route_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<UpdateRouteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let Some(status) = RouteStatus::from_str(&form.status) else {
        return (StatusCode::BAD_REQUEST, "Invalid route status").into_response();
    };
    match update_route(
        &state.root,
        &thread,
        &form.route_id,
        status,
        None,
        Some(&form.obstacle),
        Some(&form.revisit_when),
    ) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/routes?msg=Route%20updated")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

// ---------- Conflict-safe /sync routes (omitted in --read-only) ----------

#[derive(Deserialize, Default)]
struct SyncPageQuery {
    msg: Option<String>,
    t: Option<String>,
}

fn sync_redirect_url(thread: Option<&str>, msg: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(t) = thread.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("t={}", percent_encode_query(t)));
    }
    if let Some(m) = msg.filter(|s| !s.is_empty()) {
        parts.push(format!("msg={}", percent_encode_query(m)));
    }
    if parts.is_empty() {
        "/sync".to_string()
    } else {
        format!("/sync?{}", parts.join("&"))
    }
}

async fn sync_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SyncPageQuery>,
) -> Response {
    let status = crate::sync::get_sync_status(&state.root).await;
    let mut conflict_views = Vec::new();
    for c in &status.conflicts {
        let (ours_text, theirs_text) = if c.path.starts_with('(') {
            (None, None)
        } else {
            match crate::sync::read_conflict_versions(&state.root, &c.path).await {
                Ok((o, t, _)) => (o, t),
                Err(_) => (None, None),
            }
        };
        conflict_views.push(views::SyncConflictView {
            path: c.path.clone(),
            reason: c.reason.clone(),
            has_ours: c.has_ours,
            has_theirs: c.has_theirs,
            ours_text,
            theirs_text,
        });
    }
    let loaded_ws = Workspace::load(&state.root).ok();
    let broken_locks: Vec<String> = loaded_ws
        .as_ref()
        .map(|ws| {
            let eval = evaluate_workspace(ws);
            let mut out = Vec::new();
            for (t_slug, tev) in &eval.threads {
                for (c_id, ev) in &tev.states {
                    if ev.statement_lock_broken {
                        out.push(format!("{t_slug}/{c_id}"));
                    }
                }
            }
            out
        })
        .unwrap_or_default();
    let active_thread = loaded_ws.as_ref().and_then(|ws| {
        q.t.as_deref()
            .and_then(|slug| ws.threads.get(slug))
            .or_else(|| ws.threads.values().next())
    });
    let (project_name, default_theme) = match loaded_ws.as_ref() {
        Some(ws) => (
            ws.config.name.clone(),
            ws.config.theme.clone().unwrap_or_else(|| "default".into()),
        ),
        None => (
            state
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workspace".into()),
            "default".into(),
        ),
    };
    let last_report = state
        .last_sync
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let last_probe = state
        .last_probe
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    const AUTO_CHECK_COOLDOWN_SECS: i64 = 60;
    let now = Utc::now().timestamp();
    let fetch_stale = status
        .last_fetch_unix
        .map(|ts| now - ts >= AUTO_CHECK_COOLDOWN_SECS)
        .unwrap_or(true);
    let probe_stale = last_probe
        .as_ref()
        .map(|p| now - p.checked_unix >= AUTO_CHECK_COOLDOWN_SECS)
        .unwrap_or(true);
    let auto_check_needed = status.is_git_repo
        && status.has_origin
        && !status.in_merge_conflict
        && fetch_stale
        && probe_stale;

    Html(views::render_sync_page(
        loaded_ws.as_ref().zip(active_thread),
        &project_name,
        &default_theme,
        &status,
        &conflict_views,
        &broken_locks,
        last_probe.as_ref(),
        last_report.as_ref(),
        q.msg.as_deref(),
        auto_check_needed,
        &state.csrf_token,
    ))
    .into_response()
}

#[derive(Deserialize)]
struct SyncCheckForm {
    #[serde(default)]
    csrf: Option<String>,
    #[serde(default)]
    t: Option<String>,
}

async fn sync_check_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncCheckForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, form.csrf.as_deref()) {
        return e.into_response();
    }
    let _guard = state.sync_lock.lock().await;
    let probe = crate::sync::probe_upstream(&state.root).await;
    *state.last_probe.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe);
    let is_async = headers
        .get("x-autocrank-async")
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if !is_async {
        let mut rep_guard = state.last_sync.lock().unwrap_or_else(|e| e.into_inner());
        if rep_guard.as_ref().is_some_and(|r| r.ok) {
            *rep_guard = None;
        }
    }
    if is_async {
        (StatusCode::OK, "ok").into_response()
    } else {
        Redirect::to(&sync_redirect_url(form.t.as_deref(), None)).into_response()
    }
}

#[derive(Deserialize)]
struct SyncRunForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    pull_only: Option<String>,
    #[serde(default)]
    allow_broken_lock: Option<String>,
}

async fn sync_run_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncRunForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let _guard = state.sync_lock.lock().await;
    let opts = crate::sync::SyncOptions {
        allow_broken_lock: form.allow_broken_lock.is_some(),
        pull_default_into_branch: true,
        pull_only: form.pull_only.is_some(),
        skip_source_fetch: false,
    };
    let report = match crate::sync::run_sync(&state.root, &opts).await {
        Ok(crate::sync::SyncOutcome::Synced {
            branch,
            committed_message,
            pushed,
            auto_resolved,
            skipped_files,
            warnings,
            changelog,
        }) => {
            let st_now = crate::sync::get_sync_status(&state.root).await;
            let tr = st_now.origin_transport.unwrap_or_else(|| "Remote".into());
            *state.last_probe.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(crate::sync::UpstreamProbe {
                    ok: true,
                    transport: tr.clone(),
                    summary: format!("{tr} ready"),
                    detail: None,
                    hint: None,
                    checked_unix: Utc::now().timestamp(),
                });
            views::SyncWebReport {
                ok: true,
                headline: format!(
                    "Synced branch `{branch}` ({}).",
                    if pushed {
                        "pushed to origin"
                    } else {
                        "local merge only"
                    }
                ),
                committed_message,
                auto_resolved,
                warnings,
                skipped_files,
                changelog: *changelog,
            }
        }
        Ok(crate::sync::SyncOutcome::Conflicts {
            branch,
            auto_resolved,
            conflicts,
            skipped_files,
        }) => {
            let st_now = crate::sync::get_sync_status(&state.root).await;
            let tr = st_now.origin_transport.unwrap_or_else(|| "Remote".into());
            *state.last_probe.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(crate::sync::UpstreamProbe {
                    ok: true,
                    transport: tr.clone(),
                    summary: format!("{tr} ready"),
                    detail: None,
                    hint: None,
                    checked_unix: Utc::now().timestamp(),
                });
            views::SyncWebReport {
                ok: false,
                headline: format!(
                    "Sync paused on `{branch}`: {} conflict(s) need resolution below.",
                    conflicts.len()
                ),
                committed_message: None,
                auto_resolved,
                warnings: Vec::new(),
                skipped_files,
                changelog: crate::sync::SyncChangelog::default(),
            }
        }
        Err(e) => views::SyncWebReport {
            ok: false,
            headline: e.to_string(),
            committed_message: None,
            auto_resolved: Vec::new(),
            warnings: Vec::new(),
            skipped_files: Vec::new(),
            changelog: crate::sync::SyncChangelog::default(),
        },
    };
    *state.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
    Redirect::to(&sync_redirect_url(form.t.as_deref(), None)).into_response()
}

#[derive(Deserialize)]
struct SyncResolveForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
    path: String,
    side: String,
}

async fn sync_resolve_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncResolveForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let _guard = state.sync_lock.lock().await;
    let side = match form.side.trim().to_ascii_lowercase().as_str() {
        "mine" | "ours" => crate::sync::ConflictSide::Mine,
        "theirs" | "remote" => crate::sync::ConflictSide::Theirs,
        _ => return (StatusCode::BAD_REQUEST, "Invalid side").into_response(),
    };
    match crate::sync::resolve_sync_conflict(&state.root, form.path.trim(), side).await {
        Ok(msg) => Redirect::to(&sync_redirect_url(form.t.as_deref(), Some(&msg))).into_response(),
        Err(e) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
struct SyncAbortForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
}

async fn sync_abort_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncAbortForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let _guard = state.sync_lock.lock().await;
    match crate::sync::abort_sync(&state.root).await {
        Ok(msg) => {
            *state.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Redirect::to(&sync_redirect_url(form.t.as_deref(), Some(&msg))).into_response()
        }
        Err(e) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: {e}")),
        ))
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{create_card, init_workspace};
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tempfile::tempdir;
    use tower::ServiceExt;

    #[tokio::test]
    async fn csrf_and_readonly_boundaries_are_enforced() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        // 1. LocalEdit rejects POST without CSRF token
        let st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "secret-token-123".into(),
            allowed_hosts: vec!["127.0.0.1:8765".into()],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st.clone());

        let req = Request::builder()
            .method("POST")
            .uri("/t/t1/cards/new")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("csrf=wrong&slug=c2&title=Claim2"))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 2. Cross-origin POST is rejected even with valid CSRF token
        let req2 = Request::builder()
            .method("POST")
            .uri("/t/t1/cards/new")
            .header("host", "127.0.0.1:8765")
            .header("origin", "https://evil.example")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("csrf=secret-token-123&slug=c2&title=Claim2"))
            .unwrap();
        let resp2 = app.clone().oneshot(req2).await.unwrap();
        assert_eq!(resp2.status(), StatusCode::FORBIDDEN);

        // 3. ReadOnly mode omits mutating & runs routes completely
        let ro_st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::ReadOnly,
            csrf_token: String::new(),
            allowed_hosts: vec![],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let ro_app = build_router(ro_st);
        let req3 = Request::builder()
            .method("GET")
            .uri("/t/t1/runs")
            .body(Body::empty())
            .unwrap();
        let resp3 = ro_app.clone().oneshot(req3).await.unwrap();
        assert_eq!(resp3.status(), StatusCode::NOT_FOUND);

        // Read-only queue renders cleanly and does not link to /runs
        let req4 = Request::builder()
            .method("GET")
            .uri("/t/t1")
            .body(Body::empty())
            .unwrap();
        let resp4 = ro_app.clone().oneshot(req4).await.unwrap();
        assert_eq!(resp4.status(), StatusCode::OK);
        let body = resp4.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Claim 1"));
        assert!(!html.contains("/runs"));

        // 4. Vendored offline assets & inline PDF route
        for (uri, expected_ct) in [
            ("/favicon.svg", "image/svg+xml"),
            ("/assets/favicon-32.png", "image/png"),
            ("/apple-touch-icon.png", "image/png"),
            ("/assets/wordmark.svg", "image/svg+xml"),
            ("/assets/icon.svg", "image/svg+xml"),
            ("/assets/htmx.min.js", "application/javascript"),
            ("/assets/katex.min.js", "application/javascript"),
            ("/assets/katex.min.css", "text/css"),
            ("/assets/fonts/KaTeX_Main-Regular.woff2", "font/woff2"),
        ] {
            let r = ro_app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK, "asset failed: {uri}");
            let ct = r
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap();
            assert!(ct.contains(expected_ct), "unexpected ct for {uri}: {ct}");
        }

        fs::write(
            dir.path().join("threads/t1/notes/sample.pdf"),
            b"%PDF-1.4\n",
        )
        .unwrap();
        let pdf_resp = ro_app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/pdf/notes/sample.pdf")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pdf_resp.status(), StatusCode::OK);
        assert_eq!(
            pdf_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/pdf"
        );
        assert_eq!(
            pdf_resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
            "inline"
        );

        // 5. Async check execution redirects immediately with a job id and persists receipt
        fs::write(
            dir.path().join("threads/t1/checks/ok.sh"),
            "#!/bin/sh\necho ok\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nTrue.\n",
        )
        .unwrap();
        let req5 = Request::builder()
            .method("POST")
            .uri("/t/t1/c/c1/run-check")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("csrf=secret-token-123&check_id=ok"))
            .unwrap();
        let resp5 = app.oneshot(req5).await.unwrap();
        assert_eq!(resp5.status(), StatusCode::SEE_OTHER);
        let loc = resp5
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            loc.starts_with("/t/t1/c/c1?job=check-"),
            "unexpected redirect: {loc}"
        );
        // Wait briefly for the spawned check task to persist `.evidence/t1/c1.json`
        for _ in 0..40 {
            if dir.path().join(".evidence/t1/c1.json").is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(dir.path().join(".evidence/t1/c1.json").is_file());
    }

    #[tokio::test]
    async fn packed_premise_link_and_right_rail_blockers_render() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(
            dir.path(),
            "t1",
            "base-lemma",
            "Base Lemma",
            CardKind::Claim,
        )
        .unwrap();
        create_card(
            dir.path(),
            "t1",
            "main-thm",
            "Main Theorem",
            CardKind::Claim,
        )
        .unwrap();

        let pdf_src = dir.path().join("book.pdf");
        fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
        crate::library::add_local_pdf(
            dir.path(),
            &pdf_src,
            Some("Author (1990)"),
            Some("book-1990"),
            false,
        )
        .await
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt(
            dir.path(),
            "book-1990",
            "Proposition 2",
            Some("p. 12"),
            Some(12),
            ExcerptStatus::OcrUnverified,
        )
        .unwrap();
        assert_eq!(ex_slug, "proposition-2");

        let st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "tok".into(),
            allowed_hosts: vec!["127.0.0.1:8765".into()],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // Link upstream claim and library excerpt using unified `packed` selector
        for packed in ["deps:base-lemma", "sources:book-1990%23proposition-2"] {
            let req = Request::builder()
                .method("POST")
                .uri("/t/t1/c/main-thm/links")
                .header("host", "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf=tok&op=add&packed={packed}")))
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        }

        // Render main-thm workbench and verify blockers + human titles + inline excerpt appear
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/main-thm")
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let html = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains("<h2>Blockers</h2>"));
        assert!(html.contains(r#"href="/t/t1/c/base-lemma""#));
        assert!(html.contains("Base Lemma"));
        assert!(html.contains(r#"href="/library/book-1990/e/proposition-2""#));
        assert!(html.contains("Read excerpt inline"));
        assert!(html.contains("Open side-by-side PDF verifier"));
    }

    #[tokio::test]
    async fn routes_board_and_deterministic_referee_precheck_work() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "tok".into(),
            allowed_hosts: vec!["127.0.0.1:8765".into()],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // 1. Add a dead_end route via POST and confirm it renders on /t/t1/routes
        let add_req = Request::builder()
            .method("POST")
            .uri("/t/t1/routes/add")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(
                "csrf=tok&title=Direct+sieve&status=dead_end&obstacle=Parity+barrier&claims=c1",
            ))
            .unwrap();
        let add_resp = app.clone().oneshot(add_req).await.unwrap();
        assert_eq!(add_resp.status(), StatusCode::SEE_OTHER);

        let page_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/routes")
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page_resp.status(), StatusCode::OK);
        let html = String::from_utf8(
            page_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains("Direct sieve"));
        assert!(html.contains("Parity barrier"));
        assert!(html.contains("+ Log route"));
        assert!(html.contains("Claim 1"));
        assert!(!html.contains("Log route or dead end"));

        // 2. Trigger run-referee on placeholder claim c1 with a nonexistent driver:
        //    deterministic precheck must block BEFORE loading/invoking any driver and write GAP evidence.
        let ref_req = Request::builder()
            .method("POST")
            .uri("/t/t1/c/c1/run-referee")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("csrf=tok&driver=nonexistent-driver"))
            .unwrap();
        let ref_resp = app.clone().oneshot(ref_req).await.unwrap();
        assert_eq!(ref_resp.status(), StatusCode::SEE_OTHER);

        let ev_path = dir.path().join(".evidence/t1/c1.json");
        for _ in 0..40 {
            if ev_path.is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            ev_path.is_file(),
            "precheck should have written GAP evidence receipt"
        );
        let ev: EvidenceFile =
            serde_json::from_str(&fs::read_to_string(&ev_path).unwrap()).unwrap();
        let rec = ev.referee.expect("referee record missing");
        assert_eq!(rec.verdict, RefereeVerdict::Gap);
        assert_eq!(rec.reviewer, "precheck:deterministic");
        assert!(rec.notes.contains("placeholder_proof"));

        // 3. Whole-manuscript seam verification endpoint blocks unfinished .tex before invoking driver
        fs::write(
            dir.path().join("threads/t1/notes/paper.tex"),
            "\\begin{document}\nThis draft has a TODO marker and enough text to pass the length threshold for testing manuscript verification.\n\\end{document}\n",
        )
        .unwrap();
        let ms_req = Request::builder()
            .method("POST")
            .uri("/t/t1/manuscript/verify")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(
                "csrf=tok&file=paper.tex&driver=nonexistent-driver",
            ))
            .unwrap();
        let ms_resp = app.clone().oneshot(ms_req).await.unwrap();
        assert_eq!(ms_resp.status(), StatusCode::SEE_OTHER);

        let ms_ev = crate::manuscript::manuscript_receipt_path(dir.path(), "t1", "notes/paper.tex");
        for _ in 0..40 {
            if ms_ev.is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(ms_ev.is_file(), "manuscript precheck should write receipt");
        let notes_resp = app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/notes?file=paper.tex")
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(notes_resp.status(), StatusCode::OK);
        let nhtml = String::from_utf8(
            notes_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(nhtml.contains("Manuscript seam audit"));
        assert!(nhtml.contains("NEEDS_REVISION"));
        assert!(nhtml.contains("unfinished_marker"));
    }

    #[tokio::test]
    async fn offline_contract_and_html_invariants_hold_across_pages() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(
            dir.path(),
            "t1",
            "c1",
            "Spectral gap claim",
            CardKind::Claim,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/conventions.toml"),
            "[symbols.lap]\nsymbol = '$\\mathcal{L}_G$'\ndefinition = 'Normalized Laplacian'\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Spectral gap claim\"\nconventions = [\"lap\"]\n+++\n\n## Statement\n\n$\\lambda_1(\\mathcal{L}_G) > 0$.\n\n## Proof\n\nDirect bound.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/draft.tex"),
            "\\begin{document}\nUncompiled draft without a PDF file yet.\n\\end{document}\n",
        )
        .unwrap();
        let pdf_src = dir.path().join("book.pdf");
        fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
        crate::library::add_local_pdf(
            dir.path(),
            &pdf_src,
            Some("Book (1990)"),
            Some("book-1990"),
            false,
        )
        .await
        .unwrap();
        crate::library::create_excerpt(
            dir.path(),
            "book-1990",
            "Theorem 1",
            Some("1"),
            Some(1),
            ExcerptStatus::OcrUnverified,
        )
        .unwrap();

        // Embedded CSS must never pull external stylesheets or fonts
        let css_lower = assets::APP_CSS.to_ascii_lowercase();
        assert!(
            !css_lower.contains("http://") && !css_lower.contains("https://"),
            "assets/app.css must remain 100% offline (no external URLs)"
        );

        let st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "tok".into(),
            allowed_hosts: vec!["127.0.0.1:8765".into()],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        let pages = [
            "/t/t1",
            "/t/t1/graph",
            "/graph",
            "/t/t1/c/c1",
            "/t/t1/notes",
            "/t/t1/notes?file=draft.tex",
            "/t/t1/routes",
            "/t/t1/ledger",
            "/t/t1/runs",
            "/library",
            "/library/book-1990",
            "/library/book-1990/e/theorem-1",
        ];

        for uri in pages {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("host", "127.0.0.1:8765")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "page failed: {uri}");
            let html = String::from_utf8(
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap();
            let lower = html.to_ascii_lowercase();

            // 1. Offline asset contract: zero external <script src="http..."> or <link href="http...">
            assert!(
                !lower.contains(r#"<script src="http"#)
                    && !lower.contains(r#"<link rel="stylesheet" href="http"#),
                "external CDN asset leaked on {uri}"
            );

            // 2. Valid inline nesting: no <p> inside <summary class="conv-summary">
            for seg in html.split(r#"class="conv-summary""#).skip(1) {
                let sum_inner = seg.split("</summary>").next().unwrap_or("");
                assert!(
                    !sum_inner.contains("<p>"),
                    "invalid <p> inside .conv-summary on {uri}: {sum_inner}"
                );
            }

            // 3. Every internal <iframe src="/..."> must resolve to HTTP 200 (never a 404 black void)
            let mut rest = html.as_str();
            while let Some(idx) = rest.find("<iframe ") {
                let tag_end = rest[idx..].find('>').map_or(rest.len(), |e| idx + e);
                let tag = &rest[idx..tag_end];
                if let Some(sidx) = tag.find(r#"src=""#) {
                    let after = &tag[sidx + 5..];
                    if let Some(qend) = after.find('"') {
                        let raw_src = &after[..qend];
                        let clean_src = raw_src.split('#').next().unwrap_or(raw_src);
                        if clean_src.starts_with('/') {
                            let ir = app
                                .clone()
                                .oneshot(
                                    Request::builder()
                                        .uri(clean_src)
                                        .header("host", "127.0.0.1:8765")
                                        .body(Body::empty())
                                        .unwrap(),
                                )
                                .await
                                .unwrap();
                            assert_eq!(
                                ir.status(),
                                StatusCode::OK,
                                "broken iframe `{raw_src}` on page `{uri}`"
                            );
                        }
                    }
                }
                rest = &rest[tag_end..];
            }
        }
    }

    #[tokio::test]
    async fn readonly_mode_strips_post_forms_and_rejects_every_mutating_route() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        let pdf_src = dir.path().join("book.pdf");
        fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
        crate::library::add_local_pdf(
            dir.path(),
            &pdf_src,
            Some("Book (1990)"),
            Some("book-1990"),
            false,
        )
        .await
        .unwrap();
        crate::library::create_excerpt(
            dir.path(),
            "book-1990",
            "Theorem 1",
            Some("1"),
            Some(1),
            ExcerptStatus::OcrUnverified,
        )
        .unwrap();

        let ro_st = Arc::new(AppState {
            root: dir.path().canonicalize().unwrap(),
            mode: AccessMode::ReadOnly,
            csrf_token: String::new(),
            allowed_hosts: vec![],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let ro_app = build_router(ro_st);

        // 1. Zero `<form method="post"` rendered on any read-only page
        for uri in [
            "/t/t1",
            "/t/t1/c/c1",
            "/t/t1/notes",
            "/t/t1/routes",
            "/t/t1/ledger",
            "/library",
            "/library/book-1990",
            "/library/book-1990/e/theorem-1",
        ] {
            let resp = ro_app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "ro page failed: {uri}");
            let html = String::from_utf8(
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap()
            .to_ascii_lowercase();
            assert!(
                !html.contains(r#"method="post""#),
                "read-only page `{uri}` unexpectedly rendered a POST form"
            );
        }

        // 2. Every mutating route is unregistered (404/405/403) in ReadOnly mode
        let mutating_posts = [
            "/threads/new",
            "/library/add-arxiv",
            "/library/book-1990/excerpts/new",
            "/library/book-1990/e/theorem-1/save",
            "/library/book-1990/e/theorem-1/verify",
            "/t/t1/cards/new",
            "/t/t1/notes/new",
            "/t/t1/routes/add",
            "/t/t1/routes/update",
            "/t/t1/conventions/save",
            "/t/t1/c/c1/save",
            "/t/t1/c/c1/lifecycle",
            "/t/t1/c/c1/lock-statement",
            "/t/t1/c/c1/links",
            "/t/t1/c/c1/run-check",
            "/t/t1/c/c1/run-referee",
            "/t/t1/c/c1/referee",
            "/t/t1/c/c1/verify",
            "/t/t1/notes/save",
            "/t/t1/manuscript/verify",
            "/t/t1/compile-pdf",
            "/t/t1/cook",
        ];
        for uri in mutating_posts {
            let resp = ro_app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("csrf="))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(
                matches!(
                    resp.status(),
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::FORBIDDEN
                ),
                "mutating route `{uri}` was not blocked in ReadOnly mode (got {})",
                resp.status()
            );
        }
    }

    #[tokio::test]
    async fn claim_diff_and_workspace_fingerprint_detect_edits() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let fp1 = workspace_fingerprint(root);
        let claim_path = root.join("threads/t1/cards/c1.md");
        let orig = fs::read_to_string(&claim_path).unwrap();

        let st = Arc::new(AppState {
            root: root.canonicalize().unwrap(),
            mode: AccessMode::ReadOnly,
            csrf_token: String::new(),
            allowed_hosts: vec![],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // Non-git workspace reports gracefully
        let r0 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1/diff")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r0.status(), StatusCode::OK);
        let b0 =
            String::from_utf8(r0.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(b0.contains("Not a git repository"));

        // Initialize git, commit, then edit claim -> diff endpoint returns colorized +/- lines and fingerprint changes
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["add", "-A"]);
        run_git(&["commit", "-m", "init"]);

        fs::write(&claim_path, format!("{orig}\nAdded proof clarification.\n")).unwrap();
        let fp2 = workspace_fingerprint(root);
        assert_ne!(fp1, fp2);

        let r1 = app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1/diff")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);
        let b1 =
            String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(b1.contains("Uncommitted changes vs HEAD"));
        assert!(b1.contains("diff-add"));
        assert!(b1.contains("Added proof clarification."));
    }

    #[tokio::test]
    async fn referee_prompt_endpoint_and_driver_aware_actions() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        let claim_path = root.join("threads/t1/cards/c1.md");
        let orig = fs::read_to_string(&claim_path).unwrap();
        fs::write(
            &claim_path,
            format!("{orig}\nPRIVATE_NOTE_NOT_FOR_REFEREE\n"),
        )
        .unwrap();

        let st = Arc::new(AppState {
            root: root.canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "tok".into(),
            allowed_hosts: vec![],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // Blind referee prompt endpoint returns text/plain without unhashed Notes
        let rp = app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1/referee-prompt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rp.status(), StatusCode::OK);
        let body =
            String::from_utf8(rp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        assert!(body.contains("## Statement"));
        assert!(body.contains("CRITICAL_ERRORS:"));
        assert!(!body.contains("PRIVATE_NOTE_NOT_FOR_REFEREE"));

        // Actions box with zero runnable drivers omits dead select dropdown and shows copy button
        let ws = Workspace::load(root).unwrap();
        let td = &ws.threads["t1"];
        let ws_eval = evaluate_workspace(&ws);
        let mut empty_drivers = crate::drivers::DriversFile {
            drivers: std::collections::BTreeMap::new(),
        };
        empty_drivers.drivers.insert(
            "missing-cli".into(),
            crate::drivers::DriverConfig::Cli {
                cmd: vec!["autocrank-no-such-bin-xyz".into()],
                stdin_prompt: true,
            },
        );
        let html_none = views::render_claim_workbench(
            &ws,
            td,
            &ws_eval,
            &empty_drivers,
            Some("c1"),
            "all",
            false,
            None,
            None,
            AccessMode::LocalEdit,
            "tok",
        );
        assert!(html_none.contains("Copy blind referee prompt"));
        assert!(!html_none.contains("name=\"driver\""));
        assert!(!html_none.contains("missing-cli"));

        // Actions box with a runnable driver renders the select dropdown with ONLY runnable drivers
        empty_drivers.drivers.insert(
            "local-sh".into(),
            crate::drivers::DriverConfig::Cli {
                cmd: vec!["sh".into()],
                stdin_prompt: true,
            },
        );
        let html_some = views::render_claim_workbench(
            &ws,
            td,
            &ws_eval,
            &empty_drivers,
            Some("c1"),
            "all",
            false,
            None,
            None,
            AccessMode::LocalEdit,
            "tok",
        );
        assert!(html_some.contains("name=\"driver\""));
        assert!(html_some.contains("local-sh (CLI)"));
        assert!(!html_some.contains("missing-cli"));
        assert!(html_some.contains("Copy blind referee prompt"));
    }

    #[tokio::test]
    async fn browser_conventions_editor_and_claim_lifecycle_handlers() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let st = Arc::new(AppState {
            root: root.canonicalize().unwrap(),
            mode: AccessMode::LocalEdit,
            csrf_token: "tok".into(),
            allowed_hosts: vec![],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // Save convention via browser POST
        let r_conv = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/conventions/save")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(
                        "csrf=tok&key=split_field&symbol=%24L%24&definition=Splitting+field&source_notation=D+in+kott5&katex_macro=%5CcL%3D%5Cmathcal%7BL%7D",
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_conv.status(), StatusCode::SEE_OTHER);

        // Save shared workspace convention via browser POST
        let r_shared = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/conventions/save")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(
                        "csrf=tok&scope=shared&key=g_grp&symbol=%24G%24&definition=Reductive+group",
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_shared.status(), StatusCode::SEE_OTHER);

        // Create a definition card via browser POST
        let r_def = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/cards/new")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("csrf=tok&kind=definition&title=Ambient+Setup"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_def.status(), StatusCode::SEE_OTHER);

        // Lock statement via browser POST
        let r_lock = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/c/c1/lock-statement")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("csrf=tok&op=lock"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_lock.status(), StatusCode::SEE_OTHER);

        // Update claim lifecycle via browser POST
        let r_lc = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/c/c1/lifecycle")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("csrf=tok&lifecycle=parked"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_lc.status(), StatusCode::SEE_OTHER);

        let ws = Workspace::load(root).unwrap();
        let cv = &ws.threads["t1"].conventions.symbols["split_field"];
        assert_eq!(cv.symbol, "$L$");
        assert_eq!(cv.definition, "Splitting field");
        assert_eq!(cv.source_notation.as_deref(), Some("D in kott5"));
        assert_eq!(
            cv.katex_macro.as_ref(),
            Some(&("\\cL".to_string(), "\\mathcal{L}".to_string()))
        );
        assert_eq!(ws.conventions.symbols["g_grp"].symbol, "$G$");
        assert_eq!(
            ws.threads["t1"].claims["ambient-setup"].frontmatter.kind,
            CardKind::Definition
        );
        assert!(
            ws.threads["t1"].evidence["c1"]
                .locked_statement_hash
                .is_some()
        );
        assert_eq!(
            ws.threads["t1"].claims["c1"].frontmatter.lifecycle,
            Lifecycle::Parked
        );
    }

    #[tokio::test]
    async fn readonly_hardening_blocks_outbound_proxies_checks_hosts_and_sets_headers() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();

        let st = Arc::new(AppState {
            root: root.canonicalize().unwrap(),
            mode: AccessMode::ReadOnly,
            csrf_token: String::new(),
            allowed_hosts: vec!["127.0.0.1:8765".into(), "math.example.com".into()],
            evidence_lock: AsyncMutex::new(()),
            sync_lock: AsyncMutex::new(()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        });
        let app = build_router(st);

        // 1. Disallowed Host rejected with 403
        let bad_host = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1")
                    .header(header::HOST, "evil.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

        // 2. Allowed --allow-host succeeds and emits CSP + nosniff + SAMEORIGIN + same-origin Referrer-Policy
        let ok_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/library")
                    .header(header::HOST, "math.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);
        assert_eq!(
            ok_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("SAMEORIGIN")
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("same-origin")
        );
        let csp = ok_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains("frame-src 'self'"));
        let lib_html = String::from_utf8(
            ok_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(!lib_html.contains("leansearch.net"));
        assert!(!lib_html.contains("Find arXiv theorems"));

        // 3. Outbound preview-arxiv proxy route is explicitly blocked (403) in ReadOnly mode
        let proxy_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/library/preview-arxiv?id=2412.04241")
                    .header(header::HOST, "math.example.com:443")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(proxy_resp.status(), StatusCode::FORBIDDEN);

        // 4. /sync and /sync/run are omitted at the router boundary in ReadOnly mode
        let sync_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync")
                    .header(header::HOST, "math.example.com:443")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sync_get.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sync_page_survives_broken_thread_toml_conflict_and_redirects_from_workbench() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "conflict-ui", "t1", VerificationMode::Hybrid).unwrap();
        let st = Arc::new(AppState::new(
            dir.path().canonicalize().unwrap(),
            AccessMode::LocalEdit,
            "tok".into(),
            vec!["127.0.0.1:8765".into()],
        ));
        let app = build_router(st);

        // Healthy workspace /sync keeps the full topbar (thread selector + Routes/Conventions/Cook)
        // with live-reload polling disabled (`if (false && ...)`).
        let r_healthy = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync?t=t1")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_healthy.status(), StatusCode::OK);
        let healthy_html = String::from_utf8(
            r_healthy
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(healthy_html.contains("Routes"));
        assert!(healthy_html.contains("Conventions"));
        assert!(healthy_html.contains("Cook"));
        assert!(healthy_html.contains("Select thread"));
        assert!(healthy_html.contains("if (false && typeof fetch"));

        // Simulate MERGE_HEAD with corrupted thread.toml (would otherwise HTTP 500 `load_ws`).
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".git/MERGE_HEAD"), "0123456789abcdef\n").unwrap();
        fs::write(
            dir.path().join("threads/t1/thread.toml"),
            "<<<<<<< HEAD\ntitle = \"A\"\n=======\ntitle = \"B\"\n>>>>>>> origin/main\n",
        )
        .unwrap();

        // Workbench route redirects cleanly to /sync instead of returning plain-text 500!
        let r_wb = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_wb.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            r_wb.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/sync")
        );

        // /sync itself renders HTTP 200 with no /api/version poller!
        let r_sync = app
            .oneshot(
                Request::builder()
                    .uri("/sync")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_sync.status(), StatusCode::OK);
        let html = String::from_utf8(
            r_sync
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains("Sync —"));
        assert!(!html.contains("/api/version"));
    }
}
