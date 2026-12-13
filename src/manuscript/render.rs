use super::model::{CardEnvKind, CardRenderMode, ManuscriptEngine};
use crate::merkle::sha256_bytes;
use crate::model::ClaimDoc;
use crate::proof_file::resolve_proof_file;
use crate::workspace::ThreadData;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Del,
    Add,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub line_no: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub section: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone)]
pub struct RenderedCardParts {
    pub body: String,
    pub statement_tex: String,
    pub proof_tex: String,
}

pub(super) fn short_sha12(text: &str) -> String {
    let norm = text.replace("\r\n", "\n");
    sha256_bytes(norm.trim().as_bytes())[..12].to_string()
}

pub(super) fn sanitize_fence_lines(text: &str, engine: ManuscriptEngine) -> String {
    let prefix = engine.comment_prefix();
    let needle = format!("{prefix} autocrank:");
    let mut out = Vec::new();
    for line in text.replace("\r\n", "\n").lines() {
        if let Some(rest) = line.trim_start().strip_prefix(&needle) {
            out.push(format!("{prefix} [card-comment]{rest}"));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

/// Strip `% autocrank:...` / `// autocrank:...` fence comments before passing a manuscript to the
/// standalone blind referee so internal card slugs and hashes never leak into the prompt.
pub fn strip_autocrank_fence_comments(raw: &str, is_typst: bool) -> String {
    let needle = if is_typst {
        "// autocrank:"
    } else {
        "% autocrank:"
    };
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        if line.trim_start().starts_with(needle) {
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Convert simple Markdown emphasis/code outside math spans (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`)
/// into LaTeX while leaving mathematical TeX untouched.
pub fn markdown_to_tex_preserving_math(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 32);
    let mut i = 0usize;
    let mut text_buf = String::new();

    let flush_text = |buf: &mut String, dst: &mut String| {
        if !buf.is_empty() {
            dst.push_str(&convert_prose_md_to_tex(buf));
            buf.clear();
        }
    };

    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'$' {
            flush_text(&mut text_buf, &mut out);
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'$' && bytes[i + 1] == b'$') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&input[start..i]);
            continue;
        }
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            flush_text(&mut text_buf, &mut out);
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'$' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }
        if bytes[i] == b'\\'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'(' || bytes[i + 1] == b'[')
        {
            let close = if bytes[i + 1] == b'(' { b')' } else { b']' };
            flush_text(&mut text_buf, &mut out);
            let start = i;
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\\' && bytes[i + 1] == close {
                    i += 2;
                    break;
                }
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        text_buf.push(ch);
        i += ch.len_utf8();
    }
    flush_text(&mut text_buf, &mut out);
    out
}

fn convert_prose_md_to_tex(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(rel) = find_char_pair(&chars[i + 2..], '*', '*')
        {
            s.push_str("\\textbf{");
            for &c in &chars[i + 2..i + 2 + rel] {
                s.push(c);
            }
            s.push('}');
            i = i + 2 + rel + 2;
            continue;
        }
        if chars[i] == '`'
            && let Some(rel) = chars[i + 1..].iter().position(|&c| c == '`')
        {
            s.push_str("\\texttt{");
            for &c in &chars[i + 1..i + 1 + rel] {
                match c {
                    '_' => s.push_str("\\_"),
                    '%' => s.push_str("\\%"),
                    '#' => s.push_str("\\#"),
                    '&' => s.push_str("\\&"),
                    other => s.push(other),
                }
            }
            s.push('}');
            i = i + 1 + rel + 1;
            continue;
        }
        s.push(chars[i]);
        i += 1;
    }
    s
}

fn find_char_pair(slice: &[char], a: char, b: char) -> Option<usize> {
    (0..slice.len().saturating_sub(1)).find(|&idx| slice[idx] == a && slice[idx + 1] == b)
}

fn strip_outer_tex_proof_env(raw: &str) -> String {
    let trimmed = super::precheck::extract_document_body(raw).trim();
    let after_begin = if let Some(rest) = trimmed.strip_prefix("\\begin{proof}") {
        let r = rest.trim_start();
        if r.starts_with('[')
            && let Some(end_b) = r.find(']')
        {
            &r[end_b + 1..]
        } else {
            r
        }
    } else {
        trimmed
    };
    let stripped = after_begin
        .trim_end()
        .strip_suffix("\\end{proof}")
        .unwrap_or(after_begin);
    stripped.trim().to_string()
}

fn extract_card_proof_source(td: &ThreadData, card: &ClaimDoc, engine: ManuscriptEngine) -> String {
    if let Some(ref pf) = card.frontmatter.proof_file
        && !pf.trim().is_empty()
        && let Ok(res) = resolve_proof_file(&td.dir, pf)
    {
        let raw_proof = res.proof_body.as_deref().unwrap_or(&res.target_body);
        return if res.is_typst() {
            raw_proof.trim().to_string()
        } else {
            strip_outer_tex_proof_env(raw_proof)
        };
    }
    let raw = card.proof_section.trim();
    if engine == ManuscriptEngine::Tex {
        markdown_to_tex_preserving_math(raw)
    } else {
        raw.to_string()
    }
}

fn make_proof_sketch(proof: &str) -> String {
    let first_para = proof.split("\n\n").next().unwrap_or(proof).trim();
    let chars: Vec<char> = first_para.chars().collect();
    if chars.len() <= 240 {
        first_para.to_string()
    } else {
        let mut s: String = chars[..240].iter().collect();
        if let Some(sp) = s.rfind(' ') {
            s.truncate(sp);
        }
        s.push_str("...");
        s
    }
}

pub fn render_card_block(
    td: &ThreadData,
    card_slug: &str,
    card: &ClaimDoc,
    mode: CardRenderMode,
    env: CardEnvKind,
    engine: ManuscriptEngine,
) -> RenderedCardParts {
    let (env_name, env_label, _) = env.resolve(card.frontmatter.kind, &card.frontmatter.title);
    let raw_stmt = card.statement_section.trim();
    let stmt_tex = if engine == ManuscriptEngine::Tex {
        sanitize_fence_lines(&markdown_to_tex_preserving_math(raw_stmt), engine)
    } else {
        sanitize_fence_lines(raw_stmt, engine)
    };
    let raw_pf = extract_card_proof_source(td, card, engine);
    let pf_tex = sanitize_fence_lines(&raw_pf, engine);

    let title_clean = card.frontmatter.title.replace(['[', ']', '\n'], " ");
    let label_key = format!("{env_name}:{card_slug}");
    let mut parts: Vec<String> = Vec::new();

    match engine {
        ManuscriptEngine::Tex => {
            if mode != CardRenderMode::Proof {
                parts.push(format!(
                    "\\begin{{{env_name}}}[{title_clean}]\\label{{{label_key}}}\n{stmt_tex}\n\\end{{{env_name}}}"
                ));
            }
            let include_full_proof = matches!(
                mode,
                CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
            );
            if include_full_proof && !pf_tex.is_empty() {
                if mode == CardRenderMode::Proof {
                    parts.push(format!(
                        "\\begin{{proof}}[Proof of {env_label}~\\ref{{{label_key}}}]\n{pf_tex}\n\\end{{proof}}"
                    ));
                } else {
                    parts.push(format!("\\begin{{proof}}\n{pf_tex}\n\\end{{proof}}"));
                }
            } else if mode == CardRenderMode::Sketch && !pf_tex.is_empty() {
                let sk = make_proof_sketch(&pf_tex);
                parts.push(format!(
                    "\\begin{{proof}}[Proof sketch]\n{sk}\n\\end{{proof}}"
                ));
            }
        }
        ManuscriptEngine::Typst => {
            if mode != CardRenderMode::Proof {
                parts.push(format!(
                    "*{env_label} ({title_clean}).* <{label_key}>\n_{stmt_tex}_"
                ));
            }
            if matches!(
                mode,
                CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
            ) && !pf_tex.is_empty()
            {
                parts.push(format!("_Proof._ {pf_tex}"));
            } else if mode == CardRenderMode::Sketch && !pf_tex.is_empty() {
                parts.push(format!("_Proof sketch._ {}", make_proof_sketch(&pf_tex)));
            }
        }
    }

    RenderedCardParts {
        body: parts.join("\n"),
        statement_tex: stmt_tex,
        proof_tex: pf_tex,
    }
}

/// Compute simple line-level diff hunks between `old_text` and `new_text` using LCS.
pub fn compute_line_diff(old_text: &str, new_text: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    let m = a.len();
    let n = b.len();

    if m.saturating_mul(n) > 80_000 {
        let mut out = Vec::new();
        for (i, line) in a.iter().enumerate() {
            out.push(DiffLine {
                kind: DiffLineKind::Del,
                line_no: i + 1,
                text: (*line).to_string(),
            });
        }
        for (j, line) in b.iter().enumerate() {
            out.push(DiffLine {
                kind: DiffLineKind::Add,
                line_no: j + 1,
                text: (*line).to_string(),
            });
        }
        return out;
    }

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if a[i] == b[j] {
            out.push(DiffLine {
                kind: DiffLineKind::Context,
                line_no: j + 1,
                text: a[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffLineKind::Del,
                line_no: i + 1,
                text: a[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffLineKind::Add,
                line_no: j + 1,
                text: b[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(DiffLine {
            kind: DiffLineKind::Del,
            line_no: i + 1,
            text: a[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(DiffLine {
            kind: DiffLineKind::Add,
            line_no: j + 1,
            text: b[j].to_string(),
        });
        j += 1;
    }
    out
}

fn split_statement_and_proof_from_tex(body: &str) -> (String, String) {
    if let Some(pos) = body.find("\\begin{proof}") {
        (
            body[..pos].trim().to_string(),
            body[pos..].trim().to_string(),
        )
    } else if let Some(pos) = body.find("_Proof") {
        (
            body[..pos].trim().to_string(),
            body[pos..].trim().to_string(),
        )
    } else {
        (body.trim().to_string(), String::new())
    }
}

pub(super) fn build_structured_hunks(old_body: &str, new_body: &str) -> (String, Vec<DiffHunk>) {
    let (old_s, old_p) = split_statement_and_proof_from_tex(old_body);
    let (new_s, new_p) = split_statement_and_proof_from_tex(new_body);
    let stmt_changed = old_s != new_s;
    let proof_changed = old_p != new_p;
    let mut hunks = Vec::new();
    if stmt_changed {
        hunks.push(DiffHunk {
            section: "Statement".to_string(),
            lines: compute_line_diff(&old_s, &new_s),
        });
    }
    if proof_changed {
        hunks.push(DiffHunk {
            section: "Proof".to_string(),
            lines: compute_line_diff(&old_p, &new_p),
        });
    }
    let scope = match (stmt_changed, proof_changed) {
        (true, true) => "Statement + Proof",
        (true, false) => "Statement only",
        (false, true) => "Proof only",
        (false, false) => "Formatting",
    };
    (scope.to_string(), hunks)
}
