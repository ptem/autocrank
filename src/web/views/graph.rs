use super::shell::{
    AccessMode, PageChrome, badge_class, card_kind_code, page_shell, render_driver_options,
    render_live_chip, render_priority_badge, render_status_chip,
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
                && seen.insert(format!("sus:{sid}#{ex}"))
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

            let mut seen_inherited: BTreeSet<String> = BTreeSet::new();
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
      <a href="/t/{t}/c/{c}" class="btn-link small">Inspect &amp; sign off</a>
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

struct BoardNodesRender<'a> {
    nodes_html: String,
    meta_map: BTreeMap<String, serde_json::Value>,
    frontier_claims: Vec<(&'a crate::graph::GraphNode, bool)>,
    non_frontier_claims: Vec<(&'a crate::graph::GraphNode, Vec<String>, bool)>,
}

fn render_board_lanes_and_edges(
    layout: &crate::graph::DagLayout,
    shift_x: f64,
    shift_y: f64,
) -> (String, String) {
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
    (lanes_html, edges_svg)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal board node HTML and metadata serializer"
)]
fn render_board_nodes_and_meta<'a>(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    layout: &'a crate::graph::DagLayout,
    shift_x: f64,
    shift_y: f64,
    is_workspace: bool,
    mode: AccessMode,
    active_refs: Option<&BTreeMap<String, String>>,
    active_details: Option<&BTreeMap<String, crate::web::state::ActiveJobInfo>>,
    show_full_slugs: bool,
) -> BoardNodesRender<'a> {
    let mut nodes_html = String::new();
    let mut meta_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();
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
                r#"<div class="cb-node cb-source st-{st_tone}{sus_cls}" role="group" data-id="{id_esc}" data-role="source" data-source-id="{sid_attr}" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-src">SRC</span>{pages_html}</span>
    <span class="slot-top-right"><span class="slot-status-wrap">{chip_html}</span><a class="cb-open-link" href="{href_esc}" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a></span>
  </div>
  <button type="button" class="cb-card-title slot-title-1" aria-pressed="false">{title_esc}</button>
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
                let eff_display = if n.raw_priority == CardPriority::High
                    || (n.effective_priority == CardPriority::High && n.needs_proof_work)
                {
                    CardPriority::High
                } else if n.effective_priority == CardPriority::Low {
                    CardPriority::Low
                } else {
                    CardPriority::Normal
                };
                render_priority_badge(n.raw_priority, eff_display, "Low frontier priority")
            } else {
                String::new()
            };
            let lock_icon = if n.statement_lock_broken {
                r#"<span class="c-lock is-err" title="Statement lock broken">&#x1F513;</span>"#
            } else if n.statement_locked {
                r#"<span class="c-lock" title="Statement locked">&#x1F512;</span>"#
            } else {
                ""
            };
            let static_chip_html = render_status_chip(st_tone, &n.quiet_code, n.human_verified);
            let (chip_html, static_chip_attr) = if is_ref_running {
                let stage = live_det.map_or("REF", |d| d.stage_code.as_str());
                (
                    render_live_chip(stage),
                    format!(r#" data-static-chip="{}""#, escape_html(&static_chip_html)),
                )
            } else {
                (static_chip_html, String::new())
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
                r#"<div class="{ncls}" role="group" data-id="{id_esc}" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}"{static_chip_attr} data-foot-left="{s_fl}" data-foot-left-err="{s_fl_err}" data-foot-right="{s_fr}" data-foot-right-tone="{s_fr_tone}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left">{thread_prefix}<span class="c-kind">{kind_lbl}</span>{frontier_pill}{prio_pill}{lock_icon}</span>
    <span class="slot-top-right"><span class="slot-status-wrap">{chip_html}</span><a class="cb-open-link" href="{href_esc}" draggable="false" title="Open in Workbench" aria-label="Open card">&#8599;</a></span>
  </div>
  <button type="button" class="cb-card-title slot-title-2" aria-pressed="false">{title_esc}</button>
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

    BoardNodesRender {
        nodes_html,
        meta_map,
        frontier_claims,
        non_frontier_claims,
    }
}

fn collect_board_dead_ends(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    mode: AccessMode,
    meta_map: &mut BTreeMap<String, serde_json::Value>,
) -> Vec<serde_json::Value> {
    let is_workspace = matches!(scope, GraphScope::Workspace);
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
    dead_ends_json
}

fn render_board_swarm_modal(
    frontier_claims: &[(&crate::graph::GraphNode, bool)],
    non_frontier_claims: &[(&crate::graph::GraphNode, Vec<String>, bool)],
    cli_dev_drivers: &[(&str, &DriverConfig)],
    runnable: &[(&str, &DriverConfig)],
    eff_settings: Option<&crate::settings::EffectiveSettings>,
) -> String {
    let mut frontier_checklist_html = String::new();
    for (fc, has_fp) in frontier_claims {
        let ck = format!("{}/{}", fc.thread, fc.slug);
        let fp_flag = if *has_fp { "1" } else { "0" };
        let prio_str = fc.effective_priority.label();
        let checked_attr = if fc.effective_priority == CardPriority::Low {
            ""
        } else {
            " checked"
        };
        let prio_badge_raw = render_priority_badge(
            fc.raw_priority,
            fc.effective_priority,
            "Low frontier priority (unchecked by default)",
        );
        let prio_badge = if prio_badge_raw.is_empty() {
            String::new()
        } else {
            format!(" {prio_badge_raw}")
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
    for (nfc, open_up, has_fp) in non_frontier_claims {
        let ck = format!("{}/{}", nfc.thread, nfc.slug);
        let fp_flag = if *has_fp { "1" } else { "0" };
        let prio_str = nfc.effective_priority.label();
        let prio_badge_raw = render_priority_badge(
            nfc.raw_priority,
            nfc.effective_priority,
            "Low frontier priority",
        );
        let prio_badge = if prio_badge_raw.is_empty() {
            String::new()
        } else {
            format!(" {prio_badge_raw}")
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

    let def_dev = eff_settings
        .and_then(|s| s.default_dev_driver.as_deref())
        .unwrap_or("");
    let mut dev_opts = String::new();
    for (name, _) in cli_dev_drivers {
        let sel = if *name == def_dev { " selected" } else { "" };
        dev_opts.push_str(&format!(
            r#"<option value="{n}"{sel}>{n} (CLI)</option>"#,
            n = escape_html(name)
        ));
    }
    let def_ref = eff_settings
        .and_then(|s| s.default_referee_driver.as_deref())
        .unwrap_or("");
    let ref_opts_sw = render_driver_options(runnable, def_ref);
    let so_opts_sw = format!(
        r#"<option value="" selected>Disabled (primary referee only)</option>{}"#,
        render_driver_options(runnable, "")
    );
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
        .map(|s| s.default_dev_effort)
        .unwrap_or(crate::model::EffortLevel::High);
    let def_ref_eff = eff_settings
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
}

fn render_board_datalist_opts(
    layout: &crate::graph::DagLayout,
    dead_ends_json: &[serde_json::Value],
) -> String {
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
    for d in dead_ends_json {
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
    datalist_opts
}

fn render_board_footer_and_modals(
    has_live: bool,
    mode: AccessMode,
    runnable: &[(&str, &DriverConfig)],
    default_ref_driver: Option<&str>,
    has_cookable_cli: bool,
    swarm_modal_html: &str,
) -> String {
    let ref_action_html = if has_live {
        if !runnable.is_empty() {
            let ref_opts = render_driver_options(runnable, default_ref_driver.unwrap_or(""));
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

    let live_ref_legend = if has_live {
        r#"<span><i class="cb-ref-light is-on cb-legend-light" aria-hidden="true"></i>Referee running</span>"#
    } else {
        ""
    };
    let insp_cook_btn_html = if has_cookable_cli {
        r#"<button type="button" id="cb-insp-cook-btn" hidden>Cook card</button>"#
    } else {
        ""
    };
    let footer_tabs_html = if has_live {
        r#"<div id="cb-footer-tabs" class="cb-footer-tabs" role="tablist" aria-label="Bottom panel view" hidden><button type="button" id="cb-tab-preview" class="cb-footer-tab active" role="tab" aria-selected="true" data-bottom-tab="preview">Info</button><button type="button" id="cb-tab-logs" class="cb-footer-tab" role="tab" aria-selected="false" data-bottom-tab="logs"><span id="cb-tab-logs-dot" class="cb-tab-dot" aria-hidden="true"></span><span>Logs</span><span id="cb-tab-logs-count" class="cb-tab-count"></span></button></div>"#
    } else {
        ""
    };
    let swarm_bar_meta_html = if has_live {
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
    let swarm_drawer_html = if has_live {
        r#"<div id="cb-swarm-drawer" class="cb-swarm-drawer" role="tabpanel" aria-label="Cook logs" hidden>
  <div id="cb-swarm-log-pane" class="cb-swarm-log-pane">
    <div id="cb-swarm-drawer-err" class="cb-swarm-drawer-err small t-err" role="alert" hidden></div>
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
        r#"<div id="cb-drawer-sash" class="cb-drawer-sash" role="separator" aria-orientation="horizontal" aria-label="Resize preview drawer" title="Drag up to resize preview &middot; double-click to toggle"></div>"#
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
    let ref_log_modal_html = if has_live {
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

    format!(
        r##"  <div class="cb-footer-wrap">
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
  {swarm_modal_html}"##
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal board toolbar and canvas HUD renderer"
)]
fn render_board_toolbar_and_hud(
    ws: &Workspace,
    slug_esc: &str,
    is_workspace: bool,
    mode: AccessMode,
    layout: &crate::graph::DagLayout,
    dead_ends_json: &[serde_json::Value],
    has_cookable_cli: bool,
    frontier_count_cookable: usize,
    non_frontier_count_cookable: usize,
    swarm_active_now: bool,
) -> (String, String) {
    let swarm_btn = if has_cookable_cli {
        let (btn_cls, tb_mode, idle_lbl, title_txt) = if frontier_count_cookable > 0 {
            (
                r#" class="primary""#,
                "frontier",
                format!("Cook ({frontier_count_cookable})"),
                "Cook frontier claims in parallel isolated git worktrees",
            )
        } else {
            (
                "",
                "non-frontier",
                format!("Cook ({non_frontier_count_cookable})"),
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
    let extra_stats = if layout.signoff_count > 0 {
        format!(" &middot; {} sign-off", layout.signoff_count)
    } else {
        String::new()
    };
    let datalist_opts = render_board_datalist_opts(layout, dead_ends_json);
    let toolbar_html = format!(
        r#"  <div class="cb-toolbar">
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
  </div>"#,
        n_threads = ws.threads.len(),
        cc = layout.card_count,
        ec = layout.edge_count,
        bc = layout.blocker_count,
        fc = layout.frontier_count,
    );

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
    let dead_hud_btn = if !dead_ends_json.is_empty() {
        format!(
            r#"<button type="button" id="cb-dead-btn" class="cb-hud-btn" aria-pressed="false" title="Toggle pruned dead-end approaches (D)"><span class="hud-led" aria-hidden="true"></span><span><span class="hk">D</span>ead ends ({})</span></button>"#,
            dead_ends_json.len(),
        )
    } else {
        String::new()
    };
    let hud_html = format!(
        r#"    <div id="cb-canvas-hud" class="cb-canvas-hud" role="toolbar" aria-label="Canvas display controls">
      <button type="button" id="cb-frontier-btn" class="cb-hud-btn" aria-pressed="false" title="Highlight &amp; frame unblocked next-step frontier (F, or hold Ctrl to peek)"><span class="hud-led" aria-hidden="true"></span><span><span class="hk">F</span>rontier ({fc})</span></button>
      {src_hud_btn}
      {dead_hud_btn}
      <div class="vsep" style="height:14px" aria-hidden="true"></div>
      <div class="cb-hud-zoom" role="group" aria-label="Zoom controls">
        <button type="button" id="cb-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="cb-zoom-fit" title="Fit board to view (0)"><span id="cb-zoom-pct" class="mono">100%</span></button>
        <button type="button" id="cb-zoom-in" title="Zoom in">+</button>
      </div>
    </div>"#,
        fc = layout.frontier_count,
    );

    (toolbar_html, hud_html)
}

/// Optional live controls passed to the Crank Board in local-edit mode.
pub struct GraphLiveControls<'a> {
    pub drivers: &'a DriversFile,
    pub active_referees: &'a BTreeMap<String, String>,
    pub active_details: &'a BTreeMap<String, crate::web::state::ActiveJobInfo>,
    pub swarm_snapshot: Option<&'a crate::swarm::SwarmRunSnapshot>,
}

/// Deterministic "Crank Board" layered topological DAG audit view (`/t/{thread}/graph` and `/graph`).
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

    let (lanes_html, edges_svg) = render_board_lanes_and_edges(&layout, shift_x, shift_y);
    let BoardNodesRender {
        nodes_html,
        mut meta_map,
        mut frontier_claims,
        mut non_frontier_claims,
    } = render_board_nodes_and_meta(
        ws,
        active_thread,
        ws_eval,
        &layout,
        shift_x,
        shift_y,
        is_workspace,
        mode,
        active_refs,
        active_details,
        show_full_slugs,
    );
    let card_ancestors = compute_card_ancestors(ws);
    let dead_ends_json = collect_board_dead_ends(ws, ws_eval, scope, mode, &mut meta_map);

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
            "minX": layout.min_x + shift_x,
            "minY": layout.min_y + shift_y,
            "maxX": layout.max_x + shift_x,
            "maxY": layout.max_y + shift_y,
        },
        "allBounds": {
            "minX": 72.0,
            "minY": 92.0,
            "maxX": stage_w - 72.0,
            "maxY": stage_h - 92.0,
        }
    });
    let payload_json = crate::web::state::json_for_script(&payload);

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
    let has_cookable_cli = live_ctx.is_some() && !cli_dev_drivers.is_empty() && total_cookable > 0;
    let swarm_active_now = live_ctx
        .as_ref()
        .and_then(|ctx| ctx.swarm_snapshot)
        .is_some_and(|s| s.active);
    let (toolbar_html, hud_html) = render_board_toolbar_and_hud(
        ws,
        &slug_esc,
        is_workspace,
        mode,
        &layout,
        &dead_ends_json,
        has_cookable_cli,
        frontier_claims.len(),
        non_frontier_claims.len(),
        swarm_active_now,
    );

    let swarm_modal_html = if has_cookable_cli {
        render_board_swarm_modal(
            &frontier_claims,
            &non_frontier_claims,
            &cli_dev_drivers,
            &runnable,
            eff_settings.as_ref(),
        )
    } else {
        String::new()
    };
    let footer_and_modals_html = render_board_footer_and_modals(
        live_ctx.is_some(),
        mode,
        &runnable,
        default_ref_driver.as_deref(),
        has_cookable_cli,
        &swarm_modal_html,
    );

    let empty_hint = if layout.card_count == 0 {
        r#"<div class="cb-empty">No active cards in this view yet. Add a card from the Workbench or CLI (<code>autocrank new-card</code>).</div>"#
    } else {
        ""
    };
    let board_swarm_tag = if mode.is_read_only() {
        ""
    } else {
        "\n<script src=\"/assets/js/board-swarm-preflight.js\" defer></script>\n<script src=\"/assets/js/board-swarm.js\" defer></script>"
    };
    let title = if is_workspace {
        format!("Crank Board — {} (all threads)", ws.config.name)
    } else {
        format!("Crank Board — {}", active_thread.slug)
    };
    let title_esc = escape_html(&title);
    let body_inner = format!(
        r##"<main class="cb-shell">
  <h1 class="sr-only">{title_esc}</h1>
{toolbar_html}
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
{hud_html}
  </div>
{footer_and_modals_html}
</main>
<script type="application/json" id="cb-board-data">{payload_json}</script>
<script src="/assets/js/board-layers.js" defer></script>
<script src="/assets/js/board-overlays.js" defer></script>
<script src="/assets/js/board.js" defer></script>{board_swarm_tag}"##,
    );

    page_shell(ws, active_thread, "graph", &title, chrome, &body_inner)
}
