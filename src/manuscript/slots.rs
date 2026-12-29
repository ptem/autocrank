use super::fences::{extract_slot_inner_parts, parse_fenced_manuscript, parse_kv_tokens};
use super::model::{
    CardEnvKind, CardRenderMode, CardSyncState, ManuscriptEngine, PaperItem, PaperManifest,
    load_paper_manifest, manuscript_dir, read_optional_file, save_paper_manifest,
};
use super::render::{
    CardBlockAssembly, CardRenderOpts, assemble_card_block_body, render_card_block_with_opts,
    sanitize_fence_lines, short_sha12,
};
use super::render_md::RenderLinkContext;
use super::sync::{
    CardSyncAction, inspect_manuscript, render_manuscript_source, sync_manuscript_files,
    sync_manuscript_files_with_manifest,
};
use crate::merkle::{WorkspaceEvaluation, sha256_bytes};
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Result, anyhow, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;

pub struct SlotEditRequest<'a> {
    pub slot_id: &'a str,
    pub statement: Option<&'a str>,
    pub proof: Option<&'a str>,
    pub raw_body: Option<&'a str>,
    pub expected_source_sha256: Option<&'a str>,
    /// When `true` (used by `/slot/edit` and wrapper rewrites), advance
    /// the fence `local=` baseline to the new freshly-rendered hash so wrapper metadata edits do
    /// not falsely trigger `LocalConflict`.
    pub advance_local_baseline: bool,
}

#[derive(Debug, Clone)]
pub struct SlotUpdateOutcome {
    pub source_sha256: String,
    pub spliced_proof_tex: Option<String>,
}

fn find_slot_fence_span(
    lines: &[&str],
    engine: ManuscriptEngine,
    slot_id: &str,
) -> Option<(usize, usize, String, BTreeMap<String, String>)> {
    let prefix = engine.comment_prefix();
    let marker = format!("{prefix} autocrank:");
    let mut idx = 0usize;
    while idx < lines.len() {
        if let Some(rest) = lines[idx].trim().strip_prefix(&marker)
            && let Some(begin_rest) = rest.trim().strip_prefix("begin ")
        {
            let (card_ref, kv) = parse_kv_tokens(begin_rest);
            let mode = kv
                .get("mode")
                .cloned()
                .unwrap_or_else(|| "full".to_string());
            let parsed_slot = kv
                .get("slot")
                .cloned()
                .unwrap_or_else(|| format!("{card_ref}:{mode}"));
            if parsed_slot == slot_id {
                let mut end_idx = idx + 1;
                while end_idx < lines.len() {
                    if let Some(erest) = lines[end_idx].trim().strip_prefix(&marker)
                        && let Some(end_arg) = erest.trim().strip_prefix("end")
                    {
                        let end_key = end_arg.trim();
                        if end_key.is_empty() || end_key == slot_id || end_key == card_ref {
                            return Some((idx, end_idx, card_ref, kv));
                        }
                    }
                    end_idx += 1;
                }
            }
        }
        idx += 1;
    }
    None
}

struct ManifestCardSlot<'a> {
    card_ref: &'a str,
    mode: CardRenderMode,
    env: super::model::CardEnvKind,
    display_title: Option<&'a str>,
    backing: &'a [String],
}

fn find_manifest_card_slot<'a>(
    manifest: &'a super::model::PaperManifest,
    slot_id: &str,
) -> Option<ManifestCardSlot<'a>> {
    for sec in &manifest.sections {
        for it in sec
            .items
            .iter()
            .chain(sec.subsections.iter().flat_map(|s| s.items.iter()))
        {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                display_title,
                backing,
                ..
            } = it
                && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == slot_id
            {
                return Some(ManifestCardSlot {
                    card_ref: card.as_str(),
                    mode: *mode,
                    env: *env,
                    display_title: display_title.as_deref(),
                    backing: backing.as_slice(),
                });
            }
        }
    }
    None
}

/// Surgically update a single card slot's body inside `manuscripts/<slug>/paper.{tex,typ}` while
/// preserving surrounding prose, unmanaged TeX, and other card blocks.
/// Apply a single card-slot edit against an in-memory manuscript buffer without writing to disk.
pub(super) fn apply_slot_edit_in_memory(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    manifest: &super::model::PaperManifest,
    slug: &str,
    raw: &str,
    req: SlotEditRequest<'_>,
) -> Result<String> {
    let ManifestCardSlot {
        card_ref,
        mode,
        env,
        display_title,
        backing,
    } = find_manifest_card_slot(manifest, req.slot_id)
        .ok_or_else(|| anyhow!("unknown card slot `{}` in manuscript `{slug}`", req.slot_id))?;

    let normalized = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let Some((start_idx, end_idx, _, kv)) =
        find_slot_fence_span(&lines, manifest.engine, req.slot_id)
    else {
        bail!(
            "slot `{}` is not yet fenced in {}; run `autocrank manuscript sync {slug}` first",
            req.slot_id,
            manifest.engine.source_filename()
        );
    };

    let existing_body = lines[start_idx + 1..end_idx].join("\n");
    let link_ctx = RenderLinkContext::build(ws, manifest);

    let (th, card_slug) = card_ref
        .split_once('/')
        .ok_or_else(|| anyhow!("invalid card ref `{card_ref}`"))?;
    let td = ws
        .threads
        .get(th)
        .ok_or_else(|| anyhow!("unknown thread `{th}`"))?;
    let claim = td
        .claims
        .get(card_slug)
        .ok_or_else(|| anyhow!("unknown card `{card_ref}`"))?;

    let fresh = render_card_block_with_opts(
        td,
        card_slug,
        claim,
        CardRenderOpts {
            mode,
            env,
            display_title,
            backing,
            engine: manifest.engine,
            link_ctx: Some(&link_ctx),
        },
    );
    let fresh_sha12 = short_sha12(&fresh.body);

    let new_body = if let Some(raw_override) = req.raw_body {
        sanitize_fence_lines(raw_override.trim(), manifest.engine)
    } else {
        let cur_parts = extract_slot_inner_parts(&existing_body, mode, manifest.engine);
        if cur_parts.raw_wrapper_fallback {
            bail!(
                "slot `{}` has a custom outer wrapper in {}; edit it directly in the TeX tab or pass raw body",
                req.slot_id,
                manifest.engine.source_filename()
            );
        }
        let next_stmt = req
            .statement
            .map(|s| sanitize_fence_lines(s.trim(), manifest.engine))
            .unwrap_or(cur_parts.statement);
        let next_proof = req
            .proof
            .map(|s| sanitize_fence_lines(s.trim(), manifest.engine))
            .unwrap_or(cur_parts.proof);
        let (env_name, env_label, _) =
            env.resolve(claim.frontmatter.kind, &claim.frontmatter.title);
        let label_key = link_ctx.label_key_for(card_ref, env_name, card_slug);
        let (ref_env_label, ref_label_key) = link_ctx
            .placed_labels
            .get(card_ref)
            .map(|(el, lk)| (el.as_str(), lk.as_str()))
            .unwrap_or((env_label, label_key.as_str()));
        let eff_title = match display_title {
            Some(t) => t.trim(),
            None => claim.frontmatter.title.trim(),
        };
        assemble_card_block_body(&CardBlockAssembly {
            mode,
            env_name,
            env_label,
            ref_env_label,
            label_key: &label_key,
            ref_label_key,
            eff_title,
            stmt_tex: &next_stmt,
            pf_tex: &next_proof,
            engine: manifest.engine,
        })
    };

    let pfx = manifest.engine.comment_prefix();
    let local_hash = if req.advance_local_baseline {
        fresh_sha12
    } else {
        kv.get("local").cloned().unwrap_or(fresh_sha12)
    };
    let merkle_hash = kv.get("hash").cloned().unwrap_or_else(|| {
        ws_eval
            .card(th, card_slug)
            .map(|ev| ev.merkle_hash[..12.min(ev.merkle_hash.len())].to_string())
            .unwrap_or_default()
    });
    let new_begin_line = format!(
        "{pfx} autocrank:begin {card_ref} slot={} mode={} local={local_hash} hash={merkle_hash}",
        req.slot_id,
        mode.as_str()
    );

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + 8);
    for l in &lines[..start_idx] {
        out_lines.push((*l).to_string());
    }
    out_lines.push(new_begin_line);
    if !new_body.is_empty() {
        for l in new_body.lines() {
            out_lines.push(l.to_string());
        }
    }
    for l in &lines[end_idx..] {
        out_lines.push((*l).to_string());
    }
    let mut joined = out_lines.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    Ok(joined)
}

pub fn update_slot_block_in_file(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    req: SlotEditRequest<'_>,
) -> Result<SlotUpdateOutcome> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let _ = find_manifest_card_slot(&manifest, req.slot_id)
        .ok_or_else(|| anyhow!("unknown card slot `{}` in manuscript `{slug}`", req.slot_id))?;

    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let raw = if src_path.is_file() {
        fs::read_to_string(&src_path)?
    } else {
        let _ = sync_manuscript_files(
            ws,
            ws_eval,
            slug,
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )?;
        fs::read_to_string(&src_path)?
    };
    if let Some(exp) = req.expected_source_sha256
        && !exp.is_empty()
        && sha256_bytes(raw.as_bytes()) != exp
    {
        bail!("CONFLICT: manuscript changed on disk since you opened it; reload before saving");
    }

    let joined = apply_slot_edit_in_memory(ws, ws_eval, &manifest, slug, &raw, req)?;
    atomic_write_bytes(&src_path, joined.as_bytes())?;
    Ok(SlotUpdateOutcome {
        source_sha256: sha256_bytes(joined.as_bytes()),
        spliced_proof_tex: None,
    })
}

/// Return `true` when `slot_id`'s current fence `local=` hash in `existing_raw` matches the
/// freshly rendered upstream card under `manifest` (i.e. the slot is not upstream-stale).
pub fn slot_local_matches_upstream_fresh(
    ws: &Workspace,
    manifest: &super::model::PaperManifest,
    slot_id: &str,
    existing_raw: &str,
) -> bool {
    let Some(ManifestCardSlot {
        card_ref,
        mode,
        env,
        display_title,
        backing,
    }) = find_manifest_card_slot(manifest, slot_id)
    else {
        return false;
    };
    let normalized = existing_raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let Some((_, _, _, kv)) = find_slot_fence_span(&lines, manifest.engine, slot_id) else {
        return false;
    };
    let Some(local_hash) = kv.get("local") else {
        return false;
    };
    let Some((th, cid)) = card_ref.split_once('/') else {
        return false;
    };
    let Some(td) = ws.threads.get(th) else {
        return false;
    };
    let Some(claim) = td.claims.get(cid) else {
        return false;
    };
    let link_ctx = RenderLinkContext::build(ws, manifest);
    let fresh = render_card_block_with_opts(
        td,
        cid,
        claim,
        CardRenderOpts {
            mode,
            env,
            display_title,
            backing,
            engine: manifest.engine,
            link_ctx: Some(&link_ctx),
        },
    );
    short_sha12(&fresh.body) == *local_hash
}

/// Rewrite only the outer wrapper (`env`, `display_title`, `\label`) of a locally overridden slot
/// after manifest metadata changes, preserving the user's inner statement and proof text and
/// advancing `local=` so wrapper edits do not falsely flip the slot into `LocalConflict`.
pub fn rewrite_slot_outer_wrapper_in_file(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    slot_id: &str,
    advance_local_baseline: bool,
) -> Result<()> {
    let _ = update_slot_block_in_file(
        ws,
        ws_eval,
        slug,
        SlotEditRequest {
            slot_id,
            statement: None,
            proof: None,
            raw_body: None,
            expected_source_sha256: None,
            advance_local_baseline,
        },
    )?;
    Ok(())
}

/// Explicitly splice formatted helper proofs from selected `backing` cards into a slot's local
/// proof body (opt-in action only; never run automatically when attaching `backing`).
pub fn splice_backing_proofs_into_slot(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    slot_id: &str,
    selected_backing: &[String],
    expected_source_sha256: Option<&str>,
) -> Result<SlotUpdateOutcome> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let ManifestCardSlot {
        card_ref,
        mode,
        backing: slot_backing,
        ..
    } = find_manifest_card_slot(&manifest, slot_id)
        .ok_or_else(|| anyhow!("unknown card slot `{slot_id}` in manuscript `{slug}`"))?;
    if mode == CardRenderMode::Statement {
        bail!(
            "slot `{slot_id}` is in Statement-only mode; switch to Full/Proof/Appendix before splicing helper proofs"
        );
    }

    let targets: Vec<String> = if !selected_backing.is_empty() {
        selected_backing.to_vec()
    } else if !slot_backing.is_empty() {
        slot_backing.to_vec()
    } else {
        manifest
            .card_backing_map()
            .get(card_ref)
            .cloned()
            .unwrap_or_default()
    };
    if targets.is_empty() {
        bail!("slot `{slot_id}` has no attached backing helper cards to splice");
    }

    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let raw = fs::read_to_string(&src_path)?;
    let norm = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.lines().collect();
    let Some((si, ei, _, _)) = find_slot_fence_span(&lines, manifest.engine, slot_id) else {
        bail!("slot `{slot_id}` is not fenced in {}", src_path.display());
    };
    let cur_body = lines[si + 1..ei].join("\n");
    let cur_parts = extract_slot_inner_parts(&cur_body, mode, manifest.engine);
    if cur_parts.raw_wrapper_fallback {
        bail!("cannot auto-splice into slot `{slot_id}` because its outer wrapper was hand-edited");
    }

    let link_ctx = RenderLinkContext::build(ws, &manifest);
    let mut additions: Vec<String> = Vec::new();
    for bref in &targets {
        let Some((bt, bc)) = bref.split_once('/') else {
            continue;
        };
        let Some(btd) = ws.threads.get(bt) else {
            continue;
        };
        let Some(bcard) = btd.claims.get(bc) else {
            continue;
        };
        let rendered = render_card_block_with_opts(
            btd,
            bc,
            bcard,
            CardRenderOpts {
                mode: CardRenderMode::Full,
                env: super::model::CardEnvKind::Auto,
                display_title: None,
                backing: &[],
                engine: manifest.engine,
                link_ctx: Some(&link_ctx),
            },
        );
        let head = match manifest.engine {
            ManuscriptEngine::Tex => format!(
                "\\emph{{{}.}}",
                super::render::escape_tex_title_preserving_math(&bcard.frontmatter.title, false)
            ),
            ManuscriptEngine::Typst => format!("_{}._", bcard.frontmatter.title),
        };
        let piece = if rendered.proof_tex.trim().is_empty() {
            format!("{head} {}", rendered.statement_tex.trim())
        } else {
            format!("{head} {}", rendered.proof_tex.trim())
        };
        additions.push(piece);
    }
    if additions.is_empty() {
        bail!("none of the selected backing cards resolved in the workspace");
    }

    let spliced = additions.join("\n\n");
    let next_proof = if cur_parts.proof.trim().is_empty() {
        spliced.clone()
    } else {
        format!("{}\n\n{spliced}", cur_parts.proof.trim())
    };

    let mut out = update_slot_block_in_file(
        ws,
        ws_eval,
        slug,
        SlotEditRequest {
            slot_id,
            statement: None,
            proof: Some(&next_proof),
            raw_body: None,
            expected_source_sha256,
            advance_local_baseline: false,
        },
    )?;
    out.spliced_proof_tex = Some(spliced);
    Ok(out)
}

/// Update a single prose block inside `paper.tex` (or `.typ`) surgically without altering any
/// surrounding prose, unmanaged TeX, or card blocks.
/// Apply a single prose-block edit against an in-memory manuscript buffer without writing to disk.
pub(super) fn apply_prose_edit_in_memory(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    manifest: &super::model::PaperManifest,
    raw: &str,
    prose_id: &str,
    new_text: &str,
) -> Result<String> {
    let pfx = manifest.engine.comment_prefix();
    let start_tag = format!("{pfx} autocrank:prose {prose_id}");
    let end_tag = format!("{pfx} autocrank:end-prose {prose_id}");
    let clean_text = sanitize_fence_lines(new_text, manifest.engine);

    let normalized = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let start_idx = lines.iter().position(|l| l.trim() == start_tag);
    let end_idx = start_idx.and_then(|s| {
        lines[s + 1..]
            .iter()
            .position(|l| l.trim() == end_tag)
            .map(|rel| s + 1 + rel)
    });

    if let (Some(si), Some(ei)) = (start_idx, end_idx) {
        let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + 8);
        for l in &lines[..=si] {
            out_lines.push((*l).to_string());
        }
        if !clean_text.is_empty() {
            for l in clean_text.lines() {
                out_lines.push(l.to_string());
            }
        }
        for l in &lines[ei..] {
            out_lines.push((*l).to_string());
        }
        let mut joined = out_lines.join("\n");
        if !joined.ends_with('\n') {
            joined.push('\n');
        }
        Ok(joined)
    } else {
        let mut overrides = BTreeMap::new();
        overrides.insert(prose_id.to_string(), clean_text);
        render_manuscript_source(
            ws,
            ws_eval,
            manifest,
            raw,
            &overrides,
            &CardSyncAction::PreserveExisting,
        )
    }
}

pub fn update_prose_block_in_file(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    prose_id: &str,
    new_text: &str,
    expected_source_sha256: Option<&str>,
) -> Result<String> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let raw = if src_path.is_file() {
        fs::read_to_string(&src_path)?
    } else {
        String::new()
    };
    if let Some(exp) = expected_source_sha256
        && !exp.is_empty()
        && sha256_bytes(raw.as_bytes()) != exp
    {
        bail!("CONFLICT: manuscript changed on disk since you opened it; reload before saving");
    }
    let updated = apply_prose_edit_in_memory(ws, ws_eval, &manifest, &raw, prose_id, new_text)?;
    atomic_write_bytes(&src_path, updated.as_bytes())?;
    Ok(sha256_bytes(updated.as_bytes()))
}

#[derive(Debug)]
pub enum SlotEditError {
    BadInput(String),
    NotFound(String),
    Conflict(String),
    Internal(anyhow::Error),
}

impl fmt::Display for SlotEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadInput(m) | Self::NotFound(m) | Self::Conflict(m) => f.write_str(m),
            Self::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl SlotEditError {
    pub fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::BadInput(m) | Self::NotFound(m) | Self::Conflict(m) => anyhow!(m),
            Self::Internal(e) => e,
        }
    }

    fn from_slot_op(err: anyhow::Error) -> Self {
        let msg = err.to_string();
        if msg.starts_with("CONFLICT:") {
            Self::Conflict(msg)
        } else {
            Self::BadInput(msg)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub enum DisplayTitleEdit {
    #[default]
    Unchanged,
    Clear,
    Set(String),
}

#[derive(Debug, Clone, Default)]
pub struct ApplySlotEditInput<'a> {
    pub slot_id: &'a str,
    pub env: Option<&'a str>,
    pub display_title: DisplayTitleEdit,
    pub clear_backing: bool,
    pub replace_backing: Option<&'a [String]>,
    pub add_backing: &'a [String],
    pub remove_backing: &'a [String],
    pub statement: Option<&'a str>,
    pub proof: Option<&'a str>,
    pub raw_body: Option<&'a str>,
    pub expected_manifest_sha256: Option<&'a str>,
    pub expected_source_sha256: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ApplySlotEditOutcome {
    pub slot_id: String,
    pub source_sha256: String,
    pub engine: ManuscriptEngine,
    pub label_renamed: Option<(String, String)>,
}

struct SlotMetaMutation {
    slot_id: String,
    card_ref: String,
    mode: CardRenderMode,
    changed_env: Option<CardEnvKind>,
    manifest_changed: bool,
    wrapper_changed: bool,
}

fn normalize_backing_ref(raw: &str) -> Result<String, SlotEditError> {
    let trimmed = raw.trim();
    let Some((th, card)) = trimmed.split_once('/') else {
        return Err(SlotEditError::BadInput(format!(
            "Invalid backing card ref `{trimmed}` (expected `<thread>/<card>`)"
        )));
    };
    let th = th.trim();
    let card = card.trim();
    if th.is_empty() || card.is_empty() {
        return Err(SlotEditError::BadInput(format!(
            "Invalid backing card ref `{trimmed}` (expected `<thread>/<card>`)"
        )));
    }
    Ok(format!("{th}/{card}"))
}

fn apply_backing_edits(
    backing: &mut Vec<String>,
    clear: bool,
    replace: Option<&[String]>,
    add: &[String],
    remove: &[String],
) -> Result<bool, SlotEditError> {
    let mut changed = false;
    if clear {
        if !backing.is_empty() {
            backing.clear();
            changed = true;
        }
    } else if let Some(raw_list) = replace {
        let mut clean = Vec::new();
        for b in raw_list {
            if b.trim().is_empty() {
                continue;
            }
            let norm = normalize_backing_ref(b)?;
            if !clean.iter().any(|x| x == &norm) {
                clean.push(norm);
            }
        }
        if *backing != clean {
            *backing = clean;
            changed = true;
        }
    }
    for b in add {
        if b.trim().is_empty() {
            continue;
        }
        let norm = normalize_backing_ref(b)?;
        if !backing.iter().any(|x| x == &norm) {
            backing.push(norm);
            changed = true;
        }
    }
    for b in remove {
        let trimmed = b.trim();
        let norm = normalize_backing_ref(trimmed).unwrap_or_else(|_| trimmed.to_string());
        let before = backing.len();
        backing.retain(|x| x != trimmed && x != &norm);
        if backing.len() != before {
            changed = true;
        }
    }
    Ok(changed)
}

fn apply_manifest_slot_meta(
    manifest: &mut PaperManifest,
    slug: &str,
    input: &ApplySlotEditInput<'_>,
) -> Result<SlotMetaMutation, SlotEditError> {
    let next_env = match input.env {
        Some(e_raw) => Some(
            CardEnvKind::parse(e_raw)
                .ok_or_else(|| SlotEditError::BadInput(format!("Invalid env `{e_raw}`")))?,
        ),
        None => None,
    };

    for sec in &mut manifest.sections {
        for it in sec
            .items
            .iter_mut()
            .chain(sec.subsections.iter_mut().flat_map(|s| s.items.iter_mut()))
        {
            let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                display_title,
                backing,
                ..
            } = it
            else {
                continue;
            };
            if PaperItem::card_slot_id(card, *mode, slot.as_deref()) != input.slot_id {
                continue;
            }
            let mut manifest_changed = false;
            let mut wrapper_changed = false;
            let mut changed_env = None;

            if let Some(ne) = next_env
                && *env != ne
            {
                *env = ne;
                changed_env = Some(ne);
                manifest_changed = true;
                wrapper_changed = true;
            }
            match &input.display_title {
                DisplayTitleEdit::Unchanged => {}
                DisplayTitleEdit::Clear => {
                    if display_title.is_some() {
                        *display_title = None;
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                }
                DisplayTitleEdit::Set(dt) => {
                    let next_dt = Some(dt.trim().to_string());
                    if *display_title != next_dt {
                        *display_title = next_dt;
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                }
            }
            if apply_backing_edits(
                backing,
                input.clear_backing,
                input.replace_backing,
                input.add_backing,
                input.remove_backing,
            )? {
                manifest_changed = true;
            }
            return Ok(SlotMetaMutation {
                slot_id: PaperItem::card_slot_id(card, *mode, slot.as_deref()),
                card_ref: card.clone(),
                mode: *mode,
                changed_env,
                manifest_changed,
                wrapper_changed,
            });
        }
    }
    Err(SlotEditError::NotFound(format!(
        "unknown card slot `{}` in manuscript `{slug}`",
        input.slot_id
    )))
}

/// Apply slot metadata (`env`, `display_title`, `backing`) and/or local wording edits
/// (`statement`, `proof`, `raw_body`) through one shared CLI/Web path, enforcing `<thread>/<card>`
/// backing validation, optimistic sha256 concurrency checks, sibling `\ref{...}` re-sync on `env`
/// changes, companion proof environment alignment, and accurate `local=` baseline advancement.
pub fn apply_manuscript_slot_edit(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    input: &ApplySlotEditInput<'_>,
) -> Result<ApplySlotEditOutcome, SlotEditError> {
    let dir = manuscript_dir(&ws.root, slug).map_err(|e| SlotEditError::BadInput(e.to_string()))?;
    let manifest_raw = fs::read_to_string(dir.join("paper.toml"))
        .map_err(|e| SlotEditError::NotFound(e.to_string()))?;
    if let Some(exp) = input.expected_manifest_sha256.map(str::trim)
        && !exp.is_empty()
        && sha256_bytes(manifest_raw.as_bytes()) != exp
    {
        return Err(SlotEditError::Conflict(
            "Manuscript structure changed on disk; reload before editing.".to_string(),
        ));
    }
    let mut manifest: PaperManifest =
        toml::from_str(&manifest_raw).map_err(|e| SlotEditError::BadInput(e.to_string()))?;
    manifest.normalize_headings();

    let src_path = dir.join(manifest.engine.source_filename());
    let existing_src = read_optional_file(&src_path).map_err(SlotEditError::Internal)?;
    if let Some(exp) = input.expected_source_sha256.map(str::trim)
        && !exp.is_empty()
        && sha256_bytes(existing_src.as_bytes()) != exp
    {
        return Err(SlotEditError::Conflict(
            "CONFLICT: manuscript changed on disk since you opened it; reload before saving"
                .to_string(),
        ));
    }

    let pre_insp = inspect_manuscript(ws, ws_eval, slug).map_err(SlotEditError::Internal)?;
    let prev_state = pre_insp.slots.get(input.slot_id).map(|s| s.state);
    let was_fenced = pre_insp.parsed.card_blocks.contains_key(input.slot_id);
    let old_label_key = pre_insp
        .slots
        .get(input.slot_id)
        .map(|s| s.label_key.clone())
        .unwrap_or_default();
    let prev_synced_slots: BTreeSet<String> = pre_insp
        .slots
        .iter()
        .filter(|(k, s)| k.as_str() != input.slot_id && s.state == CardSyncState::Synced)
        .map(|(k, _)| k.clone())
        .collect();

    let old_manifest = manifest.clone();
    let mutation = apply_manifest_slot_meta(&mut manifest, slug, input)?;
    let has_body_edit =
        input.statement.is_some() || input.proof.is_some() || input.raw_body.is_some();
    let will_rewrite_target_wrapper = mutation.manifest_changed
        && mutation.wrapper_changed
        && was_fenced
        && !has_body_edit
        && matches!(
            prev_state,
            Some(
                CardSyncState::LocalOverride
                    | CardSyncState::CleanUpdate
                    | CardSyncState::LocalConflict
            )
        );
    let will_reassemble_target =
        (input.statement.is_some() || input.proof.is_some()) && input.raw_body.is_none();
    if will_rewrite_target_wrapper || will_reassemble_target {
        preflight_slot_not_raw_fallback(
            &existing_src,
            manifest.engine,
            &mutation.slot_id,
            mutation.mode,
        )
        .map_err(SlotEditError::from_slot_op)?;
    }
    if mutation.changed_env.is_some()
        && mutation.mode != CardRenderMode::Proof
        && !mutation.card_ref.is_empty()
    {
        for pid in collect_companion_proof_slot_ids(&manifest, &mutation.card_ref) {
            preflight_slot_not_raw_fallback(
                &existing_src,
                manifest.engine,
                &pid,
                CardRenderMode::Proof,
            )
            .map_err(SlotEditError::from_slot_op)?;
        }
    }
    let advance_local_baseline = mutation.wrapper_changed
        && slot_local_matches_upstream_fresh(ws, &old_manifest, &mutation.slot_id, &existing_src);

    if mutation.manifest_changed {
        manifest.ensure_unique_slots();

        let mut accept_set = BTreeSet::new();
        if mutation.wrapper_changed && !has_body_edit && prev_state == Some(CardSyncState::Synced) {
            accept_set.insert(mutation.slot_id.clone());
        }
        if mutation.changed_env.is_some() {
            accept_set.extend(prev_synced_slots);
        }
        if !accept_set.is_empty() || !was_fenced {
            let sync_action = if accept_set.is_empty() {
                CardSyncAction::PreserveExisting
            } else {
                CardSyncAction::AcceptSlots(accept_set)
            };
            sync_manuscript_files_with_manifest(
                ws,
                ws_eval,
                slug,
                &mut manifest,
                &sync_action,
                &BTreeMap::new(),
            )
            .map_err(SlotEditError::Internal)?;
        } else {
            let parsed_check = parse_fenced_manuscript(&existing_src, manifest.engine);
            if !parsed_check.unclosed_fences.is_empty() || !parsed_check.duplicate_fences.is_empty()
            {
                let mut errs = parsed_check.unclosed_fences;
                errs.extend(parsed_check.duplicate_fences);
                return Err(SlotEditError::Internal(anyhow!(
                    "refusing to sync manuscript with broken sync fences: {}",
                    errs.join("; ")
                )));
            }
            save_paper_manifest(&ws.root, slug, &manifest).map_err(SlotEditError::Internal)?;
        }
        if mutation.wrapper_changed
            && was_fenced
            && !has_body_edit
            && matches!(
                prev_state,
                Some(
                    CardSyncState::LocalOverride
                        | CardSyncState::CleanUpdate
                        | CardSyncState::LocalConflict
                )
            )
        {
            rewrite_slot_outer_wrapper_in_file(
                ws,
                ws_eval,
                slug,
                &mutation.slot_id,
                advance_local_baseline,
            )
            .map_err(SlotEditError::from_slot_op)?;
        }
    }

    if has_body_edit {
        update_slot_block_in_file(
            ws,
            ws_eval,
            slug,
            SlotEditRequest {
                slot_id: &mutation.slot_id,
                statement: input.statement,
                proof: input.proof,
                raw_body: input.raw_body,
                expected_source_sha256: None,
                advance_local_baseline,
            },
        )
        .map_err(SlotEditError::from_slot_op)?;
    }

    if let Some(ne) = mutation.changed_env
        && mutation.mode != CardRenderMode::Proof
        && !mutation.card_ref.is_empty()
    {
        sync_companion_proof_env(ws, ws_eval, slug, &mutation.card_ref, ne)
            .map_err(SlotEditError::from_slot_op)?;
    }

    let final_src = if mutation.manifest_changed || has_body_edit {
        read_optional_file(&src_path).map_err(SlotEditError::Internal)?
    } else {
        existing_src
    };
    let label_renamed = if mutation.changed_env.is_some()
        && !old_label_key.is_empty()
        && let Ok(post_insp) = inspect_manuscript(ws, ws_eval, slug)
        && let Some(new_lbl) = post_insp
            .slots
            .get(&mutation.slot_id)
            .map(|s| s.label_key.as_str())
        && new_lbl != old_label_key
    {
        Some((old_label_key, new_lbl.to_string()))
    } else {
        None
    };

    Ok(ApplySlotEditOutcome {
        slot_id: mutation.slot_id,
        source_sha256: sha256_bytes(final_src.as_bytes()),
        engine: manifest.engine,
        label_renamed,
    })
}

fn preflight_slot_not_raw_fallback(
    existing_src: &str,
    engine: ManuscriptEngine,
    slot_id: &str,
    mode: CardRenderMode,
) -> Result<()> {
    let normalized = existing_src.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let Some((start_idx, end_idx, _, _)) = find_slot_fence_span(&lines, engine, slot_id) else {
        return Ok(());
    };
    let existing_body = lines[start_idx + 1..end_idx].join("\n");
    let cur_parts = extract_slot_inner_parts(&existing_body, mode, engine);
    if cur_parts.raw_wrapper_fallback {
        bail!(
            "slot `{slot_id}` has a custom outer wrapper in {}; edit it directly in the TeX tab or pass raw body",
            engine.source_filename()
        );
    }
    Ok(())
}

fn collect_companion_proof_slot_ids(manifest: &PaperManifest, card_ref: &str) -> Vec<String> {
    let mut out = Vec::new();
    for sec in &manifest.sections {
        for it in sec
            .items
            .iter()
            .chain(sec.subsections.iter().flat_map(|sub| sub.items.iter()))
        {
            if let PaperItem::Card {
                card, mode, slot, ..
            } = it
                && card == card_ref
                && *mode == CardRenderMode::Proof
            {
                out.push(PaperItem::card_slot_id(card, *mode, slot.as_deref()));
            }
        }
    }
    out
}

/// When a statement-bearing slot changes `env`, also refresh any paired `Proof` slot's
/// `[Proof of <Env>~\ref{<label>}]` wrapper in `paper.tex` so cross-references stay valid.
pub fn sync_companion_proof_env(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    card_ref: &str,
    new_env: CardEnvKind,
) -> Result<()> {
    let old_manifest = load_paper_manifest(&ws.root, slug)?;
    let mut manifest = old_manifest.clone();
    let mut proof_slots: Vec<String> = Vec::new();
    for sec in &mut manifest.sections {
        for it in sec.items.iter_mut().chain(
            sec.subsections
                .iter_mut()
                .flat_map(|sub| sub.items.iter_mut()),
        ) {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                ..
            } = it
                && card == card_ref
                && *mode == CardRenderMode::Proof
            {
                *env = new_env;
                proof_slots.push(PaperItem::card_slot_id(card, *mode, slot.as_deref()));
            }
        }
    }
    if proof_slots.is_empty() {
        return Ok(());
    }
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let existing_src = read_optional_file(&src_path)?;
    let normalized = existing_src.replace("\r\n", "\n");
    let src_lines: Vec<&str> = normalized.lines().collect();
    let fenced_slots: Vec<String> = proof_slots
        .into_iter()
        .filter(|pid| find_slot_fence_span(&src_lines, manifest.engine, pid).is_some())
        .collect();
    for pid in &fenced_slots {
        preflight_slot_not_raw_fallback(
            &existing_src,
            manifest.engine,
            pid,
            CardRenderMode::Proof,
        )?;
    }
    let advance_flags: Vec<(String, bool)> = fenced_slots
        .iter()
        .map(|pid| {
            let adv = slot_local_matches_upstream_fresh(ws, &old_manifest, pid, &existing_src);
            (pid.clone(), adv)
        })
        .collect();
    let parsed_check = parse_fenced_manuscript(&existing_src, manifest.engine);
    if !parsed_check.unclosed_fences.is_empty() || !parsed_check.duplicate_fences.is_empty() {
        let mut errs = parsed_check.unclosed_fences;
        errs.extend(parsed_check.duplicate_fences);
        bail!(
            "refusing to sync manuscript with broken sync fences: {}",
            errs.join("; ")
        );
    }
    save_paper_manifest(&ws.root, slug, &manifest)?;
    for (pid, advance_local) in &advance_flags {
        rewrite_slot_outer_wrapper_in_file(ws, ws_eval, slug, pid, *advance_local)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_tex_inner_parts_with_math_brackets_and_nested_envs() {
        let body = "\\begin{theorem}[Bound on $R[x]$ and ${[}0,1{]}$]\\label{theorem:c1}\nLet $x \\in R[x]$.\n\\begin{itemize}\n  \\item Item 1.\n\\end{itemize}\n\\end{theorem}\n\\begin{proof}[Proof of Theorem~\\ref{theorem:c1}]\nWe argue:\n\\begin{enumerate}\n  \\item Step 1.\n\\end{enumerate}\n\\end{proof}";
        let parts = extract_slot_inner_parts(body, CardRenderMode::Full, ManuscriptEngine::Tex);
        assert!(!parts.raw_wrapper_fallback);
        assert!(parts.statement.starts_with("Let $x \\in R[x]$."));
        assert!(parts.statement.contains("\\end{itemize}"));
        assert!(parts.proof.starts_with("We argue:"));
        assert!(parts.proof.contains("\\end{enumerate}"));
    }

    #[test]
    fn extracts_typst_inner_parts_without_false_proof_matches() {
        let body = "*Theorem (Main).* <theorem:c1>\n_We discuss _Proof_ notation inside statement._\n_Proof._ Actual proof body.";
        let parts = extract_slot_inner_parts(body, CardRenderMode::Full, ManuscriptEngine::Typst);
        assert!(!parts.raw_wrapper_fallback);
        assert_eq!(
            parts.statement,
            "We discuss _Proof_ notation inside statement."
        );
        assert_eq!(parts.proof, "Actual proof body.");
    }

    #[test]
    fn flags_hand_mangled_wrapper_as_raw_fallback() {
        let body = "\\custombox{Arbitrary hand-written TeX}";
        let parts = extract_slot_inner_parts(body, CardRenderMode::Full, ManuscriptEngine::Tex);
        assert!(parts.raw_wrapper_fallback);
    }

    #[test]
    fn backing_edits_enforce_thread_slash_card_and_dedupe() {
        let mut backing = vec!["t1/helper-a".to_string()];
        let err = apply_backing_edits(&mut backing, false, None, &["bare-slug".to_string()], &[])
            .unwrap_err();
        assert!(matches!(err, SlotEditError::BadInput(_)));

        let changed = apply_backing_edits(
            &mut backing,
            false,
            Some(&[
                " t1 / helper-a ".to_string(),
                "t2/helper-b".to_string(),
                "t1/helper-a".to_string(),
            ]),
            &[],
            &[],
        )
        .unwrap();
        assert!(changed);
        assert_eq!(backing, vec!["t1/helper-a", "t2/helper-b"]);
    }

    #[test]
    fn raw_wrapper_fallback_preflight_prevents_double_wrap_and_manifest_drift() {
        use crate::manuscript::model::PaperSubsection;
        use crate::model::{CardKind, VerificationMode};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "slot-wrap", "t1", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Main Result", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "h1", "Helper", CardKind::Claim).unwrap();
        let ws = Workspace::load(root).unwrap();
        let ws_eval = crate::merkle::evaluate_workspace(&ws);

        crate::manuscript::create_manuscript(
            &ws,
            &ws_eval,
            "paper-one",
            "Paper One",
            vec![],
            ManuscriptEngine::Tex,
        )
        .unwrap();
        let mut m = load_paper_manifest(root, "paper-one").unwrap();
        m.sections = vec![crate::manuscript::PaperSection {
            id: "s1".into(),
            title: "Main".into(),
            level: 1,
            appendix: false,
            items: vec![PaperItem::Card {
                card: "t1/c1".into(),
                mode: CardRenderMode::Statement,
                env: CardEnvKind::Theorem,
                slot: Some("c1-stmt".into()),
                display_title: None,
                backing: Vec::new(),
                extra: BTreeMap::new(),
            }],
            subsections: vec![PaperSubsection {
                id: "sub1".into(),
                title: "Deferred Proofs".into(),
                items: vec![PaperItem::Card {
                    card: "t1/c1".into(),
                    mode: CardRenderMode::Proof,
                    env: CardEnvKind::Theorem,
                    slot: Some("c1-pf".into()),
                    display_title: None,
                    backing: Vec::new(),
                    extra: BTreeMap::new(),
                }],
                extra: BTreeMap::new(),
            }],
            extra: BTreeMap::new(),
        }];
        save_paper_manifest(root, "paper-one", &m).unwrap();
        sync_manuscript_files(
            &ws,
            &ws_eval,
            "paper-one",
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )
        .unwrap();

        let tex_path = root.join("manuscripts/paper-one/paper.tex");
        let toml_path = root.join("manuscripts/paper-one/paper.toml");

        // 1. Hand-edit `c1-stmt` into a custom raw wrapper.
        update_slot_block_in_file(
            &ws,
            &ws_eval,
            "paper-one",
            SlotEditRequest {
                slot_id: "c1-stmt",
                statement: None,
                proof: None,
                raw_body: Some("\\custombox{Hand-styled statement}"),
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )
        .unwrap();
        let tex_before = fs::read_to_string(&tex_path).unwrap();
        let toml_before = fs::read_to_string(&toml_path).unwrap();

        // Wrapper-rewriting edit (`display_title`) must fail as BadInput WITHOUT mutating paper.toml or paper.tex.
        let err = apply_manuscript_slot_edit(
            &ws,
            &ws_eval,
            "paper-one",
            &ApplySlotEditInput {
                slot_id: "c1-stmt",
                display_title: DisplayTitleEdit::Set("Renamed Title".into()),
                ..Default::default()
            },
        )
        .expect_err("wrapper rewrite on custom raw_wrapper_fallback slot must fail");
        assert!(matches!(err, SlotEditError::BadInput(_)));
        assert_eq!(fs::read_to_string(&tex_path).unwrap(), tex_before);
        assert_eq!(fs::read_to_string(&toml_path).unwrap(), toml_before);

        // Backing-only edit must still succeed on the custom-wrapped slot.
        apply_manuscript_slot_edit(
            &ws,
            &ws_eval,
            "paper-one",
            &ApplySlotEditInput {
                slot_id: "c1-stmt",
                add_backing: &["t1/h1".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // 2. Restore `c1-stmt` to standard wrapper, hand-edit subsection companion `c1-pf`,
        //    and verify changing `c1-stmt`'s env fails cleanly BEFORE saving paper.toml.
        update_slot_block_in_file(
            &ws,
            &ws_eval,
            "paper-one",
            SlotEditRequest {
                slot_id: "c1-stmt",
                statement: None,
                proof: None,
                raw_body: Some(
                    "\\begin{theorem}[Main Result]\\label{theorem:c1}\nBody.\n\\end{theorem}",
                ),
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )
        .unwrap();
        update_slot_block_in_file(
            &ws,
            &ws_eval,
            "paper-one",
            SlotEditRequest {
                slot_id: "c1-pf",
                statement: None,
                proof: None,
                raw_body: Some("\\customproof{Custom companion proof}"),
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )
        .unwrap();
        let tex_before2 = fs::read_to_string(&tex_path).unwrap();
        let toml_before2 = fs::read_to_string(&toml_path).unwrap();
        let err2 = apply_manuscript_slot_edit(
            &ws,
            &ws_eval,
            "paper-one",
            &ApplySlotEditInput {
                slot_id: "c1-stmt",
                env: Some("proposition"),
                ..Default::default()
            },
        )
        .expect_err("env change must preflight custom-wrapped subsection companion proof slot");
        assert!(matches!(err2, SlotEditError::BadInput(_)));
        assert_eq!(fs::read_to_string(&tex_path).unwrap(), tex_before2);
        assert_eq!(fs::read_to_string(&toml_path).unwrap(), toml_before2);
    }
}
