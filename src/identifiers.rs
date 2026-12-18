//! Pure bibliographic identifier normalization (arXiv IDs and DOIs).
//!
//! Kept as a dependency-free `L0` leaf module so `model`, `bibtex`, `library`, CLI, and web
//! handlers can all normalize identifiers without pulling `model` or `bibtex` into `library`.

/// Detect whether `input` looks like an arXiv identifier, arXiv URL, or arXiv DOI (`10.48550/arXiv.*`)
/// and return the canonical arXiv ID (strictly validated; never matches local paths or query tails).
pub fn normalize_arxiv_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    // Strip query / fragment before prefix checks so `.../abs/2412.04241?context=math` works.
    let no_qf = s.split(['?', '#']).next().unwrap_or(s).trim();
    let lower = no_qf.to_ascii_lowercase();
    let stripped = if let Some(rest) = lower.strip_prefix("https://arxiv.org/abs/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/abs/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/pdf/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/pdf/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/html/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/html/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://dx.doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://dx.doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("doi:10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("arxiv:") {
        &no_qf[no_qf.len() - rest.len()..]
    } else {
        no_qf
    };
    let clean = stripped
        .trim_end_matches(".pdf")
        .trim_end_matches(".PDF")
        .trim_end_matches('/')
        .trim();

    let is_valid_version_tail = |tail: &str| -> bool {
        if tail.is_empty() {
            return true;
        }
        let Some(ver) = tail.strip_prefix('v') else {
            return false;
        };
        !ver.is_empty() && ver.len() <= 3 && ver.bytes().all(|b| b.is_ascii_digit())
    };

    // Modern form: YYMM.NNNN[N][vN] (strict full match)
    let bytes = clean.as_bytes();
    if bytes.len() >= 9 && bytes[0..4].iter().all(|b| b.is_ascii_digit()) && bytes[4] == b'.' {
        let rest = &clean[5..];
        let num_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (4..=5).contains(&num_len) && is_valid_version_tail(&rest[num_len..]) {
            return Some(clean.to_string());
        }
    }

    // Legacy form: <archive>[.<subject>]/YYMMNNN[vN] (strict full match)
    if let Some((cat, num)) = clean.split_once('/')
        && !num.contains('/')
        && !cat.is_empty()
        && !cat.starts_with('.')
        && !cat.ends_with('.')
        && !cat.contains("..")
        && cat
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b == b'-' || b == b'.')
    {
        let archive = cat.split('.').next().unwrap_or("");
        let known_archive = matches!(
            archive.to_ascii_lowercase().as_str(),
            "math"
                | "math-ph"
                | "alg-geom"
                | "dg-ga"
                | "funct-an"
                | "q-alg"
                | "solv-int"
                | "adap-org"
                | "chao-dyn"
                | "comp-gas"
                | "patt-sol"
                | "cs"
                | "stat"
                | "q-bio"
                | "q-fin"
                | "econ"
                | "eess"
                | "quant-ph"
                | "hep-th"
                | "hep-ph"
                | "hep-ex"
                | "hep-lat"
                | "gr-qc"
                | "astro-ph"
                | "cond-mat"
                | "nucl-th"
                | "nucl-ex"
                | "nlin"
                | "physics"
        );
        if known_archive {
            let num_len = num.bytes().take_while(|b| b.is_ascii_digit()).count();
            if num_len == 7 && is_valid_version_tail(&num[num_len..]) {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Normalize an arXiv identifier to its lowercase version-stripped base ID (e.g. `2412.04241v2` -> `2412.04241`,
/// `math/0502183v1` -> `math/0502183`), used for version-agnostic deduplication across v1/v2/DOI forms.
pub fn normalize_arxiv_base_id(input: &str) -> Option<String> {
    let norm = normalize_arxiv_id(input)?;
    let lower = norm.to_ascii_lowercase();
    if let Some(pos) = lower.rfind('v') {
        let tail = &lower[pos + 1..];
        if !tail.is_empty() && tail.len() <= 3 && tail.bytes().all(|b| b.is_ascii_digit()) {
            return Some(lower[..pos].to_string());
        }
    }
    Some(lower)
}

/// Normalize a DOI string (`10.xxxx/...`, `doi:...`, `DOI: ...`, `https://doi.org/...`, `http(s)://dx.doi.org/...`).
/// Rejects whitespace, control chars, `?`, `#`, `\`, and `.` / `..` path segments.
pub fn normalize_doi(input: &str) -> Option<String> {
    let mut s = input.trim();
    if s.is_empty() {
        return None;
    }
    let low = s.to_ascii_lowercase();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            s = s[s.len() - rest.len()..].trim();
            break;
        }
    }
    // Trim trailing prose punctuation (keep balanced parens inside DOIs like `10.1002/(SICI)...`).
    while let Some(last) = s.chars().last() {
        match last {
            '.' | ',' | ';' => s = &s[..s.len() - last.len_utf8()],
            ')' if s.matches(')').count() > s.matches('(').count() => {
                s = &s[..s.len() - 1];
            }
            _ => break,
        }
    }
    if s.is_empty()
        || s.bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'?' | b'#' | b'\\'))
    {
        return None;
    }
    let (prefix, suffix) = s.split_once('/')?;
    let reg = prefix.strip_prefix("10.")?;
    if !(4..=9).contains(&reg.len()) || !reg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if suffix.is_empty() || suffix.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }
    Some(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_modern_and_legacy_arxiv_ids() {
        assert_eq!(
            normalize_arxiv_id("https://arxiv.org/abs/2412.04241v2"),
            Some("2412.04241v2".into())
        );
        assert_eq!(
            normalize_arxiv_id("arXiv:math/0502183"),
            Some("math/0502183".into())
        );
        assert_eq!(normalize_arxiv_id("./local_book.pdf"), None);
    }
}
