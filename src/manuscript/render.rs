use super::model::{CardEnvKind, CardRenderMode, ManuscriptEngine};
use super::render_md::{
    RenderLinkContext, WikilinkResolveScope, convert_card_markdown, make_proof_sketch,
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

pub(super) fn consume_math_span(input: &str, i: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'$' {
        let mut j = i + 2;
        while j + 1 < bytes.len() && !(bytes[j] == b'$' && bytes[j + 1] == b'$') {
            j += 1;
        }
        return Some((j + 2).min(bytes.len()));
    }
    if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
        let mut j = i + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                let next_len = input[j + 1..].chars().next().map_or(0, char::len_utf8);
                j += 1 + next_len;
                continue;
            }
            if bytes[j] == b'$' {
                j += 1;
                break;
            }
            let ch_len = input[j..].chars().next().map_or(1, char::len_utf8);
            j += ch_len;
        }
        return Some(j);
    }
    if bytes[i] == b'\\' && i + 1 < bytes.len() && (bytes[i + 1] == b'(' || bytes[i + 1] == b'[') {
        let close = if bytes[i + 1] == b'(' { b')' } else { b']' };
        let mut j = i + 2;
        while j + 1 < bytes.len() {
            if bytes[j] == b'\\' && bytes[j + 1] == close {
                return Some(j + 2);
            }
            let ch_len = input[j..].chars().next().map_or(1, char::len_utf8);
            j += ch_len;
        }
        return Some(bytes.len());
    }
    None
}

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

#[cfg(test)]
pub fn markdown_to_tex_preserving_math(input: &str) -> String {
    convert_card_markdown(input, ManuscriptEngine::Tex, None)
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

fn strip_outer_tex_proof_env(raw: &str) -> String {
    let trimmed = super::precheck::extract_document_body(raw).trim();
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

/// Compute line-level LCS diff hunks lazily for a single inspected card slot (used on demand by
/// the inline diff drawer endpoint instead of allocating DP matrices for every slot on page load).
pub fn compute_slot_diff_hunks(
    ws: &crate::workspace::Workspace,
    insp: &super::sync::ManuscriptInspection,
    slot: &super::sync::CardSlotInspection,
) -> Vec<DiffHunk> {
    if !matches!(
        slot.state,
        super::sync::CardSyncState::CleanUpdate
            | super::sync::CardSyncState::LocalConflict
            | super::sync::CardSyncState::LocalOverride
    ) {
        return Vec::new();
    }
    let Some((th, cid)) = slot.card_ref.split_once('/') else {
        return Vec::new();
    };
    let Some(td) = ws.threads.get(th) else {
        return Vec::new();
    };
    let Some(claim) = td.claims.get(cid) else {
        return Vec::new();
    };
    let link_ctx = RenderLinkContext::build(ws, &insp.manifest);
    let rendered = render_card_block_with_opts(
        td,
        cid,
        claim,
        CardRenderOpts {
            mode: slot.mode,
            env: slot.env,
            display_title: slot.display_title.as_deref(),
            backing: &slot.backing,
            engine: insp.manifest.engine,
            link_ctx: Some(&link_ctx),
        },
    );
    build_structured_hunks(&slot.current_body_raw, &rendered.body).1
}
