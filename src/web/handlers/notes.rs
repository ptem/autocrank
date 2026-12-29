use super::manuscript::{ManuscriptVerifyJobReq, spawn_manuscript_verify_job};
use crate::crystallize::{
    CrystallizeDraft, CrystallizeOpts, CrystallizePlan, CrystallizeRow, SpawnTrailArgs,
    TrailMetaPatch, TrailStatus, apply_plan, dismiss_staged_plan, load_staged_plan,
    parse_trail_meta, preview_plan, revert_figure_to_revision, route_snippet_for_single_card,
    snapshot_figure_revision, spawn_trail_from_note, stage_plan_from_draft,
    update_trail_meta_in_raw,
};
use crate::markdown::escape_html;
use crate::model::{CardKind, CheckKind};
use crate::runners::{
    LabScriptOutcome, LabScriptResolveError, LabScriptRunOpts, compile_pdf_with_sandbox,
    resolve_lab_script_path, run_lab_script,
};
use crate::web::http::{
    form_error_response, json_error, load_ws_api, load_ws_cached, require_thread,
    save_err_response, save_ok_response, serve_pdf_file, verify_mutation, wants_json,
};
use crate::web::state::{
    AppState, JobSlot, append_job_line, claim_active_slot, next_job_id, spawn_registered_job,
};
use crate::web::types::{etag_matches, percent_encode_query};
use crate::web::views;
use crate::workspace::{
    atomic_write_bytes, create_note, is_valid_slug, safe_join, sanitize_flat_note_name,
};
use axum::{
    Form, Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::path::Path;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct NotesQuery {
    file: Option<String>,
    trail: Option<String>,
    f: Option<String>,
    msg: Option<String>,
    err: Option<String>,
    job: Option<String>,
}

pub async fn notes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<NotesQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval().await;
    let drivers = cw.drivers().await;
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.as_deref()
    };
    let chrome = state
        .page_chrome()
        .await
        .with_thread_board_attention(&td.slug, &ws_eval);
    let selected = q.file.as_deref().or(q.trail.as_deref()).or(q.f.as_deref());
    let html = views::render_notes_workbench(views::NotesViewReq {
        ws,
        td,
        ws_eval: &ws_eval,
        drivers: &drivers,
        selected_file: selected,
        flash: q.msg.as_deref(),
        flash_err: q.err.as_deref(),
        active_job,
        chrome,
    });
    Ok(Html(html).into_response())
}

/// Serve local PDFs inline for in-browser viewing (strictly confined to thread dir or repo root).
pub async fn pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, rel)): AxPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state).await?;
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
    Ok(serve_pdf_file(&path, &headers, false).await)
}

#[derive(Deserialize)]
pub struct NewNoteForm {
    csrf: String,
    name: String,
}

pub async fn new_note_handler(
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
    let cached = match state.cached_workspace().await {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Workspace load error: {e}"),
            )
                .into_response();
        }
    };
    if !cached.ws.threads.contains_key(&thread) {
        return (StatusCode::NOT_FOUND, "Unknown thread").into_response();
    }
    match create_note(&state.root, &thread, form.name.trim()) {
        Ok((fname, _)) => Redirect::to(&format!(
            "/t/{thread}/notes?file={}",
            percent_encode_query(&fname)
        ))
        .into_response(),
        Err(e) => form_error_response(
            &headers,
            &format!("/t/{thread}/notes"),
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
pub struct SaveNoteForm {
    csrf: String,
    file: String,
    expected_sha256: String,
    raw_text: String,
}

pub async fn save_note_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<SaveNoteForm>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return save_err_response(&headers, code, msg);
    }
    if !is_valid_slug(&thread) {
        return save_err_response(&headers, StatusCode::BAD_REQUEST, "Invalid thread slug");
    }
    if form.file.contains('/') || form.file.contains('\\') || form.file.trim().is_empty() {
        return save_err_response(&headers, StatusCode::BAD_REQUEST, "Invalid note filename");
    }
    if crate::conventions::is_generated_macros_sidecar(form.file.trim()) {
        return save_err_response(
            &headers,
            StatusCode::BAD_REQUEST,
            "Generated macro sidecars are refreshed automatically from conventions.toml on compile.",
        );
    }
    let allowed_ext = std::path::Path::new(&form.file)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("md")
                || e.eq_ignore_ascii_case("tex")
                || e.eq_ignore_ascii_case("typ")
        });
    if !allowed_ext {
        return save_err_response(
            &headers,
            StatusCode::BAD_REQUEST,
            "Only .md, .tex, and .typ notes can be edited here",
        );
    }
    let path = match crate::fsutil::safe_join_anchored(
        &state.root,
        &format!("threads/{thread}/notes"),
        &form.file,
    ) {
        Ok(p) => p,
        Err(e) => return save_err_response(&headers, StatusCode::BAD_REQUEST, e.to_string()),
    };
    if !path.is_file() {
        return save_err_response(
            &headers,
            StatusCode::NOT_FOUND,
            "Note file not found (it may have been deleted or renamed).",
        );
    }
    let _lock = state.notes_lock.lock().await;
    let existing = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return save_err_response(&headers, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    };
    let disk_sha = crate::merkle::sha256_bytes(&existing);
    if disk_sha != form.expected_sha256 {
        let msg = "Note changed on disk since you opened it (possibly by an agent). Review the diff, overwrite, or reload.";
        if wants_json(&headers) {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "ok": false,
                    "conflict": true,
                    "error": msg,
                    "disk_sha256": disk_sha,
                    "disk_raw": String::from_utf8_lossy(&existing),
                })),
            )
                .into_response();
        }
        return save_err_response(&headers, StatusCode::CONFLICT, msg);
    }
    let normalized = form.raw_text.replace("\r\n", "\n");
    if let Err(e) = crate::workspace::atomic_write_bytes(&path, normalized.as_bytes()) {
        return save_err_response(&headers, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let new_sha = crate::merkle::sha256_bytes(normalized.as_bytes());
    let dest = format!(
        "/t/{thread}/notes?file={}&msg=Saved",
        percent_encode_query(&form.file)
    );
    if wants_json(&headers) {
        return Json(serde_json::json!({
            "ok": true,
            "redirect": dest,
            "sha256": new_sha,
        }))
        .into_response();
    }
    save_ok_response(&headers, &dest)
}

#[derive(Deserialize)]
pub struct CompilePdfForm {
    source: String,
}

pub async fn compile_pdf_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<CompilePdfForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, None).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "invalid thread slug").into_response());
    }
    let ws = load_ws_api(&state).await?;
    match compile_pdf_with_sandbox(
        &ws,
        &thread,
        &form.source,
        crate::sandbox::SandboxOverride::Default,
        Some(state.shutdown_rx()),
    )
    .await
    {
        Ok((pdf, _)) => {
            let pdf_rel = ws
                .threads
                .get(&thread)
                .and_then(|td| pdf.strip_prefix(&td.dir).ok())
                .or_else(|| pdf.strip_prefix(&ws.root).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| {
                    std::path::Path::new(form.source.trim_start_matches('/'))
                        .with_extension("pdf")
                        .to_string_lossy()
                        .replace('\\', "/")
                });
            let pdf_url = format!(
                "/t/{}/pdf/{}",
                percent_encode_query(&thread),
                pdf_rel
                    .split('/')
                    .map(percent_encode_query)
                    .collect::<Vec<_>>()
                    .join("/")
            );
            let trigger_val = serde_json::json!({
                "autocrank:pdf-compiled": {
                    "pdfUrl": pdf_url,
                }
            })
            .to_string();
            let mut hdrs = HeaderMap::new();
            if let Ok(hv) = HeaderValue::from_str(&trigger_val) {
                hdrs.insert("HX-Trigger", hv);
            }
            Ok((
                hdrs,
                Html(format!(
                    r#"<span style="color:var(--success)">Compiled {}. Preview updated.</span>"#,
                    escape_html(
                        pdf.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .as_ref()
                    )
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

#[derive(Deserialize)]
pub struct VerifyManuscriptForm {
    csrf: String,
    file: String,
    driver: String,
}

pub async fn verify_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<VerifyManuscriptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let rel_path = format!("notes/{}", form.file.trim_start_matches("notes/"));
    let start_msg = format!(
        "Starting standalone whole-manuscript seam audit on `{thread}/{rel_path}` via `{}`...",
        form.driver
    );
    let (job_id, _) = spawn_manuscript_verify_job(
        &state,
        ManuscriptVerifyJobReq {
            namespace: thread.clone(),
            rel_path,
            driver: form.driver,
            model: None,
            effort: None,
            start_msg,
        },
    );

    let f_enc = percent_encode_query(&form.file);
    Redirect::to(&format!("/t/{thread}/notes?file={f_enc}&job={job_id}")).into_response()
}

// ---------- Research Lab figure assets, status polling, Copy brief & Crystallize ----------

pub(crate) use crate::fsutil::{MAX_FIGURE_BYTES, find_blocked_external_resource};
const HTML_FIGURE_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";
const HTML_FIGURE_SHELL_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";
const SVG_FIGURE_CSP: &str =
    "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'";

#[derive(Deserialize, Default)]
pub struct NoteAssetQuery {
    view: Option<String>,
}

/// Serve a local figure strictly confined to `threads/<thread>/notes/figures/` (`.svg`, `.png`,
/// `.html`, `<= 5 MiB`). Preserves strict sandbox CSP even on direct top-level tab navigation,
/// wraps `?view=1` `.html` opens in a zero-JS sandboxed iframe shell, and renders a diagnostic
/// banner when `.html` attempts to load an external CDN resource.
pub async fn note_asset_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, rel)): AxPath<(String, String)>,
    Query(q): Query<NoteAssetQuery>,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state).await?;
    let _td = require_thread(&ws, &thread)?;
    let clean = rel.trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") || clean.contains('\\') {
        return Err((StatusCode::BAD_REQUEST, "Invalid figure path").into_response());
    }
    let path = crate::fsutil::safe_join_anchored(
        &ws.root,
        &format!("threads/{thread}/notes/figures"),
        clean,
    )
    .map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "Figure path escapes notes/figures/",
        )
            .into_response()
    })?;
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| (StatusCode::NOT_FOUND, "Figure not found").into_response())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err((StatusCode::NOT_FOUND, "Figure not found").into_response());
    }
    if meta.len() > MAX_FIGURE_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "Figure exceeds 5 MiB size cap",
        )
            .into_response());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "html" | "svg" | "png") {
        return Err((
            StatusCode::FORBIDDEN,
            "Only .html, .svg, and .png figures are served on this endpoint",
        )
            .into_response());
    }
    let bytes = fs::read(&path).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::web::http::internal_err_msg(&state, e, "Failed to read figure"),
        )
            .into_response()
    })?;

    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    match ext.as_str() {
        "html" => {
            hdrs.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            let text = String::from_utf8_lossy(&bytes);
            if let Some((line_no, blocked_url)) = find_blocked_external_resource(&text) {
                hdrs.insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(HTML_FIGURE_CSP),
                );
                let diag = render_cdn_blocked_html(clean, line_no, &blocked_url);
                return Ok((hdrs, diag).into_response());
            }
            if q.view.as_deref() == Some("1") {
                hdrs.insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(HTML_FIGURE_SHELL_CSP),
                );
                let shell = render_sandboxed_figure_shell(&thread, clean);
                return Ok((hdrs, shell).into_response());
            }
            hdrs.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(HTML_FIGURE_CSP),
            );
            Ok((hdrs, bytes).into_response())
        }
        "svg" => {
            hdrs.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("image/svg+xml"),
            );
            hdrs.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(SVG_FIGURE_CSP),
            );
            Ok((hdrs, bytes).into_response())
        }
        _ => {
            hdrs.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            Ok((hdrs, bytes).into_response())
        }
    }
}

fn render_sandboxed_figure_shell(thread: &str, rel: &str) -> String {
    let encoded_rel: String = rel
        .split('/')
        .map(percent_encode_query)
        .collect::<Vec<_>>()
        .join("/");
    let iframe_src = format!("/t/{}/notes/asset/{encoded_rel}", escape_html(thread));
    let title = escape_html(rel);
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title><style>html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:#111317}}iframe{{border:0;width:100vw;height:100vh;display:block}}</style></head><body><iframe sandbox="allow-scripts" referrerpolicy="no-referrer" src="{iframe_src}" title="{title}"></iframe></body></html>"#
    )
}

fn render_cdn_blocked_html(rel: &str, line_no: usize, blocked_url: &str) -> String {
    let rel_e = escape_html(rel);
    let url_e = escape_html(blocked_url);
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><style>
body{{margin:0;padding:16px;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;background:#181b21;color:#e7ebf0;font-size:13px;line-height:1.5}}
.box{{border:1px solid rgba(248,113,113,.65);background:rgba(248,113,113,.12);border-radius:2px;padding:12px}}
.ttl{{font-weight:600;color:#f87171;margin:0 0 6px}}
code{{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;background:#111317;padding:1px 4px;border-radius:2px;color:#e7ebf0}}
</style></head><body><div class="box"><div class="ttl">Offline CSP blocked external resource</div>
<p style="margin:0 0 8px"><code>notes/figures/{rel_e}</code> attempted to load an external resource blocked by <code>sandbox allow-scripts; default-src 'none'</code>:</p>
<p style="margin:0 0 8px">Line {line_no}: <code>{url_e}</code></p>
<p style="margin:0;color:#939eab">Ask your agent to rewrite this as a self-contained single-file HTML widget (vanilla SVG/Canvas2D + inline JSON) or export a static matplotlib <code>.svg</code>/<code>.png</code>.</p></div></body></html>"#
    )
}

#[derive(Deserialize, Default)]
pub struct LabStatusQuery {
    file: Option<String>,
}

/// Lightweight per-trail Lab poll endpoint (returns note SHA, figure mtimes, and staged-plan
/// summary) so Lab soft-refreshes figures and staged banners without invalidating
/// `CachedWorkspace` or triggering full-page reloads on other tabs.
pub async fn lab_status_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<LabStatusQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let td_dir = state.root.join("threads").join(&thread);
    if !td_dir.join("thread.toml").is_file() {
        return Err((StatusCode::NOT_FOUND, "Unknown thread").into_response());
    }
    let file_name = q
        .file
        .as_deref()
        .and_then(|f| sanitize_flat_note_name(f).ok())
        .unwrap_or_else(|| "scratch.md".to_string());
    let note_sha = crate::fsutil::safe_join_anchored(
        &state.root,
        &format!("threads/{thread}/notes"),
        &file_name,
    )
    .ok()
    .and_then(|p| {
        crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES)
            .ok()
    })
    .map(|b| crate::merkle::sha256_bytes(&b))
    .unwrap_or_default();

    let figures = crate::fsutil::verify_anchored_dir_chain(
        &state.root,
        &format!("threads/{thread}/notes/figures"),
    )
    .map(|fig_dir| collect_figure_mtimes(&state.root, &thread, &fig_dir))
    .unwrap_or_default();
    let staged = if let Some(p) = load_staged_plan(&state.root, &thread, &file_name)
        .ok()
        .flatten()
    {
        let prev = match load_ws_cached(&state).await {
            Ok(cw) => preview_plan(&cw.ws, &p, CrystallizeOpts::default()).ok(),
            Err(_) => None,
        };
        Some(serde_json::json!({
            "row_count": p.rows.len(),
            "trail_sha256": p.trail_sha256,
            "triage_ref": p.triage_ref,
            "plan": p,
            "preview": prev,
        }))
    } else {
        None
    };

    let payload = serde_json::json!({
        "thread": thread,
        "file": file_name,
        "note_sha256": note_sha,
        "figures": figures,
        "staged_plan": staged,
    });
    let raw = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    let etag = format!("\"{}\"", &crate::merkle::sha256_bytes(&raw)[..16]);
    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(hv) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, hv);
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| etag_matches(inm, &etag))
    {
        return Ok((StatusCode::NOT_MODIFIED, hdrs).into_response());
    }
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok((hdrs, raw).into_response())
}

pub async fn lab_touchpoints_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<LabStatusQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let cw = crate::web::http::load_ws_cached_api(&state).await?;
    let td = require_thread(&cw.ws, &thread)?;
    let file_name = q
        .file
        .as_deref()
        .and_then(|f| sanitize_flat_note_name(f).ok())
        .unwrap_or_else(|| "scratch.md".to_string());
    let note_raw = td
        .notes
        .iter()
        .find(|n| n.slug == file_name)
        .map(|n| n.raw_text.as_str())
        .unwrap_or("");
    let ws_eval = cw.eval().await;
    let (html, count) =
        views::render_lab_touchpoints_fragment(&cw.ws, td, &ws_eval, note_raw, true);
    Ok(axum::Json(serde_json::json!({
        "ok": true,
        "count": count,
        "html": html,
    }))
    .into_response())
}

const MAX_FIGURE_WALK_DEPTH: usize = 32;

fn collect_figure_mtimes(ws_root: &Path, thread: &str, fig_dir: &Path) -> Vec<serde_json::Value> {
    let rev_map = crate::crystallize::load_thread_figure_revisions(ws_root, thread);
    let mut out = Vec::new();
    collect_figure_mtimes_rec(fig_dir, fig_dir, &rev_map, 0, &mut out);
    out.sort_by(|a, b| a["rel"].as_str().cmp(&b["rel"].as_str()));
    out
}

fn collect_figure_mtimes_rec(
    base: &Path,
    dir: &Path,
    rev_map: &std::collections::BTreeMap<String, Vec<crate::crystallize::FigRevEntry>>,
    depth: usize,
    out: &mut Vec<serde_json::Value>,
) {
    if depth >= MAX_FIGURE_WALK_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            collect_figure_mtimes_rec(base, &p, rev_map, depth + 1, out);
            continue;
        }
        if !p.is_file() {
            continue;
        }
        let Ok(rel_path) = p.strip_prefix(base) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(ext.as_str(), "html" | "svg" | "png") {
            continue;
        }
        let Ok(md) = fs::metadata(&p) else {
            continue;
        };
        let mtime_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let revs = rev_map.get(&rel).map(Vec::as_slice).unwrap_or(&[]);
        let can_revert = crate::crystallize::figure_has_revert_target(revs, &p, md.len());
        out.push(serde_json::json!({
            "rel": rel,
            "ext": ext,
            "mtime_ms": mtime_ms,
            "size": md.len(),
            "rev_count": revs.len(),
            "can_revert": can_revert,
        }));
    }
}

fn snapshot_all_thread_figures(ws_root: &Path, thread: &str) {
    let Ok(fig_dir) = crate::fsutil::verify_anchored_dir_chain(
        ws_root,
        &format!("threads/{thread}/notes/figures"),
    ) else {
        return;
    };
    snapshot_thread_figures_rec(ws_root, thread, &fig_dir, &fig_dir, 0);
}

fn snapshot_thread_figures_rec(
    ws_root: &Path,
    thread: &str,
    base: &Path,
    dir: &Path,
    depth: usize,
) {
    if depth >= MAX_FIGURE_WALK_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            snapshot_thread_figures_rec(ws_root, thread, base, &p, depth + 1);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(ext.as_str(), "html" | "svg" | "png") {
            continue;
        }
        let Ok(rel_path) = p.strip_prefix(base) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if let Ok(bytes) = crate::fsutil::read_regular_file_bounded(&p, MAX_FIGURE_BYTES) {
            let _ = snapshot_figure_revision(ws_root, thread, &rel, &bytes);
        }
    }
}

#[derive(Deserialize)]
pub struct SpawnTrailReq {
    source_note: String,
    title: String,
    #[serde(default)]
    slug_hint: Option<String>,
    #[serde(default)]
    selected_text: String,
    #[serde(default)]
    expected_sha256: Option<String>,
    #[serde(default)]
    raw_trail_buffer: Option<String>,
}

pub async fn spawn_trail_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<SpawnTrailReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let _lock = state.notes_lock.lock().await;
    match spawn_trail_from_note(
        &state.root,
        SpawnTrailArgs {
            thread: &thread,
            source_note: &req.source_note,
            title: &req.title,
            slug_hint: req.slug_hint.as_deref(),
            selected_text: &req.selected_text,
            expected_sha256: req.expected_sha256.as_deref(),
            raw_source_override: req.raw_trail_buffer.as_deref(),
        },
    ) {
        Ok((trail_file, updated_src)) => Json(serde_json::json!({
            "ok": true,
            "trail_file": trail_file,
            "url": crate::web::urls::thread_notes_url(&thread, Some(&trail_file)),
            "updated_source_sha256": crate::merkle::sha256_bytes(updated_src.as_bytes()),
        }))
        .into_response(),
        Err(e) => {
            let status = if e.to_string().contains("changed on disk") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            json_error(status, e.to_string())
        }
    }
}

#[derive(Deserialize)]
pub struct SetTrailStatusReq {
    file: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    hunch: Option<String>,
    #[serde(default)]
    expected_sha256: Option<String>,
    #[serde(default)]
    raw_trail_buffer: Option<String>,
}

pub async fn set_trail_status_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<SetTrailStatusReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let parsed_status = match req.status.as_deref() {
        Some(raw) => match TrailStatus::parse(raw) {
            Some(st) => Some(st),
            None => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid trail status (expected active|succeeded|pruned)",
                );
            }
        },
        None => None,
    };
    if parsed_status.is_none() && req.title.is_none() && req.hunch.is_none() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "at least one of status, title, or hunch is required",
        );
    }
    let Ok(fname) = sanitize_flat_note_name(&req.file) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid note filename");
    };
    if !Path::new(&fname)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "trail metadata is only supported on Markdown (.md) notes",
        );
    }
    let _lock = state.notes_lock.lock().await;
    let Ok(path) =
        crate::fsutil::safe_join_anchored(&state.root, &format!("threads/{thread}/notes"), &fname)
    else {
        return json_error(StatusCode::BAD_REQUEST, "invalid note path");
    };
    let Ok(bytes) = fs::read(&path) else {
        return json_error(StatusCode::NOT_FOUND, "note not found");
    };
    if req.raw_trail_buffer.is_some()
        && req
            .expected_sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "expected_sha256 is required when flushing unsaved edits",
        );
    }
    let disk_sha = crate::merkle::sha256_bytes(&bytes);
    if let Some(want) = req.expected_sha256.as_deref().filter(|s| !s.is_empty())
        && disk_sha != want
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "conflict": true,
                "error": "note changed on disk; save or reload first",
                "disk_sha256": disk_sha,
                "disk_raw": String::from_utf8_lossy(&bytes),
            })),
        )
            .into_response();
    }
    let raw_owned = match req.raw_trail_buffer {
        Some(buf) => buf.replace("\r\n", "\n"),
        None => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let updated = match update_trail_meta_in_raw(
        &fname,
        &raw_owned,
        TrailMetaPatch {
            title: req.title,
            status: parsed_status,
            hunch: req.hunch,
        },
    ) {
        Ok(u) => u,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    if let Err(e) = atomic_write_bytes(&path, updated.as_bytes()) {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let meta = parse_trail_meta(&fname, &updated);
    let new_sha = crate::merkle::sha256_bytes(updated.as_bytes());
    Json(serde_json::json!({
        "ok": true,
        "status": meta.status.as_str(),
        "title": meta.title,
        "hunch": meta.hunch.unwrap_or_default(),
        "raw_text": updated,
        "sha256": new_sha,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct RevertFigureReq {
    rel: String,
    #[serde(default)]
    target_sha: Option<String>,
}

pub async fn revert_figure_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<RevertFigureReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let _lock = state.notes_lock.lock().await;
    match revert_figure_to_revision(&state.root, &thread, &req.rel, req.target_sha.as_deref()) {
        Ok(restored_sha) => {
            let (mtime_ms, size) = crate::fsutil::safe_join_anchored(
                &state.root,
                &format!("threads/{thread}/notes/figures"),
                &req.rel,
            )
            .ok()
            .and_then(|fig_path| fs::symlink_metadata(&fig_path).ok())
            .filter(|md| !md.file_type().is_symlink() && md.is_file())
            .map(|md| {
                let mt = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                (mt, md.len())
            })
            .unwrap_or((0, 0));
            Json(serde_json::json!({
                "ok": true,
                "rel": req.rel,
                "restored_sha": restored_sha,
                "mtime_ms": mtime_ms,
                "size": size,
            }))
            .into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct CrystallizeSingleReq {
    trail_file: String,
    slug: String,
    title: String,
    #[serde(default)]
    kind: CardKind,
    statement: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    attach_script: Option<String>,
    #[serde(default)]
    line_end: Option<usize>,
    #[serde(default)]
    expected_trail_sha256: Option<String>,
    #[serde(default)]
    raw_trail_buffer: Option<String>,
}

pub async fn crystallize_single_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<CrystallizeSingleReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let _lock = state.notes_lock.lock().await;
    if let Err(resp) = verify_dirty_trail_sha(
        &state.root,
        &thread,
        &req.trail_file,
        req.expected_trail_sha256.as_deref(),
        req.raw_trail_buffer.as_deref(),
    ) {
        return resp;
    }
    let ws = match crate::web::http::load_ws_json(&state).await {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let routed = route_snippet_for_single_card(&req.statement);
    let mut notes_merged = req.notes.trim().to_string();
    for line in &routed.notes_lines {
        if !notes_merged.contains(line) {
            if !notes_merged.is_empty() {
                notes_merged.push('\n');
            }
            notes_merged.push_str(line);
        }
    }
    let mut rows = vec![CrystallizeRow::CreateNew {
        slug: req.slug.trim().to_string(),
        title: req.title.trim().to_string(),
        kind: req.kind,
        statement: routed.statement,
        proof: String::new(),
        notes: notes_merged,
        deps: Vec::new(),
        targets: Vec::new(),
        sources: Vec::new(),
        conventions: Vec::new(),
        line_end: req.line_end,
    }];
    if let Some(script_rel) = req
        .attach_script
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let dest = Path::new(script_rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("probe.py")
            .to_string();
        rows.push(CrystallizeRow::AttachCheck {
            target_slug: req.slug.trim().to_string(),
            source_script: script_rel.to_string(),
            dest_name: dest,
            check_id: format!("sanity-{}", crate::workspace::slugify(&req.slug)),
            kind: CheckKind::Sanity,
            description: String::new(),
        });
    }
    let draft = CrystallizeDraft {
        thread: thread.clone(),
        trail_file: req.trail_file.clone(),
        triage_ref: None,
        rows,
    };
    let plan = match stage_plan_from_draft(&ws, draft) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    match apply_plan(
        &ws,
        &plan,
        CrystallizeOpts {
            allow_human_suspect_override: false,
            trail_buffer_override: req.raw_trail_buffer,
        },
    ) {
        Ok(receipt) => Json(serde_json::json!({
            "ok": true,
            "receipt": receipt,
            "routed_tokens": routed.routed_tokens,
        }))
        .into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct CrystallizeApplyReq {
    plan: CrystallizePlan,
    #[serde(default)]
    allow_suspect_override: bool,
    #[serde(default)]
    expected_trail_sha256: Option<String>,
    #[serde(default)]
    raw_trail_buffer: Option<String>,
}

pub async fn crystallize_apply_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<CrystallizeApplyReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    if req.plan.thread != thread {
        return json_error(
            StatusCode::BAD_REQUEST,
            "plan thread does not match route thread",
        );
    }
    let _lock = state.notes_lock.lock().await;
    if let Err(resp) = verify_dirty_trail_sha(
        &state.root,
        &thread,
        &req.plan.trail_file,
        req.expected_trail_sha256.as_deref(),
        req.raw_trail_buffer.as_deref(),
    ) {
        return resp;
    }
    let ws = match crate::web::http::load_ws_json(&state).await {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let opts = CrystallizeOpts {
        allow_human_suspect_override: req.allow_suspect_override,
        trail_buffer_override: req.raw_trail_buffer,
    };
    let prev = match preview_plan(&ws, &req.plan, opts.clone()) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    if !prev.stale_preconditions.is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(
                serde_json::json!({ "ok": false, "error": "stale preconditions", "preview": prev }),
            ),
        )
            .into_response();
    }
    if prev.has_blockers() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "plan has blockers", "preview": prev })),
        )
            .into_response();
    }
    match apply_plan(&ws, &req.plan, opts) {
        Ok(receipt) => {
            let _ = dismiss_staged_plan(&state.root, &thread, &req.plan.trail_file);
            Json(serde_json::json!({ "ok": true, "receipt": receipt })).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct CrystallizeDismissReq {
    trail_file: String,
}

pub async fn crystallize_dismiss_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<CrystallizeDismissReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let _lock = state.notes_lock.lock().await;
    match dismiss_staged_plan(&state.root, &thread, &req.trail_file) {
        Ok(removed) => {
            Json(serde_json::json!({ "ok": true, "dismissed": removed })).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

/// Pure read-only verification that an incoming unsaved buffer matches the current file on disk.
/// Never mutates disk prior to atomic crystallization commit.
fn verify_dirty_trail_sha(
    ws_root: &Path,
    thread: &str,
    trail_file: &str,
    expected_sha: Option<&str>,
    raw_buf: Option<&str>,
) -> Result<(), Response> {
    if raw_buf.is_none() {
        return Ok(());
    }
    let Some(want) = expected_sha.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "expected_trail_sha256 is required when flushing unsaved trail edits",
        ));
    };
    let safe = sanitize_flat_note_name(trail_file)
        .map_err(|e| json_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    let path =
        crate::fsutil::safe_join_anchored(ws_root, &format!("threads/{thread}/notes"), &safe)
            .map_err(|e| json_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    let existing = fs::read(&path).map_err(|e| json_error(StatusCode::NOT_FOUND, e.to_string()))?;
    if crate::merkle::sha256_bytes(&existing) != want {
        return Err(json_error(
            StatusCode::CONFLICT,
            "trail changed on disk while you had unsaved edits; resolve conflict before promoting",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct RunLabScriptReq {
    rel: String,
}

pub async fn run_lab_script_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Json(req): Json<RunLabScriptReq>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&thread) {
        return json_error(StatusCode::BAD_REQUEST, "invalid thread slug");
    }
    let ws = match crate::web::http::load_ws_json(&state).await {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let Some(td) = ws.threads.get(&thread) else {
        return json_error(StatusCode::NOT_FOUND, format!("unknown thread `{thread}`"));
    };
    let resolved = match resolve_lab_script_path(&ws, td, &req.rel) {
        Ok(r) => r,
        Err(LabScriptResolveError::NotFound(msg)) => {
            return json_error(StatusCode::NOT_FOUND, msg);
        }
        Err(LabScriptResolveError::Invalid(msg)) => {
            return json_error(StatusCode::BAD_REQUEST, msg);
        }
    };

    let sb_cfg = crate::sandbox::load_effective_sandbox_config(Some(&ws.root));
    let (backend, net_policy) = match crate::sandbox::resolve_lab_sandbox_posture(&sb_cfg) {
        Ok(pair) => pair,
        Err(e) => return json_error(StatusCode::FORBIDDEN, e.to_string()),
    };
    let sandboxed = backend != crate::sandbox::SandboxBackend::None;
    let allow_net = net_policy == crate::sandbox::NetworkPolicy::AllowAll;

    let job_id = next_job_id("lab-script");
    let active_key = format!("lab-script:{thread}:{}", resolved.norm_rel);
    let active_guard =
        match claim_active_slot(&state, JobSlot::Generic { key: active_key }, &job_id) {
            Ok(g) => g,
            Err(existing_id) => {
                return (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": format!("notes/scripts/{} is already running", resolved.norm_rel),
                        "job_id": existing_id,
                    })),
                )
                    .into_response();
            }
        };
    let Ok(permit) = Arc::clone(&state.lab_script_sem).try_acquire_owned() else {
        drop(active_guard);
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "At most 2 Lab scripts can run at once; wait or stop an active run.",
        );
    };

    let initial = format!(
        "[autocrank] running notes/scripts/{} ({})",
        resolved.norm_rel,
        if sandboxed {
            if allow_net {
                "sandboxed: read-only workspace, network allowed"
            } else {
                "sandboxed: read-only workspace, offline"
            }
        } else {
            "unsandboxed"
        }
    );
    let rel_resp = resolved.norm_rel.clone();
    let thread_bg = thread.clone();
    spawn_registered_job(
        &state,
        job_id.clone(),
        active_guard,
        true,
        Some(initial),
        move |ctx| async move {
            let _permit = permit;
            let st_bg = ctx.state;
            let jid_bg = ctx.job_id;
            let Some(cancel_rx) = ctx.cancel_rx else {
                return;
            };
            let Some(td_bg) = ws.threads.get(&thread_bg) else {
                append_job_line(
                    &st_bg,
                    &jid_bg,
                    format!("[error] unknown thread `{thread_bg}`"),
                );
                return;
            };
            let st_line = Arc::clone(&st_bg);
            let jid_line = jid_bg.clone();
            {
                let _lock = st_bg.notes_lock.lock().await;
                let ws_root_snap = ws.root.clone();
                let th_snap = thread_bg.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    snapshot_all_thread_figures(&ws_root_snap, &th_snap);
                })
                .await;
            }
            let res = run_lab_script(
                &ws,
                td_bg,
                &resolved,
                LabScriptRunOpts {
                    cancel_rx: Some(cancel_rx),
                    ..LabScriptRunOpts::default()
                },
                move |stream_tag, line| {
                    // Always prefix child output so raw stdout/stderr can never spoof `[done]` / `[error]`.
                    let prefixed = if stream_tag == "stderr" {
                        format!("[stderr] {line}")
                    } else {
                        format!("  {line}")
                    };
                    append_job_line(&st_line, &jid_line, prefixed);
                },
            )
            .await;
            {
                let _lock = st_bg.notes_lock.lock().await;
                let ws_root_snap = ws.root.clone();
                let th_snap = thread_bg.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    snapshot_all_thread_figures(&ws_root_snap, &th_snap);
                })
                .await;
            }

            let terminal = match res {
                Ok(report) => match report.outcome {
                    LabScriptOutcome::Exited(0) => {
                        let mode_tag = if report.sandboxed {
                            report.backend.label()
                        } else {
                            "local"
                        };
                        format!("[done] exit=0 ({}ms, {mode_tag})", report.duration_ms)
                    }
                    LabScriptOutcome::Exited(code) => {
                        if report.sandboxed {
                            append_job_line(
                                &st_bg,
                                &jid_bg,
                                format!(
                                    "[stderr] {}",
                                    crate::sandbox::sandbox_lab_nonzero_exit_hint(
                                        report.allow_network
                                    )
                                ),
                            );
                        }
                        format!("[error] exit={code} ({}ms)", report.duration_ms)
                    }
                    LabScriptOutcome::TimedOut => {
                        format!("[error] timed out after {}ms", report.duration_ms)
                    }
                    LabScriptOutcome::Cancelled => {
                        format!("[error] cancelled ({}ms)", report.duration_ms)
                    }
                    LabScriptOutcome::OutputLimitExceeded {
                        is_stderr,
                        limit_bytes,
                    } => {
                        let stream = if is_stderr { "stderr" } else { "stdout" };
                        format!(
                            "[error] {stream} limit exceeded ({limit_bytes} bytes); script terminated"
                        )
                    }
                },
                Err(e) => format!("[error] {e}"),
            };
            append_job_line(&st_bg, &jid_bg, terminal);
        },
    );

    let encoded_jid = percent_encode_query(&job_id);
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "job_id": job_id,
            "rel": rel_resp,
            "sandboxed": sandboxed,
            "stream_url": format!("/api/jobs/{encoded_jid}/stream"),
            "cancel_url": format!("/api/jobs/{encoded_jid}/cancel"),
        })),
    )
        .into_response()
}
