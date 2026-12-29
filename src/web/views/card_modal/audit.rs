use super::CardModalCtx;
use crate::drivers::runnable_drivers;
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::is_check_receipt_current_cached;
use crate::model::{
    CardKind, CheckKind, CheckReceipt, Lifecycle, StatementAction, format_check_output_tails,
};
use crate::web::urls;
use crate::web::views::graph::{
    collect_card_blockers, collect_card_dead_ends, collect_card_downstream, spool_ref_dot_tone,
};
use crate::web::views::referee_report::{RefereeReportPayload, render_referee_report_inline_html};
use crate::web::views::ui::render_driver_options;

fn render_sticky_action_bar(ctx: &CardModalCtx<'_>) -> String {
    if ctx.mode.is_static_export() {
        return String::new();
    }
    let slug = escape_html(&ctx.td.slug);
    let cid = escape_html(ctx.card_id);
    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let is_clean = crate::graph::card_status_glyph(ctx.st).tone == "ok";
    let ctx_url = format!("/t/{slug}/c/{cid}/context-prompt");
    let ref_url = format!("/t/{slug}/c/{cid}/referee-prompt");

    let mut rows = String::new();
    if !ctx.mode.is_read_only() && is_claim {
        let runnable = ctx.drivers.map(runnable_drivers).unwrap_or_default();
        let sel_drv = ctx.default_referee_driver.unwrap_or("");
        if !runnable.is_empty() {
            let opts = render_driver_options(&runnable, sel_drv);
            let run_cls = if is_clean { "btn" } else { "btn primary" };
            let running = ctx.active_jobs.referee.is_some();
            let blocked_reason = if ctx.st.statement_lock_broken {
                Some("Resolve the statement lock mismatch before running referee")
            } else if ctx.st.has_direct_corrupt_evidence() {
                Some("Fix corrupt evidence receipt before running referee")
            } else {
                None
            };
            let dis = if running || blocked_reason.is_some() {
                " disabled"
            } else {
                ""
            };
            let title_attr = blocked_reason
                .map(|r| format!(r#" title="{r}""#))
                .unwrap_or_default();
            let run_lbl = if running { "Running..." } else { "Run referee" };
            rows.push_str(&format!(
                r#"<div class="cm-audit-row">
  <select id="cm-ref-driver" name="driver" class="cm-ctrl" aria-label="Referee driver" data-cm-mut="1">{opts}</select>
  <button type="button" class="{run_cls}" data-cm-act="run-referee" data-cm-mut="1"{dis}{title_attr}>{run_lbl}</button>
</div>"#
            ));
        }
    }

    let ref_prompt_btn = if is_claim {
        format!(
            r#"<button type="button" class="btn" data-copy-prompt-url="{ref_url}" title="Copy blind referee prompt for a fresh zero-history reviewer">Copy blind referee prompt</button>"#
        )
    } else {
        String::new()
    };
    rows.push_str(&format!(
        r#"<div class="cm-audit-row">
  <button type="button" class="btn" data-copy-prompt-url="{ctx_url}" title="Copy statement, proof, premises, and conventions for an external chat">Copy card context</button>
  {ref_prompt_btn}
</div>"#
    ));

    let active_job = ctx
        .active_jobs
        .referee
        .as_ref()
        .or(ctx.active_jobs.fidelity.as_ref());
    let tray_hidden = if active_job.is_some() { "" } else { " hidden" };
    let job_stream_attr = active_job
        .map(|j| {
            format!(
                r#" data-job-stream-url="/api/jobs/{}/stream""#,
                escape_html(&j.job_id)
            )
        })
        .unwrap_or_default();
    let cancel_attr = active_job
        .filter(|j| j.cancellable)
        .map(|j| {
            format!(
                r#" data-job-cancel-url="/api/jobs/{}/cancel""#,
                escape_html(&j.job_id)
            )
        })
        .unwrap_or_default();
    let cancel_hidden = if active_job.is_some_and(|j| j.cancellable) {
        ""
    } else {
        " hidden"
    };

    format!(
        r#"<div class="cm-audit-sticky">
  {rows}
  <div class="cm-audit-edit-note" data-cm-edit-note="1" hidden>Save or cancel edits before running referee or checks.</div>
  <div class="cm-job-tray" id="cm-job-tray"{tray_hidden}>
    <div class="cm-job-tray-head">
      <span id="cm-job-status" class="xs muted">Running...</span>
      <button type="button" id="cm-job-cancel" class="btn xs danger"{cancel_attr}{cancel_hidden}>Cancel</button>
    </div>
    <pre id="cm-job-log" class="cm-sse-tray"{job_stream_attr}></pre>
  </div>
</div>"#
    )
}

fn render_inline_math_text(raw: &str) -> String {
    let rendered = render_markdown_with_math(raw);
    let trimmed = rendered.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<p>")
        .and_then(|s| s.strip_suffix("</p>"))
        && !inner.contains("</p>")
    {
        return inner.to_string();
    }
    trimmed.to_string()
}

fn render_blockers_section(ctx: &CardModalCtx<'_>) -> String {
    if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        return String::new();
    }
    let blockers = collect_card_blockers(ctx.td, ctx.st, ctx.card_id);
    if blockers.is_empty() {
        return String::new();
    }
    let mut rows = String::new();
    for (is_err, msg) in blockers.iter().take(8) {
        let tone = if *is_err { "err" } else { "warn" };
        rows.push_str(&format!(
            r#"<div class="cm-flat-blocker {tone}">{}</div>"#,
            render_inline_math_text(msg)
        ));
    }
    if blockers.len() > 8 {
        rows.push_str(&format!(
            r#"<div class="cm-flat-blocker mute">+{} more</div>"#,
            blockers.len() - 8
        ));
    }
    format!(
        r#"<div class="cm-hr-sec">
  <div class="cm-hr-head"><span class="cm-hr-lbl">Blockers ({})</span></div>
  {rows}
</div>"#,
        blockers.len()
    )
}

fn check_row_status(
    ctx: &CardModalCtx<'_>,
    ch: &crate::model::CheckSpec,
    rec: Option<&CheckReceipt>,
) -> (&'static str, String, bool) {
    match rec {
        None => ("mute", "Unrun".to_string(), false),
        Some(r) if !is_check_receipt_current_cached(ctx.td, ch, r, ctx.st) => (
            "warn",
            format!("Stale ({})", if r.passed { "pass" } else { "fail" }),
            !r.passed,
        ),
        Some(r)
            if ctx.doc.frontmatter.kind == CardKind::DeadEnd
                && ch.kind == CheckKind::Falsification =>
        {
            if crate::model::is_dead_end_cx_witness_receipt(CardKind::DeadEnd, r) {
                ("mute", "COUNTEREXAMPLE".to_string(), true)
            } else if r.passed {
                ("warn", "NO CX".to_string(), false)
            } else if r.is_runner_error() {
                ("err", "ERROR".to_string(), true)
            } else {
                ("err", "FAIL".to_string(), true)
            }
        }
        Some(r) if r.passed => ("ok", format!("{}ms", r.duration_ms), false),
        Some(r) if r.is_runner_error() => ("err", "ERROR".to_string(), true),
        Some(_) => ("err", "FAIL".to_string(), true),
    }
}

fn render_checks_section(ctx: &CardModalCtx<'_>) -> String {
    let ev = ctx.td.evidence.get(ctx.card_id);
    let has_history = ev.is_some_and(|e| !e.check_failure_history.is_empty());
    if ctx.doc.frontmatter.checks.is_empty() && !has_history {
        return String::new();
    }
    let mut rows = String::new();
    let mut shown_failures: Vec<&CheckReceipt> = Vec::new();
    let mut first_fail_opened = false;

    for ch in &ctx.doc.frontmatter.checks {
        let rec = ev.and_then(|e| e.checks.get(&ch.id));
        let (tone, badge, show_tail) = check_row_status(ctx, ch, rec);
        if let Some(r) = rec
            && !r.passed
        {
            shown_failures.push(r);
        }
        let kind_lbl = match ch.kind {
            CheckKind::Falsification => "falsification",
            CheckKind::Sanity => "sanity",
            CheckKind::FormalProof => "formal_proof",
        };
        let run_btn = if !ctx.mode.is_read_only() {
            let running = ctx.active_jobs.checks.contains_key(&ch.id);
            let dis = if running { " disabled" } else { "" };
            let lbl = if running { "..." } else { "Run" };
            format!(
                r#"<button type="button" class="btn xs" data-cm-run-check="{}" data-cm-mut="1"{dis}>{lbl}</button>"#,
                escape_html(&ch.id)
            )
        } else {
            String::new()
        };
        let axioms_html = rec
            .and_then(|r| r.lean_axioms.as_ref())
            .map(|ax| {
                let txt = if ax.is_empty() {
                    "none".to_string()
                } else {
                    ax.join(", ")
                };
                format!(
                    r#"<div class="mono xs muted truncate">axioms: {}</div>"#,
                    escape_html(&txt)
                )
            })
            .unwrap_or_default();
        let changed_imports_html = if ch.kind == CheckKind::FormalProof
            && let Some(r) = rec
            && !r.lean_import_hashes.is_empty()
            && let Some((_, cur_imports)) =
                crate::lean::compute_check_file_hash_and_imports(&ctx.ws.root, &ctx.td.dir, ch)
        {
            let mut changed: Vec<String> = Vec::new();
            for (p, old_h) in &r.lean_import_hashes {
                if cur_imports.get(p) != Some(old_h) {
                    changed.push(p.clone());
                }
            }
            for p in cur_imports.keys() {
                if !r.lean_import_hashes.contains_key(p) {
                    changed.push(p.clone());
                }
            }
            if changed.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<div class="xs t-warn">Changed Lean import(s): <code>{}</code></div>"#,
                    escape_html(&changed.join(", "))
                )
            }
        } else {
            String::new()
        };
        let tail_html = if show_tail {
            let tail_opt =
                rec.and_then(|r| format_check_output_tails(&r.stdout_tail, &r.stderr_tail));
            let empty_fail = rec.is_some_and(|r| !r.passed) && tail_opt.is_none();
            let text_opt = if empty_fail {
                Some("(no stdout/stderr captured)".to_string())
            } else {
                tail_opt
            };
            text_opt
                .map(|tail| {
                    let snip: String = tail.chars().take(1200).collect();
                    let open_attr = if !first_fail_opened {
                        first_fail_opened = true;
                        " open"
                    } else {
                        ""
                    };
                    let cx_cls = if rec.is_some_and(|r| {
                        crate::model::is_dead_end_cx_witness_receipt(ctx.doc.frontmatter.kind, r)
                    }) {
                        " cx"
                    } else {
                        ""
                    };
                    format!(
                        r#"<details class="cm-disc"{open_attr}><summary><span class="xs muted"><span class="cm-chev">&#9656;</span>Output tail</span></summary><pre class="cm-flat-tail{cx_cls}">{}</pre></details>"#,
                        escape_html(&snip)
                    )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let badge_cls = if tone == "err" { "t-err" } else { "muted" };
        let path_e = escape_html(ch.path.trim());
        rows.push_str(&format!(
            r#"<div class="cm-flat-check">
  <div class="cm-flat-check-top">
    <span class="cm-flat-check-name truncate" title="{path_e}"><span class="st-dot {tone}" style="margin-right:6px"></span>{}</span>
    <span class="cm-flat-check-acts"><span class="mono xs {badge_cls}">{}</span>{run_btn}</span>
  </div>
  <div class="mono xs muted truncate">{kind_lbl} &middot; {path_e}</div>
  {axioms_html}{changed_imports_html}{tail_html}
</div>"#,
            escape_html(&ch.id),
            escape_html(&badge),
        ));
    }

    let prior_failures: Vec<&crate::model::CheckFailureEntry> = ev
        .map(|e| {
            e.check_failure_history
                .iter()
                .filter(|h| !shown_failures.iter().any(|r| h.matches_receipt(r)))
                .collect()
        })
        .unwrap_or_default();
    if !prior_failures.is_empty() {
        let mut hist_rows = String::new();
        for h in prior_failures.iter().rev().take(6) {
            let tail = format_check_output_tails(&h.stdout_tail, &h.stderr_tail)
                .unwrap_or_else(|| "(no stdout/stderr captured)".to_string());
            let snip: String = tail.chars().take(600).collect();
            let mut meta_bits = vec![format!("exit {}", h.exit_code)];
            if let Some(sh) = h.statement_hash.as_deref().filter(|s| !s.is_empty()) {
                let s7: String = sh.chars().take(7).collect();
                meta_bits.push(format!("stmt {}", escape_html(&s7)));
            }
            if let Some(gs) = h.git_sha.as_deref().filter(|s| !s.is_empty()) {
                let g7: String = gs.chars().take(7).collect();
                meta_bits.push(format!("git {}", escape_html(&g7)));
            }
            hist_rows.push_str(&format!(
                r#"<div class="xs muted"><code>{}</code> ({})</div><pre class="cm-flat-tail">{}</pre>"#,
                escape_html(&h.check_id),
                meta_bits.join(" &middot; "),
                escape_html(&snip),
            ));
        }
        rows.push_str(&format!(
            r#"<details class="cm-disc" id="cm-check-failure-history"><summary><span class="xs muted"><span class="cm-chev">&#9656;</span>Prior check failures ({})</span></summary><div class="cm-disc-body">{hist_rows}</div></details>"#,
            prior_failures.len()
        ));
    }

    format!(
        r#"<div class="cm-hr-sec">
  <div class="cm-hr-head"><span class="cm-hr-lbl">Check scripts ({})</span></div>
  {rows}
</div>"#,
        ctx.doc.frontmatter.checks.len()
    )
}

fn fid_tone_cls(verdict: &str) -> &'static str {
    match verdict.trim().to_ascii_lowercase().as_str() {
        "equivalent" => "muted",
        "stronger" | "abstain" => "t-warn",
        _ => "t-err",
    }
}

fn render_verify_and_fidelity(ctx: &CardModalCtx<'_>) -> String {
    if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        return String::new();
    }
    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let ev = ctx.td.evidence.get(ctx.card_id);
    let latest_fid = ev.and_then(|e| {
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
    let fid_is_cur = latest_fid.is_some_and(|h| h.to_statement_hash == ctx.st.statement_hash);

    let signed_by_suffix = ev
        .and_then(|e| e.human_signoff.as_ref())
        .and_then(|hs| hs.signed_by.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|who| format!(" by {}", escape_html(who)))
        .unwrap_or_default();

    if ctx.mode.is_static_export() {
        let mut s = String::new();
        if is_claim && ctx.st.human_current {
            s.push_str(&format!(
                r#"<div class="cm-ro-status-row"><span>Human sign-off</span><span class="xs muted">Signed{signed_by_suffix} (<code>{}</code>)</span></div>"#,
                escape_html(&ctx.st.short_hash)
            ));
        }
        if let Some(h) = latest_fid {
            let v = h.fidelity.as_deref().unwrap_or("recorded");
            let rsn = h.reason.as_deref().unwrap_or("");
            let tone = fid_tone_cls(v);
            let stale_note = if fid_is_cur {
                ""
            } else {
                " (from an earlier statement revision)"
            };
            s.push_str(&format!(
                r#"<div class="small muted" style="padding:6px 0"><strong>Statement fidelity:</strong> <code class="{tone}">{}</code>{stale_note} {}</div>"#,
                escape_html(v),
                escape_html(rsn)
            ));
        }
        if s.is_empty() {
            return String::new();
        }
        return format!(r#"<div class="cm-hr-sec cm-hr-compact">{s}</div>"#);
    }

    let fid_status_lbl = match latest_fid.and_then(|h| h.fidelity.as_deref()) {
        Some(v) if fid_is_cur => v.trim().to_string(),
        Some(v) => format!("{}, prior", v.trim()),
        None => "Not run".to_string(),
    };
    let signoff_lbl = if ctx.st.human_current {
        "Signed"
    } else {
        "Pending"
    };

    if ctx.mode.is_read_only() {
        let mut rows = String::new();
        if is_claim {
            let signed_detail = if ctx.st.human_current && !signed_by_suffix.is_empty() {
                format!("Signed{signed_by_suffix}")
            } else {
                signoff_lbl.to_string()
            };
            rows.push_str(&format!(
                r#"<div class="cm-ro-status-row"><span>Verify (human sign-off)</span><span class="xs muted">{signed_detail}</span></div>"#
            ));
        }
        let fid_badge_html = match latest_fid.and_then(|h| h.fidelity.as_deref()) {
            Some(v) if fid_is_cur => format!(
                r#"<span class="small {}">({})</span>"#,
                fid_tone_cls(v),
                escape_html(v.trim())
            ),
            Some(v) => format!(
                r#"<span class="small {}">({}, prior)</span>"#,
                fid_tone_cls(v),
                escape_html(v.trim())
            ),
            None => r#"<span class="xs muted">Not run</span>"#.to_string(),
        };
        let fid_detail = latest_fid
            .map(|h| {
                let rsn = h.reason.as_deref().unwrap_or("");
                let stale = if fid_is_cur {
                    ""
                } else {
                    " (from an earlier statement revision)"
                };
                format!(
                    r#"<div class="xs muted">Last check{stale}: {}</div>"#,
                    escape_html(rsn)
                )
            })
            .unwrap_or_default();
        let has_auto = ctx.auto_fidelity_label.is_some();
        let fid_prompt_url = format!(
            "/t/{}/c/{}/fidelity-prompt",
            escape_html(&ctx.td.slug),
            escape_html(ctx.card_id)
        );
        let init_dis = if has_auto { "" } else { " disabled" };
        rows.push_str(&format!(
            r#"<div class="cm-ro-status-row" title="Compares current statement against the last locked revision"><span>Statement fidelity check</span>{fid_badge_html}</div>{fid_detail}<div class="cm-ro-fid-copy" data-has-auto="{}"><button type="button" class="cm-txt-act" data-copy-prompt-url="{fid_prompt_url}"{init_dis}>Copy blind fidelity prompt</button></div>"#,
            if has_auto { "1" } else { "0" },
        ));
        return format!(r#"<div class="cm-hr-sec cm-hr-compact">{rows}</div>"#);
    }

    let mut out = String::new();
    if is_claim {
        let is_fail = ctx.st.referee_current
            && ev
                .and_then(|e| e.referee.as_ref())
                .is_some_and(|r| r.verdict == crate::model::RefereeVerdict::Fail);
        let has_gap = ctx.st.state == crate::model::EpistemicState::RefereeGap;
        let body_html = if is_fail {
            r#"<div class="xs t-err">Current referee verdict is FAIL. Human sign-off is blocked until the proof is revised.</div>"#.to_string()
        } else {
            let waive_html = if has_gap {
                r#"<label class="xs muted cm-check-lbl"><input type="checkbox" id="cm-waive-gap" name="waive_gap" data-cm-mut="1" /> Waive open referee GAP (requires note)</label>"#
            } else {
                ""
            };
            let btn_cls = if ctx.st.human_current {
                "btn xs"
            } else {
                "btn xs primary"
            };
            let signoff_note_html = ev
                .and_then(|e| e.human_signoff.as_ref())
                .map(|hs| hs.note.trim())
                .filter(|s| !s.is_empty())
                .map(|n| format!(r#" <span class="muted">({})</span>"#, escape_html(n)))
                .unwrap_or_default();
            let signed_line = if ctx.st.human_current {
                format!(
                    r#"<div class="xs muted">Signed{signed_by_suffix} for revision <code class="mono">{}</code>.{signoff_note_html}</div>"#,
                    escape_html(&ctx.st.short_hash)
                )
            } else {
                format!(
                    r#"<div class="xs muted">Records a human sign-off receipt for revision <code class="mono">{}</code>.</div>"#,
                    escape_html(&ctx.st.short_hash)
                )
            };
            format!(
                r#"{signed_line}
    {waive_html}
    <input type="text" id="cm-signoff-note" class="cm-ed-input" placeholder="Optional sign-off note..." data-cm-mut="1" />
    <button type="button" class="{btn_cls}" data-cm-act="signoff" data-cm-mut="1">Record sign-off</button>"#
            )
        };
        out.push_str(&format!(
            r#"<details class="cm-disc">
  <summary><span><span class="cm-chev">&#9656;</span>Verify (human sign-off)</span><span class="xs muted">{signoff_lbl}</span></summary>
  <div class="cm-disc-body">{body_html}</div>
</details>"#,
        ));
    }

    let auto_lbl = ctx.auto_fidelity_label;
    let has_auto = auto_lbl.is_some();
    let auto_opt = match auto_lbl {
        Some(lbl) => format!("Auto ({})", escape_html(lbl)),
        None => "Auto (no baseline yet)".to_string(),
    };
    let excerpt_opt = if ctx.doc.frontmatter.audited_excerpt.is_some() {
        r#"<option value="excerpt">Audited excerpt</option>"#
    } else {
        ""
    };
    let last_fid_html = latest_fid
        .map(|h| {
            let v = h.fidelity.as_deref().unwrap_or("recorded");
            let rsn = h.reason.as_deref().unwrap_or("");
            let tone = fid_tone_cls(v);
            let stale_note = if fid_is_cur {
                ""
            } else {
                " (from an earlier statement revision)"
            };
            format!(
                r#"<div class="xs muted"><strong>Last check:</strong> <code class="{tone}">{}</code>{stale_note} {}</div>"#,
                escape_html(v),
                render_inline_math_text(rsn)
            )
        })
        .unwrap_or_default();
    let slug = escape_html(&ctx.td.slug);
    let cid = escape_html(ctx.card_id);
    let fid_prompt_url = format!("/t/{slug}/c/{cid}/fidelity-prompt");
    let init_dis = if has_auto { "" } else { " disabled" };
    let runnable = ctx.drivers.map(runnable_drivers).unwrap_or_default();
    let sel_drv = ctx.default_referee_driver.unwrap_or("");
    let run_fid_html = if !runnable.is_empty() {
        let opts = render_driver_options(&runnable, sel_drv);
        format!(
            r#"<div class="cm-audit-row">
  <select id="cm-fid-driver" class="cm-ctrl xs" aria-label="Fidelity driver" data-cm-mut="1">{opts}</select>
  <button type="button" id="cm-fid-run" class="btn xs" data-cm-act="run-fidelity" data-cm-mut="1"{init_dis}>Run fidelity</button>
</div>"#
        )
    } else {
        String::new()
    };

    out.push_str(&format!(
        r#"<details class="cm-disc">
  <summary title="Compares current statement against the last locked revision"><span><span class="cm-chev">&#9656;</span>Statement fidelity check</span><span class="xs muted">{}</span></summary>
  <div class="cm-disc-body">
    {last_fid_html}
    <select id="cm-fid-mode" class="cm-ctrl xs" aria-label="Fidelity baseline" data-has-auto="{}" data-cm-mut="1">
      <option value="auto">{auto_opt}</option>
      {excerpt_opt}
      <option value="git">Specific git ref</option>
    </select>
    <input type="text" id="cm-fid-ref" class="cm-ed-input" placeholder="Git ref (e.g. HEAD~1)" data-cm-mut="1" hidden />
    {run_fid_html}
    <button type="button" id="cm-fid-copy" class="cm-txt-act" data-copy-fidelity-url="{fid_prompt_url}" data-fid-mode-id="cm-fid-mode" data-fid-ref-id="cm-fid-ref" data-fid-err-id="cm-fid-copy-err"{init_dis}>Copy blind fidelity prompt</button>
    <div id="cm-fid-copy-err" class="xs t-err" hidden></div>
  </div>
</details>"#,
        escape_html(&fid_status_lbl),
        if has_auto { "1" } else { "0" },
    ));

    format!(r#"<div class="cm-hr-sec cm-hr-compact">{out}</div>"#)
}

fn render_capped_chip_group(label: &str, chips: &[String], group_id: &str) -> String {
    if chips.is_empty() {
        return String::new();
    }
    const CAP: usize = 6;
    let mut html = String::new();
    for (idx, chip) in chips.iter().enumerate() {
        if idx >= CAP {
            html.push_str(&format!(
                r#"<span class="cm-chip-extra" data-cm-extra="{group_id}" hidden>{chip}</span>"#
            ));
        } else {
            html.push_str(chip);
        }
    }
    let more_btn = if chips.len() > CAP {
        format!(
            r#"<button type="button" class="cm-txt-act" data-cm-more="{group_id}">+{} more</button>"#,
            chips.len() - CAP
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="cm-chip-group"><div class="xs muted">{label} ({})</div><div class="cm-chip-list">{html}{more_btn}</div></div>"#,
        chips.len()
    )
}

fn render_spool_chip(
    ws: &crate::workspace::Workspace,
    raw: &str,
    mount: &str,
    item_id: &str,
    lib_thread: Option<&str>,
    from_card_key: Option<&str>,
) -> String {
    let is_suspect = ws.spools.get_suspect(mount, item_id).is_some();
    let mounted = ws.spools.get_mount(mount).is_some();
    let tone = spool_ref_dot_tone(ws, mount, item_id);
    let susp_cls = if is_suspect { " is-suspect" } else { "" };
    if !mounted {
        return format!(
            r#"<span class="cm-chip-link" title="Unmounted spool"><span class="st-dot err"></span><code>{}</code></span>"#,
            escape_html(raw),
        );
    }
    let mut href = format!("/library/@{mount}/{item_id}");
    let mut qs = Vec::new();
    if let Some(lt) = lib_thread {
        qs.push(format!("t={}", crate::web::types::percent_encode_query(lt)));
    }
    if let Some(fc) = from_card_key {
        qs.push(format!(
            "from={}",
            crate::web::types::percent_encode_query(fc)
        ));
    }
    if !qs.is_empty() {
        href.push('?');
        href.push_str(&qs.join("&"));
    }
    format!(
        r#"<a class="cm-chip-link{susp_cls}" href="{}" title="Open spool item in Library"><span class="st-dot {tone}"></span><span>{}</span></a>"#,
        escape_html(&href),
        escape_html(raw),
    )
}

fn render_audit_conv_row(key: &str, cv: &crate::model::Convention) -> String {
    let sym = crate::web::views::ledger_sym::render_convention_entry_symbol_html(cv, key);
    let macro_sub = cv
        .effective_tex_macro(key)
        .map(|(cmd, _)| {
            format!(
                r#"<span class="cm-conv-key mono">{}</span>"#,
                escape_html(&cmd)
            )
        })
        .unwrap_or_default();
    let def = render_markdown_with_math(&cv.definition);
    let exp_html = cv
        .normalized_expanded_tex()
        .map(|e| {
            let preview = crate::web::views::ledger_sym::substitute_tex_arg_placeholders(e);
            format!(
                r#"<div class="cm-conv-exp subtle" data-ac-notation-fixed="compact">${}$</div>"#,
                escape_html(&preview)
            )
        })
        .unwrap_or_default();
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
    format!(
        r#"<div class="cm-conv-row"><span class="cm-conv-sym" data-ac-notation-fixed="compact">{sym}{macro_sub}</span><span class="cm-conv-def">{def}{exp_html}{sn}</span></div>"#
    )
}

fn wrap_source_chip(link: String, flags: &str) -> String {
    if flags.is_empty() {
        link
    } else {
        format!(r#"<div style="flex:1 1 100%">{link}{flags}</div>"#)
    }
}

fn render_audited_excerpt_group(ctx: &CardModalCtx<'_>, lib_thread: Option<&str>) -> String {
    let Some(aud_raw) = ctx.doc.frontmatter.audited_excerpt.as_deref() else {
        return String::new();
    };
    let (sid, ex_opt) = parse_source_ref(aud_raw);
    let exists = match ex_opt {
        Some(ex) => ctx
            .ws
            .library
            .excerpts
            .get(sid)
            .is_some_and(|m| m.contains_key(ex)),
        None => ctx.ws.library.index.sources.contains_key(sid),
    };
    let chip_html = if exists {
        let href = match ex_opt {
            Some(ex) => urls::library_excerpt_url(sid, ex, lib_thread),
            None => urls::library_source_url(sid, lib_thread),
        };
        let tone = ex_opt
            .and_then(|ex| {
                ctx.ws
                    .library
                    .excerpts
                    .get(sid)
                    .and_then(|m| m.get(ex))
                    .map(|ed| crate::graph::excerpt_status_glyph(&ctx.ws.library, sid, ex, ed).tone)
            })
            .unwrap_or("mute");
        let aud_flags = crate::web::views::source_flags::source_scan_flags_for(ctx.ws, sid);
        wrap_source_chip(
            format!(
                r#"<a class="cm-chip-link" href="{}" title="Open audited excerpt in Library"><span class="st-dot {tone}"></span><span>{}</span></a>"#,
                escape_html(&href),
                escape_html(aud_raw),
            ),
            &aud_flags,
        )
    } else {
        format!(
            r#"<span class="cm-chip-link" title="Missing audited excerpt"><span class="st-dot err"></span><code>{}</code></span>"#,
            escape_html(aud_raw),
        )
    };
    format!(
        r#"<div class="cm-chip-group"><div class="xs muted">Audits excerpt</div><div class="cm-chip-list">{chip_html}</div></div>"#
    )
}

fn render_graph_and_sources(ctx: &CardModalCtx<'_>) -> String {
    let is_dead = ctx.doc.frontmatter.kind == CardKind::DeadEnd;
    let is_static = ctx.mode.is_static_export();
    let lib_thread = if is_static {
        None
    } else {
        Some(ctx.td.slug.as_str())
    };
    let make_card_chip = |t: &str, c: &str, prefix: &str, tone: &str, lbl: &str| -> String {
        if ctx.ws_eval.card(t, c).is_none() {
            return format!(
                r#"<span class="cm-chip-link" title="Missing card: {}/{}"><span class="st-dot {tone}"></span><span>{prefix}</span><code>{}</code></span>"#,
                escape_html(t),
                escape_html(c),
                escape_html(lbl),
            );
        }
        let te = escape_html(t);
        let ce = escape_html(c);
        let modal_attr = if is_static {
            String::new()
        } else {
            format!(r#" data-card-modal="{te}/{ce}""#)
        };
        format!(
            r#"<a class="cm-chip-link" href="/t/{te}/c/{ce}"{modal_attr} title="Inspect {te}/{ce}"><span class="st-dot {tone}"></span><span>{prefix}{}</span></a>"#,
            escape_html(lbl)
        )
    };

    let mut groups = render_audited_excerpt_group(ctx, lib_thread);

    let from_card_key = (!is_static).then(|| format!("{}/{}", ctx.td.slug, ctx.card_id));

    let dep_chips: Vec<String> = ctx
        .doc
        .frontmatter
        .deps
        .iter()
        .map(|raw| {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw) {
                return render_spool_chip(
                    ctx.ws,
                    raw,
                    mount,
                    item_id,
                    lib_thread,
                    from_card_key.as_deref(),
                );
            }
            let (dt, dc) = crate::merkle::parse_card_ref(&ctx.td.slug, raw);
            let tone = ctx
                .ws_eval
                .card(dt, dc)
                .map(|s| crate::graph::card_status_glyph(s).tone)
                .unwrap_or("err");
            let lbl = if dt == ctx.td.slug {
                dc.to_string()
            } else {
                format!("{dt}/{dc}")
            };
            make_card_chip(dt, dc, "", tone, &lbl)
        })
        .collect();
    groups.push_str(&render_capped_chip_group(
        if is_dead {
            "Branched from"
        } else {
            "Prerequisites"
        },
        &dep_chips,
        "deps",
    ));

    let down_chips: Vec<String> =
        collect_card_downstream(ctx.ws, ctx.ws_eval, &ctx.td.slug, ctx.card_id)
            .into_iter()
            .map(|(ot, oc, tone)| {
                let lbl = if ot == ctx.td.slug {
                    oc.clone()
                } else {
                    format!("{ot}/{oc}")
                };
                make_card_chip(&ot, &oc, "", tone, &lbl)
            })
            .collect();
    groups.push_str(&render_capped_chip_group(
        "Dependents",
        &down_chips,
        "usedby",
    ));

    let src_chips: Vec<String> = ctx
        .doc
        .frontmatter
        .sources
        .iter()
        .map(|raw| {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw) {
                return render_spool_chip(
                    ctx.ws,
                    raw,
                    mount,
                    item_id,
                    lib_thread,
                    from_card_key.as_deref(),
                );
            }
            let (sid, ex_opt) = parse_source_ref(raw);
            let flags = crate::web::views::source_flags::source_scan_flags_for(ctx.ws, sid);
            if let Some(ex) = ex_opt {
                if let Some(ed) = ctx.ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    let dot_tone =
                        crate::graph::excerpt_status_glyph(&ctx.ws.library, sid, ex, ed).tone;
                    let susp_cls = if ed.frontmatter.suspect {
                        " is-suspect"
                    } else {
                        ""
                    };
                    let href = urls::library_excerpt_url_with_opts(
                        sid,
                        ex,
                        lib_thread,
                        None,
                        from_card_key.as_deref(),
                    );
                    wrap_source_chip(
                        format!(
                            r#"<a class="cm-chip-link{susp_cls}" href="{}" title="Open source in Library"><span class="st-dot {dot_tone}"></span><span>{}</span></a>"#,
                            escape_html(&href),
                            escape_html(raw),
                        ),
                        &flags,
                    )
                } else {
                    format!(
                        r#"<span class="cm-chip-link" title="Missing Library excerpt"><span class="st-dot err"></span><code>{}</code></span>"#,
                        escape_html(raw),
                    )
                }
            } else if ctx.ws.library.index.sources.contains_key(sid)
                || ctx.ws.library.excerpts.contains_key(sid)
            {
                let href = urls::library_source_url(sid, lib_thread);
                wrap_source_chip(
                    format!(
                        r#"<a class="cm-chip-link" href="{}" title="Open source in Library"><span class="st-dot mute"></span><span>{}</span></a>"#,
                        escape_html(&href),
                        escape_html(raw),
                    ),
                    &flags,
                )
            } else if ctx.td.sources.sources.contains_key(sid) {
                let href = format!("/t/{}/ledger", escape_html(&ctx.td.slug));
                format!(
                    r#"<a class="cm-chip-link" href="{href}" title="Legacy thread source in Conventions"><span class="st-dot mute"></span><span>{}</span></a>"#,
                    escape_html(raw),
                )
            } else {
                format!(
                    r#"<span class="cm-chip-link" title="Missing source"><span class="st-dot err"></span><code>{}</code></span>"#,
                    escape_html(raw),
                )
            }
        })
        .collect();
    groups.push_str(&render_capped_chip_group("Sources", &src_chips, "sources"));

    if !ctx.doc.frontmatter.conventions.is_empty() {
        let eff_convs = ctx.ws.effective_conventions(&ctx.td.slug);
        let mut conv_rows = String::new();
        for key in &ctx.doc.frontmatter.conventions {
            if let Some((cv, _, _)) = eff_convs.get(key) {
                conv_rows.push_str(&render_audit_conv_row(key, cv));
            } else {
                conv_rows.push_str(&format!(
                    r#"<div class="cm-conv-row"><span class="mono t-err">{}</span><span class="xs t-err">missing convention</span></div>"#,
                    escape_html(key)
                ));
            }
        }
        let eff_map: std::collections::BTreeMap<String, &crate::model::Convention> = eff_convs
            .iter()
            .map(|(k, (cv, _, _))| (k.clone(), *cv))
            .collect();
        let transitive = crate::conventions::resolve_expanded_transitive_keys(
            &ctx.doc.frontmatter.conventions,
            &eff_map,
            false,
        );
        let trans_html = if transitive.is_empty() {
            String::new()
        } else {
            let mut trows = String::new();
            for tk in &transitive {
                if let Some(cv) = eff_map.get(tk) {
                    trows.push_str(&render_audit_conv_row(tk, cv));
                }
            }
            if transitive.len() > 4 {
                format!(
                    r#"<details class="cm-conv-trans"><summary class="xs muted">Transitive via expanded notation ({})</summary><div class="cm-conv-list">{trows}</div></details>"#,
                    transitive.len()
                )
            } else {
                format!(
                    r#"<div class="cm-conv-trans"><div class="xs muted">Transitive via expanded notation ({})</div><div class="cm-conv-list">{trows}</div></div>"#,
                    transitive.len()
                )
            }
        };
        groups.push_str(&format!(
            r#"<div class="cm-chip-group"><div class="xs muted">Conventions ({})</div><div class="cm-conv-list">{conv_rows}</div>{trans_html}</div>"#,
            ctx.doc.frontmatter.conventions.len()
        ));
    }

    if is_dead {
        let tgt_chips: Vec<String> = ctx
            .doc
            .frontmatter
            .targets
            .iter()
            .map(|raw_t| {
                let (tt, tc) = crate::merkle::parse_card_ref(&ctx.td.slug, raw_t);
                let tone = ctx
                    .ws_eval
                    .card(tt, tc)
                    .map(|s| crate::graph::card_status_glyph(s).tone)
                    .unwrap_or("warn");
                let lbl = if tt == ctx.td.slug {
                    tc.to_string()
                } else {
                    format!("{tt}/{tc}")
                };
                make_card_chip(tt, tc, "&times; ", tone, &lbl)
            })
            .collect();
        groups.push_str(&render_capped_chip_group("Targets", &tgt_chips, "targets"));
    } else {
        let dead_chips: Vec<String> = collect_card_dead_ends(ctx.ws, &ctx.td.slug, ctx.card_id)
            .into_iter()
            .map(|(dt, dc, glyph_ch, title)| {
                let dte = escape_html(&dt);
                let dce = escape_html(&dc);
                let modal_attr = if is_static {
                    String::new()
                } else {
                    format!(r#" data-card-modal="{dte}/{dce}""#)
                };
                format!(
                    r#"<a class="cm-chip-link" href="/t/{dte}/c/{dce}"{modal_attr} title="Inspect dead end {dte}/{dce}"><span class="mono muted">{glyph_ch}</span><span>{}</span></a>"#,
                    escape_html(title)
                )
            })
            .collect();
        groups.push_str(&render_capped_chip_group("Dead ends", &dead_chips, "dead"));
    }

    if groups.is_empty() {
        return String::new();
    }
    format!(
        r#"<div class="cm-hr-sec"><div class="cm-hr-head"><span class="cm-hr-lbl">Graph &amp; sources</span></div>{groups}</div>"#
    )
}

fn render_properties_section(ctx: &CardModalCtx<'_>) -> String {
    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let kind_s = ctx.doc.frontmatter.kind.label();
    let lc_s = ctx.doc.frontmatter.lifecycle.to_string();
    let prio_s = ctx.doc.frontmatter.priority.label();
    let summary_meta = if is_claim {
        format!("{kind_s} &middot; {lc_s} &middot; {prio_s}")
    } else {
        format!("{kind_s} &middot; {lc_s}")
    };

    if ctx.mode.is_read_only() {
        return format!(
            r#"<div class="cm-hr-sec cm-hr-compact"><div class="cm-ro-status-row"><span>Properties</span><span class="mono xs muted">{summary_meta}</span></div></div>"#
        );
    }

    let kind_dis = if ctx.st.statement_locked || ctx.st.statement_lock_broken {
        r#" disabled title="Unlock statement first""#
    } else {
        ""
    };
    let sel = |cur: &str, val: &str| if cur == val { " selected" } else { "" };
    let prio_cell = if is_claim {
        format!(
            r#"<div class="cm-prop-cell">
          <label for="cm-prop-priority">Priority</label>
          <select id="cm-prop-priority" class="cm-ctrl xs" data-cm-prop="priority" data-cm-mut="1">
            <option value="high"{}>high</option>
            <option value="normal"{}>normal</option>
            <option value="low"{}>low</option>
          </select>
        </div>"#,
            sel(prio_s, "high"),
            sel(prio_s, "normal"),
            sel(prio_s, "low"),
        )
    } else {
        String::new()
    };

    format!(
        r#"<div class="cm-hr-sec cm-hr-compact">
  <details class="cm-disc">
    <summary><span><span class="cm-chev">&#9656;</span>Properties</span><span class="mono xs muted">{summary_meta}</span></summary>
    <div class="cm-disc-body">
      <div class="cm-meta-props">
        <div class="cm-prop-cell">
          <label for="cm-prop-kind">Kind</label>
          <select id="cm-prop-kind" class="cm-ctrl xs" data-cm-prop="kind" data-cm-mut="1"{kind_dis}>
            <option value="claim"{}>claim</option>
            <option value="definition"{}>definition</option>
            <option value="example"{}>example</option>
            <option value="dead_end"{}>dead end</option>
          </select>
        </div>
        <div class="cm-prop-cell">
          <label for="cm-prop-lifecycle">Lifecycle</label>
          <select id="cm-prop-lifecycle" class="cm-ctrl xs" data-cm-prop="lifecycle" data-cm-mut="1">
            <option value="active"{}>active</option>
            <option value="parked"{}>parked</option>
            <option value="superseded"{}>superseded</option>
            <option value="abandoned"{}>abandoned</option>
          </select>
        </div>
        {prio_cell}
      </div>
    </div>
  </details>
</div>"#,
        sel(kind_s, "claim"),
        sel(kind_s, "definition"),
        sel(kind_s, "example"),
        sel(kind_s, "dead_end"),
        sel(&lc_s, &Lifecycle::Active.to_string()),
        sel(&lc_s, &Lifecycle::Parked.to_string()),
        sel(&lc_s, &Lifecycle::Superseded.to_string()),
        sel(&lc_s, &Lifecycle::Abandoned.to_string()),
    )
}

pub(super) fn render_audit_panel(ctx: &CardModalCtx<'_>) -> String {
    let sticky = render_sticky_action_bar(ctx);
    let blockers = render_blockers_section(ctx);
    let checks = render_checks_section(ctx);
    let verify = render_verify_and_fidelity(ctx);
    let graph = render_graph_and_sources(ctx);
    let props = render_properties_section(ctx);
    format!(
        r#"<div class="cm-right-pane" data-cm-panel="audit">{sticky}<div class="cm-right-scroll">{blockers}{checks}{verify}{graph}{props}</div></div>"#
    )
}

pub(super) fn render_referee_panel(
    ctx: &CardModalCtx<'_>,
    payload: Option<&RefereeReportPayload>,
) -> String {
    let summary_html = if let Some(ev) = ctx.td.evidence.get(ctx.card_id) {
        let default_drvs = crate::drivers::DriversFile::default();
        let drvs = ctx.drivers.unwrap_or(&default_drvs);
        let empty_hashes = std::collections::BTreeMap::new();
        let cur_hashes = ctx
            .st
            .current_check_file_hashes
            .as_ref()
            .unwrap_or(&empty_hashes);
        let sum = crate::audit::summarize_card_referee_audit(ev, ctx.st, cur_hashes, drvs);
        if sum.attempt_count > 0 {
            let prior = if sum.prior_non_pass_count > 0 {
                format!(" ({} prior GAP/FAIL)", sum.prior_non_pass_count)
            } else {
                String::new()
            };
            let fam = match sum.family_coverage {
                crate::audit::FamilyCoverage::None => String::new(),
                ref fc => format!(" &middot; {}", escape_html(&fc.short_label())),
            };
            format!(
                r#"<div class="xs muted" style="margin-bottom:8px">{} blind audit{}{prior}{fam}</div>"#,
                sum.attempt_count,
                if sum.attempt_count == 1 { "" } else { "s" },
            )
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let report_html = match payload {
        Some(p) => render_referee_report_inline_html(p),
        None => {
            r#"<div class="small muted">No blind referee passes recorded on this card yet.</div>"#
                .to_string()
        }
    };
    let manual = if !ctx.mode.is_read_only() && ctx.doc.frontmatter.kind == CardKind::Claim {
        r#"<details class="cm-disc" style="margin-top:10px">
  <summary><span><span class="cm-chev">&#9656;</span>Record manual referee verdict</span></summary>
  <div class="cm-disc-body">
    <div class="cm-audit-row">
      <select id="cm-man-verdict" class="cm-ctrl xs" data-cm-mut="1">
        <option value="AUTO">Auto-parse pasted report</option>
        <option value="PASS">PASS</option>
        <option value="GAP">GAP</option>
        <option value="FAIL">FAIL</option>
        <option value="ABSTAIN">ABSTAIN</option>
      </select>
      <input type="text" id="cm-man-reviewer" class="cm-ed-input" placeholder="Reviewer (e.g. external-claude)" data-cm-mut="1" />
    </div>
    <textarea id="cm-man-notes" class="cm-ed-ta" rows="4" placeholder="Paste full referee output or concise notes..." data-cm-mut="1"></textarea>
    <button type="button" class="btn xs primary" data-cm-act="manual-verdict" data-cm-mut="1">Record verdict</button>
  </div>
</details>"#
    } else {
        ""
    };
    format!(
        r#"<div class="cm-right-pane" data-cm-panel="referee" hidden><div class="cm-right-scroll"><div class="cm-comp-pad">{summary_html}{report_html}{manual}</div></div></div>"#
    )
}

pub(super) fn render_lean_panel(ctx: &CardModalCtx<'_>) -> String {
    let Some(lf) = super::resolve_card_lean_file(ctx.doc) else {
        return String::new();
    };
    let lf_esc = escape_html(lf);
    let src_res = crate::workspace::safe_join(&ctx.td.dir, lf)
        .and_then(|p| std::fs::read_to_string(&p).map_err(Into::into));

    let (status_tone, status_lbl, code_html) = match src_res {
        Ok(text) => {
            let has_sorry = text
                .lines()
                .any(|ln| !ln.trim_start().starts_with("--") && ln.contains("sorry"));
            let formal_pass = ctx.doc.frontmatter.checks.iter().any(|ch| {
                ch.kind == CheckKind::FormalProof
                    && ctx
                        .td
                        .evidence
                        .get(ctx.card_id)
                        .and_then(|e| e.checks.get(&ch.id))
                        .is_some_and(|r| {
                            r.passed && is_check_receipt_current_cached(ctx.td, ch, r, ctx.st)
                        })
            });
            let (tone, lbl) = if has_sorry {
                ("warn", "Contains sorry")
            } else if formal_pass {
                ("ok", "Verified")
            } else {
                ("mute", "Not verified yet")
            };
            let mut decls: Vec<&str> = ctx
                .doc
                .frontmatter
                .lean_decls
                .iter()
                .map(|d| d.trim())
                .filter(|d| !d.is_empty())
                .map(|d| d.rsplit('.').next().unwrap_or(d))
                .collect();
            for ch in &ctx.doc.frontmatter.checks {
                if ch.kind == CheckKind::FormalProof
                    && let Some(t) = ch
                        .target
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    let short = t.rsplit('.').next().unwrap_or(t);
                    decls.push(short);
                }
            }
            let mut lines_html = String::new();
            for (idx, ln) in text.lines().take(600).enumerate() {
                let is_hl = decls.iter().any(|d| ln.contains(*d));
                let hl_cls = if is_hl { r#" class="cm-lean-hl""# } else { "" };
                lines_html.push_str(&format!(
                    "<span{hl_cls}>{:>3}  {}</span>\n",
                    idx + 1,
                    escape_html(ln)
                ));
            }
            (
                tone,
                lbl,
                format!(r#"<pre class="cm-code-view">{lines_html}</pre>"#),
            )
        }
        Err(e) => (
            "err",
            "Missing file",
            format!(
                r#"<div class="ctx-line err">Could not read <code>{lf_esc}</code>: {}</div>"#,
                escape_html(&e.to_string())
            ),
        ),
    };

    let formal_chk = ctx
        .doc
        .frontmatter
        .checks
        .iter()
        .find(|ch| ch.kind == CheckKind::FormalProof);
    let run_lean_btn = if !ctx.mode.is_read_only() {
        formal_chk
            .map(|ch| {
                format!(
                    r#"<button type="button" class="btn xs" data-cm-run-check="{}" data-cm-mut="1">Run Lean</button>"#,
                    escape_html(&ch.id)
                )
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let copy_btn = if ctx.mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="btn xs ghost" data-cm-copy-text="{lf_esc}">Copy path</button>"#
        )
    };
    let st_cls = if status_tone == "ok" {
        "t-ok"
    } else if status_tone == "warn" {
        "t-warn"
    } else if status_tone == "err" {
        "t-err"
    } else {
        "muted"
    };

    format!(
        r#"<div class="cm-right-pane" data-cm-panel="lean" hidden>
  <div class="cm-right-scroll"><div class="cm-comp-pad">
    <div class="cm-lean-bar">
      <div class="cm-lean-bar-l">
        <code class="mono xs muted truncate">{lf_esc}</code>
        <span class="c-kind">Read-only</span>
        <span class="cm-st-chip {st_cls}"><span class="st-dot {status_tone}"></span>{status_lbl}</span>
      </div>
      <div class="cm-lean-bar-r">{copy_btn}{run_lean_btn}</div>
    </div>
    {code_html}
  </div></div>
</div>"#
    )
}
