use super::model::{
    CardRenderMode, ManuscriptEngine, PaperItem, load_paper_manifest, manuscript_dir,
};
use super::render::{
    CardBlockAssembly, CardRenderOpts, assemble_card_block_body, find_matching_tex_bracket,
    render_card_block_with_opts, sanitize_fence_lines, short_sha12,
};
use super::render_md::RenderLinkContext;
use super::sync::{
    CardSyncAction, parse_kv_tokens, render_manuscript_source, sync_manuscript_files,
};
use crate::merkle::{WorkspaceEvaluation, sha256_bytes};
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Result, anyhow, bail};
use std::collections::BTreeMap;
use std::fs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSlotParts {
    pub statement: String,
    pub proof: String,
    pub raw_wrapper_fallback: bool,
}

/// Find the byte span `(inner_start, inner_end, block_end)` of `\begin{env_name}...\end{env_name}`
/// starting at `src[0]` (`\begin{env_name}`), tracking nested `\begin{env_name}` / `\end{env_name}`
/// occurrences safely.
fn parse_balanced_tex_env<'a>(src: &'a str, env_name: &str) -> Option<(&'a str, &'a str)> {
    let begin_tag = format!("\\begin{{{env_name}}}");
    let end_tag = format!("\\end{{{env_name}}}");
    if !src.starts_with(&begin_tag) {
        return None;
    }
    let mut pos = begin_tag.len();
    let mut depth = 1usize;
    while pos < src.len() {
        let rest = &src[pos..];
        let next_b = rest.find(&begin_tag);
        let next_e = rest.find(&end_tag)?;
        if let Some(nb) = next_b
            && nb < next_e
        {
            depth += 1;
            pos += nb + begin_tag.len();
            continue;
        }
        depth -= 1;
        if depth == 0 {
            let inner = &src[begin_tag.len()..pos + next_e];
            let after = &src[pos + next_e + end_tag.len()..];
            return Some((inner, after));
        }
        pos += next_e + end_tag.len();
    }
    None
}

fn read_leading_tex_env_name(src: &str) -> Option<&str> {
    let rest = src.strip_prefix("\\begin{")?;
    let end = rest.find('}')?;
    let name = &rest[..end];
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'*' || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(name)
}

fn strip_optional_bracket_and_label(inner: &str) -> String {
    let mut s = inner.trim_start();
    if s.starts_with('[')
        && let Some(end_b) = find_matching_tex_bracket(s)
    {
        s = s[end_b + 1..].trim_start();
    }
    if let Some(after_lbl) = s.strip_prefix("\\label{")
        && let Some(end_brace) = after_lbl.find('}')
    {
        s = after_lbl[end_brace + 1..].trim_start();
    }
    s.trim().to_string()
}

fn strip_optional_bracket_only(inner: &str) -> String {
    let mut s = inner.trim_start();
    if s.starts_with('[')
        && let Some(end_b) = find_matching_tex_bracket(s)
    {
        s = s[end_b + 1..].trim_start();
    }
    if let Some(after_ph) = s.strip_prefix("\\ifdefined\\phantomsection\\phantomsection\\fi") {
        s = after_ph.trim_start();
    }
    if let Some(after_lbl) = s.strip_prefix("\\label{ac-proof:")
        && let Some(end_brace) = after_lbl.find('}')
    {
        s = after_lbl[end_brace + 1..].trim_start();
    }
    s.trim().to_string()
}

/// Extract inner statement and proof bodies from a fenced card block (`pb.body`) across all five
/// `CardRenderMode` variants and both LaTeX and Typst engines. Sets `raw_wrapper_fallback = true`
/// whenever the user hand-edited the outer wrapper into a shape that cannot be safely stripped.
pub fn extract_slot_inner_parts(
    body: &str,
    mode: CardRenderMode,
    engine: ManuscriptEngine,
) -> ExtractedSlotParts {
    let trimmed = body.replace("\r\n", "\n");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return ExtractedSlotParts {
            statement: String::new(),
            proof: String::new(),
            raw_wrapper_fallback: false,
        };
    }

    match engine {
        ManuscriptEngine::Tex => extract_tex_slot_inner_parts(trimmed, mode),
        ManuscriptEngine::Typst => extract_typst_slot_inner_parts(trimmed, mode),
    }
}

fn extract_tex_slot_inner_parts(trimmed: &str, mode: CardRenderMode) -> ExtractedSlotParts {
    if mode == CardRenderMode::Proof {
        if let Some((pf_inner, after)) = parse_balanced_tex_env(trimmed, "proof")
            && after.trim().is_empty()
        {
            return ExtractedSlotParts {
                statement: String::new(),
                proof: strip_optional_bracket_only(pf_inner),
                raw_wrapper_fallback: false,
            };
        }
        return ExtractedSlotParts {
            statement: String::new(),
            proof: trimmed.to_string(),
            raw_wrapper_fallback: true,
        };
    }

    let Some(env_name) = read_leading_tex_env_name(trimmed) else {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    };
    if env_name == "proof" {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    }
    let Some((stmt_inner, rest)) = parse_balanced_tex_env(trimmed, env_name) else {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    };
    let statement = strip_optional_bracket_and_label(stmt_inner);
    let rest_trim = rest.trim();
    if rest_trim.is_empty() {
        return ExtractedSlotParts {
            statement,
            proof: String::new(),
            raw_wrapper_fallback: false,
        };
    }
    if let Some((pf_inner, after)) = parse_balanced_tex_env(rest_trim, "proof")
        && after.trim().is_empty()
    {
        return ExtractedSlotParts {
            statement,
            proof: strip_optional_bracket_only(pf_inner),
            raw_wrapper_fallback: false,
        };
    }
    ExtractedSlotParts {
        statement,
        proof: rest_trim.to_string(),
        raw_wrapper_fallback: true,
    }
}

fn find_anchored_typst_proof_marker(text: &str) -> Option<(usize, &'static str)> {
    const MARKERS: &[&str] = &[
        "_Proof._ ",
        "_Proof sketch._ ",
        "_Proof._\n",
        "_Proof sketch._\n",
    ];
    for &m in MARKERS {
        if text.starts_with(m) {
            return Some((0, m));
        }
    }
    let mut best: Option<(usize, &'static str)> = None;
    for &m in MARKERS {
        let needle = format!("\n{m}");
        if let Some(pos) = text.find(&needle) {
            let start = pos + 1;
            if best.is_none_or(|(b, _)| start < b) {
                best = Some((start, m));
            }
        }
    }
    best
}

fn extract_typst_slot_inner_parts(trimmed: &str, mode: CardRenderMode) -> ExtractedSlotParts {
    if mode == CardRenderMode::Proof {
        if let Some((0, marker)) = find_anchored_typst_proof_marker(trimmed) {
            return ExtractedSlotParts {
                statement: String::new(),
                proof: trimmed[marker.len()..].trim().to_string(),
                raw_wrapper_fallback: false,
            };
        }
        return ExtractedSlotParts {
            statement: String::new(),
            proof: trimmed.to_string(),
            raw_wrapper_fallback: true,
        };
    }

    let (stmt_chunk, proof_str) = match find_anchored_typst_proof_marker(trimmed) {
        Some((pos, marker)) => (
            trimmed[..pos].trim(),
            trimmed[pos + marker.len()..].trim().to_string(),
        ),
        None => (trimmed, String::new()),
    };

    if let Some((head, body_raw)) = stmt_chunk.split_once('\n') {
        let head_t = head.trim();
        let body_t = body_raw.trim();
        if head_t.starts_with('*')
            && head_t.contains(".*")
            && let Some(inner) = body_t.strip_prefix('_').and_then(|s| s.strip_suffix('_'))
        {
            return ExtractedSlotParts {
                statement: inner.trim().to_string(),
                proof: proof_str,
                raw_wrapper_fallback: false,
            };
        }
    }
    ExtractedSlotParts {
        statement: stmt_chunk.to_string(),
        proof: proof_str,
        raw_wrapper_fallback: true,
    }
}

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
pub fn update_slot_block_in_file(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    req: SlotEditRequest<'_>,
) -> Result<SlotUpdateOutcome> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let ManifestCardSlot {
        card_ref,
        mode,
        env,
        display_title,
        backing,
    } = find_manifest_card_slot(&manifest, req.slot_id)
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
    let link_ctx = RenderLinkContext::build(ws, &manifest);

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
        if cur_parts.raw_wrapper_fallback && (req.statement.is_some() || req.proof.is_some()) {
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

    let updated = if let (Some(si), Some(ei)) = (start_idx, end_idx) {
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
        joined
    } else {
        let mut overrides = BTreeMap::new();
        overrides.insert(prose_id.to_string(), clean_text);
        render_manuscript_source(
            ws,
            ws_eval,
            &manifest,
            &raw,
            &overrides,
            &CardSyncAction::PreserveExisting,
        )?
    };
    atomic_write_bytes(&src_path, updated.as_bytes())?;
    Ok(sha256_bytes(updated.as_bytes()))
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
}
