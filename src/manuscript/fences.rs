use super::model::{CardRenderMode, ManuscriptEngine};
use super::render_md::find_matching_tex_bracket;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSlotParts {
    pub statement: String,
    pub proof: String,
    pub raw_wrapper_fallback: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedProseBlock {
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct ParsedCardBlock {
    pub local_hash: String,
    pub merkle_hash: String,
    pub body: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedManuscriptSource {
    pub preamble: Option<String>,
    pub custom_preamble: Vec<String>,
    pub prose_blocks: BTreeMap<String, ParsedProseBlock>,
    pub card_blocks: BTreeMap<String, ParsedCardBlock>,
    pub unmanaged_extra: Vec<String>,
    pub unclosed_fences: Vec<String>,
    pub duplicate_fences: Vec<String>,
}

pub(super) fn resolve_begin_fence_slot(begin_rest: &str) -> String {
    let (card_ref, kv) = parse_kv_tokens(begin_rest);
    let mode = kv.get("mode").map(String::as_str).unwrap_or("full");
    kv.get("slot")
        .cloned()
        .unwrap_or_else(|| format!("{card_ref}:{mode}"))
}

pub(super) fn parse_kv_tokens(rest: &str) -> (String, BTreeMap<String, String>) {
    let mut parts = rest.split_whitespace();
    let first = parts.next().unwrap_or("").to_string();
    let mut map = BTreeMap::new();
    for tok in parts {
        if let Some((k, v)) = tok.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    (first, map)
}

enum FenceDirective<'a> {
    PreambleBegin,
    PreambleEnd,
    AbstractBegin,
    AbstractEnd,
    ProseBegin(&'a str),
    ProseEnd(&'a str),
    CardBegin {
        slot: String,
        card_ref: String,
        local_hash: String,
        merkle_hash: String,
    },
    CardEnd(&'a str),
}

enum ActiveFence {
    Preamble {
        start_line: usize,
        lines: Vec<String>,
    },
    Prose {
        start_line: usize,
        id: String,
        lines: Vec<String>,
    },
    Card {
        start_line: usize,
        slot: String,
        card_ref: String,
        local_hash: String,
        merkle_hash: String,
        lines: Vec<String>,
    },
}

impl ActiveFence {
    fn describe(&self) -> String {
        match self {
            Self::Preamble { .. } => "preamble".to_string(),
            Self::Prose { id, .. } => format!("prose `{id}`"),
            Self::Card { slot, .. } => format!("card `{slot}`"),
        }
    }

    fn diag_parts(&self) -> (&'static str, &str, usize) {
        match self {
            Self::Preamble { start_line, .. } => ("preamble", "", *start_line),
            Self::Prose { start_line, id, .. } => ("prose", id.as_str(), *start_line),
            Self::Card {
                start_line, slot, ..
            } => ("card", slot.as_str(), *start_line),
        }
    }
}

fn parse_fence_directive(rest: &str) -> Option<FenceDirective<'_>> {
    if rest == "preamble-begin" {
        return Some(FenceDirective::PreambleBegin);
    }
    if rest == "preamble-end" {
        return Some(FenceDirective::PreambleEnd);
    }
    if rest == "abstract-begin" {
        return Some(FenceDirective::AbstractBegin);
    }
    if rest == "abstract-end" {
        return Some(FenceDirective::AbstractEnd);
    }
    if let Some(prose_rest) = rest.strip_prefix("prose ") {
        let id = prose_rest.split_whitespace().next().unwrap_or("").trim();
        if !id.is_empty() {
            return Some(FenceDirective::ProseBegin(id));
        }
        return None;
    }
    if rest == "end-prose" {
        return Some(FenceDirective::ProseEnd(""));
    }
    if let Some(end_prose) = rest.strip_prefix("end-prose ") {
        return Some(FenceDirective::ProseEnd(end_prose.trim()));
    }
    if let Some(begin_rest) = rest.strip_prefix("begin ") {
        let (card_ref, kv) = parse_kv_tokens(begin_rest);
        let mode = kv
            .get("mode")
            .cloned()
            .unwrap_or_else(|| "full".to_string());
        let slot = kv
            .get("slot")
            .cloned()
            .unwrap_or_else(|| format!("{card_ref}:{mode}"));
        return Some(FenceDirective::CardBegin {
            slot,
            card_ref,
            local_hash: kv.get("local").cloned().unwrap_or_default(),
            merkle_hash: kv.get("hash").cloned().unwrap_or_default(),
        });
    }
    if rest == "end" {
        return Some(FenceDirective::CardEnd(""));
    }
    if let Some(end_card) = rest.strip_prefix("end ") {
        return Some(FenceDirective::CardEnd(end_card.trim()));
    }
    None
}

struct FenceParseState<'a> {
    out: ParsedManuscriptSource,
    diag_label: Option<&'a str>,
    diagnostics: Vec<String>,
    active: Option<ActiveFence>,
    seen_prose: BTreeSet<String>,
    seen_slots: BTreeSet<String>,
    abstract_start_line: Option<usize>,
    saw_preamble_end: bool,
    saw_body_directive: bool,
}

impl<'a> FenceParseState<'a> {
    fn open_fence(&mut self, next: ActiveFence, opened_label: &str, ln: usize) {
        if let Some(prev) = self.active.replace(next) {
            self.out
                .unclosed_fences
                .push(format!("unclosed {} before line {ln}", prev.describe()));
            if let Some(rel) = self.diag_label {
                let (k, id, sl) = prev.diag_parts();
                self.diagnostics.push(format!(
                    "{rel}:L{ln}: nested `{opened_label}` while `{k} {id}` (L{sl}) is still open"
                ));
            }
        }
    }

    fn record_mismatch(&mut self, close_label: &str, prev: &ActiveFence, ln: usize) {
        self.out.unclosed_fences.push(format!(
            "mismatched {close_label} closing {} at line {ln}",
            prev.describe()
        ));
        if let Some(rel) = self.diag_label {
            let (k, id, sl) = prev.diag_parts();
            self.diagnostics.push(format!(
                "{rel}:L{ln}: mismatched `{close_label}` while `{k} {id}` (L{sl}) is still open"
            ));
        }
    }

    fn record_stray(&mut self, close_label: &str, kind_desc: &str, ln: usize) {
        if let Some(rel) = self.diag_label {
            self.diagnostics.push(format!(
                "{rel}:L{ln}: stray `{close_label}` without opening {kind_desc}"
            ));
        }
    }

    fn apply_directive(&mut self, dir: FenceDirective<'_>, ln: usize) {
        match dir {
            FenceDirective::PreambleBegin => {
                self.open_fence(
                    ActiveFence::Preamble {
                        start_line: ln,
                        lines: Vec::new(),
                    },
                    "preamble-begin",
                    ln,
                );
            }
            FenceDirective::PreambleEnd => match self.active.take() {
                Some(ActiveFence::Preamble { lines, .. }) => {
                    self.out.preamble = Some(lines.join("\n"));
                    self.saw_preamble_end = true;
                }
                Some(prev) => self.record_mismatch("preamble-end", &prev, ln),
                None => self.record_stray("preamble-end", "fence", ln),
            },
            FenceDirective::AbstractBegin => {
                self.saw_body_directive = true;
                if let Some(prev_ln) = self.abstract_start_line {
                    self.out.unclosed_fences.push(format!(
                        "nested abstract-begin at line {ln} (previous at line {prev_ln})"
                    ));
                    if let Some(rel) = self.diag_label {
                        self.diagnostics.push(format!(
                            "{rel}:L{ln}: nested `abstract-begin` while `abstract-begin` (L{prev_ln}) is still open"
                        ));
                    }
                }
                self.abstract_start_line = Some(ln);
            }
            FenceDirective::AbstractEnd => {
                if self.abstract_start_line.take().is_none() {
                    self.record_stray("abstract-end", "abstract-begin", ln);
                }
            }
            FenceDirective::ProseBegin(id) => {
                self.saw_body_directive = true;
                self.open_fence(
                    ActiveFence::Prose {
                        start_line: ln,
                        id: id.to_string(),
                        lines: Vec::new(),
                    },
                    &format!("prose {id}"),
                    ln,
                );
                if !self.seen_prose.insert(id.to_string()) {
                    self.out
                        .duplicate_fences
                        .push(format!("duplicate prose fence id `{id}` at line {ln}"));
                    if let Some(rel) = self.diag_label {
                        self.diagnostics
                            .push(format!("{rel}:L{ln}: duplicate prose fence id `{id}`"));
                    }
                }
            }
            FenceDirective::ProseEnd(end_id) => match self.active.take() {
                Some(ActiveFence::Prose { id, lines, .. }) if end_id.is_empty() || end_id == id => {
                    self.out.prose_blocks.insert(
                        id,
                        ParsedProseBlock {
                            text: lines.join("\n"),
                        },
                    );
                }
                Some(prev) => {
                    self.record_mismatch(&format!("end-prose {end_id}"), &prev, ln);
                }
                None => self.record_stray(&format!("end-prose {end_id}"), "fence", ln),
            },
            FenceDirective::CardBegin {
                slot,
                card_ref,
                local_hash,
                merkle_hash,
            } => {
                self.saw_body_directive = true;
                let slot_for_diag = slot.clone();
                self.open_fence(
                    ActiveFence::Card {
                        start_line: ln,
                        slot,
                        card_ref,
                        local_hash,
                        merkle_hash,
                        lines: Vec::new(),
                    },
                    &slot_for_diag,
                    ln,
                );
                if !self.seen_slots.insert(slot_for_diag.clone()) {
                    self.out.duplicate_fences.push(format!(
                        "duplicate card fence slot `{slot_for_diag}` at line {ln}"
                    ));
                    if let Some(rel) = self.diag_label {
                        self.diagnostics.push(format!(
                            "{rel}:L{ln}: duplicate card fence slot `{slot_for_diag}`"
                        ));
                    }
                }
            }
            FenceDirective::CardEnd(end_key) => match self.active.take() {
                Some(ActiveFence::Card {
                    slot,
                    card_ref,
                    local_hash,
                    merkle_hash,
                    lines,
                    ..
                }) if end_key.is_empty() || end_key == slot || end_key == card_ref => {
                    self.out.card_blocks.insert(
                        slot,
                        ParsedCardBlock {
                            local_hash,
                            merkle_hash,
                            body: lines.join("\n"),
                        },
                    );
                }
                Some(prev) => self.record_mismatch(&format!("end {end_key}"), &prev, ln),
                None => self.record_stray(&format!("end {end_key}"), "card fence", ln),
            },
        }
    }
}

const VERBATIM_ENVS: &[&str] = &["verbatim", "verbatim*", "Verbatim", "lstlisting", "minted"];

fn update_raw_or_verbatim_state(
    line: &str,
    engine: ManuscriptEngine,
    in_tex_verb: &mut Option<&'static str>,
    in_typst_raw: &mut Option<usize>,
) -> bool {
    match engine {
        ManuscriptEngine::Tex => {
            if let Some(env) = *in_tex_verb {
                let end_tag = format!("\\end{{{env}}}");
                if line.contains(&end_tag) {
                    *in_tex_verb = None;
                }
                return true;
            }
            let code = crate::tex_scan::strip_tex_comment_line(line);
            for &env in VERBATIM_ENVS {
                let begin_tag = format!("\\begin{{{env}}}");
                if let Some(pos) = code.find(&begin_tag) {
                    let after = &code[pos + begin_tag.len()..];
                    let end_tag = format!("\\end{{{env}}}");
                    if !after.contains(&end_tag) {
                        *in_tex_verb = Some(env);
                    }
                    break;
                }
            }
            false
        }
        ManuscriptEngine::Typst => {
            let trimmed = line.trim_start();
            let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
            if let Some(open_ticks) = *in_typst_raw {
                if ticks >= open_ticks && trimmed[ticks..].trim().is_empty() {
                    *in_typst_raw = None;
                }
                return true;
            }
            if ticks >= 3 {
                let rest = &trimmed[ticks..];
                let closer = "`".repeat(ticks);
                if !rest.contains(&closer) {
                    *in_typst_raw = Some(ticks);
                }
            }
            false
        }
    }
}

fn is_typst_preamble_directive(trimmed: &str) -> bool {
    trimmed.starts_with("#import ")
        || trimmed.starts_with("#let ")
        || trimmed.starts_with("#set ")
        || trimmed.starts_with("#show ")
}

fn typst_delim_delta(line: &str) -> i32 {
    let cleaned = crate::tex_scan::mask_typst_comments_only(line);
    let mut delta = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for b in cleaned.bytes() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' | b'(' | b'[' => delta += 1,
            b'}' | b')' | b']' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn parse_fenced_manuscript_inner(
    raw: &str,
    engine: ManuscriptEngine,
    diag_label: Option<&str>,
) -> (ParsedManuscriptSource, Vec<String>) {
    let prefix = engine.comment_prefix();
    let marker = format!("{prefix} autocrank:");
    let mut state = FenceParseState {
        out: ParsedManuscriptSource::default(),
        diag_label,
        diagnostics: Vec::new(),
        active: None,
        seen_prose: BTreeSet::new(),
        seen_slots: BTreeSet::new(),
        abstract_start_line: None,
        saw_preamble_end: false,
        saw_body_directive: false,
    };
    let mut in_body = engine == ManuscriptEngine::Typst;
    let mut in_tex_verb: Option<&'static str> = None;
    let mut in_typst_raw: Option<usize> = None;
    let mut typst_preamble_depth: i32 = 0;

    for (idx, line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let ln = idx + 1;
        let trimmed = line.trim();
        let was_raw =
            update_raw_or_verbatim_state(line, engine, &mut in_tex_verb, &mut in_typst_raw);
        if !was_raw
            && let Some(rest) = trimmed.strip_prefix(&marker)
            && let Some(dir) = parse_fence_directive(rest.trim())
        {
            typst_preamble_depth = 0;
            state.apply_directive(dir, ln);
            continue;
        }

        match &mut state.active {
            Some(ActiveFence::Preamble { lines, .. })
            | Some(ActiveFence::Prose { lines, .. })
            | Some(ActiveFence::Card { lines, .. }) => lines.push(line.to_string()),
            None => {
                if engine == ManuscriptEngine::Tex {
                    if !was_raw {
                        let code = crate::tex_scan::strip_tex_comment_line(line);
                        if code.contains("\\begin{document}") {
                            in_body = true;
                            state.saw_body_directive = true;
                            continue;
                        }
                        if code.contains("\\end{document}") {
                            in_body = false;
                            continue;
                        }
                    }
                    if !in_body
                        && state.saw_preamble_end
                        && !state.saw_body_directive
                        && !trimmed.is_empty()
                    {
                        state.out.custom_preamble.push(line.to_string());
                        continue;
                    }
                } else if !state.saw_body_directive && state.saw_preamble_end {
                    if typst_preamble_depth > 0 {
                        state.out.custom_preamble.push(line.to_string());
                        if !was_raw {
                            typst_preamble_depth =
                                (typst_preamble_depth + typst_delim_delta(line)).max(0);
                        }
                        continue;
                    }
                    if !trimmed.is_empty()
                        && !is_generated_structural_line(trimmed, engine)
                        && is_typst_preamble_directive(trimmed)
                    {
                        state.out.custom_preamble.push(line.to_string());
                        if !was_raw {
                            typst_preamble_depth = typst_delim_delta(line).max(0);
                        }
                        continue;
                    }
                    if !trimmed.is_empty() && is_generated_structural_line(trimmed, engine) {
                        state.saw_body_directive = true;
                    }
                }
                if in_body
                    && state.abstract_start_line.is_none()
                    && !trimmed.is_empty()
                    && !is_generated_structural_line(trimmed, engine)
                {
                    state.out.unmanaged_extra.push(line.to_string());
                }
            }
        }
    }
    if let Some(prev) = state.active {
        state
            .out
            .unclosed_fences
            .push(format!("unclosed {} at end of file", prev.describe()));
        if let Some(rel) = state.diag_label {
            let (k, id, sl) = prev.diag_parts();
            state.diagnostics.push(format!(
                "{rel}:L{sl}: unclosed `{k} {id}` fence (missing matching closing marker)"
            ));
        }
    }
    if let Some(abs_ln) = state.abstract_start_line {
        state.out.unclosed_fences.push(format!(
            "unclosed abstract-begin (line {abs_ln}) at end of file"
        ));
        if let Some(rel) = state.diag_label {
            state.diagnostics.push(format!(
                "{rel}:L{abs_ln}: unclosed `abstract-begin` fence (missing `abstract-end`)"
            ));
        }
    }
    (state.out, state.diagnostics)
}

pub fn parse_fenced_manuscript(raw: &str, engine: ManuscriptEngine) -> ParsedManuscriptSource {
    parse_fenced_manuscript_inner(raw, engine, None).0
}

/// Validate `% autocrank:` / `// autocrank:` fence balance and uniqueness for post-edit hooks,
/// sharing the canonical parser with `parse_fenced_manuscript`.
pub fn validate_manuscript_fences(
    raw: &str,
    engine: ManuscriptEngine,
    rel_label: &str,
) -> Vec<String> {
    parse_fenced_manuscript_inner(raw, engine, Some(rel_label)).1
}

fn is_generated_structural_line(trimmed: &str, engine: ManuscriptEngine) -> bool {
    match engine {
        ManuscriptEngine::Tex => {
            trimmed == "\\maketitle"
                || trimmed == "\\appendix"
                || trimmed.starts_with("\\section{")
                || trimmed.starts_with("\\subsection{")
                || trimmed.starts_with("\\subsubsection{")
                || trimmed.starts_with("\\label{ac-sec:")
                || trimmed.starts_with("\\bibliographystyle{")
                || trimmed.starts_with("\\bibliography{")
        }
        ManuscriptEngine::Typst => {
            trimmed.starts_with("= ")
                || trimmed.starts_with("== ")
                || trimmed.starts_with("=== ")
                || trimmed == "#set heading(numbering: \"A.1\")"
                || trimmed == "#counter(heading).update(0)"
                || trimmed.starts_with("#bibliography(")
        }
    }
}

/// Find the byte span `(inner, after)` of `\begin{env_name}...\end{env_name}`
/// starting at `src[0]` (`\begin{env_name}`), tracking nested `\begin{env_name}` / `\end{env_name}`
/// occurrences safely.
fn parse_balanced_tex_env<'a>(src: &'a str, env_name: &str) -> Option<(&'a str, &'a str)> {
    let begin_tag = format!("\\begin{{{env_name}}}");
    let end_tag = format!("\\end{{{env_name}}}");
    if !src.starts_with(&begin_tag) {
        return None;
    }
    let mut pos = begin_tag.len();
    let mut depth = 1usize;
    while pos < src.len() {
        let rest = &src[pos..];
        let next_b = rest.find(&begin_tag);
        let next_e = rest.find(&end_tag)?;
        if let Some(nb) = next_b
            && nb < next_e
        {
            depth += 1;
            pos += nb + begin_tag.len();
            continue;
        }
        depth -= 1;
        if depth == 0 {
            let inner = &src[begin_tag.len()..pos + next_e];
            let after = &src[pos + next_e + end_tag.len()..];
            return Some((inner, after));
        }
        pos += next_e + end_tag.len();
    }
    None
}

fn read_leading_tex_env_name(src: &str) -> Option<&str> {
    let rest = src.strip_prefix("\\begin{")?;
    let end = rest.find('}')?;
    let name = &rest[..end];
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'*' || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(name)
}

fn strip_optional_bracket_and_label(inner: &str) -> String {
    let mut s = inner.trim_start();
    if s.starts_with('[')
        && let Some(end_b) = find_matching_tex_bracket(s)
    {
        s = s[end_b + 1..].trim_start();
    }
    if let Some(after_lbl) = s.strip_prefix("\\label{")
        && let Some(end_brace) = after_lbl.find('}')
    {
        s = after_lbl[end_brace + 1..].trim_start();
    }
    s.trim().to_string()
}

fn strip_optional_bracket_only(inner: &str) -> String {
    // Only treat `[...]` as LaTeX's `\begin{proof}[...]` optional heading when it appears on the
    // same line right after `\begin{proof}` (never after a newline, so body text like `[Step 1]`
    // on the first line of the proof is preserved verbatim).
    let same_line = inner.trim_start_matches([' ', '\t']);
    let mut s = if same_line.starts_with('[')
        && let Some(end_b) = find_matching_tex_bracket(same_line)
    {
        same_line[end_b + 1..].trim_start()
    } else {
        inner.trim_start()
    };
    if let Some(after_ph) = s.strip_prefix("\\ifdefined\\phantomsection\\phantomsection\\fi") {
        s = after_ph.trim_start();
    }
    if let Some(after_lbl) = s.strip_prefix("\\label{ac-proof:")
        && let Some(end_brace) = after_lbl.find('}')
    {
        s = after_lbl[end_brace + 1..].trim_start();
    }
    s.trim().to_string()
}

/// Extract inner statement and proof bodies from a fenced card block (`pb.body`) across all five
/// `CardRenderMode` variants and both LaTeX and Typst engines. Sets `raw_wrapper_fallback = true`
/// whenever the user hand-edited the outer wrapper into a shape that cannot be safely stripped.
pub fn extract_slot_inner_parts(
    body: &str,
    mode: CardRenderMode,
    engine: ManuscriptEngine,
) -> ExtractedSlotParts {
    let trimmed = body.replace("\r\n", "\n");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return ExtractedSlotParts {
            statement: String::new(),
            proof: String::new(),
            raw_wrapper_fallback: false,
        };
    }

    match engine {
        ManuscriptEngine::Tex => extract_tex_slot_inner_parts(trimmed, mode),
        ManuscriptEngine::Typst => extract_typst_slot_inner_parts(trimmed, mode),
    }
}

fn extract_tex_slot_inner_parts(trimmed: &str, mode: CardRenderMode) -> ExtractedSlotParts {
    if mode == CardRenderMode::Proof {
        if let Some((pf_inner, after)) = parse_balanced_tex_env(trimmed, "proof")
            && after.trim().is_empty()
        {
            return ExtractedSlotParts {
                statement: String::new(),
                proof: strip_optional_bracket_only(pf_inner),
                raw_wrapper_fallback: false,
            };
        }
        return ExtractedSlotParts {
            statement: String::new(),
            proof: trimmed.to_string(),
            raw_wrapper_fallback: true,
        };
    }

    let Some(env_name) = read_leading_tex_env_name(trimmed) else {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    };
    if env_name == "proof" {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    }
    let Some((stmt_inner, rest)) = parse_balanced_tex_env(trimmed, env_name) else {
        return ExtractedSlotParts {
            statement: trimmed.to_string(),
            proof: String::new(),
            raw_wrapper_fallback: true,
        };
    };
    let statement = strip_optional_bracket_and_label(stmt_inner);
    let rest_trim = rest.trim();
    if rest_trim.is_empty() {
        return ExtractedSlotParts {
            statement,
            proof: String::new(),
            raw_wrapper_fallback: false,
        };
    }
    if let Some((pf_inner, after)) = parse_balanced_tex_env(rest_trim, "proof")
        && after.trim().is_empty()
    {
        return ExtractedSlotParts {
            statement,
            proof: strip_optional_bracket_only(pf_inner),
            raw_wrapper_fallback: false,
        };
    }
    ExtractedSlotParts {
        statement,
        proof: rest_trim.to_string(),
        raw_wrapper_fallback: true,
    }
}

fn find_anchored_typst_proof_marker(text: &str) -> Option<(usize, &'static str)> {
    const MARKERS: &[&str] = &[
        "_Proof._ ",
        "_Proof sketch._ ",
        "_Proof._\n",
        "_Proof sketch._\n",
    ];
    for &m in MARKERS {
        if text.starts_with(m) {
            return Some((0, m));
        }
    }
    let mut best: Option<(usize, &'static str)> = None;
    for &m in MARKERS {
        let needle = format!("\n{m}");
        if let Some(pos) = text.find(&needle) {
            let start = pos + 1;
            if best.is_none_or(|(b, _)| start < b) {
                best = Some((start, m));
            }
        }
    }
    best
}

fn extract_typst_slot_inner_parts(trimmed: &str, mode: CardRenderMode) -> ExtractedSlotParts {
    if mode == CardRenderMode::Proof {
        if let Some((0, marker)) = find_anchored_typst_proof_marker(trimmed) {
            return ExtractedSlotParts {
                statement: String::new(),
                proof: trimmed[marker.len()..].trim().to_string(),
                raw_wrapper_fallback: false,
            };
        }
        return ExtractedSlotParts {
            statement: String::new(),
            proof: trimmed.to_string(),
            raw_wrapper_fallback: true,
        };
    }

    let (stmt_chunk, proof_str) = match find_anchored_typst_proof_marker(trimmed) {
        Some((pos, marker)) => (
            trimmed[..pos].trim(),
            trimmed[pos + marker.len()..].trim().to_string(),
        ),
        None => (trimmed, String::new()),
    };

    if let Some((head, body_raw)) = stmt_chunk.split_once('\n') {
        let head_t = head.trim();
        let body_t = body_raw.trim();
        if head_t.starts_with('*')
            && head_t.contains(".*")
            && let Some(inner) = body_t.strip_prefix('_').and_then(|s| s.strip_suffix('_'))
        {
            return ExtractedSlotParts {
                statement: inner.trim().to_string(),
                proof: proof_str,
                raw_wrapper_fallback: false,
            };
        }
    }
    ExtractedSlotParts {
        statement: stmt_chunk.to_string(),
        proof: proof_str,
        raw_wrapper_fallback: true,
    }
}
