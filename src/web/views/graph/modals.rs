use super::super::shell::AccessMode;
use super::super::ui::{render_driver_options, render_priority_badge};
use crate::drivers::DriverConfig;
use crate::markdown::escape_html;
use crate::model::CardPriority;

pub(super) fn render_board_swarm_modal(
    frontier_claims: &[(&crate::graph::GraphNode, bool)],
    non_frontier_claims: &[(&crate::graph::GraphNode, Vec<String>, usize, bool)],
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
    for (nfc, open_up, open_total, has_fp) in non_frontier_claims {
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
            let extra = open_total.saturating_sub(open_up.len());
            let suffix = if extra > 0 {
                format!(" (+{extra} more)")
            } else {
                String::new()
            };
            format!(
                " &middot; open prerequisites: {}{suffix}",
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
      <summary class="cb-modal-sec-head"><span>Non-frontier claims &middot; prerequisites open</span><span class="tabular muted">({nnf})</span></summary>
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
    <div class="small muted">Unattended batch runner: runs one bounded prove + blind referee pass per selected claim in isolated git worktrees. Clean passes auto-land sequentially; gaps and conflicts keep their branches intact.</div>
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
      <div>Open prerequisites: passing cards remain marked DEPS until prerequisites settle; later prerequisite edits mark receipts Stale without deleting proof text.</div>
      <div id="cb-swarm-nf-lean-note" class="cb-swarm-nf-lean-note" hidden>Bound Lean proof imports prerequisite modules; any prerequisite sorry triggers sorryAx until proved.</div>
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

pub(super) fn render_board_footer_and_modals(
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
    let insp_err_html = if mode.is_static_export() {
        ""
    } else {
        r#"<div id="cb-insp-err" class="cb-insp-err small t-err" role="alert" hidden><span id="cb-insp-err-msg"></span><button type="button" id="cb-insp-err-close" class="cb-insp-err-close" aria-label="Dismiss error">&times;</button></div>"#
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
    let ref_reports_btn_html = if mode.is_static_export() {
        ""
    } else {
        r#"<button type="button" id="cb-insp-ref-reports" hidden>Reports</button>"#
    };
    let ref_report_modal_html = if mode.is_static_export() {
        String::new()
    } else {
        super::super::referee_report::render_referee_report_modal_shell("cb-ref-report")
    };
    let ref_log_modal_html = if has_live {
        r##"<dialog id="cb-ref-log-modal" class="cb-modal cb-ref-log-modal" aria-labelledby="cb-ref-log-title">
    <div class="cb-modal-head">
      <div class="cb-ref-log-head-main">
        <h2 id="cb-ref-log-title">Referee log</h2>
        <span id="cb-ref-log-status" class="small muted"></span>
      </div>
      <div class="cb-ref-log-head-actions">
        <button type="button" id="cb-ref-log-cancel" class="btn-danger ctrl-sm" hidden>Cancel</button>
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
    {insp_err_html}
    <div id="cb-inspector" class="cb-inspector">
      {preview_btn_html}
      {footer_tabs_html}
      {swarm_bar_meta_html}
      <div id="cb-insp-legend" class="cb-legend small muted">
        <div class="cb-legend-items">
          <span><i class="cb-dot dot-blocker"></i>Blocker / Gap / Broken</span>
          <span><i class="cb-dot dot-clean"></i>Clean / Verified</span>
          <span><i class="cb-dot dot-warn"></i>Stale / Caveat / Adopt / Source</span>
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
          {ref_reports_btn_html}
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
  {ref_report_modal_html}
  {swarm_modal_html}"##
    )
}
