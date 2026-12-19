mod audit;
mod center;
mod checks;
mod lean;
mod premises;

use super::shell::{AccessMode, LeftRailReq, PageChrome, page_shell, render_left_rail};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::frontier::{FrontierItem, compute_next_frontier};
use crate::markdown::escape_html;
use crate::merkle::{CardKey, ThreadEvaluation, WorkspaceEvaluation};
use crate::model::*;
use crate::settings::EffectiveSettings;
use crate::workspace::{ThreadData, Workspace};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub(crate) type StaticRailRow = (String, String, String);

/// Shared per-workspace render cache reused across multi-card renders (e.g. `autocrank export`)
/// so direct-use counts, per-thread frontiers, static left-rail rows, and Lean indices are built once.
pub struct WorkbenchRenderCache {
    pub(crate) direct_uses: BTreeMap<CardKey, usize>,
    pub(crate) lean: lean::WorkbenchLeanCache,
    frontier_by_thread: RefCell<BTreeMap<String, Vec<FrontierItem>>>,
    /// Pre-rendered static-export left-rail card HTML split around the `" active"` class insertion point.
    pub(crate) static_rail_rows: RefCell<BTreeMap<String, Vec<StaticRailRow>>>,
}

impl WorkbenchRenderCache {
    pub fn new(ws: &Workspace) -> Self {
        Self {
            direct_uses: crate::graph::precompute_direct_uses(ws),
            lean: lean::WorkbenchLeanCache::default(),
            frontier_by_thread: RefCell::new(BTreeMap::new()),
            static_rail_rows: RefCell::new(BTreeMap::new()),
        }
    }

    pub(crate) fn frontier_for(
        &self,
        ws: &Workspace,
        ws_eval: &WorkspaceEvaluation,
        thread_slug: &str,
    ) -> Vec<FrontierItem> {
        let mut map = self.frontier_by_thread.borrow_mut();
        map.entry(thread_slug.to_string())
            .or_insert_with(|| compute_next_frontier(ws, ws_eval, Some(thread_slug)))
            .clone()
    }
}

#[derive(serde::Serialize)]
pub struct ClaimPanes {
    pub title: String,
    pub thread: String,
    pub card_id: String,
    pub center_html: String,
    pub right_html: String,
}

pub(super) struct ClaimPaneCtx<'a> {
    pub(super) ws: &'a Workspace,
    pub(super) td: &'a ThreadData,
    pub(super) ws_eval: &'a WorkspaceEvaluation,
    pub(super) eval: &'a ThreadEvaluation,
    pub(super) drivers: &'a DriversFile,
    pub(super) cid_raw: &'a str,
    pub(super) doc: &'a ClaimDoc,
    pub(super) st: &'a DerivedClaimState,
    pub(super) ev: Option<&'a EvidenceFile>,
    pub(super) slug: String,
    pub(super) cid: String,
    pub(super) mode: AccessMode,
    pub(super) csrf_esc: String,
    pub(super) effective_settings: Option<EffectiveSettings>,
    pub(super) effective_ref_driver: Option<String>,
    pub(super) runnable: Vec<(&'a str, &'a DriverConfig)>,
    pub(super) auto_fidelity_label: Option<Option<String>>,
    pub(super) render_cache: Option<&'a WorkbenchRenderCache>,
}

impl<'a> ClaimPaneCtx<'a> {
    fn new(
        ws: &'a Workspace,
        td: &'a ThreadData,
        ws_eval: &'a WorkspaceEvaluation,
        drivers: &'a DriversFile,
        cid_raw: &'a str,
        mode: AccessMode,
        csrf_token: &'a str,
    ) -> Self {
        let eval = &ws_eval.threads[&td.slug];
        let doc = &td.claims[cid_raw];
        let st = &eval.states[cid_raw];
        let ev = td.evidence.get(cid_raw);
        let effective_settings = if mode.is_read_only() {
            None
        } else {
            Some(crate::settings::load_effective_settings(ws))
        };
        let effective_ref_driver = effective_settings.as_ref().map_or_else(
            || ws.config.default_referee_driver.clone(),
            |s| s.default_referee_driver.clone(),
        );
        let runnable = if mode.is_read_only() {
            Vec::new()
        } else {
            runnable_drivers(drivers)
        };
        Self {
            ws,
            td,
            ws_eval,
            eval,
            drivers,
            cid_raw,
            doc,
            st,
            ev,
            slug: escape_html(&td.slug),
            cid: escape_html(cid_raw),
            mode,
            csrf_esc: escape_html(csrf_token),
            effective_settings,
            effective_ref_driver,
            runnable,
            auto_fidelity_label: None,
            render_cache: None,
        }
    }

    fn with_auto_fidelity_label(mut self, label: Option<Option<String>>) -> Self {
        self.auto_fidelity_label = label;
        self
    }

    fn with_render_cache(mut self, cache: Option<&'a WorkbenchRenderCache>) -> Self {
        self.render_cache = cache;
        self
    }

    pub(super) fn ref_rec(&self) -> Option<&'a RefereeRecord> {
        self.ev.and_then(|e| e.referee.as_ref())
    }

    pub(super) fn lib_thread_query(&self) -> String {
        if self.mode.is_static_export() {
            String::new()
        } else {
            format!("?t={}", self.slug)
        }
    }

    pub(super) fn unlink_form(
        &self,
        field: &str,
        val: &str,
        kind_lbl: &str,
        display_lbl: &str,
    ) -> String {
        if self.mode.is_read_only() {
            return String::new();
        }
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/links" class="unlink-form rr-inline-form" data-unlink-kind="{kind}" data-unlink-label="{disp}">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="field" value="{field}" />
  <input type="hidden" name="value" value="{v}" />
  <input type="hidden" name="op" value="remove" />
  <button type="submit" class="btn-unlink">Unlink</button>
</form>"#,
            slug = self.slug,
            cid = self.cid,
            csrf_esc = self.csrf_esc,
            kind = escape_html(kind_lbl),
            disp = escape_html(display_lbl),
            v = escape_html(val),
        )
    }

    pub(super) fn dead_end_capture_form(
        &self,
        check_id: &str,
        exit_code: i32,
        stmt_tag: &str,
        output_opt: Option<&str>,
        axioms_opt: Option<&[String]>,
    ) -> String {
        if self.mode.is_read_only() || self.doc.frontmatter.kind == CardKind::DeadEnd {
            return String::new();
        }
        let default_title = format!("Counterexample from {check_id}");
        let approach = format!("Tested statement ({stmt_tag}) with bound check `{check_id}`.");
        let obstruction = match output_opt {
            Some(txt) if !txt.trim().is_empty() => format!(
                "Check `{check_id}` failed (exit {exit_code}).\n\n{}",
                fence_markdown_block("text", txt)
            ),
            _ => match axioms_opt {
                Some(ax) if !ax.is_empty() => format!(
                    "Check `{check_id}` failed (exit {exit_code}; axioms: `{}`).",
                    ax.join(", ")
                ),
                _ => format!(
                    "Check `{check_id}` failed (exit {exit_code}; no stdout/stderr captured)."
                ),
            },
        };
        format!(
            r#"<form method="post" action="/t/{slug}/cards/new-dead-end" class="rr-cx-capture">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="source_card" value="{cid}" />
  <input type="hidden" name="relation" value="target" />
  <input type="hidden" name="approach" value="{approach}" />
  <input type="hidden" name="obstruction" value="{obstruction}" />
  <input type="text" name="title" value="{default_title}" aria-label="Dead-end title" required />
  <button type="submit">Log dead end</button>
</form>"#,
            slug = self.slug,
            cid = self.cid,
            csrf = self.csrf_esc,
            approach = escape_html(&approach),
            obstruction = escape_html(&obstruction),
            default_title = escape_html(&default_title),
        )
    }
}

pub(crate) struct ClaimPaneRenderReq<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub drivers: &'a DriversFile,
    pub cid_raw: &'a str,
    pub flash: Option<&'a str>,
    pub err_flash: Option<&'a str>,
    pub active_job: Option<super::ActiveJobView<'a>>,
    pub mode: AccessMode,
    pub csrf_token: &'a str,
    pub auto_fidelity_label: Option<Option<String>>,
    pub render_cache: Option<&'a WorkbenchRenderCache>,
}

/// Renders only the inner HTML for `#wb-center` and `#wb-right` so full SSR and
/// in-place partial card swaps share one single rendering path.
pub(crate) fn render_claim_panes_req(req: ClaimPaneRenderReq<'_>) -> ClaimPanes {
    let ClaimPaneRenderReq {
        ws,
        td,
        ws_eval,
        drivers,
        cid_raw,
        flash,
        err_flash,
        active_job,
        mode,
        csrf_token,
        auto_fidelity_label,
        render_cache,
    } = req;
    let ctx = ClaimPaneCtx::new(ws, td, ws_eval, drivers, cid_raw, mode, csrf_token)
        .with_auto_fidelity_label(auto_fidelity_label)
        .with_render_cache(render_cache);
    let lean = lean::render_lean_column(&ctx);
    let center_html = center::render_center_pane(&ctx, flash, err_flash, active_job, &lean);

    let (blockers_block, blocker_count) = audit::render_blockers_and_signoffs(&ctx);
    let unchanged_ref_blocked = ctx.st.referee_current
        && !ctx.st.check_modified_since_referee
        && matches!(
            ctx.st.state,
            EpistemicState::RefereeGap | EpistemicState::RefereeAbstain | EpistemicState::Falsified
        );
    let slug_pct = crate::web::state::percent_encode_query(&td.slug);
    let cid_pct = crate::web::state::percent_encode_query(cid_raw);
    let ctx_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/context-prompt"));
    let ref_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/referee-prompt"));
    let fid_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/fidelity-prompt"));

    let actions_block = audit::render_right_rail_actions(
        &ctx,
        unchanged_ref_blocked,
        &ctx_prompt_url,
        &ref_prompt_url,
    );
    let checks_html = checks::render_bound_checks_section(&ctx, &lean);
    let ref_html = audit::render_referee_and_signoff_section(&ctx, &fid_prompt_url);

    let upstream_html = premises::render_upstream_cards(&ctx);
    let sources_html = premises::render_cited_sources(&ctx);
    let targets_section = premises::render_dead_end_targets(&ctx);
    let (downstream_section, downstream_count) = premises::render_downstream_users(&ctx);
    let pruned_section = premises::render_pruned_approaches(&ctx);
    let audited_excerpt_section = premises::render_audited_excerpt_section(&ctx);
    let link_premise_section = premises::render_premise_link_picker(&ctx);
    let (notation_html, link_conv_section) = premises::render_notation_tab(&ctx);

    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let is_dead_end = ctx.doc.frontmatter.kind == CardKind::DeadEnd;
    let audit_count =
        ctx.doc.frontmatter.checks.len() + usize::from(is_claim && ctx.ref_rec().is_some());
    let premises_count = ctx.doc.frontmatter.deps.len()
        + ctx.doc.frontmatter.sources.len()
        + downstream_count
        + if is_dead_end {
            ctx.doc.frontmatter.targets.len()
        } else {
            0
        };
    let notation_count = ctx.doc.frontmatter.conventions.len();
    let dead_has_non_cx_fail = is_dead_end
        && ctx.doc.frontmatter.checks.iter().any(|ch| {
            ch.kind != CheckKind::Falsification
                && ctx
                    .ev
                    .and_then(|e| e.checks.get(&ch.id))
                    .is_some_and(|r| !r.passed)
        });
    let audit_dot = if (!is_dead_end && ctx.st.has_failed_check)
        || dead_has_non_cx_fail
        || ctx.st.statement_lock_broken
        || (is_claim
            && ctx.ref_rec().is_some_and(|r| {
                r.verdict == RefereeVerdict::Fail || r.verdict == RefereeVerdict::Gap
            })) {
        r#"<span class="rr-dot error"></span>"#
    } else if blocker_count > 0 || (is_claim && ctx.st.referee_stale) {
        r#"<span class="rr-dot warning"></span>"#
    } else {
        ""
    };
    let default_tab = if matches!(
        ctx.doc.frontmatter.kind,
        CardKind::Definition | CardKind::DeadEnd
    ) && ctx.doc.frontmatter.checks.is_empty()
    {
        "premises"
    } else {
        "audit"
    };
    let upstream_heading = if is_dead_end {
        "Branched from (upstream deps)"
    } else {
        "Upstream cards"
    };
    let audit_active = if default_tab == "audit" {
        " active"
    } else {
        ""
    };
    let premises_active = if default_tab == "premises" {
        " active"
    } else {
        ""
    };
    let audit_count_html = if audit_count > 0 {
        format!(r#"<span class="rr-tab-count">{audit_count}</span>"#)
    } else {
        String::new()
    };

    let right_html = format!(
        r#"  {blockers_block}
  {actions_block}
  <div class="rr-tabs" role="tablist" aria-label="Card inspector" data-default-tab="{default_tab}" data-card-kind="{kind}">
    <button type="button" role="tab" class="rr-tab{audit_active}" data-rr-tab="audit" aria-selected="{audit_sel}" onclick="setRightRailTab('audit')">Audit{audit_count_html}{audit_dot}</button>
    <button type="button" role="tab" class="rr-tab{premises_active}" data-rr-tab="premises" aria-selected="{prem_sel}" onclick="setRightRailTab('premises')">Premises<span class="rr-tab-count">{premises_count}</span></button>
    <button type="button" role="tab" class="rr-tab" data-rr-tab="notation" aria-selected="false" onclick="setRightRailTab('notation')">Notation<span class="rr-tab-count">{notation_count}</span></button>
  </div>
  <div class="rr-body">
    <div class="rr-panel{audit_active}" data-rr-panel="audit">
      <div class="rr-section">
        <div class="rr-head-row"><h2>Bound checks</h2><span class="tabular">{nc}</span></div>
        {checks_html}
      </div>
      <div class="rr-section" id="rr-referee-section">
        <div class="rr-head-row"><h2>Referee &amp; sign-off</h2></div>
        {ref_html}
      </div>
    </div>
    <div class="rr-panel{premises_active}" data-rr-panel="premises">
      {audited_excerpt_section}
      {targets_section}
      <div class="rr-section">
        <div class="rr-head-row"><h2>{upstream_heading}</h2><span class="tabular">{nd}</span></div>
        {upstream_html}
      </div>
      <div class="rr-section">
        <div class="rr-head-row"><h2>Cited sources &amp; excerpts</h2><span class="tabular">{ns}</span></div>
        {sources_html}
      </div>
      {downstream_section}
      {pruned_section}
      {link_premise_section}
    </div>
    <div class="rr-panel" data-rr-panel="notation">
      <div class="rr-section">
        <div class="rr-head-row"><h2>Linked notation</h2><a href="/t/{slug}/ledger">Full ledger &rarr;</a></div>
        {notation_html}
      </div>
      {link_conv_section}
    </div>
  </div>"#,
        slug = ctx.slug,
        kind = ctx.doc.frontmatter.kind,
        audit_sel = if default_tab == "audit" {
            "true"
        } else {
            "false"
        },
        prem_sel = if default_tab == "premises" {
            "true"
        } else {
            "false"
        },
        nc = ctx.doc.frontmatter.checks.len(),
        nd = ctx.doc.frontmatter.deps.len(),
        ns = ctx.doc.frontmatter.sources.len(),
    );

    ClaimPanes {
        title: format!("{} — {} — autocrank", ctx.doc.frontmatter.title, td.slug),
        thread: td.slug.clone(),
        card_id: cid_raw.to_string(),
        center_html,
        right_html,
    }
}

pub(crate) struct ClaimWorkbenchRenderReq<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub drivers: &'a DriversFile,
    pub claim_id: Option<&'a str>,
    pub filter: &'a str,
    pub show_inactive: bool,
    pub flash: Option<&'a str>,
    pub err_flash: Option<&'a str>,
    pub active_job: Option<super::ActiveJobView<'a>>,
    pub chrome: PageChrome<'a>,
    pub auto_fidelity_label: Option<Option<String>>,
    pub render_cache: Option<&'a WorkbenchRenderCache>,
}

/// Full 16:9 three-column card workbench (direct actions in right rail, workspace-wide Merkle DAG).
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "workbench SSR page renderer accepting explicit workspace, thread, filter, flash, and chrome context"
)]
pub fn render_claim_workbench(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    claim_id: Option<&str>,
    filter: &str,
    show_inactive: bool,
    flash: Option<&str>,
    err_flash: Option<&str>,
    active_job: Option<super::ActiveJobView<'_>>,
    chrome: PageChrome<'_>,
) -> String {
    render_claim_workbench_req(ClaimWorkbenchRenderReq {
        ws,
        td,
        ws_eval,
        drivers,
        claim_id,
        filter,
        show_inactive,
        flash,
        err_flash,
        active_job,
        chrome,
        auto_fidelity_label: None,
        render_cache: None,
    })
}

pub(crate) fn render_claim_workbench_req(req: ClaimWorkbenchRenderReq<'_>) -> String {
    let ClaimWorkbenchRenderReq {
        ws,
        td,
        ws_eval,
        drivers,
        claim_id,
        filter,
        show_inactive,
        flash,
        err_flash,
        active_job,
        chrome,
        auto_fidelity_label,
        render_cache,
    } = req;
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let left_rail = render_left_rail(LeftRailReq {
        ws,
        td,
        ws_eval,
        active_claim: claim_id,
        active_note: None,
        filter,
        show_inactive,
        mode,
        csrf_token,
        render_cache,
    });

    let Some(cid_raw) = claim_id.filter(|id| td.claims.contains_key(*id)) else {
        let slug = escape_html(&td.slug);
        let mut empty_flash = String::new();
        if let Some(m) = flash.map(str::trim).filter(|s| !s.is_empty()) {
            empty_flash.push_str(&format!(
                r#"<div class="alert success">{}</div>"#,
                escape_html(m)
            ));
        }
        if let Some(e) = err_flash.map(str::trim).filter(|s| !s.is_empty()) {
            empty_flash.push_str(&format!(
                r#"<div class="alert error">{}</div>"#,
                escape_html(e)
            ));
        }
        let empty_center = format!(
            r#"<main class="center-pane" style="padding:36px 28px">
  {empty_flash}
  <div class="prose" style="margin:0 auto">
    <h1 style="margin:0 0 8px">{title}</h1>
    <p class="muted">{q}</p>
    <p>No active cards in this thread yet. Add a card from the left rail or run <code>autocrank new-card {slug} "Your card title"</code>.</p>
  </div>
</main>
<aside class="right-rail rr-pad">
  <div class="rail-block">
    <h2>Thread info</h2>
    <div class="small muted">Mode: <code>{m}</code></div>
    <div class="small muted" style="margin-top:4px">Tools: {tools}</div>
  </div>
</aside>"#,
            title = escape_html(&td.config.title),
            q = escape_html(&td.config.question),
            m = td.config.mode,
            tools = if td.config.tools.is_empty() {
                "none".into()
            } else {
                escape_html(&td.config.tools.join(", "))
            },
        );
        let filter_esc = escape_html(filter);
        let inact_flag = if show_inactive { "1" } else { "0" };
        let body_inner = format!(
            r#"<div class="shell-3col" data-wb-thread="{slug}" data-wb-filter="{filter_esc}" data-wb-inactive="{inact_flag}">{left_rail}<div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize cards sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>{empty_center}</div><script src="/assets/js/workbench.js" defer></script>"#
        );
        return page_shell(ws, td, "workbench", &td.slug, chrome, &body_inner);
    };

    let panes = render_claim_panes_req(ClaimPaneRenderReq {
        ws,
        td,
        ws_eval,
        drivers,
        cid_raw,
        flash,
        err_flash,
        active_job,
        mode,
        csrf_token,
        auto_fidelity_label,
        render_cache,
    });
    let slug_esc = escape_html(&td.slug);
    let filter_esc = escape_html(filter);
    let inact_flag = if show_inactive { "1" } else { "0" };
    let body_inner = format!(
        r#"<div class="shell-3col" data-wb-thread="{slug_esc}" data-wb-filter="{filter_esc}" data-wb-inactive="{inact_flag}">{left_rail}<div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize cards sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div><main class="center-pane" id="wb-center">{center}</main><div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize audit sidebar" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div><aside class="right-rail" id="wb-right">{right}</aside></div><script src="/assets/js/referee-modal.js" defer></script><script src="/assets/js/workbench.js" defer></script><script src="/assets/js/premise-peek.js" defer></script>"#,
        center = panes.center_html,
        right = panes.right_html,
    );
    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", td.claims[cid_raw].frontmatter.title, td.slug),
        chrome,
        &body_inner,
    )
}

pub fn render_claim_diff_fragment(heading_html: &str, raw_diff: &str) -> String {
    if raw_diff.is_empty() {
        return format!(r#"<div class="diff-meta">{heading_html}</div>"#);
    }

    let mut lines_html = String::new();
    for line in raw_diff.lines() {
        let cls = if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            "diff-line muted"
        } else if line.starts_with("@@") {
            "diff-line diff-hunk"
        } else if line.starts_with('+') {
            "diff-line diff-add"
        } else if line.starts_with('-') {
            "diff-line diff-del"
        } else {
            "diff-line"
        };
        lines_html.push_str(&format!(
            r#"<div class="{cls}">{}</div>"#,
            escape_html(line)
        ));
    }

    format!(
        r#"<div class="diff-meta">{heading_html}</div><div class="diff-view">{lines_html}</div>"#
    )
}
