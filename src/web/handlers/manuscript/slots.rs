use super::history::{build_partial_for_state, capture_before_snapshot, record_after_snapshot};
use crate::manuscript::{
    ApplySlotEditInput, CardRenderMode, CardSyncAction, DisplayTitleEdit, SlotEditError,
    apply_manuscript_slot_edit, extract_slot_inner_parts, inspect_manuscript, load_paper_manifest,
    save_paper_manifest, splice_backing_proofs_into_slot, sync_manuscript_files,
    validate_manuscript_slug,
};
use crate::web::http::{json_error, load_ws_cached_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::views::manuscript::{
    SlotEditorFragmentSpec, render_manuscript_slot_editor_fragment,
};
use axum::{
    Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct UpdateMetaRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    authors: Option<String>,
    #[serde(default)]
    abstract_enabled: Option<bool>,
    #[serde(default)]
    abstract_text: Option<String>,
}

pub async fn update_meta_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<UpdateMetaRequest>,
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
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let before = capture_before_snapshot(&ws.root, &slug);
    let mut manifest = match load_paper_manifest(&ws.root, &slug) {
        Ok(m) => m,
        Err(e) => return json_error(StatusCode::NOT_FOUND, e.to_string()),
    };

    if let Some(ref t) = req.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            return json_error(StatusCode::BAD_REQUEST, "Manuscript title cannot be empty");
        }
        manifest.title = trimmed.to_string();
    }
    if let Some(ref a) = req.authors {
        manifest.authors = a
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    let mut prose_overrides: BTreeMap<String, String> = BTreeMap::new();
    if let Some(en) = req.abstract_enabled {
        if en {
            let abs_id = manifest
                .abstract_prose
                .clone()
                .unwrap_or_else(|| "abstract".to_string());
            manifest.abstract_prose = Some(abs_id.clone());
            if let Some(ref txt) = req.abstract_text {
                prose_overrides.insert(abs_id, txt.clone());
            }
        } else {
            manifest.abstract_prose = None;
        }
    } else if let Some(ref txt) = req.abstract_text {
        let abs_id = manifest
            .abstract_prose
            .clone()
            .unwrap_or_else(|| "abstract".to_string());
        manifest.abstract_prose = Some(abs_id.clone());
        prose_overrides.insert(abs_id, txt.clone());
    }

    if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if let Err(e) = sync_manuscript_files(
        ws,
        &ws_eval,
        &slug,
        &CardSyncAction::PreserveExisting,
        &prose_overrides,
    ) {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    record_after_snapshot(&state, &slug, "Update paper header", None, before);
    match build_partial_for_state(&state, ws, &ws_eval, &slug, None, None) {
        Ok(partial) => Json(serde_json::json!({ "ok": true, "partial": partial })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct SlotEditorQuery {
    slot: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    index: usize,
}

pub async fn slot_editor_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<SlotEditorQuery>,
) -> Response {
    if validate_manuscript_slug(&slug).is_err() || q.slot.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "Invalid slug or slot id").into_response();
    }
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let insp = match inspect_manuscript(ws, &ws_eval, &slug) {
        Ok(i) => i,
        Err(e) => return (StatusCode::NOT_FOUND, e.to_string()).into_response(),
    };
    let slot_id = q.slot.trim();
    let Some(slot_insp) = insp.slots.get(slot_id) else {
        return (StatusCode::NOT_FOUND, "Card slot not found in manuscript").into_response();
    };
    let mut default_ckey = String::new();
    let mut default_idx = 0usize;
    'outer: for sec in &insp.manifest.sections {
        for (ii, it) in sec.items.iter().enumerate() {
            if it.effective_slot_id().as_deref() == Some(slot_id) {
                default_ckey = format!("sec:{}", sec.id);
                default_idx = ii;
                break 'outer;
            }
        }
    }
    let current_body = insp
        .parsed
        .card_blocks
        .get(slot_id)
        .map(|b| b.body.as_str())
        .unwrap_or("");
    let ext = extract_slot_inner_parts(current_body, slot_insp.mode, insp.manifest.engine);
    let ckey = if q.container.trim().is_empty() {
        default_ckey.as_str()
    } else {
        q.container.trim()
    };
    let idx = if q.container.trim().is_empty() {
        default_idx
    } else {
        q.index
    };
    let mut available_refs: Vec<(String, String)> = Vec::new();
    for dep in &slot_insp.direct_deps {
        if let Some(ds) = insp
            .slots
            .values()
            .find(|s| s.card_ref == *dep && s.mode != CardRenderMode::Proof)
        {
            available_refs.push((
                ds.label_key.clone(),
                format!("{} {}", ds.env_label, ds.display_number),
            ));
        }
    }
    for s in insp.slots.values() {
        if s.slot == slot_id || s.mode == CardRenderMode::Proof || s.label_key.is_empty() {
            continue;
        }
        if !available_refs.iter().any(|(k, _)| k == &s.label_key) {
            available_refs.push((
                s.label_key.clone(),
                format!("{} {}", s.env_label, s.display_number),
            ));
        }
    }
    let html = render_manuscript_slot_editor_fragment(&SlotEditorFragmentSpec {
        slot_id,
        mode: slot_insp.mode,
        env: slot_insp.env,
        engine: insp.manifest.engine,
        title: &slot_insp.title,
        display_title: slot_insp.display_title.as_deref(),
        backing: &slot_insp.backing,
        raw_wrapper_fallback: ext.raw_wrapper_fallback,
        current_body_raw: current_body,
        current_statement_tex: &ext.statement,
        current_proof_tex: &ext.proof,
        canonical_statement_tex: &slot_insp.fresh_statement_tex,
        canonical_proof_tex: &slot_insp.fresh_proof_tex,
        available_refs: &available_refs,
        source_filename: insp.manifest.engine.source_filename(),
        ckey,
        idx,
    });
    Html(html).into_response()
}

#[derive(Deserialize)]
pub struct EditSlotRequest {
    slot: String,
    #[serde(default)]
    statement: Option<String>,
    #[serde(default)]
    proof: Option<String>,
    #[serde(default)]
    raw_body: Option<String>,
    #[serde(default)]
    env: Option<String>,
    #[serde(default)]
    display_title: Option<String>,
    #[serde(default)]
    clear_display_title: bool,
    #[serde(default)]
    backing: Option<Vec<String>>,
    #[serde(default)]
    expected_source_sha256: String,
    #[serde(default)]
    expected_manifest_sha256: String,
}

pub async fn edit_slot_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<EditSlotRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.slot.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid slug or slot id");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let before = capture_before_snapshot(&ws.root, &slug);
    let slot_id = req.slot.trim();

    let display_title = if req.clear_display_title {
        DisplayTitleEdit::Clear
    } else if let Some(dt) = req.display_title {
        DisplayTitleEdit::Set(dt)
    } else {
        DisplayTitleEdit::Unchanged
    };
    let expected_manifest = (!req.expected_manifest_sha256.trim().is_empty())
        .then_some(req.expected_manifest_sha256.as_str());
    let expected_source = (!req.expected_source_sha256.trim().is_empty())
        .then_some(req.expected_source_sha256.as_str());

    let outcome = match apply_manuscript_slot_edit(
        ws,
        &ws_eval,
        &slug,
        &ApplySlotEditInput {
            slot_id,
            env: req.env.as_deref(),
            display_title,
            clear_backing: false,
            replace_backing: req.backing.as_deref(),
            add_backing: &[],
            remove_backing: &[],
            statement: req.statement.as_deref(),
            proof: req.proof.as_deref(),
            raw_body: req.raw_body.as_deref(),
            expected_manifest_sha256: expected_manifest,
            expected_source_sha256: expected_source,
        },
    ) {
        Ok(o) => o,
        Err(SlotEditError::BadInput(m)) => return json_error(StatusCode::BAD_REQUEST, m),
        Err(SlotEditError::NotFound(m)) => return json_error(StatusCode::NOT_FOUND, m),
        Err(SlotEditError::Conflict(m)) => return json_error(StatusCode::CONFLICT, m),
        Err(SlotEditError::Internal(e)) => {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    };

    record_after_snapshot(&state, &slug, "Edit slot wording", None, before);
    match build_partial_for_state(&state, ws, &ws_eval, &slug, None, None) {
        Ok(partial) => Json(serde_json::json!({
            "ok": true,
            "source_sha256": outcome.source_sha256,
            "partial": partial
        }))
        .into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SpliceBackingRequest {
    slot: String,
    #[serde(default)]
    backing: Vec<String>,
    #[serde(default)]
    expected_source_sha256: String,
}

pub async fn splice_backing_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SpliceBackingRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.slot.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid slug or slot id");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let before = capture_before_snapshot(&ws.root, &slug);
    let expected = (!req.expected_source_sha256.trim().is_empty())
        .then_some(req.expected_source_sha256.as_str());
    let outcome = match splice_backing_proofs_into_slot(
        ws,
        &ws_eval,
        &slug,
        req.slot.trim(),
        &req.backing,
        expected,
    ) {
        Ok(o) => o,
        Err(e) => {
            let msg = e.to_string();
            let code = if msg.starts_with("CONFLICT:") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            return json_error(code, msg);
        }
    };
    record_after_snapshot(&state, &slug, "Splice backing proofs", None, before);
    match build_partial_for_state(
        &state,
        ws,
        &ws_eval,
        &slug,
        Some("Spliced backing helper proof(s) into local slot wording."),
        None,
    ) {
        Ok(partial) => Json(serde_json::json!({
            "ok": true,
            "source_sha256": outcome.source_sha256,
            "spliced_proof_tex": outcome.spliced_proof_tex,
            "partial": partial
        }))
        .into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
