use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::WorkspaceEvaluation;
use crate::model::{
    CardKind, DerivedClaimState, EvidenceFile, RefereeHistoryEntry, RefereeRecord, RefereeVerdict,
    SubcheckStatus,
};
use crate::web::state::json_for_script;
use crate::workspace::ThreadData;
use serde::Serialize;

#[derive(Serialize)]
struct RefereeSubcheckView {
    label: &'static str,
    status: &'static str,
    tone: &'static str,
}

#[derive(Serialize)]
struct RefereePassView {
    index: usize,
    verdict: String,
    tone: &'static str,
    meta: String,
    recorded_at: String,
    unanchored_quote: bool,
    subchecks: Vec<RefereeSubcheckView>,
    notes_md: String,
    notes_html: String,
}

#[derive(Serialize)]
struct RefereeHistoryView {
    index: usize,
    verdict: String,
    tone: &'static str,
    short_hash: String,
    is_current_hash: bool,
    meta: String,
    recorded_at: String,
    unanchored_quote: bool,
    subchecks: Vec<RefereeSubcheckView>,
    notes_md: String,
    notes_html: String,
    summary_only: bool,
}

#[derive(Serialize)]
pub struct RefereeReportPayload {
    card_title: String,
    card_ref: String,
    governing_heading: String,
    governing_tone: &'static str,
    outdated_note: Option<String>,
    passes: Vec<RefereePassView>,
    history: Vec<RefereeHistoryView>,
}

fn verdict_tone(verdict: RefereeVerdict) -> &'static str {
    match verdict {
        RefereeVerdict::Pass => "success",
        RefereeVerdict::Gap | RefereeVerdict::Abstain => "warning",
        RefereeVerdict::Fail => "error",
    }
}

fn subcheck_tone(status: SubcheckStatus) -> &'static str {
    match status {
        SubcheckStatus::Pass => "success",
        SubcheckStatus::Fail => "error",
        SubcheckStatus::Abstain => "warning",
        SubcheckStatus::Na => "muted",
    }
}

fn collect_subchecks(
    proof: Option<SubcheckStatus>,
    check: Option<SubcheckStatus>,
    excerpt: Option<SubcheckStatus>,
) -> Vec<RefereeSubcheckView> {
    let mut out = Vec::new();
    for (label, val) in [("PROOF", proof), ("CHECK", check), ("EXCERPT", excerpt)] {
        if let Some(st) = val {
            out.push(RefereeSubcheckView {
                label,
                status: st.label(),
                tone: subcheck_tone(st),
            });
        }
    }
    out
}

fn render_subchecks_html(subchecks: &[RefereeSubcheckView]) -> String {
    if subchecks.is_empty() {
        return String::new();
    }
    let items: Vec<String> = subchecks
        .iter()
        .map(|sc| {
            format!(
                r#"<span class="rr-subcheck tone-{tone}">{lbl} <strong>{st}</strong></span>"#,
                tone = sc.tone,
                lbl = sc.label,
                st = sc.status,
            )
        })
        .collect();
    format!(r#"<div class="rr-subchecks">{}</div>"#, items.join(""))
}

fn build_pass_view(index: usize, r: &RefereeRecord) -> RefereePassView {
    RefereePassView {
        index,
        verdict: r.verdict.to_string(),
        tone: verdict_tone(r.verdict),
        meta: r.meta_summary(),
        recorded_at: r.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
        unanchored_quote: r.unanchored_quote,
        subchecks: collect_subchecks(r.proof_audit, r.check_audit, r.excerpt_coverage),
        notes_md: r.notes.clone(),
        notes_html: render_markdown_with_math(&r.notes),
    }
}

fn build_history_views(
    ev: Option<&EvidenceFile>,
    st: &DerivedClaimState,
) -> Vec<RefereeHistoryView> {
    let Some(ev) = ev else {
        return Vec::new();
    };
    let mut entries: Vec<&RefereeHistoryEntry> = ev
        .referee_history
        .iter()
        .filter(|e| !e.is_precheck())
        .collect();
    let current_passes = ev.all_referee_passes();
    // Newest first for natural scrolling through past runs.
    entries.sort_by(|a, b| b.cmp_total(a));
    let total = entries.len();
    entries
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            let matched_pass = if e.notes.is_none() {
                current_passes.iter().find(|p| {
                    p.claim_hash == e.claim_hash
                        && p.recorded_at == e.recorded_at
                        && p.verdict == e.verdict
                        && p.driver == e.driver
                        && p.model == e.model
                })
            } else {
                None
            };
            let (raw_text, summary_only) = match e
                .notes
                .as_deref()
                .or_else(|| matched_pass.map(|p| p.notes.as_str()))
                .map(str::trim)
            {
                Some(full) if !full.is_empty() => (full.to_string(), false),
                _ => (e.summary.trim().to_string(), true),
            };
            let notes_html = if raw_text.is_empty() {
                String::new()
            } else {
                render_markdown_with_math(&raw_text)
            };
            let (proof_a, check_a, exc_a) = match matched_pass {
                Some(p) => (
                    e.proof_audit.or(p.proof_audit),
                    e.check_audit.or(p.check_audit),
                    e.excerpt_coverage.or(p.excerpt_coverage),
                ),
                None => (e.proof_audit, e.check_audit, e.excerpt_coverage),
            };
            RefereeHistoryView {
                index: total - i,
                verdict: e.verdict.to_string(),
                tone: verdict_tone(e.verdict),
                short_hash: e.claim_hash.chars().take(7).collect(),
                is_current_hash: st.matches_receipt_hash(&e.claim_hash),
                meta: e.meta_summary(),
                recorded_at: e.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                unanchored_quote: e.unanchored_quote,
                subchecks: collect_subchecks(proof_a, check_a, exc_a),
                notes_md: raw_text,
                notes_html,
                summary_only,
            }
        })
        .collect()
}

/// Count how many viewable referee runs (current passes or historical audit entries) exist on a card.
pub(crate) fn count_card_referee_reports(ev: Option<&EvidenceFile>) -> usize {
    let Some(ev) = ev else {
        return 0;
    };
    let cur = ev.all_referee_passes().len();
    let hist = ev
        .referee_history
        .iter()
        .filter(|e| !e.is_precheck())
        .count();
    cur.max(hist)
}

/// Render the shared `<dialog>` shell used by both Workbench (`wb-ref-report-modal`)
/// and Board (`cb-ref-report-modal`).
pub(crate) fn render_referee_report_modal_shell(id_prefix: &str) -> String {
    format!(
        r#"<dialog id="{id_prefix}-modal" class="cb-modal wb-ref-modal" aria-labelledby="{id_prefix}-title">
  <div class="cb-modal-head">
    <div class="wb-ref-modal-head-main">
      <h2 id="{id_prefix}-title">Referee report</h2>
      <span id="{id_prefix}-sub" class="small muted"></span>
    </div>
    <div class="wb-ref-modal-actions">
      <button type="button" data-ref-modal-copy="1" class="btn ctrl-sm">Copy markdown</button>
      <button type="button" data-ref-modal-close="1" class="cb-modal-close" aria-label="Close">&times;</button>
    </div>
  </div>
  <div data-ref-modal-tabs="1" class="wb-ref-modal-tabs" hidden></div>
  <div data-ref-modal-body="1" class="wb-ref-modal-body"></div>
</dialog>"#
    )
}

/// Build the full JSON payload (current passes + chronological audit history) for a card.
/// Returns `None` if the card does not exist or has neither current passes nor audit history.
pub fn build_referee_report_payload(
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    cid_raw: &str,
) -> Option<RefereeReportPayload> {
    let doc = td.claims.get(cid_raw)?;
    let st = ws_eval.card(&td.slug, cid_raw)?;
    let ev = td.evidence.get(cid_raw);
    let passes_raw = ev.map(EvidenceFile::all_referee_passes).unwrap_or_default();
    let history = build_history_views(ev, st);
    if passes_raw.is_empty() && history.is_empty() {
        return None;
    }

    let governing = ev.and_then(|e| e.referee.as_ref());
    let (governing_heading, governing_tone, outdated_note) = if let Some(g) = governing {
        let heading = if g.is_precheck() {
            if st.referee_gap_waived {
                "Pre-check blocked (waived)".to_string()
            } else {
                "Pre-check blocked".to_string()
            }
        } else if st.referee_gap_waived {
            format!("Verdict: {} (waived)", g.verdict)
        } else if passes_raw.len() > 1 {
            format!("Governing: {} ({} passes)", g.verdict, passes_raw.len())
        } else {
            format!("Verdict: {}", g.verdict)
        };
        let outdated = if st.referee_stale {
            let short_ref_hash: String = g.claim_hash.chars().take(7).collect();
            Some(format!(
                "Outdated: bound to {short_ref_hash}, current hash is {}.",
                st.short_hash
            ))
        } else {
            None
        };
        (heading, verdict_tone(g.verdict), outdated)
    } else {
        (
            format!("Audit history ({} past run(s))", history.len()),
            "muted",
            None,
        )
    };

    let passes: Vec<RefereePassView> = if passes_raw.len() > 1 {
        passes_raw
            .iter()
            .enumerate()
            .map(|(i, p)| build_pass_view(i + 1, p))
            .collect()
    } else if let Some(g) = governing {
        vec![build_pass_view(1, g)]
    } else {
        Vec::new()
    };

    let card_ref = format!("{}/{cid_raw}", td.slug);
    let title = if doc.frontmatter.kind == CardKind::Claim {
        doc.frontmatter.title.clone()
    } else {
        format!("{} (historical)", doc.frontmatter.title)
    };
    Some(RefereeReportPayload {
        card_title: title,
        card_ref,
        governing_heading,
        governing_tone,
        outdated_note,
        passes,
        history,
    })
}

/// Render historical referee notes on a non-claim card (Definition / Example / DeadEnd).
pub(super) fn render_historical_referee_record(r: &RefereeRecord) -> String {
    let notes_html = render_markdown_with_math(&r.notes);
    format!(
        r#"<details class="rr-subform">
  <summary class="small muted">Prior claim referee record ({v}, historical)</summary>
  <div class="rr-verdict-notes md-rendered">{notes_html}</div>
</details>"#,
        v = r.verdict,
    )
}

/// Render the current claim's referee verdict(s) inside the right rail (Markdown + KaTeX,
/// structured sub-checks, clamped preview, Expand & Copy actions) plus the JSON data island
/// (with audit history) and `<dialog>` reader modal for full-width inspection.
pub(super) fn render_claim_referee_reports(
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    cid_raw: &str,
    governing: &RefereeRecord,
    st: &DerivedClaimState,
) -> String {
    let Some(payload) = build_referee_report_payload(td, ws_eval, cid_raw) else {
        return String::new();
    };
    let mut out = String::new();
    if st.referee_stale {
        let short_ref_hash: String = governing.claim_hash.chars().take(7).collect();
        out.push_str(&format!(
            r#"<div class="rr-blocker-line">Outdated: bound to <code>{}</code>, current hash is <code>{}</code>.</div>"#,
            escape_html(&short_ref_hash),
            escape_html(&st.short_hash)
        ));
    }

    let v_cls = payload.governing_tone;
    let verdict_heading = &payload.governing_heading;
    if payload.passes.len() > 1 {
        out.push_str(&format!(
            r#"<div class="rr-verdict-head">
  <span class="rr-status-inline {v_cls}"><span class="rr-dot {v_cls}"></span>{verdict_heading}</span>
  <span class="rr-verdict-tools">
    <button type="button" class="rr-link-btn" data-ref-report-open="all">Expand all</button>
    <button type="button" class="rr-link-btn" data-ref-report-copy="all">Copy</button>
  </span>
</div>
<div class="small muted" style="margin:-2px 0 6px">Strictest verdict wins across passes</div>"#
        ));
        for (idx, pv) in payload.passes.iter().enumerate() {
            let unanch = if pv.unanchored_quote {
                r#" &middot; <span class="rr-status-inline warning" title="Referee finding lacked a verified line anchor and verbatim quote from the blind packet">unanchored quote</span>"#
            } else {
                ""
            };
            let sub_html = render_subchecks_html(&pv.subchecks);
            out.push_str(&format!(
                r#"<div class="rr-subform">
  <div class="rr-verdict-head">
    <span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>Pass #{n}: {v}</span>
    <span class="rr-verdict-tools">
      <button type="button" class="rr-link-btn" data-ref-report-open="{idx}">Expand</button>
      <button type="button" class="rr-link-btn" data-ref-report-copy="{idx}">Copy</button>
    </span>
  </div>
  <div class="small muted rr-verdict-meta">{meta}{unanch}</div>
  {sub_html}
  <div class="rr-verdict-notes md-rendered" data-ref-notes-clamp="1" data-ref-report-idx="{idx}">{notes}</div>
</div>"#,
                tone = pv.tone,
                n = pv.index,
                v = escape_html(&pv.verdict),
                meta = escape_html(&pv.meta),
                notes = pv.notes_html,
            ));
        }
    } else if let Some(pv) = payload.passes.first() {
        let unanch = if pv.unanchored_quote {
            r#" &middot; <span class="rr-status-inline warning" title="Referee finding lacked a verified line anchor and verbatim quote from the blind packet">unanchored quote</span>"#
        } else {
            ""
        };
        let sub_html = render_subchecks_html(&pv.subchecks);
        out.push_str(&format!(
            r#"<div class="rr-verdict-head">
  <span class="rr-status-inline {v_cls}"><span class="rr-dot {v_cls}"></span>{verdict_heading}</span>
  <span class="rr-verdict-tools">
    <button type="button" class="rr-link-btn" data-ref-report-open="0">Expand</button>
    <button type="button" class="rr-link-btn" data-ref-report-copy="0">Copy</button>
  </span>
</div>
<div class="small muted rr-verdict-meta">{meta}{unanch}</div>
{sub_html}
<div class="rr-verdict-notes md-rendered" data-ref-notes-clamp="1" data-ref-report-idx="0">{notes}</div>"#,
            meta = escape_html(&pv.meta),
            notes = pv.notes_html,
        ));
    }

    let json = json_for_script(&payload);
    out.push_str(&format!(
        r#"<script type="application/json" id="wb-ref-report-data">{json}</script>{modal}"#,
        modal = render_referee_report_modal_shell("wb-ref-report"),
    ));
    out
}
