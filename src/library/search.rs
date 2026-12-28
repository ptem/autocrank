use super::{
    LibraryData, MAX_TRANSCRIPT_BYTES, load_library, validate_library_subpath,
    validate_library_tex_dir,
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
    Body,
}

impl SearchTier {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "meta" | "metadata" => Some(Self::Meta),
            "excerpt" | "excerpts" => Some(Self::Excerpt),
            "tex" | "latex" => Some(Self::Tex),
            "transcript" | "transcripts" => Some(Self::Transcript),
            "pdf-cache" | "pdf" | "cache" => Some(Self::PdfCache),
            "body" => Some(Self::Body),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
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

/// Normalize Unicode Greek letters, sub/superscripts, common math operators, and TeX braces/
/// backslashes into compact lowercase ASCII so `λ₁` and `\lambda_1` match each other.
pub fn normalize_math_search(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    normalize_math_search_into(s, &mut out);
    out
}

fn normalize_math_search_into(s: &str, out: &mut String) {
    out.clear();
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut prev_space = true;
    while i < n {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            match b {
                b'\\' | b'{' | b'}' | b'_' | b'^' | b'$' => {}
                b'A'..=b'Z' => {
                    out.push((b + 32) as char);
                    prev_space = false;
                }
                b'a'..=b'z' | b'0'..=b'9' => {
                    out.push(b as char);
                    prev_space = false;
                }
                _ => {
                    if !prev_space {
                        out.push(' ');
                        prev_space = true;
                    }
                }
            }
            continue;
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
        let mapped: Option<&str> = match ch {
            'α' | 'Α' => Some("alpha"),
            'β' | 'Β' => Some("beta"),
            'γ' | 'Γ' => Some("gamma"),
            'δ' | 'Δ' => Some("delta"),
            'ε' | 'ϵ' | 'Ε' => Some("epsilon"),
            'ζ' | 'Ζ' => Some("zeta"),
            'η' | 'Η' => Some("eta"),
            'θ' | 'ϑ' | 'Θ' => Some("theta"),
            'ι' | 'Ι' => Some("iota"),
            'κ' | 'Κ' => Some("kappa"),
            'λ' | 'Λ' => Some("lambda"),
            'μ' | 'Μ' => Some("mu"),
            'ν' | 'Ν' => Some("nu"),
            'ξ' | 'Ξ' => Some("xi"),
            'π' | 'Π' => Some("pi"),
            'ρ' | 'ϱ' | 'Ρ' => Some("rho"),
            'σ' | 'ς' | 'Σ' => Some("sigma"),
            'τ' | 'Τ' => Some("tau"),
            'υ' | 'Υ' => Some("upsilon"),
            'φ' | 'ϕ' | 'Φ' => Some("phi"),
            'χ' | 'Χ' => Some("chi"),
            'ψ' | 'Ψ' => Some("psi"),
            'ω' | 'Ω' => Some("omega"),
            '₀' | '⁰' => Some("0"),
            '₁' | '¹' => Some("1"),
            '₂' | '²' => Some("2"),
            '₃' | '³' => Some("3"),
            '₄' | '⁴' => Some("4"),
            '₅' | '⁵' => Some("5"),
            '₆' | '⁶' => Some("6"),
            '₇' | '⁷' => Some("7"),
            '₈' | '⁸' => Some("8"),
            '₉' | '⁹' => Some("9"),
            '≤' => Some("le"),
            '≥' => Some("ge"),
            '≠' => Some("ne"),
            '∈' => Some("in"),
            '∉' => Some("notin"),
            '⊂' | '⊆' => Some("subset"),
            '→' | '⟶' => Some("to"),
            '↦' => Some("mapsto"),
            '⊗' => Some("otimes"),
            '⊕' => Some("oplus"),
            '∞' => Some("infty"),
            '∀' => Some("forall"),
            '∃' => Some("exists"),
            '∂' => Some("partial"),
            '∇' => Some("nabla"),
            '×' => Some("times"),
            '·' => Some("cdot"),
            'ℝ' => Some("r"),
            'ℂ' => Some("c"),
            'ℤ' => Some("z"),
            'ℚ' => Some("q"),
            'ℕ' => Some("n"),
            '𝔽' => Some("f"),
            _ => None,
        };
        if let Some(tok) = mapped {
            out.push_str(tok);
            prev_space = false;
            continue;
        }
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_upper = first.to_ascii_uppercase();
        let last_start = hb.len() - nb.len();
        let mut i = 0usize;
        while i <= last_start {
            let b = hb[i];
            if (b == first || b == first_upper) && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            i += 1;
        }
        false
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Pick the rarest lowercase ASCII alphanumeric byte from an ASCII query's normalized terms.
/// For any ASCII haystack line, `normalize_math_search` never invents new ASCII letters/digits,
/// so if this byte is absent (case-insensitively) from an ASCII line, neither raw nor normalized
/// search can match.
fn pick_rare_ascii_alnum(phrase: &str, norm_terms: &[String]) -> Option<u8> {
    if !phrase.is_ascii() {
        return None;
    }
    // English/math letter rarity rank (lower = rarer)
    let rank = |b: u8| -> u8 {
        match b {
            b'z' => 0,
            b'q' => 1,
            b'x' => 2,
            b'j' => 3,
            b'k' => 4,
            b'v' => 5,
            b'w' => 6,
            b'y' => 7,
            b'b' => 8,
            b'g' => 9,
            b'f' => 10,
            b'p' => 11,
            b'0'..=b'9' => 12,
            b'm' => 13,
            b'u' => 14,
            b'c' => 15,
            b'd' => 16,
            b'l' => 17,
            b'h' => 18,
            b'r' => 19,
            b's' => 20,
            b'n' => 21,
            b'i' => 22,
            b'o' => 23,
            b'a' => 24,
            b't' => 25,
            b'e' => 26,
            _ => 255,
        }
    };
    norm_terms
        .iter()
        .flat_map(|t| t.bytes())
        .filter(|b| b.is_ascii_alphanumeric())
        .min_by_key(|&b| rank(b))
}

#[inline]
fn ascii_contains_byte_ci(bytes: &[u8], lower_b: u8) -> bool {
    if lower_b.is_ascii_lowercase() {
        bytes.iter().any(|&b| (b | 0x20) == lower_b)
    } else {
        bytes.contains(&lower_b)
    }
}

fn matches_query_terms(haystack: &str, st: &mut SearchState<'_>) -> bool {
    if let Some(rare) = st.rare_ascii_byte
        && haystack.is_ascii()
        && !ascii_contains_byte_ci(haystack.as_bytes(), rare)
    {
        return false;
    }
    if contains_ignore_case(haystack, &st.phrase) {
        return true;
    }
    if st.terms.len() > 1 && st.terms.iter().all(|t| contains_ignore_case(haystack, t)) {
        return true;
    }
    if !st.norm_phrase.is_empty() {
        normalize_math_search_into(haystack, &mut st.norm_scratch);
        if st.norm_scratch.contains(st.norm_phrase.as_str()) {
            return true;
        }
        if st.norm_terms.len() > 1
            && st
                .norm_terms
                .iter()
                .all(|t| st.norm_scratch.contains(t.as_str()))
        {
            return true;
        }
    }
    false
}

struct SearchState<'a> {
    phrase: String,
    terms: Vec<String>,
    norm_phrase: String,
    norm_terms: Vec<String>,
    rare_ascii_byte: Option<u8>,
    norm_scratch: String,
    opts: &'a SearchOptions,
    seen_matches: usize,
    report: SearchReport,
}

impl<'a> SearchState<'a> {
    fn allow_source(&self, src_id: &str) -> bool {
        self.opts.sources.is_empty() || self.opts.sources.iter().any(|s| s == src_id)
    }

    fn allow_tier(&self, tier: SearchTier) -> bool {
        match self.opts.tier {
            None => true,
            Some(SearchTier::Body) => matches!(
                tier,
                SearchTier::Tex | SearchTier::Transcript | SearchTier::PdfCache
            ),
            Some(want) => want == tier,
        }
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

#[cfg(test)]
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
    let norm_phrase = normalize_math_search(&phrase);
    let norm_terms: Vec<String> = norm_phrase
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut st = SearchState {
        rare_ascii_byte: pick_rare_ascii_alnum(&phrase, &norm_terms),
        norm_scratch: String::with_capacity(256),
        phrase,
        terms,
        norm_phrase,
        norm_terms,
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
            if matches_query_terms(&combined, &mut st) {
                let snip: String = src.citation.trim().chars().take(180).collect();
                st.record(src_id, || SearchHit {
                    tier: "meta",
                    source_id: src_id.clone(),
                    location: format!("{} ({})", src_id, src.provenance.label()),
                    page: None,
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
                let meta_match = matches_query_terms(&header_hay, &mut st);
                let mut matched = false;
                for (ln, line) in doc.body.lines().enumerate() {
                    if matches_query_terms(line, &mut st) {
                        st.record(src_id, || SearchHit {
                            tier: "excerpt",
                            source_id: src_id.clone(),
                            location: format!(
                                "{src_id}#{ex_slug} — {} (L{}, {})",
                                doc.frontmatter.title,
                                ln + 1,
                                eff_status
                            ),
                            page: None,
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
                        page: None,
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
                && let Ok(dir_path) = crate::fsutil::safe_join_strict_child_anchored(
                    root,
                    &format!("library/{tex_root_name}"),
                    &tex_sub,
                )
            {
                search_tex_dir(&dir_path, src_id, 0, &mut st);
            }
        }
    }

    // Tier 3: Tracked Markdown/text transcripts (strictly confined under `library/transcripts/`)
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
            let Ok(p) = crate::fsutil::safe_join_strict_child_anchored(
                root,
                "library/transcripts",
                &tr_sub,
            ) else {
                continue;
            };
            if let Ok(bytes) =
                crate::fsutil::read_regular_file_bounded(&p, MAX_TRANSCRIPT_BYTES as u64)
                && let Ok(content) = String::from_utf8(bytes)
            {
                searched_files.insert(p);
                search_anchored_text(&content, "transcript", src_id, &mut st);
            }
        }
    }

    // Tier 4: Born-digital PDF page caches (strictly confined under `library/cache/`)
    if st.allow_tier(SearchTier::PdfCache) {
        const MAX_PDF_CACHE_BYTES: u64 = 16 * 1024 * 1024;
        for (src_id, src) in &lib.index.sources {
            if !st.allow_source(src_id) {
                continue;
            }
            let default_tc = format!("cache/{src_id}.pages.txt");
            let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
            if let Ok(tc_sub) = validate_library_subpath(tc, "cache")
                && let Ok(p) =
                    crate::fsutil::safe_join_strict_child_anchored(root, "library/cache", &tc_sub)
                && !searched_files.contains(&p)
                && let Ok(bytes) = crate::fsutil::read_regular_file_bounded(&p, MAX_PDF_CACHE_BYTES)
                && let Ok(content) = String::from_utf8(bytes)
            {
                search_anchored_text(&content, "pdf-cache", src_id, &mut st);
            }
        }
    }

    st.report
}

fn parse_explicit_anchor(trimmed: &str) -> Option<String> {
    if !trimmed.starts_with("=== ") {
        return None;
    }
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
    let mut fence = crate::fsutil::FenceState::default();
    let is_transcript = tier == "transcript";
    let ascii_rare = content.is_ascii().then_some(()).and(st.rare_ascii_byte);
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let in_fence = is_transcript && fence.step(line);
        if !in_fence {
            if let Some(anchor) = parse_explicit_anchor(trimmed) {
                cur_loc = anchor;
                continue;
            }
            if is_transcript && trimmed.starts_with('#') {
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
        if let Some(rare) = ascii_rare
            && !ascii_contains_byte_ci(line.as_bytes(), rare)
        {
            continue;
        }
        if matches_query_terms(line, st) {
            let loc = if cur_loc == "start" {
                format!("L{}", idx + 1)
            } else {
                cur_loc.clone()
            };
            let page = loc
                .strip_prefix("page ")
                .and_then(|s| s.split_whitespace().next())
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|&p| p >= 1);
            st.record(src_id, || SearchHit {
                tier,
                source_id: src_id.to_string(),
                location: loc,
                page,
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
                let ascii_rare = txt.is_ascii().then_some(()).and(st.rare_ascii_byte);
                for (idx, line) in txt.lines().enumerate() {
                    if let Some(rare) = ascii_rare
                        && !ascii_contains_byte_ci(line.as_bytes(), rare)
                    {
                        continue;
                    }
                    if matches_query_terms(line, st) {
                        st.record(src_id, || SearchHit {
                            tier: "tex",
                            source_id: src_id.to_string(),
                            location: format!("{fname}:L{}", idx + 1),
                            page: None,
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
    let phrase = q_low.to_lowercase();
    let terms = phrase.split_whitespace().map(str::to_string).collect();
    let norm_phrase = normalize_math_search(q_low);
    let norm_terms: Vec<String> = norm_phrase
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut st = SearchState {
        rare_ascii_byte: pick_rare_ascii_alnum(&phrase, &norm_terms),
        norm_scratch: String::with_capacity(256),
        phrase,
        terms,
        norm_phrase,
        norm_terms,
        opts: &opts,
        seen_matches: 0,
        report: SearchReport::default(),
    };
    search_tex_dir(dir, src_id, 0, &mut st);
    *rep = st.report;
}
