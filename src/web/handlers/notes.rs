use crate::crystallize::{
    CrystallizeDraft, CrystallizeOpts, CrystallizePlan, CrystallizeRow, SpawnTrailArgs,
    TrailStatus, apply_plan, dismiss_staged_plan, load_staged_plan, preview_plan,
    revert_figure_to_revision, route_snippet_for_single_card, set_trail_status_in_raw,
    snapshot_figure_revision, spawn_trail_from_note, stage_plan_from_draft,
};
use crate::manuscript::{VerifyManuscriptOptions, verify_manuscript_with_options};
use crate::markdown::escape_html;
use crate::model::{CardKind, CheckKind};
use crate::runners::{
    LabScriptOutcome, LabScriptResolveError, LabScriptRunOpts, bwrap_sandbox_available,
    compile_pdf, resolve_lab_script_path, run_lab_script,
};
use crate::web::http::{
    form_error_response, load_ws_api, load_ws_cached, require_thread, save_err_response,
    save_ok_response, serve_pdf_file, verify_mutation, wants_json,
};
use crate::web::state::{
    AppState, append_job_line, next_job_id, register_cancellable_job, register_job,
    try_claim_active_job,
};
use crate::web::types::{etag_matches, percent_encode_query};
use crate::web::views;
use crate::workspace::{
    Workspace, atomic_write_bytes, create_note, is_valid_slug, safe_join, sanitize_flat_note_name,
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
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval();
    let drivers = cw.drivers();
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.as_deref()
    };
    let chrome = state.page_chrome().await;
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
    let ws = load_ws_api(&state)?;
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
    Ok(serve_pdf_file(&path, &headers, false))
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
    let notes_dir = state.root.join("threads").join(&thread).join("notes");
    let path = match safe_join(&notes_dir, &form.file) {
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
    if crate::merkle::sha256_bytes(&existing) != form.expected_sha256 {
        return save_err_response(
            &headers,
            StatusCode::CONFLICT,
            "Note changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.",
        );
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
    let ws = load_ws_api(&state)?;
    match compile_pdf(&ws, &thread, &form.source).await {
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
    let job_id = next_job_id("manuscript");
    let active_key = format!("manuscript:{thread}/{rel_path}");
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => {
            let f_enc = percent_encode_query(&form.file);
            return Redirect::to(&format!(
                "/t/{thread}/notes?file={f_enc}&job={existing_job_id}"
            ))
            .into_response();
        }
    };
    let job_guard = register_job(&state, job_id.clone());

    let state_bg = state;
    let thread_bg = thread.clone();
    let rel_bg = rel_path;
    let driver_bg = form.driver.clone();
    let jid_bg = job_id.clone();

    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        append_job_line(
            &state_bg,
            &jid_bg,
            format!(
                "Starting standalone whole-manuscript seam audit on `{thread_bg}/{rel_bg}` via `{driver_bg}`..."
            ),
        );
        match Workspace::load(&state_bg.root) {
            Ok(ws) => {
                let eff = crate::settings::load_effective_settings(&ws);
                let resolved_driver = if driver_bg.trim().is_empty() {
                    eff.default_referee_driver
                        .clone()
                        .unwrap_or_else(|| "claude-code".into())
                } else {
                    driver_bg.trim().to_string()
                };
                match verify_manuscript_with_options(
                    &ws,
                    &thread_bg,
                    &rel_bg,
                    VerifyManuscriptOptions {
                        driver_name: &resolved_driver,
                        model_override: None,
                        effort: eff.default_referee_effort,
                        skip_prechecks: false,
                        evidence_lock: Some(&state_bg.evidence_lock),
                        log_tx: None,
                        cancel_rx: None,
                    },
                )
                .await
                {
                    Ok((pre, rec, inv)) => {
                        if let Some(ref inv) = inv {
                            for w in &inv.warnings {
                                append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                            }
                        }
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
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            "[done] Reload page to see updated receipt.".into(),
                        );
                    }
                    Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
                }
            }
            Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
        }
    });

    let f_enc = percent_encode_query(&form.file);
    Redirect::to(&format!("/t/{thread}/notes?file={f_enc}&job={job_id}")).into_response()
}

// ---------- Research Lab figure assets, status polling, Copy brief & Crystallize ----------

const MAX_FIGURE_BYTES: u64 = 5 * 1024 * 1024;
const HTML_FIGURE_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";
const SVG_FIGURE_CSP: &str =
    "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'";

/// Serve a local figure strictly confined to `threads/<thread>/notes/figures/` (`.svg`, `.png`,
/// `.html`, `<= 5 MiB`). Preserves strict sandbox CSP even on direct top-level tab navigation,
/// renders a diagnostic banner when `.html` attempts to load an external CDN resource, and
/// snapshots revisions into `.autocrank/lab/fig-revs/` in `LocalEdit` mode.
pub async fn note_asset_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, rel)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state)?;
    let td = require_thread(&ws, &thread)?;
    let clean = rel.trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") || clean.contains('\\') {
        return Err((StatusCode::BAD_REQUEST, "Invalid figure path").into_response());
    }
    let fig_dir = td.dir.join("notes/figures");
    let path = safe_join(&fig_dir, clean).map_err(|_| {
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
    let bytes = fs::read(&path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    if !state.mode.is_read_only() {
        let _lock = state.notes_lock.lock().await;
        let _ = snapshot_figure_revision(&ws.root, &thread, clean, &bytes);
    }

    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    match ext.as_str() {
        "html" => {
            hdrs.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            hdrs.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(HTML_FIGURE_CSP),
            );
            let text = String::from_utf8_lossy(&bytes);
            if let Some((line_no, blocked_url)) = find_blocked_external_resource(&text) {
                let diag = render_cdn_blocked_html(clean, line_no, &blocked_url);
                return Ok((hdrs, diag).into_response());
            }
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

/// Scan `.html` source for external `http(s)://` or protocol-relative `//` resource-loading
/// constructs (`<script src=`, `<link href=`, `@import`, `fetch(`, `XMLHttpRequest`, dynamic
/// `import(`, static ES `import ... from`) across multi-line markup while ignoring XML namespaces
/// and literal URLs in prose/captions.
pub(crate) fn find_blocked_external_resource(html: &str) -> Option<(usize, String)> {
    let low = html.to_ascii_lowercase();
    if let Some(hit) = scan_html_tag_attr_url(html, &low, "<script", "src") {
        return Some(hit);
    }
    if let Some(hit) = scan_html_tag_attr_url(html, &low, "<link", "href") {
        return Some(hit);
    }
    if let Some(hit) = scan_keyword_external_url(html, &low, "@import") {
        return Some(hit);
    }
    for kw in ["fetch(", "import(", ".open("] {
        if let Some(hit) = scan_call_external_url(html, &low, kw) {
            return Some(hit);
        }
    }
    scan_es_module_from_url(html, &low)
}

fn line_number_at(s: &str, byte_idx: usize) -> usize {
    s.as_bytes()[..byte_idx.min(s.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn is_blocked_external_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    if u.starts_with("http://www.w3.org/") || u.starts_with("https://www.w3.org/") {
        return false;
    }
    u.starts_with("https://")
        || u.starts_with("http://")
        || (u.starts_with("//") && u.len() > 2 && !u[2..].starts_with('/'))
}

fn read_attr_or_quoted_value(s: &str) -> Option<&str> {
    let t = s.trim_start();
    let first = t.as_bytes().first().copied()?;
    if first == b'"' || first == b'\'' || first == b'`' {
        let rest = &t[1..];
        let end = rest.find(first as char)?;
        Some(&rest[..end])
    } else {
        let end = t
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | ')' | ';'))
            .unwrap_or(t.len());
        Some(&t[..end])
    }
}

fn scan_html_tag_attr_url(html: &str, low: &str, tag: &str, attr: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(tag) {
        let start = pos + rel;
        let after_tag = start + tag.len();
        let next_b = low.as_bytes().get(after_tag).copied().unwrap_or(b' ');
        pos = after_tag;
        if !(next_b.is_ascii_whitespace() || next_b == b'>' || next_b == b'/') {
            continue;
        }
        let Some(gt_rel) = low[after_tag..].find('>') else {
            break;
        };
        let tag_end = after_tag + gt_rel;
        let tag_low = &low[after_tag..tag_end];
        let tag_orig = &html[after_tag..tag_end];
        let mut ap = 0usize;
        while let Some(ar) = tag_low[ap..].find(attr) {
            let a_idx = ap + ar;
            let prev_ok = a_idx == 0 || tag_low.as_bytes()[a_idx - 1].is_ascii_whitespace();
            let after_attr = &tag_orig[a_idx + attr.len()..].trim_start();
            ap = a_idx + attr.len();
            if prev_ok
                && let Some(after_eq) = after_attr.strip_prefix('=')
                && let Some(val) = read_attr_or_quoted_value(after_eq)
                && is_blocked_external_url(val)
            {
                return Some((line_number_at(html, start), val.trim().to_string()));
            }
        }
        pos = tag_end + 1;
    }
    None
}

fn scan_keyword_external_url(html: &str, low: &str, kw: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(kw) {
        let start = pos + rel;
        pos = start + kw.len();
        let after = html[pos..].trim_start();
        let after_url = after
            .strip_prefix("url(")
            .or_else(|| after.strip_prefix("URL("))
            .unwrap_or(after);
        if let Some(val) = read_attr_or_quoted_value(after_url)
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(html, start), val.trim().to_string()));
        }
    }
    None
}

fn scan_call_external_url(html: &str, low: &str, kw: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(kw) {
        let start = pos + rel;
        let prev_ok = start == 0
            || kw.starts_with('.')
            || !(low.as_bytes()[start - 1].is_ascii_alphanumeric()
                || low.as_bytes()[start - 1] == b'_');
        pos = start + kw.len();
        if !prev_ok {
            continue;
        }
        let window_end = (pos + 240).min(html.len());
        let slice = &html[pos..window_end];
        let upto_close = slice.split(')').next().unwrap_or(slice);
        for (i, ch) in upto_close.char_indices() {
            if matches!(ch, '"' | '\'' | '`')
                && let Some(val) = read_attr_or_quoted_value(&upto_close[i..])
                && is_blocked_external_url(val)
            {
                return Some((line_number_at(html, start), val.trim().to_string()));
            }
        }
    }
    None
}

fn scan_es_module_from_url(html: &str, low: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("from") {
        let start = pos + rel;
        let prev_ok = start == 0 || low.as_bytes()[start - 1].is_ascii_whitespace();
        let after = start + 4;
        let next_ok = low
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\''));
        pos = after;
        if !(prev_ok && next_ok) {
            continue;
        }
        let line_start = html[..start].rfind('\n').map_or(0, |i| i + 1);
        if !low[line_start..start].contains("import") {
            continue;
        }
        let trimmed = html[after..].trim_start();
        if trimmed.starts_with(['"', '\''])
            && let Some(val) = read_attr_or_quoted_value(trimmed)
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(html, start), val.trim().to_string()));
        }
    }
    None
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
    let note_sha = safe_join(&td_dir.join("notes"), &file_name)
        .ok()
        .and_then(|p| fs::read(p).ok())
        .map(|b| crate::merkle::sha256_bytes(&b))
        .unwrap_or_default();

    let figures = collect_figure_mtimes(&td_dir.join("notes/figures"));
    let staged = load_staged_plan(&state.root, &thread, &file_name)
        .ok()
        .flatten()
        .map(|p| {
            let prev = load_ws_cached(&state)
                .ok()
                .and_then(|cw| preview_plan(&cw.ws, &p, CrystallizeOpts::default()).ok());
            serde_json::json!({
                "row_count": p.rows.len(),
                "trail_sha256": p.trail_sha256,
                "triage_ref": p.triage_ref,
                "plan": p,
                "preview": prev,
            })
        });

    let payload = serde_json::json!({
        "thread": thread,
        "file": file_name,
        "note_sha256": note_sha,
        "figures": figures,
        "staged_plan": staged,
    });
    let raw = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
    let etag = format!("\"{}\"", &crate::merkle::sha256_bytes(&raw)[..16]);
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| etag_matches(inm, &etag))
    {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(hv) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, hv);
    }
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
    let cw = crate::web::http::load_ws_cached_api(&state)?;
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
    let (html, count) =
        views::render_lab_touchpoints_fragment(&cw.ws, td, &cw.eval(), note_raw, true);
    Ok(axum::Json(serde_json::json!({
        "ok": true,
        "count": count,
        "html": html,
    }))
    .into_response())
}

fn collect_figure_mtimes(fig_dir: &Path) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    collect_figure_mtimes_rec(fig_dir, fig_dir, &mut out);
    out.sort_by(|a, b| a["rel"].as_str().cmp(&b["rel"].as_str()));
    out
}

fn collect_figure_mtimes_rec(base: &Path, dir: &Path, out: &mut Vec<serde_json::Value>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect_figure_mtimes_rec(base, &p, out);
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
        out.push(serde_json::json!({
            "rel": rel,
            "ext": ext,
            "mtime_ms": mtime_ms,
            "size": md.len(),
        }));
    }
}

#[derive(Deserialize, Default)]
pub struct NoteBriefQuery {
    file: Option<String>,
    q: Option<String>,
    fig: Option<String>,
    script: Option<String>,
}

/// Emit a compact, file-anchored plain-text brief for pasting into Claude Code / Codex /
/// Antigravity (reusing the `data-copy-prompt-url` pattern from Library and Workbench).
pub async fn note_brief_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<NoteBriefQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let file_name = q
        .file
        .as_deref()
        .and_then(|f| sanitize_flat_note_name(f).ok())
        .unwrap_or_else(|| "scratch.md".to_string());
    let mut out = format!("Thread: `{thread}`\nTrail: `threads/{thread}/notes/{file_name}`\n");
    if let Some(fig) = q.fig.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("Figure: `threads/{thread}/notes/figures/{fig}`\n"));
    }
    if let Some(script) = q.script.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!(
            "Script: `threads/{thread}/notes/scripts/{script}`\n"
        ));
    }
    if let Some(question) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nFocus:\n{question}\n"));
    }
    if let Some(note) = td.notes.iter().find(|n| n.slug == file_name) {
        let refs = extract_explicit_trail_refs(&note.raw_text);
        if !refs.is_empty() {
            out.push_str(&format!("\nLinked Board/SRC refs: {}\n", refs.join(", ")));
        }
    }
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    Ok((hdrs, out).into_response())
}

pub(crate) fn extract_explicit_trail_refs(raw: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut i = 0usize;
    let bytes = raw.as_bytes();
    while i + 1 < bytes.len() {
        if bytes[i] == b'['
            && bytes[i + 1] == b'['
            && let Some(end) = raw[i + 2..].find("]]")
        {
            let inner = raw[i + 2..i + 2 + end]
                .split('|')
                .next()
                .unwrap_or("")
                .trim();
            if !inner.is_empty() && inner.len() <= 120 {
                seen.insert(inner.to_string());
            }
            i += 2 + end + 2;
            continue;
        }
        i += 1;
    }
    for tok in raw.split_whitespace() {
        let clean = tok.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | ',' | ';' | '.' | '`' | '"' | '\''
            )
        });
        for prefix in ["DEF:", "CLAIM:", "DEAD:", "SRC:"] {
            if let Some(rest) = clean.strip_prefix(prefix)
                && !rest.is_empty()
                && rest.len() <= 120
            {
                seen.insert(rest.to_string());
            }
        }
    }
    seen.into_iter().collect()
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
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
            (status, Json(serde_json::json!({ "error": e.to_string() }))).into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct SetTrailStatusReq {
    file: String,
    status: String,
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    let Some(new_status) = TrailStatus::parse(&req.status) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid trail status (expected active|succeeded|pruned)" })),
        )
            .into_response();
    };
    let Ok(fname) = sanitize_flat_note_name(&req.file) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid note filename" })),
        )
            .into_response();
    };
    if !Path::new(&fname)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "trail status is only supported on Markdown (.md) notes" })),
        )
            .into_response();
    }
    let _lock = state.notes_lock.lock().await;
    let notes_dir = state.root.join("threads").join(&thread).join("notes");
    let Ok(path) = safe_join(&notes_dir, &fname) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid note path" })),
        )
            .into_response();
    };
    let Ok(bytes) = fs::read(&path) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "note not found" })),
        )
            .into_response();
    };
    if req.raw_trail_buffer.is_some()
        && req
            .expected_sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "expected_sha256 is required when flushing unsaved edits" })),
        )
            .into_response();
    }
    if let Some(want) = req.expected_sha256.as_deref().filter(|s| !s.is_empty())
        && crate::merkle::sha256_bytes(&bytes) != want
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "note changed on disk; save or reload first" })),
        )
            .into_response();
    }
    let raw_owned = match req.raw_trail_buffer {
        Some(buf) => buf.replace("\r\n", "\n"),
        None => String::from_utf8_lossy(&bytes).into_owned(),
    };
    let updated = match set_trail_status_in_raw(&fname, &raw_owned, new_status) {
        Ok(u) => u,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    if let Err(e) = atomic_write_bytes(&path, updated.as_bytes()) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    let new_sha = crate::merkle::sha256_bytes(updated.as_bytes());
    Json(serde_json::json!({
        "ok": true,
        "status": new_status.as_str(),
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    let _lock = state.notes_lock.lock().await;
    match revert_figure_to_revision(&state.root, &thread, &req.rel, req.target_sha.as_deref()) {
        Ok(restored_sha) => {
            let fig_path = state
                .root
                .join("threads")
                .join(&thread)
                .join("notes/figures")
                .join(&req.rel);
            let (mtime_ms, size) = fs::metadata(&fig_path)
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
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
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
    let ws = match Workspace::load(&state.root) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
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
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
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
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    if req.plan.thread != thread {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "plan thread does not match route thread" })),
        )
            .into_response();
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
    let ws = match Workspace::load(&state.root) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let opts = CrystallizeOpts {
        allow_human_suspect_override: req.allow_suspect_override,
        trail_buffer_override: req.raw_trail_buffer,
    };
    let prev = match preview_plan(&ws, &req.plan, opts.clone()) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    if !prev.stale_preconditions.is_empty() {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "stale preconditions", "preview": prev })),
        )
            .into_response();
    }
    if prev.has_blockers() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "plan has blockers", "preview": prev })),
        )
            .into_response();
    }
    match apply_plan(&ws, &req.plan, opts) {
        Ok(receipt) => {
            let _ = dismiss_staged_plan(&state.root, &thread, &req.plan.trail_file);
            Json(serde_json::json!({ "ok": true, "receipt": receipt })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    let _lock = state.notes_lock.lock().await;
    match dismiss_staged_plan(&state.root, &thread, &req.trail_file) {
        Ok(removed) => {
            Json(serde_json::json!({ "ok": true, "dismissed": removed })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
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
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "expected_trail_sha256 is required when flushing unsaved trail edits"
            })),
        )
            .into_response());
    };
    let safe = sanitize_flat_note_name(trail_file).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response()
    })?;
    let path =
        safe_join(&ws_root.join("threads").join(thread).join("notes"), &safe).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response()
        })?;
    let existing = fs::read(&path).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response()
    })?;
    if crate::merkle::sha256_bytes(&existing) != want {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "trail changed on disk while you had unsaved edits; resolve conflict before promoting"
            })),
        )
            .into_response());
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
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    let ws = match Workspace::load(&state.root) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let Some(td) = ws.threads.get(&thread) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("unknown thread `{thread}`") })),
        )
            .into_response();
    };
    let resolved = match resolve_lab_script_path(&ws, td, &req.rel) {
        Ok(r) => r,
        Err(LabScriptResolveError::NotFound(msg)) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
        Err(LabScriptResolveError::Invalid(msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };

    let job_id = next_job_id("lab-script");
    let active_key = format!("lab-script:{thread}:{}", resolved.norm_rel);
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_id) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!("notes/scripts/{} is already running", resolved.norm_rel),
                    "job_id": existing_id,
                })),
            )
                .into_response();
        }
    };
    let Ok(permit) = Arc::clone(&state.lab_script_sem).try_acquire_owned() else {
        drop(active_guard);
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error": "At most 2 Lab scripts can run at once; wait or stop an active run."
            })),
        )
            .into_response();
    };

    let sandboxed = bwrap_sandbox_available();
    let (finish_guard, cancel_rx) = register_cancellable_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[autocrank] running notes/scripts/{} ({})",
            resolved.norm_rel,
            if sandboxed {
                "sandbox: bwrap (ro-fs, no-net)"
            } else {
                "sandbox: off (env allowlist + limits only)"
            }
        ),
    );

    let rel_resp = resolved.norm_rel.clone();
    let st_bg = Arc::clone(&state);
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let _active_guard = active_guard;
        let _finish_guard = finish_guard;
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

        let terminal = match res {
            Ok(report) => match report.outcome {
                LabScriptOutcome::Exited(0) => {
                    let mode_tag = if report.sandboxed { "bwrap" } else { "local" };
                    format!("[done] exit=0 ({}ms, {mode_tag})", report.duration_ms)
                }
                LabScriptOutcome::Exited(code) => {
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
    });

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
