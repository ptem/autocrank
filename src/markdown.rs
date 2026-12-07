use pulldown_cmark::{Event, Options, Parser, html};

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render Markdown safely to HTML while preserving `$$...$$`, `$...$`, `\[...\]`, and `\(...\)`
/// verbatim (HTML-escaped) so vendored KaTeX auto-render can typeset them cleanly without
/// CommonMark mangling underscores or backslashes.
pub fn render_markdown_with_math(input: &str) -> String {
    let norm = input.replace("\r\n", "\n");
    let mut math_slots: Vec<String> = Vec::new();
    let protected = protect_math_spans(&norm, &mut math_slots);

    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    // Escape raw HTML events so user/agent markdown can never inject scripts.
    let parser = Parser::new_ext(&protected, opts).map(|ev| match ev {
        Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
        other => other,
    });

    let mut rendered = String::new();
    html::push_html(&mut rendered, parser);

    for (idx, snippet) in math_slots.iter().enumerate() {
        let token = format!("AUTOCRANKMATHSLOT{idx}END");
        rendered = rendered.replace(&token, snippet);
    }
    rendered
}

fn protect_math_spans(src: &str, slots: &mut Vec<String>) -> String {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let mut in_fenced_code = false;
    let mut in_inline_code = false;

    while i < n {
        // Track fenced code blocks ``` at line start
        if (i == 0 || bytes[i - 1] == b'\n') && src[i..].starts_with("```") {
            in_fenced_code = !in_fenced_code;
            out.push_str("```");
            i += 3;
            continue;
        }
        if in_fenced_code {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // Track inline code `...`
        if bytes[i] == b'`' {
            in_inline_code = !in_inline_code;
            out.push('`');
            i += 1;
            continue;
        }
        if in_inline_code {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Display math $$...$$
        if src[i..].starts_with("$$") {
            if let Some(rel_end) = src[i + 2..].find("$$") {
                let end = i + 2 + rel_end + 2;
                let idx = slots.len();
                slots.push(escape_html(&src[i..end]));
                out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
                i = end;
                continue;
            }
        }
        // Display math \[...\]
        if src[i..].starts_with("\\[") {
            if let Some(rel_end) = src[i + 2..].find("\\]") {
                let end = i + 2 + rel_end + 2;
                let idx = slots.len();
                slots.push(escape_html(&src[i..end]));
                out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
                i = end;
                continue;
            }
        }
        // Inline math \(...\)
        if src[i..].starts_with("\\(") {
            if let Some(rel_end) = src[i + 2..].find("\\)") {
                let end = i + 2 + rel_end + 2;
                let idx = slots.len();
                slots.push(escape_html(&src[i..end]));
                out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
                i = end;
                continue;
            }
        }
        // Inline math $...$ (single line, not preceded by \, not immediately followed by whitespace)
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            let next_ok = i + 1 < n && !bytes[i + 1].is_ascii_whitespace() && bytes[i + 1] != b'$';
            if next_ok {
                if let Some(end) = find_inline_dollar_end(src, i + 1) {
                    let idx = slots.len();
                    slots.push(escape_html(&src[i..end]));
                    out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
                    i = end;
                    continue;
                }
            }
        }

        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_inline_dollar_end(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\n' {
            return None;
        }
        if bytes[j] == b'$' && bytes[j - 1] != b'\\' && !bytes[j - 1].is_ascii_whitespace() {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_math_underscores_and_escapes_html() {
        let md = "We have $A^*_{ku} \\to A_{KU}$ and <script>alert(1)</script>.";
        let html = render_markdown_with_math(md);
        assert!(html.contains("$A^*_{ku} \\to A_{KU}$"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }
}
