use super::json_err;
use crate::drivers::load_drivers;
use crate::manuscript::{
    CardSyncAction, SeedTarget, SlotEditRequest, load_paper_manifest, save_paper_manifest,
    seed_manuscript, splice_backing_proofs_into_slot, sync_manuscript_files,
    update_slot_block_in_file, validate_manuscript_slug,
};
use crate::merkle::evaluate_workspace;
use crate::web::http::{load_ws_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::views::manuscript::{ManuscriptViewOpts, build_manuscript_partial};
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let mut manifest = match load_paper_manifest(&ws.root, &slug) {
        Ok(m) => m,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };

    if let Some(ref t) = req.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            return json_err(StatusCode::BAD_REQUEST, "Manuscript title cannot be empty");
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
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let ws_eval = evaluate_workspace(&ws);
    if let Err(e) = sync_manuscript_files(
        &ws,
        &ws_eval,
        &slug,
        &CardSyncAction::PreserveExisting,
        &prose_overrides,
    ) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let drivers = load_drivers(&state.root).unwrap_or_default();
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: None,
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({ "ok": true, "partial": partial })).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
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
    expected_source_sha256: String,
}

pub async fn edit_slot_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<EditSlotRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.slot.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid slug or slot id");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let expected = (!req.expected_source_sha256.trim().is_empty())
        .then_some(req.expected_source_sha256.as_str());
    let outcome = match update_slot_block_in_file(
        &ws,
        &ws_eval,
        &slug,
        SlotEditRequest {
            slot_id: req.slot.trim(),
            statement: req.statement.as_deref(),
            proof: req.proof.as_deref(),
            raw_body: req.raw_body.as_deref(),
            expected_source_sha256: expected,
            advance_local_baseline: false,
        },
    ) {
        Ok(o) => o,
        Err(e) => {
            let msg = e.to_string();
            let status = if msg.starts_with("CONFLICT:") {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            return json_err(status, msg);
        }
    };

    let drivers = load_drivers(&state.root).unwrap_or_default();
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: None,
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({
            "ok": true,
            "source_sha256": outcome.source_sha256,
            "partial": partial
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.slot.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid slug or slot id");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let expected = (!req.expected_source_sha256.trim().is_empty())
        .then_some(req.expected_source_sha256.as_str());
    if let Err(e) = splice_backing_proofs_into_slot(
        &ws,
        &ws_eval,
        &slug,
        req.slot.trim(),
        &req.backing,
        expected,
    ) {
        return json_err(StatusCode::BAD_REQUEST, e.to_string());
    }
    let drivers = load_drivers(&state.root).unwrap_or_default();
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: Some("Spliced backing helper proof(s) into local slot wording."),
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({ "ok": true, "partial": partial })).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SeedManuscriptRequest {
    #[serde(default)]
    thread: String,
    #[serde(default)]
    for_card: String,
}

pub async fn seed_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SeedManuscriptRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let target = if !req.for_card.trim().is_empty() {
        let Some((th, card)) = req.for_card.trim().split_once('/') else {
            return json_err(
                StatusCode::BAD_REQUEST,
                "Expected `<thread>/<card>` for `for_card`",
            );
        };
        SeedTarget::Cone {
            thread: th.trim().to_string(),
            card: card.trim().to_string(),
        }
    } else if !req.thread.trim().is_empty() {
        SeedTarget::Thread(req.thread.trim().to_string())
    } else {
        return json_err(StatusCode::BAD_REQUEST, "Pass `thread` or `for_card`");
    };

    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let outcome = match seed_manuscript(&ws, &ws_eval, &slug, target) {
        Ok(o) => o,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let msg = format!(
        "Seeded {} card(s) ({} already placed).",
        outcome.added_cards.len(),
        outcome.skipped_existing
    );
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: Some(&msg),
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({
            "ok": true,
            "added": outcome.added_cards.len(),
            "partial": partial
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
