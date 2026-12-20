use super::model::{CardEnvKind, CardRenderMode, ManuscriptEngine};
use super::render_md::{
    RenderLinkContext, WikilinkResolveScope, consume_math_span, convert_card_markdown,
    escape_tex_plain_chunk, find_matching_tex_bracket, make_proof_sketch,
};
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
    pub unplaced_wikilinks: Vec<String>,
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

/// Escape LaTeX special characters (`_`, `&`, `%`, `#`, `^`, and optionally `[`/`]`) outside math
/// spans (`$$...$$`, `$...$`, `\(...\)`, `\[...\]`) while preserving intentional inline math and
/// already-escaped sequences (`\_`, `\&`, `\%`, `\#`, `\^`, `\\`).
pub fn escape_tex_title_preserving_math(input: &str, inside_brackets: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 16);
    let mut text_buf = String::new();
    let mut i = 0usize;

    let flush = |buf: &mut String, dst: &mut String| {
        if !buf.is_empty() {
            escape_tex_plain_chunk(buf, dst, inside_brackets, true);
            buf.clear();
        }
    };

    while i < bytes.len() {
        if let Some(next_i) = consume_math_span(input, i) {
            flush(&mut text_buf, &mut out);
            out.push_str(&input[i..next_i]);
            i = next_i;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        text_buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut text_buf, &mut out);
    out
}

#[cfg(test)]
pub fn markdown_to_tex_preserving_math(input: &str) -> String {
    convert_card_markdown(input, ManuscriptEngine::Tex, None)
}

fn strip_outer_tex_proof_env(raw: &str) -> String {
    let trimmed = crate::tex_scan::extract_document_body(raw).trim();
    let after_begin = if let Some(rest) = trimmed.strip_prefix("\\begin{proof}") {
        let r = rest.trim_start();
        if r.starts_with('[')
            && let Some(end_b) = find_matching_tex_bracket(r)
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

fn extract_card_proof_source(
    td: &ThreadData,
    card: &ClaimDoc,
    engine: ManuscriptEngine,
    scope: Option<&mut WikilinkResolveScope<'_>>,
) -> String {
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
    convert_card_markdown(raw, engine, scope)
}

pub struct CardRenderOpts<'a> {
    pub mode: CardRenderMode,
    pub env: CardEnvKind,
    pub display_title: Option<&'a str>,
    pub backing: &'a [String],
    pub engine: ManuscriptEngine,
    pub link_ctx: Option<&'a RenderLinkContext>,
}

pub fn render_card_block_with_opts(
    td: &ThreadData,
    card_slug: &str,
    card: &ClaimDoc,
    opts: CardRenderOpts<'_>,
) -> RenderedCardParts {
    let (env_name, env_label, _) = opts
        .env
        .resolve(card.frontmatter.kind, &card.frontmatter.title);
    let card_ref = format!("{}/{card_slug}", td.slug);
    let label_key = opts
        .link_ctx
        .map(|ctx| ctx.label_key_for(&card_ref, env_name, card_slug))
        .unwrap_or_else(|| format!("{env_name}:{card_slug}"));
    let (ref_env_label, ref_label_key) = opts
        .link_ctx
        .and_then(|ctx| ctx.placed_labels.get(&card_ref))
        .map(|(el, lk)| (el.as_str(), lk.as_str()))
        .unwrap_or((env_label, label_key.as_str()));

    let mut unplaced_wikilinks = Vec::new();
    let raw_stmt = card.statement_section.trim();
    let stmt_conv = if let Some(ctx) = opts.link_ctx {
        let mut sc = WikilinkResolveScope {
            ctx,
            owner_thread: &td.slug,
            owner_deps: &card.frontmatter.deps,
            slot_backing: opts.backing,
            engine: opts.engine,
            unplaced_out: &mut unplaced_wikilinks,
        };
        convert_card_markdown(raw_stmt, opts.engine, Some(&mut sc))
    } else {
        convert_card_markdown(raw_stmt, opts.engine, None)
    };
    let stmt_tex = sanitize_fence_lines(&stmt_conv, opts.engine);

    let pf_tex = if opts.mode == CardRenderMode::Statement {
        String::new()
    } else {
        let raw_pf = if let Some(ctx) = opts.link_ctx {
            let mut sc = WikilinkResolveScope {
                ctx,
                owner_thread: &td.slug,
                owner_deps: &card.frontmatter.deps,
                slot_backing: opts.backing,
                engine: opts.engine,
                unplaced_out: &mut unplaced_wikilinks,
            };
            extract_card_proof_source(td, card, opts.engine, Some(&mut sc))
        } else {
            extract_card_proof_source(td, card, opts.engine, None)
        };
        sanitize_fence_lines(&raw_pf, opts.engine)
    };

    let eff_title = match opts.display_title {
        Some(t) => t.trim(),
        None => card.frontmatter.title.trim(),
    };
    let sketched_pf = if opts.mode == CardRenderMode::Sketch && !pf_tex.is_empty() {
        Some(make_proof_sketch(&pf_tex))
    } else {
        None
    };
    let body = assemble_card_block_body(&CardBlockAssembly {
        mode: opts.mode,
        env_name,
        env_label,
        ref_env_label,
        label_key: &label_key,
        ref_label_key,
        eff_title,
        stmt_tex: &stmt_tex,
        pf_tex: sketched_pf.as_deref().unwrap_or(&pf_tex),
        engine: opts.engine,
    });

    RenderedCardParts {
        body,
        statement_tex: stmt_tex,
        proof_tex: pf_tex,
        unplaced_wikilinks,
    }
}

pub(super) struct CardBlockAssembly<'a> {
    pub mode: CardRenderMode,
    pub env_name: &'a str,
    pub env_label: &'a str,
    pub ref_env_label: &'a str,
    pub label_key: &'a str,
    pub ref_label_key: &'a str,
    pub eff_title: &'a str,
    pub stmt_tex: &'a str,
    pub pf_tex: &'a str,
    pub engine: ManuscriptEngine,
}

pub(super) fn assemble_card_block_body(a: &CardBlockAssembly<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    match a.engine {
        ManuscriptEngine::Tex => {
            if a.mode != CardRenderMode::Proof {
                let title_opt = if a.eff_title.is_empty() {
                    String::new()
                } else {
                    format!("[{}]", escape_tex_title_preserving_math(a.eff_title, true))
                };
                parts.push(format!(
                    "\\begin{{{}}}{title_opt}\\label{{{}}}\n{}\n\\end{{{}}}",
                    a.env_name, a.label_key, a.stmt_tex, a.env_name
                ));
            }
            let include_full_proof = matches!(
                a.mode,
                CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
            );
            if include_full_proof && !a.pf_tex.is_empty() {
                if a.mode == CardRenderMode::Proof {
                    parts.push(format!(
                        "\\begin{{proof}}[Proof of {}~\\ref{{{}}}]\n\\ifdefined\\phantomsection\\phantomsection\\fi\\label{{ac-proof:{}}}\n{}\n\\end{{proof}}",
                        a.ref_env_label, a.ref_label_key, a.ref_label_key, a.pf_tex
                    ));
                } else {
                    parts.push(format!("\\begin{{proof}}\n{}\n\\end{{proof}}", a.pf_tex));
                }
            } else if a.mode == CardRenderMode::Sketch && !a.pf_tex.is_empty() {
                parts.push(format!(
                    "\\begin{{proof}}[Proof sketch]\n{}\n\\end{{proof}}",
                    a.pf_tex
                ));
            }
        }
        ManuscriptEngine::Typst => {
            if a.mode != CardRenderMode::Proof {
                let title_typ = a.eff_title.replace(['[', ']', '\n'], " ");
                let head = if title_typ.is_empty() {
                    format!("*{}.* <{}>", a.env_label, a.label_key)
                } else {
                    format!("*{} ({title_typ}).* <{}>", a.env_label, a.label_key)
                };
                parts.push(format!("{head}\n_{}_", a.stmt_tex));
            }
            if matches!(
                a.mode,
                CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
            ) && !a.pf_tex.is_empty()
            {
                parts.push(format!("_Proof._ {}", a.pf_tex));
            } else if a.mode == CardRenderMode::Sketch && !a.pf_tex.is_empty() {
                parts.push(format!("_Proof sketch._ {}", a.pf_tex));
            }
        }
    }
    parts.join("\n")
}

/// Compute simple line-level diff hunks between `old_text` and `new_text` using LCS.
pub fn compute_line_diff(old_text: &str, new_text: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old_text.lines().collect();
    let b: Vec<&str> = new_text.lines().collect();
    crate::diff::lcs_line_diff(&a, &b, 80_000)
        .into_iter()
        .map(|op| match op {
            crate::diff::DiffOp::Eq(line, _, new_ln) => DiffLine {
                kind: DiffLineKind::Context,
                line_no: new_ln,
                text: line.to_string(),
            },
            crate::diff::DiffOp::Del(line, old_ln) => DiffLine {
                kind: DiffLineKind::Del,
                line_no: old_ln,
                text: line.to_string(),
            },
            crate::diff::DiffOp::Add(line, new_ln) => DiffLine {
                kind: DiffLineKind::Add,
                line_no: new_ln,
                text: line.to_string(),
            },
        })
        .collect()
}

fn split_statement_and_proof_from_tex(body: &str) -> (&str, &str) {
    if let Some(pos) = body.find("\\begin{proof}") {
        (body[..pos].trim(), body[pos..].trim())
    } else if let Some(pos) = body.find("_Proof") {
        (body[..pos].trim(), body[pos..].trim())
    } else {
        (body.trim(), "")
    }
}

pub(super) fn classify_diff_scope(old_body: &str, new_body: &str) -> String {
    let (old_s, old_p) = split_statement_and_proof_from_tex(old_body);
    let (new_s, new_p) = split_statement_and_proof_from_tex(new_body);
    match (old_s != new_s, old_p != new_p) {
        (true, true) => "Statement + Proof",
        (true, false) => "Statement only",
        (false, true) => "Proof only",
        (false, false) => "Formatting",
    }
    .to_string()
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
            lines: compute_line_diff(old_s, new_s),
        });
    }
    if proof_changed {
        hunks.push(DiffHunk {
            section: "Proof".to_string(),
            lines: compute_line_diff(old_p, new_p),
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
