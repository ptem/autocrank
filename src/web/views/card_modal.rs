use super::graph::{collect_card_blockers, collect_card_dead_ends, collect_card_downstream};
use super::referee_report::{
    build_referee_report_payload, render_referee_report_inline_html, verdict_tone,
};
use super::shell::thread_katex_macros;
use super::ui::{card_kind_code, render_status_chip};
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_for_card, render_markdown_with_math};
use crate::merkle::{WorkspaceEvaluation, is_check_receipt_current_for_state};
use crate::model::{
    CardKind, CheckKind, CheckReceipt, ClaimDoc, DerivedClaimState, Lifecycle,
    format_check_output_tails,
};
use crate::web::state::json_for_script;
use crate::workspace::{ThreadData, Workspace, split_body_sections_for_kind};

fn render_proof_file_block(td: &ThreadData, pf: &str) -> String {
    let pf_esc = escape_html(pf);
    match crate::proof_file::resolve_proof_file(&td.dir, pf) {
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
                r#"<div class="small subtle cm-trunc-note">Truncated at 12,000 chars. Open in Workbench to inspect the full file.</div>"#
            } else {
                ""
            };
            let lang = res.fence_lang();
            format!(
                r#"<div class="cm-ext-proof">
  <div class="cm-sec-lbl mono">EXTERNAL PROOF FILE &middot; <code>{pf_esc}</code> <span class="subtle">({lang})</span></div>
  <pre class="cm-code-pre mono">{}</pre>{trunc_note}
</div>"#,
                escape_html(&shown),
            )
        }
        Err(err) => format!(
            r#"<div class="cm-ext-proof is-err">
  <div class="cm-sec-lbl mono">EXTERNAL PROOF FILE &middot; <code>{pf_esc}</code></div>
  <div class="ctx-line err">Could not resolve proof file: {}</div>
</div>"#,
            escape_html(&err.to_string()),
        ),
    }
}

fn render_document_column(
    ws: &Workspace,
    td: &ThreadData,
    doc: &ClaimDoc,
    st: &DerivedClaimState,
    card_id: &str,
) -> String {
    let (stmt_raw, proof_raw, notes_raw) =
        split_body_sections_for_kind(&doc.body, doc.frontmatter.kind);
    let (stmt_lbl, proof_lbl) = match doc.frontmatter.kind {
        CardKind::Definition => ("DEFINITION", "REMARKS"),
        CardKind::Example => ("EXAMPLE", "COMPUTATION"),
        CardKind::DeadEnd => ("APPROACH", "OBSTRUCTION"),
        CardKind::Claim => ("STATEMENT", "PROOF"),
    };

    let mut out = String::new();
    if !stmt_raw.trim().is_empty() {
        let lock_pill = if st.statement_lock_broken {
            r#" <span class="cm-inline-tag is-err mono">LOCK BROKEN</span>"#
        } else if st.statement_locked {
            r#" <span class="cm-inline-tag mono">LOCKED</span>"#
        } else {
            ""
        };
        let rendered = render_markdown_for_card(&stmt_raw, ws, &td.slug, card_id);
        out.push_str(&format!(
            r#"<section class="cm-doc-sec">
  <div class="cm-sec-lbl mono">{stmt_lbl}{lock_pill}</div>
  <div class="prose cm-prose">{rendered}</div>
</section>"#
        ));
    }

    let has_proof_file = doc
        .frontmatter
        .proof_file
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if !proof_raw.trim().is_empty() || has_proof_file {
        let proof_html = if !proof_raw.trim().is_empty() {
            format!(
                r#"<div class="prose cm-prose">{}</div>"#,
                render_markdown_for_card(&proof_raw, ws, &td.slug, card_id)
            )
        } else {
            String::new()
        };
        let ext_html = doc
            .frontmatter
            .proof_file
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|pf| render_proof_file_block(td, pf))
            .unwrap_or_default();
        out.push_str(&format!(
            r#"<section class="cm-doc-sec">
  <div class="cm-sec-lbl mono">{proof_lbl}</div>
  {proof_html}{ext_html}
</section>"#
        ));
    }

    if !notes_raw.trim().is_empty() {
        let rendered = render_markdown_for_card(&notes_raw, ws, &td.slug, card_id);
        out.push_str(&format!(
            r#"<section class="cm-doc-sec is-notes">
  <div class="cm-sec-lbl mono">NOTES <span class="subtle">&middot; UNHASHED</span></div>
  <div class="prose cm-prose">{rendered}</div>
</section>"#
        ));
    }

    if out.is_empty() {
        let rendered = render_markdown_for_card(&doc.body, ws, &td.slug, card_id);
        out.push_str(&format!(
            r#"<section class="cm-doc-sec"><div class="prose cm-prose">{rendered}</div></section>"#
        ));
    }
    out
}

fn render_checks_block(
    td: &ThreadData,
    doc: &ClaimDoc,
    st: &DerivedClaimState,
    card_id: &str,
) -> String {
    let ev = td.evidence.get(card_id);
    let has_lean_meta =
        doc.frontmatter.lean_file.is_some() || !doc.frontmatter.lean_decls.is_empty();
    if doc.frontmatter.checks.is_empty() && !has_lean_meta {
        return String::new();
    }

    let mut rows = String::new();
    let mut shown_failures: Vec<&CheckReceipt> = Vec::new();
    for ch in &doc.frontmatter.checks {
        let rec = ev.and_then(|e| e.checks.get(&ch.id));
        let kind_lbl = match ch.kind {
            CheckKind::Falsification => "Falsification",
            CheckKind::Sanity => "Sanity",
            CheckKind::FormalProof => "Formal (Lean 4)",
        };
        let (tone, badge) = match rec {
            None => ("mute", "Unrun".to_string()),
            Some(r) if !is_check_receipt_current_for_state(td, ch, r, st) => (
                "warn",
                format!("Stale ({})", if r.passed { "pass" } else { "fail" }),
            ),
            Some(r)
                if doc.frontmatter.kind == CardKind::DeadEnd
                    && ch.kind == CheckKind::Falsification =>
            {
                if !r.passed {
                    ("mute", "CX WITNESS".to_string())
                } else {
                    ("warn", "NO CX".to_string())
                }
            }
            Some(r) if r.passed => ("ok", "PASS".to_string()),
            Some(r) => {
                shown_failures.push(r);
                ("err", "FAIL".to_string())
            }
        };
        let target_txt = ch.path.trim();
        let target_html = if target_txt.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="cm-check-sub mono">{}</div>"#,
                escape_html(target_txt)
            )
        };
        let decl_html = ch
            .target
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|d| {
                format!(
                    r#"<div class="cm-check-sub mono">target: {}</div>"#,
                    escape_html(d)
                )
            })
            .unwrap_or_default();
        let axioms_html = rec
            .and_then(|r| r.lean_axioms.as_ref())
            .map(|ax| {
                let txt = if ax.is_empty() {
                    "none".to_string()
                } else {
                    ax.join(", ")
                };
                format!(
                    r#"<div class="cm-check-sub mono">axioms: {}</div>"#,
                    escape_html(&txt)
                )
            })
            .unwrap_or_default();
        let out_details = rec
            .filter(|r| !r.passed || doc.frontmatter.kind == CardKind::DeadEnd)
            .and_then(|r| {
                format_check_output_tails(&r.stdout_tail, &r.stderr_tail).map(|tail| {
                    let snip: String = tail.chars().take(1200).collect();
                    format!(
                        r#"<details class="cm-check-out"><summary class="small muted">Output (exit {})</summary><pre class="rr-code-pre">{}</pre></details>"#,
                        r.exit_code,
                        escape_html(&snip),
                    )
                })
            })
            .unwrap_or_default();

        rows.push_str(&format!(
            r#"<div class="cm-check-row">
  <div class="cm-check-top">
    <span class="mono">{}</span>
    <span class="cm-check-st tone-{tone}"><span class="st-dot {tone}"></span>{badge}</span>
  </div>
  <div class="small subtle">{kind_lbl}</div>
  {target_html}{decl_html}{axioms_html}{out_details}
</div>"#,
            escape_html(&ch.id),
        ));
    }

    if let Some(lf) = doc
        .frontmatter
        .lean_file
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let decls = if doc.frontmatter.lean_decls.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="cm-check-sub mono">decls: {}</div>"#,
                escape_html(&doc.frontmatter.lean_decls.join(", "))
            )
        };
        rows.push_str(&format!(
            r#"<div class="cm-check-row"><div class="cm-check-top"><span class="mono">{}</span><span class="small subtle">Lean binding</span></div>{decls}</div>"#,
            escape_html(lf),
        ));
    }

    let prior_ct = ev
        .map(|e| {
            e.check_failure_history
                .iter()
                .filter(|h| !shown_failures.iter().any(|r| h.matches_receipt(r)))
                .count()
        })
        .unwrap_or(0);
    if prior_ct > 0 {
        rows.push_str(&format!(
            r#"<div class="small subtle" style="margin-top:4px">{prior_ct} prior failure(s) in check history.</div>"#
        ));
    }

    format!(
        r#"<div class="cm-meta-sec">
  <div class="cb-prev-sec-lbl mono">CHECKS &amp; LEAN ({})</div>
  {rows}
</div>"#,
        doc.frontmatter.checks.len()
    )
}

fn render_dag_and_refs(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    doc: &ClaimDoc,
    card_id: &str,
) -> String {
    let mut out = String::new();
    let is_dead = doc.frontmatter.kind == CardKind::DeadEnd;

    let make_card_chip = |t: &str, c: &str, prefix: &str, tone: &str, lbl: &str| -> String {
        let te = escape_html(t);
        let ce = escape_html(c);
        format!(
            r#"<a class="chip-hairline" href="/t/{te}/c/{ce}" data-card-modal="{te}/{ce}" title="Inspect {te}/{ce} (Ctrl/middle-click opens Workbench)"><span class="st-dot {tone}"></span><span>{prefix}{}</span></a>"#,
            escape_html(lbl),
        )
    };

    if is_dead && !doc.frontmatter.targets.is_empty() {
        let mut chips = String::new();
        for raw_t in &doc.frontmatter.targets {
            let (tt, tc) = crate::merkle::parse_card_ref(&td.slug, raw_t);
            let tone = ws_eval
                .card(tt, tc)
                .map(|s| crate::graph::card_status_glyph(s).tone)
                .unwrap_or("warn");
            let lbl = if tt == td.slug {
                tc.to_string()
            } else {
                format!("{tt}/{tc}")
            };
            chips.push_str(&make_card_chip(tt, tc, "&times; ", tone, &lbl));
        }
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">TARGETS ({})</div><div class="cb-prev-chips">{chips}</div></div>"#,
            doc.frontmatter.targets.len()
        ));
    }

    if !doc.frontmatter.deps.is_empty() {
        let lbl_head = if is_dead { "BRANCHED FROM" } else { "UPSTREAM" };
        let mut chips = String::new();
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = crate::merkle::parse_card_ref(&td.slug, raw_dep);
            let tone = ws_eval
                .card(dt, dc)
                .map(|s| crate::graph::card_status_glyph(s).tone)
                .unwrap_or("err");
            let lbl = if dt == td.slug {
                dc.to_string()
            } else {
                format!("{dt}/{dc}")
            };
            chips.push_str(&make_card_chip(dt, dc, "", tone, &lbl));
        }
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">{lbl_head} ({})</div><div class="cb-prev-chips">{chips}</div></div>"#,
            doc.frontmatter.deps.len()
        ));
    }

    let down_cards = collect_card_downstream(ws, ws_eval, &td.slug, card_id);
    if !down_cards.is_empty() {
        let mut chips = String::new();
        for (ot, oc, tone) in &down_cards {
            let lbl = if ot == &td.slug {
                oc.clone()
            } else {
                format!("{ot}/{oc}")
            };
            chips.push_str(&make_card_chip(ot, oc, "", tone, &lbl));
        }
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">DOWNSTREAM ({})</div><div class="cb-prev-chips">{chips}</div></div>"#,
            down_cards.len()
        ));
    }

    if !is_dead {
        let dead_links = collect_card_dead_ends(ws, &td.slug, card_id);
        if !dead_links.is_empty() {
            let mut chips = String::new();
            for (dt, dc, glyph_ch, title) in &dead_links {
                let dte = escape_html(dt);
                let dce = escape_html(dc);
                chips.push_str(&format!(
                    r#"<a class="chip-hairline" href="/t/{dte}/c/{dce}" data-card-modal="{dte}/{dce}" title="Inspect dead end {dte}/{dce}"><span class="mono t-mute">{glyph_ch}</span><span>{}</span></a>"#,
                    escape_html(title),
                ));
            }
            out.push_str(&format!(
                r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">PRUNED APPROACHES ({})</div><div class="cb-prev-chips">{chips}</div></div>"#,
                dead_links.len()
            ));
        }
    }

    if !doc.frontmatter.sources.is_empty() {
        let mut chips = String::new();
        for raw in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw);
            let (dot_tone, href) = if let Some(ex) = ex_opt {
                let t = ws
                    .library
                    .excerpts
                    .get(sid)
                    .and_then(|m| m.get(ex))
                    .map(|ed| crate::graph::excerpt_status_glyph(&ws.library, sid, ex, ed).tone)
                    .unwrap_or("err");
                (
                    t,
                    crate::web::urls::library_excerpt_url(sid, ex, Some(&td.slug)),
                )
            } else {
                (
                    "mute",
                    crate::web::urls::library_source_url(sid, Some(&td.slug)),
                )
            };
            chips.push_str(&format!(
                r#"<a class="chip-hairline" href="{href}" title="Open source in Library"><span class="st-dot {dot_tone}"></span><span>{raw_e}</span></a>"#,
                href = escape_html(&href),
                raw_e = escape_html(raw),
            ));
        }
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">CITED EXCERPTS ({})</div><div class="cb-prev-chips">{chips}</div></div>"#,
            doc.frontmatter.sources.len()
        ));
    }

    if !doc.frontmatter.conventions.is_empty() {
        let eff_convs = ws.effective_conventions(&td.slug);
        let mut conv_rows = String::new();
        for key in &doc.frontmatter.conventions {
            if let Some((cv, _, _)) = eff_convs.get(key) {
                let sym = render_markdown_with_math(&cv.symbol);
                let def = render_markdown_with_math(&cv.definition);
                let sn = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| {
                        format!(
                            r#" <span class="subtle">(src: {})</span>"#,
                            escape_html(s.trim())
                        )
                    })
                    .unwrap_or_default();
                conv_rows.push_str(&format!(
                    r#"<div class="cm-conv-row"><span class="cm-conv-sym">{sym}</span><span class="cm-conv-def">{def}{sn}</span></div>"#
                ));
            } else {
                conv_rows.push_str(&format!(
                    r#"<div class="cm-conv-row"><span class="mono t-err">{}</span><span class="small t-err">missing convention</span></div>"#,
                    escape_html(key)
                ));
            }
        }
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">CONVENTIONS ({})</div><div class="cm-conv-list">{conv_rows}</div></div>"#,
            doc.frontmatter.conventions.len()
        ));
    }

    out
}

fn render_status_and_referee_summary(
    ws: &Workspace,
    td: &ThreadData,
    doc: &ClaimDoc,
    st: &DerivedClaimState,
    card_id: &str,
    has_referee_tab: bool,
) -> String {
    let mut out = String::new();
    let is_dead = doc.frontmatter.kind == CardKind::DeadEnd;

    if is_dead {
        let glyph = crate::graph::card_status_glyph(st);
        let msg = if glyph.quiet_code == "cx" {
            "Confirmed counterexample witness (excluded from Frontier &amp; Referee)."
        } else {
            "Pruned approach (excluded from Frontier &amp; Referee)."
        };
        out.push_str(&format!(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">DEAD END</div><div class="small muted">{msg}</div>"#
        ));
        if let Some(rev) = doc
            .frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:8px">REVISIT WHEN</div><div class="ctx-line">{}</div>"#,
                escape_html(rev)
            ));
        }
        out.push_str("</div>");
    } else {
        let blockers = collect_card_blockers(td, st, card_id);
        out.push_str(
            r#"<div class="cm-meta-sec"><div class="cb-prev-sec-lbl mono">EPISTEMIC STATE</div>"#,
        );
        if blockers.is_empty() {
            out.push_str(r#"<div class="small t-ok">Clean on current revision.</div>"#);
        } else {
            for (is_err, msg) in blockers.iter().take(6) {
                let cls = if *is_err { "ctx-line err" } else { "ctx-line" };
                out.push_str(&format!(r#"<div class="{cls}">{}</div>"#, escape_html(msg)));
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
            let waived = if st.referee_gap_waived {
                " &middot; waived gap"
            } else {
                ""
            };
            let note = if hs.note.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(hs.note.trim()))
            };
            out.push_str(&format!(
                r#"<div class="small muted cm-signoff-line">Human sign-off: <code>{}</code>{by_html}{waived}{note}</div>"#,
                escape_html(&st.short_hash)
            ));
        }
        if let Some(aud_raw) = doc.frontmatter.audited_excerpt.as_deref() {
            let (sid, ex_opt) = parse_source_ref(aud_raw);
            let href = match ex_opt {
                Some(ex) => crate::web::urls::library_excerpt_url(sid, ex, Some(&td.slug)),
                None => crate::web::urls::library_source_url(sid, Some(&td.slug)),
            };
            let tone = ex_opt
                .and_then(|ex| {
                    ws.library
                        .excerpts
                        .get(sid)
                        .and_then(|m| m.get(ex))
                        .map(|ed| crate::graph::excerpt_status_glyph(&ws.library, sid, ex, ed).tone)
                })
                .unwrap_or("mute");
            out.push_str(&format!(
                r#"<div class="cm-audit-src"><span class="small muted">Audits</span> <a class="chip-hairline" href="{href}" title="Open audited excerpt in Library"><span class="st-dot {tone}"></span><span>{raw}</span></a></div>"#,
                href = escape_html(&href),
                raw = escape_html(aud_raw),
            ));
        }
        out.push_str("</div>");
    }

    if let Some(ref_rec) = td.evidence.get(card_id).and_then(|e| e.referee.as_ref()) {
        let tone = verdict_tone(ref_rec.verdict);
        let stale_txt = if st.referee_stale {
            r#" <span class="t-warn mono">&middot; stale</span>"#
        } else {
            ""
        };
        let lead = ref_rec
            .lead_finding(180)
            .map(|l| {
                format!(
                    r#"<div class="small muted cm-ref-lead">{}</div>"#,
                    escape_html(&l)
                )
            })
            .unwrap_or_default();
        let report_btn = if has_referee_tab {
            r#"<button type="button" class="ms-txt-act" data-cm-tab="referee" title="Read complete referee passes and audit history">Read full report &rarr;</button>"#
        } else {
            ""
        };
        out.push_str(&format!(
            r#"<div class="cm-meta-sec">
  <div class="cm-meta-sec-head"><span class="cb-prev-sec-lbl mono">REFEREE</span>{report_btn}</div>
  <div class="cm-ref-sum-line"><span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{}</span>{stale_txt}</div>
  <div class="small subtle">{}</div>
  {lead}
</div>"#,
            escape_html(&ref_rec.verdict.to_string()),
            escape_html(&ref_rec.meta_summary()),
        ));
    } else if has_referee_tab {
        out.push_str(
            r#"<div class="cm-meta-sec">
  <div class="cm-meta-sec-head"><span class="cb-prev-sec-lbl mono">REFEREE</span><button type="button" class="ms-txt-act" data-cm-tab="referee" title="View historical referee passes">View audit history &rarr;</button></div>
  <div class="small subtle">No referee pass on current revision.</div>
</div>"#,
        );
    }

    out
}

/// Read-only floating Card Modal fragment (`GET /t/{thread}/c/{claim}/modal`).
/// Mounted into the global `<dialog id="card-modal">` by `assets/js/card-modal.js`.
pub fn render_card_modal_fragment(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    card_id: &str,
) -> String {
    let Some(doc) = td.claims.get(card_id) else {
        return r#"<div class="cm-shell"><div class="cm-loading">Card not found.</div></div>"#
            .to_string();
    };
    let Some(st) = ws_eval.card(&td.slug, card_id) else {
        return r#"<div class="cm-shell"><div class="cm-loading">Card state unavailable.</div></div>"#
            .to_string();
    };

    let glyph = crate::graph::card_status_glyph(st);
    let kind_lbl = card_kind_code(doc.frontmatter.kind);
    let status_chip = render_status_chip(glyph.tone, glyph.quiet_code, glyph.human_verified);
    let lock_html = if st.statement_lock_broken {
        r#"<span class="c-lock is-err" title="Statement lock broken">&#x1F513;</span>"#
    } else if st.statement_locked {
        r#"<span class="c-lock" title="Statement locked">&#x1F512;</span>"#
    } else {
        ""
    };
    let lifecycle_tag = match doc.frontmatter.lifecycle {
        Lifecycle::Active => String::new(),
        other => format!(
            r#"<span class="cm-inline-tag mono">{}</span>"#,
            escape_html(&other.to_string())
        ),
    };

    let ref_payload = build_referee_report_payload(td, ws_eval, card_id);
    let has_ref_tab = ref_payload.is_some();
    let tabs_html = if let Some(ref payload) = ref_payload {
        let total = payload.total_runs();
        format!(
            r#"<div class="cm-tabs" role="tablist">
  <button type="button" class="cm-tab is-active" data-cm-tab="card" role="tab" aria-selected="true" title="View statement, proof, checks, dependencies, and notes">Card</button>
  <button type="button" class="cm-tab" data-cm-tab="referee" role="tab" aria-selected="false" title="Read full blind referee passes and audit history">Referee report ({total})</button>
</div>"#
        )
    } else {
        String::new()
    };

    let doc_col = render_document_column(ws, td, doc, st, card_id);
    let status_meta = render_status_and_referee_summary(ws, td, doc, st, card_id, has_ref_tab);
    let checks_meta = render_checks_block(td, doc, st, card_id);
    let dag_meta = render_dag_and_refs(ws, td, ws_eval, doc, card_id);
    let ref_panel = ref_payload
        .as_ref()
        .map(|p| {
            format!(
                r#"<div class="cm-ref-panel" data-cm-panel="referee" hidden>{}</div>"#,
                render_referee_report_inline_html(p)
            )
        })
        .unwrap_or_default();

    let macros_json = json_for_script(&thread_katex_macros(ws, &td.slug));
    let wb_href = escape_html(&crate::web::urls::card_url(&td.slug, card_id));
    let t_esc = escape_html(&td.slug);
    let c_esc = escape_html(card_id);
    let title_esc = escape_html(&doc.frontmatter.title);
    let state_esc = escape_html(&st.label);
    let hash_esc = escape_html(&st.short_hash);

    format!(
        r##"<div class="cm-shell" data-cm-card="{t_esc}/{c_esc}">
  <div class="cm-head">
    <div class="cm-head-main">
      <div class="cm-head-meta">
        <button type="button" class="btn ms-xs ghost cm-back-btn" data-cm-back="1" title="Return to previous card (Alt+Left)" hidden>&larr; Back</button>
        <span class="c-kind">{kind_lbl}</span>
        {status_chip}
        <span class="small muted">{state_esc}</span>
        {lock_html}
        {lifecycle_tag}
        <span class="subtle" aria-hidden="true">&middot;</span>
        <span class="mono subtle cm-slug">{t_esc}/{c_esc}</span>
        <code class="cm-hash" title="Current Merkle revision hash">{hash_esc}</code>
      </div>
      <h2 class="cm-title" id="card-modal-title">{title_esc}</h2>
    </div>
    <div class="cm-head-acts">
      <a class="btn ctrl-sm" href="{wb_href}" title="Open this card in the Workbench for editing or running checks">Open in Workbench &nearr;</a>
      <button type="button" class="btn ctrl-sm ghost cm-close-btn" data-cm-close="1" aria-label="Close card modal" title="Close (Esc)">&times;</button>
    </div>
  </div>
  {tabs_html}
  <div class="cm-body">
    <div class="cm-grid" data-cm-panel="card">
      <div class="cm-doc-col">{doc_col}</div>
      <aside class="cm-meta-col">{status_meta}{checks_meta}{dag_meta}</aside>
    </div>
    {ref_panel}
  </div>
  <script type="application/json" data-cm-macros="1">{macros_json}</script>
</div>"##
    )
}
