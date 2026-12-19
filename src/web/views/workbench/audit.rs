use super::super::ui::render_driver_options;
use super::ClaimPaneCtx;
use super::center::render_lock_statement_forms;
use super::checks::{render_card_lifecycle_controls, render_claim_verify_and_manual_forms};
use crate::audit::{FamilyCoverage, summarize_card_referee_audit};
use crate::markdown::escape_html;
use crate::merkle::{current_check_file_hashes, parse_card_ref};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;

fn format_taint_entry_html(ctx: &ClaimPaneCtx<'_>, entry: &TaintEntry) -> String {
    if let Some((ref sid, ref ex)) = entry.excerpt_ref {
        let ex_ref = format!("{sid}#{ex}");
        let via_tag = if !entry.direct {
            entry
                .origin
                .as_deref()
                .map(|o| {
                    format!(
                        r#" <span class="muted">(via <code>{}</code>)</span>"#,
                        escape_html(o)
                    )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let is_static = ctx.mode.is_static_export();
        let thread_opt = (!is_static).then_some(ctx.td.slug.as_str());
        let from_card = format!("{}/{}", ctx.td.slug, ctx.cid_raw);
        let from_opt = (!is_static).then_some(from_card.as_str());
        if entry.category == TaintCategory::Structural {
            let lib_t_q = ctx.lib_thread_query();
            let href = if ctx.ws.library.index.sources.contains_key(sid.as_str()) {
                format!("/library/{}{lib_t_q}", escape_html(sid))
            } else {
                format!("/library{lib_t_q}")
            };
            format!(
                r#"Missing excerpt: <a href="{href}">{r}</a>{via_tag}"#,
                r = escape_html(&ex_ref)
            )
        } else if entry.category == TaintCategory::SuspectSource {
            let eff = ctx.ws.library.effective_excerpt_status(sid, ex);
            let tab_opt = (!is_static && !eff.is_verified()).then_some("verify");
            let href = crate::web::urls::library_excerpt_url_with_opts(
                sid, ex, thread_opt, tab_opt, from_opt,
            );
            format!(
                r#"<strong>Suspect excerpt:</strong> <a href="{href}">{r}</a>{via_tag}"#,
                href = escape_html(&href),
                r = escape_html(&ex_ref)
            )
        } else {
            let eff = ctx.ws.library.effective_excerpt_status(sid, ex);
            let kind_lbl = match eff {
                crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                    "Invalid excerpt receipt"
                }
                crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => "Modified excerpt",
                crate::library::EffectiveExcerptStatus::MissingReceipt => "Unreceipted excerpt",
                crate::library::EffectiveExcerptStatus::OcrUnverified => "OCR excerpt",
                crate::library::EffectiveExcerptStatus::Draft
                | crate::library::EffectiveExcerptStatus::Missing
                | crate::library::EffectiveExcerptStatus::Verified => "Draft excerpt",
            };
            let tab_opt = (!is_static && !eff.is_verified()).then_some("verify");
            let href = crate::web::urls::library_excerpt_url_with_opts(
                sid, ex, thread_opt, tab_opt, from_opt,
            );
            format!(
                r#"{kind_lbl}: <a href="{href}">{r}</a>{via_tag}"#,
                href = escape_html(&href),
                r = escape_html(&ex_ref)
            )
        }
    } else if entry.kind == TaintKind::UpstreamStatus
        && let Some(rest) = entry.message.strip_prefix("upstream ")
    {
        let dep_raw = rest.split_whitespace().next().unwrap_or("");
        let (dep_t, dep_c) = entry
            .origin
            .as_deref()
            .map(|o| parse_card_ref(&ctx.td.slug, o))
            .unwrap_or_else(|| parse_card_ref(&ctx.td.slug, dep_raw));
        let dep_title = ctx
            .ws
            .threads
            .get(dep_t)
            .and_then(|ot| ot.claims.get(dep_c))
            .map_or(dep_raw, |c| c.frontmatter.title.as_str());
        let prefix = if dep_t != ctx.td.slug {
            format!("<code>{}/</code> ", escape_html(dep_t))
        } else {
            String::new()
        };
        let reason_raw = rest.trim_start_matches(dep_raw).trim();
        let reason_inner = reason_raw
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(reason_raw);
        format!(
            r#"Upstream: {prefix}<a href="/t/{dt_slug}/c/{did}">{dt}</a> ({reason})"#,
            dt_slug = escape_html(dep_t),
            did = escape_html(dep_c),
            dt = escape_html(dep_title),
            reason = escape_html(reason_inner)
        )
    } else if let Some((prefix, sid)) = entry.message.split_once(" source: ") {
        let lib_t_q = ctx.lib_thread_query();
        let href = if ctx.ws.library.index.sources.contains_key(sid) {
            format!("/library/{}{lib_t_q}", escape_html(sid))
        } else {
            format!("/t/{}/ledger", ctx.slug)
        };
        format!(
            r#"{p} source: <a href="{href}">{s}</a>"#,
            p = escape_html(prefix),
            s = escape_html(sid)
        )
    } else {
        escape_html(&entry.message)
    }
}

pub(super) fn render_blockers_and_signoffs(ctx: &ClaimPaneCtx<'_>) -> (String, usize) {
    let st = ctx.st;
    let ref_rec = ctx.ref_rec();
    let mut blocker_items: Vec<(bool, String)> = Vec::new();
    if st.statement_lock_broken {
        blocker_items.push((
            true,
            "Statement lock broken: statement was modified while locked. Revert or unlock below."
                .into(),
        ));
    }
    if st.state == EpistemicState::Falsified {
        if st.referee_current
            && let Some(r) = ref_rec
            && r.verdict == RefereeVerdict::Fail
        {
            let detail = r
                .lead_finding(160)
                .map(|l| escape_html(&l))
                .unwrap_or_else(|| "blind referee returned FAIL on the current revision.".into());
            blocker_items.push((
                true,
                format!(
                    r#"<strong>Referee FAIL:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button>"#
                ),
            ));
        } else {
            blocker_items.push((
                true,
                "Card is falsified (failed check or FAIL referee verdict).".into(),
            ));
        }
    } else if st.has_failed_check {
        blocker_items.push((true, "A bound check failed on the current revision.".into()));
    }
    if st.check_modified_since_referee {
        blocker_items.push((
            false,
            "Check script modified since last blind referee pass — re-audit check script.".into(),
        ));
    }
    if ctx.doc.frontmatter.kind == CardKind::Claim {
        if st.state == EpistemicState::Stale {
            blocker_items.push((
                false,
                "Edited since last verdict; rerun checks and referee.".into(),
            ));
        } else if st.state == EpistemicState::RefereeGap {
            match ref_rec {
                Some(r) if r.is_precheck() => {
                    let detail = r
                        .lead_finding(160)
                        .map(|l| escape_html(&l))
                        .unwrap_or_else(|| "deterministic pre-check blocked this card.".into());
                    blocker_items.push((
                        false,
                        format!(
                            r#"<strong>Pre-check blocked:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Details &darr;</button><div class="rr-blocker-cue">Fix the pre-check issue in this card before running a blind referee.</div>"#
                        ),
                    ));
                }
                Some(r) => {
                    let detail = r
                        .lead_finding(160)
                        .map(|l| escape_html(&l))
                        .unwrap_or_else(|| "referee flagged a gap on the current revision.".into());
                    blocker_items.push((
                        false,
                        format!(
                            r#"<strong>Referee gap:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button><div class="rr-blocker-cue">Expand <code>## Proof</code>, split a helper lemma into <code>deps</code>, pin a verified <code>#excerpt</code>, or waive via human sign-off.</div>"#
                        ),
                    ));
                }
                None => {
                    blocker_items.push((
                        false,
                        r#"<strong>Referee gap:</strong> Open gap on the current revision.<div class="rr-blocker-cue">Expand <code>## Proof</code>, split a helper lemma into <code>deps</code>, or pin a verified <code>#excerpt</code> before re-running.</div>"#.into(),
                    ));
                }
            }
        } else if st.state == EpistemicState::RefereeAbstain {
            let detail = ref_rec
                .and_then(|r| r.lead_finding(160))
                .map(|l| escape_html(&l))
                .unwrap_or_else(|| {
                    "referee abstained because the claim could not be verified from the packet alone."
                        .into()
                });
            blocker_items.push((
                false,
                format!(
                    r#"<strong>Referee ABSTAIN:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button><div class="rr-blocker-cue">Add missing context/definitions/checks, or verify directly with a written human sign-off note.</div>"#
                ),
            ));
        } else if !st.referee_current && !st.human_current && st.state != EpistemicState::Falsified
        {
            blocker_items.push((false, "No referee pass on the current revision yet.".into()));
        }
    }

    let mut signoff_items: Vec<String> = Vec::new();
    let mut caveat_items: Vec<String> = Vec::new();
    for entry in &st.taint_entries {
        if entry.kind == TaintKind::StatementLockBroken
            || (entry.kind == TaintKind::FormalCheckModified && st.check_modified_since_referee)
            || (entry.kind == TaintKind::OpenRefereeGap && st.state == EpistemicState::RefereeGap)
            || (entry.kind == TaintKind::AbstainSignoffNoteRequired
                && st.state == EpistemicState::RefereeAbstain)
        {
            continue;
        }
        let html = format_taint_entry_html(ctx, entry);
        match entry.category {
            TaintCategory::Structural => {
                let is_err = entry.message.starts_with("missing ")
                    || entry.message.starts_with("undefined ");
                blocker_items.push((is_err, html));
            }
            TaintCategory::SuspectSource => {
                blocker_items.push((true, html));
            }
            TaintCategory::HumanSignoff => {
                if !signoff_items.contains(&html) {
                    signoff_items.push(html);
                }
            }
            TaintCategory::Caveat => {
                if !caveat_items.contains(&html) {
                    caveat_items.push(html);
                }
            }
        }
    }

    let mut blockers_block = if blocker_items.is_empty() {
        String::new()
    } else {
        let rows: String = blocker_items
            .iter()
            .map(|(is_err, html)| {
                format!(
                    r#"<div class="rr-blocker-line{cls}">{html}</div>"#,
                    cls = if *is_err { " err" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<div class="rr-pinned-blockers">
  <div class="rr-head-row"><h2>Blockers</h2><span class="tabular">{n}</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = blocker_items.len(),
        )
    };
    if !signoff_items.is_empty() {
        let rows: String = signoff_items
            .iter()
            .map(|html| format!(r#"<div class="rr-signoff-line">{html}</div>"#))
            .collect();
        blockers_block.push_str(&format!(
            r#"<div class="rr-pinned-signoff">
  <div class="rr-head-row"><h2>Human sign-off</h2><span class="small muted tabular">{n} &middot; agents unblocked</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = signoff_items.len(),
        ));
    }
    if !caveat_items.is_empty() {
        let rows: String = caveat_items
            .iter()
            .map(|html| format!(r#"<div class="rr-signoff-line">{html}</div>"#))
            .collect();
        blockers_block.push_str(&format!(
            r#"<div class="rr-pinned-signoff">
  <div class="rr-head-row"><h2>Source caveats</h2><span class="small muted tabular">{n} &middot; provenance</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = caveat_items.len(),
        ));
    }
    let wrapped = if blockers_block.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="rr-pinned-stack">{blockers_block}</div>"#)
    };
    (wrapped, blocker_items.len())
}

pub(super) fn render_right_rail_actions(
    ctx: &ClaimPaneCtx<'_>,
    unchanged_ref_blocked: bool,
    ctx_prompt_url: &str,
    ref_prompt_url: &str,
) -> String {
    let copy_context_btn = format!(
        r#"<button type="button" class="btn-link" data-copy-prompt-url="{ctx_prompt_url}" data-copy-prompt-label="Copied context">Copy card context</button>"#
    );
    let slug = &ctx.slug;
    let cid = &ctx.cid;
    if !ctx.mode.is_read_only() {
        let csrf_e = &ctx.csrf_esc;
        let lock_inline_html = render_lock_statement_forms(
            slug,
            cid,
            csrf_e,
            ctx.st.statement_locked,
            ctx.st.statement_lock_broken,
            false,
        );

        if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
            format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Dead end &middot; pruned approach</span>
    <form method="post" action="/t/{slug}/c/{cid}/kind" class="rr-inline-form">
      <input type="hidden" name="csrf" value="{csrf_e}" />
      <input type="hidden" name="kind" value="claim" />
      <button type="submit" class="rr-btn-compact">Revive as CLAIM</button>
    </form>
  </div>
  <div class="rr-actions-meta">
    {copy_context_btn}
  </div>
</div>"#
            )
        } else if ctx.doc.frontmatter.kind == CardKind::Definition {
            let lock_btn_html = render_lock_statement_forms(
                slug,
                cid,
                csrf_e,
                ctx.st.statement_locked,
                ctx.st.statement_lock_broken,
                true,
            );
            format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Definition &middot; no proof required</span>
    {lock_btn_html}
  </div>
  <div class="rr-actions-meta">
    {copy_context_btn}
  </div>
</div>"#
            )
        } else if !ctx.runnable.is_empty() {
            let ref_opts = render_driver_options(
                &ctx.runnable,
                ctx.effective_ref_driver.as_deref().unwrap_or(""),
            );
            let (ref_btn_cls, ref_btn_lbl, ref_btn_title) = if unchanged_ref_blocked {
                (
                    "",
                    "Re-run referee",
                    r#" title="Current revision already has a referee verdict — expand ## Proof, split a helper lemma, or pin a verified #excerpt before re-running""#,
                )
            } else {
                (r#" class="primary""#, "Run referee", "")
            };
            format!(
                r#"<div class="rr-actions">
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" class="rr-actions-row">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <select name="driver" aria-label="Referee driver">{ref_opts}</select>
    <button type="submit"{ref_btn_cls}{ref_btn_title}>{ref_btn_lbl}</button>
  </form>
  <div class="rr-actions-meta">
    {copy_context_btn}
    {lock_inline_html}
  </div>
  <div class="rr-actions-meta">
    <button type="button" class="btn-link" data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  </div>
</div>"#
            )
        } else {
            let copy_btn_cls = if unchanged_ref_blocked {
                ""
            } else {
                r#" class="primary""#
            };
            format!(
                r#"<div class="rr-actions">
  <button type="button"{copy_btn_cls} data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  <div class="rr-actions-meta">
    {copy_context_btn}
    {lock_inline_html}
  </div>
</div>"#
            )
        }
    } else if !ctx.mode.is_static_export() {
        // Live `--read-only` server: keep zero mutating forms while letting readers copy
        // card context (and blind referee prompt on Claim/Example cards) for external chats.
        if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
            format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Dead end &middot; pruned approach</span>
    {copy_context_btn}
  </div>
</div>"#
            )
        } else if ctx.doc.frontmatter.kind == CardKind::Definition {
            format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Definition &middot; no proof required</span>
    {copy_context_btn}
  </div>
</div>"#
            )
        } else {
            format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    {copy_context_btn}
    <button type="button" class="btn-link" data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  </div>
</div>"#
            )
        }
    } else {
        String::new()
    }
}

pub(super) fn render_referee_and_signoff_section(
    ctx: &ClaimPaneCtx<'_>,
    fid_prompt_url: &str,
) -> String {
    let mut ref_html = String::new();
    if ctx.doc.frontmatter.kind == CardKind::Claim {
        let precheck = run_referee_prechecks(ctx.ws, ctx.td, ctx.eval, ctx.cid_raw);
        if !precheck.blockers.is_empty() || !precheck.warnings.is_empty() {
            let mut items = String::new();
            for b in &precheck.blockers {
                items.push_str(&format!(
                    r#"<li><strong>{}</strong>: {}</li>"#,
                    escape_html(b.code),
                    escape_html(&b.message)
                ));
            }
            for w in &precheck.warnings {
                items.push_str(&format!(
                    r#"<li><strong>{}</strong>: {}</li>"#,
                    escape_html(w.code),
                    escape_html(&w.message)
                ));
            }
            let err_cls = if precheck.has_blockers() { " err" } else { "" };
            ref_html.push_str(&format!(
                r#"<details class="rr-precheck{err_cls}"{open}>
  <summary>Pre-check: {nb} blocker(s), {nw} warning(s)</summary>
  <ul>{items}</ul>
</details>"#,
                open = if precheck.has_blockers() { " open" } else { "" },
                nb = precheck.blockers.len(),
                nw = precheck.warnings.len(),
            ));
        }
    }
    if ctx.doc.frontmatter.kind != CardKind::Claim {
        let msg = match ctx.doc.frontmatter.kind {
            CardKind::Definition => "Definitions do not require a referee pass.",
            CardKind::Example => "Examples do not require a referee pass.",
            CardKind::DeadEnd => {
                "Dead ends are pruned approaches and never enter Frontier, Cook, or blind Referee."
            }
            CardKind::Claim => "",
        };
        ref_html.push_str(&format!(r#"<div class="small muted">{msg}</div>"#));
        if let Some(r) = ctx.ref_rec() {
            ref_html.push_str(&super::super::referee_report::render_historical_referee_record(r));
        }
    } else if let Some(r) = ctx.ref_rec() {
        ref_html.push_str(&super::super::referee_report::render_claim_referee_reports(
            ctx.td,
            ctx.ws_eval,
            ctx.cid_raw,
            r,
            ctx.st,
        ));
    } else {
        ref_html.push_str(r#"<div class="small muted">No referee record yet.</div>"#);
        if let Some(payload) = super::super::referee_report::build_referee_report_payload(
            ctx.td,
            ctx.ws_eval,
            ctx.cid_raw,
        ) {
            let json = crate::web::state::json_for_script(&payload);
            ref_html.push_str(&format!(
                r#"<script type="application/json" id="wb-ref-report-data">{json}</script>{}"#,
                super::super::referee_report::render_referee_report_modal_shell("wb-ref-report"),
            ));
        }
    }

    if ctx.doc.frontmatter.kind == CardKind::Claim
        && let Some(e) = ctx.ev
    {
        let cur_check_hashes = current_check_file_hashes(ctx.td, ctx.doc);
        let summary = summarize_card_referee_audit(e, ctx.st, &cur_check_hashes, ctx.drivers);
        if summary.attempt_count > 0 {
            let prior_rejections = summary.prior_gap_count + summary.prior_fail_count;
            let attempts_lbl = if summary.attempt_count == 1 {
                "1 blind audit".to_string()
            } else {
                format!("{} blind audits", summary.attempt_count)
            };
            let rej_suffix = if prior_rejections > 0 && summary.prior_abstain_count > 0 {
                format!(
                    " ({prior_rejections} prior GAP/FAIL, {} ABSTAIN)",
                    summary.prior_abstain_count
                )
            } else if prior_rejections > 0 {
                format!(" ({prior_rejections} prior GAP/FAIL)")
            } else if summary.prior_abstain_count > 0 {
                format!(" ({} prior ABSTAIN)", summary.prior_abstain_count)
            } else {
                String::new()
            };
            let fam_html = match &summary.family_coverage {
                FamilyCoverage::CrossFamily { families } => format!(
                    r#" &middot; <span class="rr-status-inline success"><span class="rr-dot success"></span>cross-family ({})</span>"#,
                    escape_html(&families.join(", "))
                ),
                FamilyCoverage::SingleFamily { family } => {
                    let tone = if summary.prior_non_pass_count > 0 {
                        "warning"
                    } else {
                        "muted"
                    };
                    format!(
                        r#" &middot; <span class="rr-status-inline {tone}">single-family ({})</span>"#,
                        escape_html(family)
                    )
                }
                FamilyCoverage::UnknownFamily => {
                    r#" &middot; <span class="muted">family unknown</span>"#.to_string()
                }
                FamilyCoverage::None => String::new(),
            };
            let hist_btn = if e.referee_history.iter().any(|h| !h.is_precheck()) {
                r#" &middot; <button type="button" class="rr-link-btn" data-ref-report-open="history">View history</button>"#
            } else {
                ""
            };
            ref_html.push_str(&format!(
                r#"<div class="rr-subform small muted">Audit history: {attempts_lbl}{rej_suffix}{fam_html}{hist_btn}</div>"#
            ));
        }
    }

    if ctx.doc.frontmatter.kind == CardKind::Claim
        && let Some(hs) = ctx.ev.and_then(|e| e.human_signoff.as_ref())
    {
        let by_html = hs
            .signed_by
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!(" by {}", escape_html(s.trim())))
            .unwrap_or_default();
        let hs_label = if ctx.st.human_current && ctx.st.referee_gap_waived {
            format!(
                "Signed on <code>{}</code>{by_html} &middot; waived referee gap",
                escape_html(&ctx.st.short_hash)
            )
        } else if ctx.st.human_current {
            format!(
                "Signed on <code>{}</code>{by_html}",
                escape_html(&ctx.st.short_hash)
            )
        } else if !by_html.is_empty() {
            format!("Invalidated by edit (prior sign-off{by_html})")
        } else {
            "Invalidated by edit".to_string()
        };
        ref_html.push_str(&format!(
            r#"<div class="rr-subform small muted">Human sign-off: {hs_label}{}</div>"#,
            if hs.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(&hs.note))
            }
        ));
    }

    if !ctx.mode.is_read_only() && ctx.doc.frontmatter.kind == CardKind::Claim {
        ref_html.push_str(&render_claim_verify_and_manual_forms(ctx));
    }

    // Compact opt-in Statement Fidelity Check subform (collapsed by default; omitted on DEAD cards;
    // shared across LocalEdit, ReadOnly, and StaticExport).
    ref_html.push_str(&super::center::render_fidelity_section(ctx, fid_prompt_url));

    if !ctx.mode.is_read_only() {
        ref_html.push_str(&render_card_lifecycle_controls(ctx));
    }

    ref_html
}
