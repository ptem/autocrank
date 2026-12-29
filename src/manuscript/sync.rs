use super::bib::export_manuscript_bib;
use super::fences::extract_slot_inner_parts;
use super::format::{
    CollectedMacros, MacroConflict, collect_manuscript_macros, render_preamble_block,
    resolve_effective_manuscript_format, uses_ams_document_class,
};
use super::model::{
    CardRenderMode, ManuscriptEngine, PaperItem, PaperManifest, ResolvedManuscriptFormat,
    ThmNumbering, load_paper_manifest, manuscript_dir, save_paper_manifest,
};
use super::pdf_anchors::{ManuscriptPdfAnchors, extract_manuscript_pdf_anchors};
use super::pool::{UnplacedPoolCard, analyze_manuscript_dependencies, compute_unplaced_pool};
use super::render::{
    CardRenderOpts, DiffHunk, build_structured_hunks, classify_diff_scope,
    escape_tex_title_preserving_math, render_card_block_with_opts, sanitize_fence_lines,
    short_sha12,
};
use super::render_md::RenderLinkContext;
use crate::merkle::{WorkspaceEvaluation, parse_card_ref, sha256_bytes};
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

pub use super::fences::{ParsedManuscriptSource, parse_fenced_manuscript};
pub use super::model::{CardSlotInspection, CardSyncState};

#[derive(Debug, Clone)]
pub struct ManuscriptInspection {
    pub slug: String,
    pub manifest: PaperManifest,
    pub format: ResolvedManuscriptFormat,
    pub macros: CollectedMacros,
    pub source_raw: String,
    pub source_sha256: String,
    pub manifest_sha256: String,
    pub parsed: ParsedManuscriptSource,
    pub slots: BTreeMap<String, CardSlotInspection>,
    pub missing_deps: BTreeMap<String, Vec<String>>,
    pub out_of_order_deps: BTreeMap<String, Vec<String>>,
    pub missing_dep_pool: BTreeSet<String>,
    pub unplaced_pool: Vec<UnplacedPoolCard>,
    pub pdf_anchors: ManuscriptPdfAnchors,
    pub unverified_placed: Vec<String>,
    pub unverified_backing: Vec<(String, String)>,
    pub flagged_source_placed: Vec<(String, String)>,
    pub spool_conv_conflicts: Vec<String>,
    pub bib_keys: Vec<String>,
    pub unplaced_wikilinks: Vec<(String, String)>,
    pub has_pdf: bool,
    pub pdf_is_stale: bool,
}

impl ManuscriptInspection {
    pub fn clean_update_slots(&self) -> Vec<&str> {
        self.slots
            .values()
            .filter(|s| s.state == CardSyncState::CleanUpdate)
            .map(|s| s.slot.as_str())
            .collect()
    }

    pub fn conflict_slots(&self) -> Vec<&str> {
        self.slots
            .values()
            .filter(|s| s.state == CardSyncState::LocalConflict)
            .map(|s| s.slot.as_str())
            .collect()
    }

    pub fn macro_conflicts(&self) -> &[MacroConflict] {
        &self.macros.conflicts
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardSyncAction {
    PreserveExisting,
    AcceptSlot(String),
    AcceptSlots(BTreeSet<String>),
    AcceptAllClean,
    KeepLocalOverride(String),
}

fn extract_slot_parts_and_diff(
    state: CardSyncState,
    mode: CardRenderMode,
    engine: ManuscriptEngine,
    current_body: &str,
    rendered: &super::render::RenderedCardParts,
) -> (String, String, bool, String) {
    let (current_statement_tex, current_proof_tex, raw_wrapper_fallback) = if current_body
        .trim()
        .is_empty()
    {
        (
            rendered.statement_tex.clone(),
            rendered.proof_tex.clone(),
            false,
        )
    } else if state == CardSyncState::Synced && mode != CardRenderMode::Sketch {
        match mode {
            CardRenderMode::Statement => (
                rendered.statement_tex.trim().to_string(),
                String::new(),
                false,
            ),
            CardRenderMode::Proof => (String::new(), rendered.proof_tex.trim().to_string(), false),
            CardRenderMode::Full | CardRenderMode::Appendix | CardRenderMode::Sketch => (
                rendered.statement_tex.trim().to_string(),
                rendered.proof_tex.trim().to_string(),
                false,
            ),
        }
    } else {
        let ext = extract_slot_inner_parts(current_body, mode, engine);
        (ext.statement, ext.proof, ext.raw_wrapper_fallback)
    };
    let diff_scope = if matches!(
        state,
        CardSyncState::CleanUpdate | CardSyncState::LocalConflict | CardSyncState::LocalOverride
    ) {
        classify_diff_scope(current_body, &rendered.body)
    } else {
        String::new()
    };
    (
        current_statement_tex,
        current_proof_tex,
        raw_wrapper_fallback,
        diff_scope,
    )
}

pub fn inspect_manuscript(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
) -> Result<ManuscriptInspection> {
    const MAX_MANUSCRIPT_FILE_BYTES: u64 = 16 * 1024 * 1024;
    let dir = manuscript_dir(&ws.root, slug)?;
    let manifest_bytes = crate::fsutil::read_regular_file_bounded(
        &dir.join("paper.toml"),
        MAX_MANUSCRIPT_FILE_BYTES,
    )
    .with_context(|| format!("missing or invalid manuscripts/{slug}/paper.toml"))?;
    let manifest_raw = String::from_utf8(manifest_bytes)
        .with_context(|| format!("manuscripts/{slug}/paper.toml is not UTF-8"))?;
    let manifest_sha256 = sha256_bytes(manifest_raw.as_bytes());
    let mut manifest: PaperManifest = toml::from_str(&manifest_raw)
        .with_context(|| format!("invalid manuscripts/{slug}/paper.toml"))?;
    manifest.normalize_headings();
    let format = resolve_effective_manuscript_format(&ws.config, manifest.format.as_ref());
    let macros = collect_manuscript_macros(ws, &manifest);

    let src_path = dir.join(manifest.engine.source_filename());
    let source_raw = if fs::symlink_metadata(&src_path).is_ok() {
        let raw_bytes =
            crate::fsutil::read_regular_file_bounded(&src_path, MAX_MANUSCRIPT_FILE_BYTES)
                .with_context(|| format!("failed reading {}", src_path.display()))?;
        String::from_utf8(raw_bytes)
            .with_context(|| format!("manuscript source {} is not UTF-8", src_path.display()))?
    } else {
        String::new()
    };
    let source_sha256 = sha256_bytes(source_raw.as_bytes());
    let parsed = parse_fenced_manuscript(&source_raw, manifest.engine);

    let link_ctx = RenderLinkContext::build(ws, &manifest);
    let mut slots: BTreeMap<String, CardSlotInspection> = BTreeMap::new();
    let mut placed_order: Vec<String> = Vec::new();
    let mut placed_pos: BTreeMap<String, usize> = BTreeMap::new();
    let mut proof_pos: BTreeMap<String, usize> = BTreeMap::new();
    let mut all_unplaced_wikilinks: Vec<(String, String)> = Vec::new();

    let metas = manifest.heading_metas();
    let mut global_seq = 0usize;
    let mut major_seq = 0usize;
    let mut sub_seq = 0usize;
    let mut prev_major_lbl = String::new();
    let mut prev_sub = 0usize;
    let mut stmt_disp_nums: BTreeMap<String, String> = BTreeMap::new();
    let card_backing_map = manifest.card_backing_map();

    for (si, sec) in manifest.sections.iter().enumerate() {
        let meta = &metas[si];
        if meta.major_label != prev_major_lbl {
            prev_major_lbl = meta.major_label.clone();
            major_seq = 0;
            prev_sub = 0;
            sub_seq = 0;
        }
        if meta.sub_number != prev_sub {
            prev_sub = meta.sub_number;
            sub_seq = 0;
        }
        for item in &sec.items {
            let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                display_title,
                backing,
                ..
            } = item
            else {
                continue;
            };
            let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
            // Deferred Proof-only slots never increment LaTeX theorem counters; they inherit
            // their paired statement slot's display number after the loop.
            let disp_num = if *mode == CardRenderMode::Proof {
                stmt_disp_nums.get(card).cloned().unwrap_or_default()
            } else {
                global_seq += 1;
                major_seq += 1;
                sub_seq += 1;
                let n = match format.thm_numbering {
                    ThmNumbering::Global => format!("{global_seq}"),
                    ThmNumbering::Subsection if meta.sub_number > 0 => {
                        format!("{}.{}.{}", meta.major_label, meta.sub_number, sub_seq)
                    }
                    _ => format!("{}.{}", meta.major_label, major_seq),
                };
                stmt_disp_nums
                    .entry(card.clone())
                    .or_insert_with(|| n.clone());
                n
            };

            let pos = placed_order.len();
            placed_order.push(card.clone());
            placed_pos.entry(card.clone()).or_insert(pos);
            if matches!(
                mode,
                CardRenderMode::Full
                    | CardRenderMode::Proof
                    | CardRenderMode::Sketch
                    | CardRenderMode::Appendix
            ) {
                proof_pos.insert(card.clone(), pos);
            }

            let resolved_card = card.split_once('/').and_then(|(th, cid)| {
                ws.threads
                    .get(th)
                    .and_then(|td| td.claims.get(cid).map(|c| (td, cid, c)))
            });

            let Some((td, card_slug, claim)) = resolved_card else {
                slots.insert(
                    slot_id.clone(),
                    CardSlotInspection {
                        slot: slot_id,
                        card_ref: card.clone(),
                        mode: *mode,
                        env: *env,
                        resolved_env: None,
                        env_label: "Missing".to_string(),
                        display_number: disp_num,
                        label_key: String::new(),
                        direct_deps: Vec::new(),
                        title: format!("Missing card `{card}`"),
                        display_title: display_title.clone(),
                        effective_title: format!("Missing card `{card}`"),
                        backing: backing.clone(),
                        state: CardSyncState::MissingCard,
                        diff_scope: String::new(),
                        paper_hash: String::new(),
                        upstream_hash: String::new(),
                        current_statement_tex: String::new(),
                        current_proof_tex: String::new(),
                        fresh_statement_tex: String::new(),
                        fresh_proof_tex: String::new(),
                        current_body_raw: String::new(),
                        raw_wrapper_fallback: false,
                        unplaced_wikilinks: Vec::new(),
                    },
                );
                continue;
            };

            let resolved_env = env.resolve_kind(claim.frontmatter.kind, &claim.frontmatter.title);
            let (env_name, env_label, _) =
                env.resolve(claim.frontmatter.kind, &claim.frontmatter.title);
            let label_key = link_ctx.label_key_for(card, env_name, card_slug);
            let backing_set: BTreeSet<&str> = card_backing_map
                .get(card)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let direct_deps: Vec<String> = claim
                .frontmatter
                .deps
                .iter()
                .map(|d| {
                    let (dt, dc) = parse_card_ref(&td.slug, d);
                    format!("{dt}/{dc}")
                })
                .filter(|d| !backing_set.contains(d.as_str()))
                .collect();
            let rendered = render_card_block_with_opts(
                td,
                card_slug,
                claim,
                CardRenderOpts {
                    mode: *mode,
                    env: *env,
                    display_title: display_title.as_deref(),
                    backing,
                    engine: manifest.engine,
                    link_ctx: Some(&link_ctx),
                },
            );
            for uw in &rendered.unplaced_wikilinks {
                all_unplaced_wikilinks.push((slot_id.clone(), uw.clone()));
            }
            let fresh_sha12 = short_sha12(&rendered.body);
            let merkle12 = ws_eval
                .card(&td.slug, card_slug)
                .map(|ev| ev.merkle_hash[..12.min(ev.merkle_hash.len())].to_string())
                .unwrap_or_else(|| fresh_sha12.clone());

            let (state, current_body, paper_hash, upstream_hash) =
                match parsed.card_blocks.get(&slot_id) {
                    None => (
                        CardSyncState::CleanUpdate,
                        String::new(),
                        String::new(),
                        merkle12.clone(),
                    ),
                    Some(pb) => {
                        let cur_sha12 = short_sha12(&pb.body);
                        let st = if fresh_sha12 == pb.local_hash && cur_sha12 == pb.local_hash {
                            CardSyncState::Synced
                        } else if fresh_sha12 != pb.local_hash && cur_sha12 == pb.local_hash {
                            CardSyncState::CleanUpdate
                        } else if fresh_sha12 != pb.local_hash && cur_sha12 != pb.local_hash {
                            CardSyncState::LocalConflict
                        } else {
                            CardSyncState::LocalOverride
                        };
                        let (ph, uh) = if !pb.merkle_hash.is_empty() && pb.merkle_hash != merkle12 {
                            (pb.merkle_hash.clone(), merkle12.clone())
                        } else {
                            (pb.local_hash.clone(), fresh_sha12.clone())
                        };
                        (st, pb.body.clone(), ph, uh)
                    }
                };

            let (current_statement_tex, current_proof_tex, raw_wrapper_fallback, diff_scope) =
                extract_slot_parts_and_diff(
                    state,
                    *mode,
                    manifest.engine,
                    &current_body,
                    &rendered,
                );

            let effective_title = match display_title.as_deref() {
                Some(t) => t.trim().to_string(),
                None => claim.frontmatter.title.clone(),
            };

            slots.insert(
                slot_id.clone(),
                CardSlotInspection {
                    slot: slot_id,
                    card_ref: card.clone(),
                    mode: *mode,
                    env: *env,
                    resolved_env: Some(resolved_env),
                    env_label: env_label.to_string(),
                    display_number: disp_num,
                    label_key,
                    direct_deps,
                    title: claim.frontmatter.title.clone(),
                    display_title: display_title.clone(),
                    effective_title,
                    backing: backing.clone(),
                    state,
                    diff_scope,
                    paper_hash,
                    upstream_hash,
                    current_statement_tex,
                    current_proof_tex,
                    fresh_statement_tex: rendered.statement_tex,
                    fresh_proof_tex: rendered.proof_tex,
                    current_body_raw: current_body,
                    raw_wrapper_fallback,
                    unplaced_wikilinks: rendered.unplaced_wikilinks,
                },
            );
        }
    }

    // Backfill display_number for any Proof slot that appeared before its Statement slot.
    for slot in slots.values_mut() {
        if slot.mode == CardRenderMode::Proof
            && slot.display_number.is_empty()
            && let Some(num) = stmt_disp_nums.get(&slot.card_ref)
        {
            slot.display_number = num.clone();
        }
    }

    let diag = analyze_manuscript_dependencies(
        ws,
        ws_eval,
        &manifest,
        &placed_order,
        &placed_pos,
        &proof_pos,
    );
    let unplaced_pool = compute_unplaced_pool(ws, &manifest, &slots, &diag.missing_deps);
    let pdf_anchors = extract_manuscript_pdf_anchors(&dir, &manifest, &slots);

    let pdf_path = dir.join("paper.pdf");
    let has_pdf = pdf_path.is_file();
    let pdf_is_stale = has_pdf
        && fs::metadata(&src_path)
            .and_then(|sm| sm.modified())
            .ok()
            .zip(fs::metadata(&pdf_path).and_then(|pm| pm.modified()).ok())
            .is_some_and(|(src_t, pdf_t)| src_t > pdf_t);
    let bib_keys = read_manuscript_bib_keys(&dir);
    let spool_conv_conflicts = collect_manuscript_spool_conflicts(ws, &manifest);

    Ok(ManuscriptInspection {
        slug: slug.to_string(),
        manifest,
        format,
        macros,
        source_raw,
        source_sha256,
        manifest_sha256,
        parsed,
        slots,
        missing_deps: diag.missing_deps,
        out_of_order_deps: diag.out_of_order_deps,
        missing_dep_pool: diag.missing_dep_pool,
        unplaced_pool,
        pdf_anchors,
        unverified_placed: diag.unverified_placed,
        unverified_backing: diag.unverified_backing,
        flagged_source_placed: diag.flagged_source_placed,
        spool_conv_conflicts,
        bib_keys,
        unplaced_wikilinks: all_unplaced_wikilinks,
        has_pdf,
        pdf_is_stale,
    })
}

fn read_manuscript_bib_keys(dir: &std::path::Path) -> Vec<String> {
    let bib_path = dir.join("references.bib");
    let Ok(raw) = fs::read_to_string(&bib_path) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = crate::bibtex::extract_bibtex_cite_keys(&raw)
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    keys.sort();
    keys
}

fn collect_manuscript_spool_conflicts(ws: &Workspace, manifest: &PaperManifest) -> Vec<String> {
    let mut card_refs: BTreeSet<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();
    card_refs.extend(manifest.backing_cards());
    let mut thread_spools: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    for cref in card_refs {
        let Some((th, cid)) = cref.split_once('/') else {
            continue;
        };
        let Some(card) = ws.card(th, cid) else {
            continue;
        };
        for raw in card
            .frontmatter
            .deps
            .iter()
            .chain(card.frontmatter.sources.iter())
        {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw) {
                thread_spools
                    .entry(th.to_string())
                    .or_default()
                    .insert((mount.to_string(), item_id.to_string()));
            }
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for (th, refs) in thread_spools {
        let thread_eff = crate::conventions::resolve_thread_ambient_scope(
            &ws.conventions,
            ws.threads.get(&th).map(|t| &t.conventions),
        );
        let eff_convs = ws.effective_conventions(&th);
        let mut seen_scopes: BTreeSet<(String, String)> = BTreeSet::new();
        for (mount, item_id) in refs {
            let Ok(Some(reader)) = crate::spool::open_mounted_spool(&ws.spools, &mount) else {
                continue;
            };
            let Ok(Some(item)) = reader.get_item(&item_id) else {
                continue;
            };
            if !seen_scopes.insert((mount.clone(), item.scope_id.clone())) {
                continue;
            }
            let Ok(sc) = reader.get_scope(&item.scope_id) else {
                continue;
            };
            let d_conflicts = crate::conventions::detect_scope_default_conflicts(
                &format!("thread {th}"),
                &thread_eff,
                &[(format!("@{mount}"), sc.to_ambient_scope())],
            );
            for c in d_conflicts {
                let msg = format!(
                    "Default `{}`: thread `{th}` uses `{}` vs `@{mount}` uses `{}`",
                    c.key, c.left_value, c.right_value
                );
                if seen.insert(msg.clone()) {
                    out.push(msg);
                }
            }
            for sym in sc.symbols.values() {
                if let Some((local_cv, _, _)) = eff_convs.get(&sym.stem) {
                    let lt = local_cv
                        .effective_tex_macro(&sym.stem)
                        .map(|(_, e)| e)
                        .unwrap_or_else(|| local_cv.tex.clone().unwrap_or_default());
                    let lt = lt.trim();
                    let st = sym.tex.trim();
                    let ld = local_cv.definition.trim();
                    let sd = sym.definition.trim();
                    let same_tex = lt == st;
                    let same_def = ld == sd || sd.is_empty() || ld.is_empty();
                    if !same_tex || !same_def {
                        let msg = format!(
                            "Symbol `\\{}` differs between thread `{th}` (`{}`) and `@{mount}` (`{}`)",
                            sym.stem,
                            if lt.is_empty() { ld } else { lt },
                            if st.is_empty() { sd } else { st },
                        );
                        if seen.insert(msg.clone()) {
                            out.push(msg);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Rewrite `paper.tex` (or `paper.typ`) deterministically from `manifest`, preserving prose blocks,
/// unmanaged TeX, and local card overrides according to `action`.
pub fn render_manuscript_source(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    manifest: &PaperManifest,
    existing_raw: &str,
    prose_overrides: &BTreeMap<String, String>,
    action: &CardSyncAction,
) -> Result<String> {
    let engine = manifest.engine;
    let pfx = engine.comment_prefix();
    let parsed = parse_fenced_manuscript(existing_raw, engine);
    if !parsed.unclosed_fences.is_empty() || !parsed.duplicate_fences.is_empty() {
        let mut errs = parsed.unclosed_fences;
        errs.extend(parsed.duplicate_fences);
        anyhow::bail!(
            "refusing to sync manuscript with broken sync fences: {}",
            errs.join("; ")
        );
    }
    let fmt = resolve_effective_manuscript_format(&ws.config, manifest.format.as_ref());
    let macros = collect_manuscript_macros(ws, manifest);
    let link_ctx = RenderLinkContext::build(ws, manifest);
    let preamble = render_preamble_block(manifest, &fmt, &macros);

    let mut out = String::new();
    out.push_str(&format!("{pfx} autocrank:preamble-begin\n"));
    out.push_str(&preamble);
    out.push_str(&format!("\n{pfx} autocrank:preamble-end\n\n"));
    if !parsed.custom_preamble.is_empty() {
        for pre_line in &parsed.custom_preamble {
            out.push_str(pre_line);
            out.push('\n');
        }
        out.push('\n');
    }

    let emit_abstract = |dst: &mut String, abs_id: &str| {
        let text = prose_overrides
            .get(abs_id)
            .map(String::as_str)
            .or_else(|| parsed.prose_blocks.get(abs_id).map(|b| b.text.as_str()))
            .unwrap_or("");
        let clean = sanitize_fence_lines(text, engine);
        dst.push_str(&format!("{pfx} autocrank:abstract-begin\n"));
        match engine {
            ManuscriptEngine::Tex => {
                dst.push_str("\\begin{abstract}\n");
                dst.push_str(&format!("{pfx} autocrank:prose {abs_id}\n"));
                if !clean.is_empty() {
                    dst.push_str(&clean);
                    dst.push('\n');
                }
                dst.push_str(&format!("{pfx} autocrank:end-prose {abs_id}\n"));
                dst.push_str("\\end{abstract}\n");
            }
            ManuscriptEngine::Typst => {
                dst.push_str("#block(inset: 10pt)[\n*Abstract.*\n");
                dst.push_str(&format!("{pfx} autocrank:prose {abs_id}\n"));
                if !clean.is_empty() {
                    dst.push_str(&clean);
                    dst.push('\n');
                }
                dst.push_str(&format!("{pfx} autocrank:end-prose {abs_id}\n"));
                dst.push_str("]\n");
            }
        }
        dst.push_str(&format!("{pfx} autocrank:abstract-end\n\n"));
    };

    if engine == ManuscriptEngine::Tex {
        out.push_str("\\begin{document}\n");
        if let Some(ref abs_id) = manifest.abstract_prose
            && uses_ams_document_class(&fmt)
        {
            emit_abstract(&mut out, abs_id);
        }
        out.push_str("\\maketitle\n\n");
        if let Some(ref abs_id) = manifest.abstract_prose
            && !uses_ams_document_class(&fmt)
        {
            emit_abstract(&mut out, abs_id);
        }
    } else if let Some(ref abs_id) = manifest.abstract_prose {
        emit_abstract(&mut out, abs_id);
    }

    let emit_item = |item: &PaperItem, dst: &mut String| match item {
        PaperItem::Prose { prose, .. } => {
            let text = prose_overrides
                .get(prose)
                .map(String::as_str)
                .or_else(|| parsed.prose_blocks.get(prose).map(|b| b.text.as_str()))
                .unwrap_or("");
            let clean = sanitize_fence_lines(text, engine);
            dst.push_str(&format!("{pfx} autocrank:prose {prose}\n"));
            if !clean.is_empty() {
                dst.push_str(&clean);
                dst.push('\n');
            }
            dst.push_str(&format!("{pfx} autocrank:end-prose {prose}\n\n"));
        }
        PaperItem::Card {
            card,
            mode,
            env,
            slot,
            display_title,
            backing,
            ..
        } => {
            let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
            let resolved = card.split_once('/').and_then(|(th, cid)| {
                ws.threads
                    .get(th)
                    .and_then(|td| td.claims.get(cid).map(|c| (td, cid, c)))
            });
            let (fresh_body, fresh_sha12, merkle12) = match resolved {
                Some((td, card_slug, claim)) => {
                    let r = render_card_block_with_opts(
                        td,
                        card_slug,
                        claim,
                        CardRenderOpts {
                            mode: *mode,
                            env: *env,
                            display_title: display_title.as_deref(),
                            backing,
                            engine,
                            link_ctx: Some(&link_ctx),
                        },
                    );
                    let fsha = short_sha12(&r.body);
                    let m12 = ws_eval
                        .card(&td.slug, card_slug)
                        .map(|ev| ev.merkle_hash[..12.min(ev.merkle_hash.len())].to_string())
                        .unwrap_or_else(|| fsha.clone());
                    (r.body, fsha, m12)
                }
                None => (
                    format!("{pfx} Missing card `{card}`"),
                    short_sha12(card),
                    "missing00000".to_string(),
                ),
            };

            let (chosen_body, chosen_local, chosen_merkle) = match parsed.card_blocks.get(&slot_id)
            {
                None => (fresh_body, fresh_sha12, merkle12),
                Some(prev) => {
                    let cur_sha12 = short_sha12(&prev.body);
                    let is_clean_update =
                        fresh_sha12 != prev.local_hash && cur_sha12 == prev.local_hash;
                    match action {
                        CardSyncAction::AcceptSlot(target) if target == &slot_id => {
                            (fresh_body, fresh_sha12, merkle12)
                        }
                        CardSyncAction::AcceptSlots(targets) if targets.contains(&slot_id) => {
                            (fresh_body, fresh_sha12, merkle12)
                        }
                        CardSyncAction::AcceptAllClean if is_clean_update => {
                            (fresh_body, fresh_sha12, merkle12)
                        }
                        CardSyncAction::KeepLocalOverride(target) if target == &slot_id => {
                            (prev.body.clone(), fresh_sha12, merkle12)
                        }
                        _ => (
                            prev.body.clone(),
                            prev.local_hash.clone(),
                            prev.merkle_hash.clone(),
                        ),
                    }
                }
            };

            dst.push_str(&format!(
                "{pfx} autocrank:begin {card} slot={slot_id} mode={} local={chosen_local} hash={chosen_merkle}\n",
                mode.as_str()
            ));
            if !chosen_body.is_empty() {
                dst.push_str(&chosen_body);
                dst.push('\n');
            }
            dst.push_str(&format!("{pfx} autocrank:end {slot_id}\n\n"));
        }
    };

    let mut emitted_appendix = false;
    for sec in &manifest.sections {
        if sec.appendix && !emitted_appendix {
            emitted_appendix = true;
            match engine {
                ManuscriptEngine::Tex => out.push_str("\\appendix\n\n"),
                ManuscriptEngine::Typst => {
                    out.push_str(
                        "#set heading(numbering: \"A.1\")\n#counter(heading).update(0)\n\n",
                    );
                }
            }
        }
        let lvl = sec.level.clamp(1, 3);
        let tex_title = escape_tex_title_preserving_math(&sec.title, false);
        match (engine, lvl) {
            (ManuscriptEngine::Tex, 1) => {
                out.push_str(&format!(
                    "\\section{{{tex_title}}}\n\\label{{ac-sec:{}}}\n\n",
                    sec.id
                ));
            }
            (ManuscriptEngine::Tex, 2) => {
                out.push_str(&format!(
                    "\\subsection{{{tex_title}}}\n\\label{{ac-sec:{}}}\n\n",
                    sec.id
                ));
            }
            (ManuscriptEngine::Tex, _) => {
                out.push_str(&format!(
                    "\\subsubsection{{{tex_title}}}\n\\label{{ac-sec:{}}}\n\n",
                    sec.id
                ));
            }
            (ManuscriptEngine::Typst, 1) => out.push_str(&format!("= {}\n\n", sec.title)),
            (ManuscriptEngine::Typst, 2) => out.push_str(&format!("== {}\n\n", sec.title)),
            (ManuscriptEngine::Typst, _) => out.push_str(&format!("=== {}\n\n", sec.title)),
        }
        for item in &sec.items {
            emit_item(item, &mut out);
        }
        for sub in &sec.subsections {
            let sub_tex_title = escape_tex_title_preserving_math(&sub.title, false);
            match engine {
                ManuscriptEngine::Tex => {
                    out.push_str(&format!("\\subsection{{{sub_tex_title}}}\n\n"))
                }
                ManuscriptEngine::Typst => out.push_str(&format!("== {}\n\n", sub.title)),
            }
            for item in &sub.items {
                emit_item(item, &mut out);
            }
        }
    }

    if !parsed.unmanaged_extra.is_empty() {
        for extra_line in &parsed.unmanaged_extra {
            out.push_str(extra_line);
            out.push('\n');
        }
        out.push('\n');
    }

    match engine {
        ManuscriptEngine::Tex => {
            out.push_str(&format!(
                "\\bibliographystyle{{{}}}\n\\bibliography{{references}}\n\\end{{document}}\n",
                fmt.bib_style.as_str()
            ));
        }
        ManuscriptEngine::Typst => {
            out.push_str("#bibliography(\"references.bib\")\n");
        }
    }
    Ok(out)
}

/// Synchronize `manuscripts/<slug>/paper.tex` (or `.typ`) and `references.bib` against an
/// in-memory candidate `manifest`, validating and rendering BEFORE persisting `paper.toml` so
/// a render or fence error never leaves `paper.toml` mutated/desynced on disk.
pub fn sync_manuscript_files_with_manifest(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    manifest: &mut PaperManifest,
    action: &CardSyncAction,
    prose_overrides: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    manifest.ensure_unique_slots();
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let existing = super::model::read_optional_file(&src_path)?;
    let next = render_manuscript_source(ws, ws_eval, manifest, &existing, prose_overrides, action)?;
    save_paper_manifest(&ws.root, slug, manifest)?;
    atomic_write_bytes(&src_path, next.as_bytes())?;
    export_manuscript_bib(ws, slug, manifest)?;
    Ok(src_path)
}

/// Synchronize `manuscripts/<slug>/paper.tex` (or `.typ`) and `references.bib` on disk.
pub fn sync_manuscript_files(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    action: &CardSyncAction,
    prose_overrides: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    let mut manifest = load_paper_manifest(&ws.root, slug)?;
    sync_manuscript_files_with_manifest(ws, ws_eval, slug, &mut manifest, action, prose_overrides)
}

/// Compute line-level LCS diff hunks lazily for a single inspected card slot (used on demand by
/// the inline diff drawer endpoint instead of allocating DP matrices for every slot on page load).
pub fn compute_slot_diff_hunks(
    ws: &Workspace,
    insp: &ManuscriptInspection,
    slot: &CardSlotInspection,
) -> Vec<DiffHunk> {
    if !matches!(
        slot.state,
        CardSyncState::CleanUpdate | CardSyncState::LocalConflict | CardSyncState::LocalOverride
    ) {
        return Vec::new();
    }
    let Some((th, cid)) = slot.card_ref.split_once('/') else {
        return Vec::new();
    };
    let Some(td) = ws.threads.get(th) else {
        return Vec::new();
    };
    let Some(claim) = td.claims.get(cid) else {
        return Vec::new();
    };
    let link_ctx = RenderLinkContext::build(ws, &insp.manifest);
    let rendered = render_card_block_with_opts(
        td,
        cid,
        claim,
        CardRenderOpts {
            mode: slot.mode,
            env: slot.env,
            display_title: slot.display_title.as_deref(),
            backing: &slot.backing,
            engine: insp.manifest.engine,
            link_ctx: Some(&link_ctx),
        },
    );
    build_structured_hunks(&slot.current_body_raw, &rendered.body)
}
