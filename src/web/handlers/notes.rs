use crate::manuscript::{VerifyManuscriptOptions, verify_manuscript_with_options};
use crate::markdown::escape_html;
use crate::runners::compile_pdf;
use crate::web::http::{
    form_error_response, load_ws_api, load_ws_cached, require_thread, save_err_response,
    save_ok_response, serve_pdf_file, verify_mutation,
};
use crate::web::state::{
    AppState, append_job_line, next_job_id, register_job, try_claim_active_job,
};
use crate::web::types::percent_encode_query;
use crate::web::views;
use crate::workspace::{Workspace, create_note, is_valid_slug, safe_join};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct NotesQuery {
    file: Option<String>,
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
    let html = views::render_notes_workbench(
        ws,
        td,
        &ws_eval,
        &drivers,
        q.file.as_deref(),
        q.msg.as_deref(),
        q.err.as_deref(),
        active_job,
        chrome,
    );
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
    let dest = format!(
        "/t/{thread}/notes?file={}&msg=Saved",
        percent_encode_query(&form.file)
    );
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
