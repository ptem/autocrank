use super::super::shell::AccessMode;
use crate::frontier::compute_signoff_queue;
use crate::library::parse_source_ref;
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::model::TaintCategory;
use crate::workspace::Workspace;
use std::collections::BTreeSet;

/// Scope for the Board human sign-off excerpt review modal.
pub enum SignoffModalScope<'a> {
    Card { thread: &'a str, card: &'a str },
    Thread(&'a str),
    Workspace,
}

fn render_excerpt_signoff_row(
    ws: &Workspace,
    thread_slug: &str,
    ex_ref: &str,
    via_origin: Option<&str>,
    mode: AccessMode,
) -> String {
    let (sid, ex_opt) = parse_source_ref(ex_ref);
    let via_html = via_origin
        .map(|o| {
            format!(
                r#"<span class="cb-modal-via">via <code>{}</code></span>"#,
                escape_html(o)
            )
        })
        .unwrap_or_default();

    if let Some(ex) = ex_opt
        && let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex))
    {
        let eff_status = ws.library.effective_excerpt_status(sid, ex);
        let is_verified = eff_status.is_verified();
        let bcls = match eff_status {
            crate::library::EffectiveExcerptStatus::Verified => "success",
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => "error",
            _ => "warning",
        };
        let status_lbl = eff_status.short_label();
        let pages = ex_doc
            .frontmatter
            .display_locator()
            .map(|loc| format!(" &middot; {}", escape_html(&loc)))
            .unwrap_or_default();
        let has_pdf = ws
            .library
            .index
            .sources
            .get(sid)
            .is_some_and(|s| s.expects_pdf_blob());
        let open_verifier_lbl = if has_pdf {
            "Open PDF verifier"
        } else {
            "Open excerpt verifier"
        };
        let src_cit = ws
            .library
            .index
            .sources
            .get(sid)
            .map(|s| s.citation.as_str())
            .unwrap_or(sid);
        let body_html = crate::web::views::ui::render_excerpt_display_html(
            &ex_doc.verbatim_body,
            ws,
            thread_slug,
        );
        let verify_btn = if !mode.is_read_only() && !is_verified && !ex_doc.frontmatter.suspect {
            let orig_status =
                if ex_doc.frontmatter.status == crate::model::ExcerptStatus::OcrUnverified {
                    "ocr_unverified"
                } else {
                    "draft"
                };
            format!(
                r#"<button type="button" class="primary cb-modal-verify-btn" data-cb-verify-url="/library/{s}/e/{e}/verify" data-cb-verified="0" data-cb-orig-status="{os}" data-cb-orig-label="{ol}" data-cb-orig-bcls="{ob}">Mark verified</button>"#,
                s = escape_html(sid),
                e = escape_html(ex),
                os = orig_status,
                ol = escape_html(status_lbl),
                ob = bcls,
            )
        } else {
            String::new()
        };
        let ex_url_base = crate::web::urls::library_excerpt_url(
            sid,
            ex,
            (!mode.is_static_export() && !thread_slug.is_empty()).then_some(thread_slug),
        );
        let ex_url = if mode.is_static_export() {
            ex_url_base
        } else if ex_url_base.contains('?') {
            format!("{ex_url_base}&tab=verify")
        } else {
            format!("{ex_url_base}?tab=verify")
        };
        let ex_href = escape_html(&ex_url);
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge {bcls} cb-modal-status">{status_lbl}</span>
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn btn-nav" href="{ex_href}" target="_blank" rel="noopener">{open_verifier_lbl} &#8599;</a>
      {verify_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{ex_ref_esc}</code>{pages} &middot; {cit}</div>
  <details class="cb-modal-preview">
    <summary class="small muted">Preview excerpt text</summary>
    <div class="prose cb-modal-excerpt-body">{body_html}</div>
  </details>
</div>"#,
            title = escape_html(&ex_doc.frontmatter.title),
            ex_ref_esc = escape_html(ex_ref),
            cit = escape_html(src_cit),
        )
    } else if let Some(ls) = ws.library.index.sources.get(sid) {
        let src_href = escape_html(&crate::web::urls::library_source_url(
            sid,
            (!mode.is_static_export() && !thread_slug.is_empty()).then_some(thread_slug),
        ));
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning cb-modal-status">{prov}</span>
      <span class="cb-modal-row-title">{cit}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="{src_href}" target="_blank" rel="noopener">Open source &#8599;</a>
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{s}</code> &middot; Pin and verify a <code>#excerpt</code> from this source to clear source sign-off.</div>
</div>"#,
            prov = escape_html(ls.provenance.label()),
            cit = escape_html(&ls.citation),
            s = escape_html(sid),
        )
    } else {
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning cb-modal-status">source</span>
      <span class="cb-modal-row-title"><code>{ex_ref_esc}</code></span>
      {via_html}
    </div>
  </div>
</div>"#,
            ex_ref_esc = escape_html(ex_ref),
        )
    }
}

fn render_suspect_source_row(
    ws: &Workspace,
    thread_slug: &str,
    sid: &str,
    ex: &str,
    via_origin: Option<&str>,
    mode: AccessMode,
) -> String {
    let ex_doc = ws.library.excerpts.get(sid).and_then(|m| m.get(ex));
    let title = ex_doc.map(|d| d.frontmatter.title.as_str()).unwrap_or(ex);
    let pages = ex_doc
        .and_then(|d| d.frontmatter.display_locator())
        .map(|loc| format!(" &middot; {}", escape_html(&loc)))
        .unwrap_or_default();
    let src_cit = ws
        .library
        .index
        .sources
        .get(sid)
        .map(|s| s.citation.as_str())
        .unwrap_or(sid);
    let eff_status = ws.library.effective_excerpt_status(sid, ex);
    let still_unverified = !eff_status.is_verified();
    let unverified_badge = if still_unverified {
        let bcls = match eff_status {
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => "error",
            _ => "warning",
        };
        format!(
            r#" <span class="badge {bcls} cb-modal-status-secondary">{}</span>"#,
            escape_html(eff_status.short_label())
        )
    } else {
        String::new()
    };
    let suspect_reason_html = ex_doc
        .and_then(|d| crate::library::extract_latest_suspect_reason(&d.notes_section))
        .map(|r| {
            format!(
                r#"<div class="cb-modal-row-meta small"><strong>Suspect reason:</strong> {}</div>"#,
                escape_html(&r)
            )
        })
        .unwrap_or_default();
    let via_html = via_origin
        .map(|o| {
            format!(
                r#"<span class="cb-modal-via">via <code>{}</code></span>"#,
                escape_html(o)
            )
        })
        .unwrap_or_default();
    let clear_btn = if !mode.is_read_only() {
        let unv_attr = if still_unverified {
            r#" data-cb-still-unverified="1""#
        } else {
            ""
        };
        format!(
            r#"<button type="button" class="cb-modal-verify-btn" data-cb-clear-suspect-url="/library/{s}/e/{e}/suspect" data-cb-armed="0"{unv_attr}>Clear suspect</button>"#,
            s = escape_html(sid),
            e = escape_html(ex),
        )
    } else {
        String::new()
    };
    let preview_html = ex_doc
        .map(|d| {
            format!(
                r#"<details class="cb-modal-preview">
    <summary class="small muted">Preview excerpt text</summary>
    <div class="prose cb-modal-excerpt-body">{}</div>
  </details>"#,
                crate::web::views::ui::render_excerpt_display_html(
                    &d.verbatim_body,
                    ws,
                    thread_slug,
                )
            )
        })
        .unwrap_or_default();
    let ex_href = escape_html(&crate::web::urls::library_excerpt_url(
        sid,
        ex,
        (!mode.is_static_export() && !thread_slug.is_empty()).then_some(thread_slug),
    ));
    let tail_note = if still_unverified {
        "Downstream frontier paused until cleared; excerpt still requires verification afterward."
    } else {
        "Downstream frontier paused until cleared."
    };
    format!(
        r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge error cb-modal-status">Suspect source</span>{unverified_badge}
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="{ex_href}" target="_blank" rel="noopener">Open excerpt &#8599;</a>
      {clear_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{s}#{e}</code>{pages} &middot; {cit} &middot; {tail_note}</div>
  {suspect_reason_html}
  {preview_html}
</div>"#,
        title = escape_html(title),
        s = escape_html(sid),
        e = escape_html(ex),
        cit = escape_html(src_cit),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal taint sign-off row collector shared by card and queue modals"
)]
fn collect_taint_signoff_rows(
    ws: &Workspace,
    thread: &str,
    st: &crate::model::DerivedClaimState,
    direct_only: bool,
    seen: &mut BTreeSet<String>,
    mode: AccessMode,
    include_suspect: bool,
    include_fallback_msg: bool,
) -> Vec<String> {
    let mut rows = Vec::new();
    let mut excerpt_sources: BTreeSet<String> = BTreeSet::new();
    for entry in &st.taint_entries {
        if entry.direct == direct_only
            && entry.category == TaintCategory::HumanSignoff
            && let Some((ref sid, _)) = entry.excerpt_ref
        {
            excerpt_sources.insert(sid.clone());
        }
    }
    if include_suspect {
        for entry in &st.taint_entries {
            if entry.direct == direct_only
                && entry.category == TaintCategory::SuspectSource
                && let Some((ref sid, ref ex)) = entry.excerpt_ref
                && seen.insert(format!("ex:{sid}#{ex}"))
            {
                let via = if direct_only {
                    None
                } else {
                    entry.origin.as_deref()
                };
                rows.push(render_suspect_source_row(ws, thread, sid, ex, via, mode));
            }
        }
    }
    for entry in &st.taint_entries {
        if entry.direct != direct_only || entry.category != TaintCategory::HumanSignoff {
            continue;
        }
        let via = if direct_only {
            None
        } else {
            entry.origin.as_deref()
        };
        if let Some((ref sid, ref ex)) = entry.excerpt_ref {
            let ex_ref = format!("{sid}#{ex}");
            if seen.insert(format!("ex:{ex_ref}")) {
                rows.push(render_excerpt_signoff_row(ws, thread, &ex_ref, via, mode));
            }
        } else if let Some((_, sid)) = entry.message.split_once(" source: ") {
            if !excerpt_sources.contains(sid) && seen.insert(format!("src:{sid}")) {
                rows.push(render_excerpt_signoff_row(ws, thread, sid, via, mode));
            }
        } else if include_fallback_msg && seen.insert(entry.message.clone()) {
            rows.push(format!(
                r#"<div class="cb-modal-row"><div class="small">{}</div></div>"#,
                escape_html(&entry.message)
            ));
        }
    }
    rows
}

/// Renders the HTML fragment injected into `#cb-signoff-modal`.
pub fn render_signoff_modal_fragment(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: SignoffModalScope<'_>,
    mode: AccessMode,
    _csrf_token: &str,
) -> String {
    match scope {
        SignoffModalScope::Card { thread, card } => {
            let Some(doc) = ws.card(thread, card) else {
                return r#"<div class="cb-modal-empty small muted">Card not found.</div>"#
                    .to_string();
            };
            let Some(st) = ws_eval.card(thread, card) else {
                return r#"<div class="cb-modal-empty small muted">Card evaluation unavailable.</div>"#
                    .to_string();
            };

            let mut seen_direct: BTreeSet<String> = BTreeSet::new();
            let direct_rows = collect_taint_signoff_rows(
                ws,
                thread,
                st,
                true,
                &mut seen_direct,
                mode,
                true,
                true,
            );

            let mut seen_inherited: BTreeSet<String> = seen_direct;
            let inherited_rows = collect_taint_signoff_rows(
                ws,
                thread,
                st,
                false,
                &mut seen_inherited,
                mode,
                true,
                false,
            );

            let mut out = format!(
                r#"<div class="cb-modal-summary">
  <div class="cb-modal-card-head">
    <strong>{title}</strong>
    <span class="small muted tabular"><code>{t}/{c}</code> &middot; {nd} direct &middot; {ni} inherited</span>
  </div>
  <div class="small muted">Verifying an excerpt confirms its text matches the PDF without changing card hashes or invalidating refereed proofs.</div>
</div>"#,
                title = escape_html(&doc.frontmatter.title),
                t = escape_html(thread),
                c = escape_html(card),
                nd = direct_rows.len(),
                ni = inherited_rows.len(),
            );

            if direct_rows.is_empty() && inherited_rows.is_empty() {
                out.push_str(
                    r#"<div class="cb-modal-empty small muted">All cited excerpts for this card are verified and healthy.</div>"#,
                );
                return out;
            }

            if !direct_rows.is_empty() {
                out.push_str(&format!(
                    r#"<div class="cb-modal-section">
  <div class="cb-modal-sec-head">Cited directly by this card <span class="tabular muted">({})</span></div>
  <div class="cb-modal-list">{}</div>
</div>"#,
                    direct_rows.len(),
                    direct_rows.join(""),
                ));
            }
            if !inherited_rows.is_empty() {
                let open_attr = if direct_rows.is_empty() { " open" } else { "" };
                out.push_str(&format!(
                    r#"<details class="cb-modal-section cb-modal-group"{open_attr}>
  <summary class="cb-modal-sec-head">Inherited from upstream <span class="tabular muted">({})</span></summary>
  <div class="cb-modal-list">{}</div>
</details>"#,
                    inherited_rows.len(),
                    inherited_rows.join(""),
                ));
            }
            out
        }
        SignoffModalScope::Thread(thread) => {
            render_signoff_queue_modal(ws, ws_eval, Some(thread), mode)
        }
        SignoffModalScope::Workspace => render_signoff_queue_modal(ws, ws_eval, None, mode),
    }
}

pub(super) fn render_signoff_queue_modal(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    mode: AccessMode,
) -> String {
    let queue = compute_signoff_queue(ws, ws_eval, thread_filter);
    let scope_lbl = thread_filter
        .map(|t| format!("thread <code>{}</code>", escape_html(t)))
        .unwrap_or_else(|| "all threads".to_string());
    let mut out = format!(
        r#"<div class="cb-modal-summary">
  <div class="small muted tabular"><strong>{} root(s)</strong> in {scope_lbl} &middot; Ordered by suspect sources first, then dependent cards. Verifying an excerpt clears source sign-off across every dependent card without re-running referees.</div>
</div>"#,
        queue.len(),
    );
    if queue.is_empty() {
        out.push_str(
            r#"<div class="cb-modal-empty small muted">No pending excerpt verifications or suspect sources in this scope.</div>"#,
        );
        return out;
    }

    let mut seen_global: BTreeSet<String> = BTreeSet::new();
    for item in &queue {
        let Some(st) = ws_eval.card(&item.thread, &item.card) else {
            continue;
        };
        let mut rows = Vec::new();
        for (sid, ex) in &item.suspect_excerpts {
            if seen_global.insert(format!("ex:{sid}#{ex}")) {
                rows.push(render_suspect_source_row(
                    ws,
                    &item.thread,
                    sid,
                    ex,
                    None,
                    mode,
                ));
            }
        }
        rows.extend(collect_taint_signoff_rows(
            ws,
            &item.thread,
            st,
            true,
            &mut seen_global,
            mode,
            false,
            false,
        ));
        if item.is_abstained {
            let reason_txt = item
                .abstain_reason
                .as_deref()
                .map(escape_html)
                .unwrap_or_else(|| "Referee abstained; human verification required.".into());
            rows.push(format!(
                r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning">ABSTAIN</span>
      <span class="cb-modal-row-title">{reason_txt}</span>
    </div>
    <div class="cb-modal-row-actions">
      <a href="/t/{t}/c/{c}" data-card-modal="{t}/{c}" class="btn-link small">Inspect &amp; sign off</a>
    </div>
  </div>
</div>"#,
                t = escape_html(&item.thread),
                c = escape_html(&item.card),
            ));
        }
        if rows.is_empty() {
            continue;
        }
        let dep_lbl = if item.dependent_count == 0 {
            "0 dependents".to_string()
        } else if item.dependent_count == 1 {
            "blocks clean verification on 1 dependent".to_string()
        } else {
            format!(
                "blocks clean verification on {} dependents",
                item.dependent_count
            )
        };
        out.push_str(&format!(
            r#"<div class="cb-modal-section">
  <div class="cb-modal-sec-head">
    <a href="/t/{t}/c/{c}" data-card-modal="{t}/{c}">{title}</a>
    <span class="small muted tabular"><code>{t}/{c}</code> &middot; {dep_lbl}</span>
  </div>
  <div class="cb-modal-list">{rows_html}</div>
</div>"#,
            t = escape_html(&item.thread),
            c = escape_html(&item.card),
            title = escape_html(&item.title),
            rows_html = rows.join(""),
        ));
    }
    out
}
