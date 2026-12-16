use super::super::ui::render_driver_options;
use super::ClaimPaneCtx;
use super::lean::LeanPaneRender;
use crate::markdown::escape_html;
use crate::merkle::is_check_receipt_current_for_state;
use crate::model::*;

pub(super) fn render_prior_check_failures(
    ctx: &ClaimPaneCtx<'_>,
    shown_failing_receipts: &[&CheckReceipt],
) -> String {
    let Some(ev_doc) = ctx.ev else {
        return String::new();
    };
    const MAX_WB_CHECK_FAILURES: usize = 20;
    let prior_failures: Vec<&CheckFailureEntry> = ev_doc
        .check_failure_history
        .iter()
        .rev()
        .filter(|entry| {
            !shown_failing_receipts
                .iter()
                .any(|r| entry.matches_receipt(r))
        })
        .collect();
    if prior_failures.is_empty() {
        return String::new();
    }
    let mut hist_items = String::new();
    for entry in prior_failures.iter().take(MAX_WB_CHECK_FAILURES) {
        let stmt_lbl = match entry.statement_hash.as_deref() {
            Some(s) if s == ctx.st.statement_hash => "current stmt".to_string(),
            Some(s) => {
                let short: String = s.chars().take(7).collect();
                format!("prior stmt {short}")
            }
            None => "stmt unknown".to_string(),
        };
        let git_lbl = entry
            .git_sha
            .as_deref()
            .map(|g| {
                let short: String = g.chars().take(7).collect();
                format!(" &middot; git {}", escape_html(&short))
            })
            .unwrap_or_default();
        let ax_html = entry
            .lean_axioms
            .as_ref()
            .map(|ax| {
                let disp = if ax.is_empty() {
                    "none".to_string()
                } else {
                    ax.join(", ")
                };
                format!(
                    r#"<div class="rr-check-path">Axioms: <code>{}</code></div>"#,
                    escape_html(&disp)
                )
            })
            .unwrap_or_default();
        let out_opt = format_check_output_tails(&entry.stdout_tail, &entry.stderr_tail);
        let pre_html = match out_opt.as_deref() {
            Some(txt) => format!(r#"<pre class="rr-code-pre">{}</pre>"#, escape_html(txt)),
            None => r#"<div class="small muted" style="margin-top:4px">(no stdout/stderr captured)</div>"#
                .to_string(),
        };
        let capture_html = ctx.dead_end_capture_form(
            &entry.check_id,
            entry.exit_code,
            &stmt_lbl,
            out_opt.as_deref(),
            entry.lean_axioms.as_deref(),
        );
        hist_items.push_str(&format!(
            r#"<div class="rr-cx-item">
  <div class="rr-cx-head"><strong><code>{cid_e}</code></strong> <span class="small muted">({kind} &middot; exit {exit} &middot; {ran_at} &middot; {stmt}{git})</span></div>
  {ax_html}{pre_html}{capture_html}
</div>"#,
            cid_e = escape_html(&entry.check_id),
            kind = escape_html(entry.kind.label()),
            exit = entry.exit_code,
            ran_at = escape_html(&entry.ran_at.format("%Y-%m-%d %H:%M UTC").to_string()),
            stmt = escape_html(&stmt_lbl),
            git = git_lbl,
        ));
    }
    if prior_failures.len() > MAX_WB_CHECK_FAILURES {
        hist_items.push_str(&format!(
            r#"<div class="small muted" style="margin-top:6px">Showing newest {MAX_WB_CHECK_FAILURES} of {} recorded failures (full history in <code>.evidence/</code>).</div>"#,
            prior_failures.len()
        ));
    }
    format!(
        r#"<details class="rr-subform" id="rr-check-failure-history">
  <summary class="small muted">Prior check failures ({})</summary>
  {hist_items}
</details>"#,
        prior_failures.len()
    )
}

pub(super) fn render_bound_checks_section(ctx: &ClaimPaneCtx<'_>, lean: &LeanPaneRender) -> String {
    let mut checks_html = String::new();
    let mut shown_failing_receipts: Vec<&CheckReceipt> = Vec::new();
    for ch in &ctx.doc.frontmatter.checks {
        let rec = ctx.ev.and_then(|e| e.checks.get(&ch.id));
        let kind_label = match ch.kind {
            CheckKind::Falsification => "Falsification",
            CheckKind::Sanity => "Sanity (non-proving)",
            CheckKind::FormalProof => "Formal (Lean 4)",
        };
        let (st_cls, st_txt) = match rec {
            None => ("muted", "Unrun".to_string()),
            Some(r) if !is_check_receipt_current_for_state(ctx.td, ch, r, ctx.st) => (
                "warning",
                if ctx.doc.frontmatter.kind == CardKind::DeadEnd
                    && ch.kind == CheckKind::Falsification
                {
                    format!("Stale ({})", if !r.passed { "cx" } else { "no cx" })
                } else {
                    format!("Stale ({})", if r.passed { "pass" } else { "fail" })
                },
            ),
            Some(r)
                if ctx.doc.frontmatter.kind == CardKind::DeadEnd
                    && ch.kind == CheckKind::Falsification =>
            {
                if !r.passed {
                    ("muted", "CX WITNESS".to_string())
                } else {
                    ("warning", "NO CX".to_string())
                }
            }
            Some(r) if r.passed => ("success", "PASS".to_string()),
            Some(_) => ("error", "FAIL".to_string()),
        };
        let status_html = format!(
            r#"<span class="rr-status-inline {st_cls}"><span class="rr-dot {st_cls}"></span>{st_txt}</span>"#
        );
        let run_btn = if ctx.mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/run-check" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="check_id" value="{chid}" />
  <button type="submit" class="rr-btn-compact">Run</button>
</form>"#,
                slug = ctx.slug,
                cid = ctx.cid,
                csrf = ctx.csrf_esc,
                chid = escape_html(&ch.id)
            )
        };
        let lean_block = rec
            .and_then(|r| {
                if r.lean_axioms.is_none() && r.lean_signature.is_none() {
                    return None;
                }
                let mut s = String::new();
                if let Some(ref ax) = r.lean_axioms {
                    let ax_display = if ax.is_empty() {
                        "none".to_string()
                    } else {
                        ax.join(", ")
                    };
                    s.push_str(&format!(
                        r#"<div class="rr-check-path">Axioms: <code>{}</code></div>"#,
                        escape_html(&ax_display)
                    ));
                }
                if let Some(ref sig) = r.lean_signature {
                    s.push_str(&format!(
                        r#"<pre class="rr-code-pre">{}</pre>"#,
                        escape_html(sig)
                    ));
                }
                Some(s)
            })
            .unwrap_or_default();
        let tail_block = rec
            .and_then(|r| {
                let out_opt = format_check_output_tails(&r.stdout_tail, &r.stderr_tail);
                let is_non_cx_fail =
                    !r.passed && !is_dead_end_cx_witness(ctx.doc.frontmatter.kind, r.kind);
                if is_non_cx_fail {
                    shown_failing_receipts.push(r);
                }
                let show_capture = is_non_cx_fail
                    && !ctx.mode.is_read_only()
                    && ctx.doc.frontmatter.kind != CardKind::DeadEnd;
                if out_opt.is_none() && !show_capture {
                    return None;
                }
                let body_html = match out_opt.as_deref() {
                    Some(txt) => format!(r#"<pre class="rr-code-pre">{}</pre>"#, escape_html(txt)),
                    None => r#"<div class="small muted" style="margin-top:6px">(no stdout/stderr captured)</div>"#
                        .to_string(),
                };
                let capture_html = if show_capture {
                    let stmt_tag = if is_check_receipt_current_for_state(ctx.td, ch, r, ctx.st) {
                        "current stmt"
                    } else {
                        "prior/stale check"
                    };
                    ctx.dead_end_capture_form(
                        &r.check_id,
                        r.exit_code,
                        stmt_tag,
                        out_opt.as_deref(),
                        r.lean_axioms.as_deref(),
                    )
                } else {
                    String::new()
                };
                Some(format!(
                    r#"<details class="rr-subform"><summary class="small muted">Output (exit {}, {}ms)</summary>{body_html}{capture_html}</details>"#,
                    r.exit_code, r.duration_ms
                ))
            })
            .unwrap_or_default();

        let inspect_lean_btn = if ch.kind == CheckKind::FormalProof
            && let Ok(p) = crate::workspace::safe_join(&ctx.td.dir, &ch.path)
            && let Some(&fidx) = lean.file_idx_by_canon.get(&p.canonicalize().unwrap_or(p))
        {
            let tline = lean.target_line_by_check.get(&ch.id).copied().unwrap_or(0);
            format!(
                r#" <span class="meta-sep">&middot;</span><button type="button" class="btn-link lean-inspect-btn" onclick="inspectLeanCheck({fidx}, {tline})">Inspect Lean</button>"#
            )
        } else {
            String::new()
        };
        let changed_imports_note = if ch.kind == CheckKind::FormalProof
            && let Some(r) = rec
            && !is_check_receipt_current_for_state(ctx.td, ch, r, ctx.st)
            && ctx.st.matches_receipt_hash(&r.claim_hash)
            && let Ok(p) = crate::workspace::safe_join(&ctx.td.dir, &ch.path)
            && p.is_file()
        {
            let closure = crate::lean::resolve_local_lean_imports(
                &ctx.ws.root,
                &ctx.td.dir,
                &p,
                ch.module.as_deref(),
            );
            let mut changed: Vec<String> = Vec::new();
            for (imp_rel, cur_sha) in &closure.imports {
                if r.lean_import_hashes.get(imp_rel) != Some(cur_sha) {
                    changed.push(imp_rel.clone());
                }
            }
            for old_rel in r.lean_import_hashes.keys() {
                if !closure.imports.contains_key(old_rel) {
                    changed.push(format!("{old_rel} (removed)"));
                }
            }
            if !changed.is_empty() {
                let shown: Vec<String> = changed
                    .iter()
                    .take(3)
                    .map(|c| format!("<code>{}</code>", escape_html(c)))
                    .collect();
                let extra = if changed.len() > 3 {
                    format!(" (+{})", changed.len() - 3)
                } else {
                    String::new()
                };
                format!(
                    r#"<div class="rr-check-path">Changed Lean import(s): {}{extra}</div>"#,
                    shown.join(", ")
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        checks_html.push_str(&format!(
            r#"<div class="check-row">
  <div class="rr-check-head">
    <strong>{kind_label}</strong>
    <div class="rr-check-actions">{status_html}{run_btn}</div>
  </div>
  <div class="rr-check-path"><code>{path}</code>{target}{inspect_lean_btn}</div>
  {changed_imports_note}
  {lean_block}
  {tail_block}
</div>"#,
            path = escape_html(&ch.path),
            target = ch
                .target
                .as_ref()
                .map(|t| format!(" :: <code>{}</code>", escape_html(t)))
                .unwrap_or_default(),
        ));
    }
    if checks_html.is_empty() {
        checks_html.push_str(r#"<div class="small muted">No checks bound in frontmatter.</div>"#);
    }
    checks_html.push_str(&render_prior_check_failures(ctx, &shown_failing_receipts));
    checks_html
}

pub(super) fn render_claim_verify_and_manual_forms(ctx: &ClaimPaneCtx<'_>) -> String {
    let ref_rec = ctx.ref_rec();
    let st = ctx.st;
    let slug = &ctx.slug;
    let cid = &ctx.cid;
    let csrf = &ctx.csrf_esc;

    let has_current_fail =
        st.referee_current && ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Fail);
    let has_open_gap = st.referee_current
        && ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Gap)
        && !st.referee_gap_waived;
    let mut other_warns = Vec::new();
    if !st.referee_current {
        other_warns.push("no current referee pass");
    } else if ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Abstain) {
        other_warns.push("referee abstained on current hash");
    }
    if st.has_failed_check {
        other_warns.push("a bound check failed");
    }
    if st.check_modified_since_referee {
        other_warns.push("check script modified since last referee pass");
    }
    if ctx.td.config.mode == VerificationMode::Formal && !st.has_passed_formal {
        other_warns.push("formal thread missing passing formal_proof check");
    }
    if st
        .taint_entries
        .iter()
        .any(|te| te.kind != TaintKind::OpenRefereeGap)
    {
        other_warns.push("upstream or source flags present");
    }
    let warn_box = if has_open_gap && other_warns.is_empty() {
        r#"<div class="rr-blocker-line">Open referee gap on this revision. Check the box below with a reason to waive it and unblock downstream cards.</div>"#.to_string()
    } else if has_open_gap {
        format!(
            r#"<div class="rr-blocker-line">Open referee gap plus {}. Waiving clears only the gap; other flags stay until resolved.</div>"#,
            other_warns.join(", ")
        )
    } else if !other_warns.is_empty() {
        format!(
            r#"<div class="rr-blocker-line">Override: {}. Card stays flagged until cleared.</div>"#,
            other_warns.join(", ")
        )
    } else {
        String::new()
    };
    let waive_checkbox = if has_open_gap {
        format!(
            r#"<label class="rr-check-opt"><input type="checkbox" name="waive_gap" value="1" /><span>Waive open referee gap on <code>{}</code> (requires reason below)</span></label>"#,
            escape_html(&st.short_hash)
        )
    } else {
        String::new()
    };
    let note_required = has_open_gap || !other_warns.is_empty();
    let note_ph = if has_open_gap {
        "Reason for waiving/accepting gap (required)"
    } else if !other_warns.is_empty() {
        "Override reason (required)"
    } else {
        "Optional sign-off note"
    };
    let second_opinion_html = if st.referee_current && !ctx.runnable.is_empty() {
        let last_drv = ref_rec
            .and_then(|r| r.driver.as_deref())
            .or(ctx.effective_ref_driver.as_deref())
            .unwrap_or("");
        let last_fam = ref_rec.and_then(|r| {
            crate::drivers::resolve_record_model_family(
                r.model_family.as_deref(),
                r.driver.as_deref(),
                r.model.as_deref(),
                ctx.drivers,
            )
        });
        let preferred_alt = ctx
            .runnable
            .iter()
            .find(|(n, cfg)| {
                *n != last_drv
                    && last_fam.as_deref().is_some_and(|lf| {
                        crate::drivers::infer_model_family(None, Some(cfg)).is_some_and(|f| f != lf)
                    })
            })
            .or_else(|| ctx.runnable.iter().find(|(n, _)| *n != last_drv))
            .map(|(n, _)| *n)
            .unwrap_or(last_drv);
        let so_opts = render_driver_options(&ctx.runnable, preferred_alt);
        let def_eff = ctx
            .effective_settings
            .as_ref()
            .map_or(EffortLevel::High, |s| s.default_referee_effort);
        format!(
            r#"<details class="rr-subform">
  <summary>Get second opinion</summary>
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="driver" aria-label="Second opinion driver">{so_opts}</select>
    <input type="text" name="model" placeholder="Model override (optional, e.g. opus, o3)" />
    <select name="effort" aria-label="Second opinion effort">
      <option value="">Effort: default ({def_eff})</option>
      <option value="low">low</option>
      <option value="medium">medium</option>
      <option value="high">high</option>
      <option value="max">max</option>
    </select>
    <button type="submit">Run second opinion</button>
  </form>
</details>"#,
        )
    } else {
        String::new()
    };
    let verify_section_html = if has_current_fail {
        r#"<div class="rr-blocker-line">Current referee verdict is FAIL — human sign-off is blocked until the error is fixed and re-refereed.</div>"#.to_string()
    } else {
        format!(
            r#"{warn_box}
  <form method="post" action="/t/{slug}/c/{cid}/verify" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    {waive_checkbox}
    <input type="text" name="note" placeholder="{note_ph}" {req_attr} />
    <button type="submit" class="primary">Stamp sign-off ({h})</button>
  </form>"#,
            h = escape_html(&st.short_hash),
            req_attr = if note_required { "required" } else { "" },
        )
    };
    format!(
        r#"{second_opinion_html}<details class="rr-subform">
  <summary><strong>Verify (human sign-off)</strong></summary>
  {verify_section_html}
</details>
<details class="rr-subform">
  <summary class="muted">Record manual referee verdict</summary>
  <form method="post" action="/t/{slug}/c/{cid}/referee" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="verdict">
      <option value="PASS">PASS</option>
      <option value="GAP">GAP</option>
      <option value="ABSTAIN">ABSTAIN</option>
      <option value="FAIL">FAIL</option>
      <option value="AUTO">Auto-parse pasted verdict</option>
    </select>
    <input type="text" name="reviewer" value="human" required />
    <textarea name="notes" rows="3" required placeholder="Findings..."></textarea>
    <button type="submit">Record verdict</button>
  </form>
</details>"#,
    )
}

pub(super) fn render_card_lifecycle_controls(ctx: &ClaimPaneCtx<'_>) -> String {
    let slug = &ctx.slug;
    let cid = &ctx.cid;
    let csrf = &ctx.csrf_esc;
    let kind_disabled = if ctx.st.statement_locked {
        " disabled"
    } else {
        ""
    };
    let kind_title = if ctx.st.statement_locked {
        r#" title="Unlock statement before changing card kind""#
    } else {
        ""
    };
    let kind_extra = if ctx.st.statement_locked {
        r#"<div class="small muted" style="margin-top:4px">Unlock statement to change card kind.</div>"#
            .to_string()
    } else if ctx.doc.frontmatter.kind == CardKind::Claim
        && crate::workspace::has_substantive_proof(ctx.doc)
    {
        r#"<label class="rr-check-opt" style="margin-top:4px"><input type="checkbox" name="force" value="1" form="wb-kind-form" /><span>Keep existing proof when converting off claim</span></label>"#
            .to_string()
    } else {
        String::new()
    };
    let prio_row = if ctx.doc.frontmatter.kind == CardKind::Claim {
        format!(
            r#"
<div class="rr-lifecycle-row">
  <span class="muted">Priority</span>
  <form method="post" action="/t/{slug}/c/{cid}/priority">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="priority" aria-label="Frontier priority">
      <option value="high"{p_hi}>high</option>
      <option value="normal"{p_nm}>normal</option>
      <option value="low"{p_lo}>low</option>
    </select>
    <button type="submit" class="rr-btn-compact">Update</button>
  </form>
</div>"#,
            p_hi = if ctx.doc.frontmatter.priority == CardPriority::High {
                " selected"
            } else {
                ""
            },
            p_nm = if ctx.doc.frontmatter.priority == CardPriority::Normal {
                " selected"
            } else {
                ""
            },
            p_lo = if ctx.doc.frontmatter.priority == CardPriority::Low {
                " selected"
            } else {
                ""
            },
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="rr-lifecycle-row"{kind_title}>
  <span class="muted">Kind</span>
  <form id="wb-kind-form" method="post" action="/t/{slug}/c/{cid}/kind">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="kind" aria-label="Card kind"{kind_disabled}>
      <option value="claim"{k_clm}>claim</option>
      <option value="definition"{k_def}>definition</option>
      <option value="example"{k_ex}>example</option>
      <option value="dead_end"{k_dead}>dead_end</option>
    </select>
    <button type="submit" class="rr-btn-compact"{kind_disabled}>Update</button>
  </form>
</div>{kind_extra}
<div class="rr-lifecycle-row">
  <span class="muted">Lifecycle</span>
  <form method="post" action="/t/{slug}/c/{cid}/lifecycle">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="lifecycle" aria-label="Claim lifecycle">
      <option value="active"{lc_act}>active</option>
      <option value="parked"{lc_prk}>parked</option>
      <option value="superseded"{lc_sup}>superseded</option>
      <option value="abandoned"{lc_abn}>abandoned</option>
    </select>
    <button type="submit" class="rr-btn-compact">Update</button>
  </form>
</div>{prio_row}"#,
        k_clm = if ctx.doc.frontmatter.kind == CardKind::Claim {
            " selected"
        } else {
            ""
        },
        k_def = if ctx.doc.frontmatter.kind == CardKind::Definition {
            " selected"
        } else {
            ""
        },
        k_ex = if ctx.doc.frontmatter.kind == CardKind::Example {
            " selected"
        } else {
            ""
        },
        k_dead = if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
            " selected"
        } else {
            ""
        },
        lc_act = if ctx.doc.frontmatter.lifecycle == Lifecycle::Active {
            " selected"
        } else {
            ""
        },
        lc_prk = if ctx.doc.frontmatter.lifecycle == Lifecycle::Parked {
            " selected"
        } else {
            ""
        },
        lc_sup = if ctx.doc.frontmatter.lifecycle == Lifecycle::Superseded {
            " selected"
        } else {
            ""
        },
        lc_abn = if ctx.doc.frontmatter.lifecycle == Lifecycle::Abandoned {
            " selected"
        } else {
            ""
        },
    )
}
