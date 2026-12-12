pub mod assets;
mod handlers;
pub mod state;
pub mod views;

#[cfg(test)]
mod tests;

pub use state::{ActiveJobInfo, AppState, generate_csrf_token};
pub(crate) use state::{
    append_job_line, is_job_running, json_for_script, lock_jobs, next_job_id, percent_encode_query,
    register_job, snapshot_active_referee_details, snapshot_active_referees, try_claim_active_job,
};

use crate::workspace::Workspace;
use anyhow::Result;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{MethodRouter, get, post},
};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;
use views::AccessMode;

fn split_host_port(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix('[') {
        if let Some(close) = after_open.find(']') {
            let host = &trimmed[..close + 2];
            let port = after_open[close + 1..].strip_prefix(':');
            return (host, port);
        }
        return (trimmed, None);
    }
    if let Some((h, p)) = trimmed.rsplit_once(':')
        && !h.contains(':')
        && !p.is_empty()
        && p.bytes().all(|b| b.is_ascii_digit())
    {
        return (h, Some(p));
    }
    (trimmed, None)
}

fn is_host_allowed(allowed_hosts: &[String], host: &str) -> bool {
    if allowed_hosts.is_empty() {
        return true;
    }
    let (inc_host, inc_port) = split_host_port(host);
    allowed_hosts.iter().any(|a| {
        if a.eq_ignore_ascii_case(host) {
            return true;
        }
        let (al_host, al_port) = split_host_port(a);
        if !al_host.eq_ignore_ascii_case(inc_host) {
            return false;
        }
        match (al_port, inc_port) {
            (None, Some("80" | "443")) | (Some("80" | "443"), None) => true,
            (Some(ap), Some(ip)) => ap == ip,
            (None, None) => true,
            _ => false,
        }
    })
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn validate_serve_bind_policy(host: &str, mode: AccessMode) -> Result<()> {
    if !mode.is_read_only() && !is_loopback_host(host) {
        anyhow::bail!(
            "refusing to bind LocalEdit server on non-loopback host `{host}` (LAN callers would have unauthenticated access to local commands). Bind a loopback address (`127.0.0.1`, `::1`, or `localhost`, with SSH port forwarding for remote editing) or pass `--read-only` for shared hosting."
        );
    }
    Ok(())
}

fn url_host_port_allowed(allowed_hosts: &[String], raw_url: &str) -> bool {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| {
            let h = u.host_str()?;
            let hp = match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_string(),
            };
            Some(is_host_allowed(allowed_hosts, &hp))
        })
        .unwrap_or(false)
}

fn validate_host_header(
    allowed_hosts: &[String],
    headers: &HeaderMap,
) -> Result<(), (StatusCode, String)> {
    if allowed_hosts.is_empty() {
        return Ok(());
    }
    let Some(raw) = headers.get(header::HOST) else {
        return Err((StatusCode::FORBIDDEN, "Missing Host header".into()));
    };
    let Ok(host) = raw.to_str() else {
        return Err((StatusCode::FORBIDDEN, "Invalid Host header".into()));
    };
    if !is_host_allowed(allowed_hosts, host) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Disallowed Host header: {host}"),
        ));
    }
    Ok(())
}

async fn security_headers_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Err(err) = validate_host_header(&state.allowed_hosts, req.headers()) {
        return err.into_response();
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

    validate_host_header(&state.allowed_hosts, headers)?;

    if let Some(raw_origin) = headers.get(header::ORIGIN) {
        let Ok(origin) = raw_origin.to_str() else {
            return Err((
                StatusCode::FORBIDDEN,
                "Invalid non-ASCII Origin header".into(),
            ));
        };
        if !url_host_port_allowed(&state.allowed_hosts, origin) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Cross-origin POST rejected: {origin}"),
            ));
        }
    } else if let Some(raw_referer) = headers.get(header::REFERER) {
        let Ok(referer) = raw_referer.to_str() else {
            return Err((
                StatusCode::FORBIDDEN,
                "Invalid non-ASCII Referer header".into(),
            ));
        };
        if !url_host_port_allowed(&state.allowed_hosts, referer) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Cross-origin Referer rejected: {referer}"),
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

fn wants_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("application/json"))
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("text/html"))
}

fn form_error_response(
    headers: &HeaderMap,
    redirect_base: &str,
    status: StatusCode,
    msg: impl AsRef<str>,
) -> Response {
    let msg = msg.as_ref();
    if wants_html(headers) {
        let clipped: String = msg.chars().take(280).collect();
        let sep = if redirect_base.contains('?') {
            '&'
        } else {
            '?'
        };
        let url = format!("{redirect_base}{sep}err={}", percent_encode_query(&clipped));
        Redirect::to(&url).into_response()
    } else {
        (status, msg.to_string()).into_response()
    }
}

fn save_ok_response(headers: &HeaderMap, redirect_url: &str) -> Response {
    if wants_json(headers) {
        axum::Json(serde_json::json!({ "ok": true, "redirect": redirect_url })).into_response()
    } else {
        Redirect::to(redirect_url).into_response()
    }
}

fn save_err_response(headers: &HeaderMap, status: StatusCode, msg: impl Into<String>) -> Response {
    let msg = msg.into();
    if wants_json(headers) {
        (
            status,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response()
    } else {
        (status, msg).into_response()
    }
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (
        status,
        axum::Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

fn verify_mutation_json(
    state: &AppState,
    headers: &HeaderMap,
    form_csrf: Option<&str>,
) -> Result<(), Response> {
    verify_mutation(state, headers, form_csrf).map_err(|(code, msg)| json_error(code, msg))
}

/// Single-source table of every LocalEdit-only route mounted by `build_router`.
/// Drives both the live Axum router and the automated ReadOnly / CSRF security sweeps in `tests`.
fn local_edit_routes() -> Vec<(&'static str, Method, MethodRouter<Arc<AppState>>)> {
    use handlers::{jobs, ledger, library, notes, settings, stats, swarm, sync, workbench};

    vec![
        (
            "/threads/new",
            Method::POST,
            post(workbench::new_thread_handler),
        ),
        (
            "/library/add-arxiv",
            Method::POST,
            post(library::library_add_arxiv_handler),
        ),
        (
            "/library/add-source",
            Method::POST,
            post(library::library_add_source_handler),
        ),
        (
            "/library/{source}/edit",
            Method::POST,
            post(library::library_edit_source_handler),
        ),
        (
            "/library/{source}/excerpts/new",
            Method::POST,
            post(library::library_new_excerpt_handler),
        ),
        (
            "/library/{source}/excerpts/verify-all",
            Method::POST,
            post(library::library_verify_all_excerpts_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/save",
            Method::POST,
            post(library::library_save_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/verify",
            Method::POST,
            post(library::library_verify_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/suspect",
            Method::POST,
            post(library::library_suspect_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/audit",
            Method::POST,
            post(library::library_audit_excerpt_handler),
        ),
        (
            "/t/{thread}/cards/new",
            Method::POST,
            post(workbench::new_claim_handler),
        ),
        (
            "/t/{thread}/cards/new-dead-end",
            Method::POST,
            post(workbench::new_dead_end_handler),
        ),
        (
            "/t/{thread}/notes/new",
            Method::POST,
            post(notes::new_note_handler),
        ),
        (
            "/t/{thread}/conventions/save",
            Method::POST,
            post(ledger::save_convention_handler),
        ),
        (
            "/t/{thread}/conventions/delete",
            Method::POST,
            post(ledger::delete_convention_handler),
        ),
        (
            "/t/{thread}/conventions/promote",
            Method::POST,
            post(ledger::promote_convention_handler),
        ),
        (
            "/t/{thread}/c/{claim}/save",
            Method::POST,
            post(workbench::save_claim_handler),
        ),
        (
            "/t/{thread}/c/{claim}/lifecycle",
            Method::POST,
            post(workbench::set_claim_lifecycle_handler),
        ),
        (
            "/t/{thread}/c/{claim}/priority",
            Method::POST,
            post(workbench::set_priority_handler),
        ),
        (
            "/t/{thread}/c/{claim}/kind",
            Method::POST,
            post(workbench::set_card_kind_handler),
        ),
        (
            "/t/{thread}/c/{claim}/lock-statement",
            Method::POST,
            post(workbench::lock_statement_handler),
        ),
        (
            "/t/{thread}/c/{claim}/links",
            Method::POST,
            post(workbench::update_claim_links_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-check",
            Method::POST,
            post(workbench::run_check_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-referee",
            Method::POST,
            post(workbench::run_referee_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-fidelity",
            Method::POST,
            post(workbench::run_fidelity_handler),
        ),
        (
            "/t/{thread}/c/{claim}/referee",
            Method::POST,
            post(workbench::record_referee_handler),
        ),
        (
            "/t/{thread}/c/{claim}/verify",
            Method::POST,
            post(workbench::verify_claim_handler),
        ),
        (
            "/t/{thread}/notes/save",
            Method::POST,
            post(notes::save_note_handler),
        ),
        (
            "/t/{thread}/manuscript/verify",
            Method::POST,
            post(notes::verify_manuscript_handler),
        ),
        (
            "/t/{thread}/compile-pdf",
            Method::POST,
            post(notes::compile_pdf_handler),
        ),
        (
            "/t/{thread}/api/preview",
            Method::POST,
            post(workbench::preview_claim_handler),
        ),
        (
            "/t/{thread}/api/preview-md",
            Method::POST,
            post(workbench::preview_md_handler),
        ),
        (
            "/t/{thread}/api/preview-excerpt",
            Method::POST,
            post(workbench::preview_excerpt_handler),
        ),
        (
            "/api/jobs/{job_id}/stream",
            Method::GET,
            get(jobs::stream_job_handler),
        ),
        (
            "/api/referee-status",
            Method::GET,
            get(workbench::referee_status_handler),
        ),
        (
            "/api/swarm/start",
            Method::POST,
            post(swarm::start_swarm_handler),
        ),
        (
            "/api/swarm/status",
            Method::GET,
            get(swarm::swarm_status_handler),
        ),
        (
            "/api/swarm/preflight",
            Method::GET,
            get(swarm::swarm_preflight_handler),
        ),
        (
            "/api/swarm/cooldowns/clear",
            Method::POST,
            post(swarm::swarm_clear_cooldowns_handler),
        ),
        (
            "/api/swarm/commit-workspace",
            Method::POST,
            post(swarm::swarm_commit_workspace_handler),
        ),
        (
            "/api/swarm/dismiss",
            Method::POST,
            post(swarm::swarm_dismiss_handler),
        ),
        (
            "/api/swarm/{id}/cancel",
            Method::POST,
            post(swarm::swarm_cancel_handler),
        ),
        (
            "/api/swarm/{id}/stream/{thread}/{card}",
            Method::GET,
            get(swarm::swarm_stream_handler),
        ),
        (
            "/api/swarm/{id}/land/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_land_handler),
        ),
        (
            "/api/swarm/{id}/fidelity/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_fidelity_handler),
        ),
        (
            "/api/swarm/{id}/discard/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_discard_handler),
        ),
        ("/sync", Method::GET, get(sync::sync_page_handler)),
        ("/sync/check", Method::POST, post(sync::sync_check_handler)),
        ("/sync/run", Method::POST, post(sync::sync_run_handler)),
        (
            "/sync/resolve",
            Method::POST,
            post(sync::sync_resolve_handler),
        ),
        ("/sync/abort", Method::POST, post(sync::sync_abort_handler)),
        ("/stats", Method::GET, get(stats::stats_page_handler)),
        (
            "/settings",
            Method::GET,
            get(settings::settings_page_handler),
        ),
        (
            "/settings/local",
            Method::POST,
            post(settings::save_local_settings_handler),
        ),
        (
            "/settings/driver",
            Method::POST,
            post(settings::save_driver_handler),
        ),
        (
            "/settings/workspace",
            Method::POST,
            post(settings::save_workspace_settings_handler),
        ),
        (
            "/settings/runner",
            Method::POST,
            post(settings::save_runner_handler),
        ),
        (
            "/settings/thread",
            Method::POST,
            post(settings::save_thread_settings_handler),
        ),
    ]
}

#[cfg(test)]
fn local_edit_route_specs() -> Vec<(&'static str, Method)> {
    local_edit_routes()
        .into_iter()
        .map(|(path, method, _)| (path, method))
        .collect()
}

pub fn build_router(state: Arc<AppState>) -> Router {
    use handlers::{ledger, library, notes, routes, workbench};

    let read_routes = Router::new()
        .route("/", get(workbench::index_redirect))
        .route("/graph", get(workbench::workspace_graph_handler))
        .route(
            "/signoff-modal",
            get(workbench::workspace_signoff_modal_handler),
        )
        .route("/t/{thread}", get(workbench::thread_workbench_handler))
        .route("/t/{thread}/graph", get(workbench::thread_graph_handler))
        .route(
            "/t/{thread}/signoff-modal",
            get(workbench::thread_signoff_modal_handler),
        )
        .route("/t/{thread}/c/{claim}", get(workbench::workbench_handler))
        .route(
            "/t/{thread}/c/{claim}/signoff-modal",
            get(workbench::card_signoff_modal_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/preview-drawer",
            get(workbench::card_preview_drawer_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/diff",
            get(workbench::claim_diff_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/referee-prompt",
            get(workbench::referee_prompt_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/context-prompt",
            get(workbench::context_prompt_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/fidelity-prompt",
            get(workbench::fidelity_prompt_handler),
        )
        .route("/t/{thread}/notes", get(notes::notes_handler))
        .route("/t/{thread}/routes", get(routes::routes_handler))
        .route("/t/{thread}/ledger", get(ledger::ledger_handler))
        .route("/t/{thread}/pdf/{*path}", get(notes::pdf_handler))
        .route("/api/version", get(workspace_version_handler))
        .route("/library", get(library::library_index_handler))
        .route("/library/{source}", get(library::library_source_handler))
        .route(
            "/library/{source}/preview-drawer",
            get(library::source_preview_drawer_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}",
            get(library::library_excerpt_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}/preview-drawer",
            get(library::excerpt_preview_drawer_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}/context-prompt",
            get(library::library_excerpt_context_prompt_handler),
        )
        .route("/library/pdf/{source}", get(library::library_pdf_handler))
        .route("/favicon.svg", get(assets::serve_favicon_svg))
        .route("/apple-touch-icon.png", get(assets::serve_apple_touch_icon))
        .route("/assets/favicon-32.png", get(assets::serve_favicon_png))
        .route("/assets/wordmark.svg", get(assets::serve_wordmark_svg))
        .route("/assets/icon.svg", get(assets::serve_icon_svg))
        .route("/assets/spinner.svg", get(assets::serve_spinner_svg))
        .route(
            "/assets/spinner-compact.svg",
            get(assets::serve_spinner_compact_svg),
        )
        .route("/assets/swarm-icon.svg", get(assets::serve_swarm_icon_svg))
        .route("/assets/babel.jpg", get(assets::serve_babel_jpg))
        .route("/assets/app.css", get(assets::serve_app_css))
        .route("/assets/htmx.min.js", get(assets::serve_htmx))
        .route("/assets/katex.min.js", get(assets::serve_katex_js))
        .route("/assets/katex.min.css", get(assets::serve_katex_css))
        .route(
            "/assets/auto-render.min.js",
            get(assets::serve_katex_autorender),
        )
        .route("/assets/fonts/{name}", get(assets::serve_katex_font));

    let router = if state.mode.is_read_only() {
        read_routes
    } else {
        local_edit_routes()
            .into_iter()
            .fold(read_routes, |r, (path, _, handler)| r.route(path, handler))
    };

    router
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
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
    validate_serve_bind_policy(host, mode)?;
    let trimmed_host = host.trim();
    let bare_host = trimmed_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed_host);
    let listener = if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
        tokio::net::TcpListener::bind(std::net::SocketAddr::new(ip, port)).await?
    } else {
        tokio::net::TcpListener::bind((bare_host, port)).await?
    };
    let actual_port = listener.local_addr()?.port();
    let csrf_token = generate_csrf_token();
    let formatted_host = match bare_host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
        _ => bare_host.to_string(),
    };
    let mut allowed_hosts = vec![
        format!("{formatted_host}:{actual_port}"),
        format!("localhost:{actual_port}"),
        format!("127.0.0.1:{actual_port}"),
        format!("[::1]:{actual_port}"),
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
        "autocrank server listening on http://{formatted_host}:{actual_port} ({})",
        if mode.is_read_only() {
            "READ-ONLY"
        } else {
            "local edit + CSRF protected"
        }
    );
    if !mode.is_read_only()
        && let Ok(ws_boot) = Workspace::load(&root)
    {
        let all_claims: Vec<(String, String)> = ws_boot
            .threads
            .iter()
            .flat_map(|(ts, td)| {
                td.claims
                    .iter()
                    .filter(|(_, d)| d.frontmatter.kind == crate::model::CardKind::Claim)
                    .map(move |(cid, _)| (ts.clone(), cid.clone()))
            })
            .collect();
        let env_pre = crate::swarm::inspect_targets_env_preflight(&ws_boot, &all_claims);
        for b in &env_pre.blockers {
            println!(
                "[env] [warn] {}{}",
                b.message,
                b.fix_hint
                    .as_deref()
                    .map(|h| format!(" {h}"))
                    .unwrap_or_default()
            );
        }
        for w in &env_pre.warnings {
            println!(
                "[env] [note] {}{}",
                w.message,
                w.fix_hint
                    .as_deref()
                    .map(|h| format!(" {h}"))
                    .unwrap_or_default()
            );
        }
    }
    let _ = std::io::Write::flush(&mut std::io::stdout());
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------- Read routes ----------

/// Full-page GET and HTML form POST workspace loader: redirects with `303 See Other` to `/sync`
/// while an active Git merge conflict (`MERGE_HEAD`) breaks workspace TOML/card parsing.
fn load_ws(state: &AppState) -> Result<Workspace, Response> {
    Workspace::load(&state.root).map_err(|e| {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            Redirect::to("/sync").into_response()
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    })
}

fn merge_conflict_api_response() -> Response {
    (
        StatusCode::CONFLICT,
        "Workspace has an unresolved Git merge conflict. Open /sync to resolve.",
    )
        .into_response()
}

/// Non-page API, prompt, drawer, modal, PDF, and HTMX workspace loader: returns `409 Conflict`
/// instead of redirecting to `/sync` HTML when `MERGE_HEAD` breaks workspace parsing.
fn load_ws_api(state: &AppState) -> Result<Workspace, Response> {
    Workspace::load(&state.root).map_err(|e| {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            merge_conflict_api_response()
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

pub(super) fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    fn norm(s: &str) -> &str {
        let t = s.trim();
        t.strip_prefix("W/").unwrap_or(t)
    }
    let target = norm(etag);
    if_none_match
        .split(',')
        .any(|part| part.trim() == "*" || norm(part) == target)
}

pub(super) fn is_partial_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-autocrank-partial")
        .and_then(|v| v.to_str().ok())
        == Some("1")
}

pub(super) fn html_partial_vary(html: String) -> Response {
    (
        [
            (
                header::VARY,
                HeaderValue::from_static("X-Autocrank-Partial"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        axum::response::Html(html),
    )
        .into_response()
}

pub(super) fn json_partial_vary<T: serde::Serialize>(payload: T) -> Response {
    (
        [
            (
                header::VARY,
                HeaderValue::from_static("X-Autocrank-Partial"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        axum::Json(payload),
    )
        .into_response()
}

fn serve_pdf_file(
    path: &std::path::Path,
    req_headers: &HeaderMap,
    immutable_blob: bool,
) -> Response {
    let cache_ctrl = if immutable_blob {
        HeaderValue::from_static("private, max-age=3600")
    } else {
        HeaderValue::from_static("private, no-cache")
    };
    let etag = fs::metadata(path).ok().map(|md| {
        let (secs, nanos) = md
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        format!("W/\"{}-{}-{}\"", md.len(), secs, nanos)
    });
    if let Some(ref tag) = etag
        && req_headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|inm| etag_matches(inm, tag))
    {
        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::CACHE_CONTROL, cache_ctrl);
        if let Ok(v) = HeaderValue::from_str(tag) {
            hdrs.insert(header::ETAG, v);
        }
        return (StatusCode::NOT_MODIFIED, hdrs).into_response();
    }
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
            hdrs.insert(header::CACHE_CONTROL, cache_ctrl);
            if let Some(ref tag) = etag
                && let Ok(v) = HeaderValue::from_str(tag)
            {
                hdrs.insert(header::ETAG, v);
            }
            (hdrs, bytes).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

const MAX_FINGERPRINT_DEPTH: usize = 32;

fn hash_dir_metadata(
    dir: &std::path::Path,
    depth: usize,
    hasher: &mut std::collections::hash_map::DefaultHasher,
) {
    use std::hash::Hash;
    if depth > MAX_FINGERPRINT_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            ".git"
                | "blobs"
                | "cache"
                | "target"
                | ".autocrank-worktrees"
                | ".lake"
                | "build"
                | "__pycache__"
                | ".venv"
                | ".direnv"
                | "node_modules"
        ) {
            continue;
        }
        name.hash(hasher);
        // Use `symlink_metadata` so directory symlinks (including cycles) are hashed
        // as metadata without recursing into their targets.
        if let Ok(md) = fs::symlink_metadata(&p) {
            let ft = md.file_type();
            if ft.is_dir() {
                hash_dir_metadata(&p, depth + 1, hasher);
            } else {
                ft.is_symlink().hash(hasher);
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
    for rel in [
        "project.toml",
        "conventions.toml",
        "library/index.toml",
        "lakefile.toml",
        "lakefile.lean",
        "lean-toolchain",
    ] {
        let p = root.join(rel);
        if let Ok(md) = fs::symlink_metadata(&p) {
            rel.hash(&mut hasher);
            md.file_type().is_symlink().hash(&mut hasher);
            md.len().hash(&mut hasher);
            if let Ok(m) = md.modified()
                && let Ok(dur) = m.duration_since(std::time::UNIX_EPOCH)
            {
                dur.as_secs().hash(&mut hasher);
                dur.subsec_nanos().hash(&mut hasher);
            }
        }
    }
    for sub in [
        "threads",
        "formal",
        "library/excerpts",
        "library/transcripts",
        ".evidence",
        ".ledger/runs",
    ] {
        hash_dir_metadata(&root.join(sub), 0, &mut hasher);
    }
    hasher.finish()
}

async fn workspace_version_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let root = state.root.clone();
    let fp = tokio::task::spawn_blocking(move || workspace_fingerprint(&root))
        .await
        .unwrap_or(0);
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!("{fp:016x}"),
    )
}
