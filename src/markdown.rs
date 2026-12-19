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
    render_markdown_inner(input, None, false)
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
    render_markdown_inner(input, Some((ws, active_thread, &[])), false)
}

/// Render Research Lab note Markdown: strips optional `+++` trail frontmatter and rewrites
/// verified `figures/<rel>` image links into script-safe `<img>` (`.svg`/`.png`) or sandboxed
/// `<iframe sandbox="allow-scripts">` (`.html`) embeds. Never used on formal card sections.
pub fn render_note_markdown_in_workspace(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
) -> String {
    let norm = input.replace("\r\n", "\n");
    let body = match crate::model::strip_frontmatter_block(&norm) {
        Ok(Some((_, b, _))) => b,
        _ => norm.as_str(),
    };
    render_markdown_inner(body, Some((ws, active_thread, &[])), true)
}

/// Variant of `render_markdown_in_workspace` using an explicit dependency list so unsaved card
/// previews can resolve bare `[[slug]]` links against cross-thread `deps` from the edited buffer.
pub fn render_markdown_with_deps(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
    deps: &[String],
) -> String {
    render_markdown_inner(input, Some((ws, active_thread, deps)), false)
}

/// Variant of `render_markdown_in_workspace` scoped to a specific card so bare `[[slug]]` links
/// also resolve unambiguously against that card's cross-thread `deps` after card relocation.
pub fn render_markdown_for_card(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
    card_id: &str,
) -> String {
    let deps = ws
        .card(active_thread, card_id)
        .map_or(&[][..], |d| d.frontmatter.deps.as_slice());
    render_markdown_with_deps(input, ws, active_thread, deps)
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

fn render_markdown_inner(
    input: &str,
    ctx: Option<(&Workspace, &str, &[String])>,
    allow_note_figures: bool,
) -> String {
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
    let mut active_image_depth = 0usize;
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
                    active_image_depth += 1;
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
                    active_image_depth = active_image_depth.saturating_sub(1);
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
                                    if let Some((raw_src, snippet)) = math_slots.get(idx) {
                                        if active_image_depth > 0 {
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
                                b'W' => {
                                    if let Some((raw_src, snippet)) = wiki_slots.get(idx) {
                                        if active_link_depth > 0 || active_image_depth > 0 {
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

    let final_events = finalize_markdown_events(events, ctx, allow_note_figures);

    let mut rendered = String::new();
    html::push_html(&mut rendered, final_events.into_iter());
    rendered
}

fn finalize_markdown_events<'a>(
    events: Vec<Event<'a>>,
    ctx: Option<(&Workspace, &str, &[String])>,
    allow_note_figures: bool,
) -> Vec<Event<'a>> {
    let Some((ws, active_thread, _)) = ctx else {
        return events;
    };
    if allow_note_figures {
        rewrite_note_figure_events(events, ws, active_thread)
    } else {
        rewrite_promoted_note_backlinks(events, ws, active_thread)
    }
}

fn rewrite_promoted_note_backlinks<'a>(
    events: Vec<Event<'a>>,
    ws: &Workspace,
    active_thread: &str,
) -> Vec<Event<'a>> {
    let Some(td) = ws.threads.get(active_thread) else {
        return events;
    };
    let mut out = Vec::with_capacity(events.len());
    let mut prev_promoted = false;
    for ev in events {
        if prev_promoted
            && let Event::Code(ref code) = ev
            && let Some(fname) = code.strip_prefix("notes/")
            && td.notes.iter().any(|n| n.slug == fname)
        {
            let href = format!(
                "/t/{}/notes?file={}",
                escape_html(active_thread),
                percent_encode_asset_segment(fname)
            );
            let html = format!(
                r#"<a class="wikilink wikilink-note" href="{href}"><code>notes/{}</code></a>"#,
                escape_html(fname)
            );
            out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
            prev_promoted = false;
            continue;
        }
        prev_promoted = matches!(&ev, Event::Text(t) if t.ends_with("Promoted from "));
        out.push(ev);
    }
    out
}

fn percent_encode_asset_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn validate_note_figure_rel(dest: &str) -> Option<&str> {
    let rel = dest
        .trim()
        .strip_prefix("./")
        .unwrap_or(dest.trim())
        .strip_prefix("figures/")?;
    if rel.is_empty()
        || rel.contains("..")
        || rel.contains('%')
        || rel.contains('\\')
        || rel.contains('?')
        || rel.contains('#')
        || rel.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    Some(rel)
}

fn render_note_figure_html(
    ws: &Workspace,
    active_thread: &str,
    rel: &str,
    caption: &str,
) -> String {
    let ext = std::path::Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let allowed = matches!(ext.as_str(), "svg" | "png" | "html");
    let exists = allowed
        && ws
            .threads
            .get(active_thread)
            .and_then(|td| crate::workspace::safe_join(&td.dir.join("notes/figures"), rel).ok())
            .is_some_and(|p| p.is_file());
    let rel_esc = escape_html(rel);
    if !exists {
        return format!(
            r#"<div class="lab-fig-missing">Figure not found: <code>notes/figures/{rel_esc}</code></div>"#
        );
    }
    let cap_text = if caption.trim().is_empty() {
        rel
    } else {
        caption.trim()
    };
    let cap_esc = escape_html(cap_text);
    let url = format!(
        "/t/{}/notes/asset/{}",
        escape_html(active_thread),
        rel.split('/')
            .map(percent_encode_asset_segment)
            .collect::<Vec<_>>()
            .join("/")
    );
    let url_esc = escape_html(&url);
    if ext == "html" {
        format!(
            r#"<figure class="lab-inline-fig" data-fig-rel="{rel_esc}" data-fig-kind="html"><div class="lab-inline-fig-bar"><span class="lab-inline-fig-cap">{cap_esc}</span><code>notes/figures/{rel_esc}</code><button type="button" class="ctrl-sm lab-pop-fig-btn" data-pop-fig="{rel_esc}">Side Bench</button></div><iframe sandbox="allow-scripts" referrerpolicy="no-referrer" class="lab-fig-frame" src="{url_esc}" title="{cap_esc}"></iframe></figure>"#
        )
    } else {
        format!(
            r#"<figure class="lab-inline-fig" data-fig-rel="{rel_esc}" data-fig-kind="static"><div class="lab-inline-fig-bar"><span class="lab-inline-fig-cap">{cap_esc}</span><code>notes/figures/{rel_esc}</code><button type="button" class="ctrl-sm lab-pop-fig-btn" data-pop-fig="{rel_esc}">Inspect</button></div><img class="lab-inline-img" src="{url_esc}" alt="{cap_esc}" /></figure>"#
        )
    }
}

fn rewrite_note_figure_events<'a>(
    events: Vec<Event<'a>>,
    ws: &Workspace,
    active_thread: &str,
) -> Vec<Event<'a>> {
    let td_opt = ws.threads.get(active_thread);
    let mut out = Vec::with_capacity(events.len());
    let mut iter = events.into_iter();
    while let Some(ev) = iter.next() {
        if let Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) = ev
        {
            let clean = dest_url
                .trim()
                .strip_prefix("./")
                .unwrap_or(dest_url.trim());
            let mapped = if let Some(td) = td_opt
                && !clean.contains('/')
                && td.notes.iter().any(|n| n.slug == clean)
            {
                format!(
                    "/t/{}/notes?file={}",
                    escape_html(active_thread),
                    percent_encode_asset_segment(clean)
                )
            } else {
                dest_url.to_string()
            };
            out.push(Event::Start(Tag::Link {
                link_type,
                dest_url: CowStr::Boxed(mapped.into_boxed_str()),
                title,
                id,
            }));
            continue;
        }
        if let Event::Start(Tag::Image { ref dest_url, .. }) = ev
            && let Some(rel) = validate_note_figure_rel(dest_url)
        {
            let rel_owned = rel.to_string();
            let mut caption = String::new();
            let mut depth = 1usize;
            for inner in iter.by_ref() {
                match inner {
                    Event::Start(Tag::Image { .. }) => depth += 1,
                    Event::End(TagEnd::Image) => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    Event::Text(t) | Event::Code(t) => caption.push_str(&t),
                    _ => {}
                }
            }
            let html = render_note_figure_html(ws, active_thread, &rel_owned, &caption);
            out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
            continue;
        }
        out.push(ev);
    }
    out
}

fn is_valid_wikilink_target(target: &str) -> bool {
    !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'#'))
}

fn resolve_wikilink_html(
    raw_inner: &str,
    ws: &Workspace,
    active_thread: &str,
    active_deps: &[String],
) -> Option<String> {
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
            let cross_attr = if t_slug != active_thread {
                r#" data-cross-thread="1""#
            } else {
                ""
            };
            let modal_ref = format!("{}/{}", escape_html(t_slug), escape_html(c_slug));
            return Some(format!(
                r#"<a class="wikilink wikilink-card" href="{href}" data-card-modal="{modal_ref}"{cross_attr} title="{tip}">{label}</a>"#,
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
        let modal_ref = format!("{}/{}", escape_html(active_thread), escape_html(raw_target));
        return Some(format!(
            r#"<a class="wikilink wikilink-card" href="{href}" data-card-modal="{modal_ref}" title="{tip}">{label}</a>"#,
            tip = escape_html(&tip),
            label = escape_html(text),
        ));
    }

    // 3b. Unique cross-thread dependency match on the active card (`[[slug]]` preserved after relocation)
    if !active_deps.is_empty() {
        let mut dep_matches: Vec<(&str, &str)> = Vec::new();
        for raw_dep in active_deps {
            let (dt, dc) = crate::merkle::parse_card_ref(active_thread, raw_dep);
            if dc == raw_target && ws.card(dt, dc).is_some() && !dep_matches.contains(&(dt, dc)) {
                dep_matches.push((dt, dc));
            }
        }
        if dep_matches.len() == 1 {
            let (dt, dc) = dep_matches[0];
            if let Some(doc) = ws.card(dt, dc) {
                let href = format!("/t/{}/c/{}", escape_html(dt), escape_html(dc));
                let text = custom_label.unwrap_or(doc.frontmatter.title.as_str());
                let tip = format!("{dt}/{dc} — {}", doc.frontmatter.title);
                let cross_attr = if dt != active_thread {
                    r#" data-cross-thread="1""#
                } else {
                    ""
                };
                let modal_ref = format!("{}/{}", escape_html(dt), escape_html(dc));
                return Some(format!(
                    r#"<a class="wikilink wikilink-card" href="{href}" data-card-modal="{modal_ref}"{cross_attr} title="{tip}">{label}</a>"#,
                    tip = escape_html(&tip),
                    label = escape_html(text),
                ));
            }
        }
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

const KATEX_TOP_LEVEL_ENVS: &[&str] = &[
    "align",
    "align*",
    "alignat",
    "alignat*",
    "equation",
    "equation*",
    "gather",
    "gather*",
    "CD",
];

fn match_top_level_math_env(src: &str, start: usize) -> Option<usize> {
    if !src[start..].starts_with("\\begin{") {
        return None;
    }
    for &env in KATEX_TOP_LEVEL_ENVS {
        let open = format!("\\begin{{{env}}}");
        if src[start..].starts_with(&open) {
            let close = format!("\\end{{{env}}}");
            if let Some(rel) = src[start + open.len()..].find(&close) {
                return Some(start + open.len() + rel + close.len());
            }
            return None;
        }
    }
    None
}

fn protect_math_and_wikilinks(
    src: &str,
    sentinel: &str,
    ctx: Option<(&Workspace, &str, &[String])>,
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

        if !is_escaped_backslash_parity(bytes, i)
            && let Some(env_end) = match_top_level_math_env(src, i)
        {
            let idx = math_slots.len();
            let raw = &src[i..env_end];
            math_slots.push((raw.to_string(), escape_html(raw)));
            out.push_str(&format!("{sentinel}M{idx}E"));
            i = env_end;
            continue;
        }

        // nLab-style wiki-links [[target]] / [[target|label]] (skip when backslash-escaped)
        if let Some((ws, active_thread, active_deps)) = ctx
            && src[i..].starts_with("[[")
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(rel_end) = src[i + 2..].find("]]")
        {
            let inner = &src[i + 2..i + 2 + rel_end];
            if !inner.contains('\n')
                && !inner.contains('[')
                && !inner.contains(']')
                && let Some(html_link) =
                    resolve_wikilink_html(inner, ws, active_thread, active_deps)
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

pub(crate) fn note_file_slug(note_slug: &str) -> String {
    note_slug.replace(['/', '\\'], "__")
}

fn map_static_url(raw_url: &str, prefix: &str) -> Option<String> {
    if !raw_url.starts_with('/') || raw_url.starts_with("//") {
        return None;
    }
    let (before_frag, frag) = match raw_url.split_once('#') {
        Some((a, b)) => (a, format!("#{b}")),
        None => (raw_url, String::new()),
    };
    let (path, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_frag, None),
    };

    if path.starts_with("/assets/") || path == "/favicon.svg" || path == "/apple-touch-icon.png" {
        return Some(format!("{prefix}{}{frag}", &path[1..]));
    }
    if path
        .strip_prefix("/t/")
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(_, rest)| rest.starts_with("pdf/") || rest.starts_with("notes/asset/"))
    {
        return Some(format!("{prefix}{}{frag}", &path[1..]));
    }
    if let Some(sid) = path.strip_prefix("/library/pdf/") {
        return Some(format!("{prefix}library/pdf/{sid}.pdf{frag}"));
    }
    if let Some(slug) = path
        .strip_prefix("/manuscript/")
        .and_then(|r| r.strip_suffix("/pdf"))
        && !slug.is_empty()
        && !slug.contains('/')
    {
        return Some(format!("{prefix}manuscript/{slug}/paper.pdf{frag}"));
    }
    if path.starts_with("/t/") && path.ends_with("/notes") {
        if let Some(q) = query {
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                if k == "file" && !v.is_empty() {
                    let ns = note_file_slug(&v);
                    return Some(format!("{prefix}{}/{ns}/index.html{frag}", &path[1..]));
                }
            }
        }
        return Some(format!("{prefix}{}/index.html{frag}", &path[1..]));
    }
    if path == "/" {
        return Some(format!("{prefix}index.html{frag}"));
    }
    let trimmed = path.trim_matches('/');
    Some(format!("{prefix}{trimmed}/index.html{frag}"))
}

/// Rewrite root-absolute `/...` links and the topbar thread selector into relative paths.
pub fn rewrite_html_links(html: &str, depth: usize) -> String {
    let prefix = "../".repeat(depth);
    let step1 = html.replace(
        r#"data-static-prefix="""#,
        &format!(r#"data-static-prefix="{prefix}""#),
    );

    let mut out = String::with_capacity(step1.len() + 256);
    let bytes = step1.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let matched = if step1[i..].starts_with("href=\"/") {
            Some("href=\"")
        } else if step1[i..].starts_with("src=\"/") {
            Some("src=\"")
        } else if step1[i..].starts_with("data-pdf-src=\"/") {
            Some("data-pdf-src=\"")
        } else {
            None
        };

        if let Some(attr) = matched {
            let val_start = i + attr.len();
            if let Some(rel_end) = step1[val_start..].find('"') {
                let val_end = val_start + rel_end;
                let raw_url = &step1[val_start..val_end];
                out.push_str(attr);
                if let Some(mapped) = map_static_url(raw_url, &prefix) {
                    out.push_str(&mapped);
                } else {
                    out.push_str(raw_url);
                }
                out.push('"');
                i = val_end + 1;
                continue;
            }
        }

        let Some(ch) = step1[i..].chars().next() else {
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
    fn map_static_url_handles_pdf_named_thread_and_protocol_relative_urls() {
        assert_eq!(
            map_static_url("/t/pdf/c/c1", "../../"),
            Some("../../t/pdf/c/c1/index.html".into())
        );
        assert_eq!(
            map_static_url("/t/pdf/graph", "../../"),
            Some("../../t/pdf/graph/index.html".into())
        );
        assert_eq!(
            map_static_url("/t/pdf/pdf/notes/paper.pdf#page=4", "../../"),
            Some("../../t/pdf/pdf/notes/paper.pdf#page=4".into())
        );
        assert_eq!(map_static_url("//cdn.example.com/app.js", "../"), None);
    }

    #[test]
    fn unicode_math_and_non_ascii_verb_render_without_panicking() {
        let md = "Inline $α$, display $$x ∈ X$$, arrow $$A → B$$, and \\(\\verb§αβ§ + x\\).";
        let html = render_markdown_with_math(md);
        assert!(html.contains("$α$"));
        assert!(html.contains("$$x ∈ X$$"));
        assert!(html.contains("$$A → B$$"));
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
    fn markdown_literal_sentinel_and_wikilink_edge_cases() {
        let literal_sentinel_html =
            render_markdown_with_math("Keep AUTOCRANKMATHSLOT0END and $x^2$ intact.");
        assert!(literal_sentinel_html.contains("AUTOCRANKMATHSLOT0END"));
        assert!(literal_sentinel_html.contains("$x^2$"));

        // resolve_wikilink_html edge cases (local source, broken refs, escaped, fenced, empty label).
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
