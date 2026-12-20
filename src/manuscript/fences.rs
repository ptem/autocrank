use super::model::ManuscriptEngine;
use std::collections::BTreeMap;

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
