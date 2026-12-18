pub(super) fn canonicalize_whitespace(s: &str) -> String {
    s.replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Strip TeX `%` comments to end-of-line while preserving escaped `\%` and line-break `\\`.
pub(super) fn strip_tex_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.replace("\r\n", "\n").split_inclusive('\n') {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '%' {
                if line.ends_with('\n') {
                    out.push('\n');
                }
                break;
            } else {
                out.push(c);
            }
        }
    }
    out
}

/// Remove `\label{...}` commands (with balanced braces) so label formatting never blocks exact matching.
pub(super) fn strip_tex_labels(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if s[i..].starts_with("\\label") {
            let after_cmd = i + 6;
            let next_ok = bytes
                .get(after_cmd)
                .is_none_or(|b| !b.is_ascii_alphabetic());
            if next_ok {
                let mut j = after_cmd;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'{') {
                    let mut depth = 0usize;
                    let mut k = j;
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
                                k += 1;
                                break;
                            }
                        }
                        k += 1;
                    }
                    if depth == 0 {
                        i = k;
                        continue;
                    }
                }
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
