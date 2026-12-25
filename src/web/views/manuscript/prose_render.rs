use crate::bibtex::extract_bibtex_cite_keys;
use crate::manuscript::{CardRenderMode, ManuscriptInspection};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::web::types::AccessMode;
use crate::workspace::Workspace;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct CanvasCardTarget {
    pub env_label: String,
    pub display_num: String,
    pub slot_id: Option<String>,
    pub card_ref: String,
    pub title: String,
}

#[derive(Clone)]
pub(crate) struct CanvasCiteTarget {
    pub source_id: String,
    pub cite_key: String,
    pub title: String,
    pub is_spool: bool,
}

#[derive(Clone)]
pub(crate) struct CanvasExcerptTarget {
    pub source_id: String,
    pub excerpt_slug: String,
    pub short_label: String,
    pub title: String,
}

/// Manuscript-scoped cross-reference map used by the Paper canvas renderer to turn `\ref{...}`,
/// `\cite[...]{...}`, and known card/excerpt slugs inside `\texttt{...}` into readable, clickable
/// references without altering underlying LaTeX source.
#[derive(Default)]
pub(crate) struct CanvasRefMap {
    pub by_label: BTreeMap<String, CanvasCardTarget>,
    pub by_card_key: BTreeMap<String, CanvasCardTarget>,
    pub by_cite: BTreeMap<String, CanvasCiteTarget>,
    pub by_excerpt: BTreeMap<String, CanvasExcerptTarget>,
    pub is_static_export: bool,
    pub inert_chips: bool,
}

impl CanvasRefMap {
    pub(crate) fn build(ws: &Workspace, insp: &ManuscriptInspection, mode: AccessMode) -> Self {
        let mut map = Self {
            is_static_export: mode.is_static_export(),
            ..Self::default()
        };

        let mut slug_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for td in ws.threads.values() {
            for cid in td.claims.keys() {
                *slug_counts.entry(cid.as_str()).or_insert(0) += 1;
            }
        }

        // Register all workspace cards first (unplaced fallback), then overlay placed slots with numbers.
        for (th, td) in &ws.threads {
            for (cid, doc) in &td.claims {
                let card_ref = format!("{th}/{cid}");
                let tgt = CanvasCardTarget {
                    env_label: String::new(),
                    display_num: String::new(),
                    slot_id: None,
                    card_ref: card_ref.clone(),
                    title: doc.frontmatter.title.clone(),
                };
                map.by_card_key.insert(card_ref, tgt.clone());
                if slug_counts.get(cid.as_str()).copied().unwrap_or(0) == 1 {
                    map.by_card_key.insert(cid.clone(), tgt);
                }
            }
        }

        // Placed statement-bearing slots take priority with live display numbers and jump targets.
        let mut placed_slug_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for s in insp.slots.values() {
            if s.mode == CardRenderMode::Proof {
                continue;
            }
            if let Some((_, cid)) = s.card_ref.split_once('/') {
                *placed_slug_counts.entry(cid).or_insert(0) += 1;
            }
        }
        for (sid, s) in &insp.slots {
            if s.mode == CardRenderMode::Proof {
                continue;
            }
            let tgt = CanvasCardTarget {
                env_label: s.env_label.clone(),
                display_num: s.display_number.clone(),
                slot_id: Some(sid.clone()),
                card_ref: s.card_ref.clone(),
                title: s.effective_title.clone(),
            };
            if !s.label_key.is_empty() {
                map.by_label.insert(s.label_key.clone(), tgt.clone());
            }
            map.by_card_key.insert(s.card_ref.clone(), tgt.clone());
            if let Some((_, cid)) = s.card_ref.split_once('/')
                && placed_slug_counts.get(cid).copied().unwrap_or(0) == 1
            {
                map.by_card_key.insert(cid.to_string(), tgt);
            }
        }

        // Library sources (by both BibTeX cite key and source ID) and excerpts (`source#slug`).
        for (sid, src) in &ws.library.index.sources {
            let cite_key = src
                .bibtex
                .as_deref()
                .and_then(|b| extract_bibtex_cite_keys(b).into_iter().next())
                .unwrap_or_else(|| sid.clone());
            let entry = CanvasCiteTarget {
                source_id: sid.clone(),
                cite_key: cite_key.clone(),
                title: src.citation.clone(),
                is_spool: false,
            };
            map.by_cite.insert(sid.clone(), entry.clone());
            map.by_cite.insert(cite_key, entry);
        }
        for (mount, m) in &ws.spools.config.spools {
            let (cite_key, title) =
                if let Ok(Some(reader)) = crate::spool::open_mounted_spool(&ws.spools, mount) {
                    let mf = reader.manifest();
                    let t = mf
                        .citation
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("@{} ({} v{})", mount, m.pack_name, m.version));
                    (mf.effective_cite_key(), t)
                } else {
                    (
                        format!("spool-{}", m.pack_name),
                        format!("@{} ({} v{})", mount, m.pack_name, m.version),
                    )
                };
            let entry = CanvasCiteTarget {
                source_id: mount.clone(),
                cite_key: cite_key.clone(),
                title,
                is_spool: true,
            };
            map.by_cite.insert(mount.clone(), entry.clone());
            map.by_cite
                .insert(format!("spool-{}", m.pack_name), entry.clone());
            map.by_cite.insert(cite_key, entry);
        }
        for (sid, ex_map) in &ws.library.excerpts {
            for (ex_slug, ex_doc) in ex_map {
                let loc = ex_doc.frontmatter.locator.as_deref().unwrap_or("").trim();
                let short_label = if !loc.is_empty() {
                    format!("{sid}, {loc}")
                } else {
                    let t = ex_doc.frontmatter.title.trim();
                    if !t.is_empty() && t.chars().count() <= 36 {
                        format!("{sid}, {t}")
                    } else {
                        format!("{sid}#{ex_slug}")
                    }
                };
                map.by_excerpt.insert(
                    format!("{sid}#{ex_slug}"),
                    CanvasExcerptTarget {
                        source_id: sid.clone(),
                        excerpt_slug: ex_slug.clone(),
                        short_label,
                        title: ex_doc.frontmatter.title.clone(),
                    },
                );
            }
        }

        map
    }
}

/// Convert lightweight LaTeX prose markup outside math spans (`\textbf{}`, `\emph{}`, `\textit{}`,
/// `\texttt{}`, `\cite[...]{}`, `\ref{}`, `\eqref{}`, nested `enumerate`/`itemize` lists, and `~`)
/// into clean Markdown before running `render_markdown_with_math`.
pub(crate) fn render_tex_prose_preview(input: &str) -> String {
    render_tex_prose_preview_with_refs(input, None)
}

pub(crate) fn render_tex_prose_preview_with_refs(
    input: &str,
    refs: Option<&CanvasRefMap>,
) -> String {
    let mut ref_slots: Vec<String> = Vec::new();
    let sentinel = unique_ref_sentinel(input);
    let converted = tex_prose_to_markdown(input, refs, &sentinel, &mut ref_slots);
    let html = render_markdown_with_math(&converted);
    if ref_slots.is_empty() {
        return html;
    }
    restore_ref_slots(&html, &sentinel, &ref_slots)
}

fn unique_ref_sentinel(input: &str) -> String {
    let mut s = "ACMSREFTOK".to_string();
    while input.contains(&s) {
        s.push('X');
    }
    s
}

fn strip_html_tags_to_plain(snippet: &str) -> String {
    let mut out = String::with_capacity(snippet.len());
    let mut in_tag = false;
    for ch in snippet.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn is_url_attr_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "href" | "src" | "action" | "formaction" | "xlink:href" | "poster" | "data"
    )
}

/// Inspect the HTML prefix `html[..target_idx]` to determine whether `target_idx` falls inside
/// an open HTML tag `<...>`, and if so return the current attribute name (if inside an attribute
/// value) so `restore_ref_slots` never injects raw HTML tags or `javascript:` URLs into attributes.
fn html_tag_context_at(html: &str, target_idx: usize) -> Option<Option<String>> {
    let bytes = html.as_bytes();
    let end = target_idx.min(bytes.len());
    let mut i = 0usize;
    let mut in_tag = false;
    let mut quote: Option<u8> = None;
    let mut last_attr: Option<String> = None;
    while i < end {
        let b = bytes[i];
        if !in_tag {
            if b == b'<' {
                in_tag = true;
                quote = None;
                last_attr = None;
                i += 1;
                // Skip tag name
                while i < end && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if b == q {
                quote = None;
                last_attr = None;
            }
            i += 1;
            continue;
        }
        if b == b'>' {
            in_tag = false;
            last_attr = None;
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b':' || b == b'-' {
            let start = i;
            while i < end
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
            {
                i += 1;
            }
            let name = &html[start..i];
            let mut j = i;
            while j < end && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < end && bytes[j] == b'=' {
                last_attr = Some(name.to_string());
                i = j + 1;
                while i < end && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
            continue;
        }
        i += 1;
    }
    if in_tag { Some(last_attr) } else { None }
}

fn restore_ref_slots(html: &str, sentinel: &str, slots: &[String]) -> String {
    if !html.contains(sentinel) {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len() + slots.len() * 32);
    let mut pos = 0usize;
    while let Some(rel) = html[pos..].find(sentinel) {
        let start = pos + rel;
        out.push_str(&html[pos..start]);
        let after = start + sentinel.len();
        if let Some(end_rel) = html[after..].find('Z')
            && let Ok(idx) = html[after..after + end_rel].parse::<usize>()
            && let Some(snip) = slots.get(idx)
        {
            match html_tag_context_at(html, start) {
                None => out.push_str(snip),
                Some(Some(ref attr)) if is_url_attr_name(attr) => {
                    // Never expand card titles/labels into URL attributes (`href`/`src`),
                    // preventing stored `javascript:` XSS after `sanitize_markdown_url`.
                }
                Some(_) => {
                    let plain = strip_html_tags_to_plain(snip);
                    out.push_str(&escape_html(&plain));
                }
            }
            pos = after + end_rel + 1;
            continue;
        }
        out.push_str(sentinel);
        pos = after;
    }
    out.push_str(&html[pos..]);
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Itemize,
    Enumerate,
}

/// Find the byte index of the `}` matching the `{` immediately before `after_open`, tracking
/// nested `{...}` and escaped `\{`/`\}` safely.
fn find_balanced_brace_end(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut depth = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Skip an optional `[...]` argument (e.g. `\begin{enumerate}[(a)]`, `\item[(i)]`, `\cite[Thm. 1]{k}`).
fn strip_optional_bracket_arg(s: &str) -> (Option<&str>, &str) {
    let trimmed = s.trim_start_matches([' ', '\t']);
    let Some(after_open) = trimmed.strip_prefix('[') else {
        return (None, s);
    };
    let bytes = after_open.as_bytes();
    let mut depth = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
            if depth == 0 {
                return (Some(&after_open[..i]), &after_open[i + 1..]);
            }
        }
        i += 1;
    }
    (None, s)
}

fn ends_with_env_word(out: &str, env_label: &str) -> bool {
    let trimmed = out.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{00A0}');
    let word = trimmed
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("");
    if word.is_empty() {
        return false;
    }
    if word.eq_ignore_ascii_case(env_label) {
        return true;
    }
    matches!(
        word.to_ascii_lowercase().as_str(),
        "theorem"
            | "theorems"
            | "thm"
            | "lemma"
            | "lemmas"
            | "lem"
            | "proposition"
            | "propositions"
            | "prop"
            | "corollary"
            | "corollaries"
            | "cor"
            | "definition"
            | "definitions"
            | "def"
            | "example"
            | "remark"
            | "conjecture"
            | "section"
            | "appendix"
    )
}

fn push_ref_slot(out: &mut String, sentinel: &str, slots: &mut Vec<String>, html: String) {
    let idx = slots.len();
    slots.push(html);
    out.push_str(&format!("{sentinel}{idx}Z"));
}

fn render_placed_card_ref_html(
    tgt: &CanvasCardTarget,
    include_env: bool,
    paren: bool,
    inert: bool,
) -> String {
    let label = if include_env && !tgt.env_label.is_empty() {
        format!("{} {}", tgt.env_label, tgt.display_num)
    } else {
        tgt.display_num.clone()
    };
    let disp = if paren { format!("({label})") } else { label };
    let tip = format!(
        "Jump to {} {}: {}",
        tgt.env_label, tgt.display_num, tgt.title
    );
    if inert {
        return format!(
            r#"<span class="ms-inline-ref" title="{}">{}</span>"#,
            escape_html(&tip),
            escape_html(&disp),
        );
    }
    let sid = tgt.slot_id.as_deref().unwrap_or("");
    format!(
        r#"<button type="button" class="ms-inline-ref" data-ms-jump-slot="{}" title="{}">{}</button>"#,
        escape_html(sid),
        escape_html(&tip),
        escape_html(&disp),
    )
}

fn render_unplaced_card_ref_html(tgt: &CanvasCardTarget, is_static: bool) -> String {
    let disp = if !tgt.title.trim().is_empty() && tgt.title.chars().count() <= 44 {
        tgt.title.as_str()
    } else {
        tgt.card_ref.split('/').next_back().unwrap_or(&tgt.card_ref)
    };
    let tip = format!("Unplaced card {}: {}", tgt.card_ref, tgt.title);
    if !is_static && let Some((th, cid)) = tgt.card_ref.split_once('/') {
        let th_e = escape_html(th);
        let cid_e = escape_html(cid);
        return format!(
            r#"<a class="ms-inline-ref is-unplaced" href="/t/{th_e}/c/{cid_e}" data-card-modal="{th_e}/{cid_e}" title="{}">{}</a>"#,
            escape_html(&tip),
            escape_html(disp),
        );
    }
    format!(
        r#"<span class="ms-inline-ref is-unplaced" title="{}">{}</span>"#,
        escape_html(&tip),
        escape_html(disp),
    )
}

fn render_single_cite_part(refs: &CanvasRefMap, key: &str, text: &str) -> String {
    let Some(ct) = refs.by_cite.get(key) else {
        return escape_html(text);
    };
    let tip = if ct.title.is_empty() {
        if ct.is_spool {
            format!("@{}", ct.source_id)
        } else {
            ct.source_id.clone()
        }
    } else if ct.is_spool {
        format!("@{} \u{00b7} {}", ct.source_id, ct.title)
    } else {
        format!("{} \u{00b7} {}", ct.source_id, ct.title)
    };
    if refs.is_static_export || refs.inert_chips {
        return format!(
            r#"<span class="ms-inline-cite" title="{}">{}</span>"#,
            escape_html(&tip),
            escape_html(text),
        );
    }
    let href = if ct.is_spool {
        format!(
            "/library/spools?mount={}",
            crate::web::types::percent_encode_query(&ct.source_id)
        )
    } else {
        crate::web::urls::library_source_url(&ct.source_id, None)
    };
    format!(
        r#"<a class="ms-inline-cite" href="{}" title="{}">{}</a>"#,
        escape_html(&href),
        escape_html(&tip),
        escape_html(text),
    )
}

fn render_cite_html(refs: &CanvasRefMap, keys_raw: &str, opt_note: Option<&str>) -> String {
    let keys: Vec<&str> = keys_raw
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .collect();
    if keys.is_empty() {
        return String::new();
    }
    let note_suffix = opt_note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(", {s}"))
        .unwrap_or_default();
    if keys.len() == 1 {
        if let Some(ct) = refs.by_cite.get(keys[0]) {
            let text = format!("[{}{note_suffix}]", ct.cite_key);
            return render_single_cite_part(refs, keys[0], &text);
        }
        let joined = format!("[{}{note_suffix}]", keys[0]);
        return format!(
            r#"<span class="ms-inline-cite">{}</span>"#,
            escape_html(&joined)
        );
    }
    let any_resolved = keys.iter().any(|k| refs.by_cite.contains_key(*k));
    if !any_resolved {
        let joined = format!("[{}{note_suffix}]", keys.join(", "));
        return format!(
            r#"<span class="ms-inline-cite">{}</span>"#,
            escape_html(&joined)
        );
    }
    let parts: Vec<String> = keys
        .iter()
        .map(|k| {
            let disp = refs
                .by_cite
                .get(*k)
                .map(|ct| ct.cite_key.as_str())
                .unwrap_or(*k);
            render_single_cite_part(refs, k, disp)
        })
        .collect();
    format!(
        r#"<span class="ms-inline-cite">[{}{}]</span>"#,
        parts.join(", "),
        escape_html(&note_suffix)
    )
}

fn render_excerpt_ref_html(ex: &CanvasExcerptTarget, is_static: bool) -> String {
    let text = format!("[{}]", ex.short_label);
    let tip = format!("{}#{} \u{00b7} {}", ex.source_id, ex.excerpt_slug, ex.title);
    if is_static {
        return format!(
            r#"<span class="ms-inline-cite" title="{}">{}</span>"#,
            escape_html(&tip),
            escape_html(&text),
        );
    }
    let href = crate::web::urls::library_excerpt_url(&ex.source_id, &ex.excerpt_slug, None);
    format!(
        r#"<a class="ms-inline-cite" href="{}" title="{}">{}</a>"#,
        escape_html(&href),
        escape_html(&tip),
        escape_html(&text),
    )
}

fn cont_indent_cols(stack: &[(ListKind, usize, usize)]) -> usize {
    stack.iter().map(|(_, _, w)| *w).sum()
}

fn item_indent_cols(stack: &[(ListKind, usize, usize)]) -> usize {
    stack
        .iter()
        .take(stack.len().saturating_sub(1))
        .map(|(_, _, w)| *w)
        .sum()
}

fn next_line_is_list_control(s: &str) -> bool {
    let t = s.trim_start_matches([' ', '\t']);
    t.starts_with("\\item")
        || t.starts_with("\\begin{enumerate}")
        || t.starts_with("\\begin{itemize}")
        || t.starts_with("\\end{enumerate}")
        || t.starts_with("\\end{itemize}")
}

fn tex_prose_to_markdown(
    input: &str,
    refs: Option<&CanvasRefMap>,
    sentinel: &str,
    ref_slots: &mut Vec<String>,
) -> String {
    let mut list_stack: Vec<(ListKind, usize, usize)> = Vec::new();
    tex_prose_to_markdown_inner(input, &mut list_stack, refs, sentinel, ref_slots)
}

fn try_consume_inline_cmd(
    rest: &str,
    out: &mut String,
    refs: Option<&CanvasRefMap>,
    sentinel: &str,
    ref_slots: &mut Vec<String>,
) -> Option<usize> {
    // 2b. Escaped backslash / LaTeX line break (`\\` or `\\*[...]` / `\\[...]`) so a following
    //     `(note)` or `[4pt]` never falls into `\(` / `\[` math detection.
    if let Some(after_br) = rest.strip_prefix("\\\\") {
        let mut consumed = 2;
        if let Some(after_star) = after_br.strip_prefix('*') {
            consumed += 1;
            let (opt, rem) = strip_optional_bracket_arg(after_star);
            if opt.is_some() {
                consumed += after_star.len() - rem.len();
            }
        } else {
            let (opt, rem) = strip_optional_bracket_arg(after_br);
            if opt.is_some() {
                consumed += after_br.len() - rem.len();
            }
        }
        out.push_str(&rest[..consumed]);
        return Some(consumed);
    }

    // 3. `\cite[opt]{keys}` (with optional bracket note).
    if let Some(after_cite) = rest.strip_prefix("\\cite")
        && after_cite
            .as_bytes()
            .first()
            .is_some_and(|&b| b == b'{' || b == b'[')
    {
        let (opt_note, rem) = strip_optional_bracket_arg(after_cite);
        if let Some(after_brace) = rem.strip_prefix('{')
            && let Some(end_brace) = find_balanced_brace_end(after_brace)
        {
            let inner = &after_brace[..end_brace];
            let consumed = rest.len() - (after_brace.len() - end_brace - 1);
            if let Some(rmap) = refs {
                let html = render_cite_html(rmap, inner, opt_note);
                push_ref_slot(out, sentinel, ref_slots, html);
            } else {
                let note_s = opt_note
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(", {s}"))
                    .unwrap_or_default();
                out.push_str(&format!("`[{inner}{note_s}]`"));
            }
            return Some(consumed);
        }
    }

    // 4. Cross-references: `\ref{}`, `\eqref{}`, `\autoref{}`, `\cref{}`, `\Cref{}`.
    for (cmd, force_env, paren) in [
        ("\\ref{", false, false),
        ("\\eqref{", false, true),
        ("\\autoref{", true, false),
        ("\\cref{", true, false),
        ("\\Cref{", true, false),
    ] {
        if let Some(after) = rest.strip_prefix(cmd)
            && let Some(end_brace) = find_balanced_brace_end(after)
        {
            let key = after[..end_brace].trim();
            if let Some(rmap) = refs
                && let Some(tgt) = rmap.by_label.get(key)
                && tgt.slot_id.is_some()
            {
                let include_env = force_env || !ends_with_env_word(out, &tgt.env_label);
                let html = render_placed_card_ref_html(tgt, include_env, paren, rmap.inert_chips);
                push_ref_slot(out, sentinel, ref_slots, html);
            } else if paren {
                out.push_str(&format!("`({key})`"));
            } else {
                out.push_str(&format!("`{key}`"));
            }
            return Some(cmd.len() + end_brace + 1);
        }
    }

    // 5. Inline formatting (`\texttt` with smart slug resolution, plus `\textbf`, `\emph`, `\textit`).
    if let Some(after) = rest.strip_prefix("\\texttt{")
        && let Some(end_brace) = find_balanced_brace_end(after)
    {
        let clean = after[..end_brace]
            .replace("\\_", "_")
            .replace("\\%", "%")
            .replace("\\#", "#")
            .replace("\\&", "&");
        let trimmed = clean.trim();
        let resolved_html = refs.and_then(|rmap| {
            let inert = rmap.is_static_export || rmap.inert_chips;
            if let Some(ex) = rmap.by_excerpt.get(trimmed) {
                Some(render_excerpt_ref_html(ex, inert))
            } else {
                rmap.by_card_key.get(trimmed).map(|tgt| {
                    if tgt.slot_id.is_some() {
                        let include_env = !ends_with_env_word(out, &tgt.env_label);
                        render_placed_card_ref_html(tgt, include_env, false, rmap.inert_chips)
                    } else {
                        render_unplaced_card_ref_html(tgt, inert)
                    }
                })
            }
        });
        if let Some(html) = resolved_html {
            push_ref_slot(out, sentinel, ref_slots, html);
        } else {
            out.push('`');
            out.push_str(&clean);
            out.push('`');
        }
        return Some("\\texttt{".len() + end_brace + 1);
    }

    for (cmd, delim) in [("\\textbf{", "**"), ("\\emph{", "*"), ("\\textit{", "*")] {
        if let Some(after) = rest.strip_prefix(cmd)
            && let Some(end_brace) = find_balanced_brace_end(after)
        {
            out.push_str(delim);
            out.push_str(&tex_prose_to_markdown_inner(
                &after[..end_brace],
                &mut Vec::new(),
                refs,
                sentinel,
                ref_slots,
            ));
            out.push_str(delim);
            return Some(cmd.len() + end_brace + 1);
        }
    }
    None
}

fn consume_math_span(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if start + 1 < bytes.len()
        && bytes[start] == b'$'
        && bytes[start + 1] == b'$'
        && !crate::tex_scan::is_escaped_by_backslashes(bytes, start)
    {
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'$'
                && bytes[i + 1] == b'$'
                && !crate::tex_scan::is_escaped_by_backslashes(bytes, i)
            {
                return Some(i + 2);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    if bytes[start] == b'$' && !crate::tex_scan::is_escaped_by_backslashes(bytes, start) {
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next_len = input[i + 1..].chars().next().map_or(0, char::len_utf8);
                i += 1 + next_len;
                continue;
            }
            if bytes[i] == b'$' {
                return Some(i + 1);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    if bytes[start] == b'\\'
        && start + 1 < bytes.len()
        && (bytes[start + 1] == b'(' || bytes[start + 1] == b'[')
        && !crate::tex_scan::is_escaped_by_backslashes(bytes, start)
    {
        let close = if bytes[start + 1] == b'(' { b')' } else { b']' };
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'\\'
                && bytes[i + 1] == close
                && !crate::tex_scan::is_escaped_by_backslashes(bytes, i)
            {
                return Some(i + 2);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    None
}

fn tex_prose_to_markdown_inner(
    input: &str,
    list_stack: &mut Vec<(ListKind, usize, usize)>,
    refs: Option<&CanvasRefMap>,
    sentinel: &str,
    ref_slots: &mut Vec<String>,
) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 48);
    let mut i = 0usize;

    while i < bytes.len() {
        // 0. Keep continuation paragraphs and display math indented inside active list items
        //    so CommonMark never prematurely closes an outer `<ol>` after nested bullets/math.
        if bytes[i] == b'\n' && !list_stack.is_empty() {
            out.push('\n');
            i += 1;
            let mut j = i;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] != b'\n' && !next_line_is_list_control(&input[j..]) {
                let pad = cont_indent_cols(list_stack);
                for _ in 0..pad {
                    out.push(' ');
                }
                i = j;
            }
            continue;
        }

        // 1. Pass display and inline math spans through verbatim.
        if let Some(end) = consume_math_span(input, i) {
            out.push_str(&input[i..end]);
            i = end;
            continue;
        }

        let rest = &input[i..];

        // 2. LaTeX list environments (`enumerate`, `itemize`) and `\item`.
        if bytes[i] == b'\\' {
            if let Some(after) = rest
                .strip_prefix("\\begin{enumerate}")
                .or_else(|| rest.strip_prefix("\\begin{itemize}"))
            {
                let kind = if rest.starts_with("\\begin{enumerate}") {
                    ListKind::Enumerate
                } else {
                    ListKind::Itemize
                };
                let (_, rem) = strip_optional_bracket_arg(after);
                let consumed = rest.len() - rem.len();
                let init_w = match kind {
                    ListKind::Enumerate => 3,
                    ListKind::Itemize => 2,
                };
                list_stack.push((kind, 0, init_w));
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if list_stack.len() == 1 && !out.ends_with("\n\n") && !out.is_empty() {
                    out.push('\n');
                }
                i += consumed;
                continue;
            }
            if let Some(after) = rest
                .strip_prefix("\\end{enumerate}")
                .or_else(|| rest.strip_prefix("\\end{itemize}"))
            {
                let consumed = rest.len() - after.len();
                list_stack.pop();
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                if list_stack.is_empty() {
                    out.push('\n');
                }
                i += consumed;
                continue;
            }
            if let Some(after_item) = rest.strip_prefix("\\item")
                && after_item
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphabetic())
            {
                let (opt_lbl, rem) = strip_optional_bracket_arg(after_item);
                let rem = rem.trim_start_matches([' ', '\t']);
                let consumed = rest.len() - rem.len();
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                let pad = item_indent_cols(list_stack);
                for _ in 0..pad {
                    out.push(' ');
                }
                if let Some((kind, counter, width)) = list_stack.last_mut() {
                    *counter += 1;
                    match kind {
                        ListKind::Enumerate => {
                            let m = format!("{counter}. ");
                            *width = m.len();
                            out.push_str(&m);
                        }
                        ListKind::Itemize => {
                            *width = 2;
                            out.push_str("- ");
                        }
                    }
                } else {
                    out.push_str("- ");
                }
                if let Some(lbl) = opt_lbl
                    && !lbl.trim().is_empty()
                {
                    out.push_str("**");
                    out.push_str(&tex_prose_to_markdown_inner(
                        lbl.trim(),
                        &mut Vec::new(),
                        refs,
                        sentinel,
                        ref_slots,
                    ));
                    out.push_str("** ");
                }
                i += consumed;
                continue;
            }

            if let Some(consumed) =
                try_consume_inline_cmd(rest, &mut out, refs, sentinel, ref_slots)
            {
                i += consumed;
                continue;
            }

            // 6. Common LaTeX text escapes outside math.
            let mut unescaped = false;
            for (esc, plain) in [
                ("\\textasciicircum{}", "^"),
                ("\\_", "_"),
                ("\\&", "&"),
                ("\\%", "%"),
                ("\\#", "#"),
            ] {
                if rest.starts_with(esc) {
                    out.push_str(plain);
                    i += esc.len();
                    unescaped = true;
                    break;
                }
            }
            if unescaped {
                continue;
            }
        } else if bytes[i] == b'{' {
            if rest.starts_with("{[}") {
                out.push('[');
                i += 3;
                continue;
            }
            if rest.starts_with("{]}") {
                out.push(']');
                i += 3;
                continue;
            }
        } else if bytes[i] == b'~' {
            out.push('\u{00A0}');
            i += 1;
            continue;
        }

        let ch = rest.chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_nested_tex_lists_and_textbf_containing_inline_math() {
        let tex = "Intro $x_1$.\n\\begin{enumerate}\n\\item \\textbf{(Well-defined $2$-abacus involution)} For $\\lambda \\in \\mathcal{P}$:\n\\begin{itemize}\n\\item preserves $|\\lambda|$;\\item swaps $2$-hooks.\n\\end{itemize}\n\\item[(ii)] Second property.\n\\end{enumerate}";
        let html = render_tex_prose_preview(tex);
        assert!(!html.contains("\\begin{enumerate}"));
        assert!(!html.contains("\\begin{itemize}"));
        assert!(!html.contains("\\item"));
        assert!(!html.contains("\\textbf{"));
        assert!(html.contains("<ol>"));
        assert!(html.contains("<ul>"));
        assert!(html.contains("<strong>(Well-defined $2$-abacus involution)</strong>"));
        assert!(html.contains("<strong>(ii)</strong> Second property."));
    }

    #[test]
    fn multi_paragraph_nested_enumerate_keeps_single_ordered_list() {
        let tex = "\\begin{enumerate}\n\\item \\textbf{(Part 1)} Suppose:\n\\begin{itemize}\n\\item $\\Delta(t) \\ge 0$,\n\\item when $n \\ge 1$, $\\Delta(n+1) \\ge 0$,\n\\end{itemize}\nthen there exists an injection\n$$\\coprod_{j=1}^M P_j \\hookrightarrow Q$$\nand hence the bound holds.\n\\item \\textbf{(Part 2)} Second item.\n\\item \\textbf{(Part 3)} Third item.\n\\end{enumerate}";
        let html = render_tex_prose_preview(tex);
        assert_eq!(
            html.matches("<ol>").count(),
            1,
            "nested itemize + continuation text + display math must NOT split <ol>: {html}"
        );
        assert!(html.contains("<strong>(Part 2)</strong>"));
        assert!(html.contains("<strong>(Part 3)</strong>"));
    }

    #[test]
    fn resolves_refs_cites_and_known_slugs_without_duplicating_env_word() {
        let mut rmap = CanvasRefMap::default();
        rmap.by_label.insert(
            "thm:main".into(),
            CanvasCardTarget {
                env_label: "Theorem".into(),
                display_num: "6.1".into(),
                slot_id: Some("t1/main:full".into()),
                card_ref: "t1/main".into(),
                title: "Main Result".into(),
            },
        );
        rmap.by_cite.insert(
            "han-2008".into(),
            CanvasCiteTarget {
                source_id: "han-2008".into(),
                cite_key: "han-2008".into(),
                title: "Hook lengths".into(),
                is_spool: false,
            },
        );
        rmap.by_excerpt.insert(
            "han-2008#thm-5-12".into(),
            CanvasExcerptTarget {
                source_id: "han-2008".into(),
                excerpt_slug: "thm-5-12".into(),
                short_label: "han-2008, Theorem 5.12".into(),
                title: "Bivariate generating function".into(),
            },
        );
        let tex = "By Theorem~\\ref{thm:main}, bare \\ref{thm:main}, \\cite[Thm. 1]{han-2008}, and \\texttt{han-2008\\#thm-5-12}.";
        let html = render_tex_prose_preview_with_refs(tex, Some(&rmap));
        assert!(
            html.contains(">6.1</button>"),
            "expected non-duplicated number: {html}"
        );
        assert!(
            html.contains(">Theorem 6.1</button>"),
            "expected full label for bare ref: {html}"
        );
        assert!(
            html.contains("[han-2008, Thm. 1]"),
            "expected cite with note: {html}"
        );
        assert!(
            html.contains("[han-2008, Theorem 5.12]"),
            "expected resolved excerpt slug: {html}"
        );
    }

    #[test]
    fn restore_ref_slots_blocks_url_attr_xss_and_escapes_text_attrs() {
        let mut rmap = CanvasRefMap::default();
        rmap.by_label.insert(
            "thm:evil".into(),
            CanvasCardTarget {
                env_label: "Theorem".into(),
                display_num: "1".into(),
                slot_id: None,
                card_ref: "t1/evil".into(),
                title: "javascript:alert(1)".into(),
            },
        );
        // Simulate a Markdown link whose URL or title contains a ref-slot sentinel.
        let sentinel = "ACXREF0Z";
        let html_in_href = format!(r#"<a href="{sentinel}" title="{sentinel}">click</a>"#);
        let slots = vec![r#"<span title="t1/evil">javascript:alert(1)</span>"#.to_string()];
        let out = restore_ref_slots(&html_in_href, "ACXREF", &slots);
        assert!(
            out.contains(r#"href="""#),
            "ref slot inside href must be dropped to prevent javascript: XSS, got: {out}"
        );
        assert!(
            out.contains(r#"title="javascript:alert(1)""#),
            "ref slot inside non-URL attr should expand to escaped plain text, got: {out}"
        );
        assert!(
            !out.contains("<span"),
            "HTML tags from slot must not be injected inside attributes: {out}"
        );
    }
}
