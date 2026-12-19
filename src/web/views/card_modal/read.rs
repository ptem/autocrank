use super::CardModalCtx;
use crate::markdown::{escape_html, render_markdown_for_card};
use crate::model::CardKind;
use crate::workspace::split_body_sections_for_kind;

pub(super) fn card_section_labels(kind: CardKind) -> (&'static str, &'static str) {
    match kind {
        CardKind::Definition => ("Definition", "Proof"),
        CardKind::Example => ("Example", "Proof"),
        CardKind::DeadEnd => ("Approach", "Obstruction"),
        CardKind::Claim => ("Statement", "Proof"),
    }
}

fn render_proof_file_block(ctx: &CardModalCtx<'_>, pf: &str) -> String {
    let pf_esc = escape_html(pf);
    let copy_btn = if ctx.mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="btn xs ghost" data-cm-copy-text="{pf_esc}">Copy path</button>"#
        )
    };
    match crate::proof_file::resolve_proof_file(&ctx.td.dir, pf) {
        Ok(res) => {
            let mut combined = res.target_body.trim().to_string();
            if let Some(pb) = res.proof_body.as_deref().map(str::trim)
                && !pb.is_empty()
            {
                if !combined.is_empty() {
                    combined.push_str("\n\n");
                }
                combined.push_str(pb);
            }
            const MAX_CHARS: usize = 12_000;
            let truncated = combined.chars().count() > MAX_CHARS;
            let shown: String = if truncated {
                combined.chars().take(MAX_CHARS).collect()
            } else {
                combined
            };
            let trunc_note = if truncated {
                r#"<div class="small subtle cm-trunc-note">Truncated at 12,000 chars.</div>"#
            } else {
                ""
            };
            let lang = escape_html(res.fence_lang());
            format!(
                r#"<div class="cm-ext-proof">
  <div class="cm-ext-proof-top">
    <span><strong>External proof file:</strong> <code class="mono">{pf_esc}</code> <span class="subtle">({lang})</span></span>
    {copy_btn}
  </div>
  <details class="cm-disc"><summary><span class="xs muted"><span class="cm-chev">&#9656;</span>View source excerpt</span></summary>
    <pre class="cm-code-pre mono">{}</pre>{trunc_note}
  </details>
</div>"#,
                escape_html(&shown),
            )
        }
        Err(err) => format!(
            r#"<div class="cm-ext-proof is-err">
  <div class="cm-ext-proof-top">
    <span><strong>External proof file:</strong> <code class="mono">{pf_esc}</code></span>
    {copy_btn}
  </div>
  <div class="ctx-line err">Could not resolve proof file: {}</div>
</div>"#,
            escape_html(&err.to_string()),
        ),
    }
}

pub(super) fn render_pdf_drawer(ctx: &CardModalCtx<'_>) -> String {
    let pf_phys: Option<&str> = ctx
        .doc
        .frontmatter
        .proof_file
        .as_deref()
        .map(|pf| crate::proof_file::proof_file_path_str(Some(&ctx.td.dir), pf));
    let tex_source: Option<String> = pf_phys
        .filter(|pf| {
            std::path::Path::new(pf)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ"))
        })
        .map(str::to_string);
    let pdf_rel: Option<String> = ctx.doc.frontmatter.pdf_file.clone().or_else(|| {
        tex_source.as_deref().map(|ts| {
            std::path::Path::new(ts)
                .with_extension("pdf")
                .to_string_lossy()
                .to_string()
        })
    });
    let Some(prel) = pdf_rel else {
        return String::new();
    };
    let pdf_exists = {
        let clean = prel.trim_start_matches('/');
        crate::workspace::safe_join(&ctx.td.dir, clean)
            .ok()
            .filter(|p| p.is_file())
            .or_else(|| {
                crate::workspace::safe_join(&ctx.ws.root, clean)
                    .ok()
                    .filter(|p| p.is_file())
            })
            .is_some()
    };
    let prel_esc = escape_html(&prel);
    let slug = escape_html(&ctx.td.slug);
    let compile_btn = if !ctx.mode.is_read_only() {
        if let Some(ref ts) = tex_source {
            let ts_esc = escape_html(ts);
            format!(
                r#"<button type="button" class="btn xs" data-cm-compile-pdf="/t/{slug}/compile-pdf" data-cm-pdf-source="{ts_esc}">Compile TeX / Typst</button>"#
            )
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    if !pdf_exists && compile_btn.is_empty() {
        return String::new();
    }
    let hidden_raw = if pdf_exists { "" } else { " hidden" };
    let raw_link = format!(
        r#"<a class="btn xs" href="/t/{slug}/pdf/{prel_esc}" target="_blank" data-pdf-raw-link="1"{hidden_raw}>Open raw PDF</a>"#
    );
    let pdf_body = if pdf_exists {
        format!(
            r#"<iframe class="pdf-frame" data-pdf-deferred="1" data-pdf-src="/t/{slug}/pdf/{prel_esc}#navpanes=0&amp;pagemode=none" title="PDF preview"></iframe>"#
        )
    } else {
        format!(
            r#"<div class="pdf-drawer-empty small muted" style="padding:12px 14px">No compiled PDF yet. Click <strong>Compile TeX / Typst</strong> to build <code>{prel_esc}</code>.</div>"#
        )
    };
    format!(
        r#"<details class="pdf-drawer cm-pdf-drawer">
  <summary class="col-bar" style="cursor:pointer">
    <span>PDF preview: <code>{prel_esc}</code></span>
    <span>Expand in browser</span>
  </summary>
  <div style="padding:8px 14px;display:flex;gap:8px;align-items:center;border-bottom:1px solid var(--border)">
    {compile_btn}
    {raw_link}
    <span class="cm-pdf-msg small muted"></span>
  </div>
  {pdf_body}
</details>"#
    )
}

fn render_lock_header_control(ctx: &CardModalCtx<'_>) -> String {
    if ctx.mode.is_read_only() || ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        return String::new();
    }
    if ctx.st.statement_locked || ctx.st.statement_lock_broken {
        r#"<button type="button" class="btn xs" data-cm-act="open-unlock-prompt">Unlock statement</button>"#
            .to_string()
    } else {
        r#"<button type="button" class="btn xs ghost" data-cm-act="lock-stmt">Lock statement</button>"#
            .to_string()
    }
}

pub(super) fn render_read_column(ctx: &CardModalCtx<'_>) -> String {
    let (stmt_raw, proof_raw, notes_raw) =
        split_body_sections_for_kind(&ctx.doc.body, ctx.doc.frontmatter.kind);
    let (stmt_lbl, proof_lbl) = card_section_labels(ctx.doc.frontmatter.kind);
    let is_dead = ctx.doc.frontmatter.kind == CardKind::DeadEnd;
    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let show_hints = !ctx.mode.is_read_only();

    let mut out = String::new();
    if is_dead
        && let Some(rev) = ctx
            .doc
            .frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        out.push_str(&format!(
            r#"<div class="cm-revisit-strip"><strong class="mono xs">REVISIT WHEN</strong> {}</div>"#,
            escape_html(rev)
        ));
    }

    let lock_cue = if ctx.st.statement_lock_broken {
        r#" <span class="cm-cue err">Lock broken</span>"#
    } else if ctx.st.statement_locked {
        r#" <span class="cm-cue warn">Locked</span>"#
    } else {
        ""
    };
    let lock_ctrl = render_lock_header_control(ctx);
    let stmt_body = if stmt_raw.trim().is_empty() {
        r#"<div class="small muted">No statement written yet.</div>"#.to_string()
    } else {
        format!(
            r#"<div class="prose cm-prose">{}</div>"#,
            render_markdown_for_card(&stmt_raw, ctx.ws, &ctx.td.slug, ctx.card_id)
        )
    };
    out.push_str(&format!(
        r#"<section class="cm-sec">
  <div class="cm-sec-head"><span class="cm-sec-lbl">{stmt_lbl}{lock_cue}</span>{lock_ctrl}</div>
  <div class="cm-unlock-slot" data-cm-unlock-slot="1" hidden></div>
  {stmt_body}
</section>"#
    ));

    let has_proof_file = ctx
        .doc
        .frontmatter
        .proof_file
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let show_proof_sec = is_claim || is_dead || !proof_raw.trim().is_empty() || has_proof_file;
    if show_proof_sec {
        let proof_cue = if show_hints && !has_proof_file && !is_dead {
            if is_claim {
                if !ctx.doc.frontmatter.checks.is_empty() {
                    r#" <span class="cm-cue">Editing resets checks &amp; referee</span>"#
                } else {
                    r#" <span class="cm-cue">Editing resets referee</span>"#
                }
            } else if !ctx.doc.frontmatter.checks.is_empty() {
                r#" <span class="cm-cue">Editing resets bound checks</span>"#
            } else {
                ""
            }
        } else {
            ""
        };
        let proof_html = if !proof_raw.trim().is_empty() {
            format!(
                r#"<div class="prose cm-prose">{}</div>"#,
                render_markdown_for_card(&proof_raw, ctx.ws, &ctx.td.slug, ctx.card_id)
            )
        } else if !has_proof_file {
            r#"<div class="small muted">Not written yet.</div>"#.to_string()
        } else {
            String::new()
        };
        let ext_html = ctx
            .doc
            .frontmatter
            .proof_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|pf| render_proof_file_block(ctx, pf))
            .unwrap_or_default();
        let pdf_html = render_pdf_drawer(ctx);
        out.push_str(&format!(
            r#"<section class="cm-sec">
  <div class="cm-sec-head"><span class="cm-sec-lbl">{proof_lbl}{proof_cue}</span></div>
  {proof_html}{ext_html}{pdf_html}
</section>"#
        ));
    }

    let notes_cue = if show_hints {
        r#" <span class="cm-cue safe">Safe to edit anytime</span>"#
    } else {
        ""
    };
    let edit_note_btn = if !ctx.mode.is_read_only() {
        r#"<button type="button" class="cm-txt-act" data-cm-act="edit-note">Edit note</button>"#
    } else {
        ""
    };
    let notes_body = if notes_raw.trim().is_empty() {
        r#"<div class="cm-notes-surface muted small">No notes yet.</div>"#.to_string()
    } else {
        format!(
            r#"<div class="cm-notes-surface prose cm-prose">{}</div>"#,
            render_markdown_for_card(&notes_raw, ctx.ws, &ctx.td.slug, ctx.card_id)
        )
    };
    if !notes_raw.trim().is_empty() || !ctx.mode.is_read_only() {
        out.push_str(&format!(
            r#"<section class="cm-sec">
  <div class="cm-sec-head"><span class="cm-sec-lbl">Notes{notes_cue}</span>{edit_note_btn}</div>
  <div data-cm-notes-view="1">{notes_body}</div>
</section>"#
        ));
    }

    out
}
