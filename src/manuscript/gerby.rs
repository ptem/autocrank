use super::bib::render_bib_for_source_ids;
use super::format::{detect_tex_macro_arity, workspace_katex_macros_map};
use super::model::{CardEnvKind, CardRenderMode, ManuscriptEngine, PaperItem};
use super::render::{
    CardRenderOpts, escape_tex_title_preserving_math, render_card_block_with_opts,
    strip_autocrank_fence_comments,
};
use super::render_md::RenderLinkContext;
use super::sync::inspect_manuscript;
use crate::library::parse_source_ref;
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, Lifecycle};
use crate::workspace::{ThreadData, Workspace, atomic_write_bytes, slugify};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const BASE36_ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const MAX_BASE36_4: u32 = 36 * 36 * 36 * 36;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GerbyExportStats {
    pub out_dir: PathBuf,
    pub chapters: usize,
    pub cards_exported: usize,
    pub cards_skipped_unverified: usize,
    pub total_tags: usize,
    pub newly_minted_tags: usize,
    pub bib_entries: usize,
}

fn encode_base36_4(mut n: u32) -> Result<String> {
    if n >= MAX_BASE36_4 {
        bail!("Gerby 4-character base-36 tag space exhausted");
    }
    let mut buf = [b'0'; 4];
    for idx in (0..4).rev() {
        buf[idx] = BASE36_ALPHABET[(n % 36) as usize];
        n /= 36;
    }
    Ok(String::from_utf8(buf.to_vec()).unwrap_or_else(|_| "0000".into()))
}

fn decode_base36_4(tag: &str) -> Option<u32> {
    if tag.len() != 4 {
        return None;
    }
    let mut acc = 0u32;
    for b in tag.as_bytes() {
        let digit = match b {
            b'0'..=b'9' => (b - b'0') as u32,
            b'A'..=b'Z' => (b - b'A' + 10) as u32,
            b'a'..=b'z' => (b - b'a' + 10) as u32,
            _ => return None,
        };
        acc = acc * 36 + digit;
    }
    Some(acc)
}

/// Append-only Gerby `tags/tags` ledger mapping 4-character base-36 tags to stable LaTeX labels.
/// Existing rows are preserved verbatim and never deleted or reassigned across re-exports.
#[derive(Debug, Default)]
struct GerbyTagLedger {
    entries: Vec<(String, String)>,
    by_label: BTreeMap<String, String>,
    used_tags: BTreeSet<String>,
    next_counter: u32,
    newly_minted: usize,
}

impl GerbyTagLedger {
    fn load(path: &Path) -> Result<Self> {
        let mut ledger = Self::default();
        if !path.is_file() {
            return Ok(ledger);
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed reading existing Gerby tags at {}", path.display()))?;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((tag_raw, label_raw)) = trimmed.split_once(',') {
                let tag = tag_raw.trim().to_ascii_uppercase();
                let label = label_raw.trim().to_string();
                if tag.is_empty() || label.is_empty() {
                    continue;
                }
                if let Some(num) = decode_base36_4(&tag)
                    && num + 1 > ledger.next_counter
                {
                    ledger.next_counter = num + 1;
                }
                ledger.used_tags.insert(tag.clone());
                ledger.by_label.entry(label.clone()).or_insert(tag.clone());
                ledger.entries.push((tag, label));
            }
        }
        Ok(ledger)
    }

    fn mint_or_get(&mut self, label: &str) -> Result<String> {
        if let Some(existing) = self.by_label.get(label) {
            return Ok(existing.clone());
        }
        loop {
            let cand = encode_base36_4(self.next_counter)?;
            self.next_counter += 1;
            if !self.used_tags.contains(&cand) {
                self.used_tags.insert(cand.clone());
                self.by_label.insert(label.to_string(), cand.clone());
                self.entries.push((cand.clone(), label.to_string()));
                self.newly_minted += 1;
                return Ok(cand);
            }
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::new();
        for (tag, label) in &self.entries {
            out.push_str(tag);
            out.push(',');
            out.push_str(label);
            out.push('\n');
        }
        atomic_write_bytes(path, out.as_bytes())?;
        Ok(())
    }
}

fn gerby_safe_slug(raw: &str) -> String {
    let s = slugify(raw);
    if s.is_empty() { "item".to_string() } else { s }
}

fn unique_label(prefix: &str, base: &str, used_in_run: &mut BTreeSet<String>) -> String {
    let base_lbl = format!("{prefix}-{}", gerby_safe_slug(base));
    if used_in_run.insert(base_lbl.clone()) {
        return base_lbl;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base_lbl}-{n}");
        if used_in_run.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

fn render_gerby_preamble(macros: &BTreeMap<String, String>) -> String {
    let mut lines = vec![
        "% Auto-generated by autocrank (one-way Gerby / Stacks export).".to_string(),
        "\\usepackage[T1]{fontenc}".to_string(),
        "\\usepackage{lmodern}".to_string(),
        "\\usepackage{amsmath,amssymb,amsthm,mathtools}".to_string(),
        "\\usepackage{xcolor}".to_string(),
        "\\usepackage[colorlinks=true,linkcolor=blue!55!black,citecolor=blue!55!black,urlcolor=blue!55!black]{hyperref}".to_string(),
        "\\newtheorem{theorem}{Theorem}[chapter]".to_string(),
        "\\newtheorem{lemma}[theorem]{Lemma}".to_string(),
        "\\newtheorem{proposition}[theorem]{Proposition}".to_string(),
        "\\newtheorem{corollary}[theorem]{Corollary}".to_string(),
        "\\newtheorem{conjecture}[theorem]{Conjecture}".to_string(),
        "\\theoremstyle{definition}".to_string(),
        "\\newtheorem{definition}[theorem]{Definition}".to_string(),
        "\\newtheorem{example}[theorem]{Example}".to_string(),
        "\\theoremstyle{remark}".to_string(),
        "\\newtheorem{remark}[theorem]{Remark}".to_string(),
        "\\numberwithin{equation}{chapter}".to_string(),
    ];
    if !macros.is_empty() {
        lines.push(format!(
            "% Shared notation macros from conventions.toml ({} symbol(s))",
            macros.len()
        ));
        for (cmd, exp) in macros {
            let arity = detect_tex_macro_arity(exp);
            if arity > 0 {
                lines.push(format!("\\providecommand{{{cmd}}}[{arity}]{{{exp}}}"));
            } else {
                lines.push(format!("\\providecommand{{{cmd}}}{{{exp}}}"));
            }
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn render_gerby_readme(title: &str) -> String {
    format!(
        "# {title} (Gerby export)\n\n\
Generated by `autocrank` as a one-way Gerby / Stacks Project LaTeX fileset.\n\n\
## Layout\n\n\
- `document.tex`: master LaTeX book entry point (`\\input{{chapters/...}}`)\n\
- `preamble.tex`: theorem environments and shared macros from `conventions.toml`\n\
- `chapters/*.tex`: chapter files with Gerby-compatible `\\label{{...}}` anchors\n\
- `tags/tags`: append-only 4-character base-36 `TAG,label` registry (safe to re-export without breaking existing tags)\n\
- `my.bib`: BibTeX bibliography generated from `library/index.toml`\n\n\
## Build with plasTeX + Gerby\n\n\
```bash\n\
plastex --renderer=Gerby document.tex\n\
# Then run Gerby's update.py pointing at document.paux and tags/tags.\n\
```\n\n\
## Build a standalone PDF\n\n\
```bash\n\
pdflatex -no-shell-escape document.tex\n\
bibtex document || true\n\
pdflatex -no-shell-escape document.tex\n\
pdflatex -no-shell-escape document.tex\n\
```\n"
    )
}

fn collect_card_sources(ws: &Workspace, td: &ThreadData, cid: &str, out: &mut BTreeSet<String>) {
    if let Some(card) = td.claims.get(cid) {
        for raw in &card.frontmatter.sources {
            let (sid, _) = parse_source_ref(raw);
            if ws.library.index.sources.contains_key(sid) {
                out.insert(sid.to_string());
            }
        }
        if let Some(ref ae) = card.frontmatter.audited_excerpt {
            let (sid, _) = parse_source_ref(ae);
            if ws.library.index.sources.contains_key(sid) {
                out.insert(sid.to_string());
            }
        }
    }
}

struct GerbyCardRenderOpts<'a> {
    td: &'a ThreadData,
    card_slug: &'a str,
    mode: CardRenderMode,
    env: CardEnvKind,
    existing_body: Option<&'a str>,
    gerby_label: Option<&'a str>,
    link_ctx: Option<&'a RenderLinkContext>,
}

fn render_card_for_gerby(opts: GerbyCardRenderOpts<'_>) -> Option<(String, String)> {
    let card = opts.td.claims.get(opts.card_slug)?;
    let (env_name, _, _) = opts
        .env
        .resolve(card.frontmatter.kind, &card.frontmatter.title);
    let legacy_label = opts
        .link_ctx
        .map(|ctx| {
            ctx.label_key_for(
                &format!("{}/{}", opts.td.slug, opts.card_slug),
                env_name,
                opts.card_slug,
            )
        })
        .unwrap_or_else(|| format!("{env_name}:{}", opts.card_slug));
    let raw = match opts.existing_body {
        Some(b) if !b.trim().is_empty() => strip_autocrank_fence_comments(b, false),
        _ => {
            render_card_block_with_opts(
                opts.td,
                opts.card_slug,
                card,
                CardRenderOpts {
                    mode: opts.mode,
                    env: opts.env,
                    display_title: None,
                    backing: &[],
                    engine: ManuscriptEngine::Tex,
                    link_ctx: opts.link_ctx,
                },
            )
            .body
        }
    };
    let rewritten = if let Some(gl) = opts.gerby_label {
        raw.replace(
            &format!("\\label{{{legacy_label}}}"),
            &format!("\\label{{{gl}}}"),
        )
    } else {
        raw
    };
    Some((legacy_label, rewritten.trim().to_string()))
}

fn rewrite_gerby_refs(chapters: &mut [(String, String)], map: &BTreeMap<String, String>) {
    if map.is_empty() {
        return;
    }
    for (_, body) in chapters.iter_mut() {
        let bytes = body.as_bytes();
        let n = bytes.len();
        let mut out = String::with_capacity(n);
        let mut i = 0usize;
        let mut last = 0usize;
        let mut changed = false;
        while i < n {
            if bytes[i] == b'\\' {
                let (prefix, cmd_len) = if body[i..].starts_with("\\ref{") {
                    ("\\ref{", 5usize)
                } else if body[i..].starts_with("\\eqref{") {
                    ("\\eqref{", 7usize)
                } else {
                    i += 1;
                    continue;
                };
                if let Some(rel_close) = body[i + cmd_len..].find('}') {
                    let key_start = i + cmd_len;
                    let key_end = key_start + rel_close;
                    let key = &body[key_start..key_end];
                    if let Some(gerby) = map.get(key) {
                        out.push_str(&body[last..i]);
                        out.push_str(prefix);
                        out.push_str(gerby);
                        out.push('}');
                        last = key_end + 1;
                        i = last;
                        changed = true;
                        continue;
                    }
                    i = key_start;
                    continue;
                }
            }
            i += 1;
        }
        if changed {
            out.push_str(&body[last..]);
            *body = out;
        }
    }
}

struct GerbyBundle<'a> {
    title: &'a str,
    authors: &'a [String],
    macros: &'a BTreeMap<String, String>,
    chapters: &'a [(String, String)],
    source_ids: &'a BTreeSet<String>,
    ledger: &'a GerbyTagLedger,
    cards_exported: usize,
    cards_skipped_unverified: usize,
}

fn write_gerby_bundle(
    ws: &Workspace,
    out_dir: &Path,
    bundle: GerbyBundle<'_>,
) -> Result<GerbyExportStats> {
    let chapters_dir = out_dir.join("chapters");
    fs::create_dir_all(&chapters_dir)?;
    // Remove stale chapter files from prior exports so removed sections don't linger.
    let expected_names: BTreeSet<String> = bundle.chapters.iter().map(|(n, _)| n.clone()).collect();
    if let Ok(rd) = fs::read_dir(&chapters_dir) {
        for entry in rd.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
                && !expected_names.contains(name)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    for (fname, content) in bundle.chapters {
        atomic_write_bytes(&chapters_dir.join(fname), content.as_bytes())?;
    }

    atomic_write_bytes(
        &out_dir.join("preamble.tex"),
        render_gerby_preamble(bundle.macros).as_bytes(),
    )?;

    let (bib_content, bib_entries) = render_bib_for_source_ids(ws, bundle.source_ids);
    atomic_write_bytes(&out_dir.join("my.bib"), bib_content.as_bytes())?;

    let mut doc = String::new();
    doc.push_str("\\documentclass[11pt]{book}\n\\input{preamble}\n\n");
    doc.push_str(&format!(
        "\\title{{{}}}\n",
        escape_tex_title_preserving_math(bundle.title, false)
    ));
    let auth_list: Vec<String> = bundle
        .authors
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .map(|a| escape_tex_title_preserving_math(a, false))
        .collect();
    if !auth_list.is_empty() {
        doc.push_str(&format!("\\author{{{}}}\n", auth_list.join(" \\and ")));
    }
    doc.push_str("\n\\begin{document}\n\\maketitle\n\\tableofcontents\n\n");
    for (fname, _) in bundle.chapters {
        let stem = fname.strip_suffix(".tex").unwrap_or(fname);
        doc.push_str(&format!("\\input{{chapters/{stem}}}\n"));
    }
    if bib_entries > 0 {
        doc.push_str("\n\\bibliographystyle{amsalpha}\n\\bibliography{my}\n");
    }
    doc.push_str("\\end{document}\n");
    atomic_write_bytes(&out_dir.join("document.tex"), doc.as_bytes())?;

    bundle.ledger.save(&out_dir.join("tags").join("tags"))?;
    atomic_write_bytes(
        &out_dir.join("README.md"),
        render_gerby_readme(bundle.title).as_bytes(),
    )?;

    Ok(GerbyExportStats {
        out_dir: out_dir.to_path_buf(),
        chapters: bundle.chapters.len(),
        cards_exported: bundle.cards_exported,
        cards_skipped_unverified: bundle.cards_skipped_unverified,
        total_tags: bundle.ledger.entries.len(),
        newly_minted_tags: bundle.ledger.newly_minted,
        bib_entries,
    })
}

/// Export a workspace manuscript (`manuscripts/<slug>/`) to a one-way Gerby / Stacks Project
/// LaTeX + append-only `tags/tags` directory.
pub fn export_manuscript_to_gerby(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    out_dir: &Path,
    verified_only: bool,
) -> Result<GerbyExportStats> {
    export_manuscript_to_gerby_with_backing(ws, ws_eval, slug, out_dir, verified_only, false)
}

pub fn export_manuscript_to_gerby_with_backing(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    out_dir: &Path,
    verified_only: bool,
    include_backing: bool,
) -> Result<GerbyExportStats> {
    let insp = inspect_manuscript(ws, ws_eval, slug)?;
    let mut ledger = GerbyTagLedger::load(&out_dir.join("tags").join("tags"))?;
    let mut used_in_run: BTreeSet<String> = BTreeSet::new();
    let mut emitted_backing: BTreeSet<String> = insp
        .manifest
        .placed_cards()
        .into_iter()
        .filter(|(_, _, mode, _)| *mode != CardRenderMode::Proof)
        .map(|(card_ref, _, _, _)| card_ref)
        .collect();
    let link_ctx = RenderLinkContext::build(ws, &insp.manifest);
    let mut source_ids: BTreeSet<String> = BTreeSet::new();
    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut legacy_to_gerby: BTreeMap<String, String> = BTreeMap::new();
    let mut cards_exported = 0usize;
    let mut cards_skipped_unverified = 0usize;

    let mut cur_name: Option<String> = None;
    let mut cur_body = String::new();
    let mut chap_idx = 0usize;

    let flush_chapter =
        |name_opt: &mut Option<String>, body: &mut String, dst: &mut Vec<(String, String)>| {
            if let Some(fname) = name_opt.take() {
                dst.push((fname, std::mem::take(body)));
            }
        };

    for sec in &insp.manifest.sections {
        let lvl = sec.level.clamp(1, 3);
        let tex_title = escape_tex_title_preserving_math(&sec.title, false);
        if lvl == 1 || cur_name.is_none() {
            flush_chapter(&mut cur_name, &mut cur_body, &mut chapters);
            chap_idx += 1;
            let ch_slug = gerby_safe_slug(&sec.id);
            cur_name = Some(format!("{chap_idx:02}-{ch_slug}.tex"));
            let ch_lbl = unique_label("chapter", &sec.id, &mut used_in_run);
            ledger.mint_or_get(&ch_lbl)?;
            cur_body.push_str(&format!(
                "\\chapter{{{tex_title}}}\n\\label{{{ch_lbl}}}\n\n"
            ));
        } else if lvl == 2 {
            let s_lbl = unique_label("section", &sec.id, &mut used_in_run);
            ledger.mint_or_get(&s_lbl)?;
            cur_body.push_str(&format!("\\section{{{tex_title}}}\n\\label{{{s_lbl}}}\n\n"));
        } else {
            let ss_lbl = unique_label("subsection", &sec.id, &mut used_in_run);
            ledger.mint_or_get(&ss_lbl)?;
            cur_body.push_str(&format!(
                "\\subsection{{{tex_title}}}\n\\label{{{ss_lbl}}}\n\n"
            ));
        }

        for item in &sec.items {
            match item {
                PaperItem::Prose { prose, .. } => {
                    if let Some(pb) = insp.parsed.prose_blocks.get(prose) {
                        let is_typst = insp.manifest.engine == ManuscriptEngine::Typst;
                        let clean = strip_autocrank_fence_comments(&pb.text, is_typst);
                        let trimmed = clean.trim();
                        if !trimmed.is_empty() {
                            if is_typst {
                                // Convert Typst prose blocks so Gerby `.tex` chapters never get raw
                                // `//` comments or `#` directives verbatim.
                                for line in trimmed.lines() {
                                    let l = line.trim_end();
                                    let l_trim = l.trim_start();
                                    if l_trim.starts_with("//") {
                                        continue;
                                    }
                                    if let Some(h) = l_trim.strip_prefix("===") {
                                        let t = escape_tex_title_preserving_math(h.trim(), false);
                                        cur_body.push_str(&format!("\\subsubsection{{{t}}}\n"));
                                    } else if let Some(h) = l_trim.strip_prefix("==") {
                                        let t = escape_tex_title_preserving_math(h.trim(), false);
                                        cur_body.push_str(&format!("\\subsection{{{t}}}\n"));
                                    } else {
                                        cur_body
                                            .push_str(&escape_tex_title_preserving_math(l, false));
                                        cur_body.push('\n');
                                    }
                                }
                                cur_body.push('\n');
                            } else {
                                cur_body.push_str(trimmed);
                                cur_body.push_str("\n\n");
                            }
                        }
                    }
                }
                PaperItem::Card {
                    card,
                    mode,
                    env,
                    slot,
                    backing,
                    ..
                } => {
                    if include_backing {
                        for bref in backing {
                            if !emitted_backing.insert(bref.clone()) {
                                continue;
                            }
                            let Some((bth, bcid)) = bref.split_once('/') else {
                                continue;
                            };
                            let Some(btd) = ws.threads.get(bth) else {
                                continue;
                            };
                            let Some(bclaim) = btd.claims.get(bcid) else {
                                continue;
                            };
                            if verified_only
                                && bclaim.frontmatter.kind == CardKind::Claim
                                && !ws_eval.card(bth, bcid).is_some_and(|e| e.is_clean_green)
                            {
                                cards_skipped_unverified += 1;
                                continue;
                            }
                            collect_card_sources(ws, btd, bcid, &mut source_ids);
                            let (b_env_name, _, _) = crate::manuscript::CardEnvKind::Auto
                                .resolve(bclaim.frontmatter.kind, &bclaim.frontmatter.title);
                            let b_lbl = unique_label(
                                b_env_name,
                                &format!("{bth}-{bcid}"),
                                &mut used_in_run,
                            );
                            ledger.mint_or_get(&b_lbl)?;
                            if let Some((legacy_lbl, rendered)) =
                                render_card_for_gerby(GerbyCardRenderOpts {
                                    td: btd,
                                    card_slug: bcid,
                                    mode: CardRenderMode::Full,
                                    env: crate::manuscript::CardEnvKind::Auto,
                                    existing_body: None,
                                    gerby_label: Some(&b_lbl),
                                    link_ctx: Some(&link_ctx),
                                })
                            {
                                legacy_to_gerby
                                    .entry(legacy_lbl)
                                    .or_insert_with(|| b_lbl.clone());
                                legacy_to_gerby
                                    .entry(format!("{b_env_name}:{bcid}"))
                                    .or_insert_with(|| b_lbl.clone());
                                cur_body.push_str(&rendered);
                                cur_body.push_str("\n\n");
                                cards_exported += 1;
                            }
                        }
                    }
                    let Some((th, cid)) = card.split_once('/') else {
                        continue;
                    };
                    let Some(td) = ws.threads.get(th) else {
                        continue;
                    };
                    let Some(claim) = td.claims.get(cid) else {
                        continue;
                    };
                    if verified_only
                        && claim.frontmatter.kind == CardKind::Claim
                        && !ws_eval.card(th, cid).is_some_and(|e| e.is_clean_green)
                    {
                        cards_skipped_unverified += 1;
                        continue;
                    }
                    collect_card_sources(ws, td, cid, &mut source_ids);
                    let (env_name, _, _) =
                        env.resolve(claim.frontmatter.kind, &claim.frontmatter.title);
                    let g_lbl_opt = if *mode == CardRenderMode::Proof {
                        None
                    } else {
                        let g_lbl =
                            unique_label(env_name, &format!("{th}-{cid}"), &mut used_in_run);
                        ledger.mint_or_get(&g_lbl)?;
                        Some(g_lbl)
                    };
                    let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
                    let existing = (insp.manifest.engine == ManuscriptEngine::Tex)
                        .then(|| {
                            insp.parsed
                                .card_blocks
                                .get(&slot_id)
                                .map(|b| b.body.as_str())
                        })
                        .flatten();
                    if let Some((legacy_lbl, rendered)) =
                        render_card_for_gerby(GerbyCardRenderOpts {
                            td,
                            card_slug: cid,
                            mode: *mode,
                            env: *env,
                            existing_body: existing,
                            gerby_label: g_lbl_opt.as_deref(),
                            link_ctx: Some(&link_ctx),
                        })
                    {
                        if let Some(ref g_lbl) = g_lbl_opt {
                            legacy_to_gerby
                                .entry(legacy_lbl)
                                .or_insert_with(|| g_lbl.clone());
                            legacy_to_gerby
                                .entry(format!("{env_name}:{cid}"))
                                .or_insert_with(|| g_lbl.clone());
                        }
                        cur_body.push_str(&rendered);
                        cur_body.push_str("\n\n");
                        cards_exported += 1;
                    }
                }
            }
        }
    }
    flush_chapter(&mut cur_name, &mut cur_body, &mut chapters);
    rewrite_gerby_refs(&mut chapters, &legacy_to_gerby);

    // Also include any library source cited directly inside prose blocks via \cite{...}.
    let all_tex: String = chapters.iter().map(|(_, b)| b.as_str()).collect();
    let all_low = all_tex.to_ascii_lowercase();
    for (sid, src) in &ws.library.index.sources {
        if all_low.contains(&sid.to_ascii_lowercase()) {
            source_ids.insert(sid.clone());
        } else if let Some(ref bib) = src.bibtex
            && crate::bibtex::extract_bibtex_cite_keys(bib)
                .iter()
                .any(|k| all_low.contains(&k.to_ascii_lowercase()))
        {
            source_ids.insert(sid.clone());
        }
    }

    let macros =
        super::format::collect_manuscript_macros_with_backing(ws, &insp.manifest, include_backing)
            .macros;
    write_gerby_bundle(
        ws,
        out_dir,
        GerbyBundle {
            title: &insp.manifest.title,
            authors: &insp.manifest.authors,
            macros: &macros,
            chapters: &chapters,
            source_ids: &source_ids,
            ledger: &ledger,
            cards_exported,
            cards_skipped_unverified,
        },
    )
}

fn topo_sort_keys(keys: &[String], deps: &BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    let key_set: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let mut indeg: BTreeMap<String, usize> = keys.iter().map(|k| (k.clone(), 0)).collect();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (node, ds) in deps {
        if !key_set.contains(node.as_str()) {
            continue;
        }
        for d in ds {
            if d != node && key_set.contains(d.as_str()) {
                *indeg.entry(node.clone()).or_insert(0) += 1;
                rev.entry(d.clone()).or_default().push(node.clone());
            }
        }
    }
    let mut ready: BTreeSet<String> = indeg
        .iter()
        .filter_map(|(k, &deg)| (deg == 0).then_some(k.clone()))
        .collect();
    let mut order = Vec::with_capacity(keys.len());
    while let Some(u) = ready.pop_first() {
        order.push(u.clone());
        if let Some(children) = rev.get(&u) {
            for v in children {
                if let Some(deg) = indeg.get_mut(v) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(v.clone());
                    }
                }
            }
        }
    }
    // Deterministically append any remaining cycle members.
    let seen: BTreeSet<String> = order.iter().cloned().collect();
    for k in keys {
        if !seen.contains(k) {
            order.push(k.clone());
        }
    }
    order
}

/// Export the entire workspace (all threads in topological cross-thread order, active cards in
/// topological dependency order) to a one-way Gerby / Stacks Project fileset.
pub fn export_workspace_to_gerby(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    out_dir: &Path,
    verified_only: bool,
) -> Result<GerbyExportStats> {
    let mut ledger = GerbyTagLedger::load(&out_dir.join("tags").join("tags"))?;
    let mut used_in_run: BTreeSet<String> = BTreeSet::new();
    let mut source_ids: BTreeSet<String> = BTreeSet::new();

    let tg = crate::workspace::compute_thread_graph(ws);
    let ordered_threads: Vec<String> = tg
        .topo_order
        .into_iter()
        .filter(|th| {
            ws.threads
                .get(th)
                .is_some_and(|td| td.config.status != crate::model::ThreadStatus::Parked)
        })
        .collect();

    let mut exported_pairs: Vec<(String, String)> = Vec::new();
    for th in &ordered_threads {
        if let Some(td) = ws.threads.get(th) {
            for (cid, card) in &td.claims {
                if card.frontmatter.kind == CardKind::DeadEnd
                    || card.frontmatter.lifecycle != Lifecycle::Active
                {
                    continue;
                }
                if verified_only
                    && card.frontmatter.kind == CardKind::Claim
                    && !ws_eval.card(th, cid).is_some_and(|e| e.is_clean_green)
                {
                    continue;
                }
                exported_pairs.push((th.clone(), cid.clone()));
            }
        }
    }
    let link_ctx = super::render_md::RenderLinkContext::build_for_workspace(ws, &exported_pairs);

    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut legacy_to_gerby: BTreeMap<String, String> = BTreeMap::new();
    let mut cards_exported = 0usize;
    let mut cards_skipped_unverified = 0usize;

    for (ti, th) in ordered_threads.iter().enumerate() {
        let Some(td) = ws.threads.get(th) else {
            continue;
        };
        let active_ids: Vec<String> = td
            .claims
            .iter()
            .filter(|(_, c)| {
                c.frontmatter.kind != CardKind::DeadEnd
                    && c.frontmatter.lifecycle == Lifecycle::Active
            })
            .map(|(cid, _)| cid.clone())
            .collect();
        let mut card_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for cid in &active_ids {
            if let Some(card) = td.claims.get(cid) {
                for dep in &card.frontmatter.deps {
                    let local = dep.strip_prefix(&format!("{th}/")).unwrap_or(dep);
                    if !local.contains('/') {
                        card_deps
                            .entry(cid.clone())
                            .or_default()
                            .insert(local.to_string());
                    }
                }
            }
        }
        let ordered_cards = topo_sort_keys(&active_ids, &card_deps);

        let ch_lbl = unique_label("chapter", th, &mut used_in_run);
        ledger.mint_or_get(&ch_lbl)?;
        let ch_title = escape_tex_title_preserving_math(
            if td.config.title.trim().is_empty() {
                th
            } else {
                &td.config.title
            },
            false,
        );
        let mut body = format!("\\chapter{{{ch_title}}}\n\\label{{{ch_lbl}}}\n\n");
        if !td.config.question.trim().is_empty() {
            body.push_str(&escape_tex_title_preserving_math(
                &td.config.question,
                false,
            ));
            body.push_str("\n\n");
        }

        for cid in &ordered_cards {
            let Some(card) = td.claims.get(cid) else {
                continue;
            };
            if verified_only
                && card.frontmatter.kind == CardKind::Claim
                && !ws_eval.card(th, cid).is_some_and(|e| e.is_clean_green)
            {
                cards_skipped_unverified += 1;
                continue;
            }
            collect_card_sources(ws, td, cid, &mut source_ids);
            let (env_name, _, _) =
                CardEnvKind::Auto.resolve(card.frontmatter.kind, &card.frontmatter.title);
            let g_lbl = unique_label(env_name, &format!("{th}-{cid}"), &mut used_in_run);
            ledger.mint_or_get(&g_lbl)?;
            if let Some((legacy_lbl, rendered)) = render_card_for_gerby(GerbyCardRenderOpts {
                td,
                card_slug: cid,
                mode: CardRenderMode::Full,
                env: CardEnvKind::Auto,
                existing_body: None,
                gerby_label: Some(&g_lbl),
                link_ctx: Some(&link_ctx),
            }) {
                legacy_to_gerby
                    .entry(legacy_lbl)
                    .or_insert_with(|| g_lbl.clone());
                legacy_to_gerby
                    .entry(format!("{env_name}:{th}-{cid}"))
                    .or_insert_with(|| g_lbl.clone());
                body.push_str(&rendered);
                body.push_str("\n\n");
                cards_exported += 1;
            }
        }
        chapters.push((format!("{:02}-{}.tex", ti + 1, gerby_safe_slug(th)), body));
    }
    rewrite_gerby_refs(&mut chapters, &legacy_to_gerby);

    let macros = workspace_katex_macros_map(ws, None);
    let title = if ws.config.name.trim().is_empty() {
        "Autocrank Project"
    } else {
        &ws.config.name
    };
    write_gerby_bundle(
        ws,
        out_dir,
        GerbyBundle {
            title,
            authors: &[],
            macros: &macros,
            chapters: &chapters,
            source_ids: &source_ids,
            ledger: &ledger,
            cards_exported,
            cards_skipped_unverified,
        },
    )
}
