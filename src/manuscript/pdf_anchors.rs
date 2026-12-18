use super::model::{CardRenderMode, ManuscriptEngine, PaperManifest};
use super::sync::CardSlotInspection;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// PDF navigation target resolved from LaTeX `paper.aux`.
/// `dest` is populated ONLY when `hyperref` actually wrote `\hyper@newdestlabel` destinations
/// into `paper.aux`; otherwise clients fall back cleanly to `#page=<page>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PdfAnchor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest: Option<String>,
}

impl PdfAnchor {
    pub fn is_empty(&self) -> bool {
        self.page.is_none() && self.dest.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ManuscriptPdfAnchors {
    pub slots: BTreeMap<String, PdfAnchor>,
    pub sections: BTreeMap<String, PdfAnchor>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedAuxAnchors {
    pub has_hyperref_dests: bool,
    pub labels: BTreeMap<String, PdfAnchor>,
    pub toc_sections: Vec<PdfAnchor>,
}

/// Read a single balanced `{...}` group starting at `s[0] == '{'`, handling escaped `\{`/`\}`.
fn read_braced_group(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut i = 1usize;
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[1..i], &s[i + 1..]));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_page_num(raw: &str) -> Option<u32> {
    let t = raw.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<u32>().ok().filter(|&p| p >= 1)
}

/// Parse `\newlabel{...}{{...}{...}...}` and `\@writefile{toc}{\contentsline ...}` entries from a
/// LaTeX `.aux` file using balanced brace scanning.
pub(crate) fn parse_aux_anchors(aux_raw: &str) -> ParsedAuxAnchors {
    let mut out = ParsedAuxAnchors {
        has_hyperref_dests: aux_raw.contains("\\hyper@newdestlabel"),
        ..Default::default()
    };

    for raw_line in aux_raw.lines() {
        let line = raw_line.trim();
        if let Some(after_cmd) = line.strip_prefix("\\newlabel") {
            let rest = after_cmd.trim_start();
            let Some((key, rest)) = read_braced_group(rest) else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let Some((val, _)) = read_braced_group(rest.trim_start()) else {
                continue;
            };
            // Ignore non-tuple aux metadata such as amsart's `\newlabel{tocindent1}{19.46663pt}`.
            let val_trim = val.trim_start();
            if !val_trim.starts_with('{') {
                continue;
            }
            let Some((_num, r1)) = read_braced_group(val_trim) else {
                continue;
            };
            let Some((page_raw, r2)) = read_braced_group(r1.trim_start()) else {
                continue;
            };
            let page = parse_page_num(page_raw);
            let mut dest: Option<String> = None;
            if let Some((_title, r3)) = read_braced_group(r2.trim_start())
                && let Some((dest_raw, _)) = read_braced_group(r3.trim_start())
            {
                let d = dest_raw.trim();
                if out.has_hyperref_dests && !d.is_empty() {
                    dest = Some(d.to_string());
                }
            }
            let anchor = PdfAnchor { page, dest };
            if !anchor.is_empty() {
                out.labels.insert(key.to_string(), anchor);
            }
            continue;
        }

        if let Some(after_wf) = line.strip_prefix("\\@writefile") {
            let Some((kind, rest)) = read_braced_group(after_wf.trim_start()) else {
                continue;
            };
            if kind.trim() != "toc" {
                continue;
            }
            let Some((toc_body, _)) = read_braced_group(rest.trim_start()) else {
                continue;
            };
            let Some(after_cl) = toc_body.trim_start().strip_prefix("\\contentsline") else {
                continue;
            };
            let Some((sec_kind, r1)) = read_braced_group(after_cl.trim_start()) else {
                continue;
            };
            let sk = sec_kind.trim();
            if !matches!(sk, "section" | "subsection" | "subsubsection") {
                continue;
            }
            let Some((_title, r2)) = read_braced_group(r1.trim_start()) else {
                continue;
            };
            let Some((page_raw, r3)) = read_braced_group(r2.trim_start()) else {
                continue;
            };
            let page = parse_page_num(page_raw);
            let dest = read_braced_group(r3.trim_start())
                .map(|(d, _)| d.trim())
                .filter(|d| out.has_hyperref_dests && !d.is_empty())
                .map(str::to_string);
            let anchor = PdfAnchor { page, dest };
            if !anchor.is_empty() {
                out.toc_sections.push(anchor);
            }
        }
    }

    out
}

/// Extract the first `\label{...}` key from a fenced TeX card body.
fn extract_first_tex_label(body: &str) -> Option<String> {
    let mut rest = body;
    while let Some(pos) = rest.find("\\label{") {
        let after = &rest[pos + "\\label".len()..];
        if let Some((key, tail)) = read_braced_group(after) {
            let k = key.trim();
            if !k.is_empty() {
                return Some(k.to_string());
            }
            rest = tail;
        } else {
            break;
        }
    }
    None
}

/// Resolve PDF navigation anchors for placed slots and sections from `manuscripts/<slug>/paper.aux`.
pub fn extract_manuscript_pdf_anchors(
    dir: &Path,
    manifest: &PaperManifest,
    slots: &BTreeMap<String, CardSlotInspection>,
) -> ManuscriptPdfAnchors {
    if manifest.engine != ManuscriptEngine::Tex {
        return ManuscriptPdfAnchors::default();
    }
    let aux_path = dir.join("paper.aux");
    let Ok(aux_raw) = fs::read_to_string(&aux_path) else {
        return ManuscriptPdfAnchors::default();
    };
    let parsed = parse_aux_anchors(&aux_raw);
    let mut out = ManuscriptPdfAnchors::default();

    for (slot_id, slot) in slots {
        let explicit = extract_first_tex_label(&slot.current_body_raw);
        let candidate_key = if slot.mode == CardRenderMode::Proof {
            explicit.unwrap_or_else(|| format!("ac-proof:{}", slot.label_key))
        } else {
            explicit.unwrap_or_else(|| slot.label_key.clone())
        };
        if let Some(anchor) = parsed.labels.get(&candidate_key) {
            out.slots.insert(slot_id.clone(), anchor.clone());
        }
    }

    let positional_safe = parsed.toc_sections.len() == manifest.sections.len();
    for (idx, sec) in manifest.sections.iter().enumerate() {
        let managed_key = format!("ac-sec:{}", sec.id);
        if let Some(anchor) = parsed.labels.get(&managed_key) {
            out.sections.insert(sec.id.clone(), anchor.clone());
        } else if positional_safe && let Some(anchor) = parsed.toc_sections.get(idx) {
            out.sections.insert(sec.id.clone(), anchor.clone());
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_aux_gates_nameddest_on_hyper_newdestlabel_and_handles_nested_braces() {
        // TeX Live 2025 writes 5-group \newlabel even WITHOUT hyperref loaded; without
        // \hyper@newdestlabel we must emit page-only anchors so PDFium does not fail on missing /Dests.
        let aux_no_hyperref = r#"
\newlabel{tocindent1}{19.46663pt}
\newlabel{theorem:main}{{1.1}{2}{Bounds on $L^2(\mathbb{R})$}{theorem.1.1}{}}
\newlabel{ac-sec:sec-1}{{1}{1}}
"#;
        let p_no = parse_aux_anchors(aux_no_hyperref);
        assert!(!p_no.has_hyperref_dests);
        assert!(!p_no.labels.contains_key("tocindent1"));
        assert_eq!(
            p_no.labels.get("theorem:main"),
            Some(&PdfAnchor {
                page: Some(2),
                dest: None,
            })
        );
        assert_eq!(
            p_no.labels.get("ac-sec:sec-1"),
            Some(&PdfAnchor {
                page: Some(1),
                dest: None,
            })
        );

        let aux_hyperref = r#"
\hyper@newdestlabel{theorem.1.1}{1}
\newlabel{theorem:main}{{1.1}{2}{Bounds on $L^2(\mathbb{R})$}{theorem.1.1}{}}
\newlabel{ac-proof:theorem:main}{{A}{5}{Appendix}{section*.1}{}}
\@writefile{toc}{\contentsline {section}{\tocsection {}{1}{Intro}}{1}{section.1}\protected@file@percent }
"#;
        let p_hy = parse_aux_anchors(aux_hyperref);
        assert!(p_hy.has_hyperref_dests);
        assert_eq!(
            p_hy.labels.get("theorem:main"),
            Some(&PdfAnchor {
                page: Some(2),
                dest: Some("theorem.1.1".into()),
            })
        );
        assert_eq!(
            p_hy.labels.get("ac-proof:theorem:main"),
            Some(&PdfAnchor {
                page: Some(5),
                dest: Some("section*.1".into()),
            })
        );
        assert_eq!(p_hy.toc_sections.len(), 1);
        assert_eq!(p_hy.toc_sections[0].dest.as_deref(), Some("section.1"));
    }

    #[test]
    fn extract_first_tex_label_finds_proof_and_theorem_labels() {
        assert_eq!(
            extract_first_tex_label("\\begin{lemma}[Foo]\\label{lemma:bar}\nBody\n\\end{lemma}"),
            Some("lemma:bar".into())
        );
        assert_eq!(
            extract_first_tex_label(
                "\\begin{proof}[Proof of Lemma~\\ref{lemma:bar}]\n\\ifdefined\\phantomsection\\phantomsection\\fi\\label{ac-proof:lemma:bar}\nDone.\n\\end{proof}"
            ),
            Some("ac-proof:lemma:bar".into())
        );
    }
}
