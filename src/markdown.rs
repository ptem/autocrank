use crate::workspace::Workspace;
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

fn render_markdown_inner(input: &str, ctx: Option<(&Workspace, &str)>) -> String {
    let norm = input.replace("\r\n", "\n");
    let mut math_slots: Vec<String> = Vec::new();
    let mut wiki_slots: Vec<String> = Vec::new();
    let protected = protect_math_and_wikilinks(&norm, ctx, &mut math_slots, &mut wiki_slots);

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

    for (idx, snippet) in wiki_slots.iter().enumerate() {
        let token = format!("AUTOCRANKWIKISLOT{idx}END");
        rendered = rendered.replace(&token, snippet);
    }
    for (idx, snippet) in math_slots.iter().enumerate() {
        let token = format!("AUTOCRANKMATHSLOT{idx}END");
        rendered = rendered.replace(&token, snippet);
    }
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
                ex_doc.frontmatter.status.label(),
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

    // 4. Whole library source (`source-id`)
    if let Some(src) = ws.library.index.sources.get(raw_target) {
        let href = format!("/library/{}", escape_html(raw_target));
        let text = custom_label.unwrap_or(raw_target);
        let tip = format!("{raw_target} — {}", src.citation);
        return Some(format!(
            r#"<a class="wikilink wikilink-src" href="{href}" title="{tip}">{label}</a>"#,
            tip = escape_html(&tip),
            label = escape_html(text),
        ));
    }

    // 5. Thread-local source (`sources.toml`)
    if let Some(src) = ws
        .threads
        .get(active_thread)
        .and_then(|td| td.sources.sources.get(raw_target))
    {
        let href = format!("/t/{}/ledger", escape_html(active_thread));
        let text = custom_label.unwrap_or(raw_target);
        let tip = format!("{raw_target} — {}", src.citation);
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
    ctx: Option<(&Workspace, &str)>,
    math_slots: &mut Vec<String>,
    wiki_slots: &mut Vec<String>,
) -> String {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let mut in_fenced_code = false;
    let mut inline_code_ticks: usize = 0;

    while i < n {
        // Track fenced code blocks ``` at line start
        if inline_code_ticks == 0
            && (i == 0 || bytes[i - 1] == b'\n')
            && src[i..].starts_with("```")
        {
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
        // Track inline code spans (`...`, ``...``, etc.)
        if bytes[i] == b'`' {
            let mut k = i;
            while k < n && bytes[k] == b'`' {
                k += 1;
            }
            let count = k - i;
            if inline_code_ticks == 0 {
                inline_code_ticks = count;
            } else if inline_code_ticks == count {
                inline_code_ticks = 0;
            }
            out.push_str(&src[i..k]);
            i = k;
            continue;
        }
        if inline_code_ticks > 0 {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        // Display math $$...$$
        if src[i..].starts_with("$$")
            && let Some(rel_end) = src[i + 2..].find("$$")
        {
            let end = i + 2 + rel_end + 2;
            let idx = math_slots.len();
            math_slots.push(escape_html(&src[i..end]));
            out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
            i = end;
            continue;
        }
        // Display math \[...\]
        if src[i..].starts_with("\\[")
            && let Some(rel_end) = src[i + 2..].find("\\]")
        {
            let end = i + 2 + rel_end + 2;
            let idx = math_slots.len();
            math_slots.push(escape_html(&src[i..end]));
            out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
            i = end;
            continue;
        }
        // Inline math \(...\)
        if src[i..].starts_with("\\(")
            && let Some(rel_end) = src[i + 2..].find("\\)")
        {
            let end = i + 2 + rel_end + 2;
            let idx = math_slots.len();
            math_slots.push(escape_html(&src[i..end]));
            out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
            i = end;
            continue;
        }
        // Inline math $...$ (single line, not preceded by \, not immediately followed by whitespace)
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            let next_ok = i + 1 < n && !bytes[i + 1].is_ascii_whitespace() && bytes[i + 1] != b'$';
            if next_ok && let Some(end) = find_inline_dollar_end(src, i + 1) {
                let idx = math_slots.len();
                math_slots.push(escape_html(&src[i..end]));
                out.push_str(&format!("AUTOCRANKMATHSLOT{idx}END"));
                i = end;
                continue;
            }
        }

        // nLab-style wiki-links [[target]] / [[target|label]] (skip when backslash-escaped)
        if let Some((ws, active_thread)) = ctx
            && src[i..].starts_with("[[")
            && (i == 0 || bytes[i - 1] != b'\\')
            && let Some(rel_end) = src[i + 2..].find("]]")
        {
            let inner = &src[i + 2..i + 2 + rel_end];
            if !inner.contains('\n')
                && !inner.contains('[')
                && !inner.contains(']')
                && let Some(html_link) = resolve_wikilink_html(inner, ws, active_thread)
            {
                let idx = wiki_slots.len();
                wiki_slots.push(html_link);
                out.push_str(&format!("AUTOCRANKWIKISLOT{idx}END"));
                i = i + 2 + rel_end + 2;
                continue;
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
}
