use super::json_err;
use crate::drivers::load_drivers;
use crate::manuscript::{
    CardEnvKind, CardSyncAction, PaperItem, SeedTarget, SlotEditRequest, extract_slot_inner_parts,
    load_paper_manifest, manuscript_dir, parse_fenced_manuscript, save_paper_manifest,
    seed_manuscript, slot_local_matches_upstream_fresh, splice_backing_proofs_into_slot,
    sync_manuscript_files, update_slot_block_in_file, validate_manuscript_slug,
};
use crate::merkle::{evaluate_workspace, sha256_bytes};
use crate::web::http::{load_ws_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::views::manuscript::{
    ManuscriptViewOpts, SlotEditorFragmentSpec, build_manuscript_partial,
    render_manuscript_slot_editor_fragment,
};
use axum::{
    Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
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
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let manifest = match load_paper_manifest(&ws.root, &slug) {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, e.to_string()).into_response(),
    };
    let slot_id = q.slot.trim();
    let mut matched = None;
    'outer: for sec in &manifest.sections {
        for (ii, it) in sec.items.iter().enumerate() {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                display_title,
                backing,
            } = it
                && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == slot_id
            {
                matched = Some((
                    card.as_str(),
                    *mode,
                    *env,
                    display_title.as_deref(),
                    backing.as_slice(),
                    format!("sec:{}", sec.id),
                    ii,
                ));
                break 'outer;
            }
        }
        for sub in &sec.subsections {
            for (ii, it) in sub.items.iter().enumerate() {
                if let PaperItem::Card {
                    card,
                    mode,
                    env,
                    slot,
                    display_title,
                    backing,
                } = it
                    && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == slot_id
                {
                    matched = Some((
                        card.as_str(),
                        *mode,
                        *env,
                        display_title.as_deref(),
                        backing.as_slice(),
                        format!("sec:{}", sub.id),
                        ii,
                    ));
                    break 'outer;
                }
            }
        }
    }
    let Some((card_ref, mode, env, display_title, backing, default_ckey, default_idx)) = matched
    else {
        return (StatusCode::NOT_FOUND, "Card slot not found in manuscript").into_response();
    };
    let dir = match manuscript_dir(&ws.root, &slug) {
        Ok(d) => d,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let src_path = dir.join(manifest.engine.source_filename());
    let source_raw = fs::read_to_string(&src_path).unwrap_or_default();
    let parsed = parse_fenced_manuscript(&source_raw, manifest.engine);
    let current_body = parsed
        .card_blocks
        .get(slot_id)
        .map(|b| b.body.as_str())
        .unwrap_or("");
    let ext = extract_slot_inner_parts(current_body, mode, manifest.engine);
    let title = card_ref
        .split_once('/')
        .and_then(|(th, cid)| ws.card(th, cid))
        .map(|c| c.frontmatter.title.as_str())
        .unwrap_or(card_ref);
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
    let html = render_manuscript_slot_editor_fragment(&SlotEditorFragmentSpec {
        slot_id,
        mode,
        env,
        title,
        display_title,
        backing,
        raw_wrapper_fallback: ext.raw_wrapper_fallback,
        current_body_raw: current_body,
        current_statement_tex: &ext.statement,
        current_proof_tex: &ext.proof,
        source_filename: manifest.engine.source_filename(),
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.slot.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid slug or slot id");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let slot_id = req.slot.trim();
    let dir = match manuscript_dir(&ws.root, &slug) {
        Ok(d) => d,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };

    let has_meta_fields = req.env.is_some()
        || req.display_title.is_some()
        || req.clear_display_title
        || req.backing.is_some();
    let mut advance_local_baseline = false;

    if has_meta_fields {
        let manifest_raw = match fs::read_to_string(dir.join("paper.toml")) {
            Ok(s) => s,
            Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
        };
        if !req.expected_manifest_sha256.trim().is_empty()
            && sha256_bytes(manifest_raw.as_bytes()) != req.expected_manifest_sha256.trim()
        {
            return json_err(
                StatusCode::CONFLICT,
                "Manuscript structure changed on disk; reload before editing.",
            );
        }
        let mut manifest: crate::manuscript::PaperManifest = match toml::from_str(&manifest_raw) {
            Ok(m) => m,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
        };
        manifest.normalize_headings();

        let src_path = dir.join(manifest.engine.source_filename());
        let existing_src = fs::read_to_string(&src_path).unwrap_or_default();
        if !req.expected_source_sha256.trim().is_empty()
            && sha256_bytes(existing_src.as_bytes()) != req.expected_source_sha256.trim()
        {
            return json_err(
                StatusCode::CONFLICT,
                "CONFLICT: manuscript changed on disk since you opened it; reload before saving",
            );
        }

        let next_env = if let Some(ref e_raw) = req.env {
            let Some(parsed_env) = CardEnvKind::parse(e_raw) else {
                return json_err(StatusCode::BAD_REQUEST, format!("Invalid env `{e_raw}`"));
            };
            Some(parsed_env)
        } else {
            None
        };
        let next_backing = req.backing.as_ref().map(|raw_list| {
            let mut clean = Vec::new();
            for b in raw_list {
                let t = b.trim();
                if !t.is_empty() && t.contains('/') && !clean.iter().any(|x| x == t) {
                    clean.push(t.to_string());
                }
            }
            clean
        });

        let old_manifest = manifest.clone();
        let mut manifest_changed = false;
        let mut wrapper_changed = false;
        for sec in &mut manifest.sections {
            for it in sec
                .items
                .iter_mut()
                .chain(sec.subsections.iter_mut().flat_map(|s| s.items.iter_mut()))
            {
                if let PaperItem::Card {
                    card,
                    mode,
                    env,
                    slot,
                    display_title,
                    backing,
                } = it
                    && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == slot_id
                {
                    if let Some(ne) = next_env
                        && *env != ne
                    {
                        *env = ne;
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                    if req.clear_display_title {
                        if display_title.is_some() {
                            *display_title = None;
                            manifest_changed = true;
                            wrapper_changed = true;
                        }
                    } else if let Some(ref dt) = req.display_title {
                        let next_dt = Some(dt.trim().to_string());
                        if *display_title != next_dt {
                            *display_title = next_dt;
                            manifest_changed = true;
                            wrapper_changed = true;
                        }
                    }
                    if let Some(ref nb) = next_backing
                        && backing != nb
                    {
                        *backing = nb.clone();
                        manifest_changed = true;
                    }
                }
            }
        }
        if manifest_changed {
            if wrapper_changed {
                advance_local_baseline =
                    slot_local_matches_upstream_fresh(&ws, &old_manifest, slot_id, &existing_src);
            }
            if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
                return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
            }
        }
    }

    let ws_eval = evaluate_workspace(&ws);
    let expected = (!req.expected_source_sha256.trim().is_empty())
        .then_some(req.expected_source_sha256.as_str());
    let outcome = match update_slot_block_in_file(
        &ws,
        &ws_eval,
        &slug,
        SlotEditRequest {
            slot_id,
            statement: req.statement.as_deref(),
            proof: req.proof.as_deref(),
            raw_body: req.raw_body.as_deref(),
            expected_source_sha256: expected,
            advance_local_baseline,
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
