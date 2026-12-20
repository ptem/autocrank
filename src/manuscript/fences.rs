use super::model::{CardRenderMode, ManuscriptEngine};
use super::render_md::find_matching_tex_bracket;
use std::collections::BTreeMap;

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
    pub prose_blocks: BTreeMap<String, ParsedProseBlock>,
    pub card_blocks: BTreeMap<String, ParsedCardBlock>,
    pub unmanaged_extra: Vec<String>,
    pub unclosed_fences: Vec<String>,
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

pub fn parse_fenced_manuscript(raw: &str, engine: ManuscriptEngine) -> ParsedManuscriptSource {
    let prefix = engine.comment_prefix();
    let marker = format!("{prefix} autocrank:");
    let mut out = ParsedManuscriptSource::default();

    enum ActiveFence {
        Preamble(Vec<String>),
        Prose {
            id: String,
            lines: Vec<String>,
        },
        Card {
            slot: String,
            card_ref: String,
            local_hash: String,
            merkle_hash: String,
            lines: Vec<String>,
        },
    }

    let describe_fence = |f: &ActiveFence| match f {
        ActiveFence::Preamble(_) => "preamble".to_string(),
        ActiveFence::Prose { id, .. } => format!("prose `{id}`"),
        ActiveFence::Card { slot, .. } => format!("card `{slot}`"),
    };
    let mut active: Option<ActiveFence> = None;
    let mut in_body = engine == ManuscriptEngine::Typst;
    let mut in_abstract_container = false;

    for (idx, line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let ln = idx + 1;
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&marker) {
            let rest = rest.trim();
            if rest == "preamble-begin" {
                if let Some(prev) = active.replace(ActiveFence::Preamble(Vec::new())) {
                    out.unclosed_fences.push(format!(
                        "unclosed {} before line {ln}",
                        describe_fence(&prev)
                    ));
                }
                continue;
            }
            if rest == "preamble-end" {
                match active.take() {
                    Some(ActiveFence::Preamble(lines)) => out.preamble = Some(lines.join("\n")),
                    Some(prev) => out.unclosed_fences.push(format!(
                        "mismatched preamble-end closing {} at line {ln}",
                        describe_fence(&prev)
                    )),
                    None => {}
                }
                continue;
            }
            if rest == "abstract-begin" {
                in_abstract_container = true;
                continue;
            }
            if rest == "abstract-end" {
                in_abstract_container = false;
                continue;
            }
            if let Some(prose_rest) = rest.strip_prefix("prose ") {
                let id = prose_rest.split_whitespace().next().unwrap_or("").trim();
                if !id.is_empty() {
                    if let Some(prev) = active.replace(ActiveFence::Prose {
                        id: id.to_string(),
                        lines: Vec::new(),
                    }) {
                        out.unclosed_fences.push(format!(
                            "unclosed {} before line {ln}",
                            describe_fence(&prev)
                        ));
                    }
                    continue;
                }
            }
            if let Some(end_prose) = rest.strip_prefix("end-prose") {
                let end_id = end_prose.trim();
                match active.take() {
                    Some(ActiveFence::Prose { id, lines }) if end_id.is_empty() || end_id == id => {
                        out.prose_blocks.insert(
                            id,
                            ParsedProseBlock {
                                text: lines.join("\n"),
                            },
                        );
                    }
                    Some(prev) => out.unclosed_fences.push(format!(
                        "mismatched end-prose `{end_id}` closing {} at line {ln}",
                        describe_fence(&prev)
                    )),
                    None => {}
                }
                continue;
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
                let local_hash = kv.get("local").cloned().unwrap_or_default();
                let merkle_hash = kv.get("hash").cloned().unwrap_or_default();
                let next = ActiveFence::Card {
                    slot,
                    card_ref,
                    local_hash,
                    merkle_hash,
                    lines: Vec::new(),
                };
                if let Some(prev) = active.replace(next) {
                    out.unclosed_fences.push(format!(
                        "unclosed {} before line {ln}",
                        describe_fence(&prev)
                    ));
                }
                continue;
            }
            if let Some(end_card) = rest.strip_prefix("end") {
                let end_key = end_card.trim();
                match active.take() {
                    Some(ActiveFence::Card {
                        slot,
                        card_ref,
                        local_hash,
                        merkle_hash,
                        lines,
                    }) if end_key.is_empty() || end_key == slot || end_key == card_ref => {
                        out.card_blocks.insert(
                            slot,
                            ParsedCardBlock {
                                local_hash,
                                merkle_hash,
                                body: lines.join("\n"),
                            },
                        );
                    }
                    Some(prev) => out.unclosed_fences.push(format!(
                        "mismatched end `{end_key}` closing {} at line {ln}",
                        describe_fence(&prev)
                    )),
                    None => {}
                }
                continue;
            }
        }

        match &mut active {
            Some(ActiveFence::Preamble(lines)) => lines.push(line.to_string()),
            Some(ActiveFence::Prose { lines, .. }) => lines.push(line.to_string()),
            Some(ActiveFence::Card { lines, .. }) => lines.push(line.to_string()),
            None => {
                if engine == ManuscriptEngine::Tex {
                    if trimmed.contains("\\begin{document}") {
                        in_body = true;
                        continue;
                    }
                    if trimmed.contains("\\end{document}") {
                        in_body = false;
                        continue;
                    }
                }
                if in_body
                    && !in_abstract_container
                    && !trimmed.is_empty()
                    && !is_generated_structural_line(trimmed, engine)
                {
                    out.unmanaged_extra.push(line.to_string());
                }
            }
        }
    }
    if let Some(prev) = active {
        out.unclosed_fences
            .push(format!("unclosed {} at end of file", describe_fence(&prev)));
    }
    out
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
    let mut s = inner.trim_start();
    if s.starts_with('[')
        && let Some(end_b) = find_matching_tex_bracket(s)
    {
        s = s[end_b + 1..].trim_start();
    }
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
