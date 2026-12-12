use super::shell::{
    AccessMode, PageChrome, badge_class, card_kind_code, page_shell, render_live_chip,
    render_status_chip,
};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::graph::{GraphScope, build_dag_layout};
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::{
    WorkspaceEvaluation, check_card_cookable, compute_card_ancestors, compute_open_upstream_deps,
    compute_signoff_queue,
};
use crate::model::{CardKind, CardPriority, CheckKind, TaintCategory};
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};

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
        let body_html = render_markdown_in_workspace(&ex_doc.body, ws, thread_slug);
        let verify_btn = if !mode.is_read_only() && !is_verified {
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
        let t_q = if mode.is_static_export() || thread_slug.is_empty() {
            String::new()
        } else {
            format!("?t={}", escape_html(thread_slug))
        };
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge {bcls} cb-modal-status">{status_lbl}</span>
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn btn-nav" href="/library/{s}/e/{e}{t_q}" target="_blank" rel="noopener">{open_verifier_lbl} &#8599;</a>
      {verify_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{ex_ref_esc}</code>{pages} &middot; {cit}</div>
  <details class="cb-modal-preview">
    <summary class="small muted">Preview excerpt text</summary>
    <div class="prose cb-modal-excerpt-body">{body_html}</div>
  </details>
</div>"#,
            s = escape_html(sid),
            e = escape_html(ex),
            title = escape_html(&ex_doc.frontmatter.title),
            ex_ref_esc = escape_html(ex_ref),
            cit = escape_html(src_cit),
        )
    } else if let Some(ls) = ws.library.index.sources.get(sid) {
        let t_q = if mode.is_static_export() || thread_slug.is_empty() {
            String::new()
        } else {
            format!("?t={}", escape_html(thread_slug))
        };
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning cb-modal-status">{prov}</span>
      <span class="cb-modal-row-title">{cit}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="/library/{s}{t_q}" target="_blank" rel="noopener">Open source &#8599;</a>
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
    let via_html = via_origin
        .map(|o| {
            format!(
                r#"<span class="cb-modal-via">via <code>{}</code></span>"#,
                escape_html(o)
            )
        })
        .unwrap_or_default();
    let clear_btn = if !mode.is_read_only() {
        format!(
            r#"<button type="button" class="cb-modal-verify-btn" data-cb-clear-suspect-url="/library/{s}/e/{e}/suspect">Clear suspect</button>"#,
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
                render_markdown_in_workspace(&d.body, ws, thread_slug)
            )
        })
        .unwrap_or_default();
    let t_q = if mode.is_static_export() || thread_slug.is_empty() {
        String::new()
    } else {
        format!("?t={}", escape_html(thread_slug))
    };
    format!(
        r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge error cb-modal-status">Suspect source</span>
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="/library/{s}/e/{e}{t_q}" target="_blank" rel="noopener">Open excerpt &#8599;</a>
      {clear_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{s}#{e}</code>{pages} &middot; {cit} &middot; Downstream frontier paused until cleared.</div>
  {preview_html}
</div>"#,
        title = escape_html(title),
        s = escape_html(sid),
        e = escape_html(ex),
        cit = escape_html(src_cit),
    )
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

            let mut direct_rows = Vec::new();
            let mut seen_direct: BTreeSet<String> = BTreeSet::new();
            let mut direct_excerpt_sources: BTreeSet<String> = BTreeSet::new();
            for entry in &st.taint_entries {
                if entry.direct
                    && entry.category == TaintCategory::SuspectSource
                    && let Some((ref sid, ref ex)) = entry.excerpt_ref
                    && seen_direct.insert(format!("sus:{sid}#{ex}"))
                {
                    direct_rows.push(render_suspect_source_row(ws, thread, sid, ex, None, mode));
                }
            }
            for entry in &st.taint_entries {
                if entry.direct
                    && entry.category == TaintCategory::HumanSignoff
                    && let Some((ref sid, _)) = entry.excerpt_ref
                {
                    direct_excerpt_sources.insert(sid.clone());
                }
            }
            for entry in &st.taint_entries {
                if !entry.direct || entry.category != TaintCategory::HumanSignoff {
                    continue;
                }
                if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                    let ex_ref = format!("{sid}#{ex}");
                    if seen_direct.insert(ex_ref.clone()) {
                        direct_rows
                            .push(render_excerpt_signoff_row(ws, thread, &ex_ref, None, mode));
                    }
                } else if let Some((_, sid)) = entry.message.split_once(" source: ") {
                    if !direct_excerpt_sources.contains(sid)
                        && seen_direct.insert(format!("src:{sid}"))
                    {
                        direct_rows.push(render_excerpt_signoff_row(ws, thread, sid, None, mode));
                    }
                } else if seen_direct.insert(entry.message.clone()) {
                    direct_rows.push(format!(
                        r#"<div class="cb-modal-row"><div class="small">{}</div></div>"#,
                        escape_html(&entry.message)
                    ));
                }
            }

            let mut inherited_rows = Vec::new();
            let mut seen_inherited: BTreeSet<String> = BTreeSet::new();
            let mut inherited_excerpt_sources: BTreeSet<String> = BTreeSet::new();
            for entry in &st.taint_entries {
                if !entry.direct
                    && entry.category == TaintCategory::HumanSignoff
                    && let Some((ref sid, _)) = entry.excerpt_ref
                {
                    inherited_excerpt_sources.insert(sid.clone());
                }
            }
            for entry in &st.taint_entries {
                if entry.direct {
                    continue;
                }
                match entry.category {
                    TaintCategory::SuspectSource => {
                        if let Some((ref sid, ref ex)) = entry.excerpt_ref
                            && seen_inherited.insert(format!("sus:{sid}#{ex}"))
                        {
                            inherited_rows.push(render_suspect_source_row(
                                ws,
                                thread,
                                sid,
                                ex,
                                entry.origin.as_deref(),
                                mode,
                            ));
                        }
                    }
                    TaintCategory::HumanSignoff => {
                        if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                            let ex_ref = format!("{sid}#{ex}");
                            if seen_inherited.insert(format!("ex:{ex_ref}")) {
                                inherited_rows.push(render_excerpt_signoff_row(
                                    ws,
                                    thread,
                                    &ex_ref,
                                    entry.origin.as_deref(),
                                    mode,
                                ));
                            }
                        } else if let Some((_, sid)) = entry.message.split_once(" source: ")
                            && !inherited_excerpt_sources.contains(sid)
                            && seen_inherited.insert(format!("src:{sid}"))
                        {
                            inherited_rows.push(render_excerpt_signoff_row(
                                ws,
                                thread,
                                sid,
                                entry.origin.as_deref(),
                                mode,
                            ));
                        }
                    }
                    _ => {}
                }
            }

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

fn render_signoff_queue_modal(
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
  <div class="small muted tabular"><strong>{} root(s)</strong> in {scope_lbl} &middot; Ordered by suspect sources first, then downstream blast radius. Verifying an excerpt clears source sign-off across every downstream card without re-running referees.</div>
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
        let mut item_excerpt_sources: BTreeSet<String> = BTreeSet::new();
        for (sid, ex) in &item.suspect_excerpts {
            if seen_global.insert(format!("sus:{sid}#{ex}")) {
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
        for entry in &st.taint_entries {
            if entry.direct
                && entry.category == TaintCategory::HumanSignoff
                && let Some((ref sid, _)) = entry.excerpt_ref
            {
                item_excerpt_sources.insert(sid.clone());
            }
        }
        for entry in &st.taint_entries {
            if !entry.direct || entry.category != TaintCategory::HumanSignoff {
                continue;
            }
            if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                let ex_ref = format!("{sid}#{ex}");
                if seen_global.insert(format!("ex:{ex_ref}")) {
                    rows.push(render_excerpt_signoff_row(
                        ws,
                        &item.thread,
                        &ex_ref,
                        None,
                        mode,
                    ));
                }
            } else if let Some((_, sid)) = entry.message.split_once(" source: ")
                && !item_excerpt_sources.contains(sid)
                && seen_global.insert(format!("src:{sid}"))
            {
                rows.push(render_excerpt_signoff_row(
                    ws,
                    &item.thread,
                    sid,
                    None,
                    mode,
                ));
            }
        }
        if item.is_abstained {
            let reason_txt = item
                .abstain_reason
                .as_deref()
                .map(escape_html)
                .unwrap_or_else(|| "Referee abstained; human verification required.".into());
            rows.push(format!(
                r#"<div class="cb-modal-row">
  <div class="cb-modal-row-main">
    <span class="badge warning">ABSTAIN</span>
    <span class="small">{reason_txt}</span>
  </div>
  <a href="/t/{t}/c/{c}" class="btn-link small">Inspect &amp; sign off</a>
</div>"#,
                t = escape_html(&item.thread),
                c = escape_html(&item.card),
            ));
        }
        if rows.is_empty() {
            continue;
        }
        let blast_lbl = if item.blast_radius == 0 {
            "0 downstream".to_string()
        } else {
            format!("blocks clean green on {} downstream", item.blast_radius)
        };
        out.push_str(&format!(
            r#"<div class="cb-modal-section">
  <div class="cb-modal-sec-head">
    <a href="/t/{t}/c/{c}">{title}</a>
    <span class="small muted tabular"><code>{t}/{c}</code> &middot; {blast_lbl}</span>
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

/// Read-only 2-column KaTeX preview drawer fragment for a workspace card (`GET /t/{t}/c/{c}/preview-drawer`).
pub fn render_card_preview_drawer(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    card_id: &str,
) -> String {
    let Some(doc) = td.claims.get(card_id) else {
        return r#"<div class="cb-preview-math-col small muted">Card not found.</div>"#.into();
    };
    let Some(st) = ws_eval.card(&td.slug, card_id) else {
        return r#"<div class="cb-preview-math-col small muted">Card state unavailable.</div>"#
            .into();
    };
    let rendered = render_markdown_in_workspace(&doc.body, ws, &td.slug);

    // Right column: active blockers (or dead-end metadata) + cited SRC excerpts + upstream/downstream jump buttons
    let mut ctx_html = String::new();
    let is_dead_end = doc.frontmatter.kind == CardKind::DeadEnd;
    if is_dead_end {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">DEAD END</div>"#);
        let glyph = crate::graph::card_status_glyph(st);
        let st_msg = if glyph.quiet_code == "cx" {
            "Confirmed counterexample witness (excluded from Frontier &amp; Referee)."
        } else {
            "Pruned approach (excluded from Frontier &amp; Referee)."
        };
        ctx_html.push_str(&format!(
            r#"<div class="small muted" style="margin-bottom:8px">{st_msg}</div>"#
        ));
        if let Some(rev) = doc
            .frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:8px">REVISIT WHEN</div><div class="ctx-line">{}</div>"#,
                escape_html(rev)
            ));
        }
        if !doc.frontmatter.targets.is_empty() {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">TARGETS ({})</div><div class="cb-prev-chips">"#,
                doc.frontmatter.targets.len()
            ));
            for raw_t in &doc.frontmatter.targets {
                let (tt, tc) = crate::merkle::parse_card_ref(&td.slug, raw_t);
                let tone = ws_eval
                    .card(tt, tc)
                    .map(|s| crate::graph::card_status_glyph(s).tone)
                    .unwrap_or("warn");
                let label = if tt == td.slug {
                    tc.to_string()
                } else {
                    format!("{tt}/{tc}")
                };
                ctx_html.push_str(&format!(
                    r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{tt_e}/{tc_e}"><span class="st-dot {tone}"></span><span>&times; {lbl}</span></button>"#,
                    tt_e = escape_html(tt),
                    tc_e = escape_html(tc),
                    lbl = escape_html(&label),
                ));
            }
            ctx_html.push_str("</div>");
        }
        if let Some(ev) = td.evidence.get(card_id) {
            for ch in &doc.frontmatter.checks {
                if let Some(rec) = ev.checks.get(&ch.id) {
                    let out = if !rec.stderr_tail.trim().is_empty() {
                        rec.stderr_tail.trim()
                    } else {
                        rec.stdout_tail.trim()
                    };
                    if !out.is_empty() {
                        let snippet: String = out.chars().take(360).collect();
                        ctx_html.push_str(&format!(
                            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">WITNESS OUTPUT (exit {})</div><pre class="rr-code-pre">{}</pre>"#,
                            rec.exit_code,
                            escape_html(&snippet)
                        ));
                        break;
                    }
                }
            }
        }
    } else {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">ATTENTION &amp; BLOCKERS</div>"#);
        let mut blockers: Vec<(bool, String)> = Vec::new();
        if st.statement_lock_broken {
            blockers.push((true, "Statement lock broken.".into()));
        }
        if let Some(r) = td.evidence.get(card_id).and_then(|e| e.referee.as_ref())
            && st.referee_current
            && matches!(
                r.verdict,
                crate::model::RefereeVerdict::Fail
                    | crate::model::RefereeVerdict::Gap
                    | crate::model::RefereeVerdict::Abstain
            )
            && let Some(lead) = r.lead_finding(200)
        {
            let prefix = if r.is_precheck() {
                "Pre-check"
            } else if r.verdict == crate::model::RefereeVerdict::Fail {
                "Referee FAIL"
            } else if r.verdict == crate::model::RefereeVerdict::Abstain {
                "Referee ABSTAIN"
            } else {
                "Referee GAP"
            };
            blockers.push((
                r.verdict != crate::model::RefereeVerdict::Abstain,
                format!("{prefix}: {lead}"),
            ));
        }
        if st.check_modified_since_referee {
            blockers.push((
                false,
                "Check script modified since last referee pass.".into(),
            ));
        }
        for te in &st.taint_entries {
            let is_err = matches!(
                te.category,
                TaintCategory::Structural | TaintCategory::SuspectSource
            );
            let already_summarized = te.kind == crate::model::TaintKind::StatementLockBroken
                || (te.kind == crate::model::TaintKind::DependencyCycle
                    && st.state == crate::model::EpistemicState::Cycle)
                || (te.kind == crate::model::TaintKind::FormalCheckModified
                    && st.check_modified_since_referee)
                || (te.kind == crate::model::TaintKind::OpenRefereeGap
                    && st.state == crate::model::EpistemicState::RefereeGap)
                || (te.kind == crate::model::TaintKind::AbstainSignoffNoteRequired
                    && st.state == crate::model::EpistemicState::RefereeAbstain);
            if !already_summarized {
                blockers.push((is_err, te.message.clone()));
            }
        }
        if blockers.is_empty() {
            ctx_html.push_str(
                r#"<div class="small t-ok" style="margin-bottom:10px">Clean on current revision.</div>"#,
            );
        } else {
            for (is_err, msg) in blockers.iter().take(6) {
                let cls = if *is_err { "ctx-line err" } else { "ctx-line" };
                ctx_html.push_str(&format!(r#"<div class="{cls}">{}</div>"#, escape_html(msg)));
            }
        }
        if doc.frontmatter.kind == CardKind::Claim
            && st.human_current
            && let Some(hs) = td
                .evidence
                .get(card_id)
                .and_then(|e| e.human_signoff.as_ref())
        {
            let by_html = hs
                .signed_by
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" by {}", escape_html(s.trim())))
                .unwrap_or_default();
            let waived_html = if st.referee_gap_waived {
                " &middot; waived gap"
            } else {
                ""
            };
            let note_html = if hs.note.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(hs.note.trim()))
            };
            ctx_html.push_str(&format!(
                r#"<div class="small muted" style="margin-bottom:8px">Human sign-off: <code>{}</code>{by_html}{waived_html}{note_html}</div>"#,
                escape_html(&st.short_hash)
            ));
        }
    }

    // Cited SRC excerpts
    if !doc.frontmatter.sources.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CITED EXCERPTS ({})</div><div class="cb-prev-chips">"#,
            doc.frontmatter.sources.len()
        ));
        for raw in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw);
            let dot_tone = if let Some(ex) = ex_opt {
                if let Some(ed) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    crate::graph::excerpt_status_glyph(&ws.library, sid, ex, ed).tone
                } else {
                    "err"
                }
            } else {
                "mute"
            };
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="src:{raw_esc}"><span class="st-dot {dot_tone}"></span><span>{raw_esc}</span></button>"#,
                raw_esc = escape_html(raw),
            ));
        }
        ctx_html.push_str("</div>");
    }

    // Direct upstream deps (or Branched from on DEAD cards)
    if !doc.frontmatter.deps.is_empty() {
        let up_lbl = if is_dead_end {
            "BRANCHED FROM"
        } else {
            "UPSTREAM"
        };
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">{up_lbl} ({})</div><div class="cb-prev-chips">"#,
            doc.frontmatter.deps.len()
        ));
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = crate::merkle::parse_card_ref(&td.slug, raw_dep);
            let tone = ws_eval
                .card(dt, dc)
                .map(|s| crate::graph::card_status_glyph(s).tone)
                .unwrap_or("err");
            let label = if dt == td.slug {
                dc.to_string()
            } else {
                format!("{dt}/{dc}")
            };
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{dt_e}/{dc_e}"><span class="st-dot {tone}"></span><span>{lbl}</span></button>"#,
                dt_e = escape_html(dt),
                dc_e = escape_html(dc),
                lbl = escape_html(&label),
            ));
        }
        ctx_html.push_str("</div>");
    }

    // Direct downstream dependents (live cards only)
    let mut down_cards: Vec<(String, String, &str)> = Vec::new();
    for (ot, otd) in &ws.threads {
        for (oc, odoc) in &otd.claims {
            if odoc.frontmatter.lifecycle != crate::model::Lifecycle::Active
                || odoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            if odoc.frontmatter.deps.iter().any(|raw| {
                let (dt, dc) = crate::merkle::parse_card_ref(ot, raw);
                dt == td.slug && dc == card_id
            }) {
                let tone = ws_eval
                    .card(ot, oc)
                    .map(|s| crate::graph::card_status_glyph(s).tone)
                    .unwrap_or("mute");
                down_cards.push((ot.clone(), oc.clone(), tone));
            }
        }
    }
    if !down_cards.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">DOWNSTREAM ({})</div><div class="cb-prev-chips">"#,
            down_cards.len()
        ));
        for (ot, oc, tone) in &down_cards {
            let lbl = if ot == &td.slug {
                oc.clone()
            } else {
                format!("{ot}/{oc}")
            };
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{ot_e}/{oc_e}"><span class="st-dot {tone}"></span><span>{lbl_e}</span></button>"#,
                ot_e = escape_html(ot),
                oc_e = escape_html(oc),
                lbl_e = escape_html(&lbl),
            ));
        }
        ctx_html.push_str("</div>");
    }

    if !is_dead_end {
        let mut seen_d = std::collections::BTreeSet::new();
        let mut dead_links: Vec<(String, String, &'static str, &str)> = Vec::new();
        for (dt, dc, ddoc) in ws.dead_ends_targeting(&td.slug, card_id) {
            if seen_d.insert((dt.to_string(), dc.to_string())) {
                dead_links.push((dt.to_string(), dc.to_string(), "×", &ddoc.frontmatter.title));
            }
        }
        for (dt, dc, ddoc) in ws.dead_ends_branching_from(&td.slug, card_id) {
            if seen_d.insert((dt.to_string(), dc.to_string())) {
                dead_links.push((dt.to_string(), dc.to_string(), "↘", &ddoc.frontmatter.title));
            }
        }
        if !dead_links.is_empty() {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">PRUNED APPROACHES ({})</div><div class="cb-prev-chips">"#,
                dead_links.len()
            ));
            for (dt, dc, glyph_ch, title) in &dead_links {
                ctx_html.push_str(&format!(
                    r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="dead:{dt_e}/{dc_e}"><span class="mono t-mute">{glyph_ch}</span><span>{title_e}</span></button>"#,
                    dt_e = escape_html(dt),
                    dc_e = escape_html(dc),
                    title_e = escape_html(title),
                ));
            }
            ctx_html.push_str("</div>");
        }
    }

    format!(
        r#"<div class="cb-preview-math-col prose">{rendered}</div>
<div class="cb-preview-ctx-col">{ctx_html}</div>"#
    )
}

/// Read-only KaTeX preview drawer fragment for a library `SRC` excerpt (`GET /library/{s}/e/{e}/preview-drawer`).
pub fn render_excerpt_preview_drawer(
    ws: &Workspace,
    default_thread: &str,
    source_id: &str,
    excerpt_slug: &str,
) -> String {
    let Some(ex_doc) = ws
        .library
        .excerpts
        .get(source_id)
        .and_then(|m| m.get(excerpt_slug))
    else {
        return r#"<div class="cb-preview-math-col small muted">Excerpt not found.</div>"#.into();
    };
    let pg = ex_doc
        .frontmatter
        .display_locator()
        .map(|loc| format!(" &middot; {}", escape_html(&loc)))
        .unwrap_or_default();
    let rendered = render_markdown_in_workspace(&ex_doc.verbatim_body, ws, default_thread);
    let notes_html = if ex_doc.notes_section.trim().is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:12px">NOTES (UNHASHED)</div><div class="small muted">{}</div>"#,
            render_markdown_in_workspace(&ex_doc.notes_section, ws, default_thread)
        )
    };

    let mut ctx_html = String::new();
    if ex_doc.frontmatter.suspect {
        ctx_html.push_str(r#"<div class="ctx-line err" style="margin-bottom:8px">Flagged suspect — downstream frontier paused until human review.</div>"#);
    } else {
        match ws.library.effective_excerpt_status(source_id, excerpt_slug) {
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                ctx_html.push_str(r#"<div class="ctx-line err" style="margin-bottom:8px">Verification receipt is unreadable — re-verify against source.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
                ctx_html.push_str(r#"<div class="ctx-line" style="margin-bottom:8px">Modified after PDF verification — re-verify against PDF.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::MissingReceipt => {
                ctx_html.push_str(r#"<div class="ctx-line" style="margin-bottom:8px">Marked verified without a receipt in .evidence/_excerpts/ — re-verify in Library or run autocrank migrate-hashes interactively.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::Verified => {
                if let Some(rec) = ws
                    .library
                    .excerpt_receipts
                    .get(source_id)
                    .and_then(|m| m.get(excerpt_slug))
                {
                    let date_s = rec.verified_at.format("%Y-%m-%d").to_string();
                    let line = match rec.method {
                        crate::model::ExcerptVerifyMethod::HumanVerified => {
                            let by_html = rec
                                .signed_by
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .map(|s| format!(" by {}", escape_html(s.trim())))
                                .unwrap_or_default();
                            format!("Verified (human){by_html} &middot; {date_s}")
                        }
                        crate::model::ExcerptVerifyMethod::OpenedTexExact => {
                            format!("Verified (opened TeX exact) &middot; {date_s}")
                        }
                    };
                    ctx_html.push_str(&format!(
                        r#"<div class="small muted" style="margin-bottom:8px">{line}</div>"#
                    ));
                }
            }
            crate::library::EffectiveExcerptStatus::Draft
            | crate::library::EffectiveExcerptStatus::OcrUnverified
            | crate::library::EffectiveExcerptStatus::Missing => {}
        }
    }

    // Used by cards
    let mut users: Vec<(String, String)> = Vec::new();
    for (t, td) in &ws.threads {
        for (c, cdoc) in &td.claims {
            if cdoc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                continue;
            }
            if cdoc.frontmatter.sources.iter().any(|raw| {
                let (s, e) = parse_source_ref(raw);
                s == source_id && e == Some(excerpt_slug)
            }) {
                users.push((t.clone(), c.clone()));
            }
        }
    }
    ctx_html.push_str(&format!(
        r#"<div class="cb-prev-sec-lbl mono">USED BY ({})</div>"#,
        users.len()
    ));
    if users.is_empty() {
        ctx_html.push_str(r#"<div class="small muted">Not directly cited on active cards.</div>"#);
    } else {
        ctx_html.push_str(r#"<div class="cb-prev-chips">"#);
        for (t, c) in &users {
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{t_e}/{c_e}">{t_e}/{c_e}</button>"#,
                t_e = escape_html(t),
                c_e = escape_html(c),
            ));
        }
        ctx_html.push_str("</div>");
    }

    let t_q = if default_thread.is_empty() {
        String::new()
    } else {
        format!("?t={}", escape_html(default_thread))
    };
    if !ex_doc.frontmatter.context.is_empty() {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CONTEXT EXCERPTS</div><div class="cb-prev-chips">"#);
        for raw in &ex_doc.frontmatter.context {
            let (cs, ce) = crate::library::resolve_excerpt_context_ref(source_id, raw);
            ctx_html.push_str(&format!(
                r#"<a class="chip-hairline" href="/library/{s}/e/{e}{t_q}">{s}#{e}</a>"#,
                s = escape_html(cs),
                e = escape_html(ce),
            ));
        }
        ctx_html.push_str("</div>");
    }

    format!(
        r#"<div class="cb-preview-math-col prose">
  <div class="cb-prev-sec-lbl mono">VERBATIM EXCERPT{pg}</div>
  {rendered}
  {notes_html}
</div>
<div class="cb-preview-ctx-col">{ctx_html}</div>"#
    )
}

/// Read-only preview drawer fragment for a collapsed Layer -1 paper stack (`GET /library/{s}/preview-drawer`).
pub fn render_source_preview_drawer(
    ws: &Workspace,
    default_thread: &str,
    source_id: &str,
) -> String {
    let Some(src) = ws.library.index.sources.get(source_id) else {
        return r#"<div class="cb-preview-math-col small muted">Source not found.</div>"#.into();
    };
    let sid_esc = escape_html(source_id);
    let t_q = if default_thread.is_empty() {
        String::new()
    } else {
        format!("?t={}", escape_html(default_thread))
    };
    let mut rows = String::new();
    let mut total = 0usize;
    let mut ver = 0usize;
    let mut susp = 0usize;
    if let Some(ex_map) = ws.library.excerpts.get(source_id) {
        for (ex_slug, doc) in ex_map {
            total += 1;
            if doc.frontmatter.suspect {
                susp += 1;
            } else if ws.library.is_excerpt_verified(source_id, ex_slug) {
                ver += 1;
            }
            let glyph = crate::graph::excerpt_status_glyph(&ws.library, source_id, ex_slug, doc);
            let chip = render_status_chip(glyph.tone, glyph.header_code, false);
            let pg = doc
                .frontmatter
                .display_locator()
                .map(|loc| format!(r#" <span class="mono t-sub">{}</span>"#, escape_html(&loc)))
                .unwrap_or_default();
            rows.push_str(&format!(
                r#"<div class="cb-stack-prev-row">
  <a href="/library/{sid_esc}/e/{es}{t_q}"><strong>{t}</strong>{pg}</a>
  {chip}
</div>"#,
                es = escape_html(ex_slug),
                t = escape_html(&doc.frontmatter.title),
            ));
        }
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<div class="small muted">No excerpts clipped from this source yet.</div>"#,
        );
    }
    let summary = format!(
        "{ver}/{total} verified{}",
        if susp > 0 {
            format!(" · {susp} suspect")
        } else {
            String::new()
        }
    );
    format!(
        r#"<div class="cb-preview-math-col">
  <div class="cb-prev-sec-lbl mono">SOURCE EXCERPTS ({total}) &middot; {sid_esc}</div>
  <div class="cb-stack-prev-list">{rows}</div>
</div>
<div class="cb-preview-ctx-col">
  <div class="cb-prev-sec-lbl mono">PAPER STACK</div>
  <div class="small" style="margin-bottom:6px"><strong>{cit}</strong></div>
  <div class="small muted">{summary} &middot; {prov}</div>
  <div class="small muted" style="margin-top:8px">Click the chevron on this stack in Layer &minus;1 to unfold its individual excerpt slips and per-excerpt blast edges.</div>
</div>"#,
        cit = escape_html(&src.citation),
        prov = escape_html(src.provenance.label()),
    )
}

/// Optional live controls passed to the Crank Board in local-edit mode.
pub struct GraphLiveControls<'a> {
    pub drivers: &'a DriversFile,
    pub active_referees: &'a BTreeMap<String, String>,
    pub active_details: &'a BTreeMap<String, crate::web::state::ActiveJobInfo>,
    pub swarm_snapshot: Option<&'a crate::swarm::SwarmRunSnapshot>,
}

/// Deterministic "Crank Board" layered topological DAG audit view (`/t/{thread}/graph` and `/graph`).
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
pub fn render_graph_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    live: Option<GraphLiveControls<'_>>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let layout = build_dag_layout(ws, ws_eval, scope);
    let slug_esc = escape_html(&active_thread.slug);
    let is_workspace = matches!(scope, GraphScope::Workspace);
    let live_ctx = if mode.is_read_only() { None } else { live };
    let runnable = live_ctx
        .as_ref()
        .map(|ctx| runnable_drivers(ctx.drivers))
        .unwrap_or_default();
    let eff_settings = if !mode.is_static_export() {
        Some(crate::settings::load_effective_settings(ws))
    } else {
        None
    };
    let default_ref_driver = eff_settings
        .as_ref()
        .and_then(|s| s.default_referee_driver.clone());
    let default_dev_driver = eff_settings
        .as_ref()
        .and_then(|s| s.default_dev_driver.clone());
    let active_refs = live_ctx.as_ref().map(|ctx| ctx.active_referees);
    let active_details = live_ctx.as_ref().map(|ctx| ctx.active_details);
    let show_full_slugs = eff_settings
        .as_ref()
        .is_some_and(|s| s.show_full_model_slugs);
    let board_group_sources = eff_settings
        .as_ref()
        .map(|s| s.board_group_sources)
        .unwrap_or(true);
    let board_preview_default_open = !mode.is_static_export()
        && eff_settings
            .as_ref()
            .map(|s| s.board_preview_default_open)
            .unwrap_or(true);
    let cli_dev_drivers: Vec<(&str, &DriverConfig)> = runnable
        .iter()
        .copied()
        .filter(|(_, cfg)| matches!(cfg, DriverConfig::Cli { .. }))
        .collect();

    // Compute positive stage coordinate shift so Layer -1 sources & top cycle arcs never clip.
    let mut all_min_x = layout.min_x;
    let mut all_min_y = layout.min_y;
    let mut all_max_x = layout.max_x;
    let mut all_max_y = layout.max_y;
    for n in &layout.nodes {
        all_min_x = all_min_x.min(n.x);
        all_min_y = all_min_y.min(n.y);
        all_max_x = all_max_x.max(n.x + n.w);
        all_max_y = all_max_y.max(n.y + n.h);
    }
    let shift_x = -all_min_x + 72.0;
    let shift_y = -all_min_y + 92.0;
    let stage_w = (all_max_x - all_min_x + 144.0).max(800.0);
    let stage_h = (all_max_y - all_min_y + 184.0).max(460.0);

    let card_min_x = layout.min_x + shift_x;
    let card_min_y = layout.min_y + shift_y;
    let card_max_x = layout.max_x + shift_x;
    let card_max_y = layout.max_y + shift_y;

    // 1. Thread swimlanes (Workspace mode)
    let mut lanes_html = String::new();
    for lane in &layout.lanes {
        lanes_html.push_str(&format!(
            r#"<div class="cb-lane" style="left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-lane-head">
    <a href="/t/{ls}/graph" class="cb-lane-slug">{ls}</a>
    <span class="cb-lane-title">{lt}</span>
    <span class="cb-lane-meta tabular">{lm} &middot; {cc} cards &middot; {cl} clean</span>
  </div>
</div>"#,
            x = lane.x + shift_x,
            y = lane.y + shift_y,
            w = lane.w,
            h = lane.h,
            ls = escape_html(&lane.slug),
            lt = escape_html(&lane.title),
            lm = escape_html(&lane.mode),
            cc = lane.card_count,
            cl = lane.clean_count,
        ));
    }

    // 2. SVG wires
    let mut edges_svg = String::new();
    for e in &layout.edges {
        let mut cls = format!("cb-edge {}", e.severity.css_class());
        if e.is_cross_thread {
            cls.push_str(" edge-cross");
        }
        if e.is_cycle {
            cls.push_str(" edge-cycle");
        }
        if e.is_source {
            cls.push_str(" edge-source");
        }
        if e.is_suspect_source {
            cls.push_str(" edge-suspect-source");
        }
        let marker = match e.severity {
            crate::graph::EdgeSeverity::Blocker => "url(#cb-arr-blocker)",
            crate::graph::EdgeSeverity::Clean => "url(#cb-arr-clean)",
            crate::graph::EdgeSeverity::Warn => "url(#cb-arr-warn)",
            crate::graph::EdgeSeverity::Muted => "url(#cb-arr-muted)",
        };
        edges_svg.push_str(&format!(
            r#"<path class="{cls}" data-from="{from}" data-to="{to}" d="{d}" marker-end="{marker}" />"#,
            from = escape_html(&e.from),
            to = escape_html(&e.to),
            d = e.path_d,
        ));
    }

    // 3. HTML cards & optional Layer -1 source provenance nodes
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct BoardNodeMeta<'a> {
        kind: &'a str,
        card_kind: Option<&'static str>,
        card_key: Option<&'a str>,
        can_referee: bool,
        can_cook: bool,
        is_non_frontier: bool,
        open_upstream_deps: Vec<String>,
        has_formal_proof: bool,
        thread: &'a str,
        slug: &'a str,
        title: &'a str,
        state: &'a str,
        tone: &'static str,
        status_tone: &'a str,
        quiet_code: &'a str,
        header_code: &'a str,
        human_verified: bool,
        foot_left: &'a str,
        foot_right: &'a str,
        source_id: &'a Option<String>,
        excerpt_slug: &'a Option<String>,
        source_citation: &'a Option<String>,
        source_pages: &'a Option<String>,
        source_blob: &'a Option<String>,
        cite_count: usize,
        href: &'a str,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        hash: &'a str,
        locked: bool,
        lock_broken: bool,
        check_modified: bool,
        unchanged_ref_blocked: bool,
        is_suspect: bool,
        needs_proof_work: bool,
        frontier_rank: Option<usize>,
        frontier_action: &'a Option<String>,
        raw_priority: &'static str,
        effective_priority: &'static str,
        signoff_rank: Option<usize>,
        direct_signoff: usize,
        inherited_signoff: usize,
        blockers: &'a [String],
        upstream: Vec<String>,
        downstream: Vec<String>,
        blast_cards: usize,
    }

    let mut nodes_html = String::new();
    let mut meta_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let card_ancestors = compute_card_ancestors(ws);
    let mut frontier_claims: Vec<(&crate::graph::GraphNode, bool)> = Vec::new();
    let mut non_frontier_claims: Vec<(&crate::graph::GraphNode, Vec<String>, bool)> = Vec::new();

    for n in &layout.nodes {
        let up = layout.upstream.get(&n.id).cloned().unwrap_or_default();
        let down = layout.downstream.get(&n.id).cloned().unwrap_or_default();
        let down_cards = down.iter().filter(|id| id.starts_with("card:")).count();
        let card_key = format!("{}/{}", n.thread, n.slug);
        let can_referee = n.node_kind == "card" && n.card_kind == Some(CardKind::Claim);
        let in_cook_scope = is_workspace || !n.is_external;
        let can_cook = n.node_kind == "card"
            && in_cook_scope
            && check_card_cookable(ws, ws_eval, &n.thread, &n.slug).is_ok();
        let open_up = if can_cook {
            compute_open_upstream_deps(ws, ws_eval, &n.thread, &n.slug)
        } else {
            Vec::new()
        };
        let is_non_frontier = can_cook && !open_up.is_empty();
        let has_formal_proof = n.node_kind == "card"
            && ws.card(&n.thread, &n.slug).is_some_and(|d| {
                d.frontmatter
                    .checks
                    .iter()
                    .any(|c| c.kind == CheckKind::FormalProof)
            });
        if can_cook {
            if is_non_frontier {
                non_frontier_claims.push((n, open_up.clone(), has_formal_proof));
            } else {
                frontier_claims.push((n, has_formal_proof));
            }
        }
        let nx = n.x + shift_x;
        let ny = n.y + shift_y;
        let node_href = if n.node_kind == "source"
            && !mode.is_static_export()
            && !active_thread.slug.is_empty()
            && n.href.starts_with("/library")
        {
            format!(
                "{}?t={}",
                n.href,
                crate::web::state::percent_encode_query(&active_thread.slug)
            )
        } else {
            n.href.clone()
        };
        let meta = BoardNodeMeta {
            kind: &n.node_kind,
            card_kind: n.card_kind.map(|k| k.label()),
            card_key: if n.node_kind == "card" {
                Some(card_key.as_str())
            } else {
                None
            },
            can_referee,
            can_cook,
            is_non_frontier,
            open_upstream_deps: open_up,
            has_formal_proof,
            thread: &n.thread,
            slug: &n.slug,
            title: &n.title,
            state: &n.state_label,
            tone: badge_class(n.tone),
            status_tone: &n.status_tone,
            quiet_code: &n.quiet_code,
            header_code: &n.header_code,
            human_verified: n.human_verified,
            foot_left: &n.foot_left,
            foot_right: &n.foot_right,
            source_id: &n.source_id,
            excerpt_slug: &n.excerpt_slug,
            source_citation: &n.source_citation,
            source_pages: &n.source_pages,
            source_blob: &n.source_blob,
            cite_count: n.cite_count,
            href: &node_href,
            x: nx,
            y: ny,
            w: n.w,
            h: n.h,
            hash: &n.short_hash,
            locked: n.statement_locked,
            lock_broken: n.statement_lock_broken,
            check_modified: n.check_modified_since_referee,
            unchanged_ref_blocked: n.has_unchanged_ref_block,
            is_suspect: n.is_suspect,
            needs_proof_work: n.needs_proof_work,
            frontier_rank: n.frontier_rank,
            frontier_action: &n.frontier_action,
            raw_priority: n.raw_priority.label(),
            effective_priority: n.effective_priority.label(),
            signoff_rank: n.signoff_rank,
            direct_signoff: n.direct_signoff_count,
            inherited_signoff: n.inherited_signoff_count,
            blockers: &n.blockers,
            upstream: up,
            downstream: down,
            blast_cards: down_cards,
        };
        meta_map.insert(
            n.id.clone(),
            serde_json::to_value(&meta).unwrap_or(serde_json::Value::Null),
        );

        let id_esc = escape_html(&n.id);
        let href_esc = escape_html(&node_href);
        let title_esc = escape_html(&n.title);

        if n.node_kind == "source" {
            let sus_cls = if n.is_suspect { " is-suspect" } else { "" };
            let st_tone = n.status_tone.as_str();
            let pages_html = n
                .source_pages
                .as_deref()
                .map(|p| format!(r#"<span class="mono slot-sub">{}</span>"#, escape_html(p)))
                .unwrap_or_default();
            let chip_html = render_status_chip(st_tone, &n.quiet_code, false);
            let fl_cls = if n.foot_left_err { "t-err" } else { "t-sub" };
            let sid_attr = n.source_id.as_deref().map(escape_html).unwrap_or_default();
            nodes_html.push_str(&format!(
                r#"<div class="cb-node cb-source st-{st_tone}{sus_cls}" data-id="{id_esc}" data-role="source" data-source-id="{sid_attr}" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-src">SRC</span>{pages_html}</span>
    <span class="slot-top-right"><span class="slot-status-wrap">{chip_html}</span><a class="cb-open-link" href="{href_esc}" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a></span>
  </div>
  <div class="cb-card-title slot-title-1">{title_esc}</div>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}">{fl}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr}</span>
  </div>
</div>"#,
                w = n.w,
                h = n.h,
                fl = escape_html(&n.foot_left),
                fr = escape_html(&n.foot_right),
                fr_tone = escape_html(&n.foot_right_tone),
            ));
        } else {
            let is_ref_running = active_refs.is_some_and(|m| m.contains_key(&card_key));
            let live_det = active_details.and_then(|m| m.get(&card_key));
            let st_tone = n.status_tone.as_str();
            let active_tone = if is_ref_running { "live" } else { st_tone };
            let mut ncls = format!("cb-node cb-card st-{active_tone}");
            if n.is_external {
                ncls.push_str(" is-external");
            }
            if n.frontier_rank.is_some() {
                ncls.push_str(" is-frontier");
            }
            if n.signoff_rank.is_some() {
                ncls.push_str(" is-signoff");
            }
            if n.statement_lock_broken {
                ncls.push_str(" is-lock-broken");
            }
            if is_ref_running {
                ncls.push_str(" is-ref-running");
            }
            let card_key_esc = escape_html(&card_key);
            let kind_lbl = n.card_kind.map(card_kind_code).unwrap_or("CLAIM");
            let thread_prefix = if n.is_external {
                format!(
                    r#"<span class="mono slot-sub truncate" style="flex:0 1 auto;min-width:0">{}/</span>"#,
                    escape_html(&n.thread)
                )
            } else {
                String::new()
            };
            let frontier_pill = n
                .frontier_rank
                .map(|r| format!(r#"<span class="c-rank">#{r}</span>"#))
                .unwrap_or_default();
            let prio_pill = if n.card_kind == Some(CardKind::Claim) {
                if n.raw_priority == CardPriority::High {
                    r#"<span class="rail-prio is-high" title="High frontier priority">HIGH</span>"#
                } else if n.effective_priority == CardPriority::High && n.needs_proof_work {
                    r#"<span class="rail-prio is-high" title="Inherited high frontier priority (blocks a high-priority card)">HIGH</span>"#
                } else if n.effective_priority == CardPriority::Low {
                    r#"<span class="rail-prio is-low" title="Low frontier priority">LOW</span>"#
                } else {
                    ""
                }
            } else {
                ""
            };
            let lock_icon = if n.statement_lock_broken {
                r#"<span class="c-lock is-err" title="Statement lock broken">&#x1F513;</span>"#
            } else if n.statement_locked {
                r#"<span class="c-lock" title="Statement locked">&#x1F512;</span>"#
            } else {
                ""
            };
            let chip_html = if is_ref_running {
                let stage = live_det.map_or("REF", |d| d.stage_code.as_str());
                render_live_chip(stage)
            } else {
                render_status_chip(st_tone, &n.quiet_code, n.human_verified)
            };
            let (fl_text, fl_title, fl_cls, fr_text, fr_tone) = if is_ref_running {
                let raw_m = live_det.map_or("referee", |d| d.model_raw.as_str());
                let lbl = crate::settings::format_model_label(raw_m, show_full_slugs);
                (lbl, raw_m.to_string(), "t-sub", "0s".to_string(), "t-live")
            } else {
                (
                    n.foot_left.clone(),
                    n.foot_left.clone(),
                    if n.foot_left_err { "t-err" } else { "t-sub" },
                    n.foot_right.clone(),
                    n.foot_right_tone.as_str(),
                )
            };

            nodes_html.push_str(&format!(
                r#"<div class="{ncls}" data-id="{id_esc}" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}" data-foot-left="{s_fl}" data-foot-left-err="{s_fl_err}" data-foot-right="{s_fr}" data-foot-right-tone="{s_fr_tone}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left">{thread_prefix}<span class="c-kind">{kind_lbl}</span>{frontier_pill}{prio_pill}{lock_icon}</span>
    <span class="slot-top-right"><span class="slot-status-wrap">{chip_html}</span><a class="cb-open-link" href="{href_esc}" draggable="false" title="Open in Workbench" aria-label="Open card">&#8599;</a></span>
  </div>
  <div class="cb-card-title slot-title-2">{title_esc}</div>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}" title="{fl_title_esc}">{fl_esc}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr_esc}</span>
  </div>
</div>"#,
                w = n.w,
                h = n.h,
                s_fl = escape_html(&n.foot_left),
                s_fl_err = if n.foot_left_err { "1" } else { "0" },
                s_fr = escape_html(&n.foot_right),
                s_fr_tone = escape_html(&n.foot_right_tone),
                fl_title_esc = escape_html(&fl_title),
                fl_esc = escape_html(&fl_text),
                fr_esc = escape_html(&fr_text),
            ));
        }
    }

    let empty_refs: BTreeMap<String, String> = BTreeMap::new();
    let initial_ref_details: BTreeMap<String, serde_json::Value> = active_details
        .map(|m| {
            m.iter()
                .map(|(k, info)| {
                    (
                        k.clone(),
                        serde_json::json!({
                            "job_id": info.job_id,
                            "stage_code": info.stage_code,
                            "label": crate::settings::format_model_label(&info.model_raw, show_full_slugs),
                            "full_label": info.model_raw,
                            "started_ms": info.started_ms,
                        }),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let signoff_scope_url = if is_workspace {
        "/signoff-modal".to_string()
    } else {
        format!("/t/{slug_esc}/signoff-modal")
    };
    let source_edges_json: Vec<serde_json::Value> = layout
        .edges
        .iter()
        .filter(|e| e.is_source)
        .map(|e| {
            serde_json::json!({
                "from": e.from,
                "to": e.to,
                "severity": e.severity.css_class(),
                "isSuspect": e.is_suspect_source,
            })
        })
        .collect();
    // Collect in-scope active DEAD cards for the Board Flush Nest overlay (default hidden)
    let mut dead_ends_json: Vec<serde_json::Value> = Vec::new();
    let dead_thread_iter: Vec<(&String, &ThreadData)> = match scope {
        GraphScope::Workspace => ws.threads.iter().collect(),
        GraphScope::Thread(slug) => ws.threads.get_key_value(slug).into_iter().collect(),
    };
    for (dt_slug, dtd) in dead_thread_iter {
        for (dc_id, ddoc) in &dtd.claims {
            if ddoc.frontmatter.kind != CardKind::DeadEnd
                || ddoc.frontmatter.lifecycle != crate::model::Lifecycle::Active
            {
                continue;
            }
            let dead_id = format!("dead:{dt_slug}/{dc_id}");
            let st_opt = ws_eval.card(dt_slug, dc_id);
            let glyph_code = st_opt
                .map(|s| crate::graph::card_status_glyph(s).quiet_code)
                .unwrap_or("");
            let has_cx = glyph_code == "cx";
            let state_lbl = st_opt.map(|s| s.label.as_str()).unwrap_or("Dead end");
            let short_hash = st_opt.map(|s| s.short_hash.as_str()).unwrap_or("");
            let href = if mode.is_static_export() {
                if is_workspace {
                    format!("../t/{dt_slug}/c/{dc_id}/index.html")
                } else {
                    format!("../../../t/{dt_slug}/c/{dc_id}/index.html")
                }
            } else {
                format!("/t/{dt_slug}/c/{dc_id}")
            };
            let target_ids: Vec<String> = ddoc
                .frontmatter
                .targets
                .iter()
                .map(|raw| {
                    let (tt, tc) = crate::merkle::parse_card_ref(dt_slug, raw);
                    format!("card:{tt}/{tc}")
                })
                .filter(|nid| meta_map.contains_key(nid))
                .collect();
            let dep_ids: Vec<String> = ddoc
                .frontmatter
                .deps
                .iter()
                .map(|raw| {
                    let (dep_t, dep_c) = crate::merkle::parse_card_ref(dt_slug, raw);
                    format!("card:{dep_t}/{dep_c}")
                })
                .filter(|nid| meta_map.contains_key(nid))
                .collect();
            let revisit = ddoc
                .frontmatter
                .revisit_when
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            meta_map.insert(
                dead_id.clone(),
                serde_json::json!({
                    "kind": "dead_end",
                    "cardKind": "dead_end",
                    "cardKey": format!("{dt_slug}/{dc_id}"),
                    "canReferee": false,
                    "canCook": false,
                    "isNonFrontier": false,
                    "openUpstreamDeps": [],
                    "hasFormalProof": false,
                    "thread": dt_slug,
                    "slug": dc_id,
                    "title": ddoc.frontmatter.title,
                    "state": state_lbl,
                    "tone": "muted",
                    "statusTone": "mute",
                    "quietCode": glyph_code,
                    "headerCode": "DEAD",
                    "humanVerified": false,
                    "footLeft": "",
                    "footRight": "",
                    "href": href,
                    "hash": short_hash,
                    "locked": false,
                    "lockBroken": false,
                    "checkModified": false,
                    "unchangedRefBlocked": false,
                    "isSuspect": false,
                    "needsProofWork": false,
                    "directSignoff": 0,
                    "inheritedSignoff": 0,
                    "blockers": [],
                    "upstream": dep_ids,
                    "downstream": target_ids,
                    "blastCards": 0,
                    "revisitWhen": revisit,
                    "hasCx": has_cx,
                }),
            );
            dead_ends_json.push(serde_json::json!({
                "id": dead_id,
                "thread": dt_slug,
                "slug": dc_id,
                "title": ddoc.frontmatter.title,
                "hasCx": has_cx,
                "revisitWhen": revisit,
                "targets": target_ids,
                "deps": dep_ids,
                "href": href,
            }));
        }
    }
    let dead_end_count = dead_ends_json.len();

    let payload = serde_json::json!({
        "nodes": meta_map,
        "deadEnds": dead_ends_json,
        "sourceEdges": source_edges_json,
        "shiftX": shift_x,
        "shiftY": shift_y,
        "liveRef": live_ctx.is_some(),
        "staticExport": mode.is_static_export(),
        "hasRunnableDriver": !runnable.is_empty(),
        "hasCliDevDriver": !cli_dev_drivers.is_empty(),
        "isWorkspace": is_workspace,
        "activeThread": active_thread.slug,
        "cardAncestors": card_ancestors,
        "frontierCount": frontier_claims.len(),
        "nonFrontierCount": non_frontier_claims.len(),
        "showFullModelSlugs": show_full_slugs,
        "boardGroupSources": board_group_sources,
        "boardPreviewDefaultOpen": board_preview_default_open,
        "activeReferees": active_refs.unwrap_or(&empty_refs),
        "activeRefDetails": initial_ref_details,
        "swarmRun": live_ctx.as_ref().and_then(|ctx| ctx.swarm_snapshot),
        "csrf": if live_ctx.is_some() { csrf_token } else { "" },
        "signoffScopeUrl": signoff_scope_url,
        "cardBounds": {
            "minX": card_min_x,
            "minY": card_min_y,
            "maxX": card_max_x,
            "maxY": card_max_y,
        },
        "allBounds": {
            "minX": 72.0,
            "minY": 92.0,
            "maxX": stage_w - 72.0,
            "maxY": stage_h - 92.0,
        }
    });
    let payload_json = serde_json::to_string(&payload)
        .unwrap_or_else(|_| "{}".into())
        .replace("</", "<\\/");

    let ref_action_html = if live_ctx.is_some() {
        if !runnable.is_empty() {
            let mut ref_opts = String::new();
            let def_name = default_ref_driver.as_deref().unwrap_or("");
            for (name, cfg) in &runnable {
                let sel = if *name == def_name { " selected" } else { "" };
                let kind_lbl = match cfg {
                    DriverConfig::Cli { .. } => "CLI",
                    DriverConfig::OpenAiCompat { .. } => "API/local",
                    DriverConfig::Anthropic { .. } => "API",
                };
                ref_opts.push_str(&format!(
                    r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                    n = escape_html(name)
                ));
            }
            format!(
                r##"<div id="cb-insp-ref-wrap" class="cb-insp-ref-wrap" hidden>
          <select id="cb-insp-driver" class="cb-insp-driver" aria-label="Referee driver">{ref_opts}</select>
          <button type="button" id="cb-insp-ref-btn">Run referee</button>
          <button type="button" id="cb-insp-ref-live" class="cb-insp-live-link" hidden><span class="cb-ref-light is-on" aria-hidden="true"></span><span class="cb-insp-live-lbl">Referee running &middot; Log</span></button>
        </div>"##
            )
        } else {
            r##"<div id="cb-insp-ref-wrap" class="cb-insp-ref-wrap" hidden>
          <button type="button" id="cb-insp-copy-prompt" title="No runnable CLI or API driver configured; copy blind referee prompt">Copy referee prompt</button>
          <button type="button" id="cb-insp-ref-live" class="cb-insp-live-link" hidden><span class="cb-ref-light is-on" aria-hidden="true"></span><span class="cb-insp-live-lbl">Referee running &middot; Log</span></button>
        </div>"##
                .to_string()
        }
    } else {
        String::new()
    };

    let live_ref_legend = if live_ctx.is_some() {
        r#"<span><i class="cb-ref-light is-on cb-legend-light" aria-hidden="true"></i>Referee running</span>"#
    } else {
        ""
    };

    frontier_claims.sort_by(|(a, _), (b, _)| {
        a.frontier_rank
            .unwrap_or(usize::MAX)
            .cmp(&b.frontier_rank.unwrap_or(usize::MAX))
            .then_with(|| {
                a.effective_priority
                    .rank()
                    .cmp(&b.effective_priority.rank())
            })
            .then_with(|| a.thread.cmp(&b.thread))
            .then_with(|| a.slug.cmp(&b.slug))
    });
    non_frontier_claims.sort_by(|(a, _, _), (b, _, _)| {
        a.effective_priority
            .rank()
            .cmp(&b.effective_priority.rank())
            .then_with(|| a.thread.cmp(&b.thread))
            .then_with(|| a.slug.cmp(&b.slug))
    });

    let total_cookable = frontier_claims.len() + non_frontier_claims.len();
    let swarm_active_now = live_ctx
        .as_ref()
        .and_then(|ctx| ctx.swarm_snapshot)
        .is_some_and(|s| s.active);
    let swarm_btn = if live_ctx.is_some() && !cli_dev_drivers.is_empty() && total_cookable > 0 {
        let (btn_cls, tb_mode, idle_lbl, title_txt) = if !frontier_claims.is_empty() {
            (
                r#" class="primary""#,
                "frontier",
                format!("Cook ({})", frontier_claims.len()),
                "Cook frontier claims in parallel isolated git worktrees",
            )
        } else {
            (
                "",
                "non-frontier",
                format!("Cook ({})", non_frontier_claims.len()),
                "Cook selected non-frontier claims in isolated git worktrees (upstream deps open)",
            )
        };
        let (dis_attr, lbl) = if swarm_active_now {
            (" disabled", "Cooking…".to_string())
        } else {
            ("", idle_lbl.clone())
        };
        format!(
            r#"<button type="button" id="cb-swarm-btn"{btn_cls} data-toolbar-mode="{tb_mode}" data-idle-label="{idle}" title="{title_txt}"{dis}>{lbl}</button>"#,
            idle = escape_html(&idle_lbl),
            dis = dis_attr,
            lbl = escape_html(&lbl),
        )
    } else {
        String::new()
    };

    let insp_cook_btn_html =
        if live_ctx.is_some() && !cli_dev_drivers.is_empty() && total_cookable > 0 {
            r#"<button type="button" id="cb-insp-cook-btn" hidden>Cook card</button>"#
        } else {
            ""
        };

    let swarm_modal_html = if live_ctx.is_some()
        && !cli_dev_drivers.is_empty()
        && total_cookable > 0
    {
        let mut frontier_checklist_html = String::new();
        for (fc, has_fp) in &frontier_claims {
            let ck = format!("{}/{}", fc.thread, fc.slug);
            let fp_flag = if *has_fp { "1" } else { "0" };
            let prio_str = fc.effective_priority.label();
            let checked_attr = if fc.effective_priority == CardPriority::Low {
                ""
            } else {
                " checked"
            };
            let prio_badge = match fc.effective_priority {
                CardPriority::High => {
                    let tip = if fc.raw_priority == CardPriority::High {
                        "High frontier priority"
                    } else {
                        "Inherited high frontier priority (blocks a high-priority card)"
                    };
                    format!(r#" <span class="rail-prio is-high" title="{tip}">HIGH</span>"#)
                }
                CardPriority::Low => {
                    r#" <span class="rail-prio is-low" title="Low frontier priority (unchecked by default)">LOW</span>"#
                        .to_string()
                }
                CardPriority::Normal => String::new(),
            };
            frontier_checklist_html.push_str(&format!(
                r#"<label class="cb-swarm-check">
  <input type="checkbox" name="swarm_target" value="{ck_esc}" data-frontier="1" data-formal="{fp_flag}" data-priority="{prio_str}"{checked_attr} />
  <span class="cb-swarm-check-main">
    <span class="cb-swarm-check-title" style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap">{title}{prio_badge}</span>
    <span class="small muted"><code>{ck_esc}</code> &middot; {state_lbl}</span>
  </span>
</label>"#,
                ck_esc = escape_html(&ck),
                title = escape_html(&fc.title),
                state_lbl = escape_html(&fc.state_label),
            ));
        }
        let frontier_section_html = if !frontier_claims.is_empty() {
            format!(
                r#"<div id="cb-swarm-frontier-sec" class="cb-modal-section">
      <div class="cb-modal-sec-head">Frontier claims <span class="tabular muted">({nf})</span></div>
      <div class="cb-swarm-checklist">{frontier_checklist_html}</div>
    </div>"#,
                nf = frontier_claims.len(),
            )
        } else {
            String::new()
        };

        let mut nonfrontier_checklist_html = String::new();
        for (nfc, open_up, has_fp) in &non_frontier_claims {
            let ck = format!("{}/{}", nfc.thread, nfc.slug);
            let fp_flag = if *has_fp { "1" } else { "0" };
            let prio_str = nfc.effective_priority.label();
            let prio_badge = match nfc.effective_priority {
                CardPriority::High => {
                    let tip = if nfc.raw_priority == CardPriority::High {
                        "High frontier priority"
                    } else {
                        "Inherited high frontier priority (blocks a high-priority card)"
                    };
                    format!(r#" <span class="rail-prio is-high" title="{tip}">HIGH</span>"#)
                }
                CardPriority::Low => {
                    r#" <span class="rail-prio is-low" title="Low frontier priority">LOW</span>"#
                        .to_string()
                }
                CardPriority::Normal => String::new(),
            };
            let up_note = if open_up.is_empty() {
                String::new()
            } else {
                format!(
                    " &middot; open upstream: {}",
                    escape_html(&open_up.join(", "))
                )
            };
            nonfrontier_checklist_html.push_str(&format!(
                r#"<label class="cb-swarm-check">
  <input type="checkbox" name="swarm_target" value="{ck_esc}" data-frontier="0" data-formal="{fp_flag}" data-priority="{prio_str}" />
  <span class="cb-swarm-check-main">
    <span class="cb-swarm-check-title" style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap">{title}{prio_badge}</span>
    <span class="small muted"><code>{ck_esc}</code> &middot; {state_lbl}{up_note}</span>
  </span>
</label>"#,
                ck_esc = escape_html(&ck),
                title = escape_html(&nfc.title),
                state_lbl = escape_html(&nfc.state_label),
            ));
        }
        let nonfrontier_section_html = if !non_frontier_claims.is_empty() {
            let open_attr = if frontier_claims.is_empty() {
                " open"
            } else {
                ""
            };
            format!(
                r#"<details id="cb-swarm-nonfrontier-wrap" class="cb-modal-section cb-modal-group"{open_attr}>
      <summary class="cb-modal-sec-head"><span>Non-frontier claims &middot; upstream deps open</span><span class="tabular muted">({nnf})</span></summary>
      <div class="cb-swarm-checklist">{nonfrontier_checklist_html}</div>
    </details>"#,
                nnf = non_frontier_claims.len(),
            )
        } else {
            String::new()
        };

        let def_dev = default_dev_driver.as_deref().unwrap_or("");
        let mut dev_opts = String::new();
        for (name, _) in &cli_dev_drivers {
            let sel = if *name == def_dev { " selected" } else { "" };
            dev_opts.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} (CLI)</option>"#,
                n = escape_html(name)
            ));
        }
        let def_ref = default_ref_driver.as_deref().unwrap_or("");
        let mut ref_opts_sw = String::new();
        let mut so_opts_sw =
            String::from(r#"<option value="" selected>Disabled (primary referee only)</option>"#);
        for (name, cfg) in &runnable {
            let sel = if *name == def_ref { " selected" } else { "" };
            let kind_lbl = match cfg {
                DriverConfig::Cli { .. } => "CLI",
                DriverConfig::OpenAiCompat { .. } => "API/local",
                DriverConfig::Anthropic { .. } => "API",
            };
            ref_opts_sw.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                n = escape_html(name)
            ));
            so_opts_sw.push_str(&format!(
                r#"<option value="{n}">{n} ({kind_lbl})</option>"#,
                n = escape_html(name)
            ));
        }
        let effort_opts = |sel_eff: crate::model::EffortLevel| -> String {
            let cur = sel_eff.as_str();
            ["low", "medium", "high", "max"]
                .iter()
                .map(|e| {
                    let s = if *e == cur { " selected" } else { "" };
                    format!(r#"<option value="{e}"{s}>{e}</option>"#)
                })
                .collect()
        };
        let def_dev_eff = eff_settings
            .as_ref()
            .map(|s| s.default_dev_effort)
            .unwrap_or(crate::model::EffortLevel::High);
        let def_ref_eff = eff_settings
            .as_ref()
            .map(|s| s.default_referee_effort)
            .unwrap_or(crate::model::EffortLevel::High);
        let dev_eff_opts = effort_opts(def_dev_eff);
        let ref_eff_opts = effort_opts(def_ref_eff);
        let (init_title, init_submit) = if !frontier_claims.is_empty() {
            ("Cook the frontier", "Start cooking")
        } else {
            ("Cook non-frontier claims", "Start cooking")
        };

        format!(
            r#"<dialog id="cb-swarm-modal" class="cb-modal cb-swarm-modal" aria-labelledby="cb-swarm-modal-title">
  <div class="cb-modal-head">
    <h2 id="cb-swarm-modal-title">{init_title}</h2>
    <button type="button" id="cb-swarm-modal-close" class="cb-modal-close" aria-label="Close">&times;</button>
  </div>
  <form id="cb-swarm-form" class="cb-modal-body">
    <div class="small muted">Runs one bounded cook + blind referee pass per selected claim in isolated git worktrees. Clean passes auto-land sequentially; gaps and conflicts keep their branches intact.</div>
    <div id="cb-swarm-preflight" class="cb-swarm-preflight" hidden>
      <div class="cb-swarm-preflight-head">
        <span id="cb-swarm-preflight-status" class="cb-swarm-preflight-status">Checking environment &amp; models&hellip;</span>
        <div class="cb-swarm-preflight-acts">
          <button type="button" id="cb-swarm-commit-ws" class="btn-link small" hidden>Commit workspace changes</button>
          <button type="button" id="cb-swarm-clear-cd" class="btn-link small" hidden>Clear cooldowns</button>
          <button type="button" id="cb-swarm-recheck" class="btn-link small">Re-check</button>
        </div>
      </div>
      <div id="cb-swarm-preflight-list" class="cb-swarm-preflight-list"></div>
    </div>
    {frontier_section_html}
    {nonfrontier_section_html}
    <div id="cb-swarm-nf-warn" class="cb-swarm-nf-warn" hidden>
      <div>Open upstream dependencies: passing cards remain DEPS until upstream settles; later upstream edits mark receipts Stale (proof text stays).</div>
      <div id="cb-swarm-nf-lean-note" class="cb-swarm-nf-lean-note" hidden>Bound formal_proof check imports upstream Lean modules; upstream sorry triggers sorryAx until upstream is proved.</div>
    </div>
    <div id="cb-swarm-dep-err" class="alert error inline" hidden></div>
    <div class="cb-swarm-grid">
      <label class="settings-field">Dev driver (CLI)
        <select id="cb-swarm-dev">{dev_opts}</select>
      </label>
      <label class="settings-field">Referee driver
        <select id="cb-swarm-ref">{ref_opts_sw}</select>
      </label>
      <div class="settings-field">
        <label for="cb-swarm-dev-model">Dev model</label>
        <select id="cb-swarm-dev-model"><option value="">(driver default)</option></select>
        <input type="text" id="cb-swarm-dev-model-custom" placeholder="Exact model slug&hellip;" hidden />
        <div id="cb-swarm-dev-meta" class="cb-swarm-model-meta"></div>
      </div>
      <div class="settings-field">
        <label for="cb-swarm-ref-model">Referee model</label>
        <select id="cb-swarm-ref-model"><option value="">(driver default)</option></select>
        <input type="text" id="cb-swarm-ref-model-custom" placeholder="Exact model slug&hellip;" hidden />
        <div id="cb-swarm-ref-meta" class="cb-swarm-model-meta"></div>
      </div>
      <label class="settings-field">Dev effort
        <select id="cb-swarm-dev-eff">{dev_eff_opts}</select>
      </label>
      <label class="settings-field">Referee effort
        <select id="cb-swarm-ref-eff">{ref_eff_opts}</select>
      </label>
    </div>
    <div class="cb-swarm-grid-3">
      <label class="settings-field">Max steps per card
        <input type="number" id="cb-swarm-steps" value="3" min="1" max="12" />
      </label>
      <label class="settings-field">Step timeout (min)
        <input type="number" id="cb-swarm-timeout" value="10" min="1" max="60" />
      </label>
      <label class="settings-field">Concurrency (1&ndash;4)
        <input type="number" id="cb-swarm-conc" value="3" min="1" max="4" />
      </label>
    </div>
    <label class="settings-field">Second opinion on retries (cards with prior GAP/FAIL)
      <select id="cb-swarm-so">{so_opts_sw}</select>
    </label>
    <div id="cb-swarm-so-extra" class="cb-swarm-grid" hidden>
      <div class="settings-field">
        <label for="cb-swarm-so-model">Second-opinion model</label>
        <select id="cb-swarm-so-model"><option value="">(driver default)</option></select>
        <input type="text" id="cb-swarm-so-model-custom" placeholder="Exact model slug&hellip;" hidden />
        <div id="cb-swarm-so-meta" class="cb-swarm-model-meta"></div>
      </div>
      <label class="settings-field">Second-opinion effort
        <select id="cb-swarm-so-eff">{ref_eff_opts}</select>
      </label>
    </div>
    <label class="sync-opt small"><input type="checkbox" id="cb-swarm-autoland" checked /><span>Auto-land clean referee passes into main branch</span></label>
    <div id="cb-swarm-consent" class="cb-worker-consent" hidden>
      <label class="cb-worker-consent-label">
        <input type="checkbox" id="cb-swarm-consent-chk" />
        <span>Allow unattended worker edits &amp; shell checks in isolated git worktrees for this workspace</span>
      </label>
      <div id="cb-swarm-consent-detail" class="cb-worker-consent-detail"></div>
    </div>
    <div id="cb-swarm-err" class="alert error inline" hidden></div>
    <div class="cb-swarm-form-actions">
      <button type="button" id="cb-swarm-cancel-modal">Cancel</button>
      <button type="submit" id="cb-swarm-launch-btn" class="primary" data-launch-label="{init_submit}">{init_submit}</button>
    </div>
  </form>
</dialog>"#,
        )
    } else {
        String::new()
    };

    let footer_tabs_html = if live_ctx.is_some() {
        r#"<div id="cb-footer-tabs" class="cb-footer-tabs" role="tablist" aria-label="Bottom panel view" hidden><button type="button" id="cb-tab-preview" class="cb-footer-tab active" role="tab" aria-selected="true" data-bottom-tab="preview">Info</button><button type="button" id="cb-tab-logs" class="cb-footer-tab" role="tab" aria-selected="false" data-bottom-tab="logs"><span id="cb-tab-logs-dot" class="cb-tab-dot" aria-hidden="true"></span><span>Logs</span><span id="cb-tab-logs-count" class="cb-tab-count"></span></button></div>"#
    } else {
        ""
    };
    let swarm_bar_meta_html = if live_ctx.is_some() {
        r#"<div id="cb-swarm-bar-meta" class="cb-swarm-bar-meta" hidden>
      <div class="cb-swarm-bar-meta-left">
        <span id="cb-swarm-log-card" class="cb-swarm-bar-title"></span>
        <span id="cb-swarm-log-summary" class="cb-swarm-bar-sub"></span>
      </div>
      <div class="cb-swarm-log-actions">
        <button type="button" id="cb-swarm-land-btn" class="primary" hidden>Land branch</button>
        <button type="button" id="cb-swarm-discard-btn" hidden>Discard branch</button>
      </div>
    </div>"#
    } else {
        ""
    };
    let swarm_drawer_html = if live_ctx.is_some() {
        r#"<div id="cb-swarm-drawer" class="cb-swarm-drawer" role="tabpanel" aria-label="Cook logs" hidden>
  <div id="cb-swarm-log-pane" class="cb-swarm-log-pane">
    <div id="cb-swarm-review" class="cb-swarm-review" hidden>
      <div class="cb-swarm-review-row">
        <div class="cb-swarm-review-summary">
          <span class="cb-swarm-review-head">Review required:</span>
          <span id="cb-swarm-review-reasons" class="cb-swarm-review-text"></span>
        </div>
        <div class="cb-swarm-review-actions">
          <button type="button" id="cb-swarm-diff-toggle" class="btn-warn" hidden>Inspect diff</button>
          <button type="button" id="cb-swarm-fidelity-btn" hidden>Check fidelity</button>
          <button type="button" id="cb-swarm-rev-discard" hidden>Discard</button>
          <button type="button" id="cb-swarm-rev-land" class="primary" hidden>Land branch</button>
        </div>
      </div>
      <div id="cb-swarm-fidelity-out" class="cb-swarm-fidelity-out" hidden></div>
      <pre id="cb-swarm-review-diff" class="cb-swarm-review-diff" hidden></pre>
    </div>
    <pre id="cb-swarm-log" class="cb-swarm-log"></pre>
  </div>
  <div class="cb-swarm-workers-col">
    <div class="cb-prev-sec-lbl mono">WORKERS</div>
    <div id="cb-swarm-chips" class="cb-swarm-workers"></div>
  </div>
</div>"#
    } else {
        ""
    };

    let scope_thread_cls = if !is_workspace { " active" } else { "" };
    let scope_all_cls = if is_workspace { " active" } else { "" };
    let signoff_btn = if layout.signoff_count > 0 && !mode.is_static_export() {
        format!(
            r#"<button type="button" id="cb-signoff-btn" class="btn-warn" title="Open human sign-off queue (V)"><span class="st-dot warn" aria-hidden="true"></span><span>Sign-off ({})</span></button>"#,
            layout.signoff_count
        )
    } else {
        String::new()
    };
    let toolbar_sep = if !signoff_btn.is_empty() || !swarm_btn.is_empty() {
        r#"<div class="vsep" aria-hidden="true"></div>"#
    } else {
        ""
    };
    let src_hud_btn = if layout.source_count > 0 {
        let lbl = if layout.suspect_source_count > 0 {
            format!(
                r#"<span class="hk">S</span>ources ({} &middot; {} susp)"#,
                layout.source_count, layout.suspect_source_count
            )
        } else {
            format!(
                r#"<span class="hk">S</span>ources ({})"#,
                layout.source_count
            )
        };
        format!(
            r#"<button type="button" id="cb-sources-btn" class="cb-hud-btn" aria-pressed="false" title="Toggle Layer -1 library SRC excerpts (S, or hold Shift to peek)"><span class="hud-led" aria-hidden="true"></span><span>{lbl}</span></button>"#,
        )
    } else {
        String::new()
    };
    let dead_hud_btn = if dead_end_count > 0 {
        format!(
            r#"<button type="button" id="cb-dead-btn" class="cb-hud-btn" aria-pressed="false" title="Toggle pruned dead-end approaches (D)"><span class="hud-led" aria-hidden="true"></span><span><span class="hk">D</span>ead ends ({dead_end_count})</span></button>"#,
        )
    } else {
        String::new()
    };
    let extra_stats = {
        let mut s = String::new();
        if layout.signoff_count > 0 {
            s.push_str(&format!(" &middot; {} sign-off", layout.signoff_count));
        }
        s
    };
    let insp_signoff_btn_html = if mode.is_static_export() {
        ""
    } else {
        r#"<button type="button" id="cb-insp-signoff-btn" class="btn-warn" hidden>Review excerpts</button>"#
    };
    let preview_btn_html = if mode.is_static_export() {
        ""
    } else {
        r#"<button type="button" id="cb-preview-btn" class="cb-footer-chev" aria-expanded="false" aria-label="Toggle inline KaTeX preview (Space)" title="Toggle inline KaTeX preview (Space)"><svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 10L8 6L12 10"/></svg></button>"#
    };
    let drawer_sash_html = if mode.is_static_export() {
        ""
    } else {
        r#"<div id="cb-drawer-sash" class="cb-drawer-sash" title="Drag up to resize preview &middot; double-click to toggle"></div>"#
    };
    let preview_drawer_html = if mode.is_static_export() {
        ""
    } else {
        r#"<div id="cb-preview-drawer" class="cb-preview-drawer" hidden></div>"#
    };
    let signoff_modal_html = if mode.is_static_export() {
        ""
    } else {
        r#"<dialog id="cb-signoff-modal" class="cb-modal" aria-labelledby="cb-modal-title">
    <div class="cb-modal-head">
      <h2 id="cb-modal-title">Human sign-off</h2>
      <button type="button" id="cb-modal-close" class="cb-modal-close" aria-label="Close">&times;</button>
    </div>
    <div id="cb-modal-body" class="cb-modal-body"></div>
  </dialog>"#
    };
    let ref_log_modal_html = if live_ctx.is_some() {
        r##"<dialog id="cb-ref-log-modal" class="cb-modal cb-ref-log-modal" aria-labelledby="cb-ref-log-title">
    <div class="cb-modal-head">
      <div class="cb-ref-log-head-main">
        <h2 id="cb-ref-log-title">Referee log</h2>
        <span id="cb-ref-log-status" class="small muted"></span>
      </div>
      <div class="cb-ref-log-head-actions">
        <a id="cb-ref-log-open" class="btn ctrl-sm" href="#">Open card &rarr;</a>
        <button type="button" id="cb-ref-log-close" class="cb-modal-close" aria-label="Close">&times;</button>
      </div>
    </div>
    <pre id="cb-ref-log-pre" class="log-out cb-ref-log-pre"></pre>
  </dialog>"##
    } else {
        ""
    };

    let empty_hint = if layout.card_count == 0 {
        r#"<div class="cb-empty">No active cards in this view yet. Add a card from the Workbench or CLI (<code>autocrank new-card</code>).</div>"#
    } else {
        ""
    };
    let mut datalist_opts: String = layout
        .nodes
        .iter()
        .filter(|n| n.node_kind == "card")
        .map(|n| {
            format!(
                r#"<option value="{t} ({th}/{sl})"></option>"#,
                t = escape_html(&n.title),
                th = escape_html(&n.thread),
                sl = escape_html(&n.slug),
            )
        })
        .collect();
    for d in &dead_ends_json {
        if let (Some(t), Some(th), Some(sl)) = (
            d.get("title").and_then(|v| v.as_str()),
            d.get("thread").and_then(|v| v.as_str()),
            d.get("slug").and_then(|v| v.as_str()),
        ) {
            datalist_opts.push_str(&format!(
                r#"<option value="[DEAD] {t} ({th}/{sl})"></option>"#,
                t = escape_html(t),
                th = escape_html(th),
                sl = escape_html(sl),
            ));
        }
    }

    let body_inner = format!(
        r##"<div class="cb-shell">
  <div class="cb-toolbar">
    <div class="cb-toolbar-left">
      <div class="seg" role="group" aria-label="Board scope">
        <a href="/t/{slug_esc}/graph" class="seg-link{scope_thread_cls}">This thread</a>
        <a href="/graph" class="seg-link{scope_all_cls}">All threads ({n_threads})</a>
      </div>
      <span class="small muted tabular cb-stats">{cc} cards &middot; {ec} deps &middot; {bc} with blockers &middot; {fc} on frontier{extra_stats}</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="cb-find" class="cb-find" list="cb-card-list" placeholder="Jump to card... (/)" aria-label="Jump to card" />
      <datalist id="cb-card-list">{datalist_opts}</datalist>
      {toolbar_sep}
      {signoff_btn}
      {swarm_btn}
    </div>
  </div>
  <div id="cb-viewport" class="cb-viewport" data-show-sources="0" data-peek-sources="0" data-show-dead="0">
    {empty_hint}
    <div id="cb-stage" class="cb-stage" style="width:{stage_w:.1}px;height:{stage_h:.1}px">
      {lanes_html}
      <svg class="cb-svg" width="{stage_w:.1}" height="{stage_h:.1}" viewBox="0 0 {stage_w:.1} {stage_h:.1}" aria-hidden="true">
        <defs>
          <marker id="cb-arr-blocker" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
            <path d="M 0 1.8 L 9 5 L 0 8.2 z" class="cb-arr-blocker" />
          </marker>
          <marker id="cb-arr-clean" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
            <path d="M 0 1.8 L 9 5 L 0 8.2 z" class="cb-arr-clean" />
          </marker>
          <marker id="cb-arr-warn" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
            <path d="M 0 1.8 L 9 5 L 0 8.2 z" class="cb-arr-warn" />
          </marker>
          <marker id="cb-arr-muted" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="4.8" markerHeight="4.8" orient="auto-start-reverse">
            <path d="M 0 1.8 L 9 5 L 0 8.2 z" class="cb-arr-muted" />
          </marker>
        </defs>
        <g id="cb-static-edges" transform="translate({shift_x:.1} {shift_y:.1})">
          {edges_svg}
        </g>
        <g id="cb-stack-edges"></g>
      </svg>
      <div id="cb-src-frames" class="cb-src-frames"></div>
      <div class="cb-nodes">{nodes_html}</div>
      <div id="cb-dead-layer" class="cb-dead-layer"></div>
    </div>
    <div id="cb-dead-unattached" class="cb-dead-unattached" hidden></div>
    <div id="cb-canvas-hud" class="cb-canvas-hud" role="toolbar" aria-label="Canvas display controls">
      <button type="button" id="cb-frontier-btn" class="cb-hud-btn" aria-pressed="false" title="Highlight &amp; frame unblocked next-step frontier (F, or hold Ctrl to peek)"><span class="hud-led" aria-hidden="true"></span><span><span class="hk">F</span>rontier ({fc})</span></button>
      {src_hud_btn}
      {dead_hud_btn}
      <div class="vsep" style="height:14px" aria-hidden="true"></div>
      <div class="cb-hud-zoom" role="group" aria-label="Zoom controls">
        <button type="button" id="cb-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="cb-zoom-fit" title="Fit board to view (0)"><span id="cb-zoom-pct" class="mono">100%</span></button>
        <button type="button" id="cb-zoom-in" title="Zoom in">+</button>
      </div>
    </div>
  </div>
  <div class="cb-footer-wrap">
    {drawer_sash_html}
    <div id="cb-inspector" class="cb-inspector">
      {preview_btn_html}
      {footer_tabs_html}
      {swarm_bar_meta_html}
      <div id="cb-insp-legend" class="cb-legend small muted">
        <div class="cb-legend-items">
          <span><i class="cb-dot dot-blocker"></i>Blocker / Gap / Broken</span>
          <span><i class="cb-dot dot-clean"></i>Clean / Verified</span>
          <span><i class="cb-dot dot-warn"></i>Stale / Deps / Source</span>
          <span><i class="cb-dot dot-muted"></i>Untested</span>
          {live_ref_legend}
          <span>Dashed = cross-thread</span>
        </div>
        <div class="cb-legend-right">
          <span class="cb-legend-hint">Click card to inspect &middot; Double-click or &#8599; to open &middot; Space: preview &middot; Hold Shift: peek sources &middot; Hold Ctrl: peek frontier</span>
        </div>
      </div>
      <div id="cb-insp-detail" class="cb-insp-detail" hidden>
        <div class="cb-insp-main">
          <div class="cb-insp-row-top">
            <span id="cb-insp-badge" class="badge"></span>
            <span id="cb-insp-prio" class="rail-prio" hidden></span>
            <a id="cb-insp-title" class="cb-insp-title" href="#"></a>
          </div>
          <div class="cb-insp-row-sub">
            <code id="cb-insp-ref" class="cb-insp-ref muted"></code>
            <span id="cb-insp-counts" class="cb-insp-counts muted tabular"></span>
            <span id="cb-insp-blockers" class="cb-insp-blockers"></span>
          </div>
        </div>
        <div class="cb-insp-actions">
          {ref_action_html}
          {insp_cook_btn_html}
          {insp_signoff_btn_html}
          <a id="cb-insp-open" class="btn btn-nav" href="#">Open card &rarr;</a>
        </div>
      </div>
    </div>
    {preview_drawer_html}
    {swarm_drawer_html}
  </div>
  {signoff_modal_html}
  {ref_log_modal_html}
  {swarm_modal_html}
</div>
<script>
(function () {{
  var DATA = {payload_json};
  var vp = document.getElementById("cb-viewport");
  var stage = document.getElementById("cb-stage");
  var svgEl = stage ? stage.querySelector(".cb-svg") : null;
  var staticEdgesG = document.getElementById("cb-static-edges");
  var stackEdgesG = document.getElementById("cb-stack-edges");
  var srcFramesEl = document.getElementById("cb-src-frames");
  var nodesWrap = stage ? stage.querySelector(".cb-nodes") : null;
  var zoomPct = document.getElementById("cb-zoom-pct");
  var frontierBtn = document.getElementById("cb-frontier-btn");
  var signoffBtn = document.getElementById("cb-signoff-btn");
  var sourcesBtn = document.getElementById("cb-sources-btn");
  var deadBtn = document.getElementById("cb-dead-btn");
  var deadLayerEl = document.getElementById("cb-dead-layer");
  var deadUnattachedEl = document.getElementById("cb-dead-unattached");
  var inspLegend = document.getElementById("cb-insp-legend");
  var inspDetail = document.getElementById("cb-insp-detail");
  var inspBadge = document.getElementById("cb-insp-badge");
  var inspPrio = document.getElementById("cb-insp-prio");
  var inspTitle = document.getElementById("cb-insp-title");
  var inspRef = document.getElementById("cb-insp-ref");
  var inspCounts = document.getElementById("cb-insp-counts");
  var inspBlockers = document.getElementById("cb-insp-blockers");
  var inspOpen = document.getElementById("cb-insp-open");
  var inspRefWrap = document.getElementById("cb-insp-ref-wrap");
  var inspDriver = document.getElementById("cb-insp-driver");
  var inspRefBtn = document.getElementById("cb-insp-ref-btn");
  var inspCopyPrompt = document.getElementById("cb-insp-copy-prompt");
  var inspRefLive = document.getElementById("cb-insp-ref-live");
  var inspCookBtn = document.getElementById("cb-insp-cook-btn");
  var inspSignoffBtn = document.getElementById("cb-insp-signoff-btn");
  var previewBtn = document.getElementById("cb-preview-btn");
  var previewDrawer = document.getElementById("cb-preview-drawer");
  var drawerSash = document.getElementById("cb-drawer-sash");
  var signoffModal = document.getElementById("cb-signoff-modal");
  var modalTitle = document.getElementById("cb-modal-title");
  var modalBody = document.getElementById("cb-modal-body");
  var modalClose = document.getElementById("cb-modal-close");
  var refLogModal = document.getElementById("cb-ref-log-modal");
  var refLogTitle = document.getElementById("cb-ref-log-title");
  var refLogStatus = document.getElementById("cb-ref-log-status");
  var refLogOpen = document.getElementById("cb-ref-log-open");
  var refLogClose = document.getElementById("cb-ref-log-close");
  var refLogPre = document.getElementById("cb-ref-log-pre");
  var refLogEs = null;
  var refLogJobId = null;
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var frontierPeek = false;
  var boardReloadPending = false;
  var pinnedId = null;
  var hoveredId = null;
  var previewOpen = false;
  var previewH = 220;
  try {{
    var savedPh = parseInt(localStorage.getItem("autocrank_board_preview_h") || "", 10);
    if (!isNaN(savedPh) && savedPh >= 120 && savedPh <= 460) previewH = savedPh;
  }} catch (e) {{}}
  var previewCache = Object.create(null);
  var previewLoadedId = null;
  var runningRefs = Object.assign(Object.create(null), DATA.activeReferees || {{}});
  var runningDetails = Object.assign(Object.create(null), DATA.activeRefDetails || {{}});
  var origCardChips = Object.create(null);
  var startingKey = null;
  var pollTimer = null;
  var RESTORE_KEY = "autocrank-board-restore:" + window.location.pathname;
  var baseStageH = parseFloat(stage.style.height) || 400;

  var showDead = false;
  var openDeadSkirtCardId = null;
  var openUnattachedDead = false;

  function saveRestoreState() {{
    try {{
      sessionStorage.setItem(RESTORE_KEY, JSON.stringify({{
        pinnedId: pinnedId,
        frontierOnly: frontierOnly,
        showSources: showSources,
        showDead: showDead,
        previewOpen: previewOpen
      }}));
    }} catch (e) {{}}
  }}

  function isSwarmLogVisible() {{
    return !!(typeof swarmLogsOpen !== "undefined" && swarmLogsOpen);
  }}

  function hasBlockingOverlay() {{
    return !!(
      (signoffModal && signoffModal.open)
      || (typeof swarmModal !== "undefined" && swarmModal && swarmModal.open)
      || (refLogModal && refLogModal.open)
      || isSwarmLogVisible()
    );
  }}

  function flushPendingBoardReload() {{
    if (boardReloadPending && !hasBlockingOverlay()) {{
      boardReloadPending = false;
      saveRestoreState();
      window.location.reload();
    }}
  }}

  function scheduleOrRunBoardReload() {{
    if (!hasBlockingOverlay()) {{
      boardReloadPending = false;
      saveRestoreState();
      window.location.reload();
      return true;
    }}
    boardReloadPending = true;
    return false;
  }}

  var nodeEls = [];
  var edgeEls = [];
  var nodeById = Object.create(null);
  var cardElByKey = Object.create(null);
  var activeStackForChild = Object.create(null);
  var expandedSources = Object.create(null);
  var scrollGroupMeta = Object.create(null);
  var groupScrollTop = Object.create(null);
  var MAX_VISIBLE_EXCERPTS = 5;
  var SRC_ITEM_H = 66;
  var SRC_ITEM_GAP = 6;
  var SRC_BODY_PAD = 6;
  var SRC_BAR_H = 24;
  var SRC_FRAME_W = 232;

  function refreshNodeAndEdgeIndex() {{
    nodeEls = Array.from(stage.querySelectorAll(".cb-node"));
    edgeEls = Array.from(stage.querySelectorAll(".cb-edge")).filter(function (el) {{
      return el.style.display !== "none";
    }});
    nodeById = Object.create(null);
    nodeEls.forEach(function (el) {{
      var id = el.getAttribute("data-id");
      if (id) nodeById[id] = el;
    }});
  }}

  function bindNodeInteractions(el) {{
    if (el.getAttribute("data-cb-bound") === "1") return;
    el.setAttribute("data-cb-bound", "1");
    var id = el.getAttribute("data-id");
    el.addEventListener("mouseenter", function () {{
      if (!pinnedId) {{ hoveredId = id; renderHighlight(); }}
    }});
    el.addEventListener("mouseleave", function () {{
      if (hoveredId === id) {{
        hoveredId = null;
        if (!pinnedId) renderHighlight();
      }}
    }});
    el.addEventListener("click", function (ev) {{
      if (ev.target && ev.target.closest && ev.target.closest("[data-toggle-stack]")) return;
      ev.stopPropagation();
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-open-link")) {{
        if (ev.shiftKey && !ev.metaKey && !ev.ctrlKey) {{
          ev.preventDefault();
          var openHref = ev.target.closest("a.cb-open-link").getAttribute("href");
          if (openHref) {{
            if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
            window.location = openHref;
          }}
        }} else if (!ev.metaKey && !ev.ctrlKey && !ev.altKey && ev.button === 0) {{
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        }}
        return;
      }}
      if (ev.metaKey || ev.ctrlKey) {{
        var metaLink = el.querySelector("a.cb-open-link");
        if (metaLink && metaLink.getAttribute("href")) {{
          ev.preventDefault();
          window.open(metaLink.getAttribute("href"), "_blank", "noopener");
        }}
        return;
      }}
      if (ev.altKey) return;
      ev.preventDefault();
      closeDeadPopovers();
      if (pinnedId === id) {{
        pinnedId = null;
        hoveredId = null;
      }} else {{
        pinnedId = id;
      }}
      renderHighlight();
      if (showDead) renderDeadEnds();
      if (previewOpen) {{
        if (pinnedId) loadPreviewForNode(pinnedId);
        else renderEmptyPreview();
      }}
    }});
    el.addEventListener("dblclick", function (ev) {{
      if (ev.target && ev.target.closest && ev.target.closest("[data-toggle-stack]")) return;
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-open-link")) return;
      ev.stopPropagation();
      var a = el.querySelector("a.cb-open-link");
      if (a && a.getAttribute("href")) {{
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        window.location = a.getAttribute("href");
      }}
    }});
  }}

  // Index initial cards
  Array.from(stage.querySelectorAll(".cb-node")).forEach(function (el) {{
    bindNodeInteractions(el);
    var ck = el.getAttribute("data-card-key");
    if (ck) {{
      cardElByKey[ck] = el;
      var sw = el.querySelector(".slot-status-wrap");
      if (sw && !el.classList.contains("is-ref-running")) {{
        origCardChips[ck] = sw.innerHTML;
      }}
    }}
  }});
  refreshNodeAndEdgeIndex();

  // ---- Layer -1 Collapsible Paper Stacks ----
  function escHtml(s) {{
    return String(s || "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }}
  function chevSvg() {{
    return '<svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 3.5L10.5 8L6 12.5"/></svg>';
  }}
  function statusChipHtml(tone, code) {{
    var cls = tone === "err" ? "t-err" : (tone === "warn" ? "t-warn" : "t-mute");
    return '<span class="st-chip ' + cls + '"><span class="st-dot ' + tone + '"></span>' + (code ? '<span>' + escHtml(code) + '</span>' : '') + '</span>';
  }}

  // Collect source groups in vertical layout order
  var sourceGroups = [];
  var sourceGroupById = Object.create(null);
  var sourceNodesOrdered = Object.keys(DATA.nodes)
    .filter(function (id) {{ return DATA.nodes[id].kind === "source"; }})
    .sort(function (a, b) {{ return (DATA.nodes[a].y || 0) - (DATA.nodes[b].y || 0); }});

  sourceNodesOrdered.forEach(function (id) {{
    var info = DATA.nodes[id];
    var sid = info.sourceId || info.slug;
    var g = sourceGroupById[sid];
    if (!g) {{
      g = {{
        sid: sid,
        citation: info.sourceCitation || sid,
        blob: info.sourceBlob || "SRC",
        items: [],
        firstX: info.x || 0,
        firstY: info.y || 0
      }};
      sourceGroupById[sid] = g;
      sourceGroups.push(g);
    }}
    g.items.push(id);
  }});

  var hasAnyMultiSource = sourceGroups.some(function (g) {{ return g.items.length >= 2; }});
  if (hasAnyMultiSource) {{
    sourceGroups.forEach(function (g) {{
      if (g.items.length >= 2) {{
        var hasSuspect = g.items.some(function (id) {{ return !!DATA.nodes[id].isSuspect; }});
        expandedSources[g.sid] = !DATA.boardGroupSources || hasSuspect;
      }}
    }});
  }}

  function summarizeSourceGroup(g) {{
    var total = g.items.length;
    var ver = 0, susp = 0, todo = 0;
    var downMap = Object.create(null);
    var citeCards = Object.create(null);
    var directSignoff = 0;
    g.items.forEach(function (id) {{
      var inf = DATA.nodes[id];
      if (inf.isSuspect || inf.statusTone === "err") susp++;
      else if (inf.statusTone === "ok") ver++;
      else todo++;
      (inf.downstream || []).forEach(function (d) {{ downMap[d] = true; }});
      if (inf.statusTone !== "ok") directSignoff++;
    }});
    (DATA.sourceEdges || []).forEach(function (se) {{
      if (g.items.indexOf(se.from) !== -1) citeCards[se.to] = true;
    }});
    var tone = "ok", code = "", stateLabel = "verified", badgeTone = "success";
    if (susp > 0) {{ tone = "err"; code = susp + " SUSP"; stateLabel = susp + " suspect"; badgeTone = "error"; }}
    else if (todo > 0) {{ tone = "warn"; code = ver + "/" + total + " VER"; stateLabel = ver + "/" + total + " verified"; badgeTone = "warning"; }}
    var downList = Object.keys(downMap);
    var blastCards = downList.filter(function (id) {{ return id.indexOf("card:") === 0; }}).length;
    return {{
      total: total, ver: ver, susp: susp, todo: todo,
      tone: tone, code: code, stateLabel: stateLabel, badgeTone: badgeTone,
      downstream: downList, blastCards: blastCards,
      citeCount: Object.keys(citeCards).length,
      directSignoff: directSignoff
    }};
  }}

  function updateScrollGroupEdges(sid) {{
    var meta = scrollGroupMeta[sid];
    if (!meta || !meta.scrollEl) return;
    var sc = meta.scrollEl;
    var st = sc.scrollTop;
    groupScrollTop[sid] = st;
    if (meta.frameEl) {{
      meta.frameEl.classList.toggle("has-scroll-top", st > 2);
      meta.frameEl.classList.toggle("has-scroll-bottom", st + sc.clientHeight < sc.scrollHeight - 2);
    }}
    var minY = meta.bodyTop + 6;
    var maxY = meta.bodyBottom - 6;
    var x1 = meta.frameX + meta.frameW;
    meta.edgePaths.forEach(function (entry) {{
      var childEl = meta.childEls[entry.from];
      var itemTop = childEl ? childEl.offsetTop : (SRC_BODY_PAD + entry.idx * (SRC_ITEM_H + SRC_ITEM_GAP));
      var rawY = meta.bodyTop + itemTop - st + SRC_ITEM_H * 0.5;
      var clipped = rawY < meta.bodyTop + 2 || rawY > meta.bodyBottom - 2;
      var y1 = Math.max(minY, Math.min(maxY, rawY));
      var x2 = entry.toNode.x;
      var y2 = entry.toNode.y + entry.toNode.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      entry.path.setAttribute("d", d);
      entry.path.classList.toggle("is-clipped-edge", clipped);
    }});
  }}

  function layoutSourceStacks() {{
    if (!hasAnyMultiSource || !nodesWrap || !srcFramesEl || !stackEdgesG) return;

    // Hide static source edges once; dynamic <g id="cb-stack-edges"> renders all Layer -1 wires
    if (staticEdgesG) {{
      Array.from(staticEdgesG.querySelectorAll(".edge-source")).forEach(function (p) {{
        p.style.display = "none";
      }});
    }}
    // Reparent any excerpt nodes currently inside scroll containers back to nodesWrap before rebuilding
    Array.from(srcFramesEl.querySelectorAll(".cb-node.cb-source")).forEach(function (el) {{
      el.classList.remove("is-in-scroll");
      nodesWrap.appendChild(el);
    }});
    // Clear previous synthesized stack nodes, group frames, and stack edges
    Array.from(nodesWrap.querySelectorAll(".cb-src-stack-collapsed")).forEach(function (el) {{
      el.remove();
    }});
    srcFramesEl.innerHTML = "";
    stackEdgesG.innerHTML = "";
    activeStackForChild = Object.create(null);
    scrollGroupMeta = Object.create(null);

    var baseX = sourceGroups.length ? sourceGroups[0].firstX : 72;
    var curY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : 92;
    var geomById = Object.create(null);
    var dynEdges = [];
    var edgeSeen = Object.create(null);

    sourceGroups.forEach(function (g) {{
      var sum = summarizeSourceGroup(g);
      var hasMulti = g.items.length >= 2;
      var expanded = !hasMulti || !!expandedSources[g.sid];

      if (hasMulti && !expanded) {{
        var stackId = "stack:" + g.sid;
        var rect = {{ x: baseX, y: curY, w: 224, h: 76 }};
        geomById[stackId] = rect;

        // Hide individual excerpt nodes while folded & derive live/static-safe source href
        var stackHref = "";
        g.items.forEach(function (cid) {{
          activeStackForChild[cid] = stackId;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {{
            if (!stackHref) {{
              var ca = childEl.querySelector("a.cb-open-link");
              var rawH = ca ? (ca.getAttribute("href") || "") : "";
              if (rawH) {{
                stackHref = rawH.replace(/\/e\/[^/?]+\/index\.html$/, "/index.html").replace(/\/e\/[^/?]+(?=(\?|$))/, "");
              }}
            }}
            childEl.classList.remove("is-in-scroll");
            childEl.hidden = true;
          }}
          if (pinnedId === cid) pinnedId = stackId;
        }});
        if (!stackHref) stackHref = "/library/" + encodeURIComponent(g.sid);

        // Register stack metadata in DATA.nodes
        DATA.nodes[stackId] = {{
          kind: "stack",
          sourceId: g.sid,
          sourceCitation: g.citation,
          slug: g.sid,
          title: g.citation,
          state: sum.stateLabel,
          tone: sum.badgeTone,
          statusTone: sum.tone,
          isSuspect: sum.susp > 0,
          upstream: [],
          downstream: sum.downstream,
          blastCards: sum.blastCards,
          blockers: sum.susp > 0 ? ["Contains suspect excerpt — unfold stack to inspect."] : [],
          directSignoff: sum.directSignoff,
          inheritedSignoff: 0,
          href: stackHref,
          x: rect.x, y: rect.y, w: rect.w, h: rect.h
        }};

        var stackEl = document.createElement("div");
        stackEl.className = "cb-node cb-source cb-src-stack-collapsed st-" + sum.tone + (sum.susp > 0 ? " is-suspect" : "");
        stackEl.setAttribute("data-id", stackId);
        stackEl.setAttribute("data-role", "source");
        stackEl.setAttribute("data-source-id", g.sid);
        stackEl.style.left = rect.x.toFixed(1) + "px";
        stackEl.style.top = rect.y.toFixed(1) + "px";
        stackEl.style.width = rect.w.toFixed(1) + "px";
        stackEl.style.height = rect.h.toFixed(1) + "px";
        stackEl.innerHTML =
          '<div class="slot-top">' +
            '<span class="slot-top-left">' +
              '<button type="button" class="cb-stack-chev" data-toggle-stack="' + escHtml(g.sid) + '" title="Expand ' + sum.total + ' excerpts" aria-label="Expand excerpts">' + chevSvg() + '</button>' +
              '<span class="c-kind is-src">SRC &middot; ' + escHtml(g.blob) + '</span>' +
            '</span>' +
            '<span class="slot-top-right">' +
              '<span class="slot-status-wrap">' + statusChipHtml(sum.tone, sum.code) + '</span>' +
              '<a class="cb-open-link" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a>' +
            '</span>' +
          '</div>' +
          '<div class="cb-card-title slot-title-1" style="padding-left:19px">' + escHtml(g.citation) + '</div>' +
          '<div class="slot-foot" style="padding-left:19px">' +
            '<span class="slot-foot-left mono t-sub">' + sum.total + ' excerpts &middot; click &rsaquo;</span>' +
            '<span class="slot-foot-right mono t-sub">' + sum.citeCount + (sum.citeCount === 1 ? ' use' : ' uses') + '</span>' +
          '</div>';
        var stackLink = stackEl.querySelector("a.cb-open-link");
        if (stackLink) stackLink.setAttribute("href", stackHref);
        nodesWrap.appendChild(stackEl);
        bindNodeInteractions(stackEl);

        // Deduplicated stack edges
        (DATA.sourceEdges || []).forEach(function (se) {{
          if (g.items.indexOf(se.from) === -1) return;
          var key = stackId + "->" + se.to;
          if (edgeSeen[key]) return;
          edgeSeen[key] = true;
          var sev = sum.tone === "err" ? "edge-blocker" : (sum.tone === "warn" ? "edge-warn" : (sum.tone === "ok" ? "edge-clean" : "edge-muted"));
          dynEdges.push({{ from: stackId, to: se.to, severity: sev, isSuspect: sum.susp > 0, groupSid: null }});
        }});

        curY += rect.h + 18;
      }} else if (hasMulti) {{
        // Expanded paper group frame (scrollable above MAX_VISIBLE_EXCERPTS with live-bending edges)
        var frameTop = curY;
        var naturalBodyH = g.items.length * SRC_ITEM_H + Math.max(0, g.items.length - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var maxBodyH = MAX_VISIBLE_EXCERPTS * SRC_ITEM_H + (MAX_VISIBLE_EXCERPTS - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var isScrollable = g.items.length > MAX_VISIBLE_EXCERPTS;
        var bodyH = isScrollable ? maxBodyH : naturalBodyH;
        var frameH = SRC_BAR_H + bodyH;

        var frameEl = document.createElement("div");
        frameEl.className = "cb-src-group-frame st-" + sum.tone + (sum.susp > 0 ? " has-suspect" : "") + (isScrollable ? " is-scrollable" : "");
        frameEl.setAttribute("data-source-id", g.sid);
        frameEl.style.left = baseX.toFixed(1) + "px";
        frameEl.style.top = frameTop.toFixed(1) + "px";
        frameEl.style.width = SRC_FRAME_W.toFixed(1) + "px";
        frameEl.style.height = frameH.toFixed(1) + "px";
        frameEl.innerHTML =
          '<div class="cb-src-group-bar" data-toggle-stack="' + escHtml(g.sid) + '" title="Collapse ' + escHtml(g.citation) + '">' +
            '<span class="cb-src-group-bar-left">' +
              '<span class="cb-stack-chev is-open">' + chevSvg() + '</span>' +
              '<span class="cb-src-group-name">' + escHtml(g.citation) + '</span>' +
            '</span>' +
            statusChipHtml(sum.tone, sum.code) +
          '</div>' +
          '<div class="cb-src-group-scroll" style="height:' + bodyH.toFixed(1) + 'px"></div>';
        var scrollEl = frameEl.querySelector(".cb-src-group-scroll");
        var childEls = Object.create(null);
        var idxById = Object.create(null);
        var firstSuspectEl = null;

        g.items.forEach(function (cid, idx) {{
          idxById[cid] = idx;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {{
            childEl.hidden = false;
            childEl.classList.add("is-in-scroll");
            childEl.style.left = "";
            childEl.style.top = "";
            childEl.style.width = "";
            childEl.style.height = "";
            scrollEl.appendChild(childEl);
            childEls[cid] = childEl;
            if (!firstSuspectEl && childEl.classList.contains("is-suspect")) firstSuspectEl = childEl;
          }}
          var estY = frameTop + SRC_BAR_H + SRC_BODY_PAD + idx * (SRC_ITEM_H + SRC_ITEM_GAP);
          geomById[cid] = {{ x: baseX, y: estY, w: SRC_FRAME_W, h: SRC_ITEM_H }};
          if (DATA.nodes[cid]) {{
            DATA.nodes[cid].x = baseX;
            DATA.nodes[cid].y = estY;
            DATA.nodes[cid].w = SRC_FRAME_W;
            DATA.nodes[cid].h = SRC_ITEM_H;
          }}
        }});

        srcFramesEl.appendChild(frameEl);
        if (typeof groupScrollTop[g.sid] === "number") {{
          scrollEl.scrollTop = groupScrollTop[g.sid];
        }} else if (firstSuspectEl && isScrollable) {{
          scrollEl.scrollTop = Math.max(0, firstSuspectEl.offsetTop - SRC_BODY_PAD);
        }}

        var meta = {{
          sid: g.sid,
          frameEl: frameEl,
          scrollEl: scrollEl,
          frameX: baseX,
          frameY: frameTop,
          frameW: SRC_FRAME_W,
          frameH: frameH,
          bodyTop: frameTop + SRC_BAR_H,
          bodyBottom: frameTop + frameH,
          childEls: childEls,
          idxById: idxById,
          edgePaths: []
        }};
        scrollGroupMeta[g.sid] = meta;

        var scrollRaf = 0;
        scrollEl.addEventListener("scroll", function () {{
          if (scrollRaf) return;
          scrollRaf = window.requestAnimationFrame(function () {{
            scrollRaf = 0;
            updateScrollGroupEdges(g.sid);
          }});
        }}, {{ passive: true }});

        if (pinnedId === "stack:" + g.sid) pinnedId = g.items[0] || null;

        (DATA.sourceEdges || []).forEach(function (se) {{
          if (g.items.indexOf(se.from) === -1) return;
          dynEdges.push({{
            from: se.from,
            to: se.to,
            severity: se.severity,
            isSuspect: se.isSuspect,
            groupSid: g.sid
          }});
        }});
        curY = frameTop + frameH + 14;
      }} else {{
        // Single-excerpt source renders directly as a slip
        var cid = g.items[0];
        var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
        var rect = {{ x: baseX, y: curY, w: 224, h: 68 }};
        geomById[cid] = rect;
        if (childEl) {{
          childEl.classList.remove("is-in-scroll");
          childEl.hidden = false;
          childEl.style.left = rect.x.toFixed(1) + "px";
          childEl.style.top = rect.y.toFixed(1) + "px";
          childEl.style.width = rect.w.toFixed(1) + "px";
          childEl.style.height = rect.h.toFixed(1) + "px";
        }}
        if (DATA.nodes[cid]) {{
          DATA.nodes[cid].x = rect.x;
          DATA.nodes[cid].y = rect.y;
          DATA.nodes[cid].w = rect.w;
          DATA.nodes[cid].h = rect.h;
        }}
        (DATA.sourceEdges || []).forEach(function (se) {{
          if (se.from === cid) dynEdges.push({{ from: se.from, to: se.to, severity: se.severity, isSuspect: se.isSuspect, groupSid: null }});
        }});
        curY += rect.h + 14;
      }}
    }});

    // Render live SVG Bézier curves in stage coordinates
    var svgNS = "http://www.w3.org/2000/svg";
    dynEdges.forEach(function (se) {{
      var a = geomById[se.from];
      var b = DATA.nodes[se.to];
      if (!a || !b) return;
      var x1 = a.x + a.w, y1 = a.y + a.h * 0.5;
      var x2 = b.x, y2 = b.y + b.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      var p = document.createElementNS(svgNS, "path");
      var cls = "cb-edge " + se.severity + " edge-source" + (se.isSuspect ? " edge-suspect-source" : "");
      var marker = se.severity === "edge-blocker" ? "url(#cb-arr-blocker)"
                 : (se.severity === "edge-clean" ? "url(#cb-arr-clean)"
                 : (se.severity === "edge-warn" ? "url(#cb-arr-warn)" : "url(#cb-arr-muted)"));
      p.setAttribute("class", cls);
      p.setAttribute("data-from", se.from);
      p.setAttribute("data-to", se.to);
      p.setAttribute("d", d);
      p.setAttribute("marker-end", marker);
      stackEdgesG.appendChild(p);
      if (se.groupSid && scrollGroupMeta[se.groupSid]) {{
        var gm = scrollGroupMeta[se.groupSid];
        gm.edgePaths.push({{ path: p, from: se.from, toNode: b, idx: gm.idxById[se.from] || 0 }});
      }}
    }});

    // Sync initial curved edge endpoints & top/bottom scroll shadow indicators
    Object.keys(scrollGroupMeta).forEach(function (sid) {{
      updateScrollGroupEdges(sid);
    }});

    // Expand stage height if unfolded stacks exceed base height and sync live allBounds
    var nextH = Math.max(baseStageH, curY + 96);
    stage.style.height = nextH.toFixed(1) + "px";
    if (svgEl) {{
      var sw = parseFloat(svgEl.getAttribute("width")) || 800;
      svgEl.setAttribute("height", nextH.toFixed(1));
      svgEl.setAttribute("viewBox", "0 0 " + sw.toFixed(1) + " " + nextH.toFixed(1));
    }}
    if (DATA.allBounds && DATA.cardBounds) {{
      var minSrcY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : DATA.cardBounds.minY;
      DATA.allBounds.minY = Math.min(DATA.cardBounds.minY, minSrcY);
      DATA.allBounds.maxY = Math.max(DATA.cardBounds.maxY, curY + 24);
    }}

    // Bind stack toggle buttons
    stage.querySelectorAll("[data-toggle-stack]").forEach(function (btn) {{
      if (btn.getAttribute("data-stack-bound") === "1") return;
      btn.setAttribute("data-stack-bound", "1");
      btn.addEventListener("click", function (ev) {{
        ev.stopPropagation();
        ev.preventDefault();
        var sid = btn.getAttribute("data-toggle-stack");
        if (!sid) return;
        expandedSources[sid] = !expandedSources[sid];
        layoutSourceStacks();
        renderHighlight();
      }});
    }});

    refreshNodeAndEdgeIndex();
  }}

  if (hasAnyMultiSource) {{
    layoutSourceStacks();
  }}

  // ---- Inline Expandable KaTeX Preview Drawer ----
  function previewUrlForNode(id, info) {{
    if (!info) return null;
    var libTq = DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : "";
    if (info.kind === "card" || info.kind === "dead_end") {{
      return "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/preview-drawer";
    }}
    if (info.kind === "source" && info.sourceId && info.excerptSlug) {{
      return "/library/" + encodeURIComponent(info.sourceId) + "/e/" + encodeURIComponent(info.excerptSlug) + "/preview-drawer" + libTq;
    }}
    if ((info.kind === "source" || info.kind === "stack") && (info.sourceId || info.slug)) {{
      return "/library/" + encodeURIComponent(info.sourceId || info.slug) + "/preview-drawer" + libTq;
    }}
    return null;
  }}

  function renderEmptyPreview() {{
    if (!previewDrawer) return;
    previewLoadedId = null;
    previewDrawer.innerHTML =
      '<div class="cb-preview-math-col small muted">Select a card, paper stack, or excerpt to preview its statement and proof here.</div>' +
      '<div class="cb-preview-ctx-col"><div class="cb-prev-sec-lbl mono">ATTENTION &amp; CONTEXT</div><div class="small muted">No node selected.</div></div>';
  }}

  var footerTabsEl = document.getElementById("cb-footer-tabs");
  var tabPreviewBtn = document.getElementById("cb-tab-preview");
  var tabLogsBtn = document.getElementById("cb-tab-logs");
  var tabLogsDot = document.getElementById("cb-tab-logs-dot");
  var tabLogsCount = document.getElementById("cb-tab-logs-count");
  var swarmBarMeta = document.getElementById("cb-swarm-bar-meta");
  var bottomTab = "preview";

  function syncBottomDrawer() {{
    var hasLogs = !!(typeof swarmRun !== "undefined" && swarmRun && swarmRun.cards && swarmRun.cards.length);
    if (!hasLogs && bottomTab === "logs") bottomTab = "preview";
    var showLogs = !!(previewOpen && bottomTab === "logs" && hasLogs && typeof swarmDrawer !== "undefined" && swarmDrawer);
    var showPrev = !!(previewOpen && !showLogs);
    if (previewDrawer) {{
      previewDrawer.hidden = !showPrev;
      previewDrawer.classList.toggle("is-open", showPrev);
      if (showPrev) previewDrawer.style.height = previewH + "px";
    }}
    if (typeof swarmDrawer !== "undefined" && swarmDrawer) {{
      swarmDrawer.hidden = !showLogs;
      swarmDrawer.classList.toggle("is-open", showLogs);
      if (showLogs) swarmDrawer.style.height = previewH + "px";
    }}
    if (swarmBarMeta) swarmBarMeta.hidden = !showLogs;
    if (inspLegend && inspDetail) {{
      if (showLogs) {{
        inspLegend.hidden = true;
        inspDetail.hidden = true;
      }} else {{
        var hasFocus = !!(pinnedId || hoveredId) && !!DATA.nodes[pinnedId || hoveredId];
        inspLegend.hidden = hasFocus;
        inspDetail.hidden = !hasFocus;
      }}
    }}
    if (previewBtn) {{
      previewBtn.setAttribute("aria-expanded", previewOpen ? "true" : "false");
      previewBtn.classList.toggle("is-on", previewOpen);
    }}
    if (footerTabsEl) footerTabsEl.hidden = !hasLogs;
    if (tabLogsCount) tabLogsCount.textContent = hasLogs ? String(swarmRun.cards.length) : "";
    if (tabLogsDot && hasLogs) {{
      var tInfo = typeof window.autocrankClassifySwarm === "function" ? window.autocrankClassifySwarm(swarmRun) : null;
      tabLogsDot.className = "cb-tab-dot tone-" + (tInfo ? tInfo.tone : "live");
    }}
    if (tabPreviewBtn) {{
      var pAct = bottomTab !== "logs";
      tabPreviewBtn.classList.toggle("active", pAct);
      tabPreviewBtn.setAttribute("aria-selected", pAct ? "true" : "false");
    }}
    if (tabLogsBtn) {{
      var lAct = bottomTab === "logs";
      tabLogsBtn.classList.toggle("active", lAct);
      tabLogsBtn.setAttribute("aria-selected", lAct ? "true" : "false");
    }}
    if (typeof swarmLogsOpen !== "undefined") swarmLogsOpen = showLogs;
    if (!showLogs && typeof closeSwarmStream === "function") {{
      closeSwarmStream();
    }}
    if (typeof window.autocrankSyncSwarmIndicator === "function" && typeof swarmRun !== "undefined") {{
      window.autocrankSyncSwarmIndicator(swarmRun);
    }}
  }}

  function setPreviewOpen(open) {{
    if (!previewDrawer || !previewBtn) return;
    previewOpen = !!open;
    if (previewOpen && bottomTab === "preview") {{
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
    }}
    syncBottomDrawer();
    if (previewOpen && bottomTab === "logs" && typeof swarmRun !== "undefined" && swarmRun && swarmRun.cards && swarmRun.cards.length) {{
      var pick = pickDefaultSwarmCard(swarmRun);
      if (pick) openSwarmLog(pick);
      renderSwarmState(swarmRun);
    }}
    if (!previewOpen) flushPendingBoardReload();
  }}

  if (tabPreviewBtn) {{
    tabPreviewBtn.addEventListener("click", function () {{
      bottomTab = "preview";
      setPreviewOpen(true);
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
      flushPendingBoardReload();
    }});
  }}
  if (tabLogsBtn) {{
    tabLogsBtn.addEventListener("click", function () {{
      setSwarmLogsOpen(true);
      if (typeof swarmRun !== "undefined" && swarmRun) renderSwarmState(swarmRun);
    }});
  }}

  function loadPreviewForNode(id) {{
    if (!previewDrawer || !id || !DATA.nodes[id]) return;
    var url = previewUrlForNode(id, DATA.nodes[id]);
    if (!url) return;
    if (previewLoadedId === id && previewCache[id]) return;
    if (previewCache[id]) {{
      previewLoadedId = id;
      previewDrawer.innerHTML = previewCache[id];
      if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      return;
    }}
    previewLoadedId = id;
    previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Loading preview&hellip;</div><div class="cb-preview-ctx-col"></div>';
    fetch(url, {{ cache: "no-store" }})
      .then(function (r) {{ if (!r.ok) throw new Error("HTTP " + r.status); return r.text(); }})
      .then(function (html) {{
        previewCache[id] = html;
        if (previewLoadedId !== id || !previewOpen) return;
        previewDrawer.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      }})
      .catch(function () {{
        if (previewLoadedId !== id) return;
        previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Preview unavailable.</div><div class="cb-preview-ctx-col"></div>';
      }});
  }}

  if (previewBtn) {{
    previewBtn.addEventListener("click", function () {{
      setPreviewOpen(!previewOpen);
    }});
  }}

  if (previewDrawer) {{
    previewDrawer.addEventListener("click", function (ev) {{
      var jump = ev.target && ev.target.closest ? ev.target.closest("[data-cb-jump]") : null;
      if (!jump) return;
      ev.preventDefault();
      var targetId = jump.getAttribute("data-cb-jump");
      if (targetId) focusNode(targetId);
    }});
  }}

  if (drawerSash && previewDrawer) {{
    var dDrag = false, dStartY = 0, dStartH = 0;
    function activeBottomPane() {{
      if (bottomTab === "logs" && typeof swarmDrawer !== "undefined" && swarmDrawer && !swarmDrawer.hidden) return swarmDrawer;
      return previewDrawer;
    }}
    drawerSash.addEventListener("mousedown", function (ev) {{
      if (ev.button !== 0) return;
      ev.preventDefault();
      dDrag = true;
      dStartY = ev.clientY;
      var pane = activeBottomPane();
      dStartH = previewOpen ? pane.getBoundingClientRect().height : 0;
      drawerSash.classList.add("is-active");
      document.body.style.cursor = "row-resize";
      document.body.style.userSelect = "none";
      if (!previewOpen) {{
        setPreviewOpen(true);
      }}
    }});
    window.addEventListener("mousemove", function (ev) {{
      if (!dDrag) return;
      var maxH = Math.max(180, Math.min(620, window.innerHeight - 200));
      var nextH = Math.max(60, Math.min(maxH, dStartH + (dStartY - ev.clientY)));
      previewH = Math.round(nextH);
      previewDrawer.style.height = previewH + "px";
      if (typeof swarmDrawer !== "undefined" && swarmDrawer) swarmDrawer.style.height = previewH + "px";
    }});
    window.addEventListener("mouseup", function () {{
      if (!dDrag) return;
      dDrag = false;
      drawerSash.classList.remove("is-active");
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      if (previewH < 90) {{
        previewH = 220;
        setPreviewOpen(false);
      }} else {{
        previewH = Math.max(120, previewH);
        previewDrawer.style.height = previewH + "px";
        if (typeof swarmDrawer !== "undefined" && swarmDrawer) swarmDrawer.style.height = previewH + "px";
        setPreviewOpen(true);
        try {{ localStorage.setItem("autocrank_board_preview_h", String(previewH)); }} catch (e) {{}}
      }}
    }});
    drawerSash.addEventListener("dblclick", function () {{
      setPreviewOpen(!previewOpen);
    }});
  }}

  function syncInspActions(info) {{
    var totalSignoff = info ? ((info.directSignoff || 0) + (info.inheritedSignoff || 0)) : 0;
    var hasSignoff = !!(!DATA.staticExport && info && info.kind === "card" && (totalSignoff > 0 || info.signoffRank));
    var signoffPrimary = !!(hasSignoff && !info.needsProofWork);

    if (inspSignoffBtn) {{
      if (hasSignoff) {{
        inspSignoffBtn.hidden = false;
        if (totalSignoff > 0) {{
          inspSignoffBtn.textContent = "Review excerpts (" + totalSignoff + ")";
        }} else {{
          inspSignoffBtn.textContent = "Review sign-off";
        }}
      }} else {{
        inspSignoffBtn.hidden = true;
      }}
    }}

    var swCard = null;
    if (info && info.cardKey && typeof swarmRun !== "undefined" && swarmRun && swarmRun.cards) {{
      for (var si = 0; si < swarmRun.cards.length; si++) {{
        if (swarmRun.cards[si].key === info.cardKey && isSwarmPhaseActive(swarmRun.cards[si].phase)) {{
          swCard = swarmRun.cards[si];
          break;
        }}
      }}
    }}
    var jid = (info && info.cardKey) ? runningRefs[info.cardKey] : null;
    if (inspCookBtn) {{
      var showCook = !!(DATA.liveRef && DATA.hasCliDevDriver && info && info.canCook && info.cardKey && !swCard && !jid);
      inspCookBtn.hidden = !showCook;
      if (showCook) {{
        var waveBusy = !!(typeof swarmRun !== "undefined" && swarmRun && swarmRun.active);
        inspCookBtn.disabled = waveBusy;
        if (waveBusy) {{
          inspCookBtn.setAttribute("title", "A cook run is already active.");
        }} else if (info.isNonFrontier) {{
          inspCookBtn.setAttribute("title", "Upstream dependencies are open; card remains DEPS until upstream settles.");
        }} else {{
          inspCookBtn.setAttribute("title", "Run bounded cook + blind referee pass in an isolated git worktree.");
        }}
      }} else {{
        inspCookBtn.disabled = false;
        inspCookBtn.removeAttribute("title");
      }}
    }}

    if (!inspRefWrap || !DATA.liveRef) return;
    if (!info || !info.canReferee || !info.cardKey || (signoffPrimary && !jid && !swCard)) {{
      inspRefWrap.hidden = true;
      return;
    }}
    inspRefWrap.hidden = false;
    var liveLbl = inspRefLive ? inspRefLive.querySelector(".cb-insp-live-lbl") : null;
    if (swCard) {{
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {{
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("data-swarm-key", swCard.key);
        inspRefLive.removeAttribute("data-job-id");
        if (liveLbl) liveLbl.textContent = "Cooking · Log";
      }}
    }} else if (jid) {{
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {{
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("data-job-id", jid);
        inspRefLive.removeAttribute("data-swarm-key");
        if (liveLbl) liveLbl.textContent = "Referee running · Log";
      }}
    }} else {{
      if (inspDriver) inspDriver.hidden = false;
      if (inspRefBtn) {{
        inspRefBtn.hidden = false;
        var busy = startingKey === info.cardKey;
        inspRefBtn.disabled = busy;
        if (busy) {{
          inspRefBtn.textContent = "Starting…";
          inspRefBtn.removeAttribute("title");
        }} else if (info.unchangedRefBlocked) {{
          inspRefBtn.textContent = "Re-run referee";
          inspRefBtn.setAttribute("title", "Current revision already has a referee gap, abstain, or fail — expand ## Proof, split a helper lemma, pin a verified #excerpt, or sign off before re-running");
        }} else {{
          inspRefBtn.textContent = "Run referee";
          inspRefBtn.removeAttribute("title");
        }}
      }}
      if (inspCopyPrompt) inspCopyPrompt.hidden = false;
      if (inspRefLive) {{
        inspRefLive.hidden = true;
        inspRefLive.removeAttribute("data-job-id");
        inspRefLive.removeAttribute("data-swarm-key");
      }}
    }}
  }}

  function fmtLiveElapsed(ms) {{
    var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    return s < 60 ? (s + "s") : (Math.floor(s / 60) + "m " + (s % 60) + "s");
  }}
  function makeLiveChipHtml(stageCode) {{
    return '<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage">' + stageCode + '</span></span>';
  }}

  function syncRefLights() {{
    var swarmByKey = Object.create(null);
    if (swarmRun && swarmRun.cards) {{
      swarmRun.cards.forEach(function (c) {{
        if (isSwarmPhaseActive(c.phase)) swarmByKey[c.key] = c;
      }});
    }}
    Object.keys(cardElByKey).forEach(function (ck) {{
      var el = cardElByKey[ck];
      var swCard = swarmByKey[ck];
      var refJid = runningRefs[ck];
      var det = runningDetails[ck];
      var sw = el.querySelector(".slot-status-wrap");
      var fl = el.querySelector(".slot-foot-left");
      var fr = el.querySelector(".slot-foot-right");
      var staticTone = el.getAttribute("data-static-tone") || "st-mute";

      if (swCard) {{
        var stage = swCard.phase === "developing"
          ? ("COOK " + (swCard.step || 1) + "/" + (swCard.max_steps || 1))
          : (swCard.phase === "falsifying"
              ? "FALS"
              : (swCard.phase === "checking" ? "CHK" : (swCard.phase === "refereeing" ? "REF" : (swCard.phase === "landing" ? "LAND" : "QUEUE"))));
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running", "is-swarm-active");
        if (sw) sw.innerHTML = makeLiveChipHtml(stage);
        if (fl) {{
          fl.textContent = (swarmRun && swarmRun.dev_driver) ? swarmRun.dev_driver : "cook";
          fl.className = "slot-foot-left mono t-sub";
        }}
        if (fr) {{
          fr.textContent = swCard.phase === "queued" ? "queued" : "live";
          fr.className = "slot-foot-right mono t-live";
        }}
      }} else if (refJid) {{
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute", "is-swarm-active");
        el.classList.add("st-live", "is-ref-running");
        if (sw) sw.innerHTML = makeLiveChipHtml((det && det.stage_code) || "REF");
        if (fl) {{
          fl.textContent = (det && det.label) || "referee";
          fl.title = (det && (det.full_label || det.label)) || "";
          fl.className = "slot-foot-left mono t-sub";
        }}
        if (fr) {{
          fr.textContent = (det && det.started_ms) ? fmtLiveElapsed(det.started_ms) : "live";
          fr.className = "slot-foot-right mono t-live";
        }}
      }} else {{
        el.classList.remove("st-live", "is-ref-running", "is-swarm-active");
        el.classList.add(staticTone);
        if (sw && origCardChips[ck]) sw.innerHTML = origCardChips[ck];
        if (fl) {{
          fl.textContent = el.getAttribute("data-foot-left") || "";
          fl.className = "slot-foot-left mono " + (el.getAttribute("data-foot-left-err") === "1" ? "t-err" : "t-sub");
        }}
        if (fr) {{
          fr.textContent = el.getAttribute("data-foot-right") || "";
          fr.className = "slot-foot-right mono " + (el.getAttribute("data-foot-right-tone") || "t-sub");
        }}
      }}
    }});
    var activeId = pinnedId || hoveredId;
    syncInspActions(activeId ? DATA.nodes[activeId] : null);
  }}

  setInterval(function () {{
    if (Object.keys(runningRefs).length > 0) syncRefLights();
  }}, 1000);

  function scheduleRefPoll() {{
    if (!DATA.liveRef) return;
    if (pollTimer) {{ clearTimeout(pollTimer); pollTimer = null; }}
    var anyActive = Object.keys(runningRefs).length > 0;
    pollTimer = setTimeout(pollRefStatus, anyActive ? 2500 : 5000);
  }}

  function pollRefStatus() {{
    if (!DATA.liveRef) return;
    if (document.hidden) {{ scheduleRefPoll(); return; }}
    fetch("/api/referee-status", {{ headers: {{ "Accept": "application/json" }}, cache: "no-store" }})
      .then(function (r) {{ return r.ok ? r.json() : null; }})
      .then(function (data) {{
        if (!data || !data.running) return;
        var next = data.running;
        var finishedAny = false;
        Object.keys(runningRefs).forEach(function (ck) {{
          if (!next[ck]) finishedAny = true;
        }});
        runningRefs = Object.assign(Object.create(null), next);
        runningDetails = Object.assign(Object.create(null), data.details || {{}});
        if (finishedAny) {{
          if (scheduleOrRunBoardReload()) return;
        }}
        syncRefLights();
      }})
      .catch(function () {{}})
      .finally(scheduleRefPoll);
  }}

  function applyTransform() {{
    stage.style.transform = "translate(" + tx.toFixed(1) + "px," + ty.toFixed(1) + "px) scale(" + scale.toFixed(4) + ")";
    if (zoomPct) zoomPct.textContent = Math.round(scale * 100) + "%";
  }}

  function fitBounds(b, maxScale) {{
    var r = vp.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var bw = Math.max(260, b.maxX - b.minX);
    var bh = Math.max(180, b.maxY - b.minY);
    var pad = 42;
    scale = Math.min(maxScale || 1.15, Math.max(0.12, Math.min((r.width - pad * 2) / bw, (r.height - pad * 2) / bh)));
    tx = (r.width - bw * scale) * 0.5 - b.minX * scale;
    ty = (r.height - bh * scale) * 0.5 - b.minY * scale;
    applyTransform();
  }}

  function fitBoard() {{
    var b = showSources ? DATA.allBounds : DATA.cardBounds;
    fitBounds(b, 1.15);
  }}

  // ---- Dead Ends Flush Nest Layer ----
  function clearDeadPeerHighlights() {{
    nodeEls.forEach(function (el) {{
      el.classList.remove("is-dead-peer");
    }});
  }}

  function highlightDeadPeers(deadItem) {{
    clearDeadPeerHighlights();
    if (!deadItem) return;
    var peers = (deadItem.targets || []).concat(deadItem.deps || []);
    peers.forEach(function (cid) {{
      if (nodeById[cid]) nodeById[cid].classList.add("is-dead-peer");
    }});
  }}

  function selectDeadEnd(deadId) {{
    if (!deadId || !DATA.nodes[deadId]) return;
    pinnedId = deadId;
    hoveredId = null;
    frontierOnly = false;
    if (frontierBtn) {{
      frontierBtn.setAttribute("aria-pressed", "false");
      frontierBtn.classList.remove("is-on");
    }}
    renderHighlight();
    if (!DATA.staticExport && previewDrawer) {{
      if (!previewOpen) setPreviewOpen(true);
      else loadPreviewForNode(deadId);
    }}
    renderDeadEnds();
  }}

  function closeDeadPopovers() {{
    if (!openDeadSkirtCardId && !openUnattachedDead) return false;
    openDeadSkirtCardId = null;
    openUnattachedDead = false;
    clearDeadPeerHighlights();
    renderDeadEnds();
    return true;
  }}

  function renderDeadEnds() {{
    if (!deadLayerEl) return;
    var list = DATA.deadEnds || [];
    vp.setAttribute("data-show-dead", showDead ? "1" : "0");
    if (deadBtn) {{
      deadBtn.setAttribute("aria-pressed", showDead ? "true" : "false");
      deadBtn.classList.toggle("is-on", showDead);
    }}
    if (!showDead || !list.length) {{
      deadLayerEl.innerHTML = "";
      if (deadUnattachedEl) {{
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      }}
      clearDeadPeerHighlights();
      return;
    }}

    // Group dead ends under attached live cards (targets as ×, deps as ↘; deduplicated per card)
    var byCard = Object.create(null);
    var unattached = [];
    list.forEach(function (d) {{
      var attachedAny = false;
      var seenForThis = Object.create(null);
      (d.targets || []).forEach(function (cid) {{
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({{ dead: d, role: "×", roleLabel: "Failed attack targeting this card" }});
      }});
      (d.deps || []).forEach(function (cid) {{
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        if (seenForThis[cid]) return;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({{ dead: d, role: "↘", roleLabel: "Failed branch depending on this card" }});
      }});
      if (!attachedAny) {{
        unattached.push(d);
      }}
    }});

    deadLayerEl.innerHTML = "";
    Object.keys(byCard).forEach(function (cid) {{
      var host = DATA.nodes[cid];
      if (!host) return;
      var entries = byCard[cid];
      var isOpen = openDeadSkirtCardId === cid;
      var anyCx = entries.some(function (e) {{ return !!e.dead.hasCx; }});
      var hasActiveDead = entries.some(function (e) {{ return e.dead.id === pinnedId; }});

      var skirt = document.createElement("div");
      skirt.className = "cb-dead-skirt" + (isOpen ? " is-open" : "") + (hasActiveDead ? " is-active" : "");
      skirt.setAttribute("data-host-id", cid);
      skirt.style.left = host.x.toFixed(1) + "px";
      skirt.style.top = (host.y + host.h - 1).toFixed(1) + "px";
      skirt.style.width = host.w.toFixed(1) + "px";

      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "cb-dead-skirt-btn";
      btn.setAttribute("aria-expanded", isOpen ? "true" : "false");

      var leftSpan = document.createElement("span");
      leftSpan.className = "cb-dead-skirt-left";
      var tag = document.createElement("span");
      tag.className = "c-kind is-dead";
      tag.textContent = "DEAD";
      var cnt = document.createElement("span");
      cnt.className = "mono t-sub";
      cnt.textContent = "· " + entries.length + " pruned";
      leftSpan.appendChild(tag);
      leftSpan.appendChild(cnt);
      if (anyCx) {{
        var cx = document.createElement("span");
        cx.className = "mono t-mute dead-cx-tag";
        cx.textContent = "cx";
        leftSpan.appendChild(cx);
      }}
      var chev = document.createElement("span");
      chev.className = "cb-dead-skirt-chev";
      chev.textContent = isOpen ? "▾" : "▸";
      btn.appendChild(leftSpan);
      btn.appendChild(chev);

      btn.addEventListener("click", function (ev) {{
        ev.stopPropagation();
        openUnattachedDead = false;
        openDeadSkirtCardId = isOpen ? null : cid;
        clearDeadPeerHighlights();
        renderDeadEnds();
      }});
      skirt.appendChild(btn);

      if (isOpen) {{
        var pop = document.createElement("div");
        pop.className = "cb-dead-pop";
        entries.forEach(function (item) {{
          var row = document.createElement("button");
          row.type = "button";
          row.className = "cb-dead-row" + (pinnedId === item.dead.id ? " is-selected" : "");
          row.title = item.dead.title + " — " + item.roleLabel;
          var rGlyph = document.createElement("span");
          rGlyph.className = "mono t-mute cb-dead-row-glyph";
          rGlyph.textContent = item.role;
          var rTitle = document.createElement("span");
          rTitle.className = "cb-dead-row-title";
          rTitle.textContent = item.dead.title;
          row.appendChild(rGlyph);
          row.appendChild(rTitle);
          if (item.dead.hasCx) {{
            var rCx = document.createElement("span");
            rCx.className = "mono t-mute dead-cx-tag";
            rCx.textContent = "cx";
            row.appendChild(rCx);
          }}
          row.addEventListener("mouseenter", function () {{ highlightDeadPeers(item.dead); }});
          row.addEventListener("mouseleave", function () {{ clearDeadPeerHighlights(); }});
          row.addEventListener("click", function (ev) {{
            ev.stopPropagation();
            selectDeadEnd(item.dead.id);
          }});
          pop.appendChild(row);
        }});
        skirt.appendChild(pop);
      }}

      deadLayerEl.appendChild(skirt);
    }});

    if (deadUnattachedEl) {{
      if (!unattached.length) {{
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      }} else {{
        deadUnattachedEl.hidden = false;
        deadUnattachedEl.innerHTML = "";
        if (openUnattachedDead) {{
          var uPop = document.createElement("div");
          uPop.className = "cb-dead-unattached-pop";
          unattached.forEach(function (d) {{
            var row = document.createElement("button");
            row.type = "button";
            row.className = "cb-dead-row" + (pinnedId === d.id ? " is-selected" : "");
            row.title = d.title;
            var rGlyph = document.createElement("span");
            rGlyph.className = "mono t-mute cb-dead-row-glyph";
            rGlyph.textContent = "×";
            var rTitle = document.createElement("span");
            rTitle.className = "cb-dead-row-title";
            rTitle.textContent = d.title;
            row.appendChild(rGlyph);
            row.appendChild(rTitle);
            if (d.hasCx) {{
              var rCx = document.createElement("span");
              rCx.className = "mono t-mute dead-cx-tag";
              rCx.textContent = "cx";
              row.appendChild(rCx);
            }}
            row.addEventListener("click", function (ev) {{
              ev.stopPropagation();
              selectDeadEnd(d.id);
            }});
            uPop.appendChild(row);
          }});
          deadUnattachedEl.appendChild(uPop);
        }}
        var uBtn = document.createElement("button");
        uBtn.type = "button";
        uBtn.className = "cb-hud-btn cb-dead-unattached-btn" + (openUnattachedDead ? " is-on" : "");
        uBtn.setAttribute("aria-expanded", openUnattachedDead ? "true" : "false");
        uBtn.innerHTML = '<span class="c-kind is-dead">DEAD</span><span>Thread dead ends (' + unattached.length + ')</span><span class="cb-dead-skirt-chev">' + (openUnattachedDead ? '▾' : '▸') + '</span>';
        uBtn.addEventListener("click", function (ev) {{
          ev.stopPropagation();
          openDeadSkirtCardId = null;
          openUnattachedDead = !openUnattachedDead;
          renderDeadEnds();
        }});
        deadUnattachedEl.appendChild(uBtn);
      }}
    }}
    syncDeadSkirtDimming();
  }}

  function syncDeadSkirtDimming() {{
    if (!deadLayerEl) return;
    deadLayerEl.querySelectorAll(".cb-dead-skirt").forEach(function (sk) {{
      var hid = sk.getAttribute("data-host-id");
      var hostEl = hid ? nodeById[hid] : null;
      var dim = !!(hostEl && hostEl.classList.contains("is-dim")) && !sk.classList.contains("is-open") && !sk.classList.contains("is-active");
      sk.classList.toggle("is-dim", dim);
    }});
  }}

  function setShowDead(next) {{
    showDead = !!next;
    if (!showDead) {{
      openDeadSkirtCardId = null;
      openUnattachedDead = false;
      if (pinnedId && pinnedId.indexOf("dead:") === 0) {{
        pinnedId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      }}
    }}
    renderDeadEnds();
  }}

  function focusNode(id) {{
    var info = DATA.nodes[id];
    if (!info) return;
    if (info.kind === "dead_end") {{
      if (!showDead) showDead = true;
      var anchorCard = (info.downstream && info.downstream[0]) || (info.upstream && info.upstream[0]) || null;
      if (anchorCard && DATA.nodes[anchorCard]) {{
        openDeadSkirtCardId = anchorCard;
        openUnattachedDead = false;
      }} else {{
        openDeadSkirtCardId = null;
        openUnattachedDead = true;
      }}
      selectDeadEnd(id);
      if (anchorCard && nodeById[anchorCard]) {{
        var aEl = nodeById[anchorCard];
        var vr = vp.getBoundingClientRect();
        var ax = (parseFloat(aEl.style.left) || 0) + (parseFloat(aEl.style.width) || 244) * 0.5;
        var ay = (parseFloat(aEl.style.top) || 0) + (parseFloat(aEl.style.height) || 96) * 0.5;
        scale = Math.max(scale, 0.92);
        tx = vr.width * 0.5 - ax * scale;
        ty = vr.height * 0.5 - ay * scale;
        applyTransform();
      }}
      return;
    }}
    // Unfold parent paper stack if targeting an excerpt inside a collapsed stack
    if (info.kind === "source" && activeStackForChild[id] && info.sourceId) {{
      expandedSources[info.sourceId] = true;
      layoutSourceStacks();
    }}
    if ((info.kind === "source" || info.kind === "stack") && !showSources && sourcesBtn) {{
      showSources = true;
      vp.setAttribute("data-show-sources", "1");
      vp.setAttribute("data-peek-sources", "0");
      sourcesBtn.setAttribute("aria-pressed", "true");
      sourcesBtn.classList.add("is-on");
    }}
    var el = nodeById[id];
    if (!el) return;
    pinnedId = id;
    frontierOnly = false;
    if (frontierBtn) {{ frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("is-on"); }}
    renderHighlight();
    if (previewOpen) loadPreviewForNode(id);
    var r = vp.getBoundingClientRect();
    var x = 0, y = 0;
    if (el.classList.contains("is-in-scroll") && info.sourceId && scrollGroupMeta[info.sourceId]) {{
      var gm = scrollGroupMeta[info.sourceId];
      var sc = gm.scrollEl;
      if (sc && sc.scrollHeight > sc.clientHeight) {{
        sc.scrollTop = Math.max(0, el.offsetTop - (sc.clientHeight - SRC_ITEM_H) * 0.5);
        updateScrollGroupEdges(info.sourceId);
      }}
      x = gm.frameX + gm.frameW * 0.5;
      y = gm.bodyTop + el.offsetTop - (sc ? sc.scrollTop : 0) + SRC_ITEM_H * 0.5;
    }} else {{
      x = (parseFloat(el.style.left) || 0) + (parseFloat(el.style.width) || 248) * 0.5;
      y = (parseFloat(el.style.top) || 0) + (parseFloat(el.style.height) || 92) * 0.5;
    }}
    scale = Math.max(scale, 0.92);
    tx = r.width * 0.5 - x * scale;
    ty = r.height * 0.5 - y * scale;
    applyTransform();
  }}

  function zoomAt(factor, cx, cy) {{
    var next = Math.min(2.2, Math.max(0.10, scale * factor));
    var ratio = next / scale;
    tx = cx - (cx - tx) * ratio;
    ty = cy - (cy - ty) * ratio;
    scale = next;
    applyTransform();
  }}

  function renderHighlight() {{
    if (frontierPeek) {{
      nodeEls.forEach(function (el) {{
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans");
        el.classList.toggle("is-dim", !isF);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.add("is-dim");
      }});
      syncDeadSkirtDimming();
      return;
    }}
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {{
      var info = DATA.nodes[activeId];
      var upSet = Object.create(null);
      var downSet = Object.create(null);
      var directSet = Object.create(null);
      (info.upstream || []).forEach(function (x) {{
        upSet[x] = true;
        if (activeStackForChild[x]) upSet[activeStackForChild[x]] = true;
      }});
      (info.downstream || []).forEach(function (x) {{
        downSet[x] = true;
      }});
      edgeEls.forEach(function (el) {{
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        if (f === activeId) directSet[t] = true;
        if (t === activeId) directSet[f] = true;
      }});

      nodeEls.forEach(function (el) {{
        var id = el.getAttribute("data-id");
        var isSel = id === activeId;
        var isUp = !!upSet[id];
        var isDown = !!downSet[id];
        var inCone = !isSel && (isUp || isDown);
        el.classList.toggle("is-selected", isSel);
        el.classList.toggle("cone-up", isUp);
        el.classList.toggle("cone-down", isDown);
        el.classList.toggle("cone-direct", inCone && !!directSet[id]);
        el.classList.toggle("cone-trans", inCone && !directSet[id]);
        el.classList.toggle("is-dim", !(isSel || isUp || isDown));
      }});
      edgeEls.forEach(function (el) {{
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        var inUp = (upSet[f] || f === activeId) && (upSet[t] || t === activeId) && (t === activeId || upSet[t]);
        var inDown = (downSet[f] || f === activeId) && (downSet[t] || t === activeId) && (f === activeId || downSet[f]);
        var lit = inUp || inDown;
        var isDirect = lit && (f === activeId || t === activeId);
        el.classList.toggle("is-lit", lit);
        el.classList.toggle("is-direct", isDirect);
        el.classList.toggle("is-trans", lit && !isDirect);
        el.classList.toggle("is-dim", !lit);
      }});

      var logsActive = !!(typeof swarmLogsOpen !== "undefined" && swarmLogsOpen);
      if (!logsActive) {{
        inspLegend.hidden = true;
        inspDetail.hidden = false;
      }}
      inspBadge.className = "badge " + info.tone;
      inspBadge.textContent = info.state;
      if (inspPrio) {{
        var showHigh = info.kind === "card" && info.cardKind === "claim" && (info.rawPriority === "high" || (info.effectivePriority === "high" && info.needsProofWork));
        var showLow = info.kind === "card" && info.cardKind === "claim" && info.effectivePriority === "low";
        if (showHigh) {{
          inspPrio.className = "rail-prio is-high";
          inspPrio.textContent = "HIGH";
          inspPrio.title = info.rawPriority === "high" ? "High frontier priority" : "Inherited high frontier priority (blocks a high-priority card)";
          inspPrio.hidden = false;
        }} else if (showLow) {{
          inspPrio.className = "rail-prio is-low";
          inspPrio.textContent = "LOW";
          inspPrio.title = "Low frontier priority";
          inspPrio.hidden = false;
        }} else {{
          inspPrio.hidden = true;
          inspPrio.textContent = "";
          inspPrio.title = "";
        }}
      }}
      inspTitle.textContent = info.title;
      inspTitle.setAttribute("title", info.title);
      inspRef.textContent = (info.kind === "card" || info.kind === "dead_end") ? (info.thread + "/" + info.slug + " · " + info.hash) : info.slug;
      if (info.kind === "dead_end") {{
        var tLen = info.downstream ? info.downstream.length : 0;
        var dLen = info.upstream ? info.upstream.length : 0;
        inspCounts.textContent = (tLen || dLen)
          ? ("Targets: " + tLen + " · Branched from: " + dLen)
          : "Thread-wide dead end";
        inspBlockers.className = "cb-insp-blockers muted";
        inspBlockers.textContent = info.revisitWhen
          ? ("Revisit when: " + info.revisitWhen)
          : "Pruned approach · excluded from Frontier & Referee";
      }} else {{
        inspCounts.textContent = "Upstream: " + (info.upstream ? info.upstream.length : 0) + " · Blast radius: " + info.blastCards + (info.blastCards === 1 ? " card" : " cards");
        if (info.blockers && info.blockers.length > 0) {{
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          var firstB = info.blockers[0] || "";
          var hasPrefix = /^(Referee gap:|Pre-check blocked:|Referee FAIL:|Referee ABSTAIN:)/.test(firstB);
          inspBlockers.textContent = (hasPrefix ? "" : "Blockers: ") + info.blockers.slice(0, 3).join(" · ");
        }} else if (info.frontierRank) {{
          inspBlockers.className = "cb-insp-blockers cb-insp-frontier";
          inspBlockers.textContent = "Frontier #" + info.frontierRank + ": " + (info.frontierAction || "");
        }} else if (info.isSuspect) {{
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          inspBlockers.textContent = "Suspect source — downstream frontier paused.";
        }} else if (info.directSignoff > 0 || info.inheritedSignoff > 0) {{
          inspBlockers.className = "cb-insp-blockers cb-insp-signoff";
          var parts = [];
          if (info.directSignoff > 0) parts.push(info.directSignoff + " direct");
          if (info.inheritedSignoff > 0) parts.push(info.inheritedSignoff + " inherited");
          inspBlockers.textContent = "Human sign-off: " + parts.join(" · ") + " (agents unblocked)";
        }} else {{
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "No active blockers.";
        }}
      }}
      inspBlockers.setAttribute("title", inspBlockers.textContent);
      var domHref = nodeById[activeId] && nodeById[activeId].querySelector("a.cb-open-link") && nodeById[activeId].querySelector("a.cb-open-link").getAttribute("href");
      var href = domHref || info.href;
      if (href) {{
        inspTitle.setAttribute("href", href);
        inspOpen.setAttribute("href", href);
        inspOpen.textContent = (info.kind === "card" || info.kind === "dead_end") ? "Open card →" : "Open source →";
        inspOpen.hidden = false;
      }} else {{
        inspTitle.removeAttribute("href");
        inspOpen.removeAttribute("href");
        inspOpen.hidden = true;
      }}
      syncInspActions(info);
    }} else if (frontierOnly) {{
      nodeEls.forEach(function (el) {{
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans");
        el.classList.toggle("is-dim", !isF);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.add("is-dim");
      }});
      var logsActiveF = !!(typeof swarmLogsOpen !== "undefined" && swarmLogsOpen);
      if (!logsActiveF) {{
        inspLegend.hidden = false;
        inspDetail.hidden = true;
      }}
      syncInspActions(null);
    }} else {{
      nodeEls.forEach(function (el) {{
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans", "is-dim");
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-direct", "is-trans", "is-dim");
      }});
      var logsActiveN = !!(typeof swarmLogsOpen !== "undefined" && swarmLogsOpen);
      if (!logsActiveN) {{
        inspLegend.hidden = false;
        inspDetail.hidden = true;
      }}
      syncInspActions(null);
    }}
    syncDeadSkirtDimming();
  }}

  function openSignoffModal(url, heading) {{
    if (!signoffModal || !modalBody) return;
    if (modalTitle) modalTitle.textContent = heading || "Human sign-off";
    modalBody.innerHTML = '<div class="cb-modal-empty small muted">Loading sign-off items…</div>';
    if (typeof signoffModal.showModal === "function") signoffModal.showModal();
    fetch(url, {{ cache: "no-store" }})
      .then(function (r) {{
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      }})
      .then(function (html) {{
        modalBody.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(modalBody);
      }})
      .catch(function () {{
        modalBody.innerHTML = '<div class="cb-modal-empty small muted">Failed to load sign-off items.</div>';
      }});
  }}

  function closeSignoffModal() {{
    if (signoffModal && signoffModal.open) signoffModal.close();
  }}

  if (signoffModal) {{
    if (modalClose) modalClose.addEventListener("click", closeSignoffModal);
    signoffModal.addEventListener("click", function (ev) {{
      if (ev.target === signoffModal) closeSignoffModal();
    }});
    signoffModal.addEventListener("close", function () {{
      flushPendingBoardReload();
    }});
    if (modalBody) {{
      modalBody.addEventListener("click", function (ev) {{
        var vBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-verify-url]") : null;
        if (vBtn) {{
          ev.preventDefault();
          var vUrl = vBtn.getAttribute("data-cb-verify-url");
          var wasVerified = vBtn.getAttribute("data-cb-verified") === "1";
          var origStatus = vBtn.getAttribute("data-cb-orig-status") || "draft";
          var origLabel = vBtn.getAttribute("data-cb-orig-label") || origStatus;
          var origBcls = vBtn.getAttribute("data-cb-orig-bcls") || "warning";
          var targetStatus = wasVerified ? origStatus : "verified";
          vBtn.disabled = true;
          vBtn.textContent = wasVerified ? "Reverting…" : "Verifying…";
          var body = new URLSearchParams({{ csrf: DATA.csrf, status: targetStatus }}).toString();
          fetch(vUrl, {{
            method: "POST",
            headers: {{
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            }},
            body: body
          }})
            .then(function (r) {{ if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); }})
            .then(function () {{
              boardReloadPending = true;
              vBtn.disabled = false;
              var row = vBtn.closest(".cb-modal-row");
              if (wasVerified) {{
                vBtn.setAttribute("data-cb-verified", "0");
                vBtn.classList.add("primary");
                vBtn.textContent = "Mark verified";
                vBtn.removeAttribute("title");
                if (row) {{
                  row.classList.remove("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) {{ badge.className = "badge " + origBcls + " cb-modal-status"; badge.textContent = origLabel; }}
                }}
              }} else {{
                vBtn.setAttribute("data-cb-verified", "1");
                vBtn.classList.remove("primary");
                vBtn.textContent = "Verified ✓";
                vBtn.setAttribute("title", "Click again to undo verification");
                if (row) {{
                  row.classList.add("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) {{ badge.className = "badge success cb-modal-status"; badge.textContent = "verified"; }}
                }}
              }}
            }})
            .catch(function () {{
              vBtn.disabled = false;
              vBtn.textContent = wasVerified ? "Retry undo" : "Retry verify";
            }});
          return;
        }}
        var cBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-clear-suspect-url]") : null;
        if (cBtn) {{
          ev.preventDefault();
          var cUrl = cBtn.getAttribute("data-cb-clear-suspect-url");
          cBtn.disabled = true;
          cBtn.textContent = "Clearing…";
          var cBody = new URLSearchParams({{ csrf: DATA.csrf, suspect: "0" }}).toString();
          fetch(cUrl, {{
            method: "POST",
            headers: {{
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            }},
            body: cBody
          }})
            .then(function (r) {{ if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); }})
            .then(function () {{
              boardReloadPending = true;
              cBtn.textContent = "Cleared ✓";
              var row = cBtn.closest(".cb-modal-row");
              if (row) {{
                row.classList.add("is-verified");
                var badge = row.querySelector(".cb-modal-status");
                if (badge) {{ badge.className = "badge muted cb-modal-status"; badge.textContent = "cleared"; }}
              }}
            }})
            .catch(function () {{
              cBtn.disabled = false;
              cBtn.textContent = "Retry clear";
            }});
        }}
      }});
    }}
  }}

  // Pan on drag
  var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false;
  vp.addEventListener("mousedown", function (ev) {{
    if (ev.button !== 0) return;
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    dragging = true; moved = false;
    startX = ev.clientX; startY = ev.clientY;
    origTx = tx; origTy = ty;
    vp.classList.add("is-panning");
  }});
  window.addEventListener("mousemove", function (ev) {{
    if (!dragging) return;
    var dx = ev.clientX - startX, dy = ev.clientY - startY;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
    tx = origTx + dx; ty = origTy + dy;
    applyTransform();
  }});
  window.addEventListener("mouseup", function () {{
    if (!dragging) return;
    dragging = false;
    vp.classList.remove("is-panning");
  }});
  vp.addEventListener("click", function (ev) {{
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    if (!moved) {{
      closeDeadPopovers();
      if (pinnedId || hoveredId) {{
        pinnedId = null;
        hoveredId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      }}
    }}
  }});
  vp.addEventListener("dblclick", function (ev) {{
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    fitBoard();
  }});
  vp.addEventListener("wheel", function (ev) {{
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-dead-unattached"))) return;
    var scrollBox = ev.target.closest && (ev.target.closest(".cb-src-group-scroll") || ev.target.closest(".cb-dead-pop"));
    if (scrollBox && scrollBox.scrollHeight > scrollBox.clientHeight + 1) return;
    ev.preventDefault();
    var r = vp.getBoundingClientRect();
    var factor = ev.deltaY < 0 ? 1.12 : 0.89;
    zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
  }}, {{ passive: false }});

  var zIn = document.getElementById("cb-zoom-in");
  var zOut = document.getElementById("cb-zoom-out");
  var zFit = document.getElementById("cb-zoom-fit");
  if (zIn) zIn.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(1.2, r.width * 0.5, r.height * 0.5); }});
  if (zOut) zOut.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(0.82, r.width * 0.5, r.height * 0.5); }});
  if (zFit) zFit.addEventListener("click", fitBoard);
  if (inspRefBtn && inspDriver) {{
    inspRefBtn.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee || !info.cardKey || !DATA.liveRef) return;
      pinnedId = activeId;
      startingKey = info.cardKey;
      syncInspActions(info);
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/run-referee";
      var body = new URLSearchParams({{ csrf: DATA.csrf, driver: inspDriver.value }}).toString();
      fetch(url, {{
        method: "POST",
        headers: {{
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Autocrank-Csrf": DATA.csrf,
          "X-Autocrank-Async": "1"
        }},
        body: body
      }})
        .then(function (r) {{
          if (!r.ok) throw new Error("HTTP " + r.status);
          return r.json();
        }})
        .then(function (res) {{
          startingKey = null;
          if (res && res.key && res.job_id) {{
            runningRefs[res.key] = res.job_id;
          }}
          syncRefLights();
          scheduleRefPoll();
        }})
        .catch(function () {{
          startingKey = null;
          inspRefBtn.disabled = false;
          inspRefBtn.textContent = "Failed";
          setTimeout(function () {{ syncRefLights(); }}, 1800);
        }});
    }});
  }}
  function closeRefLogStream() {{
    if (refLogEs) {{
      try {{ refLogEs.close(); }} catch (_) {{}}
      refLogEs = null;
    }}
  }}

  function openRefLogModal(info, jid) {{
    if (!refLogModal || !refLogPre || !jid) return;
    var same = refLogModal.open && refLogJobId === jid && refLogEs;
    refLogJobId = jid;
    var det = (info && info.cardKey) ? runningDetails[info.cardKey] : null;
    if (refLogTitle) refLogTitle.textContent = "Referee log: " + ((info && info.title) || (info && info.cardKey) || jid);
    if (refLogOpen && info && info.thread && info.slug) {{
      refLogOpen.setAttribute("href", "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug));
    }}
    if (!refLogModal.open) {{
      refLogModal.showModal();
    }}
    if (!same) {{
      closeRefLogStream();
      refLogPre.textContent = "";
      if (refLogStatus) {{
        var prefix = (det && det.label) ? (det.label + " · ") : "";
        refLogStatus.textContent = prefix + "Running…";
      }}
      refLogEs = new EventSource("/api/jobs/" + encodeURIComponent(jid) + "/stream");
      refLogEs.onmessage = function (ev) {{
        var atBottom = (refLogPre.scrollHeight - refLogPre.scrollTop - refLogPre.clientHeight) < 36;
        refLogPre.textContent += ev.data + "\n";
        if (atBottom) refLogPre.scrollTop = refLogPre.scrollHeight;
        if (ev.data.indexOf("[done]") === 0) {{
          if (refLogStatus) refLogStatus.textContent = "Finished";
          boardReloadPending = true;
          closeRefLogStream();
        }} else if (ev.data.indexOf("[error]") === 0) {{
          if (refLogStatus) refLogStatus.textContent = "Failed";
          boardReloadPending = true;
          closeRefLogStream();
        }}
      }};
      refLogEs.onerror = function () {{
        closeRefLogStream();
        if (refLogStatus && refLogStatus.textContent.indexOf("Running") !== -1) {{
          refLogStatus.textContent = "Stream closed";
        }}
      }};
    }}
  }}

  function closeRefLogModal() {{
    if (refLogModal && refLogModal.open) refLogModal.close();
  }}

  if (refLogModal) {{
    if (refLogClose) refLogClose.addEventListener("click", closeRefLogModal);
    refLogModal.addEventListener("click", function (ev) {{
      if (ev.target === refLogModal) closeRefLogModal();
    }});
    refLogModal.addEventListener("close", function () {{
      closeRefLogStream();
      refLogJobId = null;
      flushPendingBoardReload();
    }});
  }}

  if (inspRefLive) {{
    inspRefLive.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      var swKey = inspRefLive.getAttribute("data-swarm-key");
      if (swKey && typeof swarmRun !== "undefined" && swarmRun && swarmRun.cards) {{
        var swCard = null;
        for (var si = 0; si < swarmRun.cards.length; si++) {{
          if (swarmRun.cards[si].key === swKey) {{ swCard = swarmRun.cards[si]; break; }}
        }}
        if (swCard) {{
          if (activeId) pinnedId = activeId;
          setSwarmLogsOpen(true, swCard);
          renderSwarmState(swarmRun);
          return;
        }}
      }}
      var jid = inspRefLive.getAttribute("data-job-id") || (info && info.cardKey ? runningRefs[info.cardKey] : null);
      if (!jid) return;
      if (activeId) pinnedId = activeId;
      openRefLogModal(info, jid);
    }});
  }}

  if (inspCopyPrompt) {{
    inspCopyPrompt.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee) return;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-prompt";
      if (typeof copyRefereePrompt === "function") {{
        copyRefereePrompt(inspCopyPrompt, url);
      }} else {{
        fetch(url).then(function (r) {{ return r.text(); }}).then(function (txt) {{
          if (navigator.clipboard) navigator.clipboard.writeText(txt);
          inspCopyPrompt.textContent = "Copied!";
          setTimeout(function () {{ inspCopyPrompt.textContent = "Copy referee prompt"; }}, 1800);
        }}).catch(function () {{}});
      }}
    }});
  }}
  if (inspSignoffBtn) {{
    inspSignoffBtn.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || info.kind !== "card") return;
      pinnedId = activeId;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/signoff-modal";
      openSignoffModal(url, "Human sign-off — " + info.title);
    }});
  }}
  if (frontierBtn) frontierBtn.addEventListener("click", function () {{
    frontierOnly = !frontierOnly;
    pinnedId = null;
    if (previewOpen) renderEmptyPreview();
    frontierBtn.setAttribute("aria-pressed", frontierOnly ? "true" : "false");
    frontierBtn.classList.toggle("is-on", frontierOnly);
    renderHighlight();
  }});
  if (signoffBtn) signoffBtn.addEventListener("click", function () {{
    openSignoffModal(DATA.signoffScopeUrl, "Human sign-off queue");
  }});
  var findInput = document.getElementById("cb-find");
  if (findInput) {{
    function tryJump(q) {{
      var ql = (q || "").trim().toLowerCase();
      if (!ql) return;
      var best = null;
      Object.keys(DATA.nodes).forEach(function (id) {{
        if (best) return;
        var info = DATA.nodes[id];
        if (info.kind !== "card" && info.kind !== "dead_end") return;
        var prefix = info.kind === "dead_end" ? "[dead] " : "";
        var full = (prefix + info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        var plain = (info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        if (full === ql || plain === ql || (info.thread + "/" + info.slug).toLowerCase() === ql || info.slug.toLowerCase() === ql) {{
          best = id;
        }}
      }});
      if (!best) {{
        Object.keys(DATA.nodes).forEach(function (id) {{
          if (best) return;
          var info = DATA.nodes[id];
          if (info.kind !== "card" && info.kind !== "dead_end") return;
          var hay = (info.title + " " + info.thread + "/" + info.slug).toLowerCase();
          if (hay.indexOf(ql) !== -1) best = id;
        }});
      }}
      if (best) {{ focusNode(best); findInput.blur(); }}
    }}
    findInput.addEventListener("change", function () {{ tryJump(findInput.value); }});
    findInput.addEventListener("keydown", function (ev) {{
      if (ev.key === "Enter") {{ ev.preventDefault(); tryJump(findInput.value); }}
    }});
  }}
  if (sourcesBtn) sourcesBtn.addEventListener("click", function () {{
    showSources = !showSources;
    vp.setAttribute("data-show-sources", showSources ? "1" : "0");
    vp.setAttribute("data-peek-sources", "0");
    sourcesBtn.setAttribute("aria-pressed", showSources ? "true" : "false");
    sourcesBtn.classList.toggle("is-on", showSources);
  }});
  if (deadBtn) deadBtn.addEventListener("click", function () {{
    setShowDead(!showDead);
  }});

  function clearModifierPeeks() {{
    vp.setAttribute("data-peek-sources", "0");
    if (frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
  }}

  document.addEventListener("keydown", function (ev) {{
    if (signoffModal && signoffModal.open) return;
    if (swarmModal && swarmModal.open) return;
    if (refLogModal && refLogModal.open) return;
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Shift" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {{
      if (!showSources) vp.setAttribute("data-peek-sources", "1");
      return;
    }}
    if (ev.key === "Control" && !ev.shiftKey && !ev.metaKey && !ev.altKey) {{
      if (!ev.repeat && !frontierPeek) {{
        frontierPeek = true;
        renderHighlight();
      }}
      return;
    }}
    if (frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (ev.key === " " && !(ev.target && /BUTTON|A/.test(ev.target.tagName))) {{
      if (previewBtn) {{
        ev.preventDefault();
        if (!pinnedId && hoveredId) {{ pinnedId = hoveredId; renderHighlight(); }}
        setPreviewOpen(!previewOpen);
      }}
    }} else if (ev.key === "Enter" && pinnedId && !(ev.target && /BUTTON|A/.test(ev.target.tagName))) {{
      var pinnedEl = nodeById[pinnedId];
      var openA = pinnedEl && pinnedEl.querySelector("a.cb-open-link");
      var dest = (openA && openA.getAttribute("href")) || (DATA.nodes[pinnedId] && DATA.nodes[pinnedId].href);
      if (dest) {{
        ev.preventDefault();
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        window.location = dest;
      }}
    }} else if (ev.key === "Escape") {{
      if (closeDeadPopovers()) {{
        return;
      }} else if (pinnedId) {{
        pinnedId = null;
        hoveredId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      }} else if (previewOpen) {{
        setPreviewOpen(false);
      }} else if (typeof swarmLogsOpen !== "undefined" && swarmLogsOpen) {{
        setSwarmLogsOpen(false);
        renderSwarmState(swarmRun);
      }}
    }} else if (ev.key === "0") {{ fitBoard(); }}
    else if (ev.key === "/") {{ if (findInput) {{ ev.preventDefault(); findInput.focus(); findInput.select(); }} }}
    else if (ev.key === "f" || ev.key === "F") {{ if (frontierBtn) frontierBtn.click(); }}
    else if (ev.key === "v" || ev.key === "V") {{ if (signoffBtn) signoffBtn.click(); }}
    else if (ev.key === "s" || ev.key === "S") {{ if (sourcesBtn) sourcesBtn.click(); }}
    else if (ev.key === "d" || ev.key === "D") {{ if (deadBtn) deadBtn.click(); }}
  }});
  document.addEventListener("keyup", function (ev) {{
    if (ev.key === "Shift") {{
      vp.setAttribute("data-peek-sources", "0");
    }} else if (ev.key === "Control" && frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
  }});
  window.addEventListener("blur", clearModifierPeeks);

  var restoredPreviewPref = null;
  try {{
    var rawRestore = sessionStorage.getItem(RESTORE_KEY);
    if (rawRestore) {{
      sessionStorage.removeItem(RESTORE_KEY);
      var st = JSON.parse(rawRestore);
      if (st && st.showSources && sourcesBtn) {{
        showSources = true;
        vp.setAttribute("data-show-sources", "1");
        sourcesBtn.setAttribute("aria-pressed", "true");
        sourcesBtn.classList.add("is-on");
      }}
      if (st && st.showDead && deadBtn) {{
        setShowDead(true);
      }}
      if (st && st.pinnedId && DATA.nodes[st.pinnedId]) {{
        pinnedId = st.pinnedId;
        renderHighlight();
      }} else if (st && st.frontierOnly && frontierBtn) {{
        frontierOnly = true;
        frontierBtn.setAttribute("aria-pressed", "true");
        frontierBtn.classList.add("is-on");
        renderHighlight();
      }}
      if (st && typeof st.previewOpen === "boolean") {{
        restoredPreviewPref = st.previewOpen;
      }}
    }}
  }} catch (e) {{}}
  if (restoredPreviewPref === true || (restoredPreviewPref === null && DATA.boardPreviewDefaultOpen)) {{
    setPreviewOpen(true);
  }}
  fitBoard();
  // ---- Single-wave Swarm the Frontier UI controller ----
  var swarmBtn = document.getElementById("cb-swarm-btn");
  var swarmModal = document.getElementById("cb-swarm-modal");
  var swarmModalTitle = document.getElementById("cb-swarm-modal-title");
  var swarmModalClose = document.getElementById("cb-swarm-modal-close");
  var swarmCancelModal = document.getElementById("cb-swarm-cancel-modal");
  var swarmForm = document.getElementById("cb-swarm-form");
  var swarmLaunchBtn = document.getElementById("cb-swarm-launch-btn");
  var swarmNfWrap = document.getElementById("cb-swarm-nonfrontier-wrap");
  var swarmNfWarn = document.getElementById("cb-swarm-nf-warn");
  var swarmNfLeanNote = document.getElementById("cb-swarm-nf-lean-note");
  var swarmDepErr = document.getElementById("cb-swarm-dep-err");
  var swarmTimeoutInput = document.getElementById("cb-swarm-timeout");
  var swarmErr = document.getElementById("cb-swarm-err");
  var swarmPreflightBox = document.getElementById("cb-swarm-preflight");
  var swarmPreflightStatus = document.getElementById("cb-swarm-preflight-status");
  var swarmPreflightList = document.getElementById("cb-swarm-preflight-list");
  var swarmRecheckBtn = document.getElementById("cb-swarm-recheck");
  var swarmClearCdBtn = document.getElementById("cb-swarm-clear-cd");
  var swarmCommitWsBtn = document.getElementById("cb-swarm-commit-ws");
  var swarmAutoLandCb = document.getElementById("cb-swarm-autoland");
  var swarmConsentBox = document.getElementById("cb-swarm-consent");
  var swarmConsentChk = document.getElementById("cb-swarm-consent-chk");
  var swarmConsentDetail = document.getElementById("cb-swarm-consent-detail");
  var swarmDevSel = document.getElementById("cb-swarm-dev");
  var swarmRefSel = document.getElementById("cb-swarm-ref");
  var swarmDevModelSel = document.getElementById("cb-swarm-dev-model");
  var swarmRefModelSel = document.getElementById("cb-swarm-ref-model");
  var swarmDevModelCustom = document.getElementById("cb-swarm-dev-model-custom");
  var swarmRefModelCustom = document.getElementById("cb-swarm-ref-model-custom");
  var swarmDevMeta = document.getElementById("cb-swarm-dev-meta");
  var swarmRefMeta = document.getElementById("cb-swarm-ref-meta");
  var swarmDevEffSel = document.getElementById("cb-swarm-dev-eff");
  var swarmRefEffSel = document.getElementById("cb-swarm-ref-eff");
  var swarmSoSel = document.getElementById("cb-swarm-so");
  var swarmSoExtra = document.getElementById("cb-swarm-so-extra");
  var swarmSoModelSel = document.getElementById("cb-swarm-so-model");
  var swarmSoModelCustom = document.getElementById("cb-swarm-so-model-custom");
  var swarmSoMeta = document.getElementById("cb-swarm-so-meta");
  var swarmSoEffSel = document.getElementById("cb-swarm-so-eff");
  var swarmPreflightData = null;
  var swarmPreflightLoading = false;
  var swarmDrawer = document.getElementById("cb-swarm-drawer");
  var swarmChips = document.getElementById("cb-swarm-chips");
  var swarmLogPane = document.getElementById("cb-swarm-log-pane");
  var swarmLogCard = document.getElementById("cb-swarm-log-card");
  var swarmLogSummary = document.getElementById("cb-swarm-log-summary");
  var swarmLandBtn = document.getElementById("cb-swarm-land-btn");
  var swarmDiscardBtn = document.getElementById("cb-swarm-discard-btn");
  var swarmLogPre = document.getElementById("cb-swarm-log");
  var swarmReviewBox = document.getElementById("cb-swarm-review");
  var swarmReviewReasons = document.getElementById("cb-swarm-review-reasons");
  var swarmDiffToggleBtn = document.getElementById("cb-swarm-diff-toggle");
  var swarmFidelityBtn = document.getElementById("cb-swarm-fidelity-btn");
  var swarmRevDiscardBtn = document.getElementById("cb-swarm-rev-discard");
  var swarmRevLandBtn = document.getElementById("cb-swarm-rev-land");
  var swarmFidelityOut = document.getElementById("cb-swarm-fidelity-out");
  var swarmReviewDiff = document.getElementById("cb-swarm-review-diff");
  var swarmDiffOpen = false;

  var swarmRun = DATA.swarmRun || null;
  var swarmPollTimer = null;
  var swarmSelectedKey = null;
  var swarmEs = null;
  var swarmWasActive = !!(swarmRun && swarmRun.active);
  var swarmLogsOpen = false;

  function pickDefaultSwarmCard(run) {{
    if (!run || !run.cards || !run.cards.length) return null;
    if (swarmSelectedKey) {{
      for (var i = 0; i < run.cards.length; i++) {{
        if (run.cards[i].key === swarmSelectedKey) return run.cards[i];
      }}
    }}
    for (var r = 0; r < run.cards.length; r++) {{
      if (run.cards[r].phase === "review_required") return run.cards[r];
    }}
    for (var a = 0; a < run.cards.length; a++) {{
      if (isSwarmPhaseActive(run.cards[a].phase)) return run.cards[a];
    }}
    return run.cards[0];
  }}

  function setSwarmLogsOpen(open, targetCardObj) {{
    if (!swarmDrawer) return;
    if (open && swarmRun && swarmRun.cards && swarmRun.cards.length) {{
      bottomTab = "logs";
      previewOpen = true;
      var pick = targetCardObj || pickDefaultSwarmCard(swarmRun);
      syncBottomDrawer();
      if (pick) openSwarmLog(pick);
    }} else {{
      bottomTab = "preview";
      previewOpen = false;
      syncBottomDrawer();
      flushPendingBoardReload();
    }}
  }}
  window.autocrankBoardIsLogsOpen = function () {{ return !!(previewOpen && bottomTab === "logs"); }};
  window.autocrankBoardToggleLogs = function () {{
    if (!swarmRun || !swarmRun.cards || !swarmRun.cards.length) return;
    var currentlyOpen = !!(previewOpen && bottomTab === "logs");
    setSwarmLogsOpen(!currentlyOpen);
    renderSwarmState(swarmRun);
  }};

  var SWARM_PHASE_LBL = {{
    queued: "Queued",
    falsifying: "Falsifying",
    developing: "Developing",
    checking: "Checking",
    refereeing: "Refereeing",
    passed: "Passed",
    review_required: "Review",
    landed: "Landed",
    gap: "Gap",
    abstained: "Abstained",
    falsified: "Falsified",
    conflict: "Conflict",
    failed: "Failed",
    cancelled: "Cancelled"
  }};
  var SWARM_PHASE_CODE = {{
    queued: "QUEUE",
    falsifying: "FALS",
    developing: "COOK",
    checking: "CHK",
    refereeing: "REF",
    passed: "PASS",
    review_required: "REV",
    landed: "LAND",
    gap: "GAP",
    abstained: "ABST",
    falsified: "FAIL",
    conflict: "CONF",
    failed: "FAIL",
    cancelled: "STOP"
  }};
  function swarmPhaseCode(c) {{
    if (c.phase === "developing" && c.step > 0 && c.max_steps > 0) {{
      return "COOK " + c.step + "/" + c.max_steps;
    }}
    return SWARM_PHASE_CODE[c.phase] || String(c.phase || "").toUpperCase();
  }}
  function swarmPhaseTone(phase) {{
    if (phase === "landed" || phase === "passed") return "success";
    if (phase === "review_required" || phase === "gap" || phase === "abstained" || phase === "conflict") return "warning";
    if (phase === "falsified" || phase === "failed") return "error";
    if (phase === "cancelled" || phase === "queued") return "muted";
    return "primary";
  }}
  function formatSwarmBarSub(cardObj) {{
    var parts = [];
    if (cardObj && cardObj.key) parts.push(cardObj.key);
    if (swarmRun && swarmRun.dev_driver) parts.push(swarmRun.dev_driver);
    return parts.join(" · ");
  }}
  function syncSwarmReviewBox(cardObj) {{
    if (!swarmReviewBox || !swarmReviewReasons) return;
    var reasons = (cardObj && Array.isArray(cardObj.review_reasons)) ? cardObj.review_reasons : [];
    var hasReview = reasons.length > 0;
    if (swarmLandBtn) swarmLandBtn.hidden = hasReview || !(cardObj && cardObj.can_land);
    if (swarmDiscardBtn) swarmDiscardBtn.hidden = hasReview || !(cardObj && cardObj.can_discard);
    if (!hasReview) {{
      swarmReviewBox.hidden = true;
      swarmReviewReasons.textContent = "";
      swarmDiffOpen = false;
      if (swarmReviewDiff) {{ swarmReviewDiff.hidden = true; swarmReviewDiff.textContent = ""; }}
      return;
    }}
    swarmReviewBox.hidden = false;
    var joined = reasons.join(" · ");
    swarmReviewReasons.textContent = joined;
    swarmReviewReasons.setAttribute("title", joined);
    var d = cardObj.review_diff || "";
    if (swarmDiffToggleBtn) {{
      swarmDiffToggleBtn.hidden = !d;
      swarmDiffToggleBtn.textContent = swarmDiffOpen ? "Hide diff" : "Inspect diff";
    }}
    if (swarmReviewDiff) {{
      swarmReviewDiff.textContent = d;
      swarmReviewDiff.hidden = !(d && swarmDiffOpen);
    }}
    if (swarmFidelityBtn) {{
      swarmFidelityBtn.hidden = !(cardObj.can_fidelity_check || cardObj.fidelity_running);
      swarmFidelityBtn.disabled = !!cardObj.fidelity_running;
      swarmFidelityBtn.textContent = cardObj.fidelity_running ? "Checking…" : "Check fidelity";
    }}
    if (swarmRevDiscardBtn) swarmRevDiscardBtn.hidden = !cardObj.can_discard;
    if (swarmRevLandBtn) swarmRevLandBtn.hidden = !cardObj.can_land;
    if (swarmFidelityOut) {{
      if (cardObj.fidelity_verdict) {{
        swarmFidelityOut.hidden = false;
        swarmFidelityOut.textContent = "Fidelity: " + String(cardObj.fidelity_verdict).toUpperCase() + (cardObj.fidelity_summary ? " — " + cardObj.fidelity_summary : "");
      }} else {{
        swarmFidelityOut.hidden = true;
        swarmFidelityOut.textContent = "";
      }}
    }}
  }}
  function isSwarmPhaseActive(phase) {{
    return phase === "queued" || phase === "falsifying" || phase === "developing" || phase === "checking" || phase === "refereeing";
  }}

  function closeSwarmStream() {{
    if (swarmEs) {{
      try {{ swarmEs.close(); }} catch (_) {{}}
      swarmEs = null;
    }}
  }}

  function openSwarmLog(cardObj) {{
    if (!swarmRun || !cardObj || !swarmLogPane || !swarmLogPre) return;
    var same = swarmSelectedKey === cardObj.key && swarmLogsOpen && swarmEs;
    if (swarmSelectedKey !== cardObj.key) swarmDiffOpen = false;
    swarmSelectedKey = cardObj.key;
    if (swarmLogCard) swarmLogCard.textContent = cardObj.title || cardObj.card || cardObj.key;
    if (swarmLogSummary) swarmLogSummary.textContent = formatSwarmBarSub(cardObj);
    syncSwarmReviewBox(cardObj);
    if (!same) {{
      closeSwarmStream();
      swarmLogPre.textContent = "";
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/stream/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      swarmEs = new EventSource(url);
      swarmEs.onmessage = function (ev) {{
        var atBottom = (swarmLogPre.scrollHeight - swarmLogPre.scrollTop - swarmLogPre.clientHeight) < 36;
        swarmLogPre.textContent += ev.data + "\n";
        if (atBottom) swarmLogPre.scrollTop = swarmLogPre.scrollHeight;
      }};
      swarmEs.onerror = function () {{ closeSwarmStream(); }};
    }}
  }}

  function renderSwarmState(run) {{
    swarmRun = run;
    Object.keys(cardElByKey).forEach(function (ck) {{
      var el = cardElByKey[ck];
      el.classList.remove("is-swarm-active");
      var pill = el.querySelector(".cb-swarm-pill");
      if (pill) {{ pill.hidden = true; pill.textContent = ""; pill.className = "cb-swarm-pill"; }}
    }});

    if (!swarmDrawer) return;
    if (!run || !run.cards || !run.cards.length) {{
      bottomTab = "preview";
      swarmLogsOpen = false;
      if (swarmBtn) {{
        swarmBtn.disabled = false;
        var idleLblEmpty = swarmBtn.getAttribute("data-idle-label");
        if (idleLblEmpty) swarmBtn.textContent = idleLblEmpty;
      }}
      syncBottomDrawer();
      if (typeof window.autocrankSyncSwarmIndicator === "function") {{
        window.autocrankSyncSwarmIndicator(null);
      }}
      closeSwarmStream();
      var focusEmpty = pinnedId || hoveredId;
      if (focusEmpty && DATA.nodes[focusEmpty]) syncInspActions(DATA.nodes[focusEmpty]);
      return;
    }}
    syncBottomDrawer();

    var selectedCardObj = null;
    if (swarmChips) swarmChips.innerHTML = "";
    run.cards.forEach(function (c) {{
      var active = isSwarmPhaseActive(c.phase);
      if (c.key === swarmSelectedKey) selectedCardObj = c;

      var tone = swarmPhaseTone(c.phase);
      var lbl = SWARM_PHASE_LBL[c.phase] || c.phase;
      var el = cardElByKey[c.key];
      if (el) {{
        el.classList.toggle("is-swarm-active", active);
        var pill = el.querySelector(".cb-swarm-pill");
        if (pill) {{
          pill.hidden = false;
          pill.className = "cb-swarm-pill tone-" + tone;
          pill.textContent = active && c.step > 0 ? (lbl + " " + c.step + "/" + c.max_steps) : lbl;
        }}
      }}
      if (swarmChips) {{
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "cb-swarm-worker" + (c.key === swarmSelectedKey ? " active" : "");
        btn.setAttribute("title", c.title + (c.summary ? " — " + c.summary : ""));
        var left = document.createElement("span");
        left.className = "cb-swarm-worker-left";
        var dot = document.createElement("span");
        dot.className = "cb-swarm-worker-dot tone-" + tone;
        var slug = document.createElement("span");
        slug.className = "cb-swarm-worker-slug";
        slug.textContent = c.card;
        left.appendChild(dot);
        left.appendChild(slug);
        var code = document.createElement("span");
        code.className = "cb-swarm-worker-code tone-" + tone;
        code.textContent = swarmPhaseCode(c);
        btn.appendChild(left);
        btn.appendChild(code);
        btn.addEventListener("click", function () {{
          openSwarmLog(c);
          renderSwarmState(swarmRun);
        }});
        swarmChips.appendChild(btn);
      }}
    }});

    if (swarmBtn) {{
      swarmBtn.disabled = !!run.active;
      var idleLbl = swarmBtn.getAttribute("data-idle-label");
      if (idleLbl) {{
        swarmBtn.textContent = run.active ? "Cooking…" : idleLbl;
      }}
    }}
    if (typeof window.autocrankSyncSwarmIndicator === "function") {{
      window.autocrankSyncSwarmIndicator(run);
    }}

    if (selectedCardObj && swarmLogsOpen) {{
      if (swarmLogCard) swarmLogCard.textContent = selectedCardObj.title || selectedCardObj.card || selectedCardObj.key;
      if (swarmLogSummary) swarmLogSummary.textContent = formatSwarmBarSub(selectedCardObj);
      syncSwarmReviewBox(selectedCardObj);
    }}
    syncRefLights();
    var focusCur = pinnedId || hoveredId;
    if (focusCur && DATA.nodes[focusCur]) syncInspActions(DATA.nodes[focusCur]);
  }}

  function scheduleSwarmPoll() {{
    if (!DATA.liveRef) return;
    if (swarmPollTimer) {{ clearTimeout(swarmPollTimer); swarmPollTimer = null; }}
    if (swarmRun && swarmRun.active) {{
      swarmPollTimer = setTimeout(pollSwarmStatus, 2000);
    }}
  }}

  function pollSwarmStatus() {{
    if (!DATA.liveRef) return;
    if (document.hidden) {{ scheduleSwarmPoll(); return; }}
    fetch("/api/swarm/status", {{ headers: {{ "Accept": "application/json" }}, cache: "no-store" }})
      .then(function (r) {{ return r.ok ? r.json() : null; }})
      .then(function (data) {{
        if (!data) return;
        var next = data.run || null;
        var justFinished = swarmWasActive && next && !next.active;
        swarmWasActive = !!(next && next.active);
        renderSwarmState(next);
        if (justFinished && next.cards && next.cards.some(function (c) {{ return c.phase === "landed"; }})) {{
          if (scheduleOrRunBoardReload()) return;
        }}
      }})
      .catch(function () {{}})
      .finally(scheduleSwarmPoll);
  }}

  function findSwarmDriver(name) {{
    if (!swarmPreflightData || !swarmPreflightData.drivers) return null;
    for (var i = 0; i < swarmPreflightData.drivers.length; i++) {{
      if (swarmPreflightData.drivers[i].name === name) return swarmPreflightData.drivers[i];
    }}
    return null;
  }}

  function getSelectedModelValue(selEl, customEl) {{
    if (!selEl) return null;
    if (selEl.value === "__custom__") {{
      var v = customEl ? customEl.value.trim() : "";
      return v || null;
    }}
    return selEl.value ? selEl.value : null;
  }}

  function findDriverModel(drv, modelId) {{
    if (!drv || !drv.models || !modelId) return null;
    for (var i = 0; i < drv.models.length; i++) {{
      if (drv.models[i].id === modelId) return drv.models[i];
    }}
    return null;
  }}

  function getSwarmRoleEls(role) {{
    if (role === "dev") {{
      return {{ label: "Dev", drvSel: swarmDevSel, modSel: swarmDevModelSel, customEl: swarmDevModelCustom, metaEl: swarmDevMeta, effSel: swarmDevEffSel }};
    }}
    if (role === "so") {{
      return {{ label: "Second opinion", drvSel: swarmSoSel, modSel: swarmSoModelSel, customEl: swarmSoModelCustom, metaEl: swarmSoMeta, effSel: swarmSoEffSel }};
    }}
    return {{ label: "Referee", drvSel: swarmRefSel, modSel: swarmRefModelSel, customEl: swarmRefModelCustom, metaEl: swarmRefMeta, effSel: swarmRefEffSel }};
  }}

  function resolveSelectedModelFamily(role) {{
    var els = getSwarmRoleEls(role);
    if (!els.drvSel || !els.drvSel.value) return null;
    var drv = findSwarmDriver(els.drvSel.value);
    if (!drv) return null;
    var selModelId = getSelectedModelValue(els.modSel, els.customEl);
    var modelObj = findDriverModel(drv, selModelId);
    if (modelObj && modelObj.model_family) return modelObj.model_family;
    return drv.model_family || null;
  }}

  function populateSwarmModelsForRole(role) {{
    var els = getSwarmRoleEls(role);
    var drvSel = els.drvSel;
    var modSel = els.modSel;
    var customEl = els.customEl;
    if (!drvSel || !modSel) return;
    var drvName = drvSel.value;
    if (!drvName) {{
      modSel.innerHTML = '<option value="">(driver default)</option>';
      if (customEl) {{ customEl.value = ""; customEl.hidden = true; }}
      return;
    }}
    var drv = findSwarmDriver(drvName);
    var prevVal = modSel.value;
    var savedVal = "";
    try {{
      savedVal = localStorage.getItem("autocrank_swarm_model:" + role + ":" + drvName) || "";
    }} catch (e) {{}}
    modSel.innerHTML = "";
    var defOpt = document.createElement("option");
    defOpt.value = "";
    var defLbl = drv && drv.default_model ? ("Driver default (" + drv.default_model + ")") : "(driver default)";
    if (drv && drv.default_cooldown) defLbl += " [COOLDOWN]";
    defOpt.textContent = defLbl;
    modSel.appendChild(defOpt);

    if (drv && drv.models && drv.models.length) {{
      drv.models.forEach(function (m) {{
        var opt = document.createElement("option");
        opt.value = m.id;
        var pieces = [m.label || m.id];
        if (m.label && m.label !== m.id) pieces.push(m.id);
        if (m.ledger_runs > 0 && m.ledger_ok_rate) {{
          pieces.push(m.ledger_ok_rate + (m.ledger_avg_wall_s ? ", ~" + m.ledger_avg_wall_s + "s" : ""));
        }}
        if (m.cooldown) pieces.push("[" + m.cooldown + "]");
        opt.textContent = pieces.join(" · ");
        modSel.appendChild(opt);
      }});
    }}
    var custOpt = document.createElement("option");
    custOpt.value = "__custom__";
    custOpt.textContent = "Custom model slug…";
    modSel.appendChild(custOpt);

    var target = prevVal || savedVal;
    if (target && Array.from(modSel.options).some(function (o) {{ return o.value === target; }})) {{
      modSel.value = target;
    }} else if (target && target !== "__custom__" && customEl) {{
      modSel.value = "__custom__";
      customEl.value = target;
    }} else {{
      modSel.value = "";
    }}
    if (customEl) customEl.hidden = (modSel.value !== "__custom__");
  }}

  function renderRoleModelMeta(role) {{
    var els = getSwarmRoleEls(role);
    var drvSel = els.drvSel;
    var modSel = els.modSel;
    var customEl = els.customEl;
    var metaEl = els.metaEl;
    var effSel = els.effSel;
    var roleLbl = els.label;
    if (!drvSel || !metaEl) return [];

    if (!drvSel.value) {{
      metaEl.innerHTML = "";
      return [];
    }}
    var drv = findSwarmDriver(drvSel.value);
    var selModelId = getSelectedModelValue(modSel, customEl);
    var modelObj = findDriverModel(drv, selModelId);
    var blockers = [];
    metaEl.innerHTML = "";
    if (!drv) return blockers;

    var lines = [];
    var authTone = (!drv.runnable || !drv.auth_ok) ? "err" : "ok";
    lines.push({{ tone: authTone, text: drv.auth_status || (drv.runnable ? "Ready" : "Unavailable") }});
    if (!drv.runnable) blockers.push(roleLbl + " driver `" + drv.name + "` is not runnable: " + drv.auth_status);
    else if (!drv.auth_ok) blockers.push(roleLbl + " driver `" + drv.name + "` auth failed: " + drv.auth_status);

    if (drv.billing_note) lines.push({{ tone: "warn", text: drv.billing_note }});

    if (modelObj) {{
      var info = [];
      if (modelObj.model_family) info.push("family: " + modelObj.model_family);
      if (modelObj.source) info.push(modelObj.source);
      if (modelObj.tier_note) info.push(modelObj.tier_note);
      if (info.length) lines.push({{ tone: "muted", text: info.join(" · ") }});
      if (modelObj.ledger_runs > 0) {{
        var stats = ["History: " + (modelObj.ledger_ok_rate || (modelObj.ledger_runs + " runs"))];
        if (modelObj.ledger_avg_wall_s != null) stats.push("avg " + modelObj.ledger_avg_wall_s + "s");
        if (modelObj.ledger_avg_tokens) stats.push(modelObj.ledger_avg_tokens);
        lines.push({{ tone: "muted", text: stats.join(" · ") }});
      }}
      if (modelObj.cooldown) {{
        lines.push({{ tone: "err", text: modelObj.cooldown }});
        blockers.push(roleLbl + " model `" + modelObj.id + "`: " + modelObj.cooldown);
      }}
    }} else if (!selModelId && drv.default_cooldown) {{
      lines.push({{ tone: "err", text: "Default model: " + drv.default_cooldown }});
      blockers.push(roleLbl + " driver `" + drv.name + "` default model: " + drv.default_cooldown);
    }} else if (selModelId) {{
      lines.push({{ tone: "muted", text: "Custom slug: " + selModelId }});
    }}

    if (effSel) {{
      var baked = !!(modelObj && modelObj.effort_baked) || (drv.family === "agy" && selModelId && (/-(low|medium|high|xhigh|max|flash)$/i.test(selModelId) || /orchestrator/i.test(selModelId)));
      effSel.disabled = !drv.supports_effort || baked;
      effSel.title = baked ? "Thinking effort is baked into the selected model slug." : (drv.supports_effort ? "" : "Driver does not use --effort.");
    }}

    lines.forEach(function (item) {{
      var row = document.createElement("div");
      row.className = "cb-swarm-meta-line tone-" + item.tone;
      row.textContent = item.text;
      metaEl.appendChild(row);
    }});
    return blockers;
  }}

  function summarizePathsJS(paths, maxShow) {{
    if (paths.length <= maxShow) return paths.join(", ");
    return paths.slice(0, maxShow).join(", ") + " (+" + (paths.length - maxShow) + " more)";
  }}

  function findAncestorDescendantConflict(selectedList) {{
    var ancMap = DATA.cardAncestors || {{}};
    for (var i = 0; i < selectedList.length; i++) {{
      var desc = selectedList[i];
      var ancs = ancMap[desc] || [];
      for (var j = 0; j < selectedList.length; j++) {{
        if (i === j) continue;
        var anc = selectedList[j];
        if (ancs.indexOf(anc) !== -1) {{
          var dp = desc.split("/");
          var ap = anc.split("/");
          var sameThread = dp[0] === ap[0];
          var descDisp = sameThread ? dp.slice(1).join("/") : desc;
          var ancDisp = sameThread ? ap.slice(1).join("/") : anc;
          return "`" + descDisp + "` depends on `" + ancDisp + "`: cannot run both in one wave (landing `" + ancDisp + "` immediately stales `" + descDisp + "` receipts).";
        }}
      }}
    }}
    return null;
  }}

  function updateSwarmSelectionFeedback() {{
    var checkedEls = swarmForm ? Array.from(swarmForm.querySelectorAll("input[name='swarm_target']:checked")) : [];
    var selectedList = checkedEls.map(function (cb) {{ return cb.value; }});
    var hasNonFrontier = checkedEls.some(function (cb) {{ return cb.getAttribute("data-frontier") === "0"; }});
    var hasNonFrontierFormal = checkedEls.some(function (cb) {{
      return cb.getAttribute("data-frontier") === "0" && cb.getAttribute("data-formal") === "1";
    }});
    if (swarmNfWarn) swarmNfWarn.hidden = !hasNonFrontier;
    if (swarmNfLeanNote) swarmNfLeanNote.hidden = !hasNonFrontierFormal;
    var conflictMsg = findAncestorDescendantConflict(selectedList);
    if (swarmDepErr) {{
      swarmDepErr.hidden = !conflictMsg;
      swarmDepErr.textContent = conflictMsg || "";
    }}
    return {{ checkedEls: checkedEls, selectedList: selectedList, conflictMsg: conflictMsg }};
  }}

  function evaluateSwarmPreflightUI() {{
    var selInfo = updateSwarmSelectionFeedback();
    if (!swarmPreflightBox || !swarmPreflightStatus || !swarmPreflightList) return;
    if (swarmPreflightLoading) {{
      swarmPreflightBox.hidden = false;
      swarmPreflightBox.className = "cb-swarm-preflight tone-muted";
      swarmPreflightStatus.textContent = "Checking environment, check runners & live models…";
      swarmPreflightList.innerHTML = "";
      if (swarmLaunchBtn) swarmLaunchBtn.disabled = true;
      return;
    }}
    if (!swarmPreflightData) {{
      if (swarmLaunchBtn) swarmLaunchBtn.disabled = !!selInfo.conflictMsg || !selInfo.selectedList.length;
      return;
    }}

    var selectedKeys = Object.create(null);
    selInfo.selectedList.forEach(function (k) {{ selectedKeys[k] = true; }});

    var blockers = [];
    var warnings = [];
    if (selInfo.conflictMsg) {{
      blockers.push({{ message: selInfo.conflictMsg }});
    }}

    var env = swarmPreflightData.env || {{}};
    (env.blockers || []).forEach(function (b) {{
      if (!b.cards || !b.cards.length) {{
        blockers.push(b);
        return;
      }}
      var matched = b.cards.filter(function (ck) {{ return !!selectedKeys[ck]; }});
      if (!matched.length) return;
      var msg = b.message;
      if (b.code && b.code.indexOf("missing_runner:") === 0) {{
        var bin = b.code.slice("missing_runner:".length);
        msg = "Check runner `" + bin + "` is not on PATH (required by " + matched.join(", ") + ").";
      }} else if (b.code && b.code.indexOf("unconfigured_runner:") === 0) {{
        var rkey = b.code.slice("unconfigured_runner:".length);
        msg = "No runner configured for `." + rkey + "` in `project.toml` or `thread.toml` (required by " + matched.join(", ") + ").";
      }}
      blockers.push({{ code: b.code, message: msg, fix_hint: b.fix_hint, cards: matched }});
    }});
    (env.warnings || []).forEach(function (w) {{
      warnings.push(w);
    }});

    var git = swarmPreflightData.git || null;
    var autoLandOn = !swarmAutoLandCb || !!swarmAutoLandCb.checked;
    if (git) {{
      var hasTargetDirtyBlocker = false;
      var targetDirtyByCard = git.target_dirty_by_card || {{}};
      var selDirtySet = Object.create(null);
      var selDirtyPaths = [];
      selInfo.selectedList.forEach(function (ck) {{
        (targetDirtyByCard[ck] || []).forEach(function (p) {{
          if (!selDirtySet[p]) {{
            selDirtySet[p] = true;
            selDirtyPaths.push(p);
          }}
        }});
      }});
      selDirtyPaths.sort();
      var serverTargetHint = null;
      (git.blockers || []).forEach(function (b) {{
        if (b.code === "git_uncommitted_targets") {{
          serverTargetHint = b.fix_hint || null;
          return;
        }}
        var applies = !b.cards || !b.cards.length || b.cards.some(function (ck) {{ return !!selectedKeys[ck]; }});
        if (applies) blockers.push(b);
      }});
      if (selDirtyPaths.length) {{
        hasTargetDirtyBlocker = true;
        var hint = serverTargetHint || (git.can_one_click_commit
          ? ("Click 'Commit workspace changes' to commit " + (git.stageable_paths || []).length + " workspace file(s), or commit manually in Git.")
          : "Commit or stash your uncommitted changes before launching.");
        blockers.push({{
          code: "git_uncommitted_targets",
          message: "Uncommitted changes affect selected target(s) (" + summarizePathsJS(selDirtyPaths, 3) + "): isolated worktrees branch from HEAD and would miss them.",
          fix_hint: hint
        }});
      }}
      if (autoLandOn) {{
        (git.auto_land_blockers || []).forEach(function (b) {{
          if (hasTargetDirtyBlocker && b.code === "git_uncommitted_autoland") return;
          blockers.push(b);
        }});
      }} else {{
        var otherDirty = (git.stageable_paths || []).filter(function (p) {{ return !selDirtySet[p]; }});
        if (otherDirty.length) {{
          warnings.push({{
            code: "git_uncommitted_other",
            message: "Working tree has " + otherDirty.length + " unrelated uncommitted workspace file(s) (" + summarizePathsJS(otherDirty, 3) + "); isolated worktrees run from HEAD.",
            fix_hint: "Commit workspace changes if you want worktrees to include them."
          }});
        }}
        (git.warnings || []).forEach(function (w) {{
          if (w.code === "git_uncommitted_other") return;
          warnings.push(w);
        }});
      }}
    }}

    if (swarmCommitWsBtn) {{
      var canCommit = !!(git && git.can_one_click_commit);
      swarmCommitWsBtn.hidden = !canCommit;
      if (canCommit && !swarmCommitWsBtn.disabled) {{
        var nFiles = (git.stageable_paths || []).length;
        swarmCommitWsBtn.textContent = "Commit workspace (" + nFiles + ")";
      }}
    }}

    var soActive = !!(swarmSoSel && swarmSoSel.value);
    if (swarmSoExtra) swarmSoExtra.hidden = !soActive;

    var devBlockers = renderRoleModelMeta("dev");
    var refBlockers = renderRoleModelMeta("ref");
    var soBlockers = soActive ? renderRoleModelMeta("so") : [];
    devBlockers.concat(refBlockers, soBlockers).forEach(function (msg) {{
      blockers.push({{ message: msg, fix_hint: "Pick another model/driver, or click Clear cooldowns after resolving." }});
    }});
    if (soActive) {{
      var refFam = resolveSelectedModelFamily("ref");
      var soFam = resolveSelectedModelFamily("so");
      if (refFam && soFam && refFam === soFam) {{
        warnings.push({{
          message: "Second opinion resolves to the same model family (" + soFam + ") as the primary referee.",
          fix_hint: "Choose a different model family for independent cross-family retry verification."
        }});
      }}
    }}

    if (swarmClearCdBtn) swarmClearCdBtn.hidden = !swarmPreflightData.has_cooldowns;

    swarmPreflightBox.hidden = false;
    swarmPreflightList.innerHTML = "";
    if (blockers.length) {{
      swarmPreflightBox.className = "cb-swarm-preflight tone-error";
      swarmPreflightStatus.textContent = "Launch blocked (" + blockers.length + " issue" + (blockers.length === 1 ? "" : "s") + ")";
    }} else if (!Object.keys(selectedKeys).length) {{
      swarmPreflightBox.className = "cb-swarm-preflight";
      swarmPreflightStatus.textContent = "Select at least one claim to start cooking (low-priority frontier claims are unchecked by default).";
    }} else if (warnings.length) {{
      swarmPreflightBox.className = "cb-swarm-preflight tone-warning";
      swarmPreflightStatus.textContent = "Environment ready with " + warnings.length + " warning" + (warnings.length === 1 ? "" : "s");
    }} else {{
      swarmPreflightBox.className = "cb-swarm-preflight tone-success";
      var okRunners = (env.runners || []).filter(function (r) {{
        return r.found && (!r.cards || !r.cards.length || r.cards.some(function (ck) {{ return !!selectedKeys[ck]; }}));
      }}).map(function (r) {{ return r.binary; }});
      var uniqueRunners = okRunners.filter(function (v, i, a) {{ return a.indexOf(v) === i; }});
      swarmPreflightStatus.textContent = "Environment & providers ready" + (uniqueRunners.length ? (" · runners: " + uniqueRunners.join(", ")) : "");
    }}

    blockers.forEach(function (b) {{
      var el = document.createElement("div");
      el.className = "cb-swarm-pf-item is-blocker";
      var msg = document.createElement("div");
      msg.textContent = b.message;
      el.appendChild(msg);
      if (b.fix_hint) {{
        var hint = document.createElement("div");
        hint.className = "cb-swarm-pf-hint";
        hint.textContent = b.fix_hint;
        el.appendChild(hint);
      }}
      swarmPreflightList.appendChild(el);
    }});
    warnings.forEach(function (w) {{
      var el = document.createElement("div");
      el.className = "cb-swarm-pf-item is-warning";
      var msg = document.createElement("div");
      msg.textContent = w.message;
      el.appendChild(msg);
      if (w.fix_hint) {{
        var hint = document.createElement("div");
        hint.className = "cb-swarm-pf-hint";
        hint.textContent = w.fix_hint;
        el.appendChild(hint);
      }}
      swarmPreflightList.appendChild(el);
    }});

    var devEntry = swarmDevSel ? findSwarmDriver(swarmDevSel.value) : null;
    var unattendedFlag = (devEntry && devEntry.unattended_flag) ? devEntry.unattended_flag : "";
    var needsConsent = Boolean(unattendedFlag && !swarmPreflightData.allow_unattended_workers);
    if (swarmConsentBox) {{
      swarmConsentBox.hidden = !needsConsent;
      if (needsConsent && swarmConsentDetail) {{
        swarmConsentDetail.textContent = "Passes `" + unattendedFlag + "`. Saved locally in .autocrank/local.toml (not committed); revoke anytime in Settings.";
      }}
    }}

    if (swarmLaunchBtn) {{
      var consentMissing = needsConsent && !(swarmConsentChk && swarmConsentChk.checked);
      swarmLaunchBtn.disabled = blockers.length > 0 || !Object.keys(selectedKeys).length || consentMissing;
    }}
  }}

  function loadSwarmPreflight(forceRefresh) {{
    swarmPreflightLoading = true;
    evaluateSwarmPreflightUI();
    var url = "/api/swarm/preflight" + (forceRefresh ? "?refresh=1" : "");
    fetch(url, {{ headers: {{ "Accept": "application/json" }}, cache: "no-store" }})
      .then(function (r) {{ return r.ok ? r.json() : null; }})
      .then(function (data) {{
        swarmPreflightLoading = false;
        if (!data) {{
          if (swarmPreflightStatus) swarmPreflightStatus.textContent = "Preflight check failed to load.";
          if (swarmLaunchBtn) swarmLaunchBtn.disabled = false;
          return;
        }}
        swarmPreflightData = data;
        populateSwarmModelsForRole("dev");
        populateSwarmModelsForRole("ref");
        populateSwarmModelsForRole("so");
        evaluateSwarmPreflightUI();
      }})
      .catch(function () {{
        swarmPreflightLoading = false;
        if (swarmPreflightStatus) swarmPreflightStatus.textContent = "Preflight check failed to load.";
        if (swarmLaunchBtn) swarmLaunchBtn.disabled = false;
      }});
  }}

  function openSwarmModal(opts) {{
    if (!swarmModal || !swarmForm) return;
    opts = opts || {{}};
    var mode = opts.mode || "frontier";
    var cardKey = opts.cardKey || null;
    if (swarmErr) swarmErr.hidden = true;
    if (swarmConsentChk) swarmConsentChk.checked = false;
    if (swarmConsentBox) swarmConsentBox.hidden = true;

    var allBoxes = Array.from(swarmForm.querySelectorAll("input[name='swarm_target']"));
    var singleIsNonFrontier = false;
    allBoxes.forEach(function (cb) {{
      if (mode === "single") {{
        var hit = cb.value === cardKey;
        cb.checked = hit;
        if (hit && cb.getAttribute("data-frontier") === "0") singleIsNonFrontier = true;
      }} else if (mode === "non-frontier") {{
        cb.checked = false;
      }} else {{
        cb.checked = cb.getAttribute("data-frontier") === "1" && cb.getAttribute("data-priority") !== "low";
      }}
    }});
    if (swarmNfWrap) {{
      swarmNfWrap.open = (mode === "non-frontier") || (mode === "single" && singleIsNonFrontier);
    }}

    var titleText = "Cook the frontier";
    var submitText = "Start cooking";
    if (mode === "non-frontier") {{
      titleText = "Cook non-frontier claims";
      submitText = "Start cooking";
    }} else if (mode === "single") {{
      titleText = "Cook card";
      submitText = "Start cooking";
    }}
    if (swarmModalTitle) swarmModalTitle.textContent = titleText;
    if (swarmLaunchBtn) {{
      swarmLaunchBtn.setAttribute("data-launch-label", submitText);
      swarmLaunchBtn.textContent = submitText;
    }}
    updateSwarmSelectionFeedback();
    if (typeof swarmModal.showModal === "function") swarmModal.showModal();
    loadSwarmPreflight(false);
  }}

  if (swarmBtn && swarmModal) {{
    swarmBtn.addEventListener("click", function () {{
      openSwarmModal({{ mode: swarmBtn.getAttribute("data-toolbar-mode") || "frontier" }});
    }});
  }}
  if (inspCookBtn && swarmModal) {{
    inspCookBtn.addEventListener("click", function () {{
      var focusId = pinnedId || hoveredId;
      var info = focusId ? DATA.nodes[focusId] : null;
      if (!info || !info.canCook || !info.cardKey) return;
      openSwarmModal({{ mode: "single", cardKey: info.cardKey }});
    }});
  }}
  if (swarmModal) {{
    if (swarmModalClose) swarmModalClose.addEventListener("click", function () {{ swarmModal.close(); }});
    if (swarmCancelModal) swarmCancelModal.addEventListener("click", function () {{ swarmModal.close(); }});
    swarmModal.addEventListener("click", function (ev) {{
      if (ev.target === swarmModal) swarmModal.close();
    }});
    swarmModal.addEventListener("close", function () {{
      flushPendingBoardReload();
    }});
    if (swarmRecheckBtn) {{
      swarmRecheckBtn.addEventListener("click", function () {{ loadSwarmPreflight(true); }});
    }}
    function parseBoardJsonResponse(r) {{
      return r.text().then(function (txt) {{
        try {{
          return {{ ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null }};
        }} catch (_) {{
          var msg = (txt || "").trim();
          if (r.status === 403 && /csrf/i.test(msg)) {{
            msg = "Session expired after server restart. Reload the page and try again.";
          }}
          return {{ ok: r.ok, status: r.status, body: {{ error: msg || ("HTTP " + r.status) }} }};
        }}
      }});
    }}
    if (swarmClearCdBtn) {{
      swarmClearCdBtn.addEventListener("click", function () {{
        if (swarmErr) swarmErr.hidden = true;
        fetch("/api/swarm/cooldowns/clear", {{
          method: "POST",
          headers: {{ "X-Autocrank-Csrf": DATA.csrf }}
        }})
          .then(parseBoardJsonResponse)
          .then(function (res) {{
            if (!res.ok && swarmErr) {{
              swarmErr.textContent = (res.body && res.body.error) || ("Failed to clear cooldowns (HTTP " + res.status + ").");
              swarmErr.hidden = false;
            }}
            loadSwarmPreflight(true);
          }})
          .catch(function (err) {{
            if (swarmErr) {{
              swarmErr.textContent = "Failed to clear cooldowns: " + err;
              swarmErr.hidden = false;
            }}
            loadSwarmPreflight(true);
          }});
      }});
    }}
    if (swarmCommitWsBtn) {{
      swarmCommitWsBtn.addEventListener("click", function () {{
        if (swarmErr) swarmErr.hidden = true;
        swarmCommitWsBtn.disabled = true;
        swarmCommitWsBtn.textContent = "Committing…";
        fetch("/api/swarm/commit-workspace", {{
          method: "POST",
          headers: {{ "X-Autocrank-Csrf": DATA.csrf }}
        }})
          .then(parseBoardJsonResponse)
          .then(function (res) {{
            swarmCommitWsBtn.disabled = false;
            if (!res.ok) {{
              if (swarmErr) {{
                swarmErr.textContent = (res.body && res.body.error) || "Failed to commit workspace changes.";
                swarmErr.hidden = false;
              }}
            }}
            loadSwarmPreflight(false);
          }})
          .catch(function (err) {{
            swarmCommitWsBtn.disabled = false;
            if (swarmErr) {{
              swarmErr.textContent = "Network error committing workspace: " + err;
              swarmErr.hidden = false;
            }}
            loadSwarmPreflight(false);
          }});
      }});
    }}
    if (swarmAutoLandCb) {{
      swarmAutoLandCb.addEventListener("change", evaluateSwarmPreflightUI);
    }}
    if (swarmConsentChk) {{
      swarmConsentChk.addEventListener("change", evaluateSwarmPreflightUI);
    }}
    if (swarmDevSel) {{
      swarmDevSel.addEventListener("change", function () {{
        if (swarmDevModelSel) swarmDevModelSel.value = "";
        populateSwarmModelsForRole("dev");
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmRefSel) {{
      swarmRefSel.addEventListener("change", function () {{
        if (swarmRefModelSel) swarmRefModelSel.value = "";
        populateSwarmModelsForRole("ref");
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmDevModelSel) {{
      swarmDevModelSel.addEventListener("change", function () {{
        if (swarmDevModelCustom) swarmDevModelCustom.hidden = (swarmDevModelSel.value !== "__custom__");
        try {{
          if (swarmDevSel && swarmDevModelSel.value !== "__custom__") {{
            localStorage.setItem("autocrank_swarm_model:dev:" + swarmDevSel.value, swarmDevModelSel.value);
          }}
        }} catch (e) {{}}
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmRefModelSel) {{
      swarmRefModelSel.addEventListener("change", function () {{
        if (swarmRefModelCustom) swarmRefModelCustom.hidden = (swarmRefModelSel.value !== "__custom__");
        try {{
          if (swarmRefSel && swarmRefModelSel.value !== "__custom__") {{
            localStorage.setItem("autocrank_swarm_model:ref:" + swarmRefSel.value, swarmRefModelSel.value);
          }}
        }} catch (e) {{}}
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmDevModelCustom) swarmDevModelCustom.addEventListener("input", evaluateSwarmPreflightUI);
    if (swarmRefModelCustom) swarmRefModelCustom.addEventListener("input", evaluateSwarmPreflightUI);
    if (swarmSoSel) {{
      swarmSoSel.addEventListener("change", function () {{
        if (swarmSoModelSel) swarmSoModelSel.value = "";
        populateSwarmModelsForRole("so");
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmSoModelSel) {{
      swarmSoModelSel.addEventListener("change", function () {{
        if (swarmSoModelCustom) swarmSoModelCustom.hidden = (swarmSoModelSel.value !== "__custom__");
        try {{
          if (swarmSoSel && swarmSoSel.value && swarmSoModelSel.value !== "__custom__") {{
            localStorage.setItem("autocrank_swarm_model:so:" + swarmSoSel.value, swarmSoModelSel.value);
          }}
        }} catch (e) {{}}
        evaluateSwarmPreflightUI();
      }});
    }}
    if (swarmSoModelCustom) swarmSoModelCustom.addEventListener("input", evaluateSwarmPreflightUI);
    if (swarmForm) {{
      swarmForm.addEventListener("change", function (ev) {{
        if (ev.target && ev.target.name === "swarm_target") evaluateSwarmPreflightUI();
      }});
    }}
  }}
  if (swarmForm) {{
    swarmForm.addEventListener("submit", function (ev) {{
      ev.preventDefault();
      var checked = Array.from(swarmForm.querySelectorAll("input[name='swarm_target']:checked")).map(function (cb) {{
        var parts = cb.value.split("/");
        return {{ thread: parts[0], card: parts.slice(1).join("/") }};
      }});
      if (!checked.length) {{
        if (swarmErr) {{ swarmErr.textContent = "Select at least one claim."; swarmErr.hidden = false; }}
        return;
      }}
      var depConflict = findAncestorDescendantConflict(checked.map(function (c) {{ return c.thread + "/" + c.card; }}));
      if (depConflict) {{
        if (swarmErr) {{ swarmErr.textContent = depConflict; swarmErr.hidden = false; }}
        return;
      }}
      if (swarmErr) swarmErr.hidden = true;
      var idleSubmitLabel = (swarmLaunchBtn && swarmLaunchBtn.getAttribute("data-launch-label")) || "Start cooking";
      if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = true; swarmLaunchBtn.textContent = "Cooking…"; }}
      var devModelVal = getSelectedModelValue(swarmDevModelSel, swarmDevModelCustom);
      var refModelVal = getSelectedModelValue(swarmRefModelSel, swarmRefModelCustom);
      var soDrvVal = (swarmSoSel && swarmSoSel.value) ? swarmSoSel.value : null;
      var soModelVal = soDrvVal ? getSelectedModelValue(swarmSoModelSel, swarmSoModelCustom) : null;
      var soEffVal = (soDrvVal && swarmSoEffSel) ? swarmSoEffSel.value : null;
      var payload = {{
        targets: checked,
        dev_driver: swarmDevSel.value,
        referee_driver: swarmRefSel.value,
        dev_model: devModelVal,
        referee_model: refModelVal,
        dev_effort: swarmDevEffSel.value,
        referee_effort: swarmRefEffSel.value,
        second_opinion_driver: soDrvVal,
        second_opinion_model: soModelVal,
        second_opinion_effort: soEffVal,
        max_steps: parseInt(document.getElementById("cb-swarm-steps").value, 10) || 3,
        step_timeout_mins: parseInt(swarmTimeoutInput ? swarmTimeoutInput.value : "10", 10) || 10,
        concurrency: parseInt(document.getElementById("cb-swarm-conc").value, 10) || 3,
        auto_land: !!document.getElementById("cb-swarm-autoland").checked,
        allow_unattended: !!(swarmConsentChk && swarmConsentBox && !swarmConsentBox.hidden && swarmConsentChk.checked)
      }};
      function readJsonResponse(r) {{
        return r.text().then(function (txt) {{
          try {{
            return {{ ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null }};
          }} catch (_) {{
            var msg = (txt || "").trim();
            if (r.status === 403 && /csrf/i.test(msg)) {{
              msg = "Session token expired (server restarted) — refresh the page and try again.";
            }}
            return {{ ok: r.ok, status: r.status, body: {{ error: msg || ("HTTP " + r.status) }} }};
          }}
        }});
      }}
      fetch("/api/swarm/start", {{
        method: "POST",
        headers: {{
          "Content-Type": "application/json",
          "X-Autocrank-Csrf": DATA.csrf
        }},
        body: JSON.stringify(payload)
      }})
        .then(readJsonResponse)
        .then(function (res) {{
          if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = idleSubmitLabel; }}
          if (!res.ok) {{
            if (swarmErr) {{ swarmErr.textContent = (res.body && res.body.error) || "Failed to start cook run."; swarmErr.hidden = false; }}
            return;
          }}
          if (swarmModal && swarmModal.open) swarmModal.close();
          swarmWasActive = true;
          renderSwarmState(res.body);
          scheduleSwarmPoll();
        }})
        .catch(function (err) {{
          if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = idleSubmitLabel; }}
          if (swarmErr) {{ swarmErr.textContent = "Launch failed: " + err; swarmErr.hidden = false; }}
        }});
    }});
  }}
  window.autocrankBoardSaveRestore = saveRestoreState;
  window.autocrankBoardOnSwarmUpdate = function (next) {{
    if (!next) {{
      swarmSelectedKey = null;
      bottomTab = "preview";
      swarmLogsOpen = false;
    }}
    renderSwarmState(next);
    if (!next) flushPendingBoardReload();
  }};
  if (swarmDiffToggleBtn) {{
    swarmDiffToggleBtn.addEventListener("click", function () {{
      swarmDiffOpen = !swarmDiffOpen;
      if (swarmReviewDiff) swarmReviewDiff.hidden = !swarmDiffOpen;
      swarmDiffToggleBtn.textContent = swarmDiffOpen ? "Hide diff" : "Inspect diff";
    }});
  }}
  function setSwarmLandBusy(busy) {{
    [swarmLandBtn, swarmRevLandBtn].forEach(function (b) {{
      if (!b) return;
      b.disabled = busy;
      b.textContent = busy ? "Landing…" : "Land branch";
    }});
  }}
  function readSwarmJson(r) {{
    return r.text().then(function (txt) {{
      try {{
        return {{ ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null }};
      }} catch (_) {{
        var msg = (txt || "").trim();
        if (r.status === 403 && /csrf/i.test(msg)) {{
          msg = "Session expired after server restart. Reload the page and try again.";
        }}
        return {{ ok: r.ok, status: r.status, body: {{ error: msg || ("HTTP " + r.status) }} }};
      }}
    }});
  }}
  function reportSwarmDrawerError(msg) {{
    if (swarmFidelityOut) {{
      swarmFidelityOut.hidden = false;
      swarmFidelityOut.textContent = "Error: " + (msg || "Request failed.");
      return;
    }}
    var metaEl = document.getElementById("swarm-strip-meta");
    if (metaEl) metaEl.textContent = "Error: " + (msg || "Request failed.");
  }}
  function runSwarmLand() {{
    if (!swarmRun || !swarmSelectedKey) return;
    var cardObj = swarmRun.cards.find(function (c) {{ return c.key === swarmSelectedKey; }});
    if (!cardObj) return;
    setSwarmLandBusy(true);
    var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/land/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
    fetch(url, {{ method: "POST", headers: {{ "X-Autocrank-Csrf": DATA.csrf }} }})
      .then(readSwarmJson)
      .then(function (res) {{
        setSwarmLandBusy(false);
        if (res.ok) {{
          renderSwarmState(res.body);
          saveRestoreState();
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          window.location.reload();
        }} else {{
          if (res.body && res.body.run) renderSwarmState(res.body.run);
          reportSwarmDrawerError((res.body && res.body.error) || ("Land failed (HTTP " + res.status + ")."));
        }}
      }})
      .catch(function (err) {{
        setSwarmLandBusy(false);
        reportSwarmDrawerError("Land failed: " + err);
      }});
  }}
  if (swarmLandBtn) swarmLandBtn.addEventListener("click", runSwarmLand);
  if (swarmRevLandBtn) swarmRevLandBtn.addEventListener("click", runSwarmLand);
  if (swarmFidelityBtn) {{
    swarmFidelityBtn.addEventListener("click", function () {{
      if (!swarmRun || !swarmSelectedKey) return;
      var cardObj = swarmRun.cards.find(function (c) {{ return c.key === swarmSelectedKey; }});
      if (!cardObj) return;
      swarmFidelityBtn.disabled = true;
      swarmFidelityBtn.textContent = "Checking…";
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/fidelity/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      fetch(url, {{
        method: "POST",
        headers: {{
          "X-Autocrank-Csrf": DATA.csrf,
          "Content-Type": "application/json"
        }},
        body: "{{}}"
      }})
        .then(readSwarmJson)
        .then(function (res) {{
          if (res.ok && res.body) {{
            renderSwarmState(res.body);
          }} else {{
            if (res.body && res.body.run) renderSwarmState(res.body.run);
            else {{
              swarmFidelityBtn.disabled = false;
              swarmFidelityBtn.textContent = "Check fidelity";
            }}
            reportSwarmDrawerError((res.body && res.body.error) || ("Fidelity check failed (HTTP " + res.status + ")."));
          }}
        }})
        .catch(function (err) {{
          swarmFidelityBtn.disabled = false;
          swarmFidelityBtn.textContent = "Check fidelity";
          reportSwarmDrawerError("Fidelity check failed: " + err);
        }});
    }});
  }}
  function setSwarmDiscardBusy(busy) {{
    [swarmDiscardBtn, swarmRevDiscardBtn].forEach(function (b) {{
      if (b) b.disabled = busy;
    }});
  }}
  function runSwarmDiscard() {{
    if (!swarmRun || !swarmSelectedKey) return;
    var cardObj = swarmRun.cards.find(function (c) {{ return c.key === swarmSelectedKey; }});
    if (!cardObj) return;
    setSwarmDiscardBusy(true);
    var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/discard/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
    fetch(url, {{ method: "POST", headers: {{ "X-Autocrank-Csrf": DATA.csrf }} }})
      .then(readSwarmJson)
      .then(function (res) {{
        setSwarmDiscardBusy(false);
        if (res.ok && res.body) {{
          renderSwarmState(res.body);
        }} else {{
          reportSwarmDrawerError((res.body && res.body.error) || ("Discard failed (HTTP " + res.status + ")."));
        }}
      }})
      .catch(function (err) {{
        setSwarmDiscardBusy(false);
        reportSwarmDrawerError("Discard failed: " + err);
      }});
  }}
  if (swarmDiscardBtn) swarmDiscardBtn.addEventListener("click", runSwarmDiscard);
  if (swarmRevDiscardBtn) swarmRevDiscardBtn.addEventListener("click", runSwarmDiscard);

  syncRefLights();
  scheduleRefPoll();
  if (swarmRun) {{
    renderSwarmState(swarmRun);
    scheduleSwarmPoll();
  }}
  window.addEventListener("resize", fitBoard);
}})();
</script>"##,
        n_threads = ws.threads.len(),
        cc = layout.card_count,
        ec = layout.edge_count,
        bc = layout.blocker_count,
        fc = layout.frontier_count,
    );

    let title = if is_workspace {
        format!("Crank Board — {} (all threads)", ws.config.name)
    } else {
        format!("Crank Board — {}", active_thread.slug)
    };
    page_shell(ws, active_thread, "graph", &title, chrome, &body_inner)
}
