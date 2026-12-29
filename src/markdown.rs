use crate::katex_lint::{
    ScannedMathSpan, advance_code_or_fence, is_escaped_backslash_parity, scan_markdown_math_spans,
};
pub use crate::katex_lint::{
    lint_card_markdown_file, lint_katex_conventions, lint_note_markdown_file,
};
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, TaintCategory};
use crate::workspace::Workspace;
use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd, html};
use std::collections::BTreeSet;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteRenderMode {
    LocalEdit,
    #[default]
    ReadOnly,
    StaticExport,
}

#[derive(Default, Clone, Copy)]
pub struct NoteRenderOpts<'a> {
    pub eval: Option<&'a WorkspaceEvaluation>,
    pub mode: NoteRenderMode,
    pub runnable_scripts: Option<&'a BTreeSet<String>>,
}

#[derive(Clone, Copy)]
struct WikiCtx<'a> {
    ws: &'a Workspace,
    active_thread: &'a str,
    active_deps: &'a [String],
    eval: Option<&'a WorkspaceEvaluation>,
    interactive_peeks: bool,
    active_spool_mount: Option<&'a str>,
}

struct HeadingSpan {
    id: String,
    line_start: usize,
    line_end: usize,
}

/// Render Markdown safely to HTML while preserving `$$...$$`, `$...$`, `\[...\]`, and `\(...\)`
/// verbatim (HTML-escaped) so vendored KaTeX auto-render can typeset them cleanly without
/// CommonMark mangling underscores or backslashes.
pub fn render_markdown_with_math(input: &str) -> String {
    render_markdown_inner(input, None, None, 0, 0)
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
    let ctx = WikiCtx {
        ws,
        active_thread,
        active_deps: &[],
        eval: None,
        interactive_peeks: false,
        active_spool_mount: None,
    };
    render_markdown_inner(input, Some(ctx), None, 0, 0)
}

/// Render Markdown inside a mounted spool item, resolving mount-independent `[[@self/<id>|label]]`
/// links against `spool_mount` in addition to regular workspace wiki-links.
pub fn render_markdown_in_spool(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
    spool_mount: &str,
) -> String {
    let ctx = WikiCtx {
        ws,
        active_thread,
        active_deps: &[],
        eval: None,
        interactive_peeks: false,
        active_spool_mount: Some(spool_mount),
    };
    render_markdown_inner(input, Some(ctx), None, 0, 0)
}

/// Render Research Lab note Markdown: strips optional `+++` trail frontmatter and rewrites
/// verified `figures/<rel>` image links into script-safe `<img>` (`.svg`/`.png`) or sandboxed
/// `<iframe sandbox="allow-scripts">` (`.html`) embeds. Never used on formal card sections.
#[cfg(test)]
pub fn render_note_markdown_in_workspace(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
) -> String {
    render_note_markdown_with_opts(input, ws, active_thread, NoteRenderOpts::default())
}

/// Rich Research Lab note Markdown renderer supporting transitive suspect/dead-end wikilinks,
/// interactive excerpt peeks/modals, standalone vs inline `scripts/<rel>` chips, and exact
/// top-level `h2`/`h3` line-span attributes (`data-sec-line-start`/`data-sec-line-end`).
pub fn render_note_markdown_with_opts(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
    opts: NoteRenderOpts<'_>,
) -> String {
    let norm = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .replace("\r\n", "\n");
    let total_lines = norm.lines().count().max(1);
    let (body, line_offset) = match crate::model::strip_plus_frontmatter_block(&norm) {
        Ok(Some((_, b, lo))) => (b, lo),
        _ => (norm.as_str(), 0),
    };
    let ctx = WikiCtx {
        ws,
        active_thread,
        active_deps: &[],
        eval: opts.eval,
        interactive_peeks: opts.mode != NoteRenderMode::StaticExport,
        active_spool_mount: None,
    };
    render_markdown_inner(body, Some(ctx), Some(opts), line_offset, total_lines)
}

/// Variant of `render_markdown_in_workspace` using an explicit dependency list so unsaved card
/// previews can resolve bare `[[slug]]` links against cross-thread `deps` from the edited buffer.
pub fn render_markdown_with_deps(
    input: &str,
    ws: &Workspace,
    active_thread: &str,
    deps: &[String],
) -> String {
    let ctx = WikiCtx {
        ws,
        active_thread,
        active_deps: deps,
        eval: None,
        interactive_peeks: false,
        active_spool_mount: None,
    };
    render_markdown_inner(input, Some(ctx), None, 0, 0)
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
    ctx: Option<WikiCtx<'_>>,
    note_opts: Option<NoteRenderOpts<'_>>,
    line_offset: usize,
    total_lines: usize,
) -> String {
    let norm = input.replace("\r\n", "\n");
    let mut sentinel = "ACSLOT".to_string();
    while norm.contains(&sentinel) {
        sentinel.push('X');
    }
    let mut math_slots: Vec<(String, String)> = Vec::new();
    let mut wiki_slots: Vec<(String, String)> = Vec::new();
    let mut nl_deltas: Vec<(usize, usize)> = Vec::new();
    let protected = protect_math_and_wikilinks(
        &norm,
        &sentinel,
        ctx,
        &mut math_slots,
        &mut wiki_slots,
        &mut nl_deltas,
    );

    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);

    let heading_spans = if note_opts.is_some() {
        collect_top_level_heading_spans(&protected, opts, line_offset, total_lines, &nl_deltas)
    } else {
        Vec::new()
    };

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
                    expand_text_slots(
                        &text,
                        &sentinel,
                        &math_slots,
                        &wiki_slots,
                        active_link_depth > 0,
                        active_image_depth > 0,
                        &mut events,
                    );
                }
            }
            other => events.push(other),
        }
    }

    let final_events = finalize_markdown_events(events, ctx, note_opts, &heading_spans);

    let mut rendered = String::new();
    html::push_html(&mut rendered, final_events.into_iter());
    rendered
}

fn expand_text_slots<'a>(
    text: &str,
    sentinel: &str,
    math_slots: &[(String, String)],
    wiki_slots: &[(String, String)],
    in_link: bool,
    in_image: bool,
    events: &mut Vec<Event<'a>>,
) {
    // Single linear left-to-right pass: substituted HTML is never re-scanned.
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find(sentinel) {
        let start = pos + rel;
        if start > pos {
            events.push(Event::Text(CowStr::Boxed(
                text[pos..start].to_string().into_boxed_str(),
            )));
        }
        let after_prefix = start + sentinel.len();
        if let Some((kind, idx, end)) = parse_slot_marker(text, after_prefix) {
            let slot = match kind {
                b'M' => math_slots.get(idx).map(|s| (s, in_image)),
                b'W' => wiki_slots.get(idx).map(|s| (s, in_link || in_image)),
                _ => None,
            };
            if let Some(((raw_src, snippet), emit_raw)) = slot {
                let ev = if emit_raw {
                    Event::Text(CowStr::Boxed(raw_src.clone().into_boxed_str()))
                } else {
                    Event::Html(CowStr::Boxed(snippet.clone().into_boxed_str()))
                };
                events.push(ev);
                pos = end;
                continue;
            }
        }
        events.push(Event::Text(CowStr::Boxed(
            sentinel.to_string().into_boxed_str(),
        )));
        pos = after_prefix;
    }
    if pos < text.len() {
        events.push(Event::Text(CowStr::Boxed(
            text[pos..].to_string().into_boxed_str(),
        )));
    }
}

fn finalize_markdown_events<'a>(
    events: Vec<Event<'a>>,
    ctx: Option<WikiCtx<'_>>,
    note_opts: Option<NoteRenderOpts<'_>>,
    heading_spans: &[HeadingSpan],
) -> Vec<Event<'a>> {
    let Some(c) = ctx else {
        return events;
    };
    if let Some(nopts) = note_opts {
        let rewritten = rewrite_note_figure_events(events, c.ws, c.active_thread, nopts);
        stamp_note_heading_spans(rewritten, heading_spans)
    } else {
        rewrite_promoted_note_backlinks(events, c.ws, c.active_thread)
    }
}

fn protected_offset_to_orig_line(
    protected: &str,
    byte_off: usize,
    line_offset: usize,
    nl_deltas: &[(usize, usize)],
) -> usize {
    let clamped = byte_off.min(protected.len());
    let prot_nls = protected.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    let collapsed: usize = nl_deltas
        .iter()
        .take_while(|&&(pos, _)| pos < clamped)
        .map(|&(_, n)| n)
        .sum();
    line_offset + 1 + prot_nls + collapsed
}

fn collect_top_level_heading_spans(
    protected: &str,
    opts: Options,
    line_offset: usize,
    total_lines: usize,
    nl_deltas: &[(usize, usize)],
) -> Vec<HeadingSpan> {
    let mut spans: Vec<HeadingSpan> = Vec::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    let mut bq_depth = 0usize;
    let mut list_depth = 0usize;
    let mut cur_start: Option<usize> = None;
    let mut cur_text = String::new();

    for (ev, range) in Parser::new_ext(protected, opts).into_offset_iter() {
        match ev {
            Event::Start(Tag::BlockQuote(_)) => bq_depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => bq_depth = bq_depth.saturating_sub(1),
            Event::Start(Tag::List(_)) => list_depth += 1,
            Event::End(TagEnd::List(_)) => list_depth = list_depth.saturating_sub(1),
            Event::Start(Tag::Heading {
                level: HeadingLevel::H2 | HeadingLevel::H3,
                ..
            }) if bq_depth == 0 && list_depth == 0 => {
                cur_start = Some(protected_offset_to_orig_line(
                    protected,
                    range.start,
                    line_offset,
                    nl_deltas,
                ));
                cur_text.clear();
            }
            Event::Text(t) | Event::Code(t) if cur_start.is_some() => cur_text.push_str(&t),
            Event::End(TagEnd::Heading(HeadingLevel::H2 | HeadingLevel::H3))
                if cur_start.is_some() =>
            {
                if let Some(ls) = cur_start.take() {
                    let base = crate::workspace::slugify(&cur_text);
                    let base = if base.is_empty() {
                        format!("section-{}", spans.len() + 1)
                    } else {
                        format!("sec-{base}")
                    };
                    let mut id = base.clone();
                    let mut suffix = 2usize;
                    while !used_ids.insert(id.clone()) {
                        id = format!("{base}-{suffix}");
                        suffix += 1;
                    }
                    spans.push(HeadingSpan {
                        id,
                        line_start: ls,
                        line_end: total_lines.max(ls),
                    });
                }
            }
            _ => {}
        }
    }

    for idx in 0..spans.len() {
        if let Some(next) = spans.get(idx + 1) {
            spans[idx].line_end = next.line_start.saturating_sub(1).max(spans[idx].line_start);
        }
    }
    spans
}

fn stamp_note_heading_spans<'a>(events: Vec<Event<'a>>, spans: &[HeadingSpan]) -> Vec<Event<'a>> {
    if spans.is_empty() {
        return events;
    }
    let mut out = Vec::with_capacity(events.len());
    let mut bq_depth = 0usize;
    let mut list_depth = 0usize;
    let mut span_idx = 0usize;
    let mut open_tag: Option<&'static str> = None;

    for ev in events {
        match ev {
            Event::Start(Tag::BlockQuote(_)) => {
                bq_depth += 1;
                out.push(ev);
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                bq_depth = bq_depth.saturating_sub(1);
                out.push(ev);
            }
            Event::Start(Tag::List(_)) => {
                list_depth += 1;
                out.push(ev);
            }
            Event::End(TagEnd::List(_)) => {
                list_depth = list_depth.saturating_sub(1);
                out.push(ev);
            }
            Event::Start(Tag::Heading {
                level: level @ (HeadingLevel::H2 | HeadingLevel::H3),
                ..
            }) if bq_depth == 0 && list_depth == 0 && span_idx < spans.len() => {
                let sp = &spans[span_idx];
                span_idx += 1;
                let tag = if level == HeadingLevel::H2 {
                    "h2"
                } else {
                    "h3"
                };
                open_tag = Some(tag);
                let html = format!(
                    r#"<{tag} id="{}" data-sec-line-start="{}" data-sec-line-end="{}">"#,
                    escape_html(&sp.id),
                    sp.line_start,
                    sp.line_end,
                );
                out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
            }
            Event::End(TagEnd::Heading(HeadingLevel::H2 | HeadingLevel::H3))
                if open_tag.is_some() =>
            {
                if let Some(tag) = open_tag.take() {
                    out.push(Event::Html(CowStr::Boxed(
                        format!("</{tag}>").into_boxed_str(),
                    )));
                }
            }
            other => out.push(other),
        }
    }
    out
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

fn validate_note_asset_rel<'a>(dest: &'a str, prefix: &str, allow_slash: bool) -> Option<&'a str> {
    let trimmed = dest.trim();
    let rel = trimmed
        .strip_prefix("./")
        .unwrap_or(trimmed)
        .strip_prefix(prefix)?;
    if rel.is_empty()
        || (!allow_slash && rel.contains('/'))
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

fn render_note_script_bar_html(
    ws: &Workspace,
    active_thread: &str,
    rel: &str,
    label: &str,
    opts: NoteRenderOpts<'_>,
) -> String {
    let exists = ws
        .threads
        .get(active_thread)
        .and_then(|td| crate::workspace::safe_join(&td.dir.join("notes/scripts"), rel).ok())
        .is_some_and(|p| p.is_file());
    let rel_esc = escape_html(rel);
    if !exists {
        return format!(
            r#"<div class="lab-fig-missing">Script not found: <code>notes/scripts/{rel_esc}</code></div>"#
        );
    }
    let name_esc = escape_html(if label.trim().is_empty() {
        rel
    } else {
        label.trim()
    });
    let can_run = opts.mode == NoteRenderMode::LocalEdit
        && opts.runnable_scripts.is_some_and(|set| set.contains(rel));
    let run_btn = if can_run {
        format!(
            r#"<button type="button" class="ctrl-sm lab-script-bar-run" data-lab-run-script="{rel_esc}">&#9654; Run</button>"#
        )
    } else {
        String::new()
    };
    let inspect_btn = if opts.mode != NoteRenderMode::StaticExport {
        format!(
            r#"<button type="button" class="ctrl-sm lab-script-bar-btn" data-lab-select-script="{rel_esc}">Output &amp; code</button>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="lab-script-bar" data-script-rel="{rel_esc}"><div class="lab-script-bar-top"><span class="lab-script-bar-name">{name_esc}</span><span class="lab-script-bar-meta">Sandboxed script</span><span class="lab-script-bar-st"></span><div class="lab-script-bar-acts">{run_btn}{inspect_btn}</div></div><pre class="lab-script-bar-tray" hidden></pre></div>"#
    )
}

fn render_note_figure_html(
    ws: &Workspace,
    active_thread: &str,
    rel: &str,
    caption: &str,
    opts: NoteRenderOpts<'_>,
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
    let manage_btn = if opts.mode != NoteRenderMode::StaticExport {
        format!(
            r#"<button type="button" class="ctrl-sm lab-pop-fig-btn" data-pop-fig="{rel_esc}">Manage</button>"#
        )
    } else {
        String::new()
    };
    if ext == "html" {
        format!(
            r#"<figure class="lab-inline-fig" data-fig-rel="{rel_esc}" data-fig-kind="html" data-fig-ext="html"><div class="lab-inline-fig-bar"><span class="lab-inline-fig-cap">{cap_esc}</span>{manage_btn}</div><iframe sandbox="allow-scripts" referrerpolicy="no-referrer" class="lab-fig-frame" src="{url_esc}" title="{cap_esc}"></iframe></figure>"#
        )
    } else {
        let svg_toggle = if ext == "svg" {
            format!(
                r#"<div class="lab-svg-mode-seg" data-svg-mode-for="{rel_esc}" role="group" aria-label="SVG display mode"><button type="button" class="lab-svg-mode-btn is-active" data-svg-mode="auto">Auto</button><button type="button" class="lab-svg-mode-btn" data-svg-mode="invert">Invert</button><button type="button" class="lab-svg-mode-btn" data-svg-mode="paper">Paper</button></div>"#
            )
        } else {
            String::new()
        };
        let ext_esc = escape_html(&ext);
        format!(
            r#"<figure class="lab-inline-fig" data-fig-rel="{rel_esc}" data-fig-kind="static" data-fig-ext="{ext_esc}"><div class="lab-inline-fig-bar"><span class="lab-inline-fig-cap">{cap_esc}</span>{svg_toggle}{manage_btn}</div><div class="lab-inline-img-wrap"><img class="lab-inline-img" src="{url_esc}" alt="{cap_esc}" /></div></figure>"#
        )
    }
}

fn try_extract_standalone_script_para<'a>(
    events: &[Event<'a>],
    start_idx: usize,
) -> Option<(String, String, usize)> {
    if !matches!(events.get(start_idx), Some(Event::Start(Tag::Paragraph))) {
        return None;
    }
    let Event::Start(Tag::Link { dest_url, .. }) = events.get(start_idx + 1)? else {
        return None;
    };
    let rel = validate_note_asset_rel(dest_url, "scripts/", false)?.to_string();
    let mut label = String::new();
    let mut j = start_idx + 2;
    while j < events.len() {
        match &events[j] {
            Event::Text(t) | Event::Code(t) => label.push_str(t),
            Event::End(TagEnd::Link) => {
                if matches!(events.get(j + 1), Some(Event::End(TagEnd::Paragraph))) {
                    return Some((rel, label, j + 2));
                }
                return None;
            }
            _ => return None,
        }
        j += 1;
    }
    None
}

fn rewrite_note_figure_events<'a>(
    events: Vec<Event<'a>>,
    ws: &Workspace,
    active_thread: &str,
    opts: NoteRenderOpts<'_>,
) -> Vec<Event<'a>> {
    let td_opt = ws.threads.get(active_thread);
    let mut out = Vec::with_capacity(events.len());
    let mut idx = 0usize;
    while idx < events.len() {
        if let Some((rel, label, next_idx)) = try_extract_standalone_script_para(&events, idx) {
            let html = render_note_script_bar_html(ws, active_thread, &rel, &label, opts);
            out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
            idx = next_idx;
            continue;
        }
        match &events[idx] {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                if let Some(rel) = validate_note_asset_rel(dest_url, "scripts/", false) {
                    let rel_owned = rel.to_string();
                    let mut label = String::new();
                    idx += 1;
                    while idx < events.len() {
                        match &events[idx] {
                            Event::End(TagEnd::Link) => {
                                idx += 1;
                                break;
                            }
                            Event::Text(t) | Event::Code(t) => {
                                label.push_str(t);
                                idx += 1;
                            }
                            _ => idx += 1,
                        }
                    }
                    let shown = if label.trim().is_empty() {
                        rel_owned.as_str()
                    } else {
                        label.trim()
                    };
                    let html = if opts.mode == NoteRenderMode::StaticExport {
                        format!("<code>{}</code>", escape_html(shown))
                    } else {
                        format!(
                            r#"<button type="button" class="lab-script-inline" data-lab-select-script="{rel}">{lbl}</button>"#,
                            rel = escape_html(&rel_owned),
                            lbl = escape_html(shown),
                        )
                    };
                    out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
                    continue;
                }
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
                    link_type: *link_type,
                    dest_url: CowStr::Boxed(mapped.into_boxed_str()),
                    title: title.clone(),
                    id: id.clone(),
                }));
                idx += 1;
            }
            Event::Start(Tag::Image { dest_url, .. })
                if validate_note_asset_rel(dest_url, "figures/", true).is_some() =>
            {
                let rel_owned = validate_note_asset_rel(dest_url, "figures/", true)
                    .unwrap_or("")
                    .to_string();
                let mut caption = String::new();
                let mut depth = 1usize;
                idx += 1;
                while idx < events.len() && depth > 0 {
                    match &events[idx] {
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::End(TagEnd::Image) => depth -= 1,
                        Event::Text(t) | Event::Code(t) => caption.push_str(t),
                        _ => {}
                    }
                    idx += 1;
                }
                let html = render_note_figure_html(ws, active_thread, &rel_owned, &caption, opts);
                out.push(Event::Html(CowStr::Boxed(html.into_boxed_str())));
            }
            _ => {
                out.push(events[idx].clone());
                idx += 1;
            }
        }
    }
    out
}

fn is_valid_wikilink_target(target: &str) -> bool {
    !target.is_empty()
        && target.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'#' | b'@' | b':')
        })
}

fn card_wikilink_status(
    ctx: WikiCtx<'_>,
    thread: &str,
    card: &str,
    doc: &crate::model::ClaimDoc,
) -> (&'static str, &'static str) {
    if doc.frontmatter.kind == CardKind::DeadEnd {
        return (
            " wikilink-dead",
            r#"<span class="wlink-suf">(dead end)</span>"#,
        );
    }
    let suspect = ctx
        .eval
        .and_then(|ev| ev.threads.get(thread))
        .and_then(|ts| ts.states.get(card))
        .is_some_and(|st| {
            st.taint_entries
                .iter()
                .any(|te| te.category == TaintCategory::SuspectSource)
        });
    if suspect {
        (
            " wikilink-suspect",
            r#"<span class="wlink-suf susp">&middot; suspect</span>"#,
        )
    } else {
        ("", "")
    }
}

fn format_card_wikilink(
    ctx: WikiCtx<'_>,
    t_slug: &str,
    c_slug: &str,
    doc: &crate::model::ClaimDoc,
    custom_label: Option<&str>,
) -> String {
    let href = format!("/t/{}/c/{}", escape_html(t_slug), escape_html(c_slug));
    let text = custom_label.unwrap_or(doc.frontmatter.title.as_str());
    let tip = format!("{t_slug}/{c_slug} — {}", doc.frontmatter.title);
    let cross_attr = if t_slug != ctx.active_thread {
        r#" data-cross-thread="1""#
    } else {
        ""
    };
    let modal_ref = format!("{}/{}", escape_html(t_slug), escape_html(c_slug));
    let (extra_cls, suffix) = card_wikilink_status(ctx, t_slug, c_slug, doc);
    format!(
        r#"<a class="wikilink wikilink-card{extra_cls}" href="{href}" data-card-modal="{modal_ref}"{cross_attr} title="{tip}">{label}{suffix}</a>"#,
        tip = escape_html(&tip),
        label = escape_html(text),
    )
}

fn resolve_wikilink_html(raw_inner: &str, ctx: WikiCtx<'_>) -> Option<String> {
    let (raw_target, raw_label) = match raw_inner.split_once('|') {
        Some((t, l)) => (t.trim(), Some(l.trim())),
        None => (raw_inner.trim(), None),
    };
    if !is_valid_wikilink_target(raw_target) {
        return None;
    }
    let custom_label = raw_label.filter(|l| !l.is_empty());
    let ws = ctx.ws;
    let active_thread = ctx.active_thread;

    // 0. Spool reference `[[@mount/id]]` / `[[@mount/id|label]]` and intra-spool `[[@self/id|label]]`
    let resolved_spool = crate::identifiers::parse_spool_ref(raw_target).or_else(|| {
        ctx.active_spool_mount
            .and_then(|m| crate::identifiers::parse_spool_self_ref(raw_target).map(|id| (m, id)))
    });
    if let Some((mount, item_id)) = resolved_spool {
        let canonical_ref = format!("@{mount}/{item_id}");
        if let Some(m) = ws.spools.get_mount(mount) {
            let pin = ws.spools.get_pin(mount, item_id);
            let mut href = format!("/library/@{}/{}", escape_html(mount), escape_html(item_id));
            if !active_thread.is_empty() {
                href.push_str(&format!("?t={}", escape_html(active_thread)));
            }
            let default_lbl = pin
                .map(|p| p.title.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(canonical_ref.as_str());
            let text = custom_label.unwrap_or(default_lbl);
            let suspect = ws.spools.get_suspect(mount, item_id).is_some();
            let extra_cls = if suspect { " wikilink-suspect" } else { "" };
            let suffix = if suspect {
                r#"<span class="wlink-suf susp">&middot; suspect</span>"#
            } else {
                ""
            };
            let loc = pin
                .map(|p| p.locator.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(item_id);
            let tip = format!("{canonical_ref} ({} · {loc})", m.pack_name);
            return Some(format!(
                r#"<a class="wikilink wikilink-src{extra_cls}" href="{href}" data-spool-ref="{raw_esc}" title="{tip}">{label}{suffix}</a>"#,
                raw_esc = escape_html(&canonical_ref),
                tip = escape_html(&tip),
                label = escape_html(text),
            ));
        }
        return Some(format!(
            r#"<span class="wikilink wikilink-broken" title="Unmounted spool: {t}">[[{l}]]</span>"#,
            t = escape_html(&canonical_ref),
            l = escape_html(custom_label.unwrap_or(canonical_ref.as_str())),
        ));
    }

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
            let (extra_cls, suffix) = if ex_doc.frontmatter.suspect {
                (
                    " wikilink-suspect",
                    r#"<span class="wlink-suf susp">&middot; suspect</span>"#,
                )
            } else {
                ("", "")
            };
            let modal_attrs = if ctx.interactive_peeks {
                let s_esc = escape_html(sid);
                let e_esc = escape_html(ex_slug);
                let t_esc = escape_html(active_thread);
                format!(
                    r#" data-excerpt-modal="{s_esc}#{e_esc}" data-peek-url="/library/{s_esc}/e/{e_esc}/preview-drawer?t={t_esc}""#
                )
            } else {
                String::new()
            };
            return Some(format!(
                r#"<a class="wikilink wikilink-src{extra_cls}" href="{href}"{modal_attrs} title="{tip}">{label}{suffix}</a>"#,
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
            return Some(format_card_wikilink(ctx, t_slug, c_slug, doc, custom_label));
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
        return Some(format_card_wikilink(
            ctx,
            active_thread,
            raw_target,
            doc,
            custom_label,
        ));
    }

    // 3b. Unique cross-thread dependency match on the active card (`[[slug]]` preserved after relocation)
    if !ctx.active_deps.is_empty() {
        let mut dep_matches: Vec<(&str, &str)> = Vec::new();
        for raw_dep in ctx.active_deps {
            let (dt, dc) = crate::merkle::parse_card_ref(active_thread, raw_dep);
            if dc == raw_target && ws.card(dt, dc).is_some() && !dep_matches.contains(&(dt, dc)) {
                dep_matches.push((dt, dc));
            }
        }
        if dep_matches.len() == 1 {
            let (dt, dc) = dep_matches[0];
            if let Some(doc) = ws.card(dt, dc) {
                return Some(format_card_wikilink(ctx, dt, dc, doc, custom_label));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProtectedSpanKind {
    Math,
    Code,
}

fn next_protected_span(
    src: &str,
    i: usize,
    spans: &[ScannedMathSpan],
    span_idx: &mut usize,
    fence: &mut Option<(u8, usize)>,
) -> Option<(ProtectedSpanKind, usize)> {
    while *span_idx < spans.len() && spans[*span_idx].start < i {
        *span_idx += 1;
    }
    if *span_idx < spans.len() && i == spans[*span_idx].start {
        let end = spans[*span_idx].end;
        *span_idx += 1;
        return Some((ProtectedSpanKind::Math, end));
    }
    if let Some(next_i) = advance_code_or_fence(src, i, fence) {
        return Some((ProtectedSpanKind::Code, next_i));
    }
    if !is_escaped_backslash_parity(src.as_bytes(), i)
        && let Some(env_end) = match_top_level_math_env(src, i)
    {
        return Some((ProtectedSpanKind::Math, env_end));
    }
    None
}

fn protect_math_and_wikilinks(
    src: &str,
    sentinel: &str,
    ctx: Option<WikiCtx<'_>>,
    math_slots: &mut Vec<(String, String)>,
    wiki_slots: &mut Vec<(String, String)>,
    nl_deltas: &mut Vec<(usize, usize)>,
) -> String {
    let spans = scan_markdown_math_spans(src, None);
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    let mut span_idx = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    while i < n {
        if let Some((kind, end)) = next_protected_span(src, i, &spans, &mut span_idx, &mut fence) {
            match kind {
                ProtectedSpanKind::Math => {
                    let idx = math_slots.len();
                    let raw = &src[i..end];
                    let collapsed_nls = raw.bytes().filter(|&b| b == b'\n').count();
                    if collapsed_nls > 0 {
                        nl_deltas.push((out.len(), collapsed_nls));
                    }
                    math_slots.push((raw.to_string(), escape_html(raw)));
                    out.push_str(&format!("{sentinel}M{idx}E"));
                }
                ProtectedSpanKind::Code => out.push_str(&src[i..end]),
            }
            i = end;
            continue;
        }

        // nLab-style wiki-links [[target]] / [[target|label]] (skip when backslash-escaped)
        if let Some(wctx) = ctx
            && src[i..].starts_with("[[")
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(rel_end) = src[i + 2..].find("]]")
        {
            let inner = &src[i + 2..i + 2 + rel_end];
            if !inner.contains('\n')
                && !inner.contains('[')
                && !inner.contains(']')
                && let Some(html_link) = resolve_wikilink_html(inner, wctx)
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

/// Extract canonical `[[target]]` (with optional `|label`) and legacy `DEF:`/`CLAIM:`/`DEAD:`/`SRC:`
/// references from a Research Lab note while skipping math spans (`$...$`, `$$...$$`, `\begin{...}`)
/// and code blocks/spans so `$\mathbb{Z}_p[[T]]$` and `$A = [[1, 2], [0, 1]]$` are never extracted.
pub fn extract_trail_refs(raw: &str) -> Vec<String> {
    let norm = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    let body = match crate::model::strip_plus_frontmatter_block(&norm) {
        Ok(Some((_, b, _))) => b,
        _ => norm.as_str(),
    };
    let spans = scan_markdown_math_spans(body, None);
    let bytes = body.as_bytes();
    let n = bytes.len();
    let mut prose = String::with_capacity(n);
    let mut seen = BTreeSet::new();
    let mut i = 0usize;
    let mut span_idx = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    while i < n {
        if let Some((_, end)) = next_protected_span(body, i, &spans, &mut span_idx, &mut fence) {
            prose.push(' ');
            i = end;
            continue;
        }
        if body[i..].starts_with("[[")
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(rel_end) = body[i + 2..].find("]]")
        {
            let inner = &body[i + 2..i + 2 + rel_end];
            if !inner.contains('\n') && !inner.contains('[') && !inner.contains(']') {
                let target = inner.split('|').next().unwrap_or("").trim();
                if is_valid_wikilink_target(target) && target.len() <= 120 {
                    seen.insert(target.to_string());
                }
                i = i + 2 + rel_end + 2;
                continue;
            }
        }
        let Some(ch) = body[i..].chars().next() else {
            break;
        };
        prose.push(ch);
        i += ch.len_utf8();
    }

    for tok in prose.split_whitespace() {
        let clean = tok.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | ',' | ';' | '.' | '`' | '"' | '\''
            )
        });
        for prefix in ["DEF:", "CLAIM:", "DEAD:", "SRC:"] {
            if let Some(rest) = clean.strip_prefix(prefix)
                && is_valid_wikilink_target(rest)
                && rest.len() <= 120
            {
                seen.insert(rest.to_string());
            }
        }
    }
    seen.into_iter().collect()
}

pub(crate) fn note_file_slug(note_slug: &str) -> String {
    note_slug.replace(['/', '\\'], "__")
}

fn percent_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn map_static_url(raw_url: &str, prefix: &str) -> Option<String> {
    if !raw_url.starts_with('/') || raw_url.starts_with("//") {
        return None;
    }
    let decoded_amps = raw_url.replace("&amp;", "&");
    let (before_frag, frag) = match decoded_amps.split_once('#') {
        Some((a, b)) => (a, format!("#{b}")),
        None => (decoded_amps.as_str(), String::new()),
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
                    let ns = percent_encode_path_segment(&note_file_slug(&v));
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
                    out.push_str(&escape_html(&mapped));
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

    #[test]
    fn note_heading_line_spans_exact_across_multiline_math_fences_and_unicode() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "spans", "t1", VerificationMode::Informal).unwrap();
        let ws = Workspace::load(root).unwrap();
        // Line numbers (1-based):
        // 1: +++
        // 2: title = "Test"
        // 3: +++
        // 4:
        // 5: Intro with λ₁ and 𝔽_p.
        // 6:
        // 7: $$
        // 8: g(G_p) \ge
        // 9: \lfloor \log_3 p \rfloor + 1
        // 10: $$
        // 11:
        // 12: ## First Section
        // 13:
        // 14: \begin{align}
        // 15: a &= b \\
        // 16: c &= d
        // 17: \end{align}
        // 18:
        // 19: > ## Quoted Heading Ignored
        // 20:
        // 21: ```python
        // 22: ## Not a heading
        // 23: ```
        // 24:
        // 25: ## Second Section
        // 26: Final line.
        let md = concat!(
            "\u{feff}+++\n",
            "title = \"Test\"\n",
            "+++\n",
            "\n",
            "Intro with λ₁ and 𝔽_p.\n",
            "\n",
            "$$\n",
            "g(G_p) \\ge\n",
            "\\lfloor \\log_3 p \\rfloor + 1\n",
            "$$\n",
            "\n",
            "## First Section\n",
            "\n",
            "\\begin{align}\n",
            "a &= b \\\\\n",
            "c &= d\n",
            "\\end{align}\n",
            "\n",
            "> ## Quoted Heading Ignored\n",
            "\n",
            "```python\n",
            "## Not a heading\n",
            "```\n",
            "\n",
            "## Second Section\n",
            "Final line.\n",
        );
        let html = render_note_markdown_with_opts(
            md,
            &ws,
            "t1",
            NoteRenderOpts {
                eval: None,
                mode: NoteRenderMode::LocalEdit,
                runnable_scripts: None,
            },
        );
        assert!(
            html.contains(r#"<h2 id="sec-first-section" data-sec-line-start="12" data-sec-line-end="24">First Section</h2>"#),
            "expected exact First Section span 12..=24, got:\n{html}"
        );
        assert!(
            html.contains(r#"<h2 id="sec-second-section" data-sec-line-start="25" data-sec-line-end="26">Second Section</h2>"#),
            "expected exact Second Section span 25..=26, got:\n{html}"
        );
        assert!(
            !html.contains(r#"data-sec-line-start="19""#),
            "blockquoted heading must not get section edit attributes: {html}"
        );
    }

    #[test]
    fn note_script_chips_svg_toggle_and_math_safe_trail_refs() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "chips", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "dead-one", "Dead Idea", CardKind::DeadEnd).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/notes/scripts")).unwrap();
        std::fs::write(
            root.join("threads/t1/notes/scripts/probe.py"),
            "print('ok')\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/notes/figures")).unwrap();
        std::fs::write(
            root.join("threads/t1/notes/figures/sketch.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let mut runnable = BTreeSet::new();
        runnable.insert("probe.py".to_string());
        let md = concat!(
            "See [[dead-one]] and $A = [[1, 2], [0, 1]]$ and $\\mathbb{Z}_p[[T]]$.\n\n",
            "[probe.py](scripts/probe.py)\n\n",
            "Inline ref to [probe.py](scripts/probe.py) mid-sentence.\n\n",
            "![Sketch](figures/sketch.svg)\n",
        );
        let html = render_note_markdown_with_opts(
            md,
            &ws,
            "t1",
            NoteRenderOpts {
                eval: None,
                mode: NoteRenderMode::LocalEdit,
                runnable_scripts: Some(&runnable),
            },
        );
        assert!(html.contains("wikilink-dead"));
        assert!(html.contains("(dead end)"));
        assert!(html.contains(r#"<div class="lab-script-bar" data-script-rel="probe.py">"#));
        assert!(!html.contains(r#"<p><div class="lab-script-bar""#));
        assert!(html.contains(r#"data-lab-run-script="probe.py""#));
        assert!(html.contains(r#"class="lab-script-inline""#));
        assert!(html.contains(r#"data-svg-mode-for="sketch.svg""#));

        // ReadOnly suppresses Run button.
        let ro_html = render_note_markdown_with_opts(
            md,
            &ws,
            "t1",
            NoteRenderOpts {
                eval: None,
                mode: NoteRenderMode::ReadOnly,
                runnable_scripts: Some(&runnable),
            },
        );
        assert!(!ro_html.contains("data-lab-run-script"));

        // Math-safe ref extraction skips math matrices and power series.
        let refs = extract_trail_refs(md);
        assert_eq!(refs, vec!["dead-one".to_string()]);
    }

    #[test]
    fn protected_span_scanner_preserves_asymmetric_wikilinks_and_catches_up_after_math_env() {
        // 1. Unresolved `[[foo $x$]]` falls through so `$x$` stays math-protected.
        let mut math_slots = Vec::new();
        let mut wiki_slots = Vec::new();
        let mut nl_deltas = Vec::new();
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "scan", "t1", VerificationMode::Informal).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let ctx = WikiCtx {
            ws: &ws,
            active_thread: "t1",
            eval: None,
            active_deps: &[],
            interactive_peeks: false,
            active_spool_mount: None,
        };
        let protected = protect_math_and_wikilinks(
            "See [[foo $x$]] here.",
            "ZZ",
            Some(ctx),
            &mut math_slots,
            &mut wiki_slots,
            &mut nl_deltas,
        );
        assert_eq!(math_slots.len(), 1);
        assert_eq!(math_slots[0].0, "$x$");
        assert!(protected.contains("[[foo ZZM0E]]"));

        // 2. Invalid `[[invalid DEF:foo]]` is consumed in extract_trail_refs so `DEF:foo` does not leak.
        assert!(extract_trail_refs("Note [[invalid DEF:foo]] text.").is_empty());

        // 3. Math span `$b$` immediately after `\end{align}` (which contained `$a$`) stays protected.
        let mut math_slots2 = Vec::new();
        let mut wiki_slots2 = Vec::new();
        let mut nl_deltas2 = Vec::new();
        let env_then_math = "\\begin{align}\n$a$\n\\end{align}$b$";
        let out2 = protect_math_and_wikilinks(
            env_then_math,
            "ZZ",
            None,
            &mut math_slots2,
            &mut wiki_slots2,
            &mut nl_deltas2,
        );
        assert_eq!(out2, "ZZM0EZZM1E");
        assert_eq!(math_slots2.len(), 2);
        assert_eq!(math_slots2[1].0, "$b$");
        assert!(extract_trail_refs("\\begin{align}\n$a$\n\\end{align}$[[T]]$").is_empty());
    }

    #[test]
    fn rewrite_html_links_percent_encodes_note_slug_and_blocks_attr_breakout() {
        let html =
            r#"<p>See <a href="/t/main/notes?file=a%22%3E%3Cimg%20onerror=1">marker</a>.</p>"#;
        let rewritten = rewrite_html_links(html, 2);
        assert!(
            !rewritten.contains("a\"><img"),
            "percent-decoded quote must never break out of href attribute: {rewritten}"
        );
        assert!(
            rewritten
                .contains("href=\"../../t/main/notes/a%22%3E%3Cimg%20onerror%3D1/index.html\""),
            "unexpected rewritten link: {rewritten}"
        );
    }
}
