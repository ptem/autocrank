use super::history::{build_partial_for_state, capture_before_snapshot, record_after_snapshot};
use super::json_err;
use crate::library::detect_llm_chat_artifact_line;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSyncAction, PaperItem, PaperManifest, PaperSection,
    ParsedManuscriptSource, PlaceCardOpts, ProofPlacement, ProseStashFile, add_section_op,
    collect_all_prose_ids, container_items_mut, default_heading_title, heading_id_prefix,
    load_prose_stash, manuscript_dir, move_dep_before_op, move_item_to_op, next_unique_id,
    parse_fenced_manuscript, place_card_op, place_card_with_cone_op, read_optional_file,
    save_paper_manifest, save_prose_stash, set_proof_placement_op, stash_prose_items,
    sync_manuscript_files, validate_manuscript_slug,
};
use crate::merkle::{evaluate_workspace, sha256_bytes};
use crate::web::http::{load_ws_api, verify_mutation};
use crate::web::state::AppState;
use crate::workspace::{Workspace, atomic_write_bytes};
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct StructureRequest {
    op: String,
    #[serde(default)]
    expected_manifest_sha256: String,
    #[serde(default)]
    sec_id: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    target_container: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    target_index: Option<usize>,
    #[serde(default)]
    level: Option<u8>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    card_ref: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    placement: String,
    #[serde(default)]
    env: String,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    prose_id: String,
    #[serde(default)]
    setup: Option<bool>,
    #[serde(default)]
    stash_prose: bool,
    #[serde(default)]
    stash_id: String,
}

fn resolve_target_heading_id(req: &StructureRequest) -> &str {
    if !req.sec_id.is_empty() {
        &req.sec_id
    } else if let Some(sec_id) = req.container.strip_prefix("sec:") {
        sec_id
    } else if let Some(rest) = req.container.strip_prefix("sub:")
        && let Some((_, sub_id)) = rest.split_once(':')
    {
        sub_id
    } else {
        ""
    }
}

fn history_label_for_op(op: &str) -> &'static str {
    match op {
        "add_section" => "Add section",
        "add_child_heading" => "Add subsection",
        "split_heading" => "Split section",
        "promote_heading" => "Promote heading",
        "demote_heading" => "Demote heading",
        "rename_section" => "Rename section",
        "drag_move_section" => "Reorder sections",
        "delete_section" => "Remove section",
        "add_prose" => "Add prose block",
        "delete_prose" => "Remove prose block",
        "restore_stash" => "Restore stashed prose",
        "delete_stash" => "Delete stash entry",
        "place_card" => "Place card",
        "place_card_cone" => "Place card with cone",
        "move_dep_before" => "Fix dependency order",
        "remove_card" => "Remove card",
        "set_prose_setup" => "Toggle setup prose",
        "drag_move" => "Move item",
        _ => "Edit manuscript structure",
    }
}

fn apply_section_op(
    req: &StructureRequest,
    manifest: &mut PaperManifest,
    parsed: &ParsedManuscriptSource,
    stash: &mut ProseStashFile,
    focus_sec_id: &mut Option<String>,
) -> Result<bool, String> {
    match req.op.as_str() {
        "add_section" => {
            let level = req.level.unwrap_or(1).clamp(1, 3);
            let sid = add_section_op(manifest, &req.title, level, req.index, None, false)
                .map_err(|e| e.to_string())?;
            *focus_sec_id = Some(sid);
            Ok(true)
        }
        "add_child_heading" => {
            let target_id = resolve_target_heading_id(req);
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id) {
                let parent_lvl = manifest.sections[pos].level.clamp(1, 3);
                let level = req
                    .level
                    .unwrap_or((parent_lvl + 1).min(3))
                    .clamp(1, (parent_lvl + 1).min(3));
                let insert_pos = manifest.subtree_end(pos);
                let sid = add_section_op(
                    manifest,
                    &req.title,
                    level,
                    Some(insert_pos),
                    None,
                    manifest.sections[pos].appendix,
                )
                .map_err(|e| e.to_string())?;
                *focus_sec_id = Some(sid);
            }
            Ok(true)
        }
        "split_heading" => {
            let target_id = resolve_target_heading_id(req);
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id) {
                let parent_lvl = manifest.sections[pos].level.clamp(1, 3);
                let level = req
                    .level
                    .unwrap_or((parent_lvl + 1).min(3))
                    .clamp(1, (parent_lvl + 1).min(3));
                let split_at = req
                    .index
                    .unwrap_or(manifest.sections[pos].items.len())
                    .min(manifest.sections[pos].items.len());
                let tail = manifest.sections[pos].items.split_off(split_at);
                let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
                let nid = next_unique_id(heading_id_prefix(level), &ids);
                let title = if req.title.trim().is_empty() {
                    default_heading_title(level)
                } else {
                    req.title.trim().to_string()
                };
                manifest.sections.insert(
                    pos + 1,
                    PaperSection {
                        id: nid.clone(),
                        title,
                        level,
                        appendix: manifest.sections[pos].appendix,
                        items: tail,
                        subsections: Vec::new(),
                    },
                );
                manifest.normalize_headings();
                *focus_sec_id = Some(nid);
            }
            Ok(true)
        }
        "promote_heading" => {
            let target_id = resolve_target_heading_id(req).to_string();
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id)
                && manifest.promote_heading(pos)
            {
                *focus_sec_id = Some(target_id);
            }
            Ok(true)
        }
        "demote_heading" => {
            let target_id = resolve_target_heading_id(req).to_string();
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id)
                && manifest.demote_heading(pos)
            {
                *focus_sec_id = Some(target_id);
            }
            Ok(true)
        }
        "rename_section" => {
            let target_id = resolve_target_heading_id(req);
            if let Some(s) = manifest.sections.iter_mut().find(|s| s.id == target_id) {
                let t = req.title.trim();
                if !t.is_empty() {
                    s.title = t.to_string();
                }
            }
            Ok(true)
        }
        "drag_move_section" => {
            if let (Some(src), Some(dst)) = (req.index, req.target_index) {
                manifest.drag_move_heading_subtree(src, dst);
            }
            Ok(true)
        }
        "delete_section" => {
            let target_id = resolve_target_heading_id(req);
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id) {
                let end = manifest.subtree_end(pos);
                let removed: Vec<PaperSection> = manifest.sections.drain(pos..end).collect();
                if req.stash_prose {
                    for sec in &removed {
                        stash_prose_items(&sec.items, parsed, &sec.title, stash);
                    }
                }
                manifest.normalize_headings();
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn apply_item_op(
    ws: &Workspace,
    req: &StructureRequest,
    manifest: &mut PaperManifest,
    parsed: &ParsedManuscriptSource,
    stash: &mut ProseStashFile,
    prose_overrides: &mut BTreeMap<String, String>,
    new_prose_id: &mut Option<String>,
) -> Result<bool, String> {
    match req.op.as_str() {
        "add_prose" => {
            let existing_ids = collect_all_prose_ids(manifest);
            let pid = next_unique_id("prose", &existing_ids);
            if let Some(items) = container_items_mut(manifest, &req.container) {
                let idx = req.index.unwrap_or(items.len()).min(items.len());
                items.insert(
                    idx,
                    PaperItem::Prose {
                        prose: pid.clone(),
                        label: None,
                        setup: false,
                    },
                );
                prose_overrides.insert(pid.clone(), String::new());
                *new_prose_id = Some(pid);
            }
            Ok(true)
        }
        "delete_prose" => {
            if let Some(items) = container_items_mut(manifest, &req.container)
                && let Some(idx) = req.index
                && idx < items.len()
            {
                let removed = items.remove(idx);
                if req.stash_prose {
                    stash_prose_items(&[removed], parsed, &req.title, stash);
                }
            }
            Ok(true)
        }
        "restore_stash" => {
            if let Some(pos) = stash.entries.iter().position(|e| e.id == req.stash_id) {
                let entry = stash.entries.remove(pos);
                let existing_ids = collect_all_prose_ids(manifest);
                let pid = next_unique_id("prose", &existing_ids);
                if manifest.sections.is_empty() {
                    manifest.sections.push(PaperSection {
                        id: "sec-1".into(),
                        title: "Introduction".into(),
                        level: 1,
                        appendix: false,
                        items: Vec::new(),
                        subsections: Vec::new(),
                    });
                }
                manifest.sections[0].items.push(PaperItem::Prose {
                    prose: pid.clone(),
                    label: (!entry.label.is_empty()).then_some(entry.label),
                    setup: false,
                });
                prose_overrides.insert(pid.clone(), entry.text);
                *new_prose_id = Some(pid);
            }
            Ok(true)
        }
        "delete_stash" => {
            stash.entries.retain(|e| e.id != req.stash_id);
            Ok(true)
        }
        "place_card" => {
            let card_ref = req.card_ref.trim();
            if !card_ref.is_empty() {
                let sec_opt = (!req.container.trim().is_empty()).then_some(req.container.as_str());
                let mode = CardRenderMode::parse(&req.mode).unwrap_or(CardRenderMode::Full);
                let env = CardEnvKind::parse(&req.env).unwrap_or(CardEnvKind::Auto);
                place_card_op(
                    ws,
                    manifest,
                    card_ref,
                    PlaceCardOpts {
                        sec_id: sec_opt,
                        index: req.index,
                        mode,
                        env,
                        allow_duplicate: false,
                    },
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(true)
        }
        "place_card_cone" => {
            let sec_opt = (!req.container.trim().is_empty()).then_some(req.container.as_str());
            let mode = CardRenderMode::parse(&req.mode).unwrap_or(CardRenderMode::Full);
            let env = CardEnvKind::parse(&req.env).unwrap_or(CardEnvKind::Auto);
            place_card_with_cone_op(
                ws,
                manifest,
                req.card_ref.trim(),
                sec_opt,
                req.index,
                mode,
                env,
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }
        "move_dep_before" => {
            let dep = req.card_ref.trim();
            if !dep.is_empty() {
                move_dep_before_op(manifest, dep, &req.container, req.index.unwrap_or(0))
                    .map_err(|e| e.to_string())?;
            }
            Ok(true)
        }
        "remove_card" => {
            let removed_stmt_card = if let Some(items) =
                container_items_mut(manifest, &req.container)
                && let Some(idx) = req.index
                && idx < items.len()
            {
                match items.remove(idx) {
                    PaperItem::Card { card, mode, .. } if mode != CardRenderMode::Proof => {
                        Some(card)
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some(card_ref) = removed_stmt_card {
                for s in &mut manifest.sections {
                    s.items.retain(|it| {
                        !matches!(it, PaperItem::Card { card, mode, .. } if card == &card_ref && *mode == CardRenderMode::Proof)
                    });
                }
            }
            Ok(true)
        }
        "set_prose_setup" => {
            let flag = req.setup.unwrap_or(false);
            if !req.prose_id.trim().is_empty() {
                let target_pid = req.prose_id.trim();
                for s in &mut manifest.sections {
                    for it in &mut s.items {
                        if let PaperItem::Prose { prose, setup, .. } = it
                            && prose == target_pid
                        {
                            *setup = flag;
                        }
                    }
                    for sb in &mut s.subsections {
                        for it in &mut sb.items {
                            if let PaperItem::Prose { prose, setup, .. } = it
                                && prose == target_pid
                            {
                                *setup = flag;
                            }
                        }
                    }
                }
            } else if let Some(items) = container_items_mut(manifest, &req.container)
                && let Some(idx) = req.index
                && let Some(PaperItem::Prose { setup, .. }) = items.get_mut(idx)
            {
                *setup = flag;
            }
            Ok(true)
        }
        "drag_move" => {
            if let Some(src_idx) = req.index {
                move_item_to_op(
                    manifest,
                    &req.container,
                    src_idx,
                    &req.target_container,
                    req.target_index,
                )
                .map_err(|e| e.to_string())?;
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub async fn structure_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<StructureRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let dir = match manuscript_dir(&ws.root, &slug) {
        Ok(d) => d,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let manifest_raw = match fs::read_to_string(dir.join("paper.toml")) {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };
    if !req.expected_manifest_sha256.is_empty()
        && sha256_bytes(manifest_raw.as_bytes()) != req.expected_manifest_sha256
    {
        return json_err(
            StatusCode::CONFLICT,
            "Manuscript structure changed on disk; reload before editing.",
        );
    }
    let before = capture_before_snapshot(&ws.root, &slug);
    let mut manifest: PaperManifest = match toml::from_str(&manifest_raw) {
        Ok(m) => m,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    manifest.normalize_headings();
    let src_path = dir.join(manifest.engine.source_filename());
    let existing_src = match read_optional_file(&src_path) {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    if req.op == "strip_llm_blockers" {
        let cleaned: Vec<&str> = existing_src
            .lines()
            .filter(|line| detect_llm_chat_artifact_line(line).is_none())
            .collect();
        let mut next_src = cleaned.join("\n");
        if !next_src.ends_with('\n') {
            next_src.push('\n');
        }
        if let Err(e) = atomic_write_bytes(&src_path, next_src.as_bytes()) {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        record_after_snapshot(&state, &slug, "Strip LLM artifact lines", None, before);
        let ws_eval = evaluate_workspace(&ws);
        return match build_partial_for_state(
            &state,
            &ws,
            &ws_eval,
            &slug,
            Some("Stripped leftover LLM artifact lines."),
            None,
        ) {
            Ok(partial) => {
                Json(serde_json::json!({ "ok": true, "partial": partial })).into_response()
            }
            Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    let ws_eval = evaluate_workspace(&ws);

    if req.op == "set_proof_mode" {
        let slot_id = req.slot.trim();
        if slot_id.is_empty() {
            return json_err(StatusCode::BAD_REQUEST, "Missing `slot` for proof mode op");
        }
        let raw = if !req.placement.trim().is_empty() {
            req.placement.as_str()
        } else {
            req.mode.as_str()
        };
        let Some(placement) = ProofPlacement::parse(raw, None) else {
            return json_err(
                StatusCode::BAD_REQUEST,
                format!("Invalid proof placement `{raw}`"),
            );
        };
        let label = match placement {
            ProofPlacement::Deferred { .. } => "Defer proof to Appendix",
            ProofPlacement::Included => "Include proof inline",
            ProofPlacement::Sketch => "Switch proof to sketch",
            ProofPlacement::Omit => "Omit proof",
        };
        let out = match set_proof_placement_op(&ws, &ws_eval, &slug, slot_id, placement) {
            Ok(o) => o,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
        };
        record_after_snapshot(&state, &slug, label, None, before);
        return match build_partial_for_state(&state, &ws, &ws_eval, &slug, None, None) {
            Ok(partial) => Json(serde_json::json!({
                "ok": true,
                "partial": partial,
                "statement_slot": out.statement_slot,
                "proof_slot": out.proof_slot
            }))
            .into_response(),
            Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    let parsed = parse_fenced_manuscript(&existing_src, manifest.engine);
    let mut stash = match load_prose_stash(&ws.root, &slug) {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let stash_len_before = stash.entries.len();
    let mut prose_overrides: BTreeMap<String, String> = BTreeMap::new();
    let mut new_prose_id: Option<String> = None;
    let mut focus_sec_id: Option<String> = None;

    let handled =
        match apply_section_op(&req, &mut manifest, &parsed, &mut stash, &mut focus_sec_id) {
            Ok(true) => true,
            Ok(false) => match apply_item_op(
                &ws,
                &req,
                &mut manifest,
                &parsed,
                &mut stash,
                &mut prose_overrides,
                &mut new_prose_id,
            ) {
                Ok(b) => b,
                Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
            },
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e),
        };
    if !handled {
        return json_err(StatusCode::BAD_REQUEST, format!("Unknown op `{}`", req.op));
    }

    manifest.ensure_unique_slots();
    if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if stash.entries.len() != stash_len_before
        && let Err(e) = save_prose_stash(&ws.root, &slug, &stash)
    {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if let Err(e) = sync_manuscript_files(
        &ws,
        &ws_eval,
        &slug,
        &CardSyncAction::PreserveExisting,
        &prose_overrides,
    ) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    record_after_snapshot(&state, &slug, history_label_for_op(&req.op), None, before);

    match build_partial_for_state(&state, &ws, &ws_eval, &slug, None, None) {
        Ok(partial) => Json(serde_json::json!({
            "ok": true,
            "partial": partial,
            "focus_prose_id": new_prose_id,
            "focus_sec_id": focus_sec_id
        }))
        .into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
