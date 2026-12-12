use crate::merkle::{canonicalize_text, sha256_bytes, sha256_file};
use crate::workspace::safe_join;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Parsed `proof_file` reference, separating physical thread-relative path from an optional `#label` fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofFileRef {
    pub raw: String,
    pub path_str: String,
    pub fragment: Option<String>,
}

/// Typed resolution error for `proof_file` so Merkle hashing and diagnostics can distinguish
/// missing files from missing/ambiguous labels or unsupported fragment formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofFileError {
    InvalidPath(String),
    MissingFile(String),
    MissingLabel {
        path: String,
        label: String,
    },
    AmbiguousLabel {
        path: String,
        label: String,
        count: usize,
    },
    UnsupportedFragmentFormat {
        path: String,
        label: String,
    },
}

impl ProofFileError {
    pub fn merkle_sentinel(&self) -> &'static str {
        match self {
            Self::InvalidPath(_) | Self::MissingFile(_) => "MISSING_FILE",
            Self::MissingLabel { .. } => "MISSING_LABEL",
            Self::AmbiguousLabel { .. } => "AMBIGUOUS_LABEL",
            Self::UnsupportedFragmentFormat { .. } => "UNSUPPORTED_FRAGMENT",
        }
    }
}

impl fmt::Display for ProofFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(msg) => write!(f, "{msg}"),
            Self::MissingFile(p) => write!(f, "missing proof_file `{p}`"),
            Self::MissingLabel { path, label } => {
                write!(f, "label `{label}` not found in proof_file `{path}`")
            }
            Self::AmbiguousLabel { path, label, count } => write!(
                f,
                "label `{label}` appears {count} times in proof_file `{path}` (must be unique)"
            ),
            Self::UnsupportedFragmentFormat { path, label } => write!(
                f,
                "label fragment `#{label}` is only supported on `.tex` and `.typ` proof_file paths (got `{path}`)"
            ),
        }
    }
}

impl std::error::Error for ProofFileError {}

/// Resolved external proof file content (either full file or a `#label`-scoped fragment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProofFile {
    pub file_path: PathBuf,
    pub path_str: String,
    pub fragment: Option<String>,
    /// Transitively referenced macro / import definitions preceding the scoped fragment (empty for whole-file).
    pub preamble_macros: String,
    /// Target theorem/section/environment block (or full raw file text when `fragment` is `None`).
    pub target_body: String,
    /// Optional paired or delayed proof block (e.g., `\begin{proof}...\end{proof}` or `#proof[...]`).
    pub proof_body: Option<String>,
}

impl ResolvedProofFile {
    pub fn is_typst(&self) -> bool {
        self.path_str.to_ascii_lowercase().ends_with(".typ")
    }

    pub fn fence_lang(&self) -> &'static str {
        if self.is_typst() { "typst" } else { "latex" }
    }

    /// Deterministic Merkle token for this resolved proof_file:
    /// - whole-file preserves exact `sha256_file` byte hash for 100% backward compatibility.
    /// - `#label` fragment hashes canonicalized transitive macros + target block + paired proof.
    pub fn merkle_hash_token(&self) -> String {
        if self.fragment.is_none() {
            return sha256_file(&self.file_path)
                .unwrap_or_else(|| sha256_bytes(self.target_body.as_bytes()));
        }
        let mut payload = String::from("autocrank-proof-fragment-v1\nMACROS:\n");
        payload.push_str(&canonicalize_text(&self.preamble_macros));
        payload.push_str("\nTARGET:\n");
        payload.push_str(&canonicalize_text(&self.target_body));
        payload.push_str("\nPROOF:\n");
        if let Some(ref pb) = self.proof_body {
            payload.push_str(&canonicalize_text(pb));
        }
        sha256_bytes(payload.as_bytes())
    }

    /// Text inspected by deterministic `prechecks.rs` (length, vacuousness, TODO, handwave, conventions).
    /// Deliberately excludes `preamble_macros` and strips source comments + environment wrappers on
    /// scoped fragments so unrelated macros, commented text, or the theorem statement itself never
    /// satisfy proof-length checks.
    pub fn target_text_for_prechecks(&self) -> String {
        if self.fragment.is_none() {
            return self.target_body.clone();
        }
        if self.is_typst() {
            if let Some(ref pb) = self.proof_body {
                return strip_typst_proof_wrapper(&mask_typst_comments(pb));
            }
            let masked = mask_typst_comments(&self.target_body);
            let trimmed = masked.trim_start();
            if trimmed.starts_with("#proof") {
                return strip_typst_proof_wrapper(trimmed);
            }
            // A theorem/lemma/proposition call with no paired `#proof[...]` has no proof text
            if [
                "#theorem",
                "#lemma",
                "#proposition",
                "#corollary",
                "#claim",
                "#conjecture",
                "#fact",
            ]
            .iter()
            .any(|p| trimmed.starts_with(p))
            {
                return String::new();
            }
            return masked;
        }

        // TeX fragment
        if let Some(ref pb) = self.proof_body {
            return strip_tex_proof_wrapper(&mask_tex_comments(pb));
        }
        let masked = mask_tex_comments(&self.target_body);
        let trimmed = masked.trim_start();
        if let Some(env_name) = leading_tex_begin_env(trimmed) {
            if env_name == "proof" || env_name == "proof*" {
                return strip_tex_proof_wrapper(trimmed);
            }
            // A theorem-like environment with NO paired `\begin{proof}` carries no proof text
            if matches!(
                env_name,
                "theorem"
                    | "theorem*"
                    | "lemma"
                    | "lemma*"
                    | "proposition"
                    | "proposition*"
                    | "corollary"
                    | "corollary*"
                    | "claim"
                    | "claim*"
                    | "conjecture"
                    | "conjecture*"
                    | "fact"
                    | "fact*"
            ) {
                return String::new();
            }
        }
        masked
    }

    /// Human- and referee-readable representation inlined into prompts.
    pub fn format_for_prompt(&self) -> String {
        if self.fragment.is_none() {
            return self.target_body.trim().to_string();
        }
        let comment = if self.is_typst() { "//" } else { "%" };
        let label = self.fragment.as_deref().unwrap_or("");
        let mut parts = Vec::new();
        if !self.preamble_macros.trim().is_empty() {
            parts.push(format!(
                "{comment} --- Referenced macros / imports ---\n{}",
                self.preamble_macros.trim()
            ));
        }
        parts.push(format!(
            "{comment} --- Scoped target ({label}) ---\n{}",
            self.target_body.trim()
        ));
        if let Some(ref pb) = self.proof_body
            && !pb.trim().is_empty()
        {
            parts.push(pb.trim().to_string());
        }
        parts.join("\n\n")
    }
}

/// Split a raw `proof_file` string into physical path + optional `#label` fragment.
/// If a literal file matching `raw` already exists on disk inside `thread_dir` (even if its
/// filename contains `#`), it is treated as a whole-file path with `fragment = None`.
pub fn split_proof_file_ref_checked(
    thread_dir: Option<&Path>,
    raw: &str,
) -> Result<ProofFileRef, ProofFileError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProofFileError::InvalidPath("empty proof_file".into()));
    }
    if let Some(td) = thread_dir
        && safe_join(td, trimmed).is_ok_and(|p| p.is_file())
    {
        return Ok(ProofFileRef {
            raw: trimmed.to_string(),
            path_str: trimmed.to_string(),
            fragment: None,
        });
    }
    if let Some((path_part, frag_part)) = trimmed.split_once('#') {
        let p = path_part.trim();
        let f = frag_part.trim();
        if p.is_empty() || f.is_empty() {
            return Err(ProofFileError::InvalidPath(format!(
                "invalid proof_file `{trimmed}`: both file path and `#label` fragment must be non-empty"
            )));
        }
        return Ok(ProofFileRef {
            raw: trimmed.to_string(),
            path_str: p.to_string(),
            fragment: Some(f.to_string()),
        });
    }
    Ok(ProofFileRef {
        raw: trimmed.to_string(),
        path_str: trimmed.to_string(),
        fragment: None,
    })
}

/// Return just the thread-relative physical file path for a `proof_file` entry,
/// stripping any `#label` fragment unless the literal `#`-containing filename exists on disk.
pub fn proof_file_path_str<'a>(thread_dir: Option<&Path>, raw: &'a str) -> &'a str {
    let trimmed = raw.trim();
    if let Some(td) = thread_dir
        && safe_join(td, trimmed).is_ok_and(|p| p.is_file())
    {
        return trimmed;
    }
    if let Some((p, f)) = trimmed.split_once('#') {
        let p = p.trim();
        let f = f.trim();
        if !p.is_empty() && !f.is_empty() {
            return p;
        }
    }
    trimmed
}

/// Resolve a card's `proof_file` (whole file or `path#label`) from disk inside `thread_dir`.
pub fn resolve_proof_file(
    thread_dir: &Path,
    raw: &str,
) -> Result<ResolvedProofFile, ProofFileError> {
    let parsed = split_proof_file_ref_checked(Some(thread_dir), raw)?;
    let file_path = safe_join(thread_dir, &parsed.path_str)
        .map_err(|e| ProofFileError::InvalidPath(format!("invalid proof_file `{raw}`: {e}")))?;
    if !file_path.is_file() {
        return Err(ProofFileError::MissingFile(parsed.path_str));
    }
    let content = fs::read_to_string(&file_path)
        .map_err(|e| ProofFileError::InvalidPath(format!("cannot read proof_file `{raw}`: {e}")))?;
    resolve_proof_file_from_text(
        &parsed.path_str,
        file_path,
        &content,
        parsed.fragment.as_deref(),
        Some(thread_dir),
    )
}

/// Resolve a `proof_file` from in-memory text (used both by `resolve_proof_file` and git-blob drift checks).
pub fn resolve_proof_file_from_text(
    path_str: &str,
    file_path: PathBuf,
    content: &str,
    fragment: Option<&str>,
    thread_dir: Option<&Path>,
) -> Result<ResolvedProofFile, ProofFileError> {
    let Some(frag) = fragment else {
        return Ok(ResolvedProofFile {
            file_path,
            path_str: path_str.to_string(),
            fragment: None,
            preamble_macros: String::new(),
            target_body: content.to_string(),
            proof_body: None,
        });
    };

    match Path::new(path_str)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("tex") => extract_tex_fragment(path_str, file_path, content, frag, thread_dir),
        Some("typ") => extract_typst_fragment(path_str, file_path, content, frag),
        _ => Err(ProofFileError::UnsupportedFragmentFormat {
            path: path_str.to_string(),
            label: frag.to_string(),
        }),
    }
}

fn leading_tex_begin_env(s: &str) -> Option<&str> {
    let rest = s.strip_prefix("\\begin")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('{')?;
    let end = rest.find('}')?;
    Some(rest[..end].trim())
}

fn strip_tex_proof_wrapper(masked_proof: &str) -> String {
    let mut s = masked_proof.trim();
    if let Some(rest) = s.strip_prefix("\\begin") {
        let rest_b = rest.as_bytes();
        let j = skip_ws(rest_b, 0);
        if let Some((_, close_excl)) = parse_balanced_group(rest_b, j, b'{', b'}') {
            let mut k = skip_ws(rest_b, close_excl);
            if k < rest_b.len()
                && rest_b[k] == b'['
                && let Some((_, opt_end)) = parse_balanced_group(rest_b, k, b'[', b']')
            {
                k = opt_end;
            }
            s = &rest[k..];
        }
    }
    let s = s.trim_end();
    let s = s
        .strip_suffix("\\end{proof}")
        .or_else(|| s.strip_suffix("\\end{proof*}"))
        .unwrap_or(s);
    s.trim().to_string()
}

fn strip_typst_proof_wrapper(masked_proof: &str) -> String {
    let s = masked_proof.trim();
    if let Some(rest) = s.strip_prefix("#proof") {
        let bytes = rest.as_bytes();
        let mut i = skip_ws(bytes, 0);
        if i < bytes.len()
            && bytes[i] == b'('
            && let Some((_, ce)) = parse_balanced_group(bytes, i, b'(', b')')
        {
            i = skip_ws(bytes, ce);
        }
        if i < bytes.len()
            && bytes[i] == b'['
            && let Some((_, ce)) = parse_balanced_group(bytes, i, b'[', b']')
        {
            return rest[i + 1..ce - 1].trim().to_string();
        }
    }
    s.to_string()
}

// ============================================================================
// TeX masking, label extraction, proof pairing, and transitive macro closure
// ============================================================================

fn is_escaped_by_backslashes(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut j = idx;
    while j > 0 && bytes[j - 1] == b'\\' {
        backslashes += 1;
        j -= 1;
    }
    backslashes % 2 == 1
}

/// Mask TeX comments (`%...`), `\verb|...|`, and `verbatim`/`comment`/`lstlisting` bodies
/// with ASCII spaces while preserving exact byte length and `\n` characters.
pub(crate) fn mask_tex_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'%' && !is_escaped_by_backslashes(bytes, i) {
            while i < len && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'\\' && !is_escaped_by_backslashes(bytes, i) {
            // `\verb` / `\verb*` inline verbatim
            if bytes[i..].starts_with(b"\\verb") {
                let mut j = i + 5;
                if j < len && bytes[j] == b'*' {
                    j += 1;
                }
                if let Some(delim) = src[j..].chars().next()
                    && !delim.is_ascii_alphabetic()
                    && delim != '\n'
                {
                    let body_start = j + delim.len_utf8();
                    let mut end_idx = len;
                    for (rel, ch) in src[body_start..].char_indices() {
                        let abs = body_start + rel;
                        if ch == delim {
                            end_idx = abs + ch.len_utf8();
                            break;
                        }
                        if ch == '\n' {
                            end_idx = abs;
                            break;
                        }
                        out[abs..abs + ch.len_utf8()].fill(b' ');
                    }
                    i = end_idx;
                    continue;
                }
            }
            // `\begin{verbatim|verbatim*|comment|lstlisting}`
            if bytes[i..].starts_with(b"\\begin") {
                let after = i + 6;
                if after < len && !bytes[after].is_ascii_alphabetic() {
                    let mut j = after;
                    while j < len && matches!(bytes[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < len
                        && bytes[j] == b'{'
                        && let Some((_, close_excl)) = parse_balanced_group(bytes, j, b'{', b'}')
                    {
                        let env = src[j + 1..close_excl - 1].trim();
                        if matches!(env, "verbatim" | "verbatim*" | "comment" | "lstlisting") {
                            let end_pat = format!("\\end{{{env}}}");
                            let body_start = close_excl;
                            let body_end = src[body_start..]
                                .find(&end_pat)
                                .map(|rel| body_start + rel)
                                .unwrap_or(len);
                            for b in &mut out[body_start..body_end] {
                                if *b != b'\n' {
                                    *b = b' ';
                                }
                            }
                            i = (body_end + end_pat.len()).min(len);
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }

    #[expect(
        clippy::expect_used,
        reason = "only ASCII comment bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("mask_tex_comments preserves valid UTF-8")
}

fn parse_balanced_group(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<(usize, usize)> {
    if start >= bytes.len() || bytes[start] != open {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        let escaped = (open == b'{' || open == b'[') && is_escaped_by_backslashes(bytes, i);
        if !escaped {
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some((start, i + 1));
                }
            }
        }
        i += 1;
    }
    None
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_hws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

fn parse_tex_cs(masked: &str, bs_pos: usize) -> Option<(&str, usize)> {
    let bytes = masked.as_bytes();
    if bs_pos >= bytes.len() || bytes[bs_pos] != b'\\' {
        return None;
    }
    let next = bs_pos + 1;
    if next >= bytes.len() {
        return None;
    }
    if bytes[next].is_ascii_alphabetic() || bytes[next] == b'@' {
        let mut end = next + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'@') {
            end += 1;
        }
        Some((&masked[bs_pos..end], end))
    } else {
        let ch_len = masked[next..].chars().next()?.len_utf8();
        let end = next + ch_len;
        Some((&masked[bs_pos..end], end))
    }
}

#[derive(Debug, Clone)]
struct TexEnvSpan {
    name: String,
    start: usize,
    inner_start: usize,
    end: usize,
}

fn collect_tex_envs(masked: &str) -> Vec<TexEnvSpan> {
    let bytes = masked.as_bytes();
    let mut stack: Vec<(String, usize, usize)> = Vec::new();
    let mut spans: Vec<TexEnvSpan> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(masked, i)
        {
            if cs == "\\begin" || cs == "\\end" {
                let j = skip_ws(bytes, after_cs);
                if let Some((_, close_excl)) = parse_balanced_group(bytes, j, b'{', b'}') {
                    let name = masked[j + 1..close_excl - 1].trim().to_string();
                    if cs == "\\begin" {
                        stack.push((name, i, close_excl));
                    } else if let Some(pos) = stack.iter().rposition(|(n, _, _)| n == &name) {
                        let (env_name, start, inner_start) = stack.remove(pos);
                        spans.push(TexEnvSpan {
                            name: env_name,
                            start,
                            inner_start,
                            end: close_excl,
                        });
                    }
                    i = close_excl;
                    continue;
                }
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    spans.sort_by_key(|s| (s.start, s.end));
    spans
}

#[derive(Debug, Clone)]
struct TexSectionHeading {
    level: u8,
    start: usize,
    end: usize,
}

fn tex_section_level(cs: &str) -> Option<u8> {
    match cs {
        "\\part" => Some(0),
        "\\chapter" => Some(1),
        "\\section" => Some(2),
        "\\subsection" => Some(3),
        "\\subsubsection" => Some(4),
        "\\paragraph" => Some(5),
        "\\subparagraph" => Some(6),
        _ => None,
    }
}

fn collect_tex_sections(masked: &str) -> Vec<TexSectionHeading> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, mut j)) = parse_tex_cs(masked, i)
        {
            if let Some(level) = tex_section_level(cs) {
                j = skip_ws(bytes, j);
                if j < bytes.len() && bytes[j] == b'*' {
                    j = skip_ws(bytes, j + 1);
                }
                if j < bytes.len()
                    && bytes[j] == b'['
                    && let Some((_, opt_end)) = parse_balanced_group(bytes, j, b'[', b']')
                {
                    j = skip_ws(bytes, opt_end);
                }
                if let Some((_, title_end)) = parse_balanced_group(bytes, j, b'{', b'}') {
                    out.push(TexSectionHeading {
                        level,
                        start: i,
                        end: title_end,
                    });
                    i = title_end;
                    continue;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

fn find_tex_labels(masked: &str, target_label: &str) -> Vec<(usize, usize)> {
    let bytes = masked.as_bytes();
    let mut matches = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(masked, i)
        {
            if cs == "\\label" {
                let j = skip_ws(bytes, after_cs);
                if let Some((_, close_excl)) = parse_balanced_group(bytes, j, b'{', b'}') {
                    let lbl = masked[j + 1..close_excl - 1].trim();
                    if lbl == target_label {
                        matches.push((i, close_excl));
                    }
                    i = close_excl;
                    continue;
                }
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    matches
}

fn tex_between_has_only_labels_or_ws(masked: &str, start: usize, end: usize) -> bool {
    let bytes = masked.as_bytes();
    let mut i = start;
    while i < end {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(masked, i)
            && matches!(cs, "\\label" | "\\index" | "\\phantomsection")
        {
            let j = skip_ws(bytes, after_cs);
            if cs == "\\phantomsection" {
                i = after_cs;
                continue;
            }
            if let Some((_, close_excl)) = parse_balanced_group(bytes, j, b'{', b'}')
                && close_excl <= end
            {
                i = close_excl;
                continue;
            }
        }
        return false;
    }
    true
}

fn proof_header_refs_label(masked: &str, span: &TexEnvSpan, target_label: &str) -> bool {
    let bytes = masked.as_bytes();
    let j = skip_ws(bytes, span.inner_start);
    if j >= span.end || bytes[j] != b'[' {
        return false;
    }
    let Some((_, opt_end)) = parse_balanced_group(bytes, j, b'[', b']') else {
        return false;
    };
    let header = &masked[j + 1..opt_end - 1];
    let hbytes = header.as_bytes();
    let mut i = 0usize;
    while i < hbytes.len() {
        if hbytes[i] == b'\\'
            && !is_escaped_by_backslashes(hbytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(header, i)
        {
            if matches!(
                cs,
                "\\ref" | "\\eqref" | "\\cref" | "\\Cref" | "\\autoref" | "\\nameref" | "\\pageref"
            ) {
                let k = skip_ws(hbytes, after_cs);
                if let Some((_, close_excl)) = parse_balanced_group(hbytes, k, b'{', b'}') {
                    let inner = header[k + 1..close_excl - 1].trim();
                    if inner.split(',').any(|part| part.trim() == target_label) {
                        return true;
                    }
                    i = close_excl;
                    continue;
                }
            } else if cs == "\\hyperref" {
                let k = skip_ws(hbytes, after_cs);
                if let Some((_, close_excl)) = parse_balanced_group(hbytes, k, b'[', b']') {
                    if header[k + 1..close_excl - 1].trim() == target_label {
                        return true;
                    }
                    i = close_excl;
                    continue;
                }
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    false
}

#[derive(Debug, Clone)]
struct TexMacroDef {
    name: String,
    raw_def: String,
    body_for_deps: String,
}

fn parse_tex_macro_name_arg(masked: &str, start: usize) -> Option<(String, usize)> {
    let bytes = masked.as_bytes();
    let j = skip_ws(bytes, start);
    if j >= bytes.len() {
        return None;
    }
    if bytes[j] == b'{' {
        let (_, close_excl) = parse_balanced_group(bytes, j, b'{', b'}')?;
        let inner = masked[j + 1..close_excl - 1].trim();
        if inner.starts_with('\\') {
            return Some((inner.to_string(), close_excl));
        }
        return None;
    }
    if bytes[j] == b'\\' {
        let (cs, end) = parse_tex_cs(masked, j)?;
        return Some((cs.to_string(), end));
    }
    None
}

#[expect(
    clippy::too_many_arguments,
    reason = "recursive TeX macro collector carries shared traversal state"
)]
fn collect_tex_macros_recursive(
    src: &str,
    masked: &str,
    limit: usize,
    current_file: &Path,
    thread_dir: Option<&Path>,
    visited: &mut BTreeSet<PathBuf>,
    depth: usize,
    out: &mut Vec<TexMacroDef>,
) {
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < limit {
        if bytes[i] == b'\\' && !is_escaped_by_backslashes(bytes, i) {
            let Some((cs, after_cs)) = parse_tex_cs(masked, i) else {
                i += 1;
                continue;
            };
            // Local `\input{...}` / `\include{...}` macro files
            if matches!(cs, "\\input" | "\\include")
                && depth < 4
                && let Some(td) = thread_dir
            {
                let j = skip_ws(bytes, after_cs);
                let (inc_raw, next_i) = if j < limit && bytes[j] == b'{' {
                    if let Some((_, close_excl)) = parse_balanced_group(bytes, j, b'{', b'}') {
                        (Some(masked[j + 1..close_excl - 1].trim()), close_excl)
                    } else {
                        (None, after_cs)
                    }
                } else {
                    let mut k = j;
                    while k < limit && !bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    let tok = masked[j..k].trim();
                    (if tok.is_empty() { None } else { Some(tok) }, k)
                };
                if let Some(inc) = inc_raw
                    && let Some(inc_path) = resolve_tex_include(current_file, td, inc)
                    && visited.insert(inc_path.clone())
                    && let Ok(inc_src) = fs::read_to_string(&inc_path)
                {
                    let inc_masked = mask_tex_comments(&inc_src);
                    collect_tex_macros_recursive(
                        &inc_src,
                        &inc_masked,
                        inc_masked.len(),
                        &inc_path,
                        thread_dir,
                        visited,
                        depth + 1,
                        out,
                    );
                }
                i = next_i;
                continue;
            }

            if let Some((def, end_pos)) =
                parse_single_tex_macro_def(src, masked, i, cs, after_cs, limit)
            {
                out.push(def);
                i = end_pos;
                continue;
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
}

fn resolve_tex_include(current_file: &Path, thread_dir: &Path, raw_inc: &str) -> Option<PathBuf> {
    let clean = raw_inc.trim();
    if clean.is_empty() || clean.starts_with('/') {
        return None;
    }
    let rel_dir = current_file
        .parent()
        .and_then(|p| p.strip_prefix(thread_dir).ok())
        .unwrap_or_else(|| Path::new(""));
    let mut candidates = Vec::new();
    let joined = rel_dir.join(clean);
    candidates.push(joined.to_string_lossy().to_string());
    if !clean.to_ascii_lowercase().ends_with(".tex") {
        candidates.push(
            rel_dir
                .join(format!("{clean}.tex"))
                .to_string_lossy()
                .to_string(),
        );
    }
    // Also allow paths relative to thread_dir directly (common when `\input{notes/macros}`)
    candidates.push(clean.to_string());
    if !clean.to_ascii_lowercase().ends_with(".tex") {
        candidates.push(format!("{clean}.tex"));
    }
    for cand in candidates {
        if let Ok(p) = safe_join(thread_dir, &cand)
            && p.is_file()
        {
            return Some(p);
        }
    }
    None
}

fn parse_single_tex_macro_def(
    src: &str,
    masked: &str,
    start: usize,
    cs: &str,
    after_cs: usize,
    limit: usize,
) -> Option<(TexMacroDef, usize)> {
    let bytes = masked.as_bytes();
    match cs {
        "\\newcommand" | "\\renewcommand" | "\\providecommand" => {
            let mut j = skip_ws(bytes, after_cs);
            if j < limit && bytes[j] == b'*' {
                j += 1;
            }
            let (name, mut k) = parse_tex_macro_name_arg(masked, j)?;
            // Optional `[nargs]` and optional `[default]`
            for _ in 0..2 {
                let t = skip_ws(bytes, k);
                if t < limit && bytes[t] == b'[' {
                    let (_, opt_end) = parse_balanced_group(bytes, t, b'[', b']')?;
                    k = opt_end;
                } else {
                    break;
                }
            }
            let body_open = skip_ws(bytes, k);
            let (_, end) = parse_balanced_group(bytes, body_open, b'{', b'}')?;
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name,
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: masked[body_open..end].to_string(),
                },
                end,
            ))
        }
        "\\NewDocumentCommand"
        | "\\RenewDocumentCommand"
        | "\\ProvideDocumentCommand"
        | "\\DeclareDocumentCommand" => {
            let (name, k) = parse_tex_macro_name_arg(masked, after_cs)?;
            let spec_open = skip_ws(bytes, k);
            let (_, spec_end) = parse_balanced_group(bytes, spec_open, b'{', b'}')?;
            let body_open = skip_ws(bytes, spec_end);
            let (_, end) = parse_balanced_group(bytes, body_open, b'{', b'}')?;
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name,
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: masked[body_open..end].to_string(),
                },
                end,
            ))
        }
        "\\DeclareMathOperator" => {
            let mut j = skip_ws(bytes, after_cs);
            if j < limit && bytes[j] == b'*' {
                j += 1;
            }
            let (name, k) = parse_tex_macro_name_arg(masked, j)?;
            let body_open = skip_ws(bytes, k);
            let (_, end) = parse_balanced_group(bytes, body_open, b'{', b'}')?;
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name,
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: masked[body_open..end].to_string(),
                },
                end,
            ))
        }
        "\\DeclarePairedDelimiter" => {
            let (name, k) = parse_tex_macro_name_arg(masked, after_cs)?;
            let l_open = skip_ws(bytes, k);
            let (_, l_end) = parse_balanced_group(bytes, l_open, b'{', b'}')?;
            let r_open = skip_ws(bytes, l_end);
            let (_, end) = parse_balanced_group(bytes, r_open, b'{', b'}')?;
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name,
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: masked[l_open..end].to_string(),
                },
                end,
            ))
        }
        "\\DeclarePairedDelimiterX" | "\\DeclarePairedDelimiterXPP" => {
            let (name, mut k) = parse_tex_macro_name_arg(masked, after_cs)?;
            let t = skip_ws(bytes, k);
            if t < limit && bytes[t] == b'[' {
                let (_, opt_end) = parse_balanced_group(bytes, t, b'[', b']')?;
                k = opt_end;
            }
            let group_count = if cs == "\\DeclarePairedDelimiterX" {
                3
            } else {
                5
            };
            let first_group = skip_ws(bytes, k);
            for _ in 0..group_count {
                let g_open = skip_ws(bytes, k);
                let (_, g_end) = parse_balanced_group(bytes, g_open, b'{', b'}')?;
                k = g_end;
            }
            if k > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name,
                    raw_def: src[start..k].trim().to_string(),
                    body_for_deps: masked[first_group..k].to_string(),
                },
                k,
            ))
        }
        "\\def" | "\\edef" | "\\gdef" | "\\xdef" => {
            let j = skip_ws(bytes, after_cs);
            if j >= limit || bytes[j] != b'\\' {
                return None;
            }
            let (name_str, mut k) = parse_tex_cs(masked, j)?;
            // Parameter text up to unescaped `{` (staying on reasonable span before next `\def`/`\begin`)
            while k < limit && bytes[k] != b'{' {
                if bytes[k] == b'\n' && k + 1 < limit && bytes[k + 1] == b'\n' {
                    return None;
                }
                k += 1;
            }
            let (_, end) = parse_balanced_group(bytes, k, b'{', b'}')?;
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name: name_str.to_string(),
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: masked[k..end].to_string(),
                },
                end,
            ))
        }
        "\\let" => {
            let j = skip_ws(bytes, after_cs);
            if j >= limit || bytes[j] != b'\\' {
                return None;
            }
            let (name_str, mut k) = parse_tex_cs(masked, j)?;
            k = skip_hws(bytes, k);
            if k < limit && bytes[k] == b'=' {
                k = skip_hws(bytes, k + 1);
            }
            if k >= limit {
                return None;
            }
            let (dep_body, end) = if bytes[k] == b'\\' {
                let (rhs, rhs_end) = parse_tex_cs(masked, k)?;
                (rhs.to_string(), rhs_end)
            } else {
                let ch_len = masked[k..].chars().next()?.len_utf8();
                (masked[k..k + ch_len].to_string(), k + ch_len)
            };
            if end > limit {
                return None;
            }
            Some((
                TexMacroDef {
                    name: name_str.to_string(),
                    raw_def: src[start..end].trim().to_string(),
                    body_for_deps: dep_body,
                },
                end,
            ))
        }
        _ => None,
    }
}

fn scan_tex_control_sequences(masked: &str) -> Vec<String> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, end)) = parse_tex_cs(masked, i)
        {
            out.push(cs.to_string());
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

fn filter_transitive_tex_macros(
    defs: &[TexMacroDef],
    target_masked: &str,
    proof_masked: Option<&str>,
) -> String {
    if defs.is_empty() {
        return String::new();
    }
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (idx, d) in defs.iter().enumerate() {
        by_name.entry(d.name.as_str()).or_default().push(idx);
    }
    let mut worklist: VecDeque<String> = VecDeque::new();
    let mut expanded: BTreeSet<String> = BTreeSet::new();
    let mut needed: BTreeSet<usize> = BTreeSet::new();

    for cs in scan_tex_control_sequences(target_masked) {
        worklist.push_back(cs);
    }
    if let Some(pm) = proof_masked {
        for cs in scan_tex_control_sequences(pm) {
            worklist.push_back(cs);
        }
    }

    while let Some(cs) = worklist.pop_front() {
        if !expanded.insert(cs.clone()) {
            continue;
        }
        if let Some(indices) = by_name.get(cs.as_str()) {
            for &idx in indices {
                if needed.insert(idx) {
                    for dep_cs in scan_tex_control_sequences(&defs[idx].body_for_deps) {
                        if !expanded.contains(&dep_cs) {
                            worklist.push_back(dep_cs);
                        }
                    }
                }
            }
        }
    }

    needed
        .into_iter()
        .map(|idx| defs[idx].raw_def.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_tex_fragment(
    path_str: &str,
    file_path: PathBuf,
    src: &str,
    target_label: &str,
    thread_dir: Option<&Path>,
) -> Result<ResolvedProofFile, ProofFileError> {
    let masked = mask_tex_comments(src);
    let label_hits = find_tex_labels(&masked, target_label);
    if label_hits.is_empty() {
        return Err(ProofFileError::MissingLabel {
            path: path_str.to_string(),
            label: target_label.to_string(),
        });
    }
    if label_hits.len() > 1 {
        return Err(ProofFileError::AmbiguousLabel {
            path: path_str.to_string(),
            label: target_label.to_string(),
            count: label_hits.len(),
        });
    }
    let (label_start, label_end) = label_hits[0];
    let envs = collect_tex_envs(&masked);

    // Innermost non-`document` enclosing environment covering `label_start..label_end`
    let enclosing_env = envs
        .iter()
        .filter(|e| e.name != "document" && e.start <= label_start && label_end <= e.end)
        .min_by_key(|e| e.end - e.start)
        .cloned();

    let (target_start, target_end, proof_span_opt) = if let Some(env) = enclosing_env {
        let proof_span = if env.name != "proof" && env.name != "proof*" {
            let after_ws = skip_ws(masked.as_bytes(), env.end);
            // 1. Immediate adjacent `\begin{proof}...\end{proof}`
            let immediate = envs
                .iter()
                .find(|e| (e.name == "proof" || e.name == "proof*") && e.start == after_ws)
                .cloned();
            if immediate.is_some() {
                immediate
            } else {
                // 2. Delayed `\begin{proof}[...\ref{<label>}...]`
                envs.iter()
                    .find(|e| {
                        (e.name == "proof" || e.name == "proof*")
                            && e.start >= env.end
                            && proof_header_refs_label(&masked, e, target_label)
                    })
                    .cloned()
            }
        } else {
            None
        };
        (env.start, env.end, proof_span)
    } else {
        // Section-level `\section{...}\label{...}` (or standalone paragraph fallback)
        let sections = collect_tex_sections(&masked);
        let doc_end = envs
            .iter()
            .find(|e| e.name == "document")
            .and_then(|e| masked[..e.end].rfind("\\end{document}"))
            .unwrap_or(src.len());
        let bound_end = if label_start < doc_end {
            doc_end
        } else {
            src.len()
        };
        if let Some(sec) = sections
            .iter()
            .rev()
            .find(|s| s.end <= label_start)
            .filter(|s| tex_between_has_only_labels_or_ws(&masked, s.end, label_start))
        {
            let next_sec_start = sections
                .iter()
                .find(|s| s.start > sec.end && s.level <= sec.level)
                .map(|s| s.start)
                .unwrap_or(bound_end);
            let limit = next_sec_start.min(bound_end).max(sec.end);
            let appendix_pos = if sec.level <= 2 {
                masked[sec.end..limit]
                    .find("\\appendix")
                    .map(|rel| sec.end + rel)
            } else {
                None
            };
            let end = limit.min(appendix_pos.unwrap_or(limit)).max(sec.start);
            (sec.start, end, None)
        } else {
            // Standalone labeled block bounded by blank lines / section / `\end{document}`
            let para_start = masked[..label_start]
                .rfind("\n\n")
                .map(|p| p + 2)
                .unwrap_or(0);
            let search_end = bound_end.max(label_end);
            let para_end = masked[label_end..search_end]
                .find("\n\n")
                .map(|rel| label_end + rel)
                .unwrap_or(search_end);
            (para_start, para_end.max(para_start), None)
        }
    };

    let target_body = src[target_start..target_end].trim().to_string();
    let target_masked = &masked[target_start..target_end];
    let proof_body = proof_span_opt
        .as_ref()
        .map(|ps| src[ps.start..ps.end].trim().to_string());
    let proof_masked = proof_span_opt.as_ref().map(|ps| &masked[ps.start..ps.end]);

    let mut macro_defs = Vec::new();
    let mut visited = BTreeSet::new();
    visited.insert(file_path.clone());
    collect_tex_macros_recursive(
        src,
        &masked,
        target_start,
        &file_path,
        thread_dir,
        &mut visited,
        0,
        &mut macro_defs,
    );
    let preamble_macros = filter_transitive_tex_macros(&macro_defs, target_masked, proof_masked);

    Ok(ResolvedProofFile {
        file_path,
        path_str: path_str.to_string(),
        fragment: Some(target_label.to_string()),
        preamble_macros,
        target_body,
        proof_body,
    })
}

// ============================================================================
// Typst masking, label extraction, proof pairing, and transitive `#let`/`#import`
// ============================================================================

/// Mask Typst line comments (`//`), nested block comments (`/* ... */`), raw blocks (`` `...` ``),
/// and double-quoted string interiors with ASCII spaces while preserving byte length and `\n`.
pub(crate) fn mask_typst_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        // Line comment `// ... \n`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        // Nested block comment `/* ... */`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out[i] = b' ';
            out[i + 1] = b' ';
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            continue;
        }
        // Raw backtick spans (inline `` `...` `` or fenced ```` ```...``` ````)
        if bytes[i] == b'`' {
            let mut ticks = 0usize;
            while i + ticks < len && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let body_start = i + ticks;
            let mut k = body_start;
            let mut found_end = len;
            while k < len {
                if bytes[k] == b'`' {
                    let mut close_ticks = 0usize;
                    while k + close_ticks < len && bytes[k + close_ticks] == b'`' {
                        close_ticks += 1;
                    }
                    if close_ticks >= ticks {
                        found_end = k;
                        k += close_ticks;
                        break;
                    }
                    k += close_ticks;
                } else {
                    k += 1;
                }
            }
            for b in &mut out[body_start..found_end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            i = k;
            continue;
        }
        // String literal `"..."`
        if bytes[i] == b'"' {
            i += 1;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < len {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    if bytes[i + 1] != b'\n' {
                        out[i + 1] = b' ';
                    }
                    i += 2;
                    continue;
                }
                if bytes[i] != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        i += 1;
    }

    #[expect(
        clippy::expect_used,
        reason = "only ASCII comment bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("mask_typst_comments preserves valid UTF-8")
}

fn is_typst_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn find_typst_label_attachments(masked: &str, target_label: &str) -> Vec<(usize, usize)> {
    let needle = format!("<{target_label}>");
    let bytes = masked.as_bytes();
    let mut hits = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = masked[search_from..].find(&needle) {
        let start = search_from + rel;
        let end = start + needle.len();
        search_from = end;

        // Exclude selector / argument usages such as `ref(<lbl>)`, `query(<lbl>)`, `target: <lbl>`, `let x = <lbl>`
        let mut p = start;
        while p > 0 && matches!(bytes[p - 1], b' ' | b'\t' | b'\r' | b'\n') {
            p -= 1;
        }
        if p == 0 {
            continue;
        }
        let prev = bytes[p - 1];
        if matches!(prev, b'(' | b',' | b':' | b'=') {
            continue;
        }
        // Also ensure `<lbl>` isn't followed immediately by an identifier char
        if end < bytes.len() && is_typst_ident_char(bytes[end]) {
            continue;
        }
        hits.push((start, end));
    }
    hits
}

fn match_open_backward(bytes: &[u8], close_idx: usize, open: u8, close: u8) -> Option<usize> {
    if bytes[close_idx] != close {
        return None;
    }
    let mut depth = 0usize;
    let mut i = close_idx;
    loop {
        if bytes[i] == close {
            depth += 1;
        } else if bytes[i] == open {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn typst_heading_level(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let eqs = trimmed.bytes().take_while(|&b| b == b'=').count();
    if eqs > 0
        && trimmed
            .as_bytes()
            .get(eqs)
            .is_some_and(|b| b.is_ascii_whitespace())
    {
        Some(eqs)
    } else {
        None
    }
}

fn parse_typst_call_forward(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if i >= bytes.len() || bytes[i] != b'#' {
        return None;
    }
    i += 1;
    let ident_start = i;
    while i < bytes.len() && (is_typst_ident_char(bytes[i]) || bytes[i] == b'.') {
        i += 1;
    }
    if i == ident_start {
        return None;
    }
    let mut end = i;
    loop {
        let j = skip_hws(bytes, end);
        if j < bytes.len() && bytes[j] == b'(' {
            let (_, ce) = parse_balanced_group(bytes, j, b'(', b')')?;
            end = ce;
        } else if j < bytes.len() && bytes[j] == b'[' {
            let (_, ce) = parse_balanced_group(bytes, j, b'[', b']')?;
            end = ce;
        } else {
            break;
        }
    }
    if end > i { Some(end) } else { None }
}

#[derive(Debug, Clone)]
struct TypstDef {
    /// Names exported by this `#let` or `#import` (empty + `always_include` for wildcard `#import ...: *`).
    names: Vec<String>,
    always_include: bool,
    raw_def: String,
    dep_scan: String,
}

fn collect_typst_defs(src: &str, masked: &str, limit: usize) -> Vec<TypstDef> {
    let bytes = masked.as_bytes();
    let mut defs = Vec::new();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;

    while i < limit {
        let b = bytes[i];
        if brace_depth == 0 && bracket_depth == 0 && paren_depth == 0 && b == b'#' {
            let line_start = masked[..i].rfind('\n').map(|p| p + 1).unwrap_or(0);
            if masked[line_start..i].trim().is_empty() {
                if masked[i..limit].starts_with("#let")
                    && masked
                        .as_bytes()
                        .get(i + 4)
                        .is_some_and(|c| c.is_ascii_whitespace())
                {
                    if let Some((def, end)) = parse_typst_let(src, masked, i, limit) {
                        defs.push(def);
                        i = end;
                        continue;
                    }
                } else if masked[i..limit].starts_with("#import")
                    && masked
                        .as_bytes()
                        .get(i + 7)
                        .is_some_and(|c| c.is_ascii_whitespace())
                {
                    let (def, end) = parse_typst_import(src, masked, i, limit);
                    defs.push(def);
                    i = end;
                    continue;
                }
            }
        }
        match b {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    defs
}

fn scan_typst_stmt_end(bytes: &[u8], start: usize, limit: usize) -> usize {
    let mut i = start;
    let mut bd = 0usize;
    let mut kd = 0usize;
    let mut pd = 0usize;
    while i < limit {
        match bytes[i] {
            b'{' => bd += 1,
            b'}' => bd = bd.saturating_sub(1),
            b'[' => kd += 1,
            b']' => kd = kd.saturating_sub(1),
            b'(' => pd += 1,
            b')' => pd = pd.saturating_sub(1),
            b'\n' | b';' if bd == 0 && kd == 0 && pd == 0 => {
                // Check if statement ended cleanly (not dangling `=` or `,`)
                let before = String::from_utf8_lossy(&bytes[start..i]);
                let trimmed = before.trim_end();
                if !trimmed.ends_with('=') && !trimmed.ends_with(',') && !trimmed.ends_with(':') {
                    return if bytes[i] == b';' { i + 1 } else { i };
                }
            }
            _ => {}
        }
        i += 1;
    }
    limit
}

fn parse_typst_let(
    src: &str,
    masked: &str,
    start: usize,
    limit: usize,
) -> Option<(TypstDef, usize)> {
    let bytes = masked.as_bytes();
    let mut j = skip_hws(bytes, start + 4);
    let name_start = j;
    while j < limit && is_typst_ident_char(bytes[j]) {
        j += 1;
    }
    if j == name_start {
        return None;
    }
    let name = masked[name_start..j].to_string();
    let end = scan_typst_stmt_end(bytes, start, limit);
    Some((
        TypstDef {
            names: vec![name],
            always_include: false,
            raw_def: src[start..end].trim().to_string(),
            dep_scan: masked[j..end].to_string(),
        },
        end,
    ))
}

fn parse_typst_import(src: &str, masked: &str, start: usize, limit: usize) -> (TypstDef, usize) {
    let bytes = masked.as_bytes();
    let end = scan_typst_stmt_end(bytes, start, limit);
    let raw = src[start..end].trim().to_string();
    let masked_stmt = &masked[start..end];
    if let Some((_, after_colon)) = masked_stmt.split_once(':') {
        let items = after_colon.trim().trim_end_matches(';');
        if items.contains('*') {
            return (
                TypstDef {
                    names: Vec::new(),
                    always_include: true,
                    raw_def: raw,
                    dep_scan: String::new(),
                },
                end,
            );
        }
        let mut names = Vec::new();
        for part in items.split(',') {
            let p = part.trim();
            let alias = p.split_once(" as ").map(|(_, a)| a.trim()).unwrap_or(p);
            if !alias.is_empty() {
                names.push(alias.to_string());
            }
        }
        return (
            TypstDef {
                names,
                always_include: false,
                raw_def: raw,
                dep_scan: String::new(),
            },
            end,
        );
    }
    // Module import `#import "foo.typ"` or `#import "foo.typ" as bar`
    let mut names = Vec::new();
    if let Some((_, alias)) = raw.split_once(" as ") {
        let a = alias.trim().trim_end_matches(';');
        if !a.is_empty() {
            names.push(a.to_string());
        }
    } else if let Some(q1) = raw.find('"')
        && let Some(q2_rel) = raw[q1 + 1..].find('"')
    {
        let mod_path = &raw[q1 + 1..q1 + 1 + q2_rel];
        if let Some(stem) = Path::new(mod_path).file_stem().and_then(|s| s.to_str()) {
            names.push(stem.to_string());
        }
    }
    let always_include = names.is_empty();
    (
        TypstDef {
            names,
            always_include,
            raw_def: raw,
            dep_scan: String::new(),
        },
        end,
    )
}

fn scan_typst_identifiers(masked: &str) -> Vec<String> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let s = i;
            i += 1;
            while i < bytes.len() && is_typst_ident_char(bytes[i]) {
                i += 1;
            }
            out.push(masked[s..i].to_string());
        } else {
            i += 1;
        }
    }
    out
}

fn filter_transitive_typst_defs(
    defs: &[TypstDef],
    target_masked: &str,
    proof_masked: Option<&str>,
) -> String {
    if defs.is_empty() {
        return String::new();
    }
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut needed: BTreeSet<usize> = BTreeSet::new();
    for (idx, d) in defs.iter().enumerate() {
        if d.always_include {
            needed.insert(idx);
        }
        for n in &d.names {
            by_name.entry(n.as_str()).or_default().push(idx);
        }
    }

    let mut worklist: VecDeque<String> = VecDeque::new();
    let mut expanded: BTreeSet<String> = BTreeSet::new();
    for id in scan_typst_identifiers(target_masked) {
        worklist.push_back(id);
    }
    if let Some(pm) = proof_masked {
        for id in scan_typst_identifiers(pm) {
            worklist.push_back(id);
        }
    }

    while let Some(id) = worklist.pop_front() {
        if !expanded.insert(id.clone()) {
            continue;
        }
        if let Some(indices) = by_name.get(id.as_str()) {
            for &idx in indices {
                if needed.insert(idx) {
                    for dep in scan_typst_identifiers(&defs[idx].dep_scan) {
                        if !expanded.contains(&dep) {
                            worklist.push_back(dep);
                        }
                    }
                }
            }
        }
    }

    needed
        .into_iter()
        .map(|idx| defs[idx].raw_def.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_typst_fragment(
    path_str: &str,
    file_path: PathBuf,
    src: &str,
    raw_fragment: &str,
) -> Result<ResolvedProofFile, ProofFileError> {
    let target_label = raw_fragment
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    if target_label.is_empty() {
        return Err(ProofFileError::InvalidPath(format!(
            "empty Typst label in `{path_str}#{raw_fragment}`"
        )));
    }
    let masked = mask_typst_comments(src);
    let hits = find_typst_label_attachments(&masked, target_label);
    if hits.is_empty() {
        return Err(ProofFileError::MissingLabel {
            path: path_str.to_string(),
            label: target_label.to_string(),
        });
    }
    if hits.len() > 1 {
        return Err(ProofFileError::AmbiguousLabel {
            path: path_str.to_string(),
            label: target_label.to_string(),
            count: hits.len(),
        });
    }
    let (label_start, label_end) = hits[0];
    let bytes = masked.as_bytes();

    // Find the element immediately before `<label>`
    let mut prev_end = label_start;
    while prev_end > 0 && bytes[prev_end - 1].is_ascii_whitespace() {
        prev_end -= 1;
    }

    let mut is_heading = false;
    let mut is_proof_call = false;
    let (target_start, target_end) = if prev_end > 0 && matches!(bytes[prev_end - 1], b']' | b')') {
        let mut cursor = prev_end;
        // Walk back across chained `[...]` and `(...)` call arguments
        while cursor > 0 && matches!(bytes[cursor - 1], b']' | b')') {
            let (open, close) = if bytes[cursor - 1] == b']' {
                (b'[', b']')
            } else {
                (b'(', b')')
            };
            let Some(op) = match_open_backward(bytes, cursor - 1, open, close) else {
                break;
            };
            cursor = op;
            while cursor > 0 && matches!(bytes[cursor - 1], b' ' | b'\t') {
                cursor -= 1;
            }
        }
        // Walk back across leading `#?ident(.ident)*`
        let ident_end = cursor;
        while cursor > 0 && (is_typst_ident_char(bytes[cursor - 1]) || bytes[cursor - 1] == b'.') {
            cursor -= 1;
        }
        let call_name = masked[cursor..ident_end].trim();
        #[expect(
            clippy::case_sensitive_file_extension_comparisons,
            reason = "Typst qualified function name, not a file extension"
        )]
        let is_qualified_proof = call_name.ends_with(".proof");
        if call_name == "proof" || is_qualified_proof {
            is_proof_call = true;
        }
        if cursor > 0 && bytes[cursor - 1] == b'#' {
            cursor -= 1;
        }
        (cursor, label_end)
    } else if prev_end > 0 && bytes[prev_end - 1] == b'$' {
        // Attached to math block `$ ... $ <eq:1>`
        let mut cur = prev_end - 1;
        let open_pos = if cur > 0 {
            cur -= 1;
            let mut found = None;
            loop {
                if bytes[cur] == b'$' && !is_escaped_by_backslashes(bytes, cur) {
                    found = Some(cur);
                    break;
                }
                if cur == 0 {
                    break;
                }
                cur -= 1;
            }
            found.unwrap_or(0)
        } else {
            0
        };
        (open_pos, label_end)
    } else {
        // Check if label is on (or immediately after) a Typst heading `= Title <sec:main>`
        let line_start = masked[..label_start]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(0);
        let line_end = masked[label_end..]
            .find('\n')
            .map(|r| label_end + r)
            .unwrap_or(src.len());
        let line_str = &masked[line_start..line_end];
        let heading_info = if let Some(lvl) = typst_heading_level(line_str) {
            Some((line_start, line_end, lvl))
        } else if masked[line_start..label_start].trim().is_empty() && line_start > 0 {
            // Label on line right below heading
            let prev_line_end = line_start - 1;
            let prev_line_start = masked[..prev_line_end]
                .rfind('\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            typst_heading_level(&masked[prev_line_start..prev_line_end])
                .map(|lvl| (prev_line_start, line_end, lvl))
        } else {
            None
        };
        if let Some((h_start, h_end, lvl)) = heading_info {
            is_heading = true;
            // Scan forward line-by-line until next heading of level <= lvl
            let mut sec_end = src.len();
            let mut pos = (h_end + 1).min(src.len());
            while pos < src.len() {
                let nl = masked[pos..]
                    .find('\n')
                    .map(|r| pos + r)
                    .unwrap_or(src.len());
                if let Some(next_lvl) = typst_heading_level(&masked[pos..nl])
                    && next_lvl <= lvl
                {
                    sec_end = pos;
                    break;
                }
                pos = (nl + 1).min(src.len());
            }
            (h_start, sec_end)
        } else {
            let para_start = masked[..label_start]
                .rfind("\n\n")
                .map(|p| p + 2)
                .unwrap_or(0);
            (para_start, label_end)
        }
    };

    // Optional immediately following `#proof[...]` for theorem-like calls
    let proof_span = if !is_heading && !is_proof_call {
        let after = skip_ws(bytes, target_end);
        if masked[after..].starts_with("#proof")
            && masked
                .as_bytes()
                .get(after + 6)
                .is_some_and(|c| matches!(c, b'[' | b'(' | b' ' | b'\t'))
        {
            parse_typst_call_forward(bytes, after).map(|end| (after, end))
        } else {
            None
        }
    } else {
        None
    };

    let target_body = src[target_start..target_end].trim().to_string();
    let target_masked = &masked[target_start..target_end];
    let proof_body = proof_span.map(|(s, e)| src[s..e].trim().to_string());
    let proof_masked = proof_span.map(|(s, e)| &masked[s..e]);

    let defs = collect_typst_defs(src, &masked, target_start);
    let preamble_macros = filter_transitive_typst_defs(&defs, target_masked, proof_masked);

    Ok(ResolvedProofFile {
        file_path,
        path_str: path_str.to_string(),
        fragment: Some(target_label.to_string()),
        preamble_macros,
        target_body,
        proof_body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn tex_fragment_extracts_theorem_paired_proof_and_only_transitive_macros() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        fs::write(
            dir.path().join("notes/macros.tex"),
            "\\newcommand{\\BaseField}{\\mathbb{Q}}\n\\newcommand{\\UnusedInc}{\\mathbb{Z}}\n",
        )
        .unwrap();
        let tex = r#"\documentclass{article}
\input{macros}
\newcommand*{\Ring}{\BaseField[x]}
\DeclareMathOperator{\Spec}{Spec}
\newcommand{\Unrelated}{\mathbb{C}}
\begin{document}
% \begin{theorem}\label{thm:main} commented duplicate should be ignored! \end{theorem}
\begin{verbatim}
\label{thm:main}
\end{verbatim}
\begin{theorem}\label{thm:main}
Every prime ideal in $\Spec(\Ring)$ is generated by an irreducible polynomial.
\end{theorem}
\begin{proof}
Because $\BaseField$ is a field, $\Ring$ is a PID; hence every prime ideal is principal.
\end{proof}
\begin{lemma}\label{lem:other}
Completely unrelated lemma using $\Unrelated$.
\end{lemma}
\end{document}
"#;
        fs::write(dir.path().join("notes/paper.tex"), tex).unwrap();

        let res = resolve_proof_file(dir.path(), "notes/paper.tex#thm:main").unwrap();
        assert!(
            res.target_body
                .contains("\\begin{theorem}\\label{thm:main}")
        );
        assert!(res.proof_body.as_deref().unwrap().contains("is a PID"));
        assert!(res.preamble_macros.contains("\\BaseField"));
        assert!(res.preamble_macros.contains("\\Ring"));
        assert!(res.preamble_macros.contains("\\Spec"));
        assert!(
            !res.preamble_macros.contains("\\Unrelated"),
            "unrelated preamble macro must not enter transitive closure: {}",
            res.preamble_macros
        );
        assert!(!res.preamble_macros.contains("\\UnusedInc"));

        // Editing an unrelated macro or sibling lemma must NOT change thm:main's Merkle hash!
        let h1 = res.merkle_hash_token();
        let tex2 = tex
            .replace("\\mathbb{C}", "\\mathbb{R}")
            .replace("Completely unrelated lemma", "Edited sibling lemma");
        fs::write(dir.path().join("notes/paper.tex"), &tex2).unwrap();
        let res2 = resolve_proof_file(dir.path(), "notes/paper.tex#thm:main").unwrap();
        assert_eq!(h1, res2.merkle_hash_token());

        // Editing a transitively referenced macro (\BaseField inside macros.tex) MUST change the hash!
        fs::write(
            dir.path().join("notes/macros.tex"),
            "\\newcommand{\\BaseField}{\\mathbb{F}_p}\n\\newcommand{\\UnusedInc}{\\mathbb{Z}}\n",
        )
        .unwrap();
        let res3 = resolve_proof_file(dir.path(), "notes/paper.tex#thm:main").unwrap();
        assert_ne!(h1, res3.merkle_hash_token());
    }

    #[test]
    fn tex_delayed_proof_backslash_parity_duplicate_and_section_bounds() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        let tex = r#"\begin{document}
\section{First}\label{sec:first}
Line with escaped \% \label{thm:real} is live, while \\% \label{thm:real} is commented!
\begin{theorem}\label{thm:delayed}
Delayed statement.
\end{theorem}
\begin{remark}Intervening remark.\end{remark}
\begin{proof}[Proof of Theorem~\ref{thm:delayed}]
Here is the delayed proof body with enough detail.
\end{proof}
\section{Second}\label{sec:second}
Second section text.
\end{document}
"#;
        fs::write(dir.path().join("notes/doc.tex"), tex).unwrap();

        let delayed = resolve_proof_file(dir.path(), "notes/doc.tex#thm:delayed").unwrap();
        assert!(
            delayed
                .proof_body
                .as_deref()
                .unwrap()
                .contains("Here is the delayed proof body")
        );

        let sec = resolve_proof_file(dir.path(), "notes/doc.tex#sec:first").unwrap();
        assert!(sec.target_body.contains("\\section{First}"));
        assert!(!sec.target_body.contains("\\section{Second}"));

        // `\%` is literal percent, so first `\label{thm:real}` is live; `\\%` starts a comment, so second is masked!
        let real = resolve_proof_file(dir.path(), "notes/doc.tex#thm:real");
        assert!(real.is_ok(), "got {real:?}");

        // Duplicate live labels must fail with AmbiguousLabel
        let dup = "\\begin{theorem}\\label{thm:dup}A\\end{theorem}\n\\begin{theorem}\\label{thm:dup}B\\end{theorem}\n";
        fs::write(dir.path().join("notes/dup.tex"), dup).unwrap();
        let err = resolve_proof_file(dir.path(), "notes/dup.tex#thm:dup").unwrap_err();
        assert!(matches!(
            err,
            ProofFileError::AmbiguousLabel { count: 2, .. }
        ));
        assert_eq!(err.merkle_sentinel(), "AMBIGUOUS_LABEL");
    }

    #[test]
    fn typst_fragment_ignores_selector_args_and_extracts_transitive_lets() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        let typ = r#"#let base = $QQ$
#let ring = $base[x]$
#let unused = $CC$

/* #theorem[commented] <thm:one> */
As shown in #ref(<thm:one>), see also query(<thm:one>).

#theorem[Every prime ideal in #ring is principal.] <thm:one>
#proof[Since #base is a field, #ring is Euclidean.]

= Next Section <sec:next>
Unrelated body using #unused.
"#;
        fs::write(dir.path().join("notes/main.typ"), typ).unwrap();

        let res = resolve_proof_file(dir.path(), "notes/main.typ#thm:one").unwrap();
        assert!(res.target_body.contains("#theorem[Every prime ideal"));
        assert!(res.proof_body.as_deref().unwrap().contains("is Euclidean"));
        assert!(res.preamble_macros.contains("#let base"));
        assert!(res.preamble_macros.contains("#let ring"));
        assert!(!res.preamble_macros.contains("#let unused"));

        let sec = resolve_proof_file(dir.path(), "notes/main.typ#sec:next").unwrap();
        assert!(sec.target_body.contains("= Next Section"));
        assert!(sec.preamble_macros.contains("#let unused"));
        assert!(!sec.preamble_macros.contains("#let base"));
    }

    #[test]
    fn literal_hash_filename_takes_precedence_over_fragment_split() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        fs::write(dir.path().join("notes/draft#1.tex"), "Literal file body").unwrap();

        let res = resolve_proof_file(dir.path(), "notes/draft#1.tex").unwrap();
        assert_eq!(res.fragment, None);
        assert_eq!(res.path_str, "notes/draft#1.tex");
        assert_eq!(res.target_body, "Literal file body");
    }

    #[test]
    fn non_ascii_verb_delimiter_and_post_end_document_labels_never_panic() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("notes")).unwrap();
        let tex = r"\documentclass{article}
\begin{document}
\begin{theorem}\label{thm:verb}
Using \verb§\label{thm:verb} αβ§ does not duplicate labels or panic.
\end{theorem}
\end{document}

\section{Parked}\label{sec:after}
Scratch notes after end document.

Standalone trailing note\label{note:after}
";
        fs::write(dir.path().join("notes/unicode_verb.tex"), tex).unwrap();

        let v = resolve_proof_file(dir.path(), "notes/unicode_verb.tex#thm:verb").unwrap();
        assert!(v.target_body.contains("\\verb§\\label{thm:verb} αβ§"));

        let sec_after = resolve_proof_file(dir.path(), "notes/unicode_verb.tex#sec:after").unwrap();
        assert!(sec_after.target_body.contains("Parked"));

        let note_after =
            resolve_proof_file(dir.path(), "notes/unicode_verb.tex#note:after").unwrap();
        assert!(note_after.target_body.contains("Standalone trailing note"));
    }
}
