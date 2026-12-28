use crate::drivers::load_drivers;
use crate::manuscript::{
    HistoryApplyError, ManuscriptEngine, ManuscriptFilesSnapshot, SectionBlockEdit,
    apply_section_block_edits, export_manuscript_bib, load_paper_manifest, manuscript_dir,
    validate_manuscript_slug,
};
use crate::merkle::WorkspaceEvaluation;
use crate::web::http::{json_error, load_ws_cached_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::views::manuscript::{
    ManuscriptPartialPayload, ManuscriptViewOpts, build_manuscript_partial,
};
use crate::workspace::Workspace;
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) async fn with_manuscript_domain_lock<F>(state: Arc<AppState>, f: F) -> Response
where
    F: FnOnce(Arc<AppState>) -> Response + Send + 'static,
{
    match tokio::task::spawn_blocking(move || {
        let _lock = match crate::fsutil::acquire_domain_lock(
            &state.root,
            crate::fsutil::LockDomain::Manuscript,
        ) {
            Ok(l) => l,
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        f(state)
    })
    .await
    {
        Ok(resp) => resp,
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(super) struct BeforeSnapshot {
    dir: PathBuf,
    engine: ManuscriptEngine,
    snap: ManuscriptFilesSnapshot,
}

pub(super) fn capture_before_snapshot(ws_root: &Path, slug: &str) -> Option<BeforeSnapshot> {
    let manifest = load_paper_manifest(ws_root, slug).ok()?;
    let dir = manuscript_dir(ws_root, slug).ok()?;
    let snap = ManuscriptFilesSnapshot::capture(&dir, manifest.engine).ok()?;
    Some(BeforeSnapshot {
        dir,
        engine: manifest.engine,
        snap,
    })
}

pub(super) fn record_after_snapshot(
    state: &AppState,
    slug: &str,
    label: &str,
    coalesce_key: Option<&str>,
    before: Option<BeforeSnapshot>,
) {
    let Some(before) = before else {
        return;
    };
    let Ok(after) = ManuscriptFilesSnapshot::capture(&before.dir, before.engine) else {
        return;
    };
    let mut store = state
        .manuscript_history
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    store.record_mutation(slug, label, coalesce_key, before.snap, after);
}

pub(super) fn build_partial_for_state(
    state: &AppState,
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    msg: Option<&str>,
    err: Option<&str>,
) -> anyhow::Result<ManuscriptPartialPayload> {
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let history = state.manuscript_history_summary(slug);
    build_manuscript_partial(
        ws,
        ws_eval,
        &drivers,
        slug,
        ManuscriptViewOpts {
            active_slug: Some(slug),
            active_job: None,
            msg,
            err,
            history: Some(&history),
            precomputed_insp: None,
        },
        state.mode,
        &state.csrf_token,
    )
}

async fn apply_history_step(
    state: Arc<AppState>,
    headers: HeaderMap,
    slug: String,
    is_redo: bool,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let manifest = match load_paper_manifest(&ws.root, &slug) {
            Ok(m) => m,
            Err(e) => return json_error(StatusCode::NOT_FOUND, e.to_string()),
        };
        let dir = match manuscript_dir(&ws.root, &slug) {
            Ok(d) => d,
            Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
        };
        let step_res = {
            let mut store = state
                .manuscript_history
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if is_redo {
                store.redo(&slug, &dir, manifest.engine)
            } else {
                store.undo(&slug, &dir, manifest.engine)
            }
        };
        match step_res {
            Ok(outcome) => {
                let bib_warn = load_paper_manifest(&ws.root, &slug)
                    .and_then(|m| export_manuscript_bib(ws, &slug, &m).map(|_| ()))
                    .err()
                    .map(|e| format!("Restored files, but failed updating references.bib: {e}"));
                let msg = if is_redo {
                    format!("Redid: {}", outcome.label)
                } else {
                    format!("Undid: {}", outcome.label)
                };
                match build_partial_for_state(
                    &state,
                    ws,
                    &ws_eval,
                    &slug,
                    Some(&msg),
                    bib_warn.as_deref(),
                ) {
                    Ok(partial) => Json(serde_json::json!({
                        "ok": true,
                        "label": outcome.label,
                        "history": outcome.summary,
                        "partial": partial
                    }))
                    .into_response(),
                    Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                }
            }
            Err(HistoryApplyError::NothingToApply(msg)) => {
                let history = state.manuscript_history_summary(&slug);
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": msg,
                        "history": history
                    })),
                )
                    .into_response()
            }
            Err(HistoryApplyError::ExternalConflict(msg)) => {
                let history = state.manuscript_history_summary(&slug);
                let partial =
                    build_partial_for_state(&state, ws, &ws_eval, &slug, None, Some(&msg)).ok();
                (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": msg,
                        "history": history,
                        "partial": partial
                    })),
                )
                    .into_response()
            }
            Err(HistoryApplyError::Io(e)) => {
                json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
            }
        }
    })
    .await
}

pub async fn undo_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
) -> Response {
    apply_history_step(state, headers, slug, false).await
}

pub async fn redo_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
) -> Response {
    apply_history_step(state, headers, slug, true).await
}

#[derive(Deserialize)]
pub struct SaveSectionTexRequest {
    sec_id: String,
    #[serde(default)]
    blocks: Vec<SectionBlockEdit>,
    #[serde(default)]
    expected_source_sha256: String,
}

pub async fn save_section_tex_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SaveSectionTexRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.sec_id.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid slug or sec_id");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let before = capture_before_snapshot(&ws.root, &slug);
        let exp = (!req.expected_source_sha256.trim().is_empty())
            .then_some(req.expected_source_sha256.as_str());
        let new_sha = match apply_section_block_edits(
            ws,
            &ws_eval,
            &slug,
            req.sec_id.trim(),
            &req.blocks,
            exp,
        ) {
            Ok(s) => s,
            Err(e) => {
                let msg = e.to_string();
                let status = if msg.starts_with("CONFLICT:") {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::BAD_REQUEST
                };
                return json_error(status, msg);
            }
        };
        record_after_snapshot(&state, &slug, "Edit section TeX", None, before);
        match build_partial_for_state(
            &state,
            ws,
            &ws_eval,
            &slug,
            Some("Saved section TeX."),
            None,
        ) {
            Ok(partial) => Json(serde_json::json!({
                "ok": true,
                "source_sha256": new_sha,
                "partial": partial
            }))
            .into_response(),
            Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    })
    .await
}
