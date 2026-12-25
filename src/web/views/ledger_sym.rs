use crate::markdown::render_markdown_with_math;

fn strip_single_p_wrapper(html: &str) -> &str {
    let t = html.trim();
    if let Some(rest) = t.strip_prefix("<p>")
        && let Some(inner) = rest.strip_suffix("</p>")
        && !inner.contains("<p>")
    {
        return inner;
    }
    t
}

/// Skip optional horizontal whitespace and inline TeX spacing commands (`\,`, `\;`, `\:`, `\!`,
/// `\ `, `\quad`, `\qquad`) starting at `idx`, returning the next byte index.
fn skip_tex_spacing(bytes: &[u8], mut idx: usize) -> usize {
    let n = bytes.len();
    loop {
        while idx < n && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx + 1 < n && bytes[idx] == b'\\' {
            let next = bytes[idx + 1];
            if matches!(next, b',' | b';' | b':' | b'!' | b' ') {
                idx += 2;
                continue;
            }
            if bytes[idx..].starts_with(b"\\qquad")
                && (idx + 6 == n || !bytes[idx + 6].is_ascii_alphabetic())
            {
                idx += 6;
                continue;
            }
            if bytes[idx..].starts_with(b"\\quad")
                && (idx + 5 == n || !bytes[idx + 5].is_ascii_alphabetic())
            {
                idx += 5;
                continue;
            }
        }
        break;
    }
    idx
}

/// Split an inline TeX math body on depth-0 `,` or `;` separators so multi-symbol lists
/// (e.g. `G_k(q, u), G_{k_1,\dots,k_r}(q, u_1,\dots,u_r), F_k(q, u)`) become separate
/// KaTeX spans that wrap cleanly onto new lines without breaking inside argument lists.
fn split_top_level_math_separators(tex: &str) -> Vec<String> {
    let bytes = tex.as_bytes();
    let n = bytes.len();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut lr_depth = 0usize;
    let mut angle_depth = 0usize;
    let mut env_depth = 0usize;

    while i < n {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= n {
                    i += 1;
                    continue;
                }
                let nxt = bytes[i + 1];
                if nxt == b'{' {
                    brace_depth += 1;
                    i += 2;
                } else if nxt == b'}' {
                    brace_depth = brace_depth.saturating_sub(1);
                    i += 2;
                } else if nxt.is_ascii_alphabetic() {
                    let cmd_start = i + 1;
                    let mut j = cmd_start;
                    while j < n && bytes[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    let cmd = &tex[cmd_start..j];
                    match cmd {
                        "left" | "right" => {
                            if cmd == "left" {
                                lr_depth += 1;
                            } else {
                                lr_depth = lr_depth.saturating_sub(1);
                            }
                            let mut k = j;
                            while k < n && bytes[k].is_ascii_whitespace() {
                                k += 1;
                            }
                            if k < n {
                                if bytes[k] == b'\\' {
                                    k += 1;
                                    if k < n && bytes[k].is_ascii_alphabetic() {
                                        while k < n && bytes[k].is_ascii_alphabetic() {
                                            k += 1;
                                        }
                                    } else if k < n {
                                        k += 1;
                                    }
                                } else {
                                    k += 1;
                                }
                            }
                            i = k;
                            continue;
                        }
                        "begin" => env_depth += 1,
                        "end" => env_depth = env_depth.saturating_sub(1),
                        "langle" | "lfloor" | "lceil" | "lvert" | "lVert" => angle_depth += 1,
                        "rangle" | "rfloor" | "rceil" | "rvert" | "rVert" => {
                            angle_depth = angle_depth.saturating_sub(1);
                        }
                        _ => {}
                    }
                    i = j;
                } else {
                    i += 2;
                }
            }
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
            }
            b'(' | b'[' => {
                paren_depth += 1;
                i += 1;
            }
            b')' | b']' => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
            }
            b',' | b';'
                if brace_depth == 0
                    && paren_depth == 0
                    && lr_depth == 0
                    && angle_depth == 0
                    && env_depth == 0 =>
            {
                let after = skip_tex_spacing(bytes, i + 1);
                if after < n {
                    let piece = tex[start..=i].trim();
                    if !piece.is_empty() {
                        out.push(piece.to_string());
                    }
                    start = after;
                    i = after;
                } else {
                    i += 1;
                }
            }
            _ => {
                i += 1;
            }
        }
    }

    let tail = tex[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// Rewrite inline `$...$` spans containing depth-0 comma/semicolon lists into space-separated
/// inline `$...$` spans so KaTeX tokens can wrap cleanly onto new lines.
fn split_inline_math_lists(line: &str) -> String {
    let bytes = line.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(line.len() + 16);
    let mut i = 0usize;

    while i < n {
        if bytes[i] == b'\\' && i + 1 < n {
            let next_len = line[i + 1..].chars().next().map_or(0, char::len_utf8);
            let end = i + 1 + next_len;
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < n && bytes[i + 1] == b'$' {
                if let Some(rel_end) = line[i + 2..].find("$$") {
                    let end = i + 2 + rel_end + 2;
                    out.push_str(&line[i..end]);
                    i = end;
                    continue;
                }
                out.push_str(&line[i..]);
                break;
            }
            let mut j = i + 1;
            let mut close = None;
            while j < n {
                if bytes[j] == b'\\' && j + 1 < n {
                    let next_len = line[j + 1..].chars().next().map_or(0, char::len_utf8);
                    j += 1 + next_len;
                    continue;
                }
                if bytes[j] == b'$' {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = close {
                let inner = &line[i + 1..end];
                let parts = split_top_level_math_separators(inner);
                if parts.len() > 1 {
                    for (idx, part) in parts.iter().enumerate() {
                        if idx > 0 {
                            out.push(' ');
                        }
                        out.push('$');
                        out.push_str(part);
                        out.push('$');
                    }
                } else {
                    out.push_str(&line[i..=end]);
                }
                i = end + 1;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Render a convention's symbol cell: honors explicit newlines (one `<div class="conv-sym-line">`
/// per non-empty line) and splits comma/semicolon-separated inline math lists into breakable
/// KaTeX spans so multi-symbol entries wrap cleanly onto new lines.
pub(crate) fn render_convention_symbol_html(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() <= 1 {
        let one = lines.first().copied().unwrap_or(raw);
        let rewritten = split_inline_math_lists(one);
        return render_markdown_with_math(&rewritten);
    }
    let mut out = String::new();
    for line in lines {
        let rewritten = split_inline_math_lists(line);
        let rendered = render_markdown_with_math(&rewritten);
        out.push_str(r#"<div class="conv-sym-line">"#);
        out.push_str(strip_single_p_wrapper(&rendered));
        out.push_str("</div>");
    }
    out
}

/// Replace unescaped `#1`..`#9` macro parameter slots with `{\bullet}` for standalone KaTeX preview.
pub(super) fn substitute_tex_arg_placeholders(e: &str) -> String {
    let mut preview = String::with_capacity(e.len());
    let bytes = e.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            preview.push('\\');
            let next_ch = e[i + 1..].chars().next().unwrap_or(' ');
            preview.push(next_ch);
            i += 1 + next_ch.len_utf8();
        } else if bytes[i] == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'#' {
            preview.push_str("##");
            i += 2;
        } else if bytes[i] == b'#' && i + 1 < bytes.len() && (b'1'..=b'9').contains(&bytes[i + 1]) {
            preview.push_str("{\\bullet}");
            i += 2;
        } else {
            let ch = e[i..].chars().next().unwrap_or(' ');
            preview.push(ch);
            i += ch.len_utf8();
        }
    }
    preview
}

/// Render a convention's compact symbol glyph, falling back to `$exp$` (with `{\bullet}` for `#1..#9`)
/// whenever `symbol` is omitted on a macro-backed entry.
pub(super) fn render_convention_entry_symbol_html(
    cv: &crate::model::Convention,
    key: &str,
) -> String {
    if cv.symbol.trim().is_empty()
        && let Some((_cmd, exp)) = cv.effective_tex_macro(key)
    {
        let preview = substitute_tex_arg_placeholders(&exp);
        return render_convention_symbol_html(&format!("${preview}$"));
    }
    render_convention_symbol_html(&cv.display_symbol(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_top_level_symbol_lists_without_breaking_nested_commas() {
        assert_eq!(
            split_inline_math_lists(r"$G_k(q, u), G_{k_1,\dots,k_r}(q, u_1,\dots,u_r), F_k(q, u)$"),
            r"$G_k(q, u),$ $G_{k_1,\dots,k_r}(q, u_1,\dots,u_r),$ $F_k(q, u)$"
        );
        assert_eq!(
            split_inline_math_lists(r"$\mathbf{c}(\mu) = (c_0, \dots, c_{t-1}),\, \Lambda_t$"),
            r"$\mathbf{c}(\mu) = (c_0, \dots, c_{t-1}),$ $\Lambda_t$"
        );
        assert_eq!(
            split_inline_math_lists(r"$\left(a, b\right), \{x, y\}, \langle u, v \rangle$"),
            r"$\left(a, b\right),$ $\{x, y\},$ $\langle u, v \rangle$"
        );
    }

    #[test]
    fn preserves_single_symbol_and_environments() {
        assert_eq!(
            split_inline_math_lists(r"$G_p = \mathrm{Cay}(\mathrm{SL}_2(\mathbb{F}_p), S)$"),
            r"$G_p = \mathrm{Cay}(\mathrm{SL}_2(\mathbb{F}_p), S)$"
        );
        assert_eq!(
            split_inline_math_lists(r"$\begin{pmatrix} a, b \end{pmatrix}$"),
            r"$\begin{pmatrix} a, b \end{pmatrix}$"
        );
    }

    #[test]
    fn renders_multiline_symbols_as_stacked_lines() {
        let html = render_convention_symbol_html("$G_k(q, u)$\n$F_k(q, u)$");
        assert_eq!(html.matches(r#"<div class="conv-sym-line">"#).count(), 2);
        assert!(html.contains("$G_k(q, u)$"));
        assert!(html.contains("$F_k(q, u)$"));
    }

    #[test]
    fn substitute_tex_arg_placeholders_handles_non_ascii_after_backslash() {
        assert_eq!(
            substitute_tex_arg_placeholders(r"\α + #1 + \ #2"),
            r"\α + {\bullet} + \ {\bullet}"
        );
    }
}
