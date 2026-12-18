use super::{
    LibraryData, MAX_TRANSCRIPT_BYTES, load_library, safe_join_strict_child,
    validate_library_subpath, validate_library_tex_dir,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SUMMARY_HIDDEN_SOURCES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTier {
    Meta,
    Excerpt,
    Tex,
    Transcript,
    PdfCache,
}

impl SearchTier {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "meta" | "metadata" => Some(Self::Meta),
            "excerpt" | "excerpts" => Some(Self::Excerpt),
            "tex" | "latex" => Some(Self::Tex),
            "transcript" | "transcripts" => Some(Self::Transcript),
            "pdf-cache" | "pdf" | "cache" => Some(Self::PdfCache),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub sources: Vec<String>,
    pub tier: Option<SearchTier>,
    pub per_source: Option<usize>,
    pub offset: usize,
    pub max_hits: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub tier: &'static str,
    pub source_id: String,
    pub location: String,
    pub snippet: String,
    pub excerpt_slug: Option<String>,
}

/// Detailed search report including exact per-source hit totals even when `hits` is truncated at `max_hits`.
#[derive(Debug, Clone, Default, Serialize)]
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
            } else if hidden_parts.len() > MAX_SUMMARY_HIDDEN_SOURCES {
                let extra = hidden_parts.len() - MAX_SUMMARY_HIDDEN_SOURCES;
                let head = &hidden_parts[..MAX_SUMMARY_HIDDEN_SOURCES];
                format!(" ({}; +{extra} more sources)", head.join("; "))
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
                .take(MAX_SUMMARY_HIDDEN_SOURCES)
                .map(|(src_id, total)| format!("{src_id}: {total}"))
                .collect();
            let extra = if self.per_source_counts.len() > MAX_SUMMARY_HIDDEN_SOURCES {
                format!(
                    ", +{} more",
                    self.per_source_counts.len() - MAX_SUMMARY_HIDDEN_SOURCES
                )
            } else {
                String::new()
            };
            let mw = if self.total_matches == 1 {
                "match"
            } else {
                "matches"
            };
            Some(format!(
                "{} {mw} across {} {src_word} ({}{extra})",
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
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn matches_query_terms(haystack: &str, phrase_lower: &str, terms: &[String]) -> bool {
    if contains_ignore_case(haystack, phrase_lower) {
        return true;
    }
    terms.len() > 1 && terms.iter().all(|t| contains_ignore_case(haystack, t))
}

struct SearchState<'a> {
    phrase: String,
    terms: Vec<String>,
    opts: &'a SearchOptions,
    seen_matches: usize,
    report: SearchReport,
}

impl<'a> SearchState<'a> {
    fn allow_source(&self, src_id: &str) -> bool {
        self.opts.sources.is_empty() || self.opts.sources.iter().any(|s| s == src_id)
    }

    fn allow_tier(&self, tier: SearchTier) -> bool {
        self.opts.tier.is_none_or(|want| want == tier)
    }

    fn record(&mut self, src_id: &str, hit_fn: impl FnOnce() -> SearchHit) {
        self.report.total_matches += 1;
        *self
            .report
            .per_source_counts
            .entry(src_id.to_string())
            .or_insert(0) += 1;
        let idx = self.seen_matches;
        self.seen_matches += 1;
        if idx < self.opts.offset || self.report.hits.len() >= self.opts.max_hits {
            return;
        }
        if let Some(cap) = self.opts.per_source {
            let shown = self
                .report
                .shown_per_source
                .get(src_id)
                .copied()
                .unwrap_or(0);
            if shown >= cap {
                return;
            }
        }
        self.report.hits.push(hit_fn());
        *self
            .report
            .shown_per_source
            .entry(src_id.to_string())
            .or_insert(0) += 1;
    }
}

/// Fast deterministic search across (0) source metadata, (1) curated excerpts,
/// (2) unpacked arXiv `.tex`, (3) tracked transcripts, and (4) PDF page caches.
#[cfg(test)]
pub fn search_library(
    root: &Path,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> Vec<SearchHit> {
    search_library_detailed(root, query, source_filter, max_hits).hits
}

#[cfg(test)]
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
    let opts = SearchOptions {
        sources: source_filter
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
        max_hits,
        ..SearchOptions::default()
    };
    search_library_in_data_with_options(root, lib, query, &opts)
}

pub fn search_library_with_options(root: &Path, query: &str, opts: &SearchOptions) -> SearchReport {
    let lib = load_library(root);
    search_library_in_data_with_options(root, &lib, query, opts)
}

pub fn search_library_in_data_with_options(
    root: &Path,
    lib: &LibraryData,
    query: &str,
    opts: &SearchOptions,
) -> SearchReport {
    let phrase = query.trim().to_lowercase();
    if phrase.is_empty() {
        return SearchReport::default();
    }
    let terms: Vec<String> = phrase.split_whitespace().map(str::to_string).collect();
    let lib_dir = root.join("library");
    let mut st = SearchState {
        phrase,
        terms,
        opts,
        seen_matches: 0,
        report: SearchReport::default(),
    };

    // Tier 0: Source bibliographic metadata (`citation`, `doi`, `arxiv_id`, `identifier`, `ref_note`)
    if st.allow_tier(SearchTier::Meta) {
        for (src_id, src) in &lib.index.sources {
            if !st.allow_source(src_id) {
                continue;
            }
            let combined = format!(
                "{} {} {} {} {} {}",
                src_id,
                src.citation,
                src.doi.as_deref().unwrap_or(""),
                src.arxiv_id.as_deref().unwrap_or(""),
                src.identifier.as_deref().unwrap_or(""),
                src.ref_note
            );
            if matches_query_terms(&combined, &st.phrase, &st.terms) {
                let snip: String = src.citation.trim().chars().take(180).collect();
                st.record(src_id, || SearchHit {
                    tier: "meta",
                    source_id: src_id.clone(),
                    location: format!("{} ({})", src_id, src.provenance.label()),
                    snippet: snip,
                    excerpt_slug: None,
                });
            }
        }
    }

    // Tier 1: Curated excerpts (highest fidelity; match title, locator, pages, or body)
    if st.allow_tier(SearchTier::Excerpt) {
        for (src_id, ex_map) in &lib.excerpts {
            if !st.allow_source(src_id) {
                continue;
            }
            for (ex_slug, doc) in ex_map {
                let eff_status = lib.effective_excerpt_status(src_id, ex_slug).prompt_tag();
                let header_hay = format!(
                    "{} {} {}",
                    doc.frontmatter.title,
                    doc.frontmatter.locator.as_deref().unwrap_or(""),
                    doc.frontmatter.pages.as_deref().unwrap_or("")
                );
                let meta_match = matches_query_terms(&header_hay, &st.phrase, &st.terms);
                let mut matched = false;
                for (ln, line) in doc.body.lines().enumerate() {
                    if matches_query_terms(line, &st.phrase, &st.terms) {
                        st.record(src_id, || SearchHit {
                            tier: "excerpt",
                            source_id: src_id.clone(),
                            location: format!(
                                "{src_id}#{ex_slug} — {} (L{}, {})",
                                doc.frontmatter.title,
                                ln + 1,
                                eff_status
                            ),
                            snippet: line.trim().chars().take(180).collect(),
                            excerpt_slug: Some(ex_slug.clone()),
                        });
                        matched = true;
                        break;
                    }
                }
                if !matched && meta_match {
                    let first_non_empty = doc
                        .body
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or(doc.frontmatter.title.trim());
                    st.record(src_id, || SearchHit {
                        tier: "excerpt",
                        source_id: src_id.clone(),
                        location: format!(
                            "{src_id}#{ex_slug} — {} (title, {})",
                            doc.frontmatter.title, eff_status
                        ),
                        snippet: first_non_empty.chars().take(180).collect(),
                        excerpt_slug: Some(ex_slug.clone()),
                    });
                }
            }
        }
    }

    // Tier 2: Unpacked arXiv `.tex` sources (strictly confined under `library/blobs/` or `library/tex/`)
    if st.allow_tier(SearchTier::Tex) {
        for (src_id, src) in &lib.index.sources {
            if !st.allow_source(src_id) {
                continue;
            }
            if let Some(ref td) = src.tex_dir
                && let Ok((tex_root_name, tex_sub)) = validate_library_tex_dir(td)
                && let Ok(dir_path) = safe_join_strict_child(&lib_dir.join(tex_root_name), &tex_sub)
            {
                search_tex_dir(&dir_path, src_id, 0, &mut st);
            }
        }
    }

    // Tier 3: Tracked Markdown/text transcripts (strictly confined under `library/transcripts/`)
    let transcripts_dir = lib_dir.join("transcripts");
    let mut searched_files: BTreeSet<PathBuf> = BTreeSet::new();
    if st.allow_tier(SearchTier::Transcript) {
        for (src_id, src) in &lib.index.sources {
            if !st.allow_source(src_id) {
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
                search_anchored_text(&content, "transcript", src_id, &mut st);
            }
        }
    }

    // Tier 4: Born-digital PDF page caches (strictly confined under `library/cache/`)
    if st.allow_tier(SearchTier::PdfCache) {
        let cache_dir = lib_dir.join("cache");
        for (src_id, src) in &lib.index.sources {
            if !st.allow_source(src_id) {
                continue;
            }
            let default_tc = format!("cache/{src_id}.pages.txt");
            let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
            if let Ok(tc_sub) = validate_library_subpath(tc, "cache")
                && let Ok(p) = safe_join_strict_child(&cache_dir, &tc_sub)
                && !searched_files.contains(&p)
                && let Ok(content) = fs::read_to_string(&p)
            {
                search_anchored_text(&content, "pdf-cache", src_id, &mut st);
            }
        }
    }

    st.report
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

fn search_anchored_text(content: &str, tier: &'static str, src_id: &str, st: &mut SearchState<'_>) {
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
        if matches_query_terms(line, &st.phrase, &st.terms) {
            let loc = if cur_loc == "start" {
                format!("L{}", idx + 1)
            } else {
                cur_loc.clone()
            };
            st.record(src_id, || SearchHit {
                tier,
                source_id: src_id.to_string(),
                location: loc,
                snippet: trimmed.chars().take(180).collect(),
                excerpt_slug: None,
            });
        }
    }
}

fn search_tex_dir(dir: &Path, src_id: &str, depth: usize, st: &mut SearchState<'_>) {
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
            search_tex_dir(&p, src_id, depth + 1, st);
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
                    if matches_query_terms(line, &st.phrase, &st.terms) {
                        st.record(src_id, || SearchHit {
                            tier: "tex",
                            source_id: src_id.to_string(),
                            location: format!("{fname}:L{}", idx + 1),
                            snippet: line.trim().chars().take(180).collect(),
                            excerpt_slug: None,
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn search_tex_dir_for_test(
    dir: &Path,
    src_id: &str,
    q_low: &str,
    max_hits: usize,
    rep: &mut SearchReport,
) {
    let opts = SearchOptions {
        max_hits,
        ..SearchOptions::default()
    };
    let mut st = SearchState {
        phrase: q_low.to_lowercase(),
        terms: q_low
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        opts: &opts,
        seen_matches: 0,
        report: SearchReport::default(),
    };
    search_tex_dir(dir, src_id, 0, &mut st);
    *rep = st.report;
}
