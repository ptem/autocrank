use crate::bibtex::{clean_tex_text, extract_author_names, format_authors, parse_bibtex};
use crate::model::{ExcerptDoc, LibrarySource};
use std::collections::BTreeMap;

/// Parsed bibliographic display metadata for a library source.
#[derive(Debug, Clone)]
pub struct ParsedSourceMeta {
    pub title: String,
    pub authors: String,
    pub year: String,
    pub cite_key: String,
    pub surnames: Vec<String>,
}

/// One scoped notation mapping entry parsed for a specific source.
#[derive(Debug, Clone)]
pub struct ScopedNotationMatch {
    pub expr: String,
    pub where_label: String,
    /// Original trimmed clause verbatim from `source_notation` (preserves human phrasing).
    pub raw_clause: String,
    pub diverges: bool,
    pub applies_specifically: bool,
}

/// Build display/matching metadata from a bare citation string (used for thread-local `sources.toml`
/// entries that do not live in `library/index.toml`).
pub fn parse_citation_meta_fallback(sid: &str, citation: &str) -> ParsedSourceMeta {
    let stub = LibrarySource {
        citation: citation.to_string(),
        provenance: crate::model::SourceProvenance::ExternalRef,
        kind: None,
        arxiv_id: None,
        doi: None,
        url: None,
        pdf_url: None,
        identifier: None,
        bibtex: None,
        ref_note: String::new(),
        pdf_blob: None,
        tex_dir: None,
        text_cache: None,
        transcript: None,
        sha256: None,
        scan_flags: Vec::new(),
        standing_assumptions: None,
        defaults: std::collections::BTreeMap::new(),
    };
    parse_source_meta(sid, &stub)
}

/// Parse cleaned display title, formatted authors, publication year, cite key, and author surnames
/// from BibTeX (when present) or the fallback citation string.
pub fn parse_source_meta(sid: &str, src: &LibrarySource) -> ParsedSourceMeta {
    let citation = src.citation.trim();
    let mut title = citation.to_string();
    let mut authors = String::new();
    let mut year = String::new();
    let mut cite_key = sid.to_string();
    let mut surnames: Vec<String> = Vec::new();

    if let Some(ref raw) = src.bibtex
        && let Ok(entries) = parse_bibtex(raw)
        && let Some(entry) = entries.first()
    {
        if !entry.cite_key.trim().is_empty() {
            cite_key = entry.cite_key.trim().to_string();
        }
        if let Some(t) = entry
            .fields
            .get("title")
            .map(|s| clean_tex_text(s.trim()))
            .filter(|s| !s.is_empty())
        {
            title = t;
        }
        if let Some(a_raw) = entry
            .fields
            .get("author")
            .or_else(|| entry.fields.get("editor"))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let formatted = format_authors(a_raw);
            if !formatted.is_empty() {
                authors = formatted;
            }
            for person in extract_author_names(a_raw) {
                if let Some(sn) = extract_surname_from_person(&person) {
                    surnames.push(sn);
                }
            }
        }
        if let Some(y) = entry
            .fields
            .get("year")
            .map(|s| clean_tex_text(s.trim()))
            .and_then(|s| extract_publication_year(&s))
        {
            year = y;
        }
    }

    if year.is_empty() {
        year = extract_publication_year(citation).unwrap_or_default();
    }

    if authors.is_empty()
        && let Some((parsed_authors, parsed_title, parsed_surnames)) =
            split_citation_authors_and_title(citation, &year)
    {
        authors = parsed_authors;
        if title == citation {
            title = parsed_title;
        }
        if surnames.is_empty() {
            surnames = parsed_surnames;
        }
    }

    // Strip redundant trailing `(https://...)` from display title when the source already carries a URL.
    if src.safe_web_url().is_some() {
        title = strip_trailing_paren_url(&title);
    }

    ParsedSourceMeta {
        title,
        authors,
        year,
        cite_key,
        surnames,
    }
}

/// Extract a publication year (`1800..=2099`), ignoring digits inside `arXiv:YYMM.NNNNN`,
/// DOIs, ISBNs, and URLs, and preferring parenthesized `(YYYY)` dates.
pub fn extract_publication_year(raw: &str) -> Option<String> {
    let scrubbed = scrub_non_year_identifiers(raw);
    let bytes = scrubbed.as_bytes();

    // Pass 1: prefer parenthesized `(YYYY)` (e.g. `arXiv:1812.11256v1 (2018)` -> `2018`).
    let mut paren_year: Option<String> = None;
    for i in 0..bytes.len().saturating_sub(5) {
        if bytes[i] == b'('
            && bytes[i + 5] == b')'
            && bytes[i + 1..i + 5].iter().all(u8::is_ascii_digit)
            && is_plausible_year(&scrubbed[i + 1..i + 5])
        {
            paren_year = Some(scrubbed[i + 1..i + 5].to_string());
        }
    }
    if paren_year.is_some() {
        return paren_year;
    }

    // Pass 2: comma/space-bounded 4-digit year inside `(..., 2024)` or standalone.
    for i in 0..bytes.len().saturating_sub(3) {
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let next_ok = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric();
        if prev_ok
            && next_ok
            && bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && is_plausible_year(&scrubbed[i..i + 4])
        {
            return Some(scrubbed[i..i + 4].to_string());
        }
    }
    None
}

fn is_plausible_year(four_digits: &str) -> bool {
    four_digits
        .parse::<u32>()
        .is_ok_and(|y| (1800..=2099).contains(&y))
}

fn scrub_non_year_identifiers(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let mut keep = vec![true; raw.len()];
    for marker in ["arxiv:", "arxiv ", "doi:", "http://", "https://", "isbn "] {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(marker) {
            let start = search_from + rel;
            let mut end = start + marker.len();
            let bytes = raw.as_bytes();
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b')' | b']' | b',' | b';')
            {
                end += 1;
            }
            for flag in &mut keep[start..end] {
                *flag = false;
            }
            search_from = end;
        }
    }
    let mut out = String::with_capacity(raw.len());
    for (idx, ch) in raw.char_indices() {
        if keep[idx] {
            out.push(ch);
        } else {
            out.push(' ');
        }
    }
    out
}

/// Split comma-delimited citations such as
/// `"C. Brennan, A. Knopfmacher, and S. Wagner, The distribution of ascents..., (2008)"`
/// or `"Bourgain & Gamburd (2008), Uniform expansion bounds..."`
/// into `(authors, title, surnames)`.
fn split_citation_authors_and_title(
    citation: &str,
    year: &str,
) -> Option<(String, String, Vec<String>)> {
    let comma_positions = top_level_comma_positions(citation);
    if comma_positions.is_empty() {
        return None;
    }

    // Collect top-level comma-delimited segments as `(start, end, trimmed_str)`.
    let mut segs: Vec<(usize, usize, &str)> = Vec::with_capacity(comma_positions.len() + 1);
    let mut prev = 0usize;
    for pos in &comma_positions {
        segs.push((prev, *pos, citation[prev..*pos].trim()));
        prev = *pos + 1;
    }
    segs.push((prev, citation.len(), citation[prev..].trim()));

    if segs.len() < 2 {
        return None;
    }

    // Determine how many leading comma segments belong to the author list.
    let mut author_seg_count = 0usize;
    let first = segs[0].2;
    if !first.is_empty() && first.len() <= 72 && looks_like_author_clause(first, year) {
        author_seg_count = 1;
        // Consume additional author segments (e.g. `C. Brennan, A. Knopfmacher, and S. Wagner, Title...`)
        for &(_, _, seg) in segs.iter().skip(1).take(segs.len().saturating_sub(2)) {
            if seg.is_empty() || seg.len() > 56 {
                break;
            }
            let lower = seg.to_ascii_lowercase();
            if lower == "et al." || lower == "et al" {
                author_seg_count += 1;
                break;
            }
            let starts_conj = lower.starts_with("and ") || seg.starts_with("& ");
            if starts_conj {
                let name_part = seg
                    .strip_prefix("and ")
                    .or_else(|| seg.strip_prefix("And "))
                    .or_else(|| seg.strip_prefix("& "))
                    .unwrap_or(seg)
                    .trim();
                if looks_like_person_name(name_part, year) {
                    author_seg_count += 1;
                }
                break;
            }
            if looks_like_person_name(seg, year) {
                author_seg_count += 1;
            } else {
                break;
            }
        }
    }

    if author_seg_count == 0 || author_seg_count >= segs.len() {
        return None;
    }

    let split_comma = comma_positions[author_seg_count - 1];
    let raw_auth = citation[..split_comma].trim();
    let rest_title = citation[split_comma + 1..].trim();
    if raw_auth.is_empty() || rest_title.is_empty() {
        return None;
    }

    let mut clean_auth = raw_auth.to_string();
    if !year.is_empty() {
        let y_paren = format!("({year})");
        if let Some(stripped) = clean_auth.strip_suffix(&y_paren) {
            clean_auth = stripped.trim().to_string();
        }
    }
    if clean_auth.is_empty() {
        return None;
    }

    let surnames = extract_surnames_from_author_line(&clean_auth);
    let formatted_auth = format_fallback_authors(&clean_auth);
    Some((formatted_auth, rest_title.to_string(), surnames))
}

fn top_level_comma_positions(s: &str) -> Vec<usize> {
    let mut depth = 0usize;
    let mut out = Vec::new();
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => out.push(idx),
            _ => {}
        }
    }
    out
}

fn strip_trailing_year_paren<'a>(s: &'a str, year: &str) -> &'a str {
    let trimmed = s.trim();
    if !year.is_empty() {
        let pat = format!("({year})");
        if let Some(st) = trimmed.strip_suffix(&pat) {
            return st.trim();
        }
    }
    trimmed
}

fn looks_like_author_clause(seg: &str, year: &str) -> bool {
    let clean = strip_trailing_year_paren(seg, year);
    if clean.is_empty() || clean.contains("http://") || clean.contains("https://") {
        return false;
    }
    // Corporate/collective authors like `The Stacks Project Authors`, `The mathlib Community`.
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with("authors") || lower.ends_with("community") || lower.ends_with("group") {
        return true;
    }
    if looks_like_person_name(clean, year) {
        return true;
    }
    // Two authors joined by `and` / `&` inside the first comma segment (`E. E. Anible and W. J. Keith (2018)`).
    if let Some((a, b)) = split_two_authors(clean) {
        return looks_like_person_name(a, year) && looks_like_person_name(b, year);
    }
    false
}

fn split_two_authors(s: &str) -> Option<(&str, &str)> {
    if let Some((a, b)) = s.split_once(" and ") {
        return Some((a.trim(), b.trim()));
    }
    if let Some((a, b)) = s.split_once(" & ") {
        return Some((a.trim(), b.trim()));
    }
    None
}

fn looks_like_person_name(seg: &str, year: &str) -> bool {
    let clean = strip_trailing_year_paren(seg, year);
    if clean.is_empty() || clean.contains(':') || clean.contains('$') {
        return false;
    }
    let words: Vec<&str> = clean.split_whitespace().collect();
    if words.is_empty() || words.len() > 5 {
        return false;
    }
    // Reject obvious non-name title openings.
    let first_lower = words[0].to_ascii_lowercase();
    if matches!(
        first_lower.as_str(),
        "on" | "the"
            | "a"
            | "an"
            | "in"
            | "of"
            | "for"
            | "with"
            | "from"
            | "towards"
            | "some"
            | "notes"
            | "lecture"
            | "small-prime"
            | "uniform"
            | "cutoff"
            | "unexcerpted"
            | "growth"
            | "explicit"
            | "refined"
            | "integral"
            | "prisms"
            | "random"
            | "algebraic"
            | "analytic"
            | "local"
            | "higher"
            | "geometric"
            | "markov"
            | "expander"
            | "group"
    ) {
        return false;
    }
    // Single capitalized surname or `Initial(s). Surname` or `First [Middle] Last` (allowing particles `de`, `van`, `von`, `del`, `la`).
    let has_initial = words.iter().any(|w| {
        let b = w.as_bytes();
        (b.len() == 2 && b[0].is_ascii_uppercase() && b[1] == b'.')
            || (b.len() >= 4
                && b[0].is_ascii_uppercase()
                && b[1] == b'.'
                && b[2] == b'-'
                && b[3].is_ascii_uppercase())
    });
    if has_initial {
        return words.len() <= 5;
    }
    words.iter().all(|w| {
        let lower = w.to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "de" | "del" | "du" | "la" | "le" | "van" | "von" | "da" | "dos" | "st." | "el"
        ) || w.chars().next().is_some_and(|c| c.is_uppercase())
    })
}

fn format_fallback_authors(raw: &str) -> String {
    let people = split_fallback_people(raw);
    match people.len() {
        0 => raw.to_string(),
        1 => people[0].clone(),
        2 => format!("{} & {}", people[0], people[1]),
        3 => format!("{}, {} & {}", people[0], people[1], people[2]),
        _ => format!("{} et al.", people[0]),
    }
}

fn split_fallback_people(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in raw.split(',') {
        let t = piece.trim();
        if t.is_empty() {
            continue;
        }
        let cleaned = t
            .strip_prefix("and ")
            .or_else(|| t.strip_prefix("And "))
            .or_else(|| t.strip_prefix("& "))
            .unwrap_or(t)
            .trim();
        if let Some((a, b)) = split_two_authors(cleaned) {
            if !a.is_empty() {
                out.push(a.to_string());
            }
            if !b.is_empty() {
                out.push(b.to_string());
            }
        } else if !cleaned.is_empty() {
            out.push(cleaned.to_string());
        }
    }
    out
}

fn extract_surnames_from_author_line(raw: &str) -> Vec<String> {
    split_fallback_people(raw)
        .into_iter()
        .filter_map(|p| extract_surname_from_person(&p))
        .collect()
}

fn extract_surname_from_person(person: &str) -> Option<String> {
    let trimmed = person.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    let last = *words.last()?;
    let letters: String = last.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        None
    } else {
        Some(letters)
    }
}

fn strip_trailing_paren_url(title: &str) -> String {
    let trimmed = title.trim();
    if let Some(open) = trimmed.rfind('(')
        && trimmed.ends_with(')')
    {
        let inner = trimmed[open + 1..trimmed.len() - 1].trim();
        if inner.starts_with("http://") || inner.starts_with("https://") {
            let lead = trimmed[..open].trim();
            if !lead.is_empty() {
                return lead.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Compute crisp, unique AMS-style `<= 6`-char ref codes (`BG08`, `De80`, `He08`, `LPS88`, `SP`, `ML4`)
/// across `(id, year, surnames)` tuples in deterministic order, disambiguating collisions with `a`, `b`, `c`.
pub fn compute_canonical_ref_codes(inputs: &[(&str, &str, &[String])]) -> Vec<String> {
    let mut bases: Vec<String> = Vec::with_capacity(inputs.len());
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for &(id, year, surnames) in inputs {
        let base = compute_base_ref_code(id, year, surnames);
        *counts.entry(base.clone()).or_default() += 1;
        bases.push(base);
    }

    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(inputs.len());
    for base in bases {
        let total = counts.get(&base).copied().unwrap_or(1);
        if total <= 1 {
            out.push(base);
        } else {
            let idx = seen.entry(base.clone()).or_default();
            let suffix = (b'a' + ((*idx).min(25) as u8)) as char;
            *idx += 1;
            out.push(format!("{base}{suffix}"));
        }
    }
    out
}

fn compute_base_ref_code(id: &str, year: &str, surnames: &[String]) -> String {
    let id_lower = id.to_ascii_lowercase();
    if id_lower == "stacks-project" || id_lower.starts_with("stacks-") {
        return "SP".to_string();
    }
    if id_lower == "kerodon" || id_lower.starts_with("kerodon-") {
        return "Ker".to_string();
    }
    if id_lower == "mathlib4" || id_lower.starts_with("mathlib") {
        return "ML4".to_string();
    }
    if let Some(rest) = id_lower.strip_prefix("sga") {
        let tag: String = rest
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(3)
            .collect();
        if !tag.is_empty() {
            return format!("SGA{tag}");
        }
    }

    let yy = two_digit_year(year, id);

    // Filter out corporate filler tokens like `Authors`/`Community` when deriving surname initials.
    let clean_surnames: Vec<&str> = surnames
        .iter()
        .map(String::as_str)
        .filter(|s| !matches!(s.to_ascii_lowercase().as_str(), "authors" | "community"))
        .collect();

    if clean_surnames.len() == 1 {
        let prefix = ascii_title_prefix(clean_surnames[0], 3);
        if !prefix.is_empty() {
            return format!("{prefix}{yy}");
        }
    } else if (2..=4).contains(&clean_surnames.len()) {
        let initials: String = clean_surnames
            .iter()
            .filter_map(|s| ascii_first_upper(s))
            .collect();
        if initials.len() >= 2 {
            return format!("{initials}{yy}");
        }
    } else if clean_surnames.len() >= 5 {
        let initials: String = clean_surnames
            .iter()
            .take(3)
            .filter_map(|s| ascii_first_upper(s))
            .collect();
        if !initials.is_empty() {
            return format!("{initials}+{yy}");
        }
    }

    // Fallback from slug words (skipping year tokens & stopwords).
    let tokens: Vec<&str> = id
        .split(['-', '_'])
        .filter(|t| !t.is_empty() && !(t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit())))
        .collect();
    if tokens.len() == 1 {
        let p = ascii_title_prefix(tokens[0], 4);
        if !p.is_empty() {
            return format!("{p}{yy}");
        }
    } else if !tokens.is_empty() {
        let initials: String = tokens
            .iter()
            .take(3)
            .filter_map(|t| ascii_first_upper(t))
            .collect();
        if initials.len() >= 2 {
            return format!("{initials}{yy}");
        }
        let p = ascii_title_prefix(tokens[0], 3);
        if !p.is_empty() {
            return format!("{p}{yy}");
        }
    }

    id.chars().take(6).collect()
}

fn two_digit_year(year: &str, sid: &str) -> String {
    if year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()) {
        return year[2..4].to_string();
    }
    if let Some(y) = extract_publication_year(sid) {
        return y[2..4].to_string();
    }
    String::new()
}

fn ascii_first_upper(word: &str) -> Option<char> {
    word.chars()
        .find(|c| c.is_alphabetic())
        .map(fold_accent_to_ascii)
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
}

fn ascii_title_prefix(word: &str, max_len: usize) -> String {
    let mut out = String::new();
    for ch in word.chars().filter(|c| c.is_alphabetic()) {
        let a = fold_accent_to_ascii(ch);
        if !a.is_ascii_alphabetic() {
            continue;
        }
        if out.is_empty() {
            out.push(a.to_ascii_uppercase());
        } else {
            out.push(a.to_ascii_lowercase());
        }
        if out.len() >= max_len {
            break;
        }
    }
    out
}

fn fold_accent_to_ascii(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' | 'Ø' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
        'ç' | 'ć' | 'č' | 'Ç' | 'Ć' | 'Č' => 'c',
        'ñ' | 'ń' | 'Ñ' | 'Ń' => 'n',
        'š' | 'ś' | 'Š' | 'Ś' => 's',
        'ž' | 'ź' | 'ż' | 'Ž' | 'Ź' | 'Ż' => 'z',
        'ł' | 'Ł' => 'l',
        _ => c,
    }
}

#[cfg(test)]
use crate::library::unwrap_tex_env_for_display;

/// Remove the `- Suspect (...): <reason>` line already surfaced in `suspect_reason` from
/// display `notes_html` so Verify/Preview/Reader never print the same sentence twice.
pub fn strip_suspect_bullet_from_notes(notes: &str, suspect_reason: Option<&str>) -> String {
    let Some(reason) = suspect_reason.map(str::trim).filter(|s| !s.is_empty()) else {
        return notes.trim().to_string();
    };
    let kept: Vec<&str> = notes
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            let rest = trimmed
                .strip_prefix("- Suspect")
                .or_else(|| trimmed.strip_prefix("* Suspect"))
                .or_else(|| trimmed.strip_prefix("Suspect"));
            if let Some(r) = rest
                && let Some((_, detail)) = r.split_once(':')
                && detail.trim() == reason
            {
                return false;
            }
            true
        })
        .collect();
    kept.join("\n").trim().to_string()
}

/// Parse a potentially multi-paper semicolon-separated `source_notation` string and extract
/// all clauses applying to `(sid, cite_key, authors, year)` (preserving intra-paper multi-span
/// clauses such as `lec02 pp. 2-5; ... lec02 p. 6`).
pub fn parse_rosetta_clauses_for_source(
    symbol: &str,
    source_notation: &str,
    sid: &str,
    cite_key: &str,
    authors: &str,
    year: &str,
) -> Vec<ScopedNotationMatch> {
    let clauses = split_semicolon_outside_math(source_notation);
    if clauses.is_empty() {
        return Vec::new();
    }

    let mut matched_specific: Vec<(String, String, String)> = Vec::new();
    let mut matched_generic: Vec<(String, String, String)> = Vec::new();
    let mut any_clause_named_paper = false;

    for clause in &clauses {
        let (expr, loc_opt) = split_clause_expr_and_where(clause);
        let expr_clean = expr.trim();
        if expr_clean.is_empty() {
            continue;
        }
        match loc_opt {
            Some(where_str) => {
                // Always check direct source match BEFORE `clause_names_a_source` so short slugs
                // without 4-digit years (e.g. `lec02 p. 6`, `kott5 §8`) are never dropped.
                if clause_matches_source(where_str, sid, cite_key, authors, year) {
                    any_clause_named_paper = true;
                    matched_specific.push((
                        expr_clean.to_string(),
                        where_str.trim().to_string(),
                        clause.clone(),
                    ));
                } else if clause_names_a_source(where_str) {
                    any_clause_named_paper = true;
                } else {
                    matched_generic.push((
                        expr_clean.to_string(),
                        where_str.trim().to_string(),
                        clause.clone(),
                    ));
                }
            }
            None => {
                matched_generic.push((expr_clean.to_string(), String::new(), clause.clone()));
            }
        }
    }

    let (chosen, applies_specifically) = if !matched_specific.is_empty() {
        (matched_specific, true)
    } else if !any_clause_named_paper && !matched_generic.is_empty() {
        (matched_generic, false)
    } else {
        // Every clause named other papers (e.g. `in Milne Ch. V` while viewing Deligne): skip noise!
        return Vec::new();
    };

    chosen
        .into_iter()
        .map(|(expr, where_label, raw_clause)| {
            let diverges = !expressions_match(symbol, &expr);
            ScopedNotationMatch {
                expr,
                where_label,
                raw_clause,
                diverges,
                applies_specifically,
            }
        })
        .collect()
}

/// Parse a potentially multi-paper semicolon-separated `source_notation` string and extract
/// the primary concise clause applying to `(sid, cite_key, authors, year)` (if any).
pub fn parse_rosetta_for_source(
    symbol: &str,
    source_notation: &str,
    sid: &str,
    cite_key: &str,
    authors: &str,
    year: &str,
) -> Option<ScopedNotationMatch> {
    parse_rosetta_clauses_for_source(symbol, source_notation, sid, cite_key, authors, year)
        .into_iter()
        .next()
}

/// Filter a potentially multi-paper `source_notation` string down to verbatim clauses relevant to
/// `cited_sources`. When `cited_sources` is empty, preserves generic unscoped notes while skipping
/// clauses naming unrelated papers.
pub fn filter_rosetta_for_sources(
    symbol: &str,
    source_notation: &str,
    cited_sources: &[(String, ParsedSourceMeta)],
) -> Option<String> {
    let trimmed = source_notation.trim();
    if trimmed.is_empty() {
        return None;
    }
    if cited_sources.is_empty() {
        let clauses = split_semicolon_outside_math(trimmed);
        let generic: Vec<String> = clauses
            .into_iter()
            .filter(|clause| {
                let (_, loc_opt) = split_clause_expr_and_where(clause);
                loc_opt.is_none_or(|w| !clause_names_a_source(w))
            })
            .collect();
        return (!generic.is_empty()).then(|| generic.join("; "));
    }

    let mut specific: Vec<String> = Vec::new();
    let mut unscoped: Vec<String> = Vec::new();
    let mut generic: Vec<String> = Vec::new();
    for clause in split_semicolon_outside_math(trimmed) {
        let (expr, loc_opt) = split_clause_expr_and_where(&clause);
        if !expr.trim().is_empty() && loc_opt.is_none() && !unscoped.contains(&clause) {
            unscoped.push(clause);
        }
    }
    for (sid, meta) in cited_sources {
        for m in parse_rosetta_clauses_for_source(
            symbol,
            trimmed,
            sid,
            &meta.cite_key,
            &meta.authors,
            &meta.year,
        ) {
            let target = if m.applies_specifically {
                &mut specific
            } else {
                &mut generic
            };
            if !target.contains(&m.raw_clause) {
                target.push(m.raw_clause);
            }
        }
    }
    let mut chosen = if !specific.is_empty() {
        let mut merged = unscoped;
        for c in specific {
            if !merged.contains(&c) {
                merged.push(c);
            }
        }
        merged
    } else if !generic.is_empty() {
        generic
    } else {
        unscoped
    };
    chosen.retain(|c| !c.trim().is_empty());
    (!chosen.is_empty()).then(|| chosen.join("; "))
}

fn split_semicolon_outside_math(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_math = false;
    let mut depth = 0usize;
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_i, ch) = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        match ch {
            '$' => in_math = !in_math,
            '(' | '{' | '[' if !in_math => depth += 1,
            ')' | '}' | ']' if !in_math => depth = depth.saturating_sub(1),
            ';' if !in_math && depth == 0 => {
                let seg = s[start..byte_i].trim();
                if !seg.is_empty() {
                    out.push(seg.to_string());
                }
                start = byte_i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn split_clause_expr_and_where(clause: &str) -> (&str, Option<&str>) {
    let mut in_math = false;
    let mut depth = 0usize;
    let bytes = clause.as_bytes();
    let mut i = 0usize;
    let mut fallback_on: Option<(&str, &str)> = None;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'$' => in_math = !in_math,
            b'(' | b'{' | b'[' if !in_math => depth += 1,
            b')' | b'}' | b']' if !in_math => depth = depth.saturating_sub(1),
            _ if !in_math && depth == 0 && bytes[i..].starts_with(b" in ") => {
                let expr = clause[..i].trim();
                let loc = clause[i + 4..].trim();
                if !expr.is_empty() && !loc.is_empty() {
                    return (expr, Some(loc));
                }
            }
            _ if !in_math
                && depth == 0
                && fallback_on.is_none()
                && bytes[i..].starts_with(b" on ") =>
            {
                let expr = clause[..i].trim();
                let loc = clause[i + 4..].trim();
                // Do not split math prose like `$\mu$ on $SL_2$` where the RHS begins with `$`.
                if !expr.is_empty() && !loc.is_empty() && !loc.starts_with('$') {
                    fallback_on = Some((expr, loc));
                }
            }
            _ => {}
        }
        i += 1;
    }
    if let Some((expr, loc)) = fallback_on {
        return (expr, Some(loc));
    }
    (clause.trim(), None)
}

fn is_alnum_source_slug(tok: &str) -> bool {
    let bytes = tok.as_bytes();
    let letter_prefix = bytes.iter().take_while(|b| b.is_ascii_alphabetic()).count();
    let rest = &bytes[letter_prefix..];
    if letter_prefix < 2 || rest.is_empty() || !rest.iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let low = tok[..letter_prefix].to_ascii_lowercase();
    bytes[0].is_ascii_lowercase() || matches!(low.as_str(), "sga" | "ega")
}

fn clause_names_a_source(where_str: &str) -> bool {
    let lower = where_str.to_ascii_lowercase();
    if lower.contains("standard ") && lower.contains("literature") {
        return false;
    }
    // Contains a 4-digit year, a hyphenated slug (`anible-keith-2018`), a lowercase alphanumeric
    // slug (`lec02`, `kott5`, `sga4`), or a well-known reference surname/series.
    if extract_publication_year(where_str).is_some() {
        return true;
    }
    where_str.split_whitespace().any(|tok| {
        if tok.starts_with('$') || tok.ends_with('$') {
            return false;
        }
        let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        (clean.contains('-')
            && clean.chars().any(|c| c.is_ascii_alphabetic())
            && clean.chars().any(|c| c.is_ascii_digit()))
            || is_alnum_source_slug(clean)
            || matches!(
                clean.to_ascii_lowercase().as_str(),
                "milne" | "hartshorne" | "fulton" | "sga" | "ega" | "stacks" | "serre" | "deligne"
            )
    })
}

/// ASCII alphanumeric word-boundary substring match (UTF-8 char-boundary safe; prevents `lec1`
/// matching `lec10` or `p1` matching `step1`).
fn contains_word_boundary(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + nb.len();
        let left_ok = abs == 0 || !hb[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == hb.len() || !hb[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        let step = haystack[abs..].chars().next().map_or(1, char::len_utf8);
        start = abs + step;
    }
    false
}

fn clause_matches_source(
    where_str: &str,
    sid: &str,
    cite_key: &str,
    authors: &str,
    year: &str,
) -> bool {
    let w_low = where_str.to_ascii_lowercase();
    let sid_low = sid.to_ascii_lowercase();
    if contains_word_boundary(&w_low, &sid_low) {
        return true;
    }
    let ck_low = cite_key.to_ascii_lowercase();
    if ck_low.len() >= 4 && contains_word_boundary(&w_low, &ck_low) {
        return true;
    }
    // Match surname(s) from `sid` / `authors` (e.g. `Bourgain-Gamburd 2008` matches `bourgain-gamburd-2008`,
    // `Hartshorne Ch. II §2` matches `hartshorne-1977`).
    let mut key_tokens: Vec<String> = sid_low
        .split(['-', '_'])
        .filter(|t| t.len() >= 4 && !t.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
        .collect();
    for sn in extract_surnames_from_author_line(authors) {
        let s_low = sn.to_ascii_lowercase();
        if s_low.len() >= 4 && !key_tokens.contains(&s_low) {
            key_tokens.push(s_low);
        }
    }
    let matched_name = key_tokens
        .iter()
        .any(|t| contains_word_boundary(&w_low, t.as_str()));
    if !matched_name {
        return false;
    }
    // If `where_str` includes a year and `year` is known, verify they match so `keith-2016` won't match `anible-keith-2018`.
    if let Some(w_year) = extract_publication_year(where_str)
        && !year.is_empty()
        && w_year != year
    {
        return false;
    }
    true
}

fn expressions_match(workspace_sym: &str, source_expr: &str) -> bool {
    let norm = |s: &str| -> String {
        let cleaned = s
            .replace('$', "")
            .replace("\\mathrm", "")
            .replace("\\operatorname", "");
        cleaned
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '{' && *c != '}')
            .collect()
    };
    let ws_parts: Vec<String> = workspace_sym
        .split(',')
        .map(norm)
        .filter(|x| !x.is_empty())
        .collect();
    let src_parts: Vec<String> = source_expr
        .split(',')
        .map(norm)
        .filter(|x| !x.is_empty())
        .collect();
    if ws_parts.is_empty() || src_parts.is_empty() {
        return false;
    }
    // Equal if every source expression matches one of the workspace symbols (e.g. `$(q)_\infty$` vs `$(a;q)_n, (q)_\infty$`).
    src_parts.iter().all(|sp| ws_parts.contains(sp))
}

pub fn extract_latest_suspect_reason(notes: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for line in notes.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("- Suspect")
            .or_else(|| trimmed.strip_prefix("* Suspect"))
            .or_else(|| trimmed.strip_prefix("Suspect"));
        if let Some(r) = rest
            && let Some((_, detail)) = r.split_once(':')
        {
            let d = detail.trim();
            if !d.is_empty() {
                found = Some(d.to_string());
            }
        }
    }
    found
}

pub fn has_doubt_marker(text: &str) -> bool {
    let mut rest = text;
    while let Some(pos) = rest.find("[?") {
        let after = &rest[pos + 2..];
        if let Some(end) = after.find(']')
            && !after[..end].trim().is_empty()
        {
            return true;
        }
        rest = after;
    }
    false
}

pub fn is_stub_excerpt(doc: &ExcerptDoc) -> bool {
    let v = doc.verbatim_body.trim();
    if v.is_empty() {
        return true;
    }
    let low = v.to_ascii_lowercase();
    low.contains("transcribe the exact theorem statement")
        || low.contains("transcribe the exact statement and hypotheses here")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LibrarySource, SourceProvenance};

    fn dummy_src(citation: &str) -> LibrarySource {
        LibrarySource {
            citation: citation.to_string(),
            provenance: SourceProvenance::ExternalRef,
            kind: None,
            arxiv_id: None,
            doi: None,
            url: None,
            pdf_url: None,
            identifier: None,
            bibtex: None,
            ref_note: String::new(),
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            transcript: None,
            sha256: None,
            scan_flags: Vec::new(),
            standing_assumptions: None,
            defaults: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn arxiv_1812_does_not_become_year_1812() {
        let src = dummy_src(
            "E. E. Anible and W. J. Keith, Colored partitions and the hooklength formula: partition statistic identities, arXiv:1812.11256v1 (2018).",
        );
        let meta = parse_source_meta("anible-keith-2018", &src);
        assert_eq!(meta.year, "2018");
        assert_eq!(meta.authors, "E. E. Anible & W. J. Keith");
        assert!(meta.title.starts_with("Colored partitions"));
    }

    #[test]
    fn multi_author_citation_keeps_all_authors_out_of_title() {
        let src = dummy_src(
            "C. Brennan, A. Knopfmacher, and S. Wagner, The distribution of ascents of size d or more in partitions of n, Combinatorica (2008).",
        );
        let meta = parse_source_meta("brennan-knopfmacher-wagner-2008", &src);
        assert_eq!(meta.year, "2008");
        assert_eq!(meta.authors, "C. Brennan, A. Knopfmacher & S. Wagner");
        assert!(meta.title.starts_with("The distribution of ascents"));
        assert_eq!(meta.surnames, vec!["Brennan", "Knopfmacher", "Wagner"]);
    }

    #[test]
    fn rosetta_scopes_to_active_source_only() {
        let sn = r"$\mathcal{H}_k(\lambda)$ in anible-keith-2018 §1-2; $\sum_{\alpha=0}^{k-1}\tau(\alpha)$ in bacher-manivel-2001 §1";
        let m_ak = parse_rosetta_for_source(
            r"$\mathcal{H}_k(\lambda), \mathcal{H}_k(n)$",
            sn,
            "anible-keith-2018",
            "AnibleKeith2018",
            "E. E. Anible & W. J. Keith",
            "2018",
        )
        .expect("matches anible-keith-2018");
        assert_eq!(m_ak.expr, r"$\mathcal{H}_k(\lambda)$");
        assert!(!m_ak.diverges);

        let m_bm = parse_rosetta_for_source(
            r"$\mathcal{H}_k(\lambda), \mathcal{H}_k(n)$",
            sn,
            "bacher-manivel-2001",
            "BacherManivel2001",
            "R. Bacher & L. Manivel",
            "2001",
        )
        .expect("matches bacher-manivel-2001");
        assert!(m_bm.diverges);

        // Unrelated paper gets None instead of screaming another paper's notation.
        assert!(
            parse_rosetta_for_source(
                r"$\mathcal{H}_k(\lambda)$",
                sn,
                "deligne-weil-ii-1980",
                "Deligne1980",
                "Pierre Deligne",
                "1980",
            )
            .is_none()
        );
    }

    #[test]
    fn unwrap_trusted_tex_env_for_display_only() {
        let raw = "\\begin{lemma}[Escape]\\label{lem:escape}\nFor any $H < G$, walk escapes.\n\\end{lemma}";
        assert_eq!(
            unwrap_tex_env_for_display(raw),
            "For any $H < G$, walk escapes."
        );
    }

    #[test]
    fn strip_suspect_bullet_avoids_duplication() {
        let notes = "Sign error note.\n- Suspect (2026-12-13): Omitted (-1)^c sign factor.";
        assert_eq!(
            strip_suspect_bullet_from_notes(notes, Some("Omitted (-1)^c sign factor.")),
            "Sign error note."
        );
    }

    #[test]
    fn split_clause_handles_multibyte_utf8_punctuation() {
        let sn = "$k = \\bar{k}/\\mathbb{F}_q$ in lec02 pp. 3, 5\u{2013}7";
        let (expr, loc) = split_clause_expr_and_where(sn);
        assert_eq!(expr, "$k = \\bar{k}/\\mathbb{F}_q$");
        assert_eq!(loc, Some("lec02 pp. 3, 5\u{2013}7"));
    }

    #[test]
    fn parse_rosetta_clauses_handles_short_slugs_on_preposition_multi_span_and_word_boundaries() {
        let sn = "$S/\\mathbb{F}_q$ on lec02 pp. 2\u{2013}5; $S$ profinite on lec02 p. 6; $D/E$ in kott5 §8; $X$ in Milne 2017";
        let lec02 = parse_rosetta_clauses_for_source("$S$", sn, "lec02", "lec02", "", "");
        assert_eq!(
            lec02.len(),
            2,
            "must return both clauses for lec02: {lec02:?}"
        );
        assert!(lec02[0].raw_clause.contains("pp. 2"));
        assert!(lec02[1].raw_clause.contains("p. 6"));

        let kott5 = parse_rosetta_clauses_for_source("$Q$", sn, "kott5", "kott5", "", "");
        assert_eq!(kott5.len(), 1);
        assert_eq!(kott5[0].raw_clause, "$D/E$ in kott5 §8");

        // Word-boundary guard: `lec` / `lec0` / `lec1` must not false-match `lec02` or `lec10`.
        let sn_num = "$A$ in lec10 §2; $B$ in step1 §3";
        assert!(
            parse_rosetta_clauses_for_source("$A$", sn_num, "lec1", "lec1", "", "").is_empty(),
            "lec1 must not match lec10"
        );
        assert!(
            parse_rosetta_clauses_for_source("$B$", sn_num, "p1", "p1", "", "").is_empty(),
            "p1 must not match step1"
        );

        // UTF-8 multi-byte author surname must not panic on non-boundary match.
        let utf8_res = parse_rosetta_clauses_for_source(
            "$R$",
            "$R$ in Écalle1981 §2",
            "ecalle-1981",
            "Écalle1981",
            "J. Écalle",
            "1981",
        );
        assert_eq!(utf8_res.len(), 1);

        // `on` before `in` must split on `in`, and `on $SL2$` / `on pp. 2-5` stay generic.
        let (e1, w1) = split_clause_expr_and_where("$\\mathcal{F}$ on $X$ in Hartshorne Ch. II §5");
        assert_eq!(e1, "$\\mathcal{F}$ on $X$");
        assert_eq!(w1, Some("Hartshorne Ch. II §5"));
        let (e2, w2) = split_clause_expr_and_where("$\\mu$ on $SL2$");
        assert_eq!(e2, "$\\mu$ on $SL2$");
        assert_eq!(w2, None);
        assert!(
            !clause_names_a_source("pp. 2-5"),
            "numeric page range must not be mistaken for a source slug"
        );
        assert!(
            !clause_names_a_source("$SL2$"),
            "math token must not be mistaken for a source slug"
        );

        // Truly unscoped default clauses survive alongside unrelated paper clauses.
        let deligne = parse_citation_meta_fallback("deligne-1980", "P. Deligne, Weil II, 1980");
        let filtered = filter_rosetta_for_sources(
            "$F$",
            "geometric Frobenius unless noted; $F_{\\mathrm{arith}}$ in Milne 2017",
            &[("deligne-1980".into(), deligne)],
        );
        assert_eq!(
            filtered.as_deref(),
            Some("geometric Frobenius unless noted")
        );
    }
}
