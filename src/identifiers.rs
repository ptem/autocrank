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
    let (stripped, allow_pdf_suffix) =
        if let Some(rest) = lower.strip_prefix("https://arxiv.org/abs/") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/abs/") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/pdf/") {
            (&no_qf[no_qf.len() - rest.len()..], true)
        } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/pdf/") {
            (&no_qf[no_qf.len() - rest.len()..], true)
        } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/html/") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/html/") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("https://doi.org/10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("http://doi.org/10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("https://dx.doi.org/10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("http://dx.doi.org/10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("doi:10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("10.48550/arxiv.") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else if let Some(rest) = lower.strip_prefix("arxiv:") {
            (&no_qf[no_qf.len() - rest.len()..], false)
        } else {
            (no_qf, false)
        };
    let stripped_pdf = if allow_pdf_suffix {
        stripped.trim_end_matches(".pdf").trim_end_matches(".PDF")
    } else {
        stripped
    };
    let clean = stripped_pdf.trim_end_matches('/').trim();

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

/// Parse a local (`card`) or cross-thread (`other-thread/card`) card reference.
pub fn parse_card_ref<'a>(default_thread: &'a str, raw: &'a str) -> (&'a str, &'a str) {
    let trimmed = raw.trim();
    if let Some((t, c)) = trimmed.split_once('/')
        && !t.is_empty()
        && !c.is_empty()
    {
        return (t, c);
    }
    (default_thread, trimmed)
}

/// Canonical workspace-wide identifier for a card (`thread/card`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CardKey {
    pub thread: String,
    pub card: String,
}

impl CardKey {
    pub fn new(thread: impl Into<String>, card: impl Into<String>) -> Self {
        Self {
            thread: thread.into(),
            card: card.into(),
        }
    }

    pub fn display_for(&self, current_thread: &str) -> String {
        if self.thread == current_thread {
            self.card.clone()
        } else {
            format!("{}/{}", self.thread, self.card)
        }
    }
}

impl std::fmt::Display for CardKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.thread, self.card)
    }
}

/// Split `"source-id#excerpt-slug"` into `("source-id", Some("excerpt-slug"))`.
pub fn parse_source_ref(s: &str) -> (&str, Option<&str>) {
    match s.split_once('#') {
        Some((src, ex)) if !ex.trim().is_empty() => (src.trim(), Some(ex.trim())),
        _ => (s.trim(), None),
    }
}

/// Validate a Lean declaration identifier stored in `frontmatter.lean_decls`.
/// Permits Unicode letters/digits (e.g. `λ₁`, `L₂`), `_`, `'`, `.`, and `«...»` guillemet segments,
/// while rejecting empty segments, whitespace, and control characters.
pub fn is_valid_lean_decl_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut in_guillemet = false;
    let mut seg_len = 0usize;
    for ch in trimmed.chars() {
        if ch.is_control() {
            return false;
        }
        if in_guillemet {
            if ch == '»' {
                in_guillemet = false;
            }
            seg_len += 1;
            continue;
        }
        if ch == '«' {
            in_guillemet = true;
            seg_len += 1;
            continue;
        }
        if ch == '.' {
            if seg_len == 0 {
                return false;
            }
            seg_len = 0;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"') {
            return false;
        }
        seg_len += 1;
    }
    !in_guillemet && seg_len > 0
}

/// Validate a spool mount name or canonical `pack_name` (`[a-z0-9][a-z0-9_-]*`, <= 64 bytes).
/// `"self"` is reserved for mount-independent internal spool links (`@self/<id>`).
pub fn is_valid_spool_mount(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 || s == "self" {
        return false;
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Validate a spool item ID (`[A-Za-z0-9._:-]+`, <= 128 bytes, no `/`, no `..`, not `.`).
pub fn is_valid_spool_item_id(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 128 || s == "." || s.contains("..") {
        return false;
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Validate a spool bibliography `cite_key` (`[A-Za-z0-9._:-]+`, <= 80 bytes).
pub fn is_valid_spool_cite_key(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

/// Build a pure ASCII-alphabetic camelCase macro alias (valid in LaTeX and KaTeX) from a
/// spool mount name and symbol stem, e.g. `("stacks", "Spec") -> "stacksSpec"`,
/// `("my-pack", "etale") -> "myPackEtale"`.
pub fn suggest_spool_symbol_alias(mount: &str, stem: &str) -> String {
    let mut prefix = String::new();
    let mut cap_next = false;
    for ch in mount.chars() {
        if ch.is_ascii_alphabetic() {
            if cap_next && !prefix.is_empty() {
                prefix.push(ch.to_ascii_uppercase());
            } else {
                prefix.push(ch.to_ascii_lowercase());
            }
            cap_next = false;
        } else {
            cap_next = true;
        }
    }
    if prefix.is_empty() {
        prefix.push_str("spool");
    }
    let mut tail = String::new();
    let mut first_tail = true;
    for ch in stem.chars() {
        if ch.is_ascii_alphabetic() {
            if first_tail {
                tail.push(ch.to_ascii_uppercase());
                first_tail = false;
            } else {
                tail.push(ch);
            }
        }
    }
    if tail.is_empty() {
        tail.push_str("Sym");
    }
    format!("{prefix}{tail}")
}

/// Parse a mount-independent internal spool reference `@self/<id>` into `<id>`.
pub fn parse_spool_self_ref(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let id = s.strip_prefix("@self/")?;
    if !id.contains('/') && is_valid_spool_item_id(id) {
        Some(id)
    } else {
        None
    }
}

/// Parse an `@<mount>/<id>` spool reference strictly into `(<mount>, <id>)`.
pub fn parse_spool_ref(raw: &str) -> Option<(&str, &str)> {
    let s = raw.trim();
    let rest = s.strip_prefix('@')?;
    let (mount, id) = rest.split_once('/')?;
    if id.contains('/') {
        return None;
    }
    if is_valid_spool_mount(mount) && is_valid_spool_item_id(id) {
        Some((mount, id))
    } else {
        None
    }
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

    #[test]
    fn parses_and_validates_spool_refs() {
        assert_eq!(parse_spool_ref("@stacks/01MB"), Some(("stacks", "01MB")));
        assert_eq!(
            parse_spool_ref("@langlands_v2/satake-equiv:1"),
            Some(("langlands_v2", "satake-equiv:1"))
        );
        assert_eq!(parse_spool_ref("stacks/01MB"), None);
        assert_eq!(parse_spool_ref("@Stacks/01MB"), None);
        assert_eq!(parse_spool_ref("@stacks/../etc"), None);
        assert_eq!(parse_spool_ref("@stacks/a/b"), None);
        assert!(is_valid_spool_cite_key("spool-stacks"));
        assert!(!is_valid_spool_cite_key("spool{bad}"));
    }
}
