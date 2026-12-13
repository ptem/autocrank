use super::bib::export_manuscript_bib;
use super::format::{
    CollectedMacros, MacroConflict, collect_manuscript_macros, render_preamble_block,
    resolve_effective_manuscript_format,
};
use super::model::{
    CardRenderMode, ManuscriptEngine, PaperItem, PaperManifest, PaperSection,
    ResolvedManuscriptFormat, ThmNumbering, load_paper_manifest, manuscript_dir,
    save_paper_manifest, validate_manuscript_slug,
};
use super::render::{
    DiffHunk, build_structured_hunks, escape_tex_title_preserving_math, render_card_block,
    sanitize_fence_lines, short_sha12,
};
use crate::library::parse_source_ref;
use crate::merkle::{WorkspaceEvaluation, sha256_bytes};
use crate::model::CardKind;
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSyncState {
    Synced,
    CleanUpdate,
    LocalConflict,
    LocalOverride,
    MissingCard,
}

#[derive(Debug, Clone)]
pub struct ParsedProseBlock {
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone)]
pub struct ParsedCardBlock {
    pub local_hash: String,
    pub merkle_hash: String,
    pub body: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedManuscriptSource {
    pub preamble: Option<String>,
    pub prose_blocks: BTreeMap<String, ParsedProseBlock>,
    pub card_blocks: BTreeMap<String, ParsedCardBlock>,
    pub unmanaged_extra: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CardSlotInspection {
    pub slot: String,
    pub card_ref: String,
    pub mode: CardRenderMode,
    pub env_label: String,
    pub kind_code: String,
    pub display_number: String,
    pub title: String,
    pub state: CardSyncState,
    pub diff_scope: String,
    pub paper_hash: String,
    pub upstream_hash: String,
    pub fresh_statement_tex: String,
    pub fresh_proof_tex: String,
    pub hunks: Vec<DiffHunk>,
}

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
    pub unverified_placed: Vec<String>,
    pub flagged_source_placed: Vec<(String, String)>,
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
    AcceptAllClean,
    KeepLocalOverride(String),
}

fn parse_kv_tokens(rest: &str) -> (String, BTreeMap<String, String>) {
    let mut parts = rest.split_whitespace();
    let first = parts.next().unwrap_or("").to_string();
    let mut map = BTreeMap::new();
    for tok in parts {
        if let Some((k, v)) = tok.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    (first, map)
}

pub fn parse_fenced_manuscript(raw: &str, engine: ManuscriptEngine) -> ParsedManuscriptSource {
    let prefix = engine.comment_prefix();
    let marker = format!("{prefix} autocrank:");
    let mut out = ParsedManuscriptSource::default();

    enum ActiveFence {
        Preamble(Vec<String>),
        Prose {
            id: String,
            start_line: usize,
            lines: Vec<String>,
        },
        Card {
            slot: String,
            card_ref: String,
            local_hash: String,
            merkle_hash: String,
            lines: Vec<String>,
        },
    }

    let mut active: Option<ActiveFence> = None;
    let mut in_body = engine == ManuscriptEngine::Typst;

    for (idx, line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let lno = idx + 1;
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&marker) {
            let rest = rest.trim();
            if rest == "preamble-begin" {
                active = Some(ActiveFence::Preamble(Vec::new()));
                continue;
            }
            if rest == "preamble-end" {
                if let Some(ActiveFence::Preamble(lines)) = active.take() {
                    out.preamble = Some(lines.join("\n"));
                }
                continue;
            }
            if let Some(prose_rest) = rest.strip_prefix("prose ") {
                let id = prose_rest.split_whitespace().next().unwrap_or("").trim();
                if !id.is_empty() {
                    active = Some(ActiveFence::Prose {
                        id: id.to_string(),
                        start_line: lno,
                        lines: Vec::new(),
                    });
                    continue;
                }
            }
            if let Some(end_prose) = rest.strip_prefix("end-prose") {
                let end_id = end_prose.trim();
                if let Some(ActiveFence::Prose {
                    id,
                    start_line,
                    lines,
                }) = active.take()
                    && (end_id.is_empty() || end_id == id)
                {
                    out.prose_blocks.insert(
                        id,
                        ParsedProseBlock {
                            text: lines.join("\n"),
                            start_line,
                            end_line: lno,
                        },
                    );
                }
                continue;
            }
            if let Some(begin_rest) = rest.strip_prefix("begin ") {
                let (card_ref, kv) = parse_kv_tokens(begin_rest);
                let mode = kv
                    .get("mode")
                    .cloned()
                    .unwrap_or_else(|| "full".to_string());
                let slot = kv
                    .get("slot")
                    .cloned()
                    .unwrap_or_else(|| format!("{card_ref}:{mode}"));
                let local_hash = kv.get("local").cloned().unwrap_or_default();
                let merkle_hash = kv.get("hash").cloned().unwrap_or_default();
                active = Some(ActiveFence::Card {
                    slot,
                    card_ref,
                    local_hash,
                    merkle_hash,
                    lines: Vec::new(),
                });
                continue;
            }
            if let Some(end_card) = rest.strip_prefix("end") {
                let end_key = end_card.trim();
                if let Some(ActiveFence::Card {
                    slot,
                    card_ref,
                    local_hash,
                    merkle_hash,
                    lines,
                }) = active.take()
                    && (end_key.is_empty() || end_key == slot || end_key == card_ref)
                {
                    out.card_blocks.insert(
                        slot,
                        ParsedCardBlock {
                            local_hash,
                            merkle_hash,
                            body: lines.join("\n"),
                        },
                    );
                }
                continue;
            }
        }

        match &mut active {
            Some(ActiveFence::Preamble(lines)) => lines.push(line.to_string()),
            Some(ActiveFence::Prose { lines, .. }) => lines.push(line.to_string()),
            Some(ActiveFence::Card { lines, .. }) => lines.push(line.to_string()),
            None => {
                if engine == ManuscriptEngine::Tex {
                    if trimmed.contains("\\begin{document}") {
                        in_body = true;
                        continue;
                    }
                    if trimmed.contains("\\end{document}") {
                        in_body = false;
                        continue;
                    }
                }
                if in_body && !trimmed.is_empty() && !is_generated_structural_line(trimmed, engine)
                {
                    out.unmanaged_extra.push(line.to_string());
                }
            }
        }
    }
    out
}

fn is_generated_structural_line(trimmed: &str, engine: ManuscriptEngine) -> bool {
    match engine {
        ManuscriptEngine::Tex => {
            trimmed == "\\maketitle"
                || trimmed.starts_with("\\section{")
                || trimmed.starts_with("\\subsection{")
                || trimmed.starts_with("\\subsubsection{")
                || trimmed.starts_with("\\bibliographystyle{")
                || trimmed.starts_with("\\bibliography{")
        }
        ManuscriptEngine::Typst => {
            trimmed.starts_with("= ")
                || trimmed.starts_with("== ")
                || trimmed.starts_with("=== ")
                || trimmed.starts_with("#bibliography(")
        }
    }
}

pub fn inspect_manuscript(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
) -> Result<ManuscriptInspection> {
    let dir = manuscript_dir(&ws.root, slug)?;
    let manifest_raw = fs::read_to_string(dir.join("paper.toml"))
        .with_context(|| format!("missing manuscripts/{slug}/paper.toml"))?;
    let manifest_sha256 = sha256_bytes(manifest_raw.as_bytes());
    let mut manifest: PaperManifest = toml::from_str(&manifest_raw)
        .with_context(|| format!("invalid manuscripts/{slug}/paper.toml"))?;
    manifest.normalize_headings();
    let format = resolve_effective_manuscript_format(&ws.config, manifest.format.as_ref());
    let macros = collect_manuscript_macros(ws, &manifest);

    let src_path = dir.join(manifest.engine.source_filename());
    let source_raw = if src_path.is_file() {
        fs::read_to_string(&src_path)
            .with_context(|| format!("failed reading {}", src_path.display()))?
    } else {
        String::new()
    };
    let source_sha256 = sha256_bytes(source_raw.as_bytes());
    let parsed = parse_fenced_manuscript(&source_raw, manifest.engine);

    let mut slots: BTreeMap<String, CardSlotInspection> = BTreeMap::new();
    let mut placed_order: Vec<String> = Vec::new();
    let mut placed_pos: BTreeMap<String, usize> = BTreeMap::new();

    let metas = manifest.heading_metas();
    let mut global_seq = 0usize;
    let mut major_seq = 0usize;
    let mut sub_seq = 0usize;
    let mut prev_major = 0usize;
    let mut prev_sub = 0usize;

    for (si, sec) in manifest.sections.iter().enumerate() {
        let meta = &metas[si];
        if meta.major_number != prev_major {
            prev_major = meta.major_number;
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
            } = item
            else {
                continue;
            };
            let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
            global_seq += 1;
            major_seq += 1;
            sub_seq += 1;
            let disp_num = match format.thm_numbering {
                ThmNumbering::Global => format!("{global_seq}"),
                ThmNumbering::Subsection if meta.sub_number > 0 => {
                    format!("{}.{}.{}", meta.major_number, meta.sub_number, sub_seq)
                }
                _ => format!("{}.{}", meta.major_number.max(1), major_seq),
            };

            let pos = placed_order.len();
            placed_order.push(card.clone());
            placed_pos.entry(card.clone()).or_insert(pos);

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
                        env_label: "Missing".to_string(),
                        kind_code: "MISS".to_string(),
                        display_number: disp_num,
                        title: format!("Missing card `{card}`"),
                        state: CardSyncState::MissingCard,
                        diff_scope: String::new(),
                        paper_hash: String::new(),
                        upstream_hash: String::new(),
                        fresh_statement_tex: String::new(),
                        fresh_proof_tex: String::new(),
                        hunks: Vec::new(),
                    },
                );
                continue;
            };

            let (_, env_label, kind_code) =
                env.resolve(claim.frontmatter.kind, &claim.frontmatter.title);
            let rendered = render_card_block(td, card_slug, claim, *mode, *env, manifest.engine);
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

            let (diff_scope, hunks) = if matches!(
                state,
                CardSyncState::CleanUpdate
                    | CardSyncState::LocalConflict
                    | CardSyncState::LocalOverride
            ) {
                build_structured_hunks(&current_body, &rendered.body)
            } else {
                (String::new(), Vec::new())
            };

            slots.insert(
                slot_id.clone(),
                CardSlotInspection {
                    slot: slot_id,
                    card_ref: card.clone(),
                    mode: *mode,
                    env_label: env_label.to_string(),
                    kind_code: kind_code.to_string(),
                    display_number: disp_num,
                    title: claim.frontmatter.title.clone(),
                    state,
                    diff_scope,
                    paper_hash,
                    upstream_hash,
                    fresh_statement_tex: rendered.statement_tex,
                    fresh_proof_tex: rendered.proof_tex,
                    hunks,
                },
            );
        }
    }

    // Dependency, unverified-card, and flagged-source diagnostics across placed cards.
    let mut missing_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut out_of_order_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut missing_dep_pool: BTreeSet<String> = BTreeSet::new();
    let mut unverified_placed: Vec<String> = Vec::new();
    let mut flagged_source_placed: Vec<(String, String)> = Vec::new();
    let mut seen_checked: BTreeSet<String> = BTreeSet::new();

    for (pos, card_ref) in placed_order.iter().enumerate() {
        if !seen_checked.insert(card_ref.clone()) {
            continue;
        }
        let Some((th, cid)) = card_ref.split_once('/') else {
            continue;
        };
        let Some(td) = ws.threads.get(th) else {
            continue;
        };
        let Some(claim) = td.claims.get(cid) else {
            continue;
        };

        if claim.frontmatter.kind == CardKind::Claim
            && let Some(ev) = ws_eval.card(th, cid)
            && !ev.is_clean_green
        {
            unverified_placed.push(card_ref.clone());
        }

        for raw_src in &claim.frontmatter.sources {
            let (sid, _) = parse_source_ref(raw_src);
            if let Some(lib_src) = ws.library.index.sources.get(sid)
                && !lib_src.scan_flags.is_empty()
            {
                flagged_source_placed.push((card_ref.clone(), sid.to_string()));
            }
        }

        for dep in &claim.frontmatter.deps {
            let dep_ref = if dep.contains('/') {
                dep.clone()
            } else {
                format!("{th}/{dep}")
            };
            match placed_pos.get(&dep_ref) {
                None => {
                    missing_deps
                        .entry(card_ref.clone())
                        .or_default()
                        .push(dep_ref.clone());
                    missing_dep_pool.insert(dep_ref);
                }
                Some(&dep_pos) if dep_pos > pos => {
                    out_of_order_deps
                        .entry(card_ref.clone())
                        .or_default()
                        .push(dep_ref);
                }
                _ => {}
            }
        }
    }

    let pdf_path = dir.join("paper.pdf");
    let has_pdf = pdf_path.is_file();
    let pdf_is_stale = has_pdf
        && fs::metadata(&src_path)
            .and_then(|sm| sm.modified())
            .ok()
            .zip(fs::metadata(&pdf_path).and_then(|pm| pm.modified()).ok())
            .is_some_and(|(src_t, pdf_t)| src_t > pdf_t);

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
        missing_deps,
        out_of_order_deps,
        missing_dep_pool,
        unverified_placed,
        flagged_source_placed,
        has_pdf,
        pdf_is_stale,
    })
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
) -> String {
    let engine = manifest.engine;
    let pfx = engine.comment_prefix();
    let parsed = parse_fenced_manuscript(existing_raw, engine);
    let fmt = resolve_effective_manuscript_format(&ws.config, manifest.format.as_ref());
    let macros = collect_manuscript_macros(ws, manifest);
    let preamble = render_preamble_block(manifest, &fmt, &macros);

    let mut out = String::new();
    out.push_str(&format!("{pfx} autocrank:preamble-begin\n"));
    out.push_str(&preamble);
    out.push_str(&format!("\n{pfx} autocrank:preamble-end\n\n"));

    if engine == ManuscriptEngine::Tex {
        out.push_str("\\begin{document}\n\\maketitle\n\n");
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
        } => {
            let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
            let resolved = card.split_once('/').and_then(|(th, cid)| {
                ws.threads
                    .get(th)
                    .and_then(|td| td.claims.get(cid).map(|c| (td, cid, c)))
            });
            let (fresh_body, fresh_sha12, merkle12) = match resolved {
                Some((td, card_slug, claim)) => {
                    let r = render_card_block(td, card_slug, claim, *mode, *env, engine);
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

    for sec in &manifest.sections {
        let lvl = sec.level.clamp(1, 3);
        let tex_title = escape_tex_title_preserving_math(&sec.title, false);
        match (engine, lvl) {
            (ManuscriptEngine::Tex, 1) => out.push_str(&format!("\\section{{{tex_title}}}\n\n")),
            (ManuscriptEngine::Tex, 2) => out.push_str(&format!("\\subsection{{{tex_title}}}\n\n")),
            (ManuscriptEngine::Tex, _) => {
                out.push_str(&format!("\\subsubsection{{{tex_title}}}\n\n"))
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
    out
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
    manifest.ensure_unique_slots();
    save_paper_manifest(&ws.root, slug, &manifest)?;
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let existing = if src_path.is_file() {
        fs::read_to_string(&src_path)?
    } else {
        String::new()
    };
    let next = render_manuscript_source(ws, ws_eval, &manifest, &existing, prose_overrides, action);
    atomic_write_bytes(&src_path, next.as_bytes())?;
    let _ = export_manuscript_bib(ws, slug, &manifest);
    Ok(src_path)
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
        )
    };
    atomic_write_bytes(&src_path, updated.as_bytes())?;
    Ok(sha256_bytes(updated.as_bytes()))
}

/// Create a new workspace-level manuscript under `manuscripts/<slug>/` with an initial
/// `Introduction` section, opening prose block, `paper.toml`, `paper.tex` (or `paper.typ`), and `references.bib`.
pub fn create_manuscript(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    title: &str,
    authors: Vec<String>,
    engine: ManuscriptEngine,
) -> Result<PathBuf> {
    validate_manuscript_slug(slug)?;
    let dir = manuscript_dir(&ws.root, slug)?;
    if dir.join("paper.toml").exists() {
        bail!("manuscript `{slug}` already exists");
    }
    let clean_title = title.trim();
    if clean_title.is_empty() {
        bail!("manuscript title cannot be empty");
    }
    fs::create_dir_all(&dir)?;
    let manifest = PaperManifest {
        title: clean_title.to_string(),
        authors,
        engine,
        format: None,
        sections: vec![PaperSection {
            id: "sec-1".to_string(),
            title: "Introduction".to_string(),
            level: 1,
            items: vec![PaperItem::Prose {
                prose: "prose-intro".to_string(),
                label: Some("Introduction".to_string()),
            }],
            subsections: Vec::new(),
        }],
    };
    save_paper_manifest(&ws.root, slug, &manifest)?;
    let mut prose_init = BTreeMap::new();
    prose_init.insert(
        "prose-intro".to_string(),
        "State the main result and outline the structure of the paper here.".to_string(),
    );
    sync_manuscript_files(
        ws,
        ws_eval,
        slug,
        &CardSyncAction::PreserveExisting,
        &prose_init,
    )
    .map_err(|e| anyhow!("failed initializing manuscript `{slug}`: {e}"))
}
