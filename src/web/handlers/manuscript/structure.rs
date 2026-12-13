use super::json_err;
use crate::drivers::load_drivers;
use crate::library::detect_llm_chat_artifact_line;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSyncAction, PaperItem, PaperManifest, PaperSection,
    ParsedManuscriptSource, ProseStashFile, StashedProseEntry, heading_kind_label,
    load_prose_stash, manuscript_dir, parse_fenced_manuscript, save_paper_manifest,
    save_prose_stash, sync_manuscript_files, validate_manuscript_slug,
};
use crate::merkle::{evaluate_workspace, sha256_bytes};
use crate::web::http::{load_ws_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::views::manuscript::{ManuscriptViewOpts, build_manuscript_partial};
use crate::workspace::atomic_write_bytes;
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Utc;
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
    sub_id: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    target_container: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    target_index: Option<usize>,
    #[serde(default)]
    delta: Option<isize>,
    #[serde(default)]
    level: Option<u8>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    card_ref: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    stash_prose: bool,
    #[serde(default)]
    stash_id: String,
}

fn next_unique_id(prefix: &str, existing: &[String]) -> String {
    let mut n = 1usize;
    loop {
        let cand = format!("{prefix}-{n}");
        if !existing.iter().any(|x| x == &cand) {
            return cand;
        }
        n += 1;
    }
}

fn collect_all_prose_ids(manifest: &PaperManifest) -> Vec<String> {
    let mut ids = Vec::new();
    for s in &manifest.sections {
        for it in &s.items {
            if let PaperItem::Prose { prose, .. } = it {
                ids.push(prose.clone());
            }
        }
        for sb in &s.subsections {
            for it in &sb.items {
                if let PaperItem::Prose { prose, .. } = it {
                    ids.push(prose.clone());
                }
            }
        }
    }
    ids
}

fn container_items_mut<'a>(
    manifest: &'a mut PaperManifest,
    ckey: &str,
) -> Option<&'a mut Vec<PaperItem>> {
    if let Some(sec_id) = ckey.strip_prefix("sec:") {
        return manifest
            .sections
            .iter_mut()
            .find(|s| s.id == sec_id)
            .map(|s| &mut s.items);
    }
    if let Some(rest) = ckey.strip_prefix("sub:")
        && let Some((_sec_id, sub_id)) = rest.split_once(':')
    {
        return manifest
            .sections
            .iter_mut()
            .find(|s| s.id == sub_id)
            .map(|s| &mut s.items);
    }
    None
}

fn default_heading_title(level: u8) -> String {
    format!("New {}", heading_kind_label(level))
}

fn heading_id_prefix(level: u8) -> &'static str {
    match level {
        1 => "sec",
        2 => "sub",
        _ => "subsub",
    }
}

fn resolve_target_heading_id(req: &StructureRequest) -> &str {
    if !req.sub_id.is_empty() {
        &req.sub_id
    } else if !req.sec_id.is_empty() {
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

fn remove_card_everywhere(manifest: &mut PaperManifest, card_ref: &str) {
    for s in &mut manifest.sections {
        s.items
            .retain(|it| !matches!(it, PaperItem::Card { card, .. } if card == card_ref));
        for sb in &mut s.subsections {
            sb.items
                .retain(|it| !matches!(it, PaperItem::Card { card, .. } if card == card_ref));
        }
    }
}

fn stash_prose_items(
    items: &[PaperItem],
    parsed: &ParsedManuscriptSource,
    from_section: &str,
    stash: &mut ProseStashFile,
) {
    for it in items {
        if let PaperItem::Prose { prose, label } = it {
            let text = parsed
                .prose_blocks
                .get(prose)
                .map(|p| p.text.clone())
                .unwrap_or_default();
            if !text.trim().is_empty() {
                stash.entries.push(StashedProseEntry {
                    id: format!("stash-{}-{}", prose, Utc::now().timestamp_millis()),
                    label: label.clone().unwrap_or_else(|| from_section.to_string()),
                    text,
                    from_section: from_section.to_string(),
                    stashed_at: Utc::now(),
                });
            }
        }
    }
}

fn apply_section_op(
    req: &StructureRequest,
    manifest: &mut PaperManifest,
    parsed: &ParsedManuscriptSource,
    stash: &mut ProseStashFile,
    focus_sec_id: &mut Option<String>,
) -> bool {
    match req.op.as_str() {
        "add_section" => {
            let level = req.level.unwrap_or(1).clamp(1, 3);
            let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
            let sid = next_unique_id(heading_id_prefix(level), &ids);
            let title = if req.title.trim().is_empty() {
                default_heading_title(level)
            } else {
                req.title.trim().to_string()
            };
            let idx = req
                .index
                .unwrap_or(manifest.sections.len())
                .min(manifest.sections.len());
            manifest.sections.insert(
                idx,
                PaperSection {
                    id: sid.clone(),
                    title,
                    level,
                    items: Vec::new(),
                    subsections: Vec::new(),
                },
            );
            manifest.normalize_headings();
            *focus_sec_id = Some(sid);
            true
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
                let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
                let nid = next_unique_id(heading_id_prefix(level), &ids);
                let title = if req.title.trim().is_empty() {
                    default_heading_title(level)
                } else {
                    req.title.trim().to_string()
                };
                manifest.sections.insert(
                    insert_pos,
                    PaperSection {
                        id: nid.clone(),
                        title,
                        level,
                        items: Vec::new(),
                        subsections: Vec::new(),
                    },
                );
                manifest.normalize_headings();
                *focus_sec_id = Some(nid);
            }
            true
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
                        items: tail,
                        subsections: Vec::new(),
                    },
                );
                manifest.normalize_headings();
                *focus_sec_id = Some(nid);
            }
            true
        }
        "promote_heading" => {
            let target_id = resolve_target_heading_id(req).to_string();
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id)
                && manifest.promote_heading(pos)
            {
                *focus_sec_id = Some(target_id);
            }
            true
        }
        "demote_heading" => {
            let target_id = resolve_target_heading_id(req).to_string();
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == target_id)
                && manifest.demote_heading(pos)
            {
                *focus_sec_id = Some(target_id);
            }
            true
        }
        "rename_section" | "rename_subsection" => {
            let target_id = resolve_target_heading_id(req);
            if let Some(s) = manifest.sections.iter_mut().find(|s| s.id == target_id) {
                let t = req.title.trim();
                if !t.is_empty() {
                    s.title = t.to_string();
                }
            }
            true
        }
        "move_section" => {
            if let (Some(i), Some(d)) = (req.index, req.delta) {
                manifest.move_heading_sibling(i, d);
            }
            true
        }
        "drag_move_section" => {
            if let (Some(src), Some(dst)) = (req.index, req.target_index) {
                manifest.drag_move_heading_subtree(src, dst);
            }
            true
        }
        "delete_section" | "delete_subsection" => {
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
            true
        }
        "add_subsection" => {
            if let Some(pos) = manifest.sections.iter().position(|s| s.id == req.sec_id) {
                let parent_lvl = manifest.sections[pos].level.clamp(1, 3);
                let level = (parent_lvl + 1).min(3);
                let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
                let sbid = next_unique_id(&format!("sub-{}", req.sec_id), &ids);
                let title = if req.title.trim().is_empty() {
                    default_heading_title(level)
                } else {
                    req.title.trim().to_string()
                };
                let end = manifest.subtree_end(pos);
                let insert_pos = match req.index {
                    None => end,
                    Some(rel) => (pos + 1 + rel).min(end),
                };
                manifest.sections.insert(
                    insert_pos,
                    PaperSection {
                        id: sbid.clone(),
                        title,
                        level,
                        items: Vec::new(),
                        subsections: Vec::new(),
                    },
                );
                manifest.normalize_headings();
                *focus_sec_id = Some(sbid);
            }
            true
        }
        _ => false,
    }
}

fn apply_item_op(
    req: &StructureRequest,
    manifest: &mut PaperManifest,
    parsed: &ParsedManuscriptSource,
    stash: &mut ProseStashFile,
    prose_overrides: &mut BTreeMap<String, String>,
    new_prose_id: &mut Option<String>,
) -> bool {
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
                    },
                );
                prose_overrides.insert(pid.clone(), String::new());
                *new_prose_id = Some(pid);
            }
            true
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
            true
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
                        items: Vec::new(),
                        subsections: Vec::new(),
                    });
                }
                manifest.sections[0].items.push(PaperItem::Prose {
                    prose: pid.clone(),
                    label: (!entry.label.is_empty()).then_some(entry.label),
                });
                prose_overrides.insert(pid.clone(), entry.text);
                *new_prose_id = Some(pid);
            }
            true
        }
        "delete_stash" => {
            stash.entries.retain(|e| e.id != req.stash_id);
            true
        }
        "place_card" => {
            let target_items = if req.container.is_empty() {
                if manifest.sections.is_empty() {
                    manifest.sections.push(PaperSection {
                        id: "sec-1".into(),
                        title: "Introduction".into(),
                        level: 1,
                        items: Vec::new(),
                        subsections: Vec::new(),
                    });
                }
                Some(&mut manifest.sections[0].items)
            } else {
                container_items_mut(manifest, &req.container)
            };
            if let Some(items) = target_items
                && !req.card_ref.trim().is_empty()
            {
                let idx = req.index.unwrap_or(items.len()).min(items.len());
                items.insert(
                    idx,
                    PaperItem::Card {
                        card: req.card_ref.trim().to_string(),
                        mode: CardRenderMode::parse(&req.mode).unwrap_or(CardRenderMode::Full),
                        env: CardEnvKind::Auto,
                        slot: None,
                    },
                );
            }
            true
        }
        "move_dep_before" => {
            let dep = req.card_ref.trim().to_string();
            remove_card_everywhere(manifest, &dep);
            if let Some(items) = container_items_mut(manifest, &req.container) {
                let idx = req.index.unwrap_or(0).min(items.len());
                items.insert(
                    idx,
                    PaperItem::Card {
                        card: dep,
                        mode: CardRenderMode::Full,
                        env: CardEnvKind::Auto,
                        slot: None,
                    },
                );
            }
            true
        }
        "remove_card" => {
            if let Some(items) = container_items_mut(manifest, &req.container)
                && let Some(idx) = req.index
                && idx < items.len()
            {
                items.remove(idx);
            }
            true
        }
        "set_card_mode" => {
            if let Some(cmode) = CardRenderMode::parse(&req.mode)
                && let Some(items) = container_items_mut(manifest, &req.container)
                && let Some(idx) = req.index
                && let Some(PaperItem::Card { mode, .. }) = items.get_mut(idx)
            {
                *mode = cmode;
            }
            true
        }
        "move_item" => {
            if let (Some(idx), Some(delta)) = (req.index, req.delta)
                && let Some(items) = container_items_mut(manifest, &req.container)
            {
                let next = idx as isize + delta;
                if idx < items.len() && next >= 0 && (next as usize) < items.len() {
                    items.swap(idx, next as usize);
                }
            }
            true
        }
        "drag_move" => {
            if let Some(src_idx) = req.index
                && let Some(src_items) = container_items_mut(manifest, &req.container)
                && src_idx < src_items.len()
            {
                let same_container = req.container == req.target_container;
                let moved = src_items.remove(src_idx);
                if let Some(dst_items) = container_items_mut(manifest, &req.target_container) {
                    let mut dst_idx = req.target_index.unwrap_or(dst_items.len());
                    if same_container && src_idx < dst_idx {
                        dst_idx = dst_idx.saturating_sub(1);
                    }
                    let clamped = dst_idx.min(dst_items.len());
                    dst_items.insert(clamped, moved);
                }
            }
            true
        }
        _ => false,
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
    let mut manifest: PaperManifest = match toml::from_str(&manifest_raw) {
        Ok(m) => m,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    manifest.normalize_headings();
    let src_path = dir.join(manifest.engine.source_filename());
    let existing_src = fs::read_to_string(&src_path).unwrap_or_default();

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
        let ws_eval = evaluate_workspace(&ws);
        let drivers = load_drivers(&state.root).unwrap_or_default();
        return match build_manuscript_partial(
            &ws,
            &ws_eval,
            &drivers,
            &slug,
            ManuscriptViewOpts {
                active_slug: Some(&slug),
                active_job: None,
                msg: Some("Stripped leftover LLM artifact lines."),
                err: None,
            },
            state.mode,
            &state.csrf_token,
        ) {
            Ok(partial) => {
                Json(serde_json::json!({ "ok": true, "partial": partial })).into_response()
            }
            Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
    }

    let parsed = parse_fenced_manuscript(&existing_src, manifest.engine);
    let mut stash = load_prose_stash(&ws.root, &slug).unwrap_or_default();
    let mut prose_overrides: BTreeMap<String, String> = BTreeMap::new();
    let mut new_prose_id: Option<String> = None;
    let mut focus_sec_id: Option<String> = None;

    let handled = apply_section_op(&req, &mut manifest, &parsed, &mut stash, &mut focus_sec_id)
        || apply_item_op(
            &req,
            &mut manifest,
            &parsed,
            &mut stash,
            &mut prose_overrides,
            &mut new_prose_id,
        );
    if !handled {
        return json_err(StatusCode::BAD_REQUEST, format!("Unknown op `{}`", req.op));
    }

    manifest.ensure_unique_slots();
    if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if let Err(e) = save_prose_stash(&ws.root, &slug, &stash) {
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
