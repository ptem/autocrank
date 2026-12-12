use crate::workspace::Workspace;
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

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
    render_markdown_inner(input, None)
}

/// Render Markdown safely to HTML with KaTeX math protection AND nLab-style `[[slug]]` wiki-links
/// resolved against `ws` and `active_thread`:
/// - `[[card-slug]]` / `[[card-slug|label]]`
/// - `[[other-thread/card-slug]]` / `[[other-thread/card-slug|label]]`
/// - `[[source#excerpt]]` / `[[source#excerpt|label]]`
/// - `[[source]]` / `[[source|label]]`
///
/// Math spans (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) and code spans/fences are skipped so
/// formal power series rings such as `$\mathbb{Z}_p[[T]]$` are never touched.
pub fn render_markdown_in_workspace(input: &str, ws: &Workspace, active_thread: &str) -> String {
    render_markdown_inner(input, Some((ws, active_thread)))
}

/// Allowlist-filter Markdown link and image URLs to block `javascript:`, `vbscript:`,
/// `data:image/svg+xml`, control-character obfuscation, and unsafe schemes.
fn sanitize_markdown_url(dest: &str, is_image: bool) -> Option<String> {
    let trimmed = dest.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    if !is_image && trimmed.starts_with('#') {
        return Some(trimmed.to_string());
    }
    if trimmed.starts_with("//") {
        return None;
    }
    let first_delim = trimmed.find([':', '/', '?', '#']);
    let has_scheme = first_delim.is_some_and(|idx| trimmed.as_bytes()[idx] == b':');
    if !has_scheme {
        return Some(trimmed.to_string());
    }
    let scheme_end = first_delim?;
    let scheme = trimmed[..scheme_end].to_ascii_lowercase();
    if is_image {
        if scheme == "data" {
            let low = trimmed.to_ascii_lowercase();
            let raster = low.starts_with("data:image/png;")
                || low.starts_with("data:image/jpeg;")
                || low.starts_with("data:image/jpg;")
                || low.starts_with("data:image/gif;")
                || low.starts_with("data:image/webp;")
                || low.starts_with("data:image/avif;");
            return raster.then(|| trimmed.to_string());
        }
        return None;
    }
    match scheme.as_str() {
        "http" | "https" | "mailto" => Some(trimmed.to_string()),
        _ => None,
    }
}

fn restore_raw_slots(
    text: &str,
    sentinel: &str,
    math_slots: &[(String, String)],
    wiki_slots: &[(String, String)],
) -> String {
    if !text.contains(sentinel) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find(sentinel) {
        let start = pos + rel;
        out.push_str(&text[pos..start]);
        let after_prefix = start + sentinel.len();
        if let Some((kind, idx, end)) = parse_slot_marker(text, after_prefix) {
            let raw = match kind {
                b'M' => math_slots.get(idx).map(|(r, _)| r.as_str()),
                b'W' => wiki_slots.get(idx).map(|(r, _)| r.as_str()),
                _ => None,
            };
            if let Some(r) = raw {
                out.push_str(r);
                pos = end;
                continue;
            }
        }
        out.push_str(sentinel);
        pos = after_prefix;
    }
    out.push_str(&text[pos..]);
    out
}

fn parse_slot_marker(text: &str, after_prefix: usize) -> Option<(u8, usize, usize)> {
    let bytes = text.as_bytes();
    let kind = *bytes.get(after_prefix)?;
    if kind != b'M' && kind != b'W' {
        return None;
    }
    let digits_start = after_prefix + 1;
    let mut k = digits_start;
    while k < bytes.len() && bytes[k].is_ascii_digit() {
        k += 1;
    }
    if k == digits_start || bytes.get(k) != Some(&b'E') {
        return None;
    }
    let idx = text[digits_start..k].parse::<usize>().ok()?;
    Some((kind, idx, k + 1))
}

fn render_markdown_inner(input: &str, ctx: Option<(&Workspace, &str)>) -> String {
    let norm = input.replace("\r\n", "\n");
    let mut sentinel = "ACSLOT".to_string();
    while norm.contains(&sentinel) {
        sentinel.push('X');
    }
    let mut math_slots: Vec<(String, String)> = Vec::new();
    let mut wiki_slots: Vec<(String, String)> = Vec::new();
    let protected =
        protect_math_and_wikilinks(&norm, &sentinel, ctx, &mut math_slots, &mut wiki_slots);

    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let mut events: Vec<Event<'_>> = Vec::new();
    let mut link_drop_stack: Vec<bool> = Vec::new();
    let mut img_drop_stack: Vec<bool> = Vec::new();
    let mut active_link_depth = 0usize;
    let mut in_code_block = false;

    for ev in Parser::new_ext(&protected, opts) {
        match ev {
            Event::Html(h) | Event::InlineHtml(h) => {
                let raw = restore_raw_slots(&h, &sentinel, &math_slots, &wiki_slots);
                events.push(Event::Text(CowStr::Boxed(raw.into_boxed_str())));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block = true;
                events.push(Event::Start(Tag::CodeBlock(kind)));
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                events.push(Event::End(TagEnd::CodeBlock));
            }
            Event::Code(code) => {
                let raw = restore_raw_slots(&code, &sentinel, &math_slots, &wiki_slots);
                events.push(Event::Code(CowStr::Boxed(raw.into_boxed_str())));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest_raw = restore_raw_slots(&dest_url, &sentinel, &math_slots, &wiki_slots);
                let title_raw = restore_raw_slots(&title, &sentinel, &math_slots, &wiki_slots);
                if let Some(safe_dest) = sanitize_markdown_url(&dest_raw, false) {
                    link_drop_stack.push(false);
                    active_link_depth += 1;
                    events.push(Event::Start(Tag::Link {
                        link_type,
                        dest_url: CowStr::Boxed(safe_dest.into_boxed_str()),
                        title: CowStr::Boxed(title_raw.into_boxed_str()),
                        id,
                    }));
                } else {
                    link_drop_stack.push(true);
                }
            }
            Event::End(TagEnd::Link) => {
                let dropped = link_drop_stack.pop().unwrap_or(false);
                if !dropped {
                    active_link_depth = active_link_depth.saturating_sub(1);
                    events.push(Event::End(TagEnd::Link));
                }
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest_raw = restore_raw_slots(&dest_url, &sentinel, &math_slots, &wiki_slots);
                let title_raw = restore_raw_slots(&title, &sentinel, &math_slots, &wiki_slots);
                if let Some(safe_dest) = sanitize_markdown_url(&dest_raw, true) {
                    img_drop_stack.push(false);
                    events.push(Event::Start(Tag::Image {
                        link_type,
                        dest_url: CowStr::Boxed(safe_dest.into_boxed_str()),
                        title: CowStr::Boxed(title_raw.into_boxed_str()),
                        id,
                    }));
                } else {
                    img_drop_stack.push(true);
                }
            }
            Event::End(TagEnd::Image) => {
                let dropped = img_drop_stack.pop().unwrap_or(false);
                if !dropped {
                    events.push(Event::End(TagEnd::Image));
                }
            }
            Event::Text(text) => {
                if in_code_block {
                    let raw = restore_raw_slots(&text, &sentinel, &math_slots, &wiki_slots);
                    events.push(Event::Text(CowStr::Boxed(raw.into_boxed_str())));
                } else if !text.contains(&sentinel) {
                    events.push(Event::Text(text));
                } else {
                    // Single linear left-to-right pass: substituted HTML is never re-scanned.
                    let mut pos = 0usize;
                    while let Some(rel) = text[pos..].find(&sentinel) {
                        let start = pos + rel;
                        if start > pos {
                            events.push(Event::Text(CowStr::Boxed(
                                text[pos..start].to_string().into_boxed_str(),
                            )));
                        }
                        let after_prefix = start + sentinel.len();
                        if let Some((kind, idx, end)) = parse_slot_marker(&text, after_prefix) {
                            match kind {
                                b'M' => {
                                    if let Some((_, snippet)) = math_slots.get(idx) {
                                        events.push(Event::Html(CowStr::Boxed(
                                            snippet.clone().into_boxed_str(),
                                        )));
                                        pos = end;
                                        continue;
                                    }
                                }
                                b'W' => {
                                    if let Some((raw_src, snippet)) = wiki_slots.get(idx) {
                                        if active_link_depth > 0 {
                                            events.push(Event::Text(CowStr::Boxed(
                                                raw_src.clone().into_boxed_str(),
                                            )));
                                        } else {
                                            events.push(Event::Html(CowStr::Boxed(
                                                snippet.clone().into_boxed_str(),
                                            )));
                                        }
                                        pos = end;
                                        continue;
                                    }
                                }
                                _ => {}
                            }
                        }
                        events.push(Event::Text(CowStr::Boxed(
                            sentinel.clone().into_boxed_str(),
                        )));
                        pos = after_prefix;
                    }
                    if pos < text.len() {
                        events.push(Event::Text(CowStr::Boxed(
                            text[pos..].to_string().into_boxed_str(),
                        )));
                    }
                }
            }
            other => events.push(other),
        }
    }

    let mut rendered = String::new();
    html::push_html(&mut rendered, events.into_iter());
    rendered
}

fn is_valid_wikilink_target(target: &str) -> bool {
    !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'#'))
}

fn resolve_wikilink_html(raw_inner: &str, ws: &Workspace, active_thread: &str) -> Option<String> {
    let (raw_target, raw_label) = match raw_inner.split_once('|') {
        Some((t, l)) => (t.trim(), Some(l.trim())),
        None => (raw_inner.trim(), None),
    };
    if !is_valid_wikilink_target(raw_target) {
        return None;
    }
    let custom_label = raw_label.filter(|l| !l.is_empty());

    // 1. Library source#excerpt link
    if let Some((sid, ex_slug)) = raw_target.split_once('#') {
        if !sid.is_empty()
            && !ex_slug.is_empty()
            && let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug))
        {
            let href = format!("/library/{}/e/{}", escape_html(sid), escape_html(ex_slug));
            let text = custom_label.unwrap_or(ex_doc.frontmatter.title.as_str());
            let tip = format!(
                "{sid}#{ex_slug} ({}) — {}",
                ws.library
                    .effective_excerpt_status(sid, ex_slug)
                    .short_label(),
                ex_doc.frontmatter.title
            );
            return Some(format!(
                r#"<a class="wikilink wikilink-src" href="{href}" title="{tip}">{label}</a>"#,
                tip = escape_html(&tip),
                label = escape_html(text),
            ));
        }
        let shown = custom_label.unwrap_or(raw_target);
        return Some(format!(
            r#"<span class="wikilink wikilink-broken" title="Unresolved excerpt: {t}">[[{l}]]</span>"#,
            t = escape_html(raw_target),
            l = escape_html(shown),
        ));
    }

    // 2. Qualified cross-thread card link (`thread/card-slug`)
    if let Some((t_slug, c_slug)) = raw_target.split_once('/') {
        if !t_slug.is_empty()
            && !c_slug.is_empty()
            && let Some(doc) = ws.card(t_slug, c_slug)
        {
            let href = format!("/t/{}/c/{}", escape_html(t_slug), escape_html(c_slug));
            let text = custom_label.unwrap_or(doc.frontmatter.title.as_str());
            let tip = format!("{t_slug}/{c_slug} — {}", doc.frontmatter.title);
            return Some(format!(
                r#"<a class="wikilink wikilink-card" href="{href}" title="{tip}">{label}</a>"#,
                tip = escape_html(&tip),
                label = escape_html(text),
            ));
        }
        let shown = custom_label.unwrap_or(raw_target);
        return Some(format!(
            r#"<span class="wikilink wikilink-broken" title="Unresolved card: {t}">[[{l}]]</span>"#,
            t = escape_html(raw_target),
            l = escape_html(shown),
        ));
    }

    // 3. Local card in active thread (`card-slug`)
    if let Some(doc) = ws.card(active_thread, raw_target) {
        let href = format!(
            "/t/{}/c/{}",
            escape_html(active_thread),
            escape_html(raw_target)
        );
        let text = custom_label.unwrap_or(doc.frontmatter.title.as_str());
        let tip = format!("{active_thread}/{raw_target} — {}", doc.frontmatter.title);
        return Some(format!(
            r#"<a class="wikilink wikilink-card" href="{href}" title="{tip}">{label}</a>"#,
            tip = escape_html(&tip),
            label = escape_html(text),
        ));
    }

    // 4. Thread-local (`sources.toml`) or whole library source (`source-id`), matching `merkle.rs`
    if let Some(resolved) = ws.resolve_source(active_thread, raw_target) {
        let href = match resolved {
            crate::workspace::ResolvedSource::ThreadLocal(_) => {
                format!("/t/{}/ledger", escape_html(active_thread))
            }
            crate::workspace::ResolvedSource::Library(_) => {
                format!("/library/{}", escape_html(raw_target))
            }
        };
        let text = custom_label.unwrap_or(raw_target);
        let tip = format!("{raw_target} — {}", resolved.citation());
        return Some(format!(
            r#"<a class="wikilink wikilink-src" href="{href}" title="{tip}">{label}</a>"#,
            tip = escape_html(&tip),
            label = escape_html(text),
        ));
    }

    // 6. Unresolved target
    let shown = custom_label.unwrap_or(raw_target);
    Some(format!(
        r#"<span class="wikilink wikilink-broken" title="Unresolved wiki-link: {t}">[[{l}]]</span>"#,
        t = escape_html(raw_target),
        l = escape_html(shown),
    ))
}

/// A single KaTeX syntax or compatibility lint finding in Markdown or `conventions.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KatexLintWarning {
    /// 1-based line number within the scanned markdown text.
    pub line: usize,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MathDelimiterKind {
    DoubleDollar,
    Bracket,
    Paren,
    SingleDollar,
}

impl MathDelimiterKind {
    fn is_display(self) -> bool {
        matches!(self, Self::DoubleDollar | Self::Bracket)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScannedMathSpan {
    /// Full byte range including opening and closing delimiters.
    start: usize,
    end: usize,
    /// Inner math expression byte range excluding delimiters.
    inner_start: usize,
    inner_end: usize,
    kind: MathDelimiterKind,
}

fn is_escaped_backslash_parity(bytes: &[u8], idx: usize) -> bool {
    let mut bs = 0usize;
    let mut j = idx;
    while j > 0 && bytes[j - 1] == b'\\' {
        bs += 1;
        j -= 1;
    }
    bs % 2 == 1
}

/// Parse a CommonMark fenced code opener at line start `pos` (0..=3 leading spaces + >=3 `` ` `` or `~`).
/// Returns `Some((fence_byte, fence_len, line_end_after_nl))`.
fn match_fence_open(src: &str, pos: usize) -> Option<(u8, usize, usize)> {
    let bytes = src.as_bytes();
    let mut i = pos;
    let mut spaces = 0usize;
    while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    if i >= bytes.len() || !matches!(bytes[i], b'`' | b'~') {
        return None;
    }
    let ch = bytes[i];
    let mut count = 0usize;
    while i + count < bytes.len() && bytes[i + count] == ch {
        count += 1;
    }
    if count < 3 {
        return None;
    }
    let line_end = src[i + count..]
        .find('\n')
        .map(|r| i + count + r + 1)
        .unwrap_or(bytes.len());
    // CommonMark: backtick fence info string cannot contain backticks
    if ch == b'`' && bytes[i + count..line_end].contains(&b'`') {
        return None;
    }
    Some((ch, count, line_end))
}

fn match_fence_close(src: &str, pos: usize, fence_ch: u8, min_len: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = pos;
    let mut spaces = 0usize;
    while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    let mut count = 0usize;
    while i + count < bytes.len() && bytes[i + count] == fence_ch {
        count += 1;
    }
    if count < min_len {
        return None;
    }
    let mut j = i + count;
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r') {
        j += 1;
    }
    if j == bytes.len() {
        Some(j)
    } else if bytes[j] == b'\n' {
        Some(j + 1)
    } else {
        None
    }
}

/// Find matching closing inline-code backtick run of exact length `ticks` after `after_open`.
fn find_inline_code_close(bytes: &[u8], after_open: usize, ticks: usize) -> Option<usize> {
    let mut i = after_open;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut k = i;
            while k < bytes.len() && bytes[k] == b'`' {
                k += 1;
            }
            if k - i == ticks {
                return Some(k);
            }
            i = k;
        } else {
            i += 1;
        }
    }
    None
}

/// Match `right` delimiter starting at `inner_start` using the exact brace-depth and backslash
/// stepping logic of vendored `assets/vendor/auto-render.min.js`.
/// When `stop_at_blank_line` is true (inline `$...$`), stops at `\n\n` and requires the closing `$`
/// not to be preceded by ASCII whitespace or immediately followed by an ASCII digit.
fn find_auto_render_close(
    src: &str,
    inner_start: usize,
    right: &str,
    stop_at_blank_line: bool,
) -> Option<usize> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let rlen = right.len();
    let mut r = inner_start;
    let mut brace_depth: isize = 0;

    while r < n {
        if stop_at_blank_line && bytes[r] == b'\n' && r + 1 < n && bytes[r + 1] == b'\n' {
            return None;
        }
        if brace_depth <= 0 && src[r..].starts_with(right) {
            if stop_at_blank_line {
                let prev_ws = r > inner_start && bytes[r - 1].is_ascii_whitespace();
                let next_digit = r + rlen < n && bytes[r + rlen].is_ascii_digit();
                if prev_ws || next_digit {
                    r += 1;
                    continue;
                }
            }
            return Some(r);
        }
        match bytes[r] {
            b'\\' => {
                // Skip escaped next byte/char just like `auto-render.min.js` (`"\\" === ch ? r++`)
                if r + 1 < n {
                    let ch_len = src[r + 1..].chars().next().map_or(1, char::len_utf8);
                    r += 1 + ch_len;
                    continue;
                }
            }
            b'{' => brace_depth += 1,
            b'}' => brace_depth -= 1,
            _ => {}
        }
        let ch_len = src[r..].chars().next().map_or(1, char::len_utf8);
        r += ch_len;
    }
    None
}

fn line_number_at(src: &str, byte_idx: usize) -> usize {
    1 + src.as_bytes()[..byte_idx.min(src.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

fn looks_like_unclosed_tex_after_dollar(tail: &str) -> bool {
    // Stop at paragraph boundary (`\n\n`)
    let para = tail.split("\n\n").next().unwrap_or(tail);
    let trimmed = para.trim_start();
    // Ignore currency (`$100`, `$12.50`) or shell vars (`$HOME`, `$PATH`) without TeX syntax
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                    return true;
                }
            }
            b'^' | b'{' | b'}' => return true,
            b'_' => {
                // Distinguish math subscript (`a_i`, `x_{n}`) from uppercase shell variable (`$MY_VAR`)
                let prev_upper = i > 0 && bytes[i - 1].is_ascii_uppercase();
                let next_upper = i + 1 < bytes.len() && bytes[i + 1].is_ascii_uppercase();
                if !(prev_upper && next_upper) {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Scan a Markdown string for all KaTeX math spans (and optionally collect unclosed-delimiter warnings).
fn scan_markdown_math_spans(
    src: &str,
    unclosed_warnings: Option<&mut Vec<KatexLintWarning>>,
) -> Vec<ScannedMathSpan> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let mut fence: Option<(u8, usize)> = None;
    let mut warnings = unclosed_warnings;

    while i < n {
        let at_line_start = i == 0 || bytes[i - 1] == b'\n';
        if at_line_start {
            if let Some((fch, flen)) = fence {
                if let Some(after) = match_fence_close(src, i, fch, flen) {
                    fence = None;
                    i = after;
                } else {
                    i = src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n);
                }
                continue;
            }
            if let Some((fch, flen, after)) = match_fence_open(src, i) {
                fence = Some((fch, flen));
                i = after;
                continue;
            }
        }
        if fence.is_some() {
            i = src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n);
            continue;
        }

        // Inline code spans (only when properly closed so a lone backtick does not blind scanning)
        if bytes[i] == b'`' {
            let mut k = i;
            while k < n && bytes[k] == b'`' {
                k += 1;
            }
            if let Some(end) = find_inline_code_close(bytes, k, k - i) {
                i = end;
            } else {
                i = k;
            }
            continue;
        }

        // Display math `$$...$$` (never fall through to single `$` if unclosed!)
        if src[i..].starts_with("$$") && !is_escaped_backslash_parity(bytes, i) {
            if let Some(close_pos) = find_auto_render_close(src, i + 2, "$$", false) {
                spans.push(ScannedMathSpan {
                    start: i,
                    end: close_pos + 2,
                    inner_start: i + 2,
                    inner_end: close_pos,
                    kind: MathDelimiterKind::DoubleDollar,
                });
                i = close_pos + 2;
            } else {
                if let Some(ref mut w) = warnings {
                    w.push(KatexLintWarning {
                        line: line_number_at(src, i),
                        code: "unclosed_math_delimiter",
                        message: "Unclosed display math delimiter `$$`".into(),
                    });
                }
                i += 2;
            }
            continue;
        }

        // Display math `\[...\]`
        if src[i..].starts_with("\\[") && !is_escaped_backslash_parity(bytes, i) {
            if let Some(close_pos) = find_auto_render_close(src, i + 2, "\\]", false) {
                spans.push(ScannedMathSpan {
                    start: i,
                    end: close_pos + 2,
                    inner_start: i + 2,
                    inner_end: close_pos,
                    kind: MathDelimiterKind::Bracket,
                });
                i = close_pos + 2;
            } else {
                if let Some(ref mut w) = warnings {
                    w.push(KatexLintWarning {
                        line: line_number_at(src, i),
                        code: "unclosed_math_delimiter",
                        message: "Unclosed display math delimiter `\\[`".into(),
                    });
                }
                i += 2;
            }
            continue;
        }

        // Inline math `\(...\)`
        if src[i..].starts_with("\\(") && !is_escaped_backslash_parity(bytes, i) {
            if let Some(close_pos) = find_auto_render_close(src, i + 2, "\\)", false) {
                spans.push(ScannedMathSpan {
                    start: i,
                    end: close_pos + 2,
                    inner_start: i + 2,
                    inner_end: close_pos,
                    kind: MathDelimiterKind::Paren,
                });
                i = close_pos + 2;
            } else {
                if let Some(ref mut w) = warnings {
                    w.push(KatexLintWarning {
                        line: line_number_at(src, i),
                        code: "unclosed_math_delimiter",
                        message: "Unclosed inline math delimiter `\\(`".into(),
                    });
                }
                i += 2;
            }
            continue;
        }

        // Inline math `$...$` (not escaped by odd backslashes, not immediately followed by whitespace or `$`)
        if bytes[i] == b'$' && !is_escaped_backslash_parity(bytes, i) {
            let next_ok = i + 1 < n && !bytes[i + 1].is_ascii_whitespace() && bytes[i + 1] != b'$';
            if next_ok {
                if let Some(close_pos) = find_auto_render_close(src, i + 1, "$", true) {
                    spans.push(ScannedMathSpan {
                        start: i,
                        end: close_pos + 1,
                        inner_start: i + 1,
                        inner_end: close_pos,
                        kind: MathDelimiterKind::SingleDollar,
                    });
                    i = close_pos + 1;
                    continue;
                } else if let Some(ref mut w) = warnings
                    && looks_like_unclosed_tex_after_dollar(&src[i + 1..])
                {
                    w.push(KatexLintWarning {
                        line: line_number_at(src, i),
                        code: "unclosed_math_delimiter",
                        message: "Possible unclosed inline math delimiter `$`".into(),
                    });
                }
            }
        }

        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }

    spans
}

fn protect_math_and_wikilinks(
    src: &str,
    sentinel: &str,
    ctx: Option<(&Workspace, &str)>,
    math_slots: &mut Vec<(String, String)>,
    wiki_slots: &mut Vec<(String, String)>,
) -> String {
    let spans = scan_markdown_math_spans(src, None);
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    let mut span_idx = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    while i < n {
        if span_idx < spans.len() && i == spans[span_idx].start {
            let sp = &spans[span_idx];
            let idx = math_slots.len();
            let raw = &src[sp.start..sp.end];
            math_slots.push((raw.to_string(), escape_html(raw)));
            out.push_str(&format!("{sentinel}M{idx}E"));
            i = sp.end;
            span_idx += 1;
            continue;
        }
        while span_idx < spans.len() && spans[span_idx].start < i {
            span_idx += 1;
        }

        let at_line_start = i == 0 || bytes[i - 1] == b'\n';
        if at_line_start {
            if let Some((fch, flen)) = fence {
                if let Some(after) = match_fence_close(src, i, fch, flen) {
                    out.push_str(&src[i..after]);
                    fence = None;
                    i = after;
                } else {
                    let next = src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n);
                    out.push_str(&src[i..next]);
                    i = next;
                }
                continue;
            }
            if let Some((fch, flen, after)) = match_fence_open(src, i) {
                out.push_str(&src[i..after]);
                fence = Some((fch, flen));
                i = after;
                continue;
            }
        }
        if fence.is_some() {
            let next = src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n);
            out.push_str(&src[i..next]);
            i = next;
            continue;
        }

        if bytes[i] == b'`' {
            let mut k = i;
            while k < n && bytes[k] == b'`' {
                k += 1;
            }
            let end = find_inline_code_close(bytes, k, k - i).unwrap_or(k);
            out.push_str(&src[i..end]);
            i = end;
            continue;
        }

        // nLab-style wiki-links [[target]] / [[target|label]] (skip when backslash-escaped)
        if let Some((ws, active_thread)) = ctx
            && src[i..].starts_with("[[")
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(rel_end) = src[i + 2..].find("]]")
        {
            let inner = &src[i + 2..i + 2 + rel_end];
            if !inner.contains('\n')
                && !inner.contains('[')
                && !inner.contains(']')
                && let Some(html_link) = resolve_wikilink_html(inner, ws, active_thread)
            {
                let idx = wiki_slots.len();
                let raw_wiki = &src[i..i + 2 + rel_end + 2];
                wiki_slots.push((raw_wiki.to_string(), html_link));
                out.push_str(&format!("{sentinel}W{idx}E"));
                i = i + 2 + rel_end + 2;
                continue;
            }
        }

        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ============================================================================
// Deterministic KaTeX v0.16.11 syntax linter (shared by `check` and hooks)
// ============================================================================

/// Exact environment allowlist supported by vendored `assets/vendor/katex.min.js` (v0.16.11).
const KATEX_SUPPORTED_ENVS: &[&str] = &[
    "array",
    "darray",
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "matrix*",
    "pmatrix*",
    "bmatrix*",
    "Bmatrix*",
    "vmatrix*",
    "Vmatrix*",
    "smallmatrix",
    "subarray",
    "cases",
    "dcases",
    "rcases",
    "drcases",
    "align",
    "align*",
    "aligned",
    "split",
    "gathered",
    "gather",
    "gather*",
    "alignat",
    "alignat*",
    "alignedat",
    "equation",
    "equation*",
    "CD",
];

/// Environments that KaTeX v0.16.11 rejects inside inline math (`$...$` / `\(...\)`).
const KATEX_DISPLAY_ONLY_ENVS: &[&str] = &[
    "align",
    "align*",
    "split",
    "gather",
    "gather*",
    "alignat",
    "alignat*",
    "equation",
    "equation*",
    "CD",
];

/// Spacing / internal commands that KaTeX v0.16.11 rejects immediately before `^` or `_`.
const KATEX_SCRIPT_FORBIDDEN_ATOMS: &[&str] = &[
    "\\,",
    "\\!",
    "\\:",
    "\\;",
    "\\thinspace",
    "\\medspace",
    "\\thickspace",
    "\\negthinspace",
    "\\negmedspace",
    "\\negthickspace",
    "\\enskip",
    "\\quad",
    "\\qquad",
    "\\hspace",
    "\\hspace*",
    "\\relax",
];

fn parse_math_cs(src: &str, bs_pos: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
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
        Some((&src[bs_pos..end], end))
    } else {
        let ch_len = src[next..].chars().next()?.len_utf8();
        Some((&src[bs_pos..next + ch_len], next + ch_len))
    }
}

fn find_balanced_braces_in_math(src: &str, open_pos: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if open_pos >= bytes.len() || bytes[open_pos] != b'{' {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_pos;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 < bytes.len() {
                let ch_len = src[i + 1..].chars().next().map_or(1, char::len_utf8);
                i += 1 + ch_len;
                continue;
            }
        } else if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    None
}

fn find_balanced_brackets_in_math(src: &str, open_pos: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if open_pos >= bytes.len() || bytes[open_pos] != b'[' {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_pos;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 1 < bytes.len() {
                let ch_len = src[i + 1..].chars().next().map_or(1, char::len_utf8);
                i += 1 + ch_len;
                continue;
            }
        } else if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    None
}

fn is_text_mode_command(cs: &str) -> bool {
    matches!(
        cs,
        "\\text"
            | "\\textrm"
            | "\\textbf"
            | "\\textit"
            | "\\texttt"
            | "\\textsf"
            | "\\textnormal"
            | "\\textmd"
            | "\\textup"
            | "\\hbox"
            | "\\mbox"
            | "\\tag"
            | "\\label"
            | "\\ref"
            | "\\eqref"
            | "\\url"
            | "\\htmlId"
            | "\\htmlClass"
            | "\\htmlStyle"
    )
}

fn is_single_braced_arg_math_cmd(cs: &str) -> bool {
    matches!(
        cs,
        "\\mathbb"
            | "\\mathcal"
            | "\\mathfrak"
            | "\\mathscr"
            | "\\mathrm"
            | "\\mathbf"
            | "\\mathit"
            | "\\mathsf"
            | "\\mathtt"
            | "\\boldsymbol"
            | "\\bm"
            | "\\operatorname"
            | "\\hat"
            | "\\bar"
            | "\\tilde"
            | "\\vec"
            | "\\dot"
            | "\\ddot"
            | "\\overline"
            | "\\underline"
            | "\\widehat"
            | "\\widetilde"
            | "\\sqrt"
            | "\\text"
            | "\\textrm"
            | "\\textbf"
            | "\\textit"
            | "\\texttt"
            | "\\textsf"
            | "\\textnormal"
            | "\\hbox"
            | "\\mbox"
            | "\\phantom"
            | "\\hphantom"
            | "\\vphantom"
            | "\\cancel"
            | "\\boxed"
            | "\\mathord"
            | "\\mathrel"
            | "\\mathbin"
            | "\\mathop"
            | "\\mathopen"
            | "\\mathclose"
            | "\\mathpunct"
            | "\\mathinner"
    )
}

fn is_two_braced_arg_math_cmd(cs: &str) -> bool {
    matches!(
        cs,
        "\\frac"
            | "\\dfrac"
            | "\\tfrac"
            | "\\cfrac"
            | "\\binom"
            | "\\dbinom"
            | "\\tbinom"
            | "\\overset"
            | "\\underset"
            | "\\stackrel"
            | "\\textcolor"
            | "\\colorbox"
            | "\\href"
    )
}

#[derive(Debug, Clone, Copy, Default)]
struct ScriptFrame {
    has_sup: bool,
    has_sub: bool,
    sup_from_prime_only: bool,
    last_forbidden_atom: Option<&'static str>,
}

/// Lint a single raw KaTeX math expression (without outer delimiters), attributing line offsets
/// relative to `base_line` (1-based).
pub fn lint_katex_math_expr(
    expr: &str,
    display_mode: bool,
    base_line: usize,
) -> Vec<KatexLintWarning> {
    let mut warnings = Vec::new();
    lint_math_slice(expr, display_mode, base_line, &mut warnings);
    warnings
}

#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
fn lint_math_slice(
    expr: &str,
    display_mode: bool,
    base_line: usize,
    warnings: &mut Vec<KatexLintWarning>,
) {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut brace_depth: usize = 0;
    let mut frames: Vec<ScriptFrame> = vec![ScriptFrame::default()];
    let mut left_stack: Vec<(usize, usize)> = Vec::new(); // (brace_depth, byte_offset)
    let mut env_stack: Vec<(String, usize)> = Vec::new(); // (env_name, byte_offset)

    let line_at = |offset: usize| -> usize {
        base_line
            + bytes[..offset.min(n)]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
    };

    while i < n {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // TeX line comment inside display/multiline math (`%...\n`)
        if b == b'%' {
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Grouping braces `{` and `}`
        if b == b'{' {
            brace_depth += 1;
            frames.push(ScriptFrame::default());
            i += 1;
            continue;
        }
        if b == b'}' {
            if brace_depth == 0 {
                warnings.push(KatexLintWarning {
                    line: line_at(i),
                    code: "unbalanced_braces",
                    message: "Unmatched closing brace `}` in math expression".into(),
                });
            } else {
                // Any `\left` opened inside this brace group must be closed before `}`
                while let Some(&(l_depth, l_pos)) = left_stack.last() {
                    if l_depth == brace_depth {
                        left_stack.pop();
                        warnings.push(KatexLintWarning {
                            line: line_at(l_pos),
                            code: "unmatched_left_right",
                            message:
                                "Unclosed `\\left` inside `{...}` group without matching `\\right`"
                                    .into(),
                        });
                    } else {
                        break;
                    }
                }
                brace_depth -= 1;
                frames.pop();
                // Closing `{...}` itself becomes a fresh base atom in the parent frame
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame::default();
                }
            }
            i += 1;
            continue;
        }

        // Prime `'`
        if b == b'\'' {
            let start_i = i;
            while i < n && bytes[i] == b'\'' {
                i += 1;
            }
            if let Some(top) = frames.last_mut() {
                if let Some(forb) = top.last_forbidden_atom {
                    warnings.push(KatexLintWarning {
                        line: line_at(start_i),
                        code: "script_after_spacing",
                        message: format!(
                            "Prime `'` directly after spacing/internal command `{forb}` fails in KaTeX (insert `{{}}` before `'`)"
                        ),
                    });
                    top.last_forbidden_atom = None;
                } else if top.has_sup && !top.sup_from_prime_only {
                    warnings.push(KatexLintWarning {
                        line: line_at(start_i),
                        code: "double_superscript",
                        message: "Double superscript (prime `'` after an existing superscript `^`) fails in KaTeX".into(),
                    });
                } else {
                    top.has_sup = true;
                    top.sup_from_prime_only = true;
                }
            }
            continue;
        }

        // Superscript `^` or Subscript `_`
        if b == b'^' || b == b'_' {
            let is_sup = b == b'^';
            let script_pos = i;
            if let Some(top) = frames.last_mut() {
                if let Some(forb) = top.last_forbidden_atom {
                    warnings.push(KatexLintWarning {
                        line: line_at(script_pos),
                        code: "script_after_spacing",
                        message: format!(
                            "`{}` directly after spacing/internal command `{forb}` fails in KaTeX (use `{forb}{{}}{}` instead)",
                            b as char, b as char
                        ),
                    });
                    top.last_forbidden_atom = None;
                } else if is_sup {
                    if top.has_sup && !top.sup_from_prime_only {
                        warnings.push(KatexLintWarning {
                            line: line_at(script_pos),
                            code: "double_superscript",
                            message: "Double superscript (`a^b^c` or `a'_1^2`) fails in KaTeX; group as `{a^b}^c`".into(),
                        });
                    }
                    top.has_sup = true;
                    top.sup_from_prime_only = false;
                } else {
                    if top.has_sub {
                        warnings.push(KatexLintWarning {
                            line: line_at(script_pos),
                            code: "double_subscript",
                            message:
                                "Double subscript (`a_b_c`) fails in KaTeX; group as `{a_b}_c`"
                                    .into(),
                        });
                    }
                    top.has_sub = true;
                    top.sup_from_prime_only = false;
                }
            }

            // Consume the script argument cleanly so its tokens do NOT reset the base atom's script state!
            let mut j = i + 1;
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= n || bytes[j] == b'}' {
                warnings.push(KatexLintWarning {
                    line: line_at(script_pos),
                    code: "missing_script_arg",
                    message: format!("Missing argument after `{}` in math expression", b as char),
                });
                i = j;
                continue;
            }
            if bytes[j] == b'{' {
                if let Some(end_g) = find_balanced_braces_in_math(expr, j) {
                    lint_math_slice(&expr[j + 1..end_g - 1], display_mode, line_at(j), warnings);
                    i = end_g;
                } else {
                    warnings.push(KatexLintWarning {
                        line: line_at(j),
                        code: "unbalanced_braces",
                        message: "Unclosed `{` brace in math script argument".into(),
                    });
                    i = n;
                }
                continue;
            }
            if bytes[j] == b'\\'
                && let Some((arg_cs, mut after_arg_cs)) = parse_math_cs(expr, j)
            {
                if arg_cs == "\\sqrt" {
                    let k = skip_ascii_ws(bytes, after_arg_cs);
                    if k < n
                        && bytes[k] == b'['
                        && let Some(be) = find_balanced_brackets_in_math(expr, k)
                    {
                        after_arg_cs = be;
                    }
                }
                if is_single_braced_arg_math_cmd(arg_cs) {
                    let k = skip_ascii_ws(bytes, after_arg_cs);
                    if k < n
                        && bytes[k] == b'{'
                        && let Some(ge) = find_balanced_braces_in_math(expr, k)
                    {
                        if !is_text_mode_command(arg_cs) {
                            lint_math_slice(
                                &expr[k + 1..ge - 1],
                                display_mode,
                                line_at(k),
                                warnings,
                            );
                        }
                        after_arg_cs = ge;
                    }
                } else if is_two_braced_arg_math_cmd(arg_cs) {
                    for _ in 0..2 {
                        let k = skip_ascii_ws(bytes, after_arg_cs);
                        if k < n
                            && bytes[k] == b'{'
                            && let Some(ge) = find_balanced_braces_in_math(expr, k)
                        {
                            lint_math_slice(
                                &expr[k + 1..ge - 1],
                                display_mode,
                                line_at(k),
                                warnings,
                            );
                            after_arg_cs = ge;
                        }
                    }
                }
                i = after_arg_cs;
                continue;
            }
            // Single non-whitespace character argument (e.g. `a^2`, `x_i`)
            let ch_len = expr[j..].chars().next().map_or(1, char::len_utf8);
            i = j + ch_len;
            continue;
        }

        // Control sequences (`\...`)
        if b == b'\\' {
            let Some((cs, after_cs)) = parse_math_cs(expr, i) else {
                i += 1;
                continue;
            };

            // `\limits` / `\nolimits` preserve the current operator's script frame
            if matches!(cs, "\\limits" | "\\nolimits") {
                i = after_cs;
                continue;
            }

            // `\verb<d>...<d>`
            if cs == "\\verb" {
                let mut k = after_cs;
                if k < n && bytes[k] == b'*' {
                    k += 1;
                }
                if let Some(delim) = expr[k..].chars().next() {
                    k += delim.len_utf8();
                    while let Some(ch) = expr[k..].chars().next() {
                        k += ch.len_utf8();
                        if ch == delim {
                            break;
                        }
                    }
                    i = k;
                } else {
                    i = k;
                }
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame::default();
                }
                continue;
            }

            // `\left` and `\right` exact boundary matching
            if cs == "\\left" {
                let k = skip_ascii_ws(bytes, after_cs);
                if k >= n || bytes[k] == b'}' {
                    warnings.push(KatexLintWarning {
                        line: line_at(i),
                        code: "unmatched_left_right",
                        message: "`\\left` is missing its delimiter token".into(),
                    });
                    i = after_cs;
                } else {
                    left_stack.push((brace_depth, i));
                    // Consume delimiter (either `\cs` like `\{`, `\langle`, or single char like `(`, `[`, `.`, `|`)
                    if bytes[k] == b'\\' {
                        i = parse_math_cs(expr, k).map_or(k + 1, |(_, e)| e);
                    } else {
                        i = k + expr[k..].chars().next().map_or(1, char::len_utf8);
                    }
                }
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame::default();
                }
                continue;
            }
            if cs == "\\right" {
                let k = skip_ascii_ws(bytes, after_cs);
                if k >= n || bytes[k] == b'}' {
                    warnings.push(KatexLintWarning {
                        line: line_at(i),
                        code: "unmatched_left_right",
                        message: "`\\right` is missing its delimiter token".into(),
                    });
                    i = after_cs;
                } else {
                    match left_stack.last().copied() {
                        Some((l_depth, _)) if l_depth == brace_depth => {
                            left_stack.pop();
                        }
                        _ => {
                            warnings.push(KatexLintWarning {
                                line: line_at(i),
                                code: "unmatched_left_right",
                                message: "Unmatched `\\right` without matching `\\left` in the same group".into(),
                            });
                        }
                    }
                    if bytes[k] == b'\\' {
                        i = parse_math_cs(expr, k).map_or(k + 1, |(_, e)| e);
                    } else {
                        i = k + expr[k..].chars().next().map_or(1, char::len_utf8);
                    }
                }
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame::default();
                }
                continue;
            }

            // `\begin{env}` and `\end{env}`
            if cs == "\\begin" || cs == "\\end" {
                let k = skip_ascii_ws(bytes, after_cs);
                if k < n
                    && bytes[k] == b'{'
                    && let Some(ge) = find_balanced_braces_in_math(expr, k)
                {
                    let env_name = expr[k + 1..ge - 1].trim();
                    if cs == "\\begin" {
                        if !KATEX_SUPPORTED_ENVS.contains(&env_name) {
                            warnings.push(KatexLintWarning {
                                line: line_at(i),
                                code: "unsupported_katex_env",
                                message: format!(
                                    "Unsupported KaTeX environment `\\begin{{{env_name}}}`"
                                ),
                            });
                        } else if !display_mode && KATEX_DISPLAY_ONLY_ENVS.contains(&env_name) {
                            warnings.push(KatexLintWarning {
                                line: line_at(i),
                                code: "display_only_env_inline",
                                message: format!(
                                    "Environment `\\begin{{{env_name}}}` requires display math (`$$...$$` or `\\[...\\]`), not inline math"
                                ),
                            });
                        }
                        env_stack.push((env_name.to_string(), i));
                        // Consume column spec `{cc}` for `array`/`darray` or alignment count `{2}` for `alignat*`
                        let mut next_i = ge;
                        if matches!(env_name, "array" | "darray") {
                            let cspec = skip_ascii_ws(bytes, next_i);
                            if cspec < n
                                && bytes[cspec] == b'{'
                                && let Some(ce) = find_balanced_braces_in_math(expr, cspec)
                            {
                                next_i = ce;
                            }
                        }
                        i = next_i;
                    } else {
                        match env_stack.pop() {
                            None => {
                                warnings.push(KatexLintWarning {
                                    line: line_at(i),
                                    code: "mismatched_env",
                                    message: format!(
                                        "Unmatched `\\end{{{env_name}}}` without matching `\\begin{{{env_name}}}`"
                                    ),
                                });
                            }
                            Some((opened, _)) if opened != env_name => {
                                warnings.push(KatexLintWarning {
                                    line: line_at(i),
                                    code: "mismatched_env",
                                    message: format!(
                                        "Mismatched environment: expected `\\end{{{opened}}}`, found `\\end{{{env_name}}}`"
                                    ),
                                });
                            }
                            Some(_) => {}
                        }
                        i = ge;
                    }
                    if let Some(top) = frames.last_mut() {
                        *top = ScriptFrame::default();
                    }
                    continue;
                }
            }

            // `\hspace` / `\hspace*` consumes `{len}` and still leaves a script-forbidden atom
            if cs == "\\hspace" {
                let mut k = after_cs;
                let mut forb: &'static str = "\\hspace";
                if k < n && bytes[k] == b'*' {
                    k += 1;
                    forb = "\\hspace*";
                }
                let g = skip_ascii_ws(bytes, k);
                if g < n
                    && bytes[g] == b'{'
                    && let Some(ge) = find_balanced_braces_in_math(expr, g)
                {
                    i = ge;
                } else {
                    i = k;
                }
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame {
                        last_forbidden_atom: Some(forb),
                        ..ScriptFrame::default()
                    };
                }
                continue;
            }

            // Other spacing/internal commands forbidden immediately before `^` or `_`
            if let Some(&forb) = KATEX_SCRIPT_FORBIDDEN_ATOMS.iter().find(|&&c| c == cs) {
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame {
                        last_forbidden_atom: Some(forb),
                        ..ScriptFrame::default()
                    };
                }
                i = after_cs;
                continue;
            }

            // Text-mode commands (`\text{...}`, `\tag{...}`, `\href{url}{text}`, `\url{...}`):
            // check brace balance, skip math-mode prime/script checks on text, but still lint nested `$...$`!
            if cs == "\\href" {
                let mut cur = after_cs;
                let u = skip_ascii_ws(bytes, cur);
                if u < n
                    && bytes[u] == b'{'
                    && let Some(ue) = find_balanced_braces_in_math(expr, u)
                {
                    cur = ue;
                    let t = skip_ascii_ws(bytes, cur);
                    if t < n
                        && bytes[t] == b'{'
                        && let Some(te) = find_balanced_braces_in_math(expr, t)
                    {
                        lint_nested_math_in_text(&expr[t + 1..te - 1], line_at(t), warnings);
                        cur = te;
                    }
                }
                if let Some(top) = frames.last_mut() {
                    *top = ScriptFrame::default();
                }
                i = cur;
                continue;
            }
            if is_text_mode_command(cs) {
                let mut cur = after_cs;
                if cs == "\\tag" && cur < n && bytes[cur] == b'*' {
                    cur += 1;
                }
                let t = skip_ascii_ws(bytes, cur);
                if t < n
                    && bytes[t] == b'{'
                    && let Some(te) = find_balanced_braces_in_math(expr, t)
                {
                    if !matches!(cs, "\\url" | "\\label" | "\\ref" | "\\eqref") {
                        lint_nested_math_in_text(&expr[t + 1..te - 1], line_at(t), warnings);
                    }
                    i = te;
                    if let Some(top) = frames.last_mut() {
                        *top = ScriptFrame::default();
                    }
                    continue;
                }
            }

            // Ordinary math control sequence starts a fresh base atom
            if let Some(top) = frames.last_mut() {
                *top = ScriptFrame::default();
            }
            i = after_cs;
            continue;
        }

        // Ordinary math character starts a fresh base atom
        if let Some(top) = frames.last_mut() {
            *top = ScriptFrame::default();
        }
        let ch_len = expr[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    if brace_depth > 0 {
        warnings.push(KatexLintWarning {
            line: base_line,
            code: "unbalanced_braces",
            message: format!("Unclosed `{{` brace in math expression ({brace_depth} unclosed)"),
        });
    }
    for (_, l_pos) in left_stack {
        warnings.push(KatexLintWarning {
            line: line_at(l_pos),
            code: "unmatched_left_right",
            message: "Unclosed `\\left` without matching `\\right`".into(),
        });
    }
    for (env_name, e_pos) in env_stack {
        warnings.push(KatexLintWarning {
            line: line_at(e_pos),
            code: "mismatched_env",
            message: format!(
                "Unclosed `\\begin{{{env_name}}}` without matching `\\end{{{env_name}}}`"
            ),
        });
    }
}

fn lint_nested_math_in_text(text: &str, base_line: usize, warnings: &mut Vec<KatexLintWarning>) {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        if bytes[i] == b'$'
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(close) = find_auto_render_close(text, i + 1, "$", false)
        {
            let inner_line = base_line + bytes[..i].iter().filter(|&&b| b == b'\n').count();
            lint_math_slice(&text[i + 1..close], false, inner_line, warnings);
            i = close + 1;
            continue;
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
}

fn skip_ascii_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Deterministically lint all KaTeX math spans inside a Markdown document (cards, notes, conventions).
/// Uses the exact same code-fence, inline-code, and `auto-render` delimiter scanner as HTML rendering.
pub fn lint_katex_markdown(input: &str) -> Vec<KatexLintWarning> {
    let norm = input.replace("\r\n", "\n");
    let mut warnings = Vec::new();
    let spans = scan_markdown_math_spans(&norm, Some(&mut warnings));
    for sp in spans {
        let base_line = line_number_at(&norm, sp.inner_start);
        let inner = &norm[sp.inner_start..sp.inner_end];
        let mut span_warnings = lint_katex_math_expr(inner, sp.kind.is_display(), base_line);
        warnings.append(&mut span_warnings);
    }
    warnings.sort_by_key(|w| (w.line, w.code));
    warnings
}

/// Lint a card `.md` file that begins with `+++...+++` or `---...---` TOML frontmatter, returning
/// warnings with accurate 1-based file line numbers (skipping the frontmatter block).
pub fn lint_card_markdown_file(raw: &str) -> Vec<KatexLintWarning> {
    let norm = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (body, line_offset) = match crate::workspace::strip_frontmatter_block(&norm) {
        Ok(Some((_, body_str, offset))) => (body_str, offset),
        _ => (norm.as_str(), 0),
    };
    let mut warns = lint_katex_markdown(body);
    for w in &mut warns {
        w.line += line_offset;
    }
    warns
}

/// Lint a `ConventionsFile` (`conventions.toml` or `threads/<t>/conventions.toml`), checking
/// each symbol, definition, and optional `katex_macro` expansion.
pub fn lint_katex_conventions(conv: &crate::model::ConventionsFile) -> Vec<String> {
    let mut out = Vec::new();
    for (key, cv) in &conv.symbols {
        for w in lint_katex_markdown(&cv.symbol) {
            out.push(format!("convention `{key}` symbol: {}", w.message));
        }
        for w in lint_katex_markdown(&cv.definition) {
            out.push(format!("convention `{key}` definition: {}", w.message));
        }
        if let Some((ref cmd, ref exp)) = cv.katex_macro {
            let cmd_t = cmd.trim();
            if !cmd_t.starts_with('\\') || cmd_t.len() < 2 {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` must start with `\\` followed by a macro name"
                ));
            }
            for w in lint_katex_math_expr(exp, false, 1) {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` expansion: {}",
                    w.message
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{add_local_pdf, create_excerpt_with_body};
    use crate::model::{CardKind, ExcerptStatus, VerificationMode};
    use crate::workspace::{create_card, create_thread, init_workspace};
    use tempfile::tempdir;

    #[test]
    fn preserves_math_underscores_and_escapes_html() {
        let md = "We have $A^*_{ku} \\to A_{KU}$ and <script>alert(1)</script>.";
        let html = render_markdown_with_math(md);
        assert!(html.contains("$A^*_{ku} \\to A_{KU}$"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn resolves_wikilinks_and_skips_math_and_code() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "wiki-demo", "t1", VerificationMode::Informal).unwrap();
        create_card(
            root,
            "t1",
            "cor-twist",
            "Corollary 8.3 (Twist)",
            CardKind::Claim,
        )
        .unwrap();
        create_thread(root, "t2", "Aux", "Q?", VerificationMode::Informal).unwrap();
        create_card(root, "t2", "aux-lem", "Auxiliary Lemma", CardKind::Claim).unwrap();

        let pdf = root.join("paper.pdf");
        std::fs::write(&pdf, b"%PDF-1.4\n%stub\n").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(add_local_pdf(
            root,
            &pdf,
            Some("Kottwitz (2024)"),
            Some("kott5"),
            false,
        ))
        .unwrap();
        create_excerpt_with_body(
            root,
            "kott5",
            "Lemma 8.2",
            Some("78"),
            Some(78),
            ExcerptStatus::Verified,
            Some("Verbatim statement."),
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let md = concat!(
            "By [[cor-twist]] and [[cor-twist|Cor. 8.3]], using [[t2/aux-lem]], ",
            "[[kott5#lemma-8-2]], [[kott5|Kottwitz]], and [[missing-card]].\n",
            "Power series $\\mathbb{Z}_p[[T]]$ and `[[cor-twist]]` stay literal.\n",
            "Escape XSS [[cor-twist|<b>bad</b>]]."
        );
        let html = render_markdown_in_workspace(md, &ws, "t1");
        assert!(html.contains(r#"href="/t/t1/c/cor-twist""#));
        assert!(html.contains(">Corollary 8.3 (Twist)</a>"));
        assert!(html.contains(">Cor. 8.3</a>"));
        assert!(html.contains(r#"href="/t/t2/c/aux-lem""#));
        assert!(html.contains(">Auxiliary Lemma</a>"));
        assert!(html.contains(r#"href="/library/kott5/e/lemma-8-2""#));
        assert!(html.contains(">Lemma 8.2</a>"));
        assert!(html.contains(r#"href="/library/kott5""#));
        assert!(html.contains(">Kottwitz</a>"));
        assert!(html.contains(r#"class="wikilink wikilink-broken""#));
        assert!(html.contains("[[missing-card]]"));
        // Math power series ring & inline code are never converted
        assert!(html.contains("$\\mathbb{Z}_p[[T]]$"));
        assert!(html.contains("<code>[[cor-twist]]</code>"));
        // Label HTML is strictly escaped
        assert!(!html.contains("<b>bad</b>"));
        assert!(html.contains("&lt;b&gt;bad&lt;/b&gt;"));
    }

    #[test]
    fn katex_linter_matches_katex_0_16_11_valid_and_invalid_matrix() {
        // 1. Valid KaTeX expressions must yield ZERO warnings
        let valid_md = r#"
Valid primes and scripts: $a'^2$, $a''^2$, $a'_1$, $a_1'$, $a_1'^2$, $a^2_3$, $a_3^2$, $f'(x)^2$, $x^\mathbb{R}_0$, $a^2 {b}^3$.
Valid spacing before script: $\ ^2$, $\enspace^2$, $~^2$, $\,{}^2$.
Valid escaped braces & delimiters: $\{a, b\}$, $\left\{ x \right\}$, $\left. \frac{a}{b} \right|_0$, $\leftarrow$, $\rightarrow$.
Valid nested math inside text: $\text{if $x^2 > 0$, don't stop}$, $\href{https://example.com/a_b_c}{link}$.
Valid inline aligned: $\begin{aligned}a &= b\end{aligned}$ and $\begin{gathered}a \\ b\end{gathered}$.
Valid display environments:
$$\begin{align} a &= b \end{align}$$
\[\begin{split} a &= b \end{split}\]
$$\begin{CD} A @>f>> B \end{CD}$$
Backslash parity before closing dollar: $\text{line}\\$ and literal \$100.
Plain currency and shell vars: costs $100 and $200, range $100-$200, env $HOME and $MY_VAR.

~~~~latex
$$\begin{tikzcd} A \rar & B \end{tikzcd} \,^2 a^b^c$$
~~~~

   ```
   $a^b^c$
   ```
"#;
        let w_valid = lint_katex_markdown(valid_md);
        assert!(
            w_valid.is_empty(),
            "valid KaTeX markdown produced unexpected warnings: {w_valid:?}"
        );

        // 2. Invalid KaTeX expressions must be caught with exact codes
        for (expr, disp, expected_code) in [
            ("a^2'", false, "double_superscript"),
            ("a'_1^2", false, "double_superscript"),
            ("a^2_3^4", false, "double_superscript"),
            ("a^\\prime^2", false, "double_superscript"),
            ("a^b^c", false, "double_superscript"),
            ("a_1^2_3", false, "double_subscript"),
            ("a_b_c", false, "double_subscript"),
            ("\\,^2", false, "script_after_spacing"),
            ("\\!_1", false, "script_after_spacing"),
            ("\\hspace{1em}^2", false, "script_after_spacing"),
            ("\\hspace*{1em}_1", false, "script_after_spacing"),
            ("\\relax^2", false, "script_after_spacing"),
            (
                "\\begin{tikzcd}A \\rar & B\\end{tikzcd}",
                true,
                "unsupported_katex_env",
            ),
            (
                "\\begin{align}a&=b\\end{align}",
                false,
                "display_only_env_inline",
            ),
            (
                "\\begin{split}a&=b\\end{split}",
                false,
                "display_only_env_inline",
            ),
            (
                "\\begin{CD}A @>f>> B\\end{CD}",
                false,
                "display_only_env_inline",
            ),
            ("\\begin{pmatrix}a\\end{bmatrix}", true, "mismatched_env"),
            ("\\left( x", false, "unmatched_left_right"),
            ("{\\left( x }\\right)", false, "unmatched_left_right"),
            ("{a + b", false, "unbalanced_braces"),
            ("a + b}", false, "unbalanced_braces"),
        ] {
            let ws = lint_katex_math_expr(expr, disp, 1);
            assert!(
                ws.iter().any(|w| w.code == expected_code),
                "expected `{expected_code}` for `{expr}` (display={disp}), got {ws:?}"
            );
        }

        // 3. Unclosed display math and card frontmatter line-offset accuracy
        let card_raw = "+++\ntitle = \"Test\"\n+++\n\n## Statement\n\nBad: $\\,^2$\n\n$$x + 1\n";
        let cw = lint_card_markdown_file(card_raw);
        assert!(
            cw.iter()
                .any(|w| w.code == "script_after_spacing" && w.line == 7),
            "expected line 7 for spacing error in card, got {cw:?}"
        );
        assert!(
            cw.iter()
                .any(|w| w.code == "unclosed_math_delimiter" && w.line == 9),
            "expected line 9 for unclosed $$, got {cw:?}"
        );
    }

    #[test]
    fn unicode_math_and_non_ascii_verb_never_panic() {
        let md = "Inline $α$, display $$x ∈ X$$, arrow $$A → B$$, and \\(\\verb§αβ§ + x\\).";
        let html = render_markdown_with_math(md);
        assert!(html.contains("$α$"));
        assert!(html.contains("$$x ∈ X$$"));
        assert!(html.contains("$$A → B$$"));
        let warnings = lint_katex_markdown(md);
        assert!(
            warnings.is_empty(),
            "unexpected KaTeX warnings: {warnings:?}"
        );
        let verb_warnings = lint_katex_math_expr("\\verb§α+β§ + x", false, 1);
        assert!(
            verb_warnings.is_empty(),
            "unexpected \\verb warnings: {verb_warnings:?}"
        );
    }

    #[test]
    fn markdown_blocks_unsafe_schemes_attribute_breakout_and_exponential_slot_blowup() {
        // 1. Unsafe link and image URLs are stripped while safe links/images remain.
        let md = "[bad1](javascript:alert(1)) [bad2](java\tscript:alert(2)) [bad3](data:text/html,<script>1</script>) [ok](https://example.com) [rel](./notes/p.pdf) [frag](#sec) ![svg](data:image/svg+xml,<svg/>) ![png](data:image/png;base64,AA==)";
        let html = render_markdown_with_math(md);
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("data:text/html"));
        assert!(!html.contains("data:image/svg+xml"));
        assert!(html.contains("bad1"));
        assert!(html.contains(r#"href="https://example.com""#));
        assert!(html.contains(r#"href="./notes/p.pdf""#));
        assert!(html.contains(r##"href="#sec""##));
        assert!(html.contains(r#"src="data:image/png;base64,AA==""#));

        // 2. Literal sentinel strings in code or math do not expand or trigger exponential blowup.
        let mut bomb = String::new();
        for idx in 0..30 {
            let next = idx + 1;
            bomb.push_str(&format!(
                "$x_{idx} + ACSLOTM{next}E + ACSLOTM{next}E$ `ACSLOTM0E` "
            ));
        }
        let bomb_html = render_markdown_with_math(&bomb);
        assert!(
            bomb_html.len() < bomb.len() * 4,
            "slot substitution must remain linear (got {} bytes for {} input)",
            bomb_html.len(),
            bomb.len()
        );
        assert!(bomb_html.contains("<code>ACSLOTM0E</code>"));

        // 3. Wikilink inside link title does NOT inject raw `<a` HTML into `title="..."` attribute.
        let dir = tempfile::tempdir().unwrap();
        crate::workspace::init_workspace(
            dir.path(),
            "demo",
            "t1",
            crate::model::VerificationMode::Hybrid,
        )
        .unwrap();
        crate::workspace::create_card(
            dir.path(),
            "t1",
            "c1",
            "Claim 1",
            crate::model::CardKind::Claim,
        )
        .unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let title_md = r#"[see](https://example.com "[[c1]]") and [[c1]]"#;
        let title_html = render_markdown_in_workspace(title_md, &ws, "t1");
        assert!(
            title_html.contains(r#"title="[[c1]]""#),
            "wikilink inside attribute must remain literal text, got: {title_html}"
        );
        assert!(title_html.contains(r#"class="wikilink"#));
    }

    #[test]
    fn lint_card_frontmatter_conventions_math_branches_and_wikilink_edge_cases() {
        // 1. Frontmatter variants: `---`, trailing spaces on `+++`, and empty `+++\n+++`.
        let dash_card = "---\ntitle = \"Dash\"\n---\n\nBad: $a^b^c$\n";
        let w_dash = lint_card_markdown_file(dash_card);
        assert!(
            w_dash
                .iter()
                .any(|w| w.code == "double_superscript" && w.line == 5),
            "expected line 5 for --- card, got {w_dash:?}"
        );

        let ws_card = "\u{feff}+++   \ntitle = \"Spaces\"\n+++  \n\nBad: $a_b_c$\n";
        let w_ws = lint_card_markdown_file(ws_card);
        assert!(
            w_ws.iter()
                .any(|w| w.code == "double_subscript" && w.line == 5),
            "expected line 5 for trailing-space +++ card, got {w_ws:?}"
        );

        let empty_fm = "+++\n+++\nBad: $\\,^2$\n";
        let w_empty = lint_card_markdown_file(empty_fm);
        assert!(
            w_empty
                .iter()
                .any(|w| w.code == "script_after_spacing" && w.line == 3),
            "expected line 3 for empty frontmatter card, got {w_empty:?}"
        );

        // 2. lint_katex_conventions covers symbol, definition, macro name, and macro expansion.
        let mut conv = crate::model::ConventionsFile::default();
        conv.symbols.insert(
            "bad_all".into(),
            crate::model::Convention {
                symbol: "$a^b^c$".into(),
                definition: "See $\\,^2$".into(),
                source_notation: None,
                katex_macro: Some(("noSlash".into(), "x_1_2".into())),
            },
        );
        let cw = lint_katex_conventions(&conv);
        assert!(cw.iter().any(|m| m.contains("symbol:")), "{cw:?}");
        assert!(cw.iter().any(|m| m.contains("definition:")), "{cw:?}");
        assert!(
            cw.iter().any(|m| m.contains("must start with `\\`")),
            "{cw:?}"
        );
        assert!(cw.iter().any(|m| m.contains("expansion:")), "{cw:?}");

        // 3. Previously uncovered lint_math_slice and unclosed delimiter branches.
        for (expr, disp, expected) in [
            ("x^", false, "missing_script_arg"),
            ("{\\left}", false, "unmatched_left_right"),
            ("\\left( x \\right", false, "unmatched_left_right"),
            ("x \\right)", false, "unmatched_left_right"),
            ("\\end{pmatrix}", true, "mismatched_env"),
            ("\\begin{pmatrix} a", true, "mismatched_env"),
            ("\\text{bad $a^b^c$ here}", false, "double_superscript"),
        ] {
            let ws = lint_katex_math_expr(expr, disp, 1);
            assert!(
                ws.iter().any(|w| w.code == expected),
                "expected `{expected}` for `{expr}`, got {ws:?}"
            );
        }
        assert!(lint_katex_math_expr("\\verb|$a^b^c$| + x", false, 1).is_empty());
        for unclosed in ["\\[x + 1", "\\(x + 1", "foo $\\alpha + x^2"] {
            let ws = lint_katex_markdown(unclosed);
            assert!(
                ws.iter().any(|w| w.code == "unclosed_math_delimiter"),
                "expected unclosed_math_delimiter for `{unclosed}`, got {ws:?}"
            );
        }

        // 4. resolve_wikilink_html edge cases (local source, broken refs, escaped, fenced, empty label).
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "wiki-edge", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Card One", CardKind::Claim).unwrap();
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.loc]\ncitation = \"Local Ref (2025)\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let edge_md = concat!(
            "Local [[loc]], broken excerpt [[loc#missing]], broken xthread [[t9/nope]], ",
            "escaped \\[[c1]], empty label [[c1| ]], invalid [[bad target!!]].\n",
            "```\n[[c1]]\n```\n"
        );
        let html = render_markdown_in_workspace(edge_md, &ws, "t1");
        assert!(html.contains(r#"href="/t/t1/ledger""#));
        assert!(html.contains("[[loc#missing]]"));
        assert!(html.contains("[[t9/nope]]"));
        assert!(html.contains("[[c1]]"));
        assert!(html.contains(">Card One</a>"));
        assert!(html.contains("[[bad target!!]]"));
        assert!(html.contains("<code>[[c1]]\n</code>"));
    }
}
