pub(super) fn canonicalize_whitespace(s: &str) -> String {
    s.replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) use crate::tex_scan::strip_tex_comments;

/// Remove `\label{...}` commands (with balanced braces) so label formatting never blocks exact matching.
pub(super) fn strip_tex_labels(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if s[i..].starts_with("\\label")
            && bytes.get(i + 6).is_none_or(|b| !b.is_ascii_alphabetic())
        {
            let mut j = i + 6;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if let Some(end) = crate::tex_scan::find_balanced_delim_end(bytes, j, b'{', b'}') {
                i = end;
                continue;
            }
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip an optional leading `[title]` argument immediately after `\begin{theorem}` (balanced brackets/braces).
pub(super) fn strip_leading_opt_bracket(s: &str) -> &str {
    let trimmed = s.trim_start();
    if !trimmed.starts_with('[') {
        return trimmed;
    }
    let bytes = trimmed.as_bytes();
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' if brace_depth == 0 => bracket_depth += 1,
            b']' if brace_depth == 0 => {
                bracket_depth = bracket_depth.saturating_sub(1);
                if bracket_depth == 0 {
                    return &trimmed[i + 1..];
                }
            }
            _ => {}
        }
        i += 1;
    }
    trimmed
}

pub(super) fn read_braced_arg(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    let inner_start = i + 1;
    let mut depth = 0usize;
    let mut k = i;
    while k < bytes.len() {
        if bytes[k] == b'\\' && k + 1 < bytes.len() {
            k += 2;
            continue;
        }
        if bytes[k] == b'{' {
            depth += 1;
        } else if bytes[k] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some((s[inner_start..k].to_string(), k + 1));
            }
        }
        k += 1;
    }
    None
}

/// Strip outer trusted LaTeX theorem environments (`\begin{lemma}[...]\label{...}...\end{lemma}`)
/// at display time only so Reader/Verify/Preview/Board drawers never print raw wrapper commands.
/// Keeps `\begin{conjecture}` explicit by prefixing `**Conjecture.** `.
pub fn unwrap_tex_env_for_display(verbatim: &str) -> String {
    let trimmed = verbatim.trim();
    let Some(rest) = trimmed.strip_prefix("\\begin{") else {
        return trimmed.to_string();
    };
    let Some(close_brace) = rest.find('}') else {
        return trimmed.to_string();
    };
    let env_name = rest[..close_brace].trim();
    let end_tag = format!("\\end{{{env_name}}}");
    let Some(inner_with_opt) = rest[close_brace + 1..].strip_suffix(&end_tag) else {
        return trimmed.to_string();
    };
    let env_lower = env_name.to_ascii_lowercase();
    let is_conjecture = env_lower.contains("conj") || env_lower.contains("open");
    let is_theorem_like = is_conjecture
        || matches!(
            env_lower.trim_end_matches('*'),
            "theorem"
                | "thm"
                | "lemma"
                | "lem"
                | "proposition"
                | "prop"
                | "corollary"
                | "cor"
                | "definition"
                | "defn"
                | "def"
                | "remark"
                | "rem"
                | "claim"
                | "fact"
                | "example"
                | "ex"
                | "observation"
                | "obs"
                | "sublemma"
                | "scholium"
        );
    if !is_theorem_like {
        return trimmed.to_string();
    }
    let clean = super::clean_tex_env_inner(inner_with_opt);
    if is_conjecture {
        format!("**Conjecture.** {clean}")
    } else {
        clean
    }
}
