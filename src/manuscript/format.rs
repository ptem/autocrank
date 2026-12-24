use super::model::{
    BibStyle, EqNumbering, ManuscriptEngine, ManuscriptFormatConfig, PaperFontSize, PaperManifest,
    PaperMargins, PaperPreset, ResolvedManuscriptFormat, ThmNumbering,
};
use crate::model::ProjectConfig;
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Dedicated per-user global paper formatting file (`~/.config/autocrank/manuscript.toml`),
/// isolated from UI `settings.toml` so saving appearance/driver settings never clobbers paper defaults.
pub fn user_manuscript_format_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("autocrank").join("manuscript.toml"))
}

pub fn load_global_manuscript_format_from_path(path: &Path) -> Result<ManuscriptFormatConfig> {
    if !path.is_file() {
        return Ok(ManuscriptFormatConfig::default());
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed reading {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("failed parsing {}", path.display()))
}

pub fn load_global_manuscript_format() -> ManuscriptFormatConfig {
    if cfg!(test) {
        return ManuscriptFormatConfig::default();
    }
    let Some(path) = user_manuscript_format_path() else {
        return ManuscriptFormatConfig::default();
    };
    load_global_manuscript_format_from_path(&path)
        .unwrap_or_else(|_| ManuscriptFormatConfig::default())
}

pub fn save_global_manuscript_format_to_path(
    path: &Path,
    cfg: &ManuscriptFormatConfig,
) -> Result<()> {
    let norm = cfg.normalized();
    if norm.is_empty() {
        if path.is_file() {
            fs::remove_file(path)?;
        }
        return Ok(());
    }
    let raw = toml::to_string_pretty(&norm)?;
    atomic_write_bytes(path, raw.as_bytes())
}

pub fn save_global_manuscript_format(cfg: &ManuscriptFormatConfig) -> Result<PathBuf> {
    let Some(path) = user_manuscript_format_path() else {
        bail!("cannot resolve global config directory (HOME / XDG_CONFIG_HOME unset)");
    };
    save_global_manuscript_format_to_path(&path, cfg)?;
    Ok(path)
}

/// Resolve paper formatting in strict collaborative precedence:
/// `built-in (amsart) <- global (~/.config/autocrank/manuscript.toml) <- project.toml <- paper.toml`.
/// Committed `project.toml` intentionally overrides personal global defaults so teammates build
/// identical PDFs; per-paper `paper.toml` `[format]` overrides project defaults.
pub fn resolve_manuscript_format(
    global: &ManuscriptFormatConfig,
    project: Option<&ManuscriptFormatConfig>,
    paper: Option<&ManuscriptFormatConfig>,
) -> ResolvedManuscriptFormat {
    let mut out = ResolvedManuscriptFormat::default();
    for layer in [Some(global), project, paper].into_iter().flatten() {
        let norm = layer.normalized();
        if let Some(p) = norm.preset {
            out.preset = p;
        }
        if let Some(fs) = norm.font_size {
            out.font_size = fs;
        }
        if let Some(m) = norm.margins {
            out.margins = m;
        }
        if let Some(eq) = norm.eq_numbering {
            out.eq_numbering = eq;
        }
        if let Some(thm) = norm.thm_numbering {
            out.thm_numbering = thm;
        }
        if let Some(bib) = norm.bib_style {
            out.bib_style = bib;
        }
        if let Some(extra) = norm.extra_preamble {
            out.extra_preamble = extra;
        }
    }
    out
}

pub fn resolve_effective_manuscript_format(
    project: &ProjectConfig,
    paper: Option<&ManuscriptFormatConfig>,
) -> ResolvedManuscriptFormat {
    let global = load_global_manuscript_format();
    resolve_manuscript_format(&global, project.manuscript_format.as_ref(), paper)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroConflict {
    pub command: String,
    pub expansions: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct CollectedMacros {
    pub macros: BTreeMap<String, String>,
    pub typst_macros: BTreeMap<String, String>,
    pub conflicts: Vec<MacroConflict>,
    pub skipped_invalid: Vec<String>,
}

/// Validate that a TeX macro command is `\` followed by ASCII letters (e.g. `\cO`, `\SL`).
pub fn is_valid_tex_macro_name(cmd: &str) -> bool {
    let Some(rest) = cmd.strip_prefix('\\') else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Detect the highest `#1`..`#9` parameter slot referenced in a TeX macro body (ignoring `\#` and `##`).
pub use crate::tex_scan::detect_tex_macro_arity;

fn pick_manuscript_tex_macro(
    key: &str,
    cv: &crate::model::Convention,
    notation: super::model::NotationStyle,
) -> Option<(String, String, Option<String>)> {
    let (cmd, compact) = cv.effective_tex_macro(key)?;
    let expanded = cv.effective_expanded_tex_macro(key).map(|(_, e)| e);
    let emitted = match notation {
        super::model::NotationStyle::Expanded => expanded.clone().unwrap_or(compact),
        super::model::NotationStyle::Compact => compact,
    };
    Some((cmd, emitted, expanded))
}

fn pick_manuscript_typst_macro(
    key: &str,
    cv: &crate::model::Convention,
    notation: super::model::NotationStyle,
) -> Option<(String, String)> {
    let (name, compact) = cv.effective_typst_macro(key)?;
    let emitted = match notation {
        super::model::NotationStyle::Expanded => cv
            .effective_expanded_typst_macro(key)
            .map(|(_, e)| e)
            .unwrap_or(compact),
        super::model::NotationStyle::Compact => compact,
    };
    Some((name, emitted))
}

fn expand_thread_cited_keys(
    ws: &Workspace,
    th: &str,
    cited: Option<&BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let base = cited?;
    if base.is_empty() {
        return Some(BTreeSet::new());
    }
    let eff: BTreeMap<String, &crate::model::Convention> = ws
        .effective_conventions(th)
        .into_iter()
        .map(|(k, (cv, _, _))| (k, cv))
        .collect();
    let seed: Vec<String> = base.iter().cloned().collect();
    let mut closed = base.clone();
    closed.extend(crate::conventions::resolve_expanded_transitive_keys(
        &seed, &eff, true,
    ));
    Some(closed)
}

/// Collect `katex_macro` definitions referenced by cards placed in `manifest` (plus workspace-root
/// shared conventions, and optionally `backing` cards). Detects cross-thread collisions where two
/// threads map the same control sequence to different expansions.
pub fn collect_manuscript_macros(ws: &Workspace, manifest: &PaperManifest) -> CollectedMacros {
    collect_manuscript_macros_with_backing(ws, manifest, true)
}

pub fn collect_manuscript_macros_with_backing(
    ws: &Workspace,
    manifest: &PaperManifest,
    include_backing: bool,
) -> CollectedMacros {
    let notation = manifest.effective_notation();
    let mut by_cmd: BTreeMap<String, Vec<(String, String, Option<String>)>> = BTreeMap::new();
    let mut threads_touched: BTreeSet<String> = BTreeSet::new();
    let mut conv_keys_by_thread: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    let mut card_refs: Vec<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();
    if include_backing {
        card_refs.extend(manifest.backing_cards());
    }

    for card_ref in card_refs {
        if let Some((th, slug)) = card_ref.split_once('/') {
            threads_touched.insert(th.to_string());
            if let Some(td) = ws.threads.get(th)
                && let Some(card) = td.claims.get(slug)
            {
                let set = conv_keys_by_thread.entry(th.to_string()).or_default();
                for ck in &card.frontmatter.conventions {
                    set.insert(ck.clone());
                }
            }
        }
    }

    let mut typst_by_name: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();

    // Always include workspace-root shared conventions if any card references them or for baseline notation.
    for (key, cv) in &ws.conventions.symbols {
        if let Some((cmd, exp, sem_exp)) = pick_manuscript_tex_macro(key, cv, notation) {
            by_cmd
                .entry(cmd)
                .or_default()
                .push(("shared".to_string(), exp, sem_exp));
        }
        if let Some((tname, texp)) = pick_manuscript_typst_macro(key, cv, notation) {
            typst_by_name
                .entry(tname)
                .or_default()
                .push(("shared".to_string(), texp));
        }
    }

    for th in &threads_touched {
        let Some(td) = ws.threads.get(th) else {
            continue;
        };
        let cited_closed = expand_thread_cited_keys(ws, th, conv_keys_by_thread.get(th));
        for (key, cv) in &td.conventions.symbols {
            let include = cv.is_cosmetic_only()
                || cited_closed
                    .as_ref()
                    .is_none_or(|s| s.is_empty() || s.contains(key));
            if include
                && let Some((cmd_trim, exp_trim, sem_exp)) =
                    pick_manuscript_tex_macro(key, cv, notation)
            {
                let entries = by_cmd.entry(cmd_trim).or_default();
                // Thread override replaces workspace-root entry when this thread overrides root.
                if ws.conventions.symbols.contains_key(key) {
                    entries.retain(|(src, _, _)| src != "shared");
                }
                entries.push((th.clone(), exp_trim, sem_exp));
            }
            if include && let Some((tname, texp)) = pick_manuscript_typst_macro(key, cv, notation) {
                let entries = typst_by_name.entry(tname).or_default();
                if ws.conventions.symbols.contains_key(key) {
                    entries.retain(|(src, _)| src != "shared");
                }
                entries.push((th.clone(), texp));
            }
        }
    }

    let mut out = CollectedMacros::default();
    for (cmd, entries) in by_cmd {
        if !is_valid_tex_macro_name(&cmd) {
            out.skipped_invalid.push(cmd);
            continue;
        }
        let mut distinct: Vec<(String, String)> = Vec::new();
        let mut distinct_sem: Vec<(String, String)> = Vec::new();
        for (src, exp, sem_exp) in entries {
            if !distinct.iter().any(|(_, e)| e == &exp) {
                distinct.push((src.clone(), exp.clone()));
            }
            let sem_label = match sem_exp {
                Some(ref se) if se != &exp => format!("{exp} [expanded: {se}]"),
                _ => exp,
            };
            if !distinct_sem.iter().any(|(_, e)| e == &sem_label) {
                distinct_sem.push((src, sem_label));
            }
        }
        if distinct.len() > 1 {
            out.conflicts.push(MacroConflict {
                command: cmd.clone(),
                expansions: distinct.clone(),
            });
        } else if distinct_sem.len() > 1 {
            out.conflicts.push(MacroConflict {
                command: cmd.clone(),
                expansions: distinct_sem,
            });
        }
        if let Some((_, first_exp)) = distinct.into_iter().next() {
            out.macros.insert(cmd, first_exp);
        }
    }
    for (tname, entries) in typst_by_name {
        let mut distinct: Vec<(String, String)> = Vec::new();
        for (src, exp) in entries {
            if !distinct.iter().any(|(_, e)| e == &exp) {
                distinct.push((src, exp));
            }
        }
        if distinct.len() > 1 && manifest.engine == ManuscriptEngine::Typst {
            out.conflicts.push(MacroConflict {
                command: format!("#let {tname}"),
                expansions: distinct.clone(),
            });
        }
        if let Some((_, first_exp)) = distinct.into_iter().next() {
            out.typst_macros.insert(tname, first_exp);
        }
    }
    out
}

/// Merge KaTeX macros across all threads in the workspace (used by `/manuscript` SSR shell so
/// cross-thread cards render cleanly on `DOMContentLoaded` before `manuscript.js` loads).
pub fn workspace_katex_macros_map(
    ws: &Workspace,
    manifest: Option<&PaperManifest>,
) -> BTreeMap<String, String> {
    if let Some(m) = manifest {
        let mut map = collect_manuscript_macros(ws, m).macros;
        // Also fold remaining workspace macros so unplaced card previews render cleanly.
        for td in ws.threads.values() {
            for (key, cv) in &td.conventions.symbols {
                if let Some((k, v)) = cv.effective_tex_macro(key) {
                    map.entry(k).or_insert(v);
                }
            }
        }
        return map;
    }
    let mut map = BTreeMap::new();
    for (key, cv) in &ws.conventions.symbols {
        if let Some((k, v)) = cv.effective_tex_macro(key) {
            map.insert(k, v);
        }
    }
    for td in ws.threads.values() {
        for (key, cv) in &td.conventions.symbols {
            if let Some((k, v)) = cv.effective_tex_macro(key) {
                map.entry(k).or_insert(v);
            }
        }
    }
    map
}

fn tex_escape_header_text(raw: &str) -> String {
    super::render::escape_tex_title_preserving_math(raw, false)
}

/// Emit the content inside the `% autocrank:preamble-begin` .. `% autocrank:preamble-end` fence.
pub fn render_preamble_block(
    manifest: &PaperManifest,
    fmt: &ResolvedManuscriptFormat,
    macros: &CollectedMacros,
) -> String {
    match manifest.engine {
        ManuscriptEngine::Tex => render_tex_preamble(manifest, fmt, macros),
        ManuscriptEngine::Typst => render_typst_preamble(manifest, fmt, macros),
    }
}

fn render_tex_preamble(
    manifest: &PaperManifest,
    fmt: &ResolvedManuscriptFormat,
    macros: &CollectedMacros,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let fsize = fmt.font_size.as_str();
    let eq = fmt.eq_numbering.as_str();
    match fmt.preset {
        PaperPreset::Amsart => {
            lines.push(format!("\\documentclass[{fsize},{eq}]{{amsart}}"));
            lines.push("\\usepackage[T1]{fontenc}".into());
            lines.push("\\usepackage{lmodern}".into());
            let m = match fmt.margins {
                PaperMargins::Default => "1in",
                other => other.as_str(),
            };
            lines.push(format!("\\usepackage[margin={m}]{{geometry}}"));
            lines.push("\\usepackage{amsmath,amssymb,amsthm,mathtools}".into());
            lines.push("\\usepackage{microtype}".into());
            lines.push("\\usepackage{xcolor}".into());
            lines.push(
                "\\usepackage[colorlinks=true,linkcolor=blue!55!black,citecolor=blue!55!black,urlcolor=blue!55!black,bookmarksnumbered=true]{hyperref}".into(),
            );
            lines.push("\\allowdisplaybreaks[1]".into());
        }
        PaperPreset::AmsJournal => {
            lines.push(format!("\\documentclass[{fsize},{eq}]{{amsart}}"));
            lines.push("\\usepackage[T1]{fontenc}".into());
            lines.push("\\usepackage{lmodern}".into());
            if fmt.margins != PaperMargins::Default {
                lines.push(format!(
                    "\\usepackage[margin={}]{{geometry}}",
                    fmt.margins.as_str()
                ));
            }
            lines.push("\\usepackage{amsmath,amssymb,amsthm,mathtools}".into());
            lines.push("\\usepackage{xcolor}".into());
            lines.push(
                "\\usepackage[colorlinks=true,linkcolor=blue!55!black,citecolor=blue!55!black,urlcolor=blue!55!black,bookmarksnumbered=true]{hyperref}".into(),
            );
        }
        PaperPreset::Article => {
            lines.push(format!("\\documentclass[{fsize},{eq}]{{article}}"));
            lines.push("\\usepackage[T1]{fontenc}".into());
            lines.push("\\usepackage{lmodern}".into());
            let m = match fmt.margins {
                PaperMargins::Default => "1in",
                other => other.as_str(),
            };
            lines.push(format!("\\usepackage[margin={m}]{{geometry}}"));
            lines.push("\\usepackage{amsmath,amssymb,amsthm,mathtools}".into());
            lines.push("\\usepackage{microtype}".into());
            lines.push("\\usepackage{xcolor}".into());
            lines.push(
                "\\usepackage[colorlinks=true,linkcolor=blue!55!black,citecolor=blue!55!black,urlcolor=blue!55!black,bookmarksnumbered=true]{hyperref}".into(),
            );
            lines.push("\\allowdisplaybreaks[1]".into());
        }
        PaperPreset::Custom => {
            if fmt.extra_preamble.trim().is_empty() {
                lines.push(format!("\\documentclass[{fsize},{eq}]{{amsart}}"));
                lines.push("\\usepackage{amsmath,amssymb,amsthm,mathtools}".into());
            }
        }
    }

    if fmt.preset != PaperPreset::Custom {
        let thm_suffix = match fmt.thm_numbering {
            ThmNumbering::Section => "[section]",
            ThmNumbering::Subsection => "[subsection]",
            ThmNumbering::Global => "",
        };
        lines.push(format!("\\newtheorem{{theorem}}{{Theorem}}{thm_suffix}"));
        lines.push("\\newtheorem{lemma}[theorem]{Lemma}".into());
        lines.push("\\newtheorem{proposition}[theorem]{Proposition}".into());
        lines.push("\\newtheorem{corollary}[theorem]{Corollary}".into());
        lines.push("\\newtheorem{conjecture}[theorem]{Conjecture}".into());
        lines.push("\\theoremstyle{definition}".into());
        lines.push("\\newtheorem{definition}[theorem]{Definition}".into());
        lines.push("\\newtheorem{example}[theorem]{Example}".into());
        lines.push("\\theoremstyle{remark}".into());
        lines.push("\\newtheorem{remark}[theorem]{Remark}".into());
        match fmt.thm_numbering {
            ThmNumbering::Section => lines.push("\\numberwithin{equation}{section}".into()),
            ThmNumbering::Subsection => lines.push("\\numberwithin{equation}{subsection}".into()),
            ThmNumbering::Global => {}
        }
    }

    if !macros.macros.is_empty() {
        lines.push(format!(
            "% Shared macros from conventions.toml ({} symbol(s))",
            macros.macros.len()
        ));
        for (cmd, exp) in &macros.macros {
            let arity = detect_tex_macro_arity(exp);
            if arity > 0 {
                lines.push(format!("\\providecommand{{{cmd}}}[{arity}]{{{exp}}}"));
            } else {
                lines.push(format!("\\providecommand{{{cmd}}}{{{exp}}}"));
            }
        }
    }

    if !fmt.extra_preamble.trim().is_empty() {
        for raw_line in fmt.extra_preamble.lines() {
            if !raw_line.trim_start().starts_with("% autocrank:") {
                lines.push(raw_line.to_string());
            }
        }
    }

    lines.push(format!(
        "\\title{{{}}}",
        tex_escape_header_text(&manifest.title)
    ));
    for author in &manifest.authors {
        let trimmed = author.trim();
        if !trimmed.is_empty() {
            lines.push(format!("\\author{{{}}}", tex_escape_header_text(trimmed)));
        }
    }
    lines.join("\n")
}

/// Return `true` when the resolved LaTeX preamble uses an AMS document class (`amsart`, `amsproc`,
/// `amsbook`), where `\begin{abstract}...\end{abstract}` must precede `\maketitle`.
pub fn uses_ams_document_class(fmt: &ResolvedManuscriptFormat) -> bool {
    match fmt.preset {
        PaperPreset::Amsart | PaperPreset::AmsJournal => true,
        PaperPreset::Article => false,
        PaperPreset::Custom => {
            let extra = fmt.extra_preamble.trim();
            extra.is_empty()
                || extra.contains("{amsart}")
                || extra.contains("{amsproc}")
                || extra.contains("{amsbook}")
        }
    }
}

fn order_typst_macros_topologically(macros: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, exp) in macros {
        let mut refs = BTreeSet::new();
        let bytes = exp.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
                {
                    i += 1;
                }
                let tok = &exp[start..i];
                if tok != name && macros.contains_key(tok) {
                    refs.insert(tok.to_string());
                }
            } else {
                i += 1;
            }
        }
        deps.insert(name.clone(), refs);
    }
    let mut remaining: BTreeSet<String> = macros.keys().cloned().collect();
    let mut ordered = Vec::with_capacity(macros.len());
    while !remaining.is_empty() {
        let ready: Vec<String> = remaining
            .iter()
            .filter(|k| {
                deps.get(*k)
                    .is_none_or(|d| d.iter().all(|dep| !remaining.contains(dep)))
            })
            .cloned()
            .collect();
        if ready.is_empty() {
            // Cycle fallback: emit remaining deterministically in lexical order.
            for k in &remaining {
                ordered.push((k.clone(), macros[k].clone()));
            }
            break;
        }
        for k in ready {
            remaining.remove(&k);
            ordered.push((k.clone(), macros[&k].clone()));
        }
    }
    ordered
}

fn render_typst_preamble(
    manifest: &PaperManifest,
    fmt: &ResolvedManuscriptFormat,
    macros: &CollectedMacros,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let title_esc = manifest.title.replace('\\', "\\\\").replace('"', "\\\"");
    lines.push(format!("#set document(title: \"{title_esc}\")"));
    let margin_str = match fmt.margins {
        PaperMargins::Default => "1in",
        other => other.as_str(),
    };
    lines.push(format!(
        "#set page(paper: \"us-letter\", margin: {margin_str})"
    ));
    lines.push(format!(
        "#set text(size: {})",
        match fmt.font_size {
            PaperFontSize::Pt10 => "10pt",
            PaperFontSize::Pt11 => "11pt",
            PaperFontSize::Pt12 => "12pt",
        }
    ));
    lines.push("#set heading(numbering: \"1.1\")".into());
    if !macros.typst_macros.is_empty() {
        lines.push(format!(
            "// Shared macros from conventions.toml ({} symbol(s))",
            macros.typst_macros.len()
        ));
        for (name, exp) in order_typst_macros_topologically(&macros.typst_macros) {
            lines.push(format!("#let {name} = {exp}"));
        }
    }
    if !fmt.extra_preamble.trim().is_empty() {
        for raw_line in fmt.extra_preamble.lines() {
            if !raw_line.trim_start().starts_with("// autocrank:") {
                lines.push(raw_line.to_string());
            }
        }
    }
    lines.push(format!("= {}", manifest.title));
    if !manifest.authors.is_empty() {
        lines.push(format!("_{}_", manifest.authors.join(", ")));
    }
    lines.join("\n")
}

/// Resolved physical page geometry projected to screen CSS pixels while preserving the exact
/// dimensionless `textwidth / font-size` measure of the compiled LaTeX/Typst document.
#[derive(Debug, Clone, PartialEq)]
pub struct PageGeometry {
    pub text_width_px: u32,
    pub body_font_px: f64,
    pub label: String,
}

fn parse_tex_length_pt(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let end = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    let val: f64 = s[..end].parse().ok()?;
    let unit = s[end..].trim().to_ascii_lowercase();
    let mult = if unit.starts_with("in") {
        72.0
    } else if unit.starts_with("cm") {
        72.0 / 2.54
    } else if unit.starts_with("mm") {
        72.0 / 25.4
    } else if unit.starts_with("pt") {
        1.0
    } else {
        return None;
    };
    Some(val * mult)
}

fn extract_preamble_length_pt(extra: &str, key: &str, comment_pfx: &str) -> Option<f64> {
    let needle = format!("{key}=");
    for line in extra.lines() {
        let code = line.split(comment_pfx).next().unwrap_or(line);
        if let Some(pos) = code.find(&needle) {
            let after = &code[pos + needle.len()..];
            let token_end = after
                .find([',', ']', '}', ')', ' ', '\t'])
                .unwrap_or(after.len());
            if let Some(pt) = parse_tex_length_pt(&after[..token_end]) {
                return Some(pt);
            }
        }
    }
    None
}

pub fn compute_page_geometry(
    engine: ManuscriptEngine,
    fmt: &ResolvedManuscriptFormat,
) -> PageGeometry {
    let pfx = engine.comment_prefix();
    let active_extra: String = fmt
        .extra_preamble
        .lines()
        .map(|l| l.split(pfx).next().unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n");
    let lower_extra = active_extra.to_ascii_lowercase();

    let is_a4 = lower_extra.contains("a4paper") || lower_extra.contains("paper: \"a4\"");
    let page_w_pt = if is_a4 { 595.28 } else { 612.0 };
    let font_pt = match fmt.font_size {
        PaperFontSize::Pt10 => 10.0,
        PaperFontSize::Pt11 => 11.0,
        PaperFontSize::Pt12 => 12.0,
    };

    let text_w_pt = if let Some(tw) = extract_preamble_length_pt(&active_extra, "textwidth", pfx) {
        tw
    } else if let Some(m) = extract_preamble_length_pt(&active_extra, "margin", pfx) {
        page_w_pt - 2.0 * m
    } else if lower_extra.contains("fullpage") {
        page_w_pt - 144.0
    } else {
        match fmt.margins {
            PaperMargins::In075 => page_w_pt - 108.0,
            PaperMargins::In1 => page_w_pt - 144.0,
            PaperMargins::In125 => page_w_pt - 180.0,
            PaperMargins::Default => match engine {
                ManuscriptEngine::Typst => page_w_pt - 144.0,
                ManuscriptEngine::Tex => match fmt.preset {
                    // Authentic bare amsart \calclayout textwidth is 360pt (5.0in / 1.75in margins).
                    PaperPreset::AmsJournal => 360.0,
                    PaperPreset::Amsart | PaperPreset::Article | PaperPreset::Custom => {
                        page_w_pt - 144.0
                    }
                },
            },
        }
    };
    let clamped_tw = text_w_pt.clamp(288.0, 540.0);
    let margin_in = ((page_w_pt - clamped_tw) / 2.0).max(18.0) / 72.0;
    let text_in = clamped_tw / 72.0;

    // 1.4 px/pt (1.05x CSS 96dpi) preserves exact LaTeX textwidth/font-size em proportions.
    const PX_PER_PT: f64 = 1.4;
    let text_width_px = (clamped_tw * PX_PER_PT).round() as u32;
    let body_font_px = ((font_pt * PX_PER_PT) * 10.0).round() / 10.0;

    let class_lbl = match engine {
        ManuscriptEngine::Typst => "typst",
        ManuscriptEngine::Tex => match fmt.preset {
            PaperPreset::AmsJournal => "amsart (journal)",
            other => other.as_str(),
        },
    };
    let paper_tag = if is_a4 { "A4" } else { "Letter" };
    let label = format!(
        "{class_lbl} · {} · {paper_tag} · {text_in:.1}in text ({margin_in:.2}in margins)",
        fmt.font_size.as_str()
    );

    PageGeometry {
        text_width_px,
        body_font_px,
        label,
    }
}

pub struct FormatFormFields<'a> {
    pub preset: &'a str,
    pub font_size: &'a str,
    pub margins: &'a str,
    pub eq_numbering: &'a str,
    pub thm_numbering: &'a str,
    pub bib_style: &'a str,
    pub extra_preamble: &'a str,
}

/// Parse optional form strings into a `ManuscriptFormatConfig` (treating `"inherit"` / `""` as `None`).
pub fn parse_format_config_fields(fields: FormatFormFields<'_>) -> Result<ManuscriptFormatConfig> {
    fn opt_str(raw: &str) -> Option<&str> {
        let t = raw.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("inherit") {
            None
        } else {
            Some(t)
        }
    }
    let preset = match opt_str(fields.preset) {
        None => None,
        Some(v) => Some(
            PaperPreset::parse(v).ok_or_else(|| anyhow::anyhow!("invalid paper preset `{v}`"))?,
        ),
    };
    let font_size = match opt_str(fields.font_size) {
        None => None,
        Some(v) => Some(
            PaperFontSize::parse(v).ok_or_else(|| anyhow::anyhow!("invalid font size `{v}`"))?,
        ),
    };
    let margins = match opt_str(fields.margins) {
        None => None,
        Some(v) => Some(
            PaperMargins::parse(v).ok_or_else(|| anyhow::anyhow!("invalid paper margins `{v}`"))?,
        ),
    };
    let eq_numbering = match opt_str(fields.eq_numbering) {
        None => None,
        Some(v) => Some(
            EqNumbering::parse(v)
                .ok_or_else(|| anyhow::anyhow!("invalid equation numbering `{v}`"))?,
        ),
    };
    let thm_numbering = match opt_str(fields.thm_numbering) {
        None => None,
        Some(v) => Some(
            ThmNumbering::parse(v)
                .ok_or_else(|| anyhow::anyhow!("invalid theorem numbering `{v}`"))?,
        ),
    };
    let bib_style = match opt_str(fields.bib_style) {
        None => None,
        Some(v) => Some(
            BibStyle::parse(v)
                .ok_or_else(|| anyhow::anyhow!("invalid bibliography style `{v}`"))?,
        ),
    };
    let extra_clean = fields.extra_preamble.replace("\r\n", "\n");
    let extra_preamble = if extra_clean.trim().is_empty() {
        None
    } else {
        Some(extra_clean)
    };
    Ok(ManuscriptFormatConfig {
        preset,
        font_size,
        margins,
        eq_numbering,
        thm_numbering,
        bib_style,
        extra_preamble,
    })
}
