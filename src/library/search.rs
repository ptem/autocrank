use super::{
    LibraryData, MAX_TRANSCRIPT_BYTES, load_library, safe_join_strict_child,
    validate_library_subpath, validate_library_tex_dir,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub tier: &'static str,
    pub source_id: String,
    pub location: String,
    pub snippet: String,
    pub excerpt_slug: Option<String>,
}

/// Detailed search report including exact per-source hit totals even when `hits` is truncated at `max_hits`.
#[derive(Debug, Clone, Default)]
pub struct SearchReport {
    pub hits: Vec<SearchHit>,
    pub total_matches: usize,
    pub per_source_counts: BTreeMap<String, usize>,
    pub shown_per_source: BTreeMap<String, usize>,
}

impl SearchReport {
    /// Format a compact human-readable match summary with per-source counts and truncation notice.
    pub fn format_summary(&self) -> Option<String> {
        if self.total_matches == 0 {
            return None;
        }
        let src_count = self.per_source_counts.len();
        let src_word = if src_count == 1 { "source" } else { "sources" };
        if self.hits.len() < self.total_matches {
            let mut hidden_parts = Vec::new();
            for (src_id, &total) in &self.per_source_counts {
                let shown = self.shown_per_source.get(src_id).copied().unwrap_or(0);
                let hidden = total.saturating_sub(shown);
                if hidden == 0 {
                    continue;
                }
                if shown > 0 {
                    hidden_parts.push(format!("+{hidden} more in {src_id}"));
                } else {
                    let mw = if total == 1 { "match" } else { "matches" };
                    hidden_parts.push(format!("{total} {mw} in {src_id} (not shown)"));
                }
            }
            let detail = if hidden_parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", hidden_parts.join("; "))
            };
            Some(format!(
                "Showing {} of {} matches across {} {}{detail}",
                self.hits.len(),
                self.total_matches,
                src_count,
                src_word,
            ))
        } else {
            let parts: Vec<String> = self
                .per_source_counts
                .iter()
                .map(|(src_id, total)| format!("{src_id}: {total}"))
                .collect();
            let mw = if self.total_matches == 1 {
                "match"
            } else {
                "matches"
            };
            Some(format!(
                "{} {mw} across {} {src_word} ({})",
                self.total_matches,
                src_count,
                parts.join(", ")
            ))
        }
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_ascii_lowercase().contains(needle_lower)
    }
}

/// Fast deterministic search across (1) curated excerpts, (2) unpacked arXiv `.tex`,
/// and (3) page-indexed PDF text caches. Zero embeddings, exact matches first.
#[cfg(test)]
pub fn search_library(
    root: &Path,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> Vec<SearchHit> {
    search_library_detailed(root, query, source_filter, max_hits).hits
}

pub fn search_library_detailed(
    root: &Path,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> SearchReport {
    let lib = load_library(root);
    search_library_in_data(root, &lib, query, source_filter, max_hits)
}

pub fn search_library_in_data(
    root: &Path,
    lib: &LibraryData,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> SearchReport {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return SearchReport::default();
    }
    let lib_dir = root.join("library");
    let mut report = SearchReport::default();

    let record_hit = |report: &mut SearchReport, hit_fn: &dyn Fn() -> SearchHit, src_id: &str| {
        report.total_matches += 1;
        *report
            .per_source_counts
            .entry(src_id.to_string())
            .or_insert(0) += 1;
        if report.hits.len() < max_hits {
            report.hits.push(hit_fn());
            *report
                .shown_per_source
                .entry(src_id.to_string())
                .or_insert(0) += 1;
        }
    };

    // Tier 1: Curated excerpts (highest fidelity; match title even when body is empty)
    for (src_id, ex_map) in &lib.excerpts {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        for (ex_slug, doc) in ex_map {
            let title_match = contains_ignore_case(&doc.frontmatter.title, &q);
            let mut matched = false;
            for (ln, line) in doc.body.lines().enumerate() {
                if title_match || contains_ignore_case(line, &q) {
                    record_hit(
                        &mut report,
                        &|| SearchHit {
                            tier: "excerpt",
                            source_id: src_id.clone(),
                            location: format!(
                                "{} (L{}, {})",
                                doc.frontmatter.title,
                                ln + 1,
                                doc.frontmatter.status.label()
                            ),
                            snippet: line.trim().chars().take(180).collect(),
                            excerpt_slug: Some(ex_slug.clone()),
                        },
                        src_id,
                    );
                    matched = true;
                    break;
                }
            }
            if !matched && title_match {
                record_hit(
                    &mut report,
                    &|| SearchHit {
                        tier: "excerpt",
                        source_id: src_id.clone(),
                        location: format!(
                            "{} (title, {})",
                            doc.frontmatter.title,
                            doc.frontmatter.status.label()
                        ),
                        snippet: doc.frontmatter.title.trim().chars().take(180).collect(),
                        excerpt_slug: Some(ex_slug.clone()),
                    },
                    src_id,
                );
            }
        }
    }

    // Tier 2: Unpacked arXiv `.tex` sources (strictly confined under `library/blobs/` or `library/tex/`)
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        if let Some(ref td) = src.tex_dir
            && let Ok((tex_root_name, tex_sub)) = validate_library_tex_dir(td)
            && let Ok(dir_path) = safe_join_strict_child(&lib_dir.join(tex_root_name), &tex_sub)
        {
            search_tex_dir(&dir_path, src_id, &q, max_hits, 0, &mut report);
        }
    }

    // Tier 3: Tracked Markdown/text transcripts under `library/transcripts/`
    let transcripts_dir = lib_dir.join("transcripts");
    let mut searched_files: BTreeSet<PathBuf> = BTreeSet::new();
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        let default_tr = format!("transcripts/{src_id}.md");
        let rel = src.transcript.as_deref().unwrap_or(&default_tr);
        let Ok(tr_sub) = validate_library_subpath(rel, "transcripts") else {
            continue;
        };
        let Ok(p) = safe_join_strict_child(&transcripts_dir, &tr_sub) else {
            continue;
        };
        if !p.is_file() {
            continue;
        }
        if fs::metadata(&p).is_ok_and(|m| m.len() as usize > MAX_TRANSCRIPT_BYTES) {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&p) {
            searched_files.insert(p);
            search_anchored_text(&content, "transcript", src_id, &q, max_hits, &mut report);
        }
    }

    // Tier 4: Born-digital PDF page caches (strictly confined under `library/cache/`)
    let cache_dir = lib_dir.join("cache");
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        let default_tc = format!("cache/{src_id}.pages.txt");
        let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
        if let Ok(tc_sub) = validate_library_subpath(tc, "cache")
            && let Ok(p) = safe_join_strict_child(&cache_dir, &tc_sub)
            && !searched_files.contains(&p)
            && let Ok(content) = fs::read_to_string(&p)
        {
            search_anchored_text(&content, "pdf-cache", src_id, &q, max_hits, &mut report);
        }
    }

    report
}

fn parse_explicit_anchor(trimmed: &str) -> Option<String> {
    for (prefix, label) in [
        ("=== PAGE ", "page"),
        ("=== SLIDE ", "slide"),
        ("=== TIME ", "time"),
        ("=== SECTION ", "section"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let val = rest.trim_end_matches(" ===").trim();
            if !val.is_empty() {
                return Some(format!("{label} {val}"));
            }
        }
    }
    None
}

fn search_anchored_text(
    content: &str,
    tier: &'static str,
    src_id: &str,
    q_lower: &str,
    max_hits: usize,
    report: &mut SearchReport,
) {
    let mut cur_loc = if tier == "pdf-cache" {
        "page 1".to_string()
    } else {
        "start".to_string()
    };
    let mut fence = crate::workspace::FenceState::default();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if !fence.step(line) {
            if let Some(anchor) = parse_explicit_anchor(trimmed) {
                cur_loc = anchor;
                continue;
            }
            if tier == "transcript" && trimmed.starts_with('#') {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                if (1..=3).contains(&hashes)
                    && let Some(rest) = trimmed[hashes..].strip_prefix(' ')
                {
                    let h = rest.trim();
                    if !h.is_empty() {
                        cur_loc = h.chars().take(48).collect();
                    }
                }
            }
        }
        if contains_ignore_case(line, q_lower) {
            report.total_matches += 1;
            *report
                .per_source_counts
                .entry(src_id.to_string())
                .or_insert(0) += 1;
            if report.hits.len() < max_hits {
                let loc = if cur_loc == "start" {
                    format!("L{}", idx + 1)
                } else {
                    cur_loc.clone()
                };
                report.hits.push(SearchHit {
                    tier,
                    source_id: src_id.to_string(),
                    location: loc,
                    snippet: trimmed.chars().take(180).collect(),
                    excerpt_slug: None,
                });
                *report
                    .shown_per_source
                    .entry(src_id.to_string())
                    .or_insert(0) += 1;
            }
        }
    }
}

pub(super) fn search_tex_dir(
    dir: &Path,
    src_id: &str,
    q_lower: &str,
    max_hits: usize,
    depth: usize,
    report: &mut SearchReport,
) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut kids: Vec<(PathBuf, fs::FileType)> = entries
        .filter_map(|x| {
            let e = x.ok()?;
            let ft = e.file_type().ok()?;
            if ft.is_symlink() {
                return None;
            }
            Some((e.path(), ft))
        })
        .collect();
    kids.sort_by(|a, b| a.0.cmp(&b.0));
    for (p, ft) in kids {
        if ft.is_dir() {
            search_tex_dir(&p, src_id, q_lower, max_hits, depth + 1, report);
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
        {
            let fname = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if let Ok(txt) = fs::read_to_string(&p) {
                for (idx, line) in txt.lines().enumerate() {
                    if contains_ignore_case(line, q_lower) {
                        report.total_matches += 1;
                        *report
                            .per_source_counts
                            .entry(src_id.to_string())
                            .or_insert(0) += 1;
                        if report.hits.len() < max_hits {
                            report.hits.push(SearchHit {
                                tier: "tex",
                                source_id: src_id.to_string(),
                                location: format!("{fname}:L{}", idx + 1),
                                snippet: line.trim().chars().take(180).collect(),
                                excerpt_slug: None,
                            });
                            *report
                                .shown_per_source
                                .entry(src_id.to_string())
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }
}
