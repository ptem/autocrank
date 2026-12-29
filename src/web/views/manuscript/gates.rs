use crate::drivers::DriversFile;
use crate::manuscript::{
    CardSyncState, ManuscriptInspection, ManuscriptPrecheckReport, ManuscriptVerdict,
    ManuscriptVerifyReceipt,
};
use crate::markdown::escape_html;
use crate::model::EffortLevel;
use crate::web::types::AccessMode;
use crate::web::views::ui::render_driver_options;

pub(super) fn summarize_gates_issues(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
) -> (usize, bool) {
    let conflicts = insp.conflict_slots().len();
    let count = pre.blockers.len()
        + pre.warnings.len()
        + insp.clean_update_slots().len()
        + conflicts
        + insp.missing_deps.values().map(Vec::len).sum::<usize>()
        + insp.out_of_order_deps.values().map(Vec::len).sum::<usize>()
        + insp.flagged_source_placed.len()
        + insp.unverified_placed.len()
        + insp.unverified_backing.len()
        + insp.macro_conflicts().len()
        + insp.spool_conv_conflicts.len();
    (count, !pre.blockers.is_empty() || conflicts > 0)
}

pub(super) struct GatesDrawerCtx<'a> {
    pub receipt: Option<&'a ManuscriptVerifyReceipt>,
    pub drivers: &'a DriversFile,
    pub default_referee: &'a str,
    pub default_effort: EffortLevel,
    pub active_job: Option<&'a str>,
    pub issue_count: usize,
    pub has_gate_err: bool,
    pub mode: AccessMode,
    pub csrf_token: &'a str,
}

/// Render the on-demand slide-over Publication Gates drawer inner HTML (`Checks | Seam audit | Export`).
/// Preserves ordered `[data-ms-rpanel="checks|seam|export"]`, `.ms-rr-sec`, and `[data-ms-seam-form]`
/// so `manuscript-audit.js` SSE streaming and tests operate without modification.
pub(super) fn render_gates_drawer_inner(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
    ctx: &GatesDrawerCtx<'_>,
) -> String {
    let ro = ctx.mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let csrf_esc = escape_html(ctx.csrf_token);
    let issue_count = ctx.issue_count;
    let has_err = ctx.has_gate_err;

    // 1. Checks tab body.
    let checks_html = render_checks_pane(insp, pre, ctx);

    // 2. Seam audit tab body.
    let (seam_tone, seam_html) = render_seam_pane(insp, pre, &slug_esc, &csrf_esc, ctx);

    // 3. Export tab body.
    let src_name = insp.manifest.engine.source_filename();
    let export_html = render_export_pane(insp, &slug_esc, src_name, ro);

    let active_seam = ctx.active_job.is_some();
    let checks_badge = if issue_count > 0 {
        let tone = if has_err { "err" } else { "warn" };
        format!(r#" <span class="ms-st {tone} tabular">{issue_count}</span>"#)
    } else {
        String::new()
    };
    let seam_dot = if !pre.blockers.is_empty() || pre.is_over_seam_budget() || seam_tone == "err" {
        r#" <span class="ms-dot err"></span>"#
    } else {
        ""
    };

    format!(
        r##"<div class="ms-gates-head">
  <span class="ms-gates-title">Publication gates</span>
  <button type="button" class="btn ms-icon-xs" data-ms-close-gates="1" aria-label="Close gates drawer" title="Close (Esc)">&times;</button>
</div>
<div class="ms-rail-tabs" role="tablist">
  <button type="button" class="ms-rail-tab{c_act}" data-ms-rtab="checks" role="tab" aria-selected="{c_sel}" title="Card sync status, dependency order, and offline prechecks">Checks{checks_badge}</button>
  <button type="button" class="ms-rail-tab{s_act}" data-ms-rtab="seam" role="tab" aria-selected="{s_sel}" title="Run blind whole-manuscript referee audit">Manuscript audit{seam_dot}</button>
  <button type="button" class="ms-rail-tab" data-ms-rtab="export" role="tab" aria-selected="false" title="Compile PDF, sync cards, configure formatting, or export to Gerby">Export</button>
</div>
<div class="ms-pane-scroll">
  <div data-ms-rpanel="checks"{c_hid}>{checks_html}</div>
  <div data-ms-rpanel="seam"{s_hid}>{seam_html}</div>
  <div data-ms-rpanel="export" hidden>{export_html}</div>
</div>
<div class="ms-rr-footer">
  <span class="ms-st ok"><span class="ms-dot ok"></span>{src_name} live</span>
  <span class="mono subtle">synced to disk</span>
</div>"##,
        c_act = if active_seam { "" } else { " is-active" },
        s_act = if active_seam { " is-active" } else { "" },
        c_sel = if active_seam { "false" } else { "true" },
        s_sel = if active_seam { "true" } else { "false" },
        c_hid = if active_seam { " hidden" } else { "" },
        s_hid = if active_seam { "" } else { " hidden" },
    )
}

fn render_checks_pane(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
    ctx: &GatesDrawerCtx<'_>,
) -> String {
    let ro = ctx.mode.is_read_only();
    let clean_slots = insp.clean_update_slots();
    let conflict_slots = insp.conflict_slots();
    let macro_conflicts = insp.macro_conflicts();
    let override_slots: Vec<&str> = insp
        .slots
        .values()
        .filter(|s| s.state == CardSyncState::LocalOverride)
        .map(|s| s.slot.as_str())
        .collect();

    let mut checks_html = String::new();
    let accept_all_btn = if !ro && !clean_slots.is_empty() {
        let n = clean_slots.len();
        let noun = if n == 1 { "update" } else { "updates" };
        format!(
            r#"<button type="button" class="btn ms-xs" data-ms-accept-clean="1" title="Fast-forward all cleanly updated cards in the manuscript">Apply {n} clean {noun}</button>"#
        )
    } else {
        format!(
            r#"<span class="mono tabular">{} placed</span>"#,
            insp.slots.len()
        )
    };
    checks_html.push_str(&format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Canonical card sync</span>{accept_all_btn}</div>"#
    ));

    let has_sync_or_order = !conflict_slots.is_empty()
        || !clean_slots.is_empty()
        || !insp.missing_deps.is_empty()
        || !insp.out_of_order_deps.is_empty()
        || !macro_conflicts.is_empty()
        || !insp.spool_conv_conflicts.is_empty();

    if !has_sync_or_order {
        checks_html.push_str(
            r#"<div class="ms-gate-row is-ok"><span class="ms-st ok"><span class="ms-dot ok"></span>All placed cards synced and ordered.</span></div>"#,
        );
    } else {
        for slot_id in &conflict_slots {
            if let Some(s) = insp.slots.get(*slot_id) {
                let jump = if ro {
                    String::new()
                } else {
                    format!(
                        r#"<button type="button" class="btn ms-xs err-quiet" data-ms-open-diff="{}">Review</button>"#,
                        escape_html(&s.slot)
                    )
                };
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">Local + upstream conflict</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                    escape_html(&s.card_ref)
                ));
            }
        }
        for slot_id in &clean_slots {
            if let Some(s) = insp.slots.get(*slot_id) {
                let jump = if ro {
                    String::new()
                } else {
                    format!(
                        r#"<button type="button" class="btn ms-xs warn-quiet" data-ms-open-diff="{}">Diff</button>"#,
                        escape_html(&s.slot)
                    )
                };
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><div class="ms-gate-top"><span class="fw-500">{} updated</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                    escape_html(&s.diff_scope),
                    escape_html(&s.card_ref)
                ));
            }
        }
        for (cid, deps) in &insp.missing_deps {
            for dep in deps {
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><span class="muted">Missing dep:</span> <span class="mono">{}</span> <span class="subtle">for {}</span></div>"#,
                    escape_html(dep),
                    escape_html(cid.split('/').next_back().unwrap_or(cid))
                ));
            }
        }
        for (cid, deps) in &insp.out_of_order_deps {
            for dep in deps {
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><span class="muted">Forward ref:</span> <span class="mono">{}</span> appears after <span class="mono">{}</span></div>"#,
                    escape_html(dep.split('/').next_back().unwrap_or(dep)),
                    escape_html(cid.split('/').next_back().unwrap_or(cid))
                ));
            }
        }
        for mc in macro_conflicts {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Macro clash:</span> <span class="mono">{}</span> differs across placed threads.</div>"#,
                escape_html(&mc.command)
            ));
        }
        for sc in &insp.spool_conv_conflicts {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Convention clash:</span> {}</div>"#,
                escape_html(sc)
            ));
        }
    }
    for slot_id in &override_slots {
        if let Some(s) = insp.slots.get(*slot_id) {
            let jump = if ro {
                String::new()
            } else {
                format!(
                    r#"<button type="button" class="btn ms-xs ghost" data-ms-open-diff="{}">Diff</button>"#,
                    escape_html(&s.slot)
                )
            };
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-live"><div class="ms-gate-top"><span class="fw-500">Local paper wording</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                escape_html(&s.card_ref)
            ));
        }
    }
    checks_html.push_str("</div>");

    // Offline Precheck section.
    checks_html.push_str(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Precheck</span><span class="mono">offline</span></div>"#,
    );
    if pre.blockers.is_empty()
        && pre.warnings.is_empty()
        && insp.flagged_source_placed.is_empty()
        && insp.unverified_placed.is_empty()
        && insp.unverified_backing.is_empty()
    {
        checks_html.push_str(
            r#"<div class="ms-gate-row is-ok"><span class="ms-st ok"><span class="ms-dot ok"></span>0 blockers &middot; citations &amp; refs clean.</span></div>"#,
        );
    } else {
        for b in &pre.blockers {
            let strip_btn = if !ro && b.code == "llm_artifact" {
                r#"<button type="button" class="btn ms-xs err-quiet" data-ms-strip-llm="1">Strip</button>"#
            } else {
                ""
            };
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">Blocker &middot; {}</span>{strip_btn}</div><div class="muted ms-gate-sub">{}</div></div>"#,
                escape_html(&b.code.replace('_', " ")),
                escape_html(&b.message)
            ));
        }
        for w in &pre.warnings {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><div class="fw-500">Warning &middot; {}</div><div class="muted ms-gate-sub">{}</div></div>"#,
                escape_html(&w.code.replace('_', " ")),
                escape_html(&w.message)
            ));
        }
        for (card_ref, sid) in &insp.flagged_source_placed {
            let thread_opt = (!ctx.mode.is_static_export())
                .then(|| card_ref.split('/').next())
                .flatten();
            let href = crate::web::urls::library_source_url(sid, thread_opt);
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Flagged source:</span> <a class="mono" href="{}">{}</a> cited by <span class="mono">{}</span></div>"#,
                escape_html(&href),
                escape_html(sid),
                escape_html(card_ref)
            ));
        }
        for unv in &insp.unverified_placed {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Unverified card:</span> <span class="mono">{}</span></div>"#,
                escape_html(unv)
            ));
        }
        for (owner, backing) in &insp.unverified_backing {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Unverified backing helper:</span> <span class="mono">{}</span> <span class="subtle">for {}</span></div>"#,
                escape_html(backing),
                escape_html(owner.split('/').next_back().unwrap_or(owner))
            ));
        }
    }
    checks_html.push_str("</div>");
    checks_html
}

fn render_seam_pane(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
    slug_esc: &str,
    csrf_esc: &str,
    ctx: &GatesDrawerCtx<'_>,
) -> (&'static str, String) {
    let ro = ctx.mode.is_read_only();
    let (seam_tone, seam_label) = match ctx.receipt {
        None => ("mute", "NOT RUN"),
        Some(r) if r.file_hash != insp.source_sha256 => ("warn", "STALE"),
        Some(r) => match r.verdict {
            ManuscriptVerdict::Pass => ("ok", "PASS"),
            ManuscriptVerdict::NeedsRevision => ("warn", "Needs revision"),
            ManuscriptVerdict::Fail => ("err", "FAIL"),
        },
    };
    let mut seam_html = format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Blind standalone referee</span><span class="ms-st {seam_tone}">{seam_label}</span></div><p class="small muted">Reads compiled source with zero card-side context and stripped marker comments to catch dropped hypotheses and notation drift.</p>"#
    );
    let adjust_cap_btn = if !ro && !ctx.mode.is_static_export() {
        r#"<a href="/settings?section=drivers" class="btn ms-xs ghost" data-settings-open="drivers">Adjust cap</a>"#
    } else {
        ""
    };
    if let Some(sb) = pre.seam_budget_blocker() {
        seam_html.push_str(&format!(
            r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">MANUSCRIPT AUDIT &middot; {}</span>{adjust_cap_btn}</div><div class="muted ms-gate-sub">{}</div></div>"#,
            escape_html(&sb.code.replace('_', " ")),
            escape_html(&sb.message),
        ));
    } else {
        let size_str = crate::settings::format_int_commas(pre.body_chars);
        let budget_text = match pre.char_budget {
            Some(cap) => format!(
                "{size_str} / {} chars",
                crate::settings::format_int_commas(cap)
            ),
            None => format!("{size_str} chars &middot; unlimited"),
        };
        let cap_link = if !ro && !ctx.mode.is_static_export() {
            r#"<a href="/settings?section=drivers" class="small muted" data-settings-open="drivers">Cap settings</a>"#
        } else {
            ""
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-gate-top small muted"><span>Size: <span class="mono">{budget_text}</span></span>{cap_link}</div>"#
        ));
    }
    if !ro {
        let mut drv_list: Vec<(&str, &crate::drivers::DriverConfig)> = ctx
            .drivers
            .drivers
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        drv_list.sort_by_key(|(k, _)| *k);
        let opts = render_driver_options(&drv_list, ctx.default_referee);
        if !drv_list.is_empty() {
            let mut effort_opts = String::new();
            for lvl in [
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
                EffortLevel::Max,
            ] {
                let sel = if lvl == ctx.default_effort {
                    " selected"
                } else {
                    ""
                };
                effort_opts.push_str(&format!(
                    r#"<option value="{v}"{sel}>{v}</option>"#,
                    v = lvl.as_str()
                ));
            }
            let run_disabled = if pre.is_over_seam_budget() {
                r#" disabled title="Manuscript exceeds the configured audit character cap; adjust it in Settings under Drivers &amp; Sync""#
            } else {
                ""
            };
            seam_html.push_str(&format!(
                r##"<form method="post" action="/manuscript/{slug_esc}/verify" class="form-stack" data-ms-seam-form="1" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <label class="small">Referee driver
    <select name="driver">{opts}</select>
  </label>
  <div class="ms-seam-opts">
    <label class="small">Model (optional)
      <input type="text" name="model" placeholder="default" />
    </label>
    <label class="small">Effort
      <select name="effort">{effort_opts}</select>
    </label>
  </div>
  <button type="submit" class="btn"{run_disabled}>Run manuscript audit</button>
</form>"##
            ));
        } else {
            seam_html.push_str(
                r#"<div class="small subtle">Configure a driver in Settings to run blind manuscript audits.</div>"#,
            );
        }
    }
    if let Some(jid) = ctx.active_job {
        let jid_esc = escape_html(jid);
        let cancel_btn = if ro {
            String::new()
        } else {
            format!(
                r#"<button type="button" class="btn ms-xs err-quiet" id="ms-job-cancel-btn" data-ms-cancel-job="{jid_esc}">Cancel</button>"#
            )
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-job-box" id="ms-live-job-box"><div class="ms-job-head"><span class="small muted">Live manuscript audit output</span>{cancel_btn}</div><pre id="job-live-log" data-job-id="{jid_esc}" class="mono small" role="log" aria-live="polite" aria-atomic="false"></pre></div>"#
        ));
    }
    seam_html.push_str("</div>");

    if let Some(rec) = ctx.receipt {
        let report_btn = if ctx.mode.is_static_export() {
            String::new()
        } else {
            r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="seam">Full report</button>"#
                .to_string()
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Findings</span>{report_btn}</div>"#
        ));
        if rec.must_fix.is_empty() && rec.ignorable.is_empty() {
            seam_html.push_str(&format!(
                r#"<div class="ms-gate-row is-ok">{}</div>"#,
                escape_html(rec.summary.trim())
            ));
        } else {
            for m in &rec.must_fix {
                seam_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-err"><div class="t-err fw-500">Must fix</div><div class="muted ms-gate-sub">{}</div></div>"#,
                    escape_html(m)
                ));
            }
            for ig in &rec.ignorable {
                seam_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><div class="fw-500">Note</div><div class="muted ms-gate-sub">{}</div></div>"#,
                    escape_html(ig)
                ));
            }
        }
        seam_html.push_str("</div>");
    }
    (seam_tone, seam_html)
}

fn render_export_pane(
    insp: &ManuscriptInspection,
    slug_esc: &str,
    src_name: &str,
    ro: bool,
) -> String {
    let pdf_row = if insp.has_pdf && insp.pdf_is_stale {
        format!(
            r#"<div class="ms-gate-row is-warn"><div class="mono ms-gate-sub">paper.pdf</div><div class="t-warn small">Older than {src_name} &middot; recompile to refresh</div></div>"#
        )
    } else if insp.has_pdf {
        r#"<div class="ms-gate-row is-ok"><div class="mono ms-gate-sub">paper.pdf</div><div class="subtle small">Compiled PDF up to date</div></div>"#.to_string()
    } else {
        r#"<div class="ms-gate-row"><div class="mono ms-gate-sub">paper.pdf</div><div class="subtle small">Not compiled yet</div></div>"#.to_string()
    };
    let open_pdf_link = if insp.has_pdf {
        format!(
            r#"<a class="btn" href="/manuscript/{slug_esc}/pdf" target="_blank" rel="noopener">Open PDF</a>"#
        )
    } else {
        String::new()
    };
    let notation_lbl = match insp.manifest.effective_notation() {
        crate::manuscript::NotationStyle::Compact => "Compact",
        crate::manuscript::NotationStyle::Expanded => "Expanded",
    };
    let build_btns = if ro {
        open_pdf_link
    } else {
        format!(
            r#"<button type="button" class="btn primary" data-ms-compile="1">Compile PDF</button>
{open_pdf_link}
<button type="button" class="btn" data-ms-accept-clean="1">Sync clean card updates</button>
<button type="button" class="btn" data-ms-open-format="1">Paper formatting ({notation_lbl})...</button>"#
        )
    };
    let gerby_sec = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Gerby / Stacks export</span><span class="mono subtle">tags/tags</span></div>
  <div class="subtle small ms-gerby-desc">One-way chapter <code>.tex</code> tree + append-only 4-char tags under <span class="mono">manuscripts/{slug_esc}/gerby/</span>.</div>
  <label class="ms-gerby-opt small"><input type="checkbox" id="ms-gerby-verified" /> Verified claims only</label>
  <label class="ms-gerby-opt small"><input type="checkbox" id="ms-gerby-backing" /> Include backing helper cards</label>
  <div class="ms-btn-stack ms-gerby-actions"><button type="button" class="btn" id="ms-gerby-btn" data-ms-export-gerby="1">Export Gerby fileset</button></div>
  <div id="ms-gerby-status" class="small muted ms-compile-status" role="status" aria-live="polite"></div>
</div>"#
        )
    };
    let bib_sub = if insp.bib_keys.is_empty() {
        "0 entries (run Sync to generate)".to_string()
    } else {
        let preview: Vec<&str> = insp.bib_keys.iter().take(6).map(String::as_str).collect();
        let more = if insp.bib_keys.len() > 6 {
            format!(", +{} more", insp.bib_keys.len() - 6)
        } else {
            String::new()
        };
        format!(
            "{} {}: {}{}",
            insp.bib_keys.len(),
            if insp.bib_keys.len() == 1 {
                "entry"
            } else {
                "entries"
            },
            escape_html(&preview.join(", ")),
            more
        )
    };
    format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Manuscript files</span><span class="mono">{slug_esc}</span></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">{src_name}</div><div class="subtle small">Fenced cards + live prose</div></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">paper.toml</div><div class="subtle small">Sections, subsections &amp; modes</div></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">references.bib</div><div class="subtle small">{bib_sub}</div></div>
  {pdf_row}
</div>
<div class="ms-rr-sec"><div class="ms-rr-head"><span>Actions</span></div>
  <div class="ms-btn-stack">{build_btns}</div>
  <div id="ms-compile-status" class="small muted ms-compile-status" role="status" aria-live="polite"></div>
</div>
{gerby_sec}"#
    )
}
