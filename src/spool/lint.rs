//! Pure-Rust corpus-hygiene linter and standalone inspector for `.spool` artifacts.
//! Catches rendering regressions (broken accented subscripts, raw TeX prose leaks, code fences
//! inside math, unbalanced `$`, dangling `@self/<id>` links) before publishing or mounting a spool.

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

#[derive(Debug, Clone, Serialize)]
pub struct SpoolInspectItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub locator: String,
    pub in_degree: usize,
    pub statement_preview: String,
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

fn strip_fenced_code(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_fence = false;
    for line in src.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push('\n');
            continue;
        }
        if !in_fence {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn split_prose_and_math(src: &str) -> (String, Vec<String>, bool) {
    let clean = strip_fenced_code(src);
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

    // Check raw fence inside $$...$$ BEFORE stripping fences.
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

    let (prose, math_spans, unbalanced) = split_prose_and_math(text);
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
        r"\ref{",
        r"\eqref{",
        r"\hyperref[",
        r"\label{",
    ] {
        if prose.contains(leak) {
            record_defect(
                defects,
                "raw_tex_prose_leak",
                item_id,
                &format!("raw `{leak}` leaked into prose"),
                max_examples,
            );
            break;
        }
    }

    for span in &math_spans {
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

/// Run static math/prose/link hygiene checks across every item in a `.spool` file.
pub fn lint_spool_file(path: &Path, max_examples: usize) -> Result<SpoolLintReport> {
    let reader = SpoolReader::open(path)?;
    let scan_flags = reader.scan_for_flags()?;
    let rows = reader.list_all_items_for_lint()?;
    let all_ids: BTreeSet<String> = rows.iter().map(|(id, _, _)| id.clone()).collect();
    let mut defects: BTreeMap<&'static str, (usize, Vec<String>)> = BTreeMap::new();

    for (id, stmt, proof) in &rows {
        if !stmt.is_empty() {
            check_text_hygiene(stmt, id, &all_ids, &mut defects, max_examples);
        }
        if !proof.is_empty() {
            check_text_hygiene(proof, id, &all_ids, &mut defects, max_examples);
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

/// Inspect an unmounted `.spool` file (stats, duplicate titles, facets, and sample items).
pub fn inspect_spool_file(
    path: &Path,
    sample_n: usize,
    kind_filter: Option<&str>,
    target_id: Option<&str>,
) -> Result<SpoolInspectReport> {
    let reader = SpoolReader::open(path)?;
    let facets = reader.list_facets()?;
    let (total_items, duplicate_titles, empty_statements) = reader.compute_inspect_stats()?;

    let mut sample = Vec::new();
    if let Some(id) = target_id {
        if let Some(item) = reader.get_item_loose(id)? {
            let in_deg = reader.item_in_degree(&item.id).unwrap_or(0);
            sample.push(SpoolInspectItem {
                id: item.id,
                kind: item.kind,
                title: item.title,
                locator: item.locator,
                in_degree: in_deg,
                statement_preview: item.statement.chars().take(240).collect(),
            });
        }
    } else if sample_n > 0 {
        let filters = super::schema::SpoolSearchFilters {
            kind: kind_filter.map(str::to_string),
            chapter: None,
        };
        let page =
            reader.search_fts_filtered(&reader.manifest().name, "", &filters, 0, sample_n)?;
        for h in page.hits {
            sample.push(SpoolInspectItem {
                id: h.id,
                kind: h.kind,
                title: h.title,
                locator: h.locator,
                in_degree: h.in_degree,
                statement_preview: h.snippet,
            });
        }
    }

    Ok(SpoolInspectReport {
        pack_name: reader.manifest().name.clone(),
        kind: reader.manifest().kind.clone(),
        version: reader.manifest().version.clone(),
        total_items,
        kinds: facets.kinds,
        chapters: facets.chapters,
        duplicate_titles,
        empty_statements,
        sample,
    })
}
