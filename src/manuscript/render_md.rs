use super::model::{CardRenderMode, ManuscriptEngine, PaperManifest};
use crate::bibtex::extract_bibtex_cite_keys;
use crate::library::parse_source_ref;
use crate::merkle::parse_card_ref;
use crate::tex_scan::consume_math_span;
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};

const MASK_OPEN: char = '\u{E000}';
const MASK_CLOSE: char = '\u{E001}';

pub(super) fn consume_raw_tex_env(input: &str, i: usize) -> Option<usize> {
    const RAW_ENVS: &[&str] = &[
        "equation",
        "equation*",
        "align",
        "align*",
        "alignat",
        "alignat*",
        "gather",
        "gather*",
        "multline",
        "multline*",
        "flalign",
        "flalign*",
        "eqnarray",
        "eqnarray*",
        "tabular",
    ];
    let rest = input[i..].strip_prefix("\\begin{")?;
    let end_name = rest.find('}')?;
    let env_name = &rest[..end_name];
    if !RAW_ENVS.contains(&env_name) {
        return None;
    }
    let end_tag = format!("\\end{{{env_name}}}");
    if let Some(rel) = input[i..].find(&end_tag) {
        Some(i + rel + end_tag.len())
    } else {
        Some(input.len())
    }
}

pub(super) fn consume_key_bearing_tex_cmd(input: &str, i: usize) -> Option<usize> {
    const KEY_CMDS: &[&str] = &[
        "\\cite",
        "\\ref",
        "\\eqref",
        "\\label",
        "\\pageref",
        "\\autoref",
        "\\cref",
        "\\Cref",
        "\\url",
        "\\href",
        "\\input",
        "\\include",
    ];
    let rest = &input[i..];
    let matched = KEY_CMDS.iter().find(|&&cmd| {
        rest.strip_prefix(cmd)
            .and_then(|after| after.as_bytes().first())
            .is_some_and(|&b| b == b'{' || b == b'[')
    })?;
    let mut j = i + matched.len();
    let bytes = input.as_bytes();
    // Skip optional [...] argument (e.g. \cite[Theorem 3.4]{key_name})
    if j < bytes.len() && bytes[j] == b'[' {
        j += 1;
        while j < bytes.len() && bytes[j] != b']' {
            j += 1;
        }
        if j < bytes.len() {
            j += 1;
        }
    }
    let brace_groups = if *matched == "\\href" { 2 } else { 1 };
    for _ in 0..brace_groups {
        if j < bytes.len() && bytes[j] == b'{' {
            let mut depth = 0usize;
            while j < bytes.len() {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'{' {
                    depth += 1;
                } else if bytes[j] == b'}' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                j += 1;
            }
        }
    }
    Some(j)
}

pub(super) fn escape_tex_plain_chunk(
    text: &str,
    dst: &mut String,
    inside_brackets: bool,
    escape_all_percent: bool,
) {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let nxt = chars[i + 1];
            if matches!(
                nxt,
                '_' | '&' | '%' | '#' | '^' | '$' | '{' | '}' | '\\' | '~'
            ) {
                dst.push('\\');
                dst.push(nxt);
                i += 2;
                continue;
            }
        }
        match c {
            '\r' | '\n' if inside_brackets => dst.push(' '),
            '_' => dst.push_str("\\_"),
            '&' => dst.push_str("\\&"),
            '#' => dst.push_str("\\#"),
            '^' => dst.push_str("\\textasciicircum{}"),
            '%' => {
                let preceded_by_word = i > 0 && chars[i - 1].is_ascii_alphanumeric();
                if escape_all_percent || preceded_by_word {
                    dst.push_str("\\%");
                } else {
                    dst.push('%');
                }
            }
            '[' if inside_brackets => dst.push_str("{[}"),
            ']' if inside_brackets => dst.push_str("{]}"),
            other => dst.push(other),
        }
        i += 1;
    }
}

/// Find the matching `]` of an optional TeX `[...]` argument starting at `s[0] == '['`, skipping
/// nested `[...]` inside math spans (`$...$`, `\(...\)`) and `{...}` brace groups.
pub(super) fn find_matching_tex_bracket(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut i = 1usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 1usize;
    while i < bytes.len() {
        if let Some(next_i) = consume_math_span(s, i) {
            i = next_i;
            continue;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' if brace_depth == 0 => bracket_depth += 1,
            b']' if brace_depth == 0 => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Resolution context built once per manuscript for clean cross-references, wikilink rendering,
/// collision-free TeX/Typst labels, and unplaced-wikilink diagnostics.
#[derive(Debug, Clone, Default)]
pub struct RenderLinkContext {
    /// Canonical `thread/card` -> `(env_label, label_key)` for statement-bearing placed cards.
    pub placed_labels: BTreeMap<String, (String, String)>,
    /// Canonical `thread/card` -> resolved `label_key` (including colliding-slug disambiguation).
    pub card_label_keys: BTreeMap<String, String>,
    /// Canonical `thread/card` refs attached as `backing` anywhere in the manifest.
    pub backing_cards: BTreeSet<String>,
    /// Canonical `thread/card` -> human title across workspace.
    pub card_titles: BTreeMap<String, String>,
    /// Library source id -> preferred BibTeX cite key (or source id).
    pub source_cite_keys: BTreeMap<String, String>,
    /// Mounted spool name -> preferred BibTeX cite key (`manifest.cite_key` or `spool-<pack_name>`).
    pub spool_cite_keys: BTreeMap<String, String>,
    /// `(mount, item_id)` -> locator string from `.evidence/_spools/<mount>.json` (or `item_id`).
    pub spool_locators: BTreeMap<(String, String), String>,
}

fn populate_spool_link_context(ws: &Workspace, ctx: &mut RenderLinkContext) {
    for (mount, m) in &ws.spools.config.spools {
        let cite_key = crate::spool::open_mounted_spool(&ws.spools, mount)
            .ok()
            .flatten()
            .map(|r| r.manifest().effective_cite_key())
            .unwrap_or_else(|| format!("spool-{}", m.pack_name));
        ctx.spool_cite_keys.insert(mount.clone(), cite_key);
        if let Some(pf) = ws.spools.pins.get(mount) {
            for (id, pin) in &pf.pins {
                let loc = if pin.locator.trim().is_empty() {
                    id.clone()
                } else {
                    pin.locator.trim().to_string()
                };
                ctx.spool_locators.insert((mount.clone(), id.clone()), loc);
            }
        }
    }
}

impl RenderLinkContext {
    fn base_for_workspace(ws: &Workspace) -> Self {
        let mut ctx = Self::default();
        for (th, td) in &ws.threads {
            for (cid, doc) in &td.claims {
                ctx.card_titles
                    .insert(format!("{th}/{cid}"), doc.frontmatter.title.clone());
            }
        }
        for (sid, src) in &ws.library.index.sources {
            let key = src
                .bibtex
                .as_deref()
                .and_then(|b| extract_bibtex_cite_keys(b).into_iter().next())
                .unwrap_or_else(|| sid.clone());
            ctx.source_cite_keys.insert(sid.clone(), key);
        }
        populate_spool_link_context(ws, &mut ctx);
        ctx
    }

    /// Build a workspace-wide link context for all exported `(thread, card)` pairs (used by
    /// `export_workspace_to_gerby` so `[[...]]` wiki-links and cross-thread labels resolve cleanly).
    pub fn build_for_workspace(ws: &Workspace, exported_cards: &[(String, String)]) -> Self {
        let mut ctx = Self::base_for_workspace(ws);
        let mut threads_per_slug: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (th, cid) in exported_cards {
            threads_per_slug
                .entry(cid.clone())
                .or_default()
                .insert(th.clone());
        }
        for (th, cid) in exported_cards {
            let Some(card) = ws.card(th, cid) else {
                continue;
            };
            let (env_name, env_label, _) = super::model::CardEnvKind::Auto
                .resolve(card.frontmatter.kind, &card.frontmatter.title);
            let collides = threads_per_slug.get(cid).is_some_and(|set| set.len() > 1);
            let label_key = if collides {
                format!("{env_name}:{th}-{cid}")
            } else {
                format!("{env_name}:{cid}")
            };
            let card_ref = format!("{th}/{cid}");
            ctx.card_label_keys
                .entry(card_ref.clone())
                .or_insert_with(|| label_key.clone());
            ctx.placed_labels
                .entry(card_ref)
                .or_insert_with(|| (env_label.to_string(), label_key));
        }
        ctx
    }

    pub fn build(ws: &Workspace, manifest: &PaperManifest) -> Self {
        let mut ctx = Self::base_for_workspace(ws);
        for b in manifest.backing_cards() {
            ctx.backing_cards.insert(b);
        }

        // Detect bare-slug collisions across distinct threads in placed cards so labels stay unique.
        let mut threads_per_slug: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (card_ref, _, _, _) in manifest.placed_cards() {
            if let Some((th, cid)) = card_ref.split_once('/') {
                threads_per_slug
                    .entry(cid.to_string())
                    .or_default()
                    .insert(th.to_string());
            }
        }

        // Pass 1: register statement-bearing slots first so Proof-only slots preceding or paired
        // with a Statement slot always inherit the statement slot's resolved env + label key.
        for (card_ref, _, mode, env) in manifest.placed_cards() {
            if mode == CardRenderMode::Proof {
                continue;
            }
            let Some((th, cid)) = card_ref.split_once('/') else {
                continue;
            };
            let Some(card) = ws.card(th, cid) else {
                continue;
            };
            let (env_name, env_label, _) =
                env.resolve(card.frontmatter.kind, &card.frontmatter.title);
            let collides = threads_per_slug.get(cid).is_some_and(|set| set.len() > 1);
            let label_key = if collides {
                format!("{env_name}:{th}-{cid}")
            } else {
                format!("{env_name}:{cid}")
            };
            ctx.card_label_keys
                .entry(card_ref.clone())
                .or_insert_with(|| label_key.clone());
            ctx.placed_labels
                .entry(card_ref)
                .or_insert_with(|| (env_label.to_string(), label_key));
        }
        // Pass 2: fallback for standalone Proof-only cards with no statement slot.
        for (card_ref, _, mode, env) in manifest.placed_cards() {
            if mode != CardRenderMode::Proof || ctx.card_label_keys.contains_key(&card_ref) {
                continue;
            }
            let Some((th, cid)) = card_ref.split_once('/') else {
                continue;
            };
            let Some(card) = ws.card(th, cid) else {
                continue;
            };
            let (env_name, _, _) = env.resolve(card.frontmatter.kind, &card.frontmatter.title);
            let collides = threads_per_slug.get(cid).is_some_and(|set| set.len() > 1);
            let label_key = if collides {
                format!("{env_name}:{th}-{cid}")
            } else {
                format!("{env_name}:{cid}")
            };
            ctx.card_label_keys.insert(card_ref, label_key);
        }

        ctx
    }

    pub fn label_key_for(&self, card_ref: &str, env_name: &str, card_slug: &str) -> String {
        self.card_label_keys
            .get(card_ref)
            .cloned()
            .unwrap_or_else(|| format!("{env_name}:{card_slug}"))
    }
}

/// Optional per-card metadata for resolving relative `[[slug]]` wikilinks cleanly.
pub struct WikilinkResolveScope<'a> {
    pub ctx: &'a RenderLinkContext,
    pub owner_thread: &'a str,
    pub owner_deps: &'a [String],
    pub slot_backing: &'a [String],
    pub engine: ManuscriptEngine,
    pub unplaced_out: &'a mut Vec<String>,
}

enum MaskItem {
    Raw(String),
    InlineCode(String),
    FencedCode(String),
}

enum InlineCodeSpan {
    Code(usize, String),
    /// Single-backtick wikilink `` `[[...]]` ``: returns the byte index of its closing
    /// backtick so `mask_protected_spans` still masks math inside the label while
    /// preventing the closing tick from pairing with later backticks.
    WikilinkClose(usize),
}

fn is_block_start_after_nl(bytes: &[u8], line_start: usize) -> bool {
    let mut p = line_start;
    let mut spaces = 0usize;
    while p < bytes.len() && bytes[p] == b' ' && spaces < 3 {
        p += 1;
        spaces += 1;
    }
    let Some(&first) = bytes.get(p) else {
        return false;
    };
    if first == b'#' {
        let mut q = p;
        while q < bytes.len() && bytes[q] == b'#' {
            q += 1;
        }
        if q - p <= 6 && matches!(bytes.get(q), None | Some(b' ' | b'\t' | b'\n' | b'\r')) {
            return true;
        }
    }
    if first == b'>' {
        return true;
    }
    if bytes[p..].starts_with(b"```")
        || bytes[p..].starts_with(b"~~~")
        || bytes[p..].starts_with(b"\\[")
        || bytes[p..].starts_with(b"$$")
        || bytes[p..].starts_with(b"\\begin{")
    {
        return true;
    }
    if matches!(first, b'-' | b'*' | b'+') && matches!(bytes.get(p + 1), Some(b' ' | b'\t')) {
        return true;
    }
    if first.is_ascii_digit() {
        let mut q = p;
        while q < bytes.len() && bytes[q].is_ascii_digit() {
            q += 1;
        }
        if matches!(bytes.get(q), Some(b'.' | b')'))
            && matches!(bytes.get(q + 1), Some(b' ' | b'\t'))
        {
            return true;
        }
    }
    false
}

fn consume_inline_code_span(input: &str, i: usize) -> Option<InlineCodeSpan> {
    let bytes = input.as_bytes();
    if bytes.get(i).copied() != Some(b'`') {
        return None;
    }
    let tick_len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
    let body_start = i + tick_len;
    let mut k = body_start;
    while k < bytes.len() {
        if bytes[k] == b'`' {
            let run = bytes[k..].iter().take_while(|&&b| b == b'`').count();
            if run == tick_len {
                let raw_inner = &input[body_start..k];
                // Preserve single-backtick wikilinks `` `[[...]]` `` for `convert_inline_md`,
                // neutralizing the closing tick while letting math inside labels still be masked.
                if tick_len == 1
                    && raw_inner.starts_with("[[")
                    && raw_inner.ends_with("]]")
                    && !raw_inner.contains('\n')
                {
                    return Some(InlineCodeSpan::WikilinkClose(k));
                }
                let mut content = raw_inner;
                if content.len() >= 2
                    && content.starts_with(' ')
                    && content.ends_with(' ')
                    && !content.bytes().all(|b| b == b' ')
                {
                    content = &content[1..content.len() - 1];
                }
                let normalized = content.replace('\n', " ");
                return Some(InlineCodeSpan::Code(k + run, normalized));
            }
            k += run;
            continue;
        }
        if bytes[k] == b'\n'
            && (bytes.get(k + 1).copied() == Some(b'\n') || is_block_start_after_nl(bytes, k + 1))
        {
            return None;
        }
        k += 1;
    }
    None
}

fn render_inline_code_for_engine(code: &str, engine: ManuscriptEngine) -> String {
    let mut out = String::with_capacity(code.len() + 12);
    match engine {
        ManuscriptEngine::Tex => {
            out.push_str("\\texttt{");
            for c in code.chars() {
                match c {
                    '\\' => out.push_str("\\textbackslash{}"),
                    '{' => out.push_str("\\{"),
                    '}' => out.push_str("\\}"),
                    '$' => out.push_str("\\$"),
                    '~' => out.push_str("\\textasciitilde{}"),
                    '_' => out.push_str("\\_"),
                    '%' => out.push_str("\\%"),
                    '#' => out.push_str("\\#"),
                    '&' => out.push_str("\\&"),
                    '^' => out.push_str("\\textasciicircum{}"),
                    other => out.push(other),
                }
            }
            out.push('}');
        }
        ManuscriptEngine::Typst => {
            if code.contains('`') {
                // In Typst, `` is an empty raw literal and ```... parses a leading word as a
                // language tag, so emit `#raw("...");` (terminated with `;` so adjacent `(`, `[`,
                // `;`, or `.foo` are never parsed as chained calls/field accesses).
                out.push_str("#raw(\"");
                for c in code.chars() {
                    match c {
                        '\\' => out.push_str("\\\\"),
                        '"' => out.push_str("\\\""),
                        other => out.push(other),
                    }
                }
                out.push_str("\");");
            } else {
                out.push('`');
                out.push_str(code);
                out.push('`');
            }
        }
    }
    out
}

fn consume_fenced_code_block(input: &str, i: usize) -> Option<(usize, String)> {
    // Only recognize fenced code blocks at line start (up to 3 spaces).
    let at_line_start = i == 0 || input.as_bytes()[i - 1] == b'\n';
    if !at_line_start {
        return None;
    }
    let rest = &input[i..];
    let trimmed = rest.trim_start_matches(' ');
    let indent = rest.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let fence_char = trimmed.as_bytes().first().copied()?;
    if fence_char != b'`' && fence_char != b'~' {
        return None;
    }
    let fence_len = trimmed.bytes().take_while(|&b| b == fence_char).count();
    if fence_len < 3 {
        return None;
    }
    let first_nl = rest.find('\n')?;
    let mut pos = i + first_nl + 1;
    let body_start = pos;
    while pos < input.len() {
        let line_end = input[pos..]
            .find('\n')
            .map(|r| pos + r)
            .unwrap_or(input.len());
        let line = &input[pos..line_end];
        let ltrim = line.trim_start_matches(' ');
        if ltrim.bytes().take_while(|&b| b == fence_char).count() >= fence_len
            && ltrim
                .trim_start_matches(fence_char as char)
                .trim()
                .is_empty()
        {
            let body = input[body_start..pos].trim_end_matches('\n').to_string();
            let next_pos = if line_end < input.len() {
                line_end + 1
            } else {
                line_end
            };
            return Some((next_pos, body));
        }
        pos = if line_end < input.len() {
            line_end + 1
        } else {
            line_end
        };
    }
    let body = input[body_start..].trim_end_matches('\n').to_string();
    Some((input.len(), body))
}

fn mask_protected_spans(input: &str) -> (String, Vec<MaskItem>) {
    let bytes = input.as_bytes();
    let mut masked = String::with_capacity(input.len() + 32);
    let mut items: Vec<MaskItem> = Vec::new();
    let mut i = 0usize;
    let mut skip_backtick_at: Option<usize> = None;

    while i < bytes.len() {
        if skip_backtick_at == Some(i) {
            skip_backtick_at = None;
            masked.push('`');
            i += 1;
            continue;
        }
        if let Some((next_i, code_body)) = consume_fenced_code_block(input, i) {
            let idx = items.len();
            items.push(MaskItem::FencedCode(code_body));
            masked.push_str(&format!("{MASK_OPEN}AC{idx}{MASK_CLOSE}\n"));
            i = next_i;
            continue;
        }
        if bytes[i] == b'`' {
            if let Some(span) = consume_inline_code_span(input, i) {
                match span {
                    InlineCodeSpan::Code(next_i, inline_code) => {
                        let idx = items.len();
                        items.push(MaskItem::InlineCode(inline_code));
                        masked.push_str(&format!("{MASK_OPEN}AC{idx}{MASK_CLOSE}"));
                        i = next_i;
                    }
                    InlineCodeSpan::WikilinkClose(close_i) => {
                        skip_backtick_at = Some(close_i);
                        masked.push('`');
                        i += 1;
                    }
                }
            } else {
                // CommonMark §6.1: emit an unmatched backtick run atomically as literal text
                // so LaTeX ``...'' double quotes never split into a single-tick code opener.
                let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                masked.push_str(&input[i..i + run]);
                i += run;
            }
            continue;
        }
        if let Some(next_i) = consume_math_span(input, i)
            .or_else(|| consume_raw_tex_env(input, i))
            .or_else(|| consume_key_bearing_tex_cmd(input, i))
        {
            let idx = items.len();
            items.push(MaskItem::Raw(input[i..next_i].to_string()));
            masked.push_str(&format!("{MASK_OPEN}AC{idx}{MASK_CLOSE}"));
            i = next_i;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        masked.push(ch);
        i += ch.len_utf8();
    }
    (masked, items)
}

fn unmask_protected_spans(text: &str, items: &[MaskItem], engine: ManuscriptEngine) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(start) = rest.find(MASK_OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + MASK_OPEN.len_utf8()..];
        if let Some(end) = after.find(MASK_CLOSE)
            && let Some(num_str) = after[..end].strip_prefix("AC")
            && let Ok(idx) = num_str.parse::<usize>()
            && let Some(item) = items.get(idx)
        {
            match item {
                MaskItem::Raw(raw) => out.push_str(raw),
                MaskItem::InlineCode(code) => {
                    out.push_str(&render_inline_code_for_engine(code, engine));
                }
                MaskItem::FencedCode(code) => match engine {
                    ManuscriptEngine::Tex => {
                        out.push_str("\\begin{verbatim}\n");
                        out.push_str(code);
                        out.push_str("\n\\end{verbatim}");
                    }
                    ManuscriptEngine::Typst => {
                        out.push_str("```\n");
                        out.push_str(code);
                        out.push_str("\n```");
                    }
                },
            }
            rest = &after[end + MASK_CLOSE.len_utf8()..];
            continue;
        }
        out.push(MASK_OPEN);
        rest = after;
    }
    out.push_str(rest);
    out
}

fn escape_tex_literal_arg(raw: &str, inside_brackets: bool) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\r' | '\n' => out.push(' '),
            '\\' => out.push_str("\\textbackslash{}"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '%' => out.push_str("\\%"),
            '#' => out.push_str("\\#"),
            '$' => out.push_str("\\$"),
            '&' => out.push_str("\\&"),
            '_' => out.push_str("\\_"),
            '^' => out.push_str("\\textasciicircum{}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '[' if inside_brackets => out.push_str("{[}"),
            ']' if inside_brackets => out.push_str("{]}"),
            other if !other.is_control() => out.push(other),
            _ => {}
        }
    }
    out
}

fn escape_typst_content_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\r' | '\n' => out.push(' '),
            '\\' | '#' | '[' | ']' | '$' | '*' | '_' | '<' | '>' | '`' | '@' | '~' | '/' => {
                out.push('\\');
                out.push(ch);
            }
            other if !other.is_control() => out.push(other),
            _ => {}
        }
    }
    out
}

fn sanitize_typst_cite_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
        .collect()
}

fn resolve_wikilink_token(raw_inner: &str, scope: &mut WikilinkResolveScope<'_>) -> String {
    let trimmed = raw_inner.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (target_raw, custom_lbl) = match trimmed.split_once('|') {
        Some((t, l)) => (t.trim(), Some(l.trim()).filter(|s| !s.is_empty())),
        None => (trimmed, None),
    };

    // 0. Mounted spool wikilink (`[[@spool/id]]` or `[[@spool/id|label]]`).
    if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(target_raw) {
        let cite_key = scope
            .ctx
            .spool_cite_keys
            .get(mount)
            .cloned()
            .unwrap_or_else(|| format!("spool-{mount}"));
        let locator = scope
            .ctx
            .spool_locators
            .get(&(mount.to_string(), item_id.to_string()))
            .map(String::as_str)
            .unwrap_or(item_id);
        return match scope.engine {
            ManuscriptEngine::Tex => {
                let loc_esc = escape_tex_literal_arg(locator, true);
                let key_esc = sanitize_typst_cite_key(&cite_key);
                if let Some(lbl) = custom_lbl {
                    let mut esc = String::new();
                    escape_tex_plain_chunk(lbl, &mut esc, false, true);
                    format!("{esc}~\\cite[{loc_esc}]{{{key_esc}}}")
                } else {
                    format!("\\cite[{loc_esc}]{{{key_esc}}}")
                }
            }
            ManuscriptEngine::Typst => {
                let loc_esc = escape_typst_content_text(locator);
                let key_esc = sanitize_typst_cite_key(&cite_key);
                if let Some(lbl) = custom_lbl {
                    let lbl_esc = escape_typst_content_text(lbl);
                    format!("{lbl_esc} #cite(<{key_esc}>, supplement: [{loc_esc}])")
                } else {
                    format!("#cite(<{key_esc}>, supplement: [{loc_esc}])")
                }
            }
        };
    }

    // 1. Source or excerpt wikilink (`source#excerpt` or registered library source id).
    let (sid, ex_opt) = parse_source_ref(target_raw);
    if ex_opt.is_some() || scope.ctx.source_cite_keys.contains_key(sid) {
        let cite_key = scope
            .ctx
            .source_cite_keys
            .get(sid)
            .map(String::as_str)
            .unwrap_or(sid);
        return match scope.engine {
            ManuscriptEngine::Tex => {
                if let Some(lbl) = custom_lbl {
                    let mut esc = String::new();
                    escape_tex_plain_chunk(lbl, &mut esc, false, false);
                    format!("{esc}~\\cite{{{cite_key}}}")
                } else {
                    format!("\\cite{{{cite_key}}}")
                }
            }
            ManuscriptEngine::Typst => {
                if let Some(lbl) = custom_lbl {
                    format!("{lbl} (@{cite_key})")
                } else {
                    format!("@{cite_key}")
                }
            }
        };
    }

    // 2. Resolve card reference: explicit `thread/card`, else same thread, else owning card's deps,
    // else unique placed card matching bare slug.
    let canonical = if target_raw.contains('/') {
        let (dt, dc) = parse_card_ref(scope.owner_thread, target_raw);
        format!("{dt}/{dc}")
    } else {
        let same_thread = format!("{}/{}", scope.owner_thread, target_raw);
        if scope.ctx.placed_labels.contains_key(&same_thread)
            || scope.ctx.backing_cards.contains(&same_thread)
            || scope.ctx.card_titles.contains_key(&same_thread)
        {
            same_thread
        } else if let Some(dep_hit) = scope.owner_deps.iter().find_map(|d| {
            let (dt, dc) = parse_card_ref(scope.owner_thread, d);
            (dc == target_raw).then(|| format!("{dt}/{dc}"))
        }) {
            dep_hit
        } else {
            let suffix = format!("/{target_raw}");
            let placed_hits: Vec<&String> = scope
                .ctx
                .placed_labels
                .keys()
                .filter(|k| k.ends_with(&suffix))
                .collect();
            if placed_hits.len() == 1 {
                placed_hits[0].clone()
            } else {
                same_thread
            }
        }
    };

    if let Some((env_label, label_key)) = scope.ctx.placed_labels.get(&canonical) {
        return match scope.engine {
            ManuscriptEngine::Tex => {
                let prefix = custom_lbl.unwrap_or(env_label.as_str());
                let mut esc = String::new();
                escape_tex_plain_chunk(prefix, &mut esc, false, false);
                format!("{esc}~\\ref{{{label_key}}}")
            }
            ManuscriptEngine::Typst => {
                if let Some(lbl) = custom_lbl {
                    format!("{lbl} (@{label_key})")
                } else {
                    format!("@{label_key}")
                }
            }
        };
    }

    let is_backing = scope.ctx.backing_cards.contains(&canonical)
        || scope.slot_backing.iter().any(|b| b == &canonical);
    let prose_label = custom_lbl
        .or_else(|| scope.ctx.card_titles.get(&canonical).map(String::as_str))
        .unwrap_or(target_raw);
    if !is_backing && !scope.unplaced_out.iter().any(|u| u == &canonical) {
        scope.unplaced_out.push(canonical);
    }
    match scope.engine {
        ManuscriptEngine::Tex => {
            let mut esc = String::new();
            escape_tex_plain_chunk(prose_label, &mut esc, false, false);
            esc
        }
        ManuscriptEngine::Typst => prose_label.to_string(),
    }
}

fn find_closing_double_bracket(chars: &[char], start: usize) -> Option<usize> {
    let mut j = start;
    while j + 1 < chars.len() {
        if chars[j] == ']' && chars[j + 1] == ']' {
            return Some(j);
        }
        if chars[j] == '\n' {
            return None;
        }
        j += 1;
    }
    None
}

fn find_char_pair(slice: &[char], a: char, b: char) -> Option<usize> {
    (0..slice.len().saturating_sub(1)).find(|&idx| slice[idx] == a && slice[idx + 1] == b)
}

fn find_single_emphasis_end(chars: &[char], start: usize) -> Option<usize> {
    // Require opening `*` not followed by space or `*`.
    if start >= chars.len() || chars[start].is_whitespace() || chars[start] == '*' {
        return None;
    }
    let mut j = start;
    while j < chars.len() {
        if chars[j] == '\n' {
            return None;
        }
        if chars[j] == '*'
            && (j + 1 >= chars.len() || chars[j + 1] != '*')
            && j > start
            && !chars[j - 1].is_whitespace()
        {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn push_plain_preserving_sentinels(text: &str, dst: &mut String, engine: ManuscriptEngine) {
    if engine == ManuscriptEngine::Typst {
        dst.push_str(text);
        return;
    }
    let mut rest = text;
    while let Some(pos) = rest.find(MASK_OPEN) {
        if pos > 0 {
            escape_tex_plain_chunk(&rest[..pos], dst, false, false);
        }
        let after = &rest[pos + MASK_OPEN.len_utf8()..];
        if let Some(end) = after.find(MASK_CLOSE) {
            dst.push(MASK_OPEN);
            dst.push_str(&after[..end]);
            dst.push(MASK_CLOSE);
            rest = &after[end + MASK_CLOSE.len_utf8()..];
        } else {
            dst.push(MASK_OPEN);
            rest = after;
        }
    }
    if !rest.is_empty() {
        escape_tex_plain_chunk(rest, dst, false, false);
    }
}

fn convert_inline_md(
    text: &str,
    mut scope: Option<&mut WikilinkResolveScope<'_>>,
    engine: ManuscriptEngine,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut plain = String::new();
    let mut i = 0usize;

    let flush_plain = |buf: &mut String, dst: &mut String| {
        if !buf.is_empty() {
            push_plain_preserving_sentinels(buf, dst, engine);
            buf.clear();
        }
    };

    while i < chars.len() {
        // 1. Backtick-wrapped wikilink `` `[[...]]` `` -> resolve as wikilink instead of `\texttt`.
        if chars[i] == '`'
            && i + 2 < chars.len()
            && chars[i + 1] == '['
            && chars[i + 2] == '['
            && let Some(end_br) = find_closing_double_bracket(&chars, i + 3)
            && end_br + 2 < chars.len()
            && chars[end_br + 2] == '`'
        {
            flush_plain(&mut plain, &mut out);
            let inner: String = chars[i + 3..end_br].iter().collect();
            if let Some(ref mut sc) = scope {
                out.push_str(&resolve_wikilink_token(&inner, sc));
            } else {
                push_plain_preserving_sentinels(&inner, &mut out, engine);
            }
            i = end_br + 3;
            continue;
        }

        // 2. Bare wikilink `[[...]]`
        if i + 1 < chars.len()
            && chars[i] == '['
            && chars[i + 1] == '['
            && let Some(end_br) = find_closing_double_bracket(&chars, i + 2)
        {
            flush_plain(&mut plain, &mut out);
            let inner: String = chars[i + 2..end_br].iter().collect();
            if let Some(ref mut sc) = scope {
                out.push_str(&resolve_wikilink_token(&inner, sc));
            } else {
                push_plain_preserving_sentinels(&inner, &mut out, engine);
            }
            i = end_br + 2;
            continue;
        }

        // 3. Bold `**...**`
        if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(rel) = find_char_pair(&chars[i + 2..], '*', '*')
        {
            flush_plain(&mut plain, &mut out);
            let inner: String = chars[i + 2..i + 2 + rel].iter().collect();
            let rendered_inner = convert_inline_md(&inner, scope.as_deref_mut(), engine);
            match engine {
                ManuscriptEngine::Tex => out.push_str(&format!("\\textbf{{{rendered_inner}}}")),
                ManuscriptEngine::Typst => out.push_str(&format!("*{rendered_inner}*")),
            }
            i = i + 2 + rel + 2;
            continue;
        }

        // 4. Italics `*...*` (inline code is already masked by `mask_protected_spans`)
        if chars[i] == '*'
            && (i == 0 || !chars[i - 1].is_alphanumeric())
            && let Some(end_em) = find_single_emphasis_end(&chars, i + 1)
        {
            flush_plain(&mut plain, &mut out);
            let inner: String = chars[i + 1..end_em].iter().collect();
            let rendered_inner = convert_inline_md(&inner, scope.as_deref_mut(), engine);
            match engine {
                ManuscriptEngine::Tex => out.push_str(&format!("\\emph{{{rendered_inner}}}")),
                ManuscriptEngine::Typst => out.push_str(&format!("_{rendered_inner}_")),
            }
            i = end_em + 1;
            continue;
        }

        plain.push(chars[i]);
        i += 1;
    }

    flush_plain(&mut plain, &mut out);
    out
}

fn parse_bullet_line(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
}

fn parse_numbered_line(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    let after = &trimmed[digits..];
    after
        .strip_prefix(". ")
        .or_else(|| after.strip_prefix(") "))
}

fn parse_subheading_line(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    for pfx in ["#### ", "### "] {
        if let Some(rest) = trimmed.strip_prefix(pfx) {
            let title = rest.trim();
            if !title.is_empty() {
                return Some(title);
            }
        }
    }
    None
}

/// Convert Markdown structure (subheadings, bullet/numbered lists, emphasis, code, and wikilinks)
/// into clean LaTeX or Typst while keeping math spans, raw TeX environments, key-bearing TeX
/// commands, and fenced code blocks completely intact.
pub fn convert_card_markdown(
    input: &str,
    engine: ManuscriptEngine,
    mut scope: Option<&mut WikilinkResolveScope<'_>>,
) -> String {
    let normalized = input.replace("\r\n", "\n");
    let (masked, items) = mask_protected_spans(&normalized);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ListKind {
        None,
        Bullet,
        Numbered,
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut list_kind = ListKind::None;
    let close_list = |kind: &mut ListKind, dst: &mut Vec<String>| {
        if engine == ManuscriptEngine::Tex {
            match *kind {
                ListKind::Bullet => dst.push("\\end{itemize}".to_string()),
                ListKind::Numbered => dst.push("\\end{enumerate}".to_string()),
                ListKind::None => {}
            }
        }
        *kind = ListKind::None;
    };

    for line in masked.lines() {
        if let Some(item_txt) = parse_bullet_line(line) {
            if list_kind != ListKind::Bullet {
                close_list(&mut list_kind, &mut out_lines);
                if engine == ManuscriptEngine::Tex {
                    out_lines.push("\\begin{itemize}".to_string());
                }
                list_kind = ListKind::Bullet;
            }
            let conv = convert_inline_md(item_txt, scope.as_deref_mut(), engine);
            match engine {
                ManuscriptEngine::Tex => out_lines.push(format!("  \\item {conv}")),
                ManuscriptEngine::Typst => out_lines.push(format!("- {conv}")),
            }
            continue;
        }
        if let Some(item_txt) = parse_numbered_line(line) {
            if list_kind != ListKind::Numbered {
                close_list(&mut list_kind, &mut out_lines);
                if engine == ManuscriptEngine::Tex {
                    out_lines.push("\\begin{enumerate}".to_string());
                }
                list_kind = ListKind::Numbered;
            }
            let conv = convert_inline_md(item_txt, scope.as_deref_mut(), engine);
            match engine {
                ManuscriptEngine::Tex => out_lines.push(format!("  \\item {conv}")),
                ManuscriptEngine::Typst => out_lines.push(format!("+ {conv}")),
            }
            continue;
        }

        close_list(&mut list_kind, &mut out_lines);

        if let Some(heading) = parse_subheading_line(line) {
            let conv = convert_inline_md(heading, scope.as_deref_mut(), engine);
            match engine {
                ManuscriptEngine::Tex => out_lines.push(format!("\\paragraph{{{conv}}}")),
                ManuscriptEngine::Typst => out_lines.push(format!("*{conv}.*")),
            }
            continue;
        }

        if line.trim().is_empty() {
            out_lines.push(String::new());
        } else {
            out_lines.push(convert_inline_md(line, scope.as_deref_mut(), engine));
        }
    }
    close_list(&mut list_kind, &mut out_lines);

    unmask_protected_spans(&out_lines.join("\n"), &items, engine)
}

/// Math-safe proof sketch extractor: takes the first paragraph and cuts only at sentence or word
/// boundaries outside math spans (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`), raw TeX environments,
/// and `{...}` brace groups so delimiters are never bisected.
pub fn make_proof_sketch(proof: &str) -> String {
    let first_para = proof.split("\n\n").next().unwrap_or(proof).trim();
    if first_para.chars().count() <= 240 {
        return first_para.to_string();
    }

    let bytes = first_para.as_bytes();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut best_sentence: Option<usize> = None;
    let mut best_space: Option<usize> = None;
    let mut first_block_end: Option<usize> = None;
    let mut char_pos = 0usize;
    let mut counted_up_to = 0usize;

    while i < bytes.len() {
        if let Some(next_i) = consume_math_span(first_para, i)
            .or_else(|| consume_raw_tex_env(first_para, i))
            .or_else(|| consume_key_bearing_tex_cmd(first_para, i))
        {
            if first_block_end.is_none() {
                first_block_end = Some(next_i);
            }
            i = next_i;
            continue;
        }
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next_len = first_para[i + 1..].chars().next().map_or(1, char::len_utf8);
            i += 1 + next_len;
            continue;
        }
        if bytes[i] == b'{' {
            brace_depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            brace_depth = brace_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        let ch = first_para[i..].chars().next().unwrap_or(' ');
        let next_i = i + ch.len_utf8();
        if brace_depth == 0 {
            if next_i > counted_up_to {
                char_pos += first_para[counted_up_to..next_i].chars().count();
                counted_up_to = next_i;
            }
            if char_pos <= 260 && matches!(ch, '.' | '!' | '?') {
                let followed_by_space =
                    next_i == bytes.len() || first_para[next_i..].starts_with(char::is_whitespace);
                if followed_by_space && char_pos >= 40 {
                    best_sentence = Some(next_i);
                }
            }
            if char_pos <= 240 && ch.is_whitespace() {
                best_space = Some(i);
            }
            if char_pos > 280 && (best_sentence.is_some() || best_space.is_some()) {
                break;
            }
        }
        i = next_i;
    }

    if let Some(cut) = best_sentence {
        return first_para[..cut].trim_end().to_string();
    }
    if let Some(cut) = best_space {
        let mut s = first_para[..cut].trim_end().to_string();
        s.push_str("...");
        return s;
    }
    if let Some(end) = first_block_end {
        let mut s = first_para[..end].trim_end().to_string();
        if end < first_para.len() {
            s.push_str("...");
        }
        return s;
    }
    first_para.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_lists_italics_headings_with_inline_math_intact() {
        let md = "### Bound for $L^2$ norms\n\nAssume *finite group $G$* with:\n- First $x_1 > 0$ and **strong $a_b$**.\n- Second item.\n\n1. Step $n = 1$.\n2. Step $n \\ge 2$.";
        let tex = convert_card_markdown(md, ManuscriptEngine::Tex, None);
        assert!(tex.contains("\\paragraph{Bound for $L^2$ norms}"));
        assert!(tex.contains("\\emph{finite group $G$}"));
        assert!(tex.contains("\\begin{itemize}"));
        assert!(tex.contains("\\item First $x_1 > 0$ and \\textbf{strong $a_b$}."));
        assert!(tex.contains("\\end{itemize}"));
        assert!(tex.contains("\\begin{enumerate}"));
        assert!(tex.contains("\\item Step $n \\ge 2$."));
        assert!(tex.contains("\\end{enumerate}"));
    }

    #[test]
    fn wikilinks_resolve_placed_backing_and_unplaced_across_tex_and_typst() {
        let mut ctx = RenderLinkContext::default();
        ctx.placed_labels
            .insert("t1/lem-a".into(), ("Lemma".into(), "lemma:lem-a".into()));
        ctx.backing_cards.insert("t1/lem-helper".into());
        ctx.card_titles
            .insert("t1/lem-helper".into(), "Helper Bound".into());
        ctx.card_titles
            .insert("t1/lem-missing".into(), "Unplaced Fact".into());

        let md = "By `[[lem-a]]`, [[lem-helper]], and [[lem-missing]].";
        let mut unplaced = Vec::new();
        let mut scope = WikilinkResolveScope {
            ctx: &ctx,
            owner_thread: "t1",
            owner_deps: &[],
            slot_backing: &[],
            engine: ManuscriptEngine::Tex,
            unplaced_out: &mut unplaced,
        };
        let tex = convert_card_markdown(md, ManuscriptEngine::Tex, Some(&mut scope));
        assert!(tex.contains("Lemma~\\ref{lemma:lem-a}"));
        assert!(tex.contains("Helper Bound"));
        assert!(tex.contains("Unplaced Fact"));
        assert!(!tex.contains("[["));
        assert_eq!(unplaced, vec!["t1/lem-missing"]);

        let mut unplaced_typ = Vec::new();
        let mut scope_typ = WikilinkResolveScope {
            ctx: &ctx,
            owner_thread: "t1",
            owner_deps: &[],
            slot_backing: &[],
            engine: ManuscriptEngine::Typst,
            unplaced_out: &mut unplaced_typ,
        };
        let typ = convert_card_markdown(md, ManuscriptEngine::Typst, Some(&mut scope_typ));
        assert!(typ.contains("@lemma:lem-a"));
        assert!(typ.contains("Helper Bound"));
        assert!(!typ.contains("[["));

        // Backtick-wrapped wikilink followed by inline code on the same line or in an adjacent
        // list item must resolve the wikilink and preserve both code and list structure.
        let same_line = "By `[[lem-a]]` and `x_1`.";
        let mut unplaced_sl = Vec::new();
        let mut scope_sl = WikilinkResolveScope {
            ctx: &ctx,
            owner_thread: "t1",
            owner_deps: &[],
            slot_backing: &[],
            engine: ManuscriptEngine::Tex,
            unplaced_out: &mut unplaced_sl,
        };
        let tex_sl = convert_card_markdown(same_line, ManuscriptEngine::Tex, Some(&mut scope_sl));
        assert_eq!(tex_sl, "By Lemma~\\ref{lemma:lem-a} and \\texttt{x\\_1}.");

        // Math inside a backtick-wrapped wikilink label must stay protected from TeX escaping
        // while later inline code on the same line still renders cleanly.
        let math_label = "By `[[lem-a|$x_1^2$ bound]]` and `y_0`.";
        let mut unplaced_ml = Vec::new();
        let mut scope_ml = WikilinkResolveScope {
            ctx: &ctx,
            owner_thread: "t1",
            owner_deps: &[],
            slot_backing: &[],
            engine: ManuscriptEngine::Tex,
            unplaced_out: &mut unplaced_ml,
        };
        let tex_ml = convert_card_markdown(math_label, ManuscriptEngine::Tex, Some(&mut scope_ml));
        assert_eq!(
            tex_ml,
            "By $x_1^2$ bound~\\ref{lemma:lem-a} and \\texttt{y\\_0}."
        );

        let list_md = "- see `[[lem-a]]`\n- use `foo`";
        let mut unplaced_list = Vec::new();
        let mut scope_list = WikilinkResolveScope {
            ctx: &ctx,
            owner_thread: "t1",
            owner_deps: &[],
            slot_backing: &[],
            engine: ManuscriptEngine::Tex,
            unplaced_out: &mut unplaced_list,
        };
        let tex_list = convert_card_markdown(list_md, ManuscriptEngine::Tex, Some(&mut scope_list));
        assert!(
            tex_list.contains("\\item see Lemma~\\ref{lemma:lem-a}"),
            "{tex_list:?}"
        );
        assert!(
            tex_list.contains("\\item use \\texttt{foo}"),
            "{tex_list:?}"
        );

        // Unclosed backtick in one list item must not swallow the next list item.
        let unclosed_list = "- see `broken\n- use `bar`";
        let tex_unclosed = convert_card_markdown(unclosed_list, ManuscriptEngine::Tex, None);
        assert!(
            tex_unclosed.contains("\\item use \\texttt{bar}"),
            "{tex_unclosed:?}"
        );

        // LaTeX double quotes ``...'' must stay literal and never swallow math or inline code.
        let latex_quotes = "We say ``good'' for $y_1^2$ using `foo`.";
        let tex_quotes = convert_card_markdown(latex_quotes, ManuscriptEngine::Tex, None);
        assert_eq!(
            tex_quotes,
            "We say ``good'' for $y_1^2$ using \\texttt{foo}."
        );

        // Unmatched backticks across display math must not swallow the display math block.
        let cross_math = "the `canonical' map\n\\[ f(x) = y \\]\nand the `natural' one";
        let tex_cm = convert_card_markdown(cross_math, ManuscriptEngine::Tex, None);
        assert!(tex_cm.contains("\\[ f(x) = y \\]"), "{tex_cm:?}");
        assert!(!tex_cm.contains("\\texttt{"), "{tex_cm:?}");

        // Typst inline code containing a backtick emits `#raw("...");` so trailing `(x)` or `;`
        // is never parsed as a call or swallowed by the `#`-expression.
        let typ_tick = convert_card_markdown("Use `` a`b ``(x).", ManuscriptEngine::Typst, None);
        assert_eq!(typ_tick, "Use #raw(\"a`b\");(x).");
    }

    #[test]
    fn proof_sketch_never_bisects_math_spans() {
        let long_pf = format!(
            "First sentence establishes the setup cleanly. Then we expand ${}$ for all $k \\ge 1$.",
            "a_i + b_i + ".repeat(30)
        );
        let sk = make_proof_sketch(&long_pf);
        assert_eq!(sk.matches('$').count() % 2, 0);
        assert!(sk.starts_with("First sentence establishes the setup cleanly."));

        // Backslash followed by multi-byte UTF-8 (`\u{00a0}`, `\é`, `\α`) must never panic.
        for bad in [
            format!("Proof starts\\\u{00a0}cleanly {}", "word ".repeat(80)),
            format!("Proof starts\\é cleanly {}", "word ".repeat(80)),
            format!("Proof starts\\α cleanly {}", "word ".repeat(80)),
        ] {
            let out = make_proof_sketch(&bad);
            assert!(!out.is_empty());
        }
    }
}
