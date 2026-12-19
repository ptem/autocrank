use super::super::job_stream;
use super::super::job_stream::ActiveJobView;
use super::super::ui::{card_kind_code, render_driver_options, render_status_chip};
use super::ClaimPaneCtx;
use super::lean::LeanPaneRender;
use crate::markdown::escape_html;
use crate::merkle::sha256_bytes;
use crate::model::*;

pub(super) fn render_lock_statement_forms(
    slug: &str,
    cid: &str,
    csrf_e: &str,
    locked: bool,
    broken: bool,
    compact_btns: bool,
) -> String {
    let (btn_cls, relock_cls, unlock_lbl, wrap_tag, sep) = if compact_btns {
        ("rr-btn-compact", "rr-btn-compact", "Unlock", "div", "")
    } else {
        (
            "rr-link-btn",
            "rr-link-btn warn",
            "Locked &middot; Unlock",
            "span",
            r#"
  <span class="muted">&middot;</span>"#,
        )
    };
    if broken {
        format!(
            r#"<{wrap_tag} class="rr-actions-row">
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="lock" />
    <button type="submit" class="{relock_cls}">Re-lock</button>
  </form>{sep}
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="unlock" />
    <button type="submit" class="{btn_cls}">Unlock</button>
  </form>
</{wrap_tag}>"#
        )
    } else if locked {
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="unlock" />
  <button type="submit" class="{btn_cls}">{unlock_lbl}</button>
</form>"#
        )
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="lock" />
  <button type="submit" class="{btn_cls}">Lock statement</button>
</form>"#
        )
    }
}

pub(super) fn render_fidelity_section(ctx: &ClaimPaneCtx<'_>, fid_prompt_url: &str) -> String {
    if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        return String::new();
    }
    let latest_fid = ctx.ev.and_then(|e| {
        e.statement_history
            .iter()
            .rev()
            .find(|h| {
                h.action == StatementAction::FidelityCheck
                    && h.to_statement_hash == ctx.st.statement_hash
            })
            .or_else(|| {
                e.statement_history
                    .iter()
                    .rev()
                    .find(|h| h.action == StatementAction::FidelityCheck)
            })
    });
    let is_cur = latest_fid.is_some_and(|h| h.to_statement_hash == ctx.st.statement_hash);
    let fid_tone_cls = |verdict: &str| match verdict.trim().to_ascii_lowercase().as_str() {
        "equivalent" => "muted",
        "stronger" | "abstain" => "t-warn",
        _ => "t-err",
    };

    if ctx.mode.is_static_export() {
        let Some(h) = latest_fid else {
            return String::new();
        };
        let v = h.fidelity.as_deref().unwrap_or("recorded");
        let rsn = h.reason.as_deref().unwrap_or("");
        let tone = fid_tone_cls(v);
        let stale_note = if is_cur {
            ""
        } else {
            " (from an earlier statement revision)"
        };
        return format!(
            r#"<div class="small muted" style="margin-top:8px"><strong>Statement fidelity:</strong> <code class="{tone}">{v}</code>{stale_note} {rsn}</div>"#,
            v = escape_html(v),
            rsn = escape_html(rsn),
        );
    }

    let fid_summary_tag = latest_fid
        .and_then(|h| h.fidelity.as_deref())
        .map(|f| {
            let cls = fid_tone_cls(f);
            let stale_s = if is_cur { "" } else { ", prior" };
            format!(
                r#" <span class="small {cls}">({f}{stale_s})</span>"#,
                f = escape_html(f.trim())
            )
        })
        .unwrap_or_default();
    let fid_last_html = latest_fid
        .map(|h| {
            let v = h.fidelity.as_deref().unwrap_or("recorded");
            let rsn = h.reason.as_deref().unwrap_or("");
            let tone = fid_tone_cls(v);
            let stale_note = if is_cur {
                ""
            } else {
                " (from an earlier statement revision)"
            };
            format!(
                r#"<div class="small muted" style="margin-bottom:6px"><strong>Last check:</strong> <code class="{tone}">{v}</code>{stale_note} {rsn}</div>"#,
                v = escape_html(v),
                rsn = escape_html(rsn),
            )
        })
        .unwrap_or_default();

    let auto_baseline = match ctx.auto_fidelity_label.as_ref() {
        Some(cached) => cached.clone(),
        None => crate::referee::resolve_fidelity_auto_label(ctx.ws, &ctx.td.slug, ctx.cid_raw, 15),
    };
    let has_auto = auto_baseline.is_some();
    let auto_opt_lbl = match auto_baseline.as_deref() {
        Some(lbl) => format!("Auto ({})", escape_html(lbl)),
        None => "Auto (no baseline yet)".to_string(),
    };
    let fid_summary_tag = if !fid_summary_tag.is_empty() {
        fid_summary_tag
    } else if !has_auto {
        r#" <span class="small muted">(no baseline)</span>"#.to_string()
    } else {
        String::new()
    };
    let details_cls = if has_auto {
        "rr-subform"
    } else {
        "rr-subform is-fid-unavailable"
    };
    let has_auto_attr = if has_auto { "1" } else { "0" };
    let init_dis = if has_auto { "" } else { " disabled" };
    let init_hint_hidden = if has_auto { " hidden" } else { "" };
    let excerpt_opt = if ctx.doc.frontmatter.audited_excerpt.is_some() {
        r#"<option value="excerpt">Audited excerpt</option>"#
    } else {
        ""
    };

    if ctx.mode.is_read_only() {
        let init_hint_txt = if has_auto {
            ""
        } else {
            "No prior statement edit or audited excerpt to compare yet."
        };
        format!(
            r#"<details class="{details_cls}">
  <summary class="muted">Statement fidelity check{fid_summary_tag}</summary>
  {fid_last_html}<div class="form-stack">
    <select id="wb-fid-mode" aria-label="Fidelity baseline" data-has-auto="{has_auto_attr}" data-can-git="0">
      <option value="auto">{auto_opt_lbl}</option>
      {excerpt_opt}
    </select>
  </div>
  <div id="wb-fid-hint" class="small muted rr-fid-hint"{init_hint_hidden}>{init_hint_txt}</div>
  <div class="rr-actions-meta" style="margin-top:6px">
    <button id="wb-fid-copy" type="button" class="btn-link"{init_dis} data-copy-fidelity-url="{fid_prompt_url}" data-fid-mode-id="wb-fid-mode" data-fid-ref-id="" data-fid-err-id="wb-fid-copy-err">Copy blind fidelity prompt</button>
  </div>
  <div id="wb-fid-copy-err" class="small rr-fid-err" hidden></div>
</details>"#
        )
    } else {
        let init_hint_txt = if has_auto {
            ""
        } else {
            "No prior statement edit or audited excerpt to compare yet. Edit the statement or select Specific git ref."
        };
        let fid_form_inner = if !ctx.runnable.is_empty() {
            let f_opts = render_driver_options(
                &ctx.runnable,
                ctx.effective_ref_driver.as_deref().unwrap_or(""),
            );
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/run-fidelity" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select id="wb-fid-mode" name="mode" aria-label="Fidelity baseline" data-has-auto="{has_auto_attr}" data-can-git="1">
      <option value="auto">{auto_opt_lbl}</option>
      {excerpt_opt}
      <option value="git">Specific git ref</option>
    </select>
    <input id="wb-fid-ref" type="text" name="against" placeholder="Git ref (e.g. HEAD~1 or commit SHA)" hidden />
    <select name="driver" aria-label="Fidelity driver">{f_opts}</select>
    <button id="wb-fid-run" type="submit"{init_dis}>Run fidelity check</button>
  </form>"#,
                slug = ctx.slug,
                cid = ctx.cid,
                csrf = ctx.csrf_esc,
            )
        } else {
            format!(
                r#"<div class="form-stack">
    <select id="wb-fid-mode" aria-label="Fidelity baseline" data-has-auto="{has_auto_attr}" data-can-git="1">
      <option value="auto">{auto_opt_lbl}</option>
      {excerpt_opt}
      <option value="git">Specific git ref</option>
    </select>
    <input id="wb-fid-ref" type="text" placeholder="Git ref (e.g. HEAD~1 or commit SHA)" hidden />
  </div>"#
            )
        };
        format!(
            r#"<details class="{details_cls}">
  <summary class="muted">Statement fidelity check{fid_summary_tag}</summary>
  {fid_last_html}{fid_form_inner}
  <div id="wb-fid-hint" class="small muted rr-fid-hint"{init_hint_hidden}>{init_hint_txt}</div>
  <div class="rr-actions-meta" style="margin-top:6px">
    <button id="wb-fid-copy" type="button" class="btn-link"{init_dis} data-copy-fidelity-url="{fid_prompt_url}" data-fid-mode-id="wb-fid-mode" data-fid-ref-id="wb-fid-ref" data-fid-err-id="wb-fid-copy-err">Copy blind fidelity prompt</button>
  </div>
  <div id="wb-fid-copy-err" class="small rr-fid-err" hidden></div>
</details>"#
        )
    }
}

fn render_pdf_drawer(ctx: &ClaimPaneCtx<'_>) -> String {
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
    let slug = &ctx.slug;
    let compile_btn = if !ctx.mode.is_read_only() {
        if let Some(ref ts) = tex_source {
            let vals_json =
                serde_json::to_string(&serde_json::json!({ "source": ts })).unwrap_or_default();
            let vals_esc = escape_html(&vals_json);
            format!(
                r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals="{vals_esc}" hx-target="#pdf-compile-msg" hx-disabled-elt="this" data-compile-pdf-btn="1">Compile TeX / Typst</button>"##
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
    let raw_link = if pdf_exists {
        format!(
            r#"<a class="btn" href="/t/{slug}/pdf/{prel_esc}" target="_blank" data-pdf-raw-link="1">Open raw PDF</a>"#
        )
    } else {
        format!(
            r#"<a class="btn" href="/t/{slug}/pdf/{prel_esc}" target="_blank" data-pdf-raw-link="1" hidden>Open raw PDF</a>"#
        )
    };
    let pdf_body = if pdf_exists {
        format!(
            r#"<iframe class="pdf-frame" data-pdf-deferred="1" data-pdf-src="/t/{slug}/pdf/{prel_esc}#navpanes=0&amp;pagemode=none" title="PDF preview"></iframe>"#
        )
    } else {
        format!(
            r#"<div class="pdf-drawer-empty small muted" style="padding:14px 16px">No compiled PDF yet. Click <strong>Compile TeX / Typst</strong> to build <code>{prel_esc}</code>.</div>"#
        )
    };
    format!(
        r#"<details class="pdf-drawer">
  <summary class="col-bar" style="cursor:pointer">
    <span>PDF preview: <code>{prel_esc}</code></span>
    <span>Expand in browser</span>
  </summary>
  <div style="padding:8px 16px;display:flex;gap:8px;align-items:center;border-bottom:1px solid var(--border)">
    {compile_btn}
    {raw_link}
    <span id="pdf-compile-msg" class="small muted"></span>
  </div>
  {pdf_body}
</details>"#
    )
}

fn render_head_flag_meta(st: &DerivedClaimState) -> String {
    if st.taint_entries.is_empty() {
        return String::new();
    }
    let mut suspect_n = 0usize;
    let mut broken_n = 0usize;
    let mut gap_n = 0usize;
    let mut formal_n = 0usize;
    let mut upstream_n = 0usize;
    let mut signoff_n = 0usize;
    let mut caveat_n = 0usize;
    for te in &st.taint_entries {
        match te.category {
            TaintCategory::SuspectSource => suspect_n += 1,
            TaintCategory::HumanSignoff => signoff_n += 1,
            TaintCategory::Caveat => caveat_n += 1,
            TaintCategory::Structural => {
                if !te.direct {
                    upstream_n += 1;
                } else {
                    match te.kind {
                        TaintKind::OpenRefereeGap => gap_n += 1,
                        TaintKind::MissingFormalCheck => formal_n += 1,
                        TaintKind::BrokenProofFile
                        | TaintKind::BrokenReference
                        | TaintKind::DeadDep
                        | TaintKind::DuplicateCheckId
                        | TaintKind::CorruptEvidence => broken_n += 1,
                        TaintKind::StatementLockBroken
                        | TaintKind::DependencyCycle
                        | TaintKind::FormalCheckModified
                        | TaintKind::AbstainSignoffNoteRequired => {}
                        _ => upstream_n += 1,
                    }
                }
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if suspect_n > 0 {
        parts.push(format!("{suspect_n} suspect"));
    }
    if broken_n > 0 {
        parts.push(if broken_n == 1 {
            "1 broken ref".to_string()
        } else {
            format!("{broken_n} broken refs")
        });
    }
    if gap_n > 0 {
        parts.push(format!("{gap_n} open gap"));
    }
    if formal_n > 0 {
        parts.push("missing Lean".to_string());
    }
    if upstream_n > 0 {
        parts.push(format!("{upstream_n} upstream"));
    }
    if signoff_n > 0 {
        parts.push(format!("{signoff_n} sign-off"));
    }
    if caveat_n > 0 {
        parts.push(if caveat_n == 1 {
            "1 source caveat".to_string()
        } else {
            format!("{caveat_n} source caveats")
        });
    }
    if parts.is_empty() {
        return String::new();
    }
    let tone_cls = if suspect_n > 0 || broken_n > 0 || gap_n > 0 {
        "t-err"
    } else {
        "t-warn"
    };
    format!(
        r#"<span class="meta-sep">|</span><span class="mono {tone_cls}">{}</span>"#,
        escape_html(&parts.join(" · "))
    )
}

pub(super) fn render_center_pane(
    ctx: &ClaimPaneCtx<'_>,
    flash: Option<&str>,
    err_flash: Option<&str>,
    active_job: Option<ActiveJobView<'_>>,
    lean: &LeanPaneRender,
) -> String {
    let slug = &ctx.slug;
    let cid = &ctx.cid;
    let raw_sha = sha256_bytes(ctx.doc.raw_text.as_bytes());
    let rendered_body =
        crate::markdown::render_markdown_for_card(&ctx.doc.body, ctx.ws, &ctx.td.slug, ctx.cid_raw);

    let mut diags_html = String::new();
    if !ctx.eval.diagnostics.is_empty() {
        diags_html
            .push_str(r#"<div class="alert warning"><strong>Workspace diagnostics:</strong> "#);
        diags_html.push_str(&escape_html(&ctx.eval.diagnostics.join(" | ")));
        diags_html.push_str("</div>");
    }

    let mut flash_html = String::new();
    if let Some(m) = flash {
        flash_html.push_str(&format!(
            r#"<div class="alert success">{}</div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = err_flash {
        flash_html.push_str(&format!(
            r#"<div class="alert error">{}</div>"#,
            escape_html(e)
        ));
    }

    let job_stream_html =
        job_stream::render_workbench_job_stream(active_job, &ctx.td.slug, ctx.cid_raw, ctx.mode);

    let pdf_drawer = render_pdf_drawer(ctx);
    let glyph = crate::graph::card_status_glyph(ctx.st);
    let head_kind_code = card_kind_code(ctx.doc.frontmatter.kind);
    let head_status_chip = render_status_chip(glyph.tone, glyph.header_code, glyph.human_verified);
    let direct_uses = crate::graph::count_direct_card_uses(ctx.ws, &ctx.td.slug, ctx.cid_raw);
    let blocker_ct = crate::graph::card_blockers(ctx.st, ctx.ev).len();
    let (tele_left, tele_right, _, tele_right_tone) =
        crate::graph::card_slot_telemetry(ctx.td, ctx.doc, ctx.st, ctx.ev, direct_uses, blocker_ct);
    let head_lock_meta = if ctx.st.statement_lock_broken {
        r#"<span class="meta-sep">|</span><span class="mono t-err" style="font-weight:600">LOCK! broken</span>"#
    } else if ctx.st.statement_locked {
        r#"<span class="meta-sep">|</span><span class="mono t-sub">Statement locked</span>"#
    } else {
        ""
    };
    let head_flag_meta = render_head_flag_meta(ctx.st);
    let head_tele_right = if tele_right.is_empty() {
        String::new()
    } else {
        format!(
            r#" &middot; <span class="{tele_right_tone}">{}</span>"#,
            escape_html(&tele_right)
        )
    };

    let ro = ctx.mode.is_read_only();
    let lean_btn = if lean.has_pane {
        let a = if ro { ", false" } else { "" };
        format!(
            r#"<button type="button" data-mode-btn="lean" onclick="setViewMode('lean'{a})">Lean</button>"#
        )
    } else {
        String::new()
    };
    let diff_btn = if ctx.mode.is_static_export() {
        String::new()
    } else {
        let a = if ro { ", false" } else { "" };
        format!(
            r##"<button type="button" data-mode-btn="diff" onclick="setViewMode('diff'{a})" hx-get="/t/{slug}/c/{cid}/diff" hx-target="#claim-diff-body" hx-swap="innerHTML">Diff</button>"##
        )
    };
    let init_preview = ctx
        .effective_settings
        .as_ref()
        .is_some_and(|s| s.editor_default == crate::settings::EditorDefault::Preview);
    let (sp_act, pr_act, init_mode) = if init_preview {
        ("", r#" class="active""#, "preview")
    } else {
        (r#" class="active""#, "", "split")
    };
    let view_toggle = if ctx.mode.is_static_export() && !lean.has_pane {
        String::new()
    } else if ro {
        format!(
            r#"<div class="head-controls"><div class="seg" aria-label="View mode"><button type="button" data-mode-btn="preview" class="active" onclick="setViewMode('preview', false)">Preview</button>{lean_btn}{diff_btn}</div></div>"#
        )
    } else {
        format!(
            r#"<div class="head-controls"><div class="seg" aria-label="Editor layout"><button type="button" data-mode-btn="split"{sp_act} onclick="setViewMode('split')">Split</button><button type="button" data-mode-btn="preview"{pr_act} onclick="setViewMode('preview')">Preview</button><button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>{lean_btn}{diff_btn}</div></div>"#
        )
    };

    let lean_col = &lean.html;
    let split_area = if ctx.mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered_body}</div></div>
  <div class="ws-diff-col"><div id="claim-diff-body" class="muted small">Click Diff to load changes...</div></div>
  {lean_col}
</div>"#
        )
    } else {
        format!(
            r##"<div id="split-ws" class="split-workspace" data-view-mode="{init_mode}">
  <form method="post" action="/t/{slug}/c/{cid}/save" class="ws-editor-col" data-save-form="1" data-inline-save="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="expected_sha256" value="{raw_sha}" />
    <div class="col-bar">
      <span><code>cards/{cid}.md</code> (Ctrl/Cmd+S to save)</span>
      <button type="submit" class="primary">Save</button>
    </div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview"
      hx-trigger="input changed delay:250ms"
      hx-target="#live-preview-wrap"
      hx-swap="innerHTML">{raw_esc}</textarea>
  </form>
  <div class="ws-preview-col">
    <div id="live-preview-wrap">
      <div class="prose">{rendered_body}</div>
    </div>
  </div>
  <div class="ws-diff-col">
    <div id="claim-diff-body" class="muted small">Click Diff to load git changes...</div>
  </div>
  {lean_col}
</div>"##,
            csrf = ctx.csrf_esc,
            raw_sha = raw_sha,
            raw_esc = escape_html(&ctx.doc.raw_text),
            rendered_body = rendered_body,
        )
    };

    let revisit_strip = if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        ctx.doc
            .frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| {
                format!(
                    r#"<div class="dead-revisit-strip"><span class="mono t-mute">REVISIT WHEN</span><span>{}</span></div>"#,
                    escape_html(r)
                )
            })
            .unwrap_or_default()
    } else {
        String::new()
    };

    let board_back_href = if ctx.mode.is_static_export() {
        format!("/t/{slug}/graph")
    } else {
        format!("/t/{slug}/graph?select={cid}")
    };
    format!(
        r#"  <div class="center-head st-{hdr_tone}">
    <div class="center-head-row">
      <div class="center-title-group">
        <a class="center-board-back" href="{board_back_href}" title="Back to Crank Board">&larr; Board</a>
        <h1>{title}</h1>
      </div>
      {view_toggle}
    </div>
    <div class="center-meta-strip">
      <span class="c-kind{dead_kind_cls}">{head_kind_code}</span>
      <span class="meta-sep">|</span>
      <span title="{label}">{head_status_chip}</span>
      <span class="meta-sep">|</span>
      <span class="mono t-mute">{tele_left_esc}{head_tele_right}</span>
      <span class="meta-sep">|</span>
      <span class="mono t-sub"><button type="button" class="copy-slug" title="Click to copy {slug}/{cid}" data-copy-ref="{slug}/{cid}">{slug}/{cid}</button> &middot; <code>{short_hash}</code> &middot; {lc}{pf_meta}</span>
      {head_flag_meta}{head_lock_meta}
    </div>
  </div>
  {revisit_strip}
  {diags_html}
  {flash_html}
  {job_stream_html}
  {pdf_drawer}
  <div class="center-body">{split_area}</div>"#,
        hdr_tone = glyph.tone,
        dead_kind_cls = if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
            " is-dead"
        } else {
            ""
        },
        label = escape_html(&ctx.st.label),
        tele_left_esc = escape_html(&tele_left),
        short_hash = escape_html(&ctx.st.short_hash),
        lc = ctx.doc.frontmatter.lifecycle,
        pf_meta = ctx
            .doc
            .frontmatter
            .proof_file
            .as_ref()
            .map(|p| format!(" &middot; <code>{}</code>", escape_html(p)))
            .unwrap_or_default(),
        title = escape_html(&ctx.doc.frontmatter.title),
    )
}
