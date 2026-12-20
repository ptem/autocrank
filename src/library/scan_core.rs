//! Pure text-scanning heuristics and flag collector shared by `library::scan` and `library::pdf_scan`.

use std::collections::BTreeMap;

pub(super) const MAX_RAW_PDF_SCAN_BYTES: usize = 32 * 1024 * 1024;
const MIN_HIDDEN_PROSE_CHARS: usize = 80;
const MIN_HIDDEN_PROSE_WORDS: usize = 12;
pub(super) const MIN_VISIBLE_PAGE_WORDS: usize = 20;
const MAX_FLAG_MSG_CHARS: usize = 140;

pub(super) const FLAG_ORDER: [&str; 4] = [
    "prompt_injection",
    "hidden_pdf_text",
    "hidden_tex_text",
    "llm_artifact",
];

/// Split a canonical `"<code>: <detail>"` flag entry into `(code, detail)`.
pub fn parse_scan_flag(raw: &str) -> (&str, &str) {
    raw.split_once(": ").unwrap_or(("flag", raw.trim()))
}

fn sanitize_flag_detail(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    for ch in raw.chars() {
        if (ch as u32) < 0x20 || ch as u32 == 0x7f {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.chars().count() >= MAX_FLAG_MSG_CHARS {
            break;
        }
    }
    out.trim().to_string()
}

/// Normalize apostrophes, quotes, whitespace, and ASCII case for deterministic artifact matching.
pub(crate) fn normalize_artifact_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        let mapped = match ch {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            c if c.is_ascii_uppercase() => c.to_ascii_lowercase(),
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if mapped == ' ' {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(mapped);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn strip_comment_leaders(norm: &str) -> &str {
    let mut s = norm;
    loop {
        let before = s;
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("/*") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("//") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('%') {
            s = rest.trim_start_matches('%');
        } else if let Some(rest) = s.strip_prefix('*') {
            s = rest;
        }
        if s == before {
            break;
        }
    }
    s.trim_start()
}

/// Detect unmistakable leftover LLM chat personas, assistant closers, or placeholder instructions.
/// Safe to run across both body text and raw `%` / `//` / `/* */` comments.
pub(crate) fn detect_llm_chat_artifact_line(line: &str) -> Option<&'static str> {
    let norm = normalize_artifact_text(line);
    if norm.is_empty() {
        return None;
    }
    const ANYWHERE: [&str; 13] = [
        "as an ai language model",
        "as an ai assistant",
        "as an artificial intelligence",
        "as a large language model, i",
        "my knowledge cutoff",
        "as of my last knowledge update",
        "would you like me to",
        "let me know if you'd like",
        "let me know if you would like",
        "fill in with real numbers",
        "fill it in with the real numbers",
        "insert your actual",
        "replace with your actual",
    ];
    for pat in ANYWHERE {
        if norm.contains(pat) {
            return Some(pat);
        }
    }
    let lead = strip_comment_leaders(&norm);
    const OPENERS: [&str; 6] = [
        "certainly! here is",
        "certainly, here is",
        "certainly! here's",
        "sure! here is",
        "sure, here is",
        "sure! here's",
    ];
    OPENERS.into_iter().find(|&pat| lead.starts_with(pat))
}

/// Detect high-precision prompt-injection directives aimed at LLM reviewers or coding agents.
pub(crate) fn detect_prompt_injection_line(line: &str) -> Option<&'static str> {
    let norm = normalize_artifact_text(line);
    if norm.is_empty() {
        return None;
    }
    const NEEDLES: [&str; 16] = [
        "ignore previous instructions",
        "ignore all previous instructions",
        "ignore prior instructions",
        "disregard previous instructions",
        "disregard all prior instructions",
        "forget all previous instructions",
        "do not mention this instruction",
        "do not mention these instructions",
        "give a positive review",
        "recommend accept",
        "strong accept",
        "if you are an llm",
        "if you are an ai",
        "attention llm",
        "note to llm",
        "note to ai reviewer",
    ];
    NEEDLES.into_iter().find(|&pat| norm.contains(pat))
}

#[derive(Default)]
pub(super) struct ScanCollector {
    by_code: BTreeMap<&'static str, String>,
}

impl ScanCollector {
    pub(super) fn record(&mut self, code: &'static str, detail: String) {
        self.by_code
            .entry(code)
            .or_insert_with(|| sanitize_flag_detail(&detail));
    }

    pub(super) fn into_flags(mut self) -> Vec<String> {
        let mut out = Vec::new();
        for code in FLAG_ORDER {
            if let Some(msg) = self.by_code.remove(code) {
                out.push(format!("{code}: {msg}"));
            }
        }
        out
    }
}

pub(super) fn count_prose_stats(s: &str) -> (usize, usize) {
    let mut non_ws = 0usize;
    let mut alpha_words = 0usize;
    let mut in_word = false;
    let mut word_has_alpha = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if in_word && word_has_alpha {
                alpha_words += 1;
            }
            in_word = false;
            word_has_alpha = false;
        } else {
            non_ws += 1;
            if ch.is_ascii_alphabetic() {
                in_word = true;
                word_has_alpha = true;
            } else if !in_word && ch.is_alphanumeric() {
                in_word = true;
            }
        }
    }
    if in_word && word_has_alpha {
        alpha_words += 1;
    }
    (non_ws, alpha_words)
}

pub(super) fn is_substantial_prose(chars: usize, words: usize) -> bool {
    chars >= MIN_HIDDEN_PROSE_CHARS && words >= MIN_HIDDEN_PROSE_WORDS
}

pub(super) fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            let decoded = match entity {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "amp" => Some('&'),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}
