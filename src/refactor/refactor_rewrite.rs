use crate::katex_lint::{
    advance_code_or_fence, is_escaped_backslash_parity, scan_markdown_math_spans,
};
use crate::manuscript::{PaperItem, load_paper_manifest, manuscript_dir};
use crate::merkle::parse_card_ref;
use crate::workspace::{FenceState, is_h2_heading, match_h2_keyword};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub(super) fn normalize_card_ref_for_move(
    raw: &str,
    owner_pre_thread: &str,
    owner_post_thread: &str,
    src_thread: &str,
    dst_thread: &str,
    moved_cards: &BTreeSet<String>,
) -> String {
    let (dt, dc) = parse_card_ref(owner_pre_thread, raw);
    let post_dep_thread = if dt == src_thread && moved_cards.contains(dc) {
        dst_thread
    } else {
        dt
    };
    if post_dep_thread == owner_post_thread {
        dc.to_string()
    } else {
        format!("{post_dep_thread}/{dc}")
    }
}

pub(super) fn rewrite_ref_list(
    refs: &[String],
    owner_pre_thread: &str,
    owner_post_thread: &str,
    src_thread: &str,
    dst_thread: &str,
    moved_cards: &BTreeSet<String>,
) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(refs.len());
    let mut changed = false;
    for raw in refs {
        let next = normalize_card_ref_for_move(
            raw,
            owner_pre_thread,
            owner_post_thread,
            src_thread,
            dst_thread,
            moved_cards,
        );
        if next != *raw {
            changed = true;
        }
        if !out.contains(&next) {
            out.push(next);
        }
    }
    (out, changed)
}

pub(super) struct WikilinkRewriteCtx<'a> {
    pub owner_pre_thread: &'a str,
    pub owner_post_thread: &'a str,
    pub src_thread: &'a str,
    pub dst_thread: &'a str,
    pub moved_cards: &'a BTreeSet<String>,
    pub remaining_src_cards: &'a BTreeSet<String>,
}

/// Rewrite `[[...]]` wiki-links inside unhashed Markdown (`## Notes` or `notes/*.md`), skipping
/// math spans (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`), code spans/fences, and backslash escapes,
/// in strict O(N) time. Returns `None` if nothing changed (zero unnecessary allocation).
pub(super) fn rewrite_unhashed_wikilinks(
    text: &str,
    ctx: &WikilinkRewriteCtx<'_>,
) -> Option<String> {
    if !text.contains("[[") {
        return None;
    }
    let spans = scan_markdown_math_spans(text, None);
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut changed = false;
    let mut i = 0usize;
    let mut span_idx = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    while i < n {
        while span_idx < spans.len() && spans[span_idx].end <= i {
            span_idx += 1;
        }
        if span_idx < spans.len() && i == spans[span_idx].start {
            let sp = &spans[span_idx];
            out.push_str(&text[sp.start..sp.end]);
            i = sp.end;
            span_idx += 1;
            continue;
        }
        if let Some(next_i) = advance_code_or_fence(text, i, &mut fence) {
            out.push_str(&text[i..next_i]);
            i = next_i;
            continue;
        }

        if text[i..].starts_with("[[") && !is_escaped_backslash_parity(bytes, i) {
            // Bound search to the current line for strict O(N) behavior.
            let line_end = text[i + 2..].find('\n').map_or(n, |rel| i + 2 + rel);
            if let Some(rel_end) = text[i + 2..line_end].find("]]") {
                let inner = &text[i + 2..i + 2 + rel_end];
                if !inner.contains('[') && !inner.contains(']') {
                    let (target, label_opt) = match inner.split_once('|') {
                        Some((t, l)) => (t.trim(), Some(l)),
                        None => (inner.trim(), None),
                    };
                    let replacement_target: Option<String> = if target.contains('#') {
                        None
                    } else if let Some((t_part, c_part)) = target.split_once('/') {
                        if t_part == ctx.src_thread && ctx.moved_cards.contains(c_part) {
                            if ctx.owner_post_thread == ctx.dst_thread {
                                Some(c_part.to_string())
                            } else {
                                Some(format!("{}/{c_part}", ctx.dst_thread))
                            }
                        } else {
                            None
                        }
                    } else if ctx.owner_pre_thread == ctx.src_thread
                        && ctx.moved_cards.contains(target)
                    {
                        if ctx.owner_post_thread == ctx.dst_thread {
                            None
                        } else {
                            Some(format!("{}/{target}", ctx.dst_thread))
                        }
                    } else if ctx.owner_pre_thread == ctx.src_thread
                        && ctx.owner_post_thread == ctx.dst_thread
                        && ctx.remaining_src_cards.contains(target)
                    {
                        // Moved card had a bare local link to a card that remained in `src_thread`.
                        Some(format!("{}/{target}", ctx.src_thread))
                    } else {
                        None
                    };
                    if let Some(new_t) = replacement_target
                        && new_t != target
                    {
                        out.push_str("[[");
                        out.push_str(&new_t);
                        if let Some(lbl) = label_opt {
                            out.push('|');
                            out.push_str(lbl);
                        }
                        out.push_str("]]");
                        changed = true;
                        i = i + 2 + rel_end + 2;
                        continue;
                    }
                }
            }
        }

        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    changed.then_some(out)
}

/// Rewrite wiki-links ONLY inside unhashed `## Notes` segments of a card body, matching
/// `card_doc::split_body_sections_for_kind` exactly: any subsequent non-Notes `## ` heading
/// (such as `## Appendix` or `## Proof (continued)`) switches back to hashed content and is
/// left byte-for-byte untouched.
pub(super) fn rewrite_card_notes_section(
    body: &str,
    ctx: &WikilinkRewriteCtx<'_>,
) -> Option<String> {
    if !body.contains("[[") {
        return None;
    }
    let mut fence = FenceState::default();
    let mut in_notes = false;
    let mut segments: Vec<(bool, String)> = Vec::new();
    let mut cur_buf = String::new();
    let mut cur_is_notes = false;

    for line in body.split_inclusive('\n') {
        let stripped = line.strip_suffix('\n').unwrap_or(line);
        let stripped = stripped.strip_suffix('\r').unwrap_or(stripped);
        let inside_fence = fence.step(stripped);
        let mut next_in_notes = in_notes;
        if !inside_fence && is_h2_heading(stripped) {
            next_in_notes = match_h2_keyword(stripped, &["notes"]).is_some();
        }
        if next_in_notes != cur_is_notes && !cur_buf.is_empty() {
            segments.push((cur_is_notes, std::mem::take(&mut cur_buf)));
        }
        cur_is_notes = next_in_notes;
        cur_buf.push_str(line);
        in_notes = next_in_notes;
    }
    if !cur_buf.is_empty() {
        segments.push((cur_is_notes, cur_buf));
    }

    let mut any_changed = false;
    let mut out = String::with_capacity(body.len());
    for (is_notes, seg) in segments {
        if is_notes && let Some(rewritten) = rewrite_unhashed_wikilinks(&seg, ctx) {
            out.push_str(&rewritten);
            any_changed = true;
        } else {
            out.push_str(&seg);
        }
    }
    any_changed.then_some(out)
}

pub(super) fn rewrite_manuscript_card_refs(
    root: &Path,
    slug: &str,
    src_thread: &str,
    dst_thread: &str,
    moved_set: &BTreeSet<String>,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<()> {
    let mut manifest = load_paper_manifest(root, slug)?;
    let mut card_renames: BTreeMap<String, String> = BTreeMap::new();
    let mut slot_renames: BTreeMap<String, String> = BTreeMap::new();

    let mut rewrite_item = |item: &mut PaperItem| {
        if let PaperItem::Card {
            card,
            mode,
            slot,
            backing,
            ..
        } = item
        {
            let (ct, cc) = parse_card_ref("", card);
            if ct == src_thread && moved_set.contains(cc) {
                let old_card = card.clone();
                let new_card = format!("{dst_thread}/{cc}");
                let old_base_slot = format!("{old_card}:{}", mode.as_str());
                let new_base_slot = format!("{new_card}:{}", mode.as_str());
                let old_eff_slot = PaperItem::card_slot_id(&old_card, *mode, slot.as_deref());
                let new_eff_slot = if let Some(s) = slot.as_deref() {
                    if s == old_base_slot {
                        *slot = Some(new_base_slot.clone());
                        new_base_slot.clone()
                    } else if let Some(suffix) = s.strip_prefix(&format!("{old_base_slot}#")) {
                        let renamed = format!("{new_base_slot}#{suffix}");
                        *slot = Some(renamed.clone());
                        renamed
                    } else {
                        s.to_string()
                    }
                } else {
                    new_base_slot.clone()
                };
                *card = new_card.clone();
                card_renames.insert(old_card, new_card);
                slot_renames.insert(old_eff_slot, new_eff_slot);
            }
            for b in backing.iter_mut() {
                let (bt, bc) = parse_card_ref("", b);
                if bt == src_thread && moved_set.contains(bc) {
                    let old_b = b.clone();
                    let new_b = format!("{dst_thread}/{bc}");
                    *b = new_b.clone();
                    card_renames.insert(old_b, new_b);
                }
            }
        }
    };
    for sec in &mut manifest.sections {
        for it in &mut sec.items {
            rewrite_item(it);
        }
        for sub in &mut sec.subsections {
            for it in &mut sub.items {
                rewrite_item(it);
            }
        }
    }
    let mdir = manuscript_dir(root, slug)?;
    let manifest_path = mdir.join("paper.toml");
    let manifest_body = toml::to_string_pretty(&manifest)
        .with_context(|| format!("serialize paper.toml for manuscript `{slug}`"))?;
    tx.overwrite(&manifest_path, manifest_body.as_bytes())?;

    let src_file = mdir.join(manifest.engine.source_filename());
    if src_file.is_file() && (!card_renames.is_empty() || !slot_renames.is_empty()) {
        let prefix = manifest.engine.comment_prefix();
        let marker = format!("{prefix} autocrank:");
        let raw = fs::read_to_string(&src_file)?;
        let mut changed = false;
        let mut out_lines: Vec<String> = Vec::new();
        for line in raw.replace("\r\n", "\n").lines() {
            let mut cur = line.to_string();
            if let Some(rest_raw) = line.trim_start().strip_prefix(&marker) {
                let rest = rest_raw.trim();
                if let Some(begin_rest) = rest.strip_prefix("begin ") {
                    let tokens: Vec<&str> = begin_rest.split_whitespace().collect();
                    if let Some(&first_tok) = tokens.first() {
                        let mut new_tokens: Vec<String> = Vec::with_capacity(tokens.len());
                        let mut line_ch = false;
                        if let Some(new_c) = card_renames.get(first_tok) {
                            new_tokens.push(new_c.clone());
                            line_ch = true;
                        } else {
                            new_tokens.push(first_tok.to_string());
                        }
                        for &tok in &tokens[1..] {
                            if let Some(old_slot) = tok.strip_prefix("slot=")
                                && let Some(new_slot) = slot_renames.get(old_slot)
                            {
                                new_tokens.push(format!("slot={new_slot}"));
                                line_ch = true;
                            } else {
                                new_tokens.push(tok.to_string());
                            }
                        }
                        if line_ch {
                            let lead = &line[..line.len() - line.trim_start().len()];
                            cur = format!("{lead}{marker}begin {}", new_tokens.join(" "));
                            changed = true;
                        }
                    }
                } else if let Some(end_tok) = rest.strip_prefix("end ") {
                    let end_key = end_tok.trim();
                    let mapped = slot_renames
                        .get(end_key)
                        .or_else(|| card_renames.get(end_key));
                    if let Some(new_end) = mapped {
                        let lead = &line[..line.len() - line.trim_start().len()];
                        cur = format!("{lead}{marker}end {new_end}");
                        changed = true;
                    }
                }
            }
            out_lines.push(cur);
        }
        if changed {
            let mut out = out_lines.join("\n");
            if raw.ends_with('\n') {
                out.push('\n');
            }
            tx.overwrite(&src_file, out.as_bytes())?;
        }
    }
    let _ = crate::manuscript::rekey_slot_receipts_file_in_tx(
        root,
        slug,
        &card_renames,
        &slot_renames,
        tx,
    )?;
    Ok(())
}
