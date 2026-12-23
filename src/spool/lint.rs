//! Pure-Rust corpus-hygiene linter and standalone inspector for `.spool` artifacts.
//! Catches rendering regressions (broken accented subscripts, raw TeX prose leaks, code fences
//! inside math, unbalanced `$`, dangling `@self/<id>` links, broken diagram fences) before
//! publishing or mounting a spool.

use super::reader::SpoolReader;
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct LintCategoryReport {
    pub code: String,
    pub count: usize,
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpoolLintReport {
    pub pack_name: String,
    pub version: String,
    pub items_scanned: usize,
    pub total_defects: usize,
    pub categories: Vec<LintCategoryReport>,
    pub scan_flags: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SpoolInspectOptions {
    pub sample: usize,
    pub offset: usize,
    pub kind: Option<String>,
    pub chapter: Option<String>,
    pub target_id: Option<String>,
    pub strategy: String,
    pub seed: u64,
    pub has_diagram: bool,
    pub full: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpoolInspectItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub locator: String,
    pub scope_id: String,
    pub in_degree: usize,
    pub statement_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aliases: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpoolInspectReport {
    pub pack_name: String,
    pub kind: String,
    pub version: String,
    pub total_items: usize,
    pub kinds: Vec<(String, usize)>,
    pub chapters: Vec<(String, usize)>,
    pub duplicate_titles: usize,
    pub empty_statements: usize,
    pub empty_proofs: usize,
    pub items_with_diagrams: usize,
    pub missing_chapter_locator: usize,
    pub scope_symbols: Vec<String>,
    pub sample: Vec<SpoolInspectItem>,
}

fn record_defect(
    map: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    code: &'static str,
    item_id: &str,
    detail: &str,
    max_examples: usize,
) {
    let entry = map.entry(code).or_insert_with(|| (0, Vec::new()));
    entry.0 += 1;
    if entry.1.len() < max_examples {
        entry.1.push(format!("{item_id}: {detail}"));
    }
}

fn strip_and_check_fenced_code(
    src: &str,
    item_id: &str,
    defects: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    max_examples: usize,
) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_buf = String::new();
    for line in src.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if !in_fence {
                in_fence = true;
                fence_lang = rest.trim().to_ascii_lowercase();
                fence_buf.clear();
            } else {
                if matches!(fence_lang.as_str(), "xymatrix" | "tikzcd") {
                    check_diagram_block(&fence_lang, &fence_buf, item_id, defects, max_examples);
                }
                in_fence = false;
                fence_lang.clear();
                fence_buf.clear();
            }
            out.push('\n');
            continue;
        }
        if in_fence {
            fence_buf.push_str(line);
            fence_buf.push('\n');
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if in_fence {
        record_defect(
            defects,
            "unclosed_code_fence",
            item_id,
            "unclosed ``` fenced code block",
            max_examples,
        );
    }
    out
}

fn check_diagram_block(
    lang: &str,
    body: &str,
    item_id: &str,
    defects: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    max_examples: usize,
) {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        record_defect(
            defects,
            "diagram_parse_issue",
            item_id,
            &format!("empty `{lang}` diagram block"),
            max_examples,
        );
        return;
    }
    let has_arrow = trimmed.contains(r"\ar")
        || trimmed.contains(r"\arrow")
        || trimmed.contains("twocell")
        || trimmed.contains(r"\rar")
        || trimmed.contains(r"\dar")
        || trimmed.contains(r"\lar")
        || trimmed.contains(r"\uar")
        || trimmed.contains(r"\drar")
        || trimmed.contains(r"\dlar")
        || trimmed.contains(r"\urar")
        || trimmed.contains(r"\ular");
    if !has_arrow {
        record_defect(
            defects,
            "diagram_parse_issue",
            item_id,
            &format!("`{lang}` block has no recognized arrow commands"),
            max_examples,
        );
    }
}

fn split_prose_and_math(
    src: &str,
    item_id: &str,
    defects: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    max_examples: usize,
) -> (String, Vec<String>, bool) {
    let clean = strip_and_check_fenced_code(src, item_id, defects, max_examples);
    let bytes = clean.as_bytes();
    let n = bytes.len();
    let mut prose = String::with_capacity(n);
    let mut math_spans = Vec::new();
    let mut i = 0usize;
    let mut unbalanced = false;

    while i < n {
        if bytes[i] == b'\\' && i + 1 < n && bytes[i + 1] == b'$' {
            prose.push('$');
            i += 2;
            continue;
        }
        if bytes[i] == b'$' {
            let is_display = i + 1 < n && bytes[i + 1] == b'$';
            let delim_len = if is_display { 2 } else { 1 };
            let start = i + delim_len;
            let mut j = start;
            let mut found = None;
            while j < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    j += 2;
                    continue;
                }
                if is_display {
                    if j + 1 < n && bytes[j] == b'$' && bytes[j + 1] == b'$' {
                        found = Some(j);
                        break;
                    }
                } else if bytes[j] == b'$' {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                math_spans.push(clean[start..end].to_string());
                prose.push(' ');
                i = end + delim_len;
                continue;
            }
            unbalanced = true;
            prose.push_str(&clean[i..]);
            break;
        }
        let ch_len = clean[i..].chars().next().map_or(1, char::len_utf8);
        prose.push_str(&clean[i..i + ch_len]);
        i += ch_len;
    }
    (prose, math_spans, unbalanced)
}

fn check_self_links(
    src: &str,
    item_id: &str,
    all_ids: &BTreeSet<String>,
    defects: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    max_examples: usize,
) {
    let mut pos = 0usize;
    while let Some(rel) = src[pos..].find("[[@self/") {
        let start = pos + rel + 8;
        let rest = &src[start..];
        let Some(end_rel) = rest.find("]]") else {
            record_defect(
                defects,
                "dangling_self_link",
                item_id,
                "unclosed `[[@self/...` link",
                max_examples,
            );
            break;
        };
        let inner = &rest[..end_rel];
        let target = inner.split('|').next().unwrap_or(inner).trim();
        if !all_ids.contains(target) {
            record_defect(
                defects,
                "dangling_self_link",
                item_id,
                &format!("[[@self/{target}]] not found in spool"),
                max_examples,
            );
        }
        pos = start + end_rel + 2;
    }
}

fn check_text_hygiene(
    text: &str,
    item_id: &str,
    all_ids: &BTreeSet<String>,
    defects: &mut BTreeMap<&'static str, (usize, Vec<String>)>,
    max_examples: usize,
) {
    check_self_links(text, item_id, all_ids, defects, max_examples);

    if text.contains("```") {
        let mut idx = 0usize;
        while let Some(open) = text[idx..].find("$$") {
            let s = idx + open + 2;
            let Some(close) = text[s..].find("$$") else {
                break;
            };
            if text[s..s + close].contains("```") {
                record_defect(
                    defects,
                    "code_fence_in_math",
                    item_id,
                    "fenced code block nested inside $$...$$",
                    max_examples,
                );
                break;
            }
            idx = s + close + 2;
        }
    }

    let (prose, math_spans, unbalanced) =
        split_prose_and_math(text, item_id, defects, max_examples);
    if unbalanced {
        record_defect(
            defects,
            "unbalanced_math_delims",
            item_id,
            "unclosed `$` or `$$` math delimiter",
            max_examples,
        );
    }

    for leak in [
        r"\footnote{",
        r"{\it ",
        r"{\bf ",
        r"\emph{",
        r"\textit{",
        r"\textbf{",
        r"\ref{",
        r"\eqref{",
        r"\hyperref[",
        r"\label{",
        r"\cite{",
        r"\begin{itemize}",
        r"\begin{enumerate}",
    ] {
        if prose.contains(leak) {
            record_defect(
                defects,
                "raw_tex_prose_leak",
                item_id,
                &format!("raw `{leak}` leaked into prose"),
                max_examples,
            );
        }
    }

    for leak in [
        "+-- {:",
        "+--{:",
        "\n=--",
        "{:toc}",
        "{: toc}",
        r"\tableofcontents",
        r"\begin{imagefromfile}",
        r"\linebreak",
    ] {
        if prose.contains(leak) {
            record_defect(
                defects,
                "maruku_syntax_leak",
                item_id,
                &format!("raw Maruku/wiki `{}` leaked into prose", leak.trim()),
                max_examples,
            );
        }
    }

    for leak in ["<a href=", "<div ", "<table ", "<img "] {
        if prose.contains(leak) {
            record_defect(
                defects,
                "raw_html_leak",
                item_id,
                &format!("raw HTML `{leak}` leaked into prose"),
                max_examples,
            );
        }
    }

    for span in &math_spans {
        if span.contains(r"\array{") || span.contains(r"\arrayopts{") {
            record_defect(
                defects,
                "itex_array_leak",
                item_id,
                "itex2MML `\\array{...}` leaked into KaTeX math",
                max_examples,
            );
        }
        let mut chars = span.chars().peekable();
        while let Some(ch) = chars.next() {
            if matches!(ch, '_' | '^')
                && let Some(&next) = chars.peek()
                && !next.is_ascii()
                && next.is_alphabetic()
            {
                record_defect(
                    defects,
                    "unbraced_accent_script",
                    item_id,
                    &format!("unbraced non-ASCII script `{ch}{next}` inside math"),
                    max_examples,
                );
                break;
            }
        }
    }
}

/// Run static math, prose, diagram, and link hygiene checks across items and scopes in a `.spool` file.
pub fn lint_spool_file(path: &Path, max_examples: usize) -> Result<SpoolLintReport> {
    let reader = SpoolReader::open(path)?;
    let scan_flags = reader.scan_for_flags()?;
    let rows = reader.list_all_items_for_lint()?;
    let scopes = reader.list_all_scopes_for_lint()?;
    let all_ids: BTreeSet<String> = rows.iter().map(|r| r.id.clone()).collect();
    let mut defects: BTreeMap<&'static str, (usize, Vec<String>)> = BTreeMap::new();

    for (sid, sa) in &scopes {
        if !sa.trim().is_empty() {
            check_text_hygiene(
                sa,
                &format!("scope/{sid}"),
                &all_ids,
                &mut defects,
                max_examples,
            );
        }
    }

    for row in &rows {
        let id = &row.id;
        let title = &row.title;
        let stmt = &row.statement;
        let proof = &row.proof;
        let notes = &row.notes;
        if !title.is_empty() {
            check_text_hygiene(title, id, &all_ids, &mut defects, max_examples);
        }
        if !stmt.is_empty() {
            check_text_hygiene(stmt, id, &all_ids, &mut defects, max_examples);
        }
        if !proof.is_empty() {
            check_text_hygiene(proof, id, &all_ids, &mut defects, max_examples);
        }
        if !notes.is_empty() {
            check_text_hygiene(notes, id, &all_ids, &mut defects, max_examples);
        }
    }

    let mut total_defects = 0usize;
    let categories: Vec<LintCategoryReport> = defects
        .into_iter()
        .map(|(code, (count, examples))| {
            total_defects += count;
            LintCategoryReport {
                code: code.to_string(),
                count,
                examples,
            }
        })
        .collect();

    Ok(SpoolLintReport {
        pack_name: reader.manifest().name.clone(),
        version: reader.manifest().version.clone(),
        items_scanned: rows.len(),
        total_defects,
        categories,
        scan_flags,
    })
}

fn deterministic_hash_u64(seed: u64, key: &str) -> u64 {
    let mut h: u64 = seed ^ 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Inspect an unmounted `.spool` file (stats, duplicate titles, facets, and sampled items).
pub fn inspect_spool_file(path: &Path, opts: &SpoolInspectOptions) -> Result<SpoolInspectReport> {
    let reader = SpoolReader::open(path)?;
    let facets = reader.list_facets()?;
    let stats = reader.compute_inspect_stats()?;
    let scope_symbols = reader.list_all_symbol_stems()?;

    let mut sample = Vec::new();
    if let Some(ref id) = opts.target_id {
        if let Some(item) = reader.get_item_loose(id)? {
            let body = reader.get_body(&item.id).ok().flatten();
            let in_deg = reader.item_in_degree(&item.id).unwrap_or(0);
            sample.push(SpoolInspectItem {
                id: item.id,
                kind: item.kind,
                title: item.title,
                locator: item.locator,
                scope_id: item.scope_id,
                in_degree: in_deg,
                statement_preview: item.statement.chars().take(240).collect(),
                statement: opts.full.then_some(item.statement),
                proof: opts.full.then(|| {
                    body.as_ref()
                        .map(|b| b.proof_or_prose.clone())
                        .unwrap_or_default()
                }),
                notes: opts
                    .full
                    .then(|| body.as_ref().map(|b| b.notes.clone()).unwrap_or_default()),
                aliases: opts.full.then_some(item.aliases_text),
            });
        }
    } else if opts.sample > 0 {
        let mut rows = reader.list_inspect_rows(
            opts.kind.as_deref(),
            opts.chapter.as_deref(),
            opts.has_diagram,
        )?;
        match opts.strategy.to_ascii_lowercase().as_str() {
            "random" => {
                rows.sort_by_key(|r| deterministic_hash_u64(opts.seed, &r.id));
            }
            "stratified" => {
                let mut by_kind: BTreeMap<String, Vec<_>> = BTreeMap::new();
                for r in rows {
                    by_kind.entry(r.kind.clone()).or_default().push(r);
                }
                let mut buckets: Vec<std::collections::VecDeque<_>> = by_kind
                    .into_values()
                    .map(|mut v| {
                        v.sort_by_key(|r| deterministic_hash_u64(opts.seed, &r.id));
                        v.into()
                    })
                    .collect();
                let mut interleaved = Vec::new();
                loop {
                    let mut pushed = false;
                    for b in &mut buckets {
                        if let Some(r) = b.pop_front() {
                            interleaved.push(r);
                            pushed = true;
                        }
                    }
                    if !pushed {
                        break;
                    }
                }
                rows = interleaved;
            }
            _ => {
                // Default "top": highest in_degree first, demoting `situation` when no kind filter is set.
                let has_kind = opts.kind.as_deref().is_some_and(|k| !k.trim().is_empty());
                rows.sort_by(|a, b| {
                    let a_dem = usize::from(!has_kind && a.kind.eq_ignore_ascii_case("situation"));
                    let b_dem = usize::from(!has_kind && b.kind.eq_ignore_ascii_case("situation"));
                    a_dem
                        .cmp(&b_dem)
                        .then_with(|| b.in_degree.cmp(&a.in_degree))
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
        }
        for r in rows.into_iter().skip(opts.offset).take(opts.sample) {
            sample.push(SpoolInspectItem {
                id: r.id,
                kind: r.kind,
                title: r.title,
                locator: r.locator,
                scope_id: r.scope_id,
                in_degree: r.in_degree,
                statement_preview: r.statement.chars().take(240).collect(),
                statement: opts.full.then_some(r.statement),
                proof: opts.full.then_some(r.proof),
                notes: opts.full.then_some(r.notes),
                aliases: opts.full.then_some(r.aliases),
            });
        }
    }

    Ok(SpoolInspectReport {
        pack_name: reader.manifest().name.clone(),
        kind: reader.manifest().kind.clone(),
        version: reader.manifest().version.clone(),
        total_items: stats.total_items,
        kinds: facets.kinds,
        chapters: facets.chapters,
        duplicate_titles: stats.duplicate_titles,
        empty_statements: stats.empty_statements,
        empty_proofs: stats.empty_proofs,
        items_with_diagrams: stats.items_with_diagrams,
        missing_chapter_locator: stats.missing_chapter_locator,
        scope_symbols,
        sample,
    })
}
