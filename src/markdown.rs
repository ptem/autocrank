use crate::katex_lint::{
    advance_code_or_fence, is_escaped_backslash_parity, scan_markdown_math_spans,
};
pub use crate::katex_lint::{lint_card_markdown_file, lint_katex_conventions, lint_katex_markdown};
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

        if let Some(next_i) = advance_code_or_fence(src, i, &mut fence) {
            out.push_str(&src[i..next_i]);
            i = next_i;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::katex_lint::lint_katex_math_expr;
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
        assert!(
            lint_katex_math_expr(r"x^\href{https://example.com/a_b_c}{hi}", false, 1).is_empty(),
            "URL arg of \\href in script must not trigger double_subscript"
        );
        assert!(
            lint_katex_math_expr(r"x^\textcolor{dark_red_1}{a_1}", false, 1).is_empty(),
            "color arg of \\textcolor in script must not trigger double_subscript"
        );
        assert!(
            lint_katex_math_expr(r"x^\colorbox{light_yellow_1}{a_b_c}", false, 1).is_empty(),
            "color and text args of \\colorbox in script must not trigger math warnings"
        );
        assert!(
            lint_katex_math_expr(r"x^\href{https://example.com/a_b_c}{bad $y_1_2$}", false, 1)
                .iter()
                .any(|w| w.code == "double_subscript"),
            "nested math inside \\href label in script must still be linted"
        );
        assert!(
            lint_katex_math_expr(r"x^\textcolor{red}{y_1_2}", false, 1)
                .iter()
                .any(|w| w.code == "double_subscript"),
            "math arg of \\textcolor in script must still be linted"
        );
        let literal_sentinel_html =
            render_markdown_with_math("Keep AUTOCRANKMATHSLOT0END and $x^2$ intact.");
        assert!(literal_sentinel_html.contains("AUTOCRANKMATHSLOT0END"));
        assert!(literal_sentinel_html.contains("$x^2$"));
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
