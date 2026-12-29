mod drawer;
mod modals;
mod nodes;
mod signoff;

pub(super) use drawer::{
    collect_card_blockers, collect_card_dead_ends, collect_card_downstream, spool_ref_dot_tone,
};
pub use drawer::{
    render_card_preview_drawer, render_excerpt_preview_drawer, render_source_preview_drawer,
};
pub use signoff::{SignoffModalScope, render_signoff_modal_fragment};

use super::shell::{AccessMode, PageChrome, page_shell};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::frontier::compute_card_direct_deps;
use crate::graph::GraphScope;
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::workspace::{ThreadData, Workspace};
use nodes::BoardNodesRender;
use std::collections::BTreeMap;

#[expect(
    clippy::too_many_arguments,
    reason = "internal board toolbar and canvas HUD renderer"
)]
fn render_board_toolbar_and_hud(
    ws: &Workspace,
    active_thread: &ThreadData,
    is_workspace: bool,
    ws_opts: &crate::graph::WorkspaceViewOpts,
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
                "Auto-prove ready frontier claims in parallel isolated git worktrees (autocrank cook)",
            )
        } else {
            (
                "",
                "non-frontier",
                format!("Cook ({non_frontier_count_cookable})"),
                "Auto-prove selected non-frontier claims in isolated git worktrees (upstream prerequisites open)",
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
    let ctx_title = if is_workspace {
        format!(
            r#"<span class="cb-toolbar-title">Active threads ({})</span>"#,
            ws.threads.len()
        )
    } else {
        let st_badge = match active_thread.config.status {
            crate::model::ThreadStatus::Settled => {
                r#" <span class="pm-st-ok mono small">&middot; settled</span>"#
            }
            crate::model::ThreadStatus::Parked => {
                r#" <span class="muted mono small">&middot; parked</span>"#
            }
            crate::model::ThreadStatus::Active => "",
        };
        format!(
            r#"<span class="cb-toolbar-title">{}{st_badge}</span>"#,
            escape_html(&active_thread.slug)
        )
    };
    let datalist_opts = super::project_map::render_board_datalist_opts(layout, dead_ends_json);
    let cards_toggle_btn = format!(
        r#"<button type="button" id="cb-cards-toggle" class="ctrl-sm" aria-pressed="false" aria-controls="cb-cards-drawer" title="Toggle filterable Cards drawer (L)">Cards ({})</button>"#,
        layout.card_count,
    );
    let card_word = if layout.card_count == 1 {
        "card"
    } else {
        "cards"
    };
    let dep_word = if layout.edge_count == 1 {
        "dep"
    } else {
        "deps"
    };
    let toolbar_html = format!(
        r#"  <div class="cb-toolbar">
    <div class="cb-toolbar-left">
      {cards_toggle_btn}
      {ctx_title}
      <span class="small muted tabular cb-stats">&middot; {cc} {card_word} &middot; {ec} {dep_word} &middot; {bc} with blockers &middot; {fc} on frontier{extra_stats}</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="cb-find" class="cb-find" list="cb-card-list" placeholder="Jump to card... (/)" aria-label="Jump to card" />
      <datalist id="cb-card-list">{datalist_opts}</datalist>
      {toolbar_sep}
      {signoff_btn}
      {swarm_btn}
    </div>
  </div>"#,
        cc = layout.card_count,
        ec = layout.edge_count,
        bc = layout.blocker_count,
        fc = layout.frontier_count,
    );

    let zoom = if is_workspace {
        super::project_map::BoardZoomLevel::ActiveThreads
    } else {
        super::project_map::BoardZoomLevel::ThisThread
    };
    let scope_hud = super::project_map::render_board_scope_hud(
        ws,
        &active_thread.slug,
        zoom,
        is_workspace.then_some(ws_opts),
        mode,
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
            r#"<button type="button" id="cb-sources-btn" class="cb-hud-btn" aria-pressed="false" title="Toggle library SRC excerpts (S, or hold Shift to peek)"><span class="hud-led" aria-hidden="true"></span><span>{lbl}</span></button>"#,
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
        r#"{scope_hud}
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
    </div>"#,
        fc = layout.frontier_count,
    );

    (toolbar_html, hud_html)
}

/// Optional live controls passed to the Crank Board in local-edit mode.
pub struct GraphLiveControls<'a> {
    pub drivers: &'a DriversFile,
    pub active_referees: &'a BTreeMap<String, String>,
    pub active_details: &'a BTreeMap<String, crate::web::types::ActiveJobInfo>,
    pub swarm_snapshot: Option<&'a crate::swarm::SwarmRunSnapshot>,
}

pub struct GraphRenderCtx<'a> {
    pub ws: &'a Workspace,
    pub active_thread: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub cached_open_upstream: Option<&'a BTreeMap<crate::merkle::CardKey, (Vec<String>, usize)>>,
    pub cached_card_deps: Option<&'a BTreeMap<String, Vec<String>>>,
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
    let ws_opts = crate::graph::WorkspaceViewOpts::default();
    let layout = crate::graph::build_dag_layout_with_opts(ws, ws_eval, scope, &ws_opts);
    render_graph_page_with_layout(
        &GraphRenderCtx {
            ws,
            active_thread,
            ws_eval,
            cached_open_upstream: None,
            cached_card_deps: None,
        },
        &layout,
        scope,
        &ws_opts,
        live,
        chrome,
    )
}

fn compute_stage_bounds(layout: &crate::graph::DagLayout) -> (f64, f64, f64, f64) {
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
    (shift_x, shift_y, stage_w, stage_h)
}

fn collect_scoped_card_deps(
    ws: &Workspace,
    layout: &crate::graph::DagLayout,
    is_workspace: bool,
    mode: AccessMode,
    cached_all_deps: Option<&BTreeMap<String, Vec<String>>>,
) -> BTreeMap<String, Vec<String>> {
    if mode.is_read_only() {
        return BTreeMap::new();
    }
    if is_workspace {
        return cached_all_deps
            .cloned()
            .unwrap_or_else(|| compute_card_direct_deps(ws));
    }
    let owned_all;
    let all_deps = match cached_all_deps {
        Some(m) => m,
        None => {
            owned_all = compute_card_direct_deps(ws);
            &owned_all
        }
    };
    let mut reachable: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for n in &layout.nodes {
        if let Some(key) = n.id.strip_prefix("card:")
            && reachable.insert(key.to_string())
        {
            queue.push_back(key.to_string());
        }
    }
    while let Some(cur) = queue.pop_front() {
        if let Some(deps) = all_deps.get(&cur) {
            for dep in deps {
                if reachable.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }
    all_deps
        .iter()
        .filter(|(k, _)| reachable.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn render_graph_page_with_layout(
    ctx: &GraphRenderCtx<'_>,
    layout: &crate::graph::DagLayout,
    scope: GraphScope<'_>,
    ws_opts: &crate::graph::WorkspaceViewOpts,
    live: Option<GraphLiveControls<'_>>,
    chrome: PageChrome<'_>,
) -> String {
    let GraphRenderCtx {
        ws,
        active_thread,
        ws_eval,
        cached_open_upstream,
        cached_card_deps,
    } = *ctx;
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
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

    // Compute positive stage coordinate shift so left-column sources & top cycle arcs never clip.
    let (shift_x, shift_y, stage_w, stage_h) = compute_stage_bounds(layout);

    let (lanes_html, edges_svg) = render_board_lanes_and_edges(layout, shift_x, shift_y, mode);
    let collect_open_lists = live_ctx.is_some() && !cli_dev_drivers.is_empty();
    let BoardNodesRender {
        nodes_html,
        mut meta_map,
        mut frontier_claims,
        mut non_frontier_claims,
    } = nodes::render_board_nodes_and_meta(
        ws,
        active_thread,
        ws_eval,
        layout,
        (shift_x, shift_y),
        is_workspace,
        mode,
        active_refs,
        active_details,
        show_full_slugs,
        collect_open_lists,
        cached_open_upstream,
    );
    let card_deps = collect_scoped_card_deps(ws, layout, is_workspace, mode, cached_card_deps);
    let dead_ends_json = nodes::collect_board_dead_ends(ws, ws_eval, scope, mode, &mut meta_map);
    let archived_cards_json = nodes::collect_board_archived_cards(ws, scope, ws_opts, mode);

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
    let graph_edges_json: Vec<[&str; 2]> = layout
        .edges
        .iter()
        .map(|e| [e.from.as_str(), e.to.as_str()])
        .collect();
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
        "archivedCards": archived_cards_json,
        "graphEdges": graph_edges_json,
        "sourceEdges": source_edges_json,
        "shiftX": shift_x,
        "shiftY": shift_y,
        "liveRef": live_ctx.is_some(),
        "staticExport": mode.is_static_export(),
        "hasRunnableDriver": !runnable.is_empty(),
        "hasCliDevDriver": !cli_dev_drivers.is_empty(),
        "isWorkspace": is_workspace,
        "activeThread": active_thread.slug,
        "cardDeps": card_deps,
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
            "maxY": layout.max_y + shift_y + if is_workspace { 56.0 } else { 0.0 },
        },
        "allBounds": {
            "minX": 72.0,
            "minY": 92.0,
            "maxX": stage_w - 72.0,
            "maxY": stage_h - 92.0,
        }
    });
    let payload_json = crate::web::types::json_for_script(&payload);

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
    non_frontier_claims.sort_by(|(a, _, _, _), (b, _, _, _)| {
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
        active_thread,
        is_workspace,
        ws_opts,
        mode,
        layout,
        &dead_ends_json,
        has_cookable_cli,
        frontier_claims.len(),
        non_frontier_claims.len(),
        swarm_active_now,
    );

    let swarm_modal_html = if has_cookable_cli {
        modals::render_board_swarm_modal(
            &frontier_claims,
            &non_frontier_claims,
            &cli_dev_drivers,
            &runnable,
            eff_settings.as_ref(),
        )
    } else {
        String::new()
    };
    let footer_and_modals_html = modals::render_board_footer_and_modals(
        live_ctx.is_some(),
        mode,
        &runnable,
        default_ref_driver.as_deref(),
        has_cookable_cli,
        &swarm_modal_html,
    );

    let empty_hint = if layout.card_count == 0 && layout.lanes.is_empty() {
        r#"<div class="cb-empty">No active cards in this view yet. Add a card from Board's Cards drawer, Lab, or CLI (<code>autocrank new-card</code>).</div>"#
    } else {
        ""
    };
    let extra_scripts = render_board_extra_scripts(is_workspace, mode);
    let title = if is_workspace {
        format!("Active threads \u{00b7} {}", ws.config.name)
    } else {
        format!("Board \u{00b7} {}", active_thread.slug)
    };
    let title_esc = escape_html(&title);
    let new_card_drawer_html =
        render_cards_drawer_new_card_box(ws, active_thread, is_workspace, mode);
    let diag_strip_html = render_board_diag_strip(&ws_eval.diagnostics);
    let body_inner = format!(
        r##"<main class="cb-shell">
  <h1 class="sr-only">{title_esc}</h1>
{toolbar_html}{diag_strip_html}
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
    <aside id="cb-cards-drawer" class="cb-cards-drawer" aria-label="Filterable cards list" hidden>
      <div class="cb-cards-head">
        <span class="cb-cards-title">Cards</span>
        <span id="cb-cards-count" class="mono small muted tabular"></span>
        <button type="button" id="cb-cards-close" class="cb-cards-close" title="Close Cards drawer (Esc)" aria-label="Close Cards drawer">&times;</button>
      </div>
      <div class="cb-cards-filters" role="tablist" aria-label="Filter cards">
        <button type="button" class="cb-cf-pill is-active" data-cb-cf="all" role="tab" aria-selected="true">All</button>
        <button type="button" class="cb-cf-pill" data-cb-cf="frontier" role="tab" aria-selected="false">Frontier</button>
        <button type="button" class="cb-cf-pill" data-cb-cf="todo" role="tab" aria-selected="false">Todo</button>
        <button type="button" class="cb-cf-pill" data-cb-cf="clean" role="tab" aria-selected="false">Clean</button>
        <button type="button" class="cb-cf-pill" data-cb-cf="signoff" role="tab" aria-selected="false">Sign-off</button>
        <button type="button" class="cb-cf-pill" data-cb-cf="archived" role="tab" aria-selected="false">Archived</button>
      </div>
      <div class="cb-cards-search-wrap">
        <input type="search" id="cb-cards-search" class="cb-cards-search" placeholder="Filter cards..." aria-label="Filter cards" />
      </div>
      <div id="cb-cards-list" class="cb-cards-list"></div>
      {new_card_drawer_html}
    </aside>
{hud_html}
  </div>
{footer_and_modals_html}
</main>
<script type="application/json" id="cb-board-data">{payload_json}</script>
<script src="/assets/js/referee-modal.js" defer></script>
<script src="/assets/js/board.js" defer></script>{extra_scripts}"##,
    );

    page_shell(ws, active_thread, "graph", &title, chrome, &body_inner)
}

fn render_board_extra_scripts(is_workspace: bool, mode: AccessMode) -> String {
    let mut s = String::new();
    if is_workspace {
        s.push_str("\n<script src=\"/assets/js/board-multithread.js\" defer></script>");
    }
    if !mode.is_read_only() {
        s.push_str("\n<script src=\"/assets/js/board-swarm.js\" defer></script>");
    }
    s
}

fn render_cards_drawer_new_card_box(
    ws: &Workspace,
    active_thread: &ThreadData,
    is_workspace: bool,
    mode: AccessMode,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let thread_sel = if is_workspace {
        let mut opts = String::new();
        for t_slug in ws.threads.keys() {
            let sel = if t_slug == &active_thread.slug {
                " selected"
            } else {
                ""
            };
            opts.push_str(&format!(
                r#"<option value="{t}"{sel}>{t}</option>"#,
                t = escape_html(t_slug)
            ));
        }
        format!(
            r#"<select id="cb-new-card-thread" class="ctrl-xs" aria-label="Target thread">{opts}</select>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="cb-cards-new" id="cb-new-card-box">
        <div class="cb-cards-new-row">
          <select id="cb-new-card-kind" class="ctrl-xs" aria-label="New card kind">
            <option value="claim">claim</option>
            <option value="definition">definition</option>
            <option value="example">example</option>
            <option value="dead_end">dead_end</option>
          </select>
          {thread_sel}
        </div>
        <div class="cb-cards-new-row">
          <input type="text" id="cb-new-card-title" class="cb-cards-search" placeholder="New card title..." aria-label="New card title" />
          <button type="button" id="cb-new-card-submit" class="btn ctrl-xs primary">Add</button>
        </div>
        <div id="cb-new-card-err" class="small t-err" hidden></div>
      </div>"#
    )
}

fn render_board_diag_strip(diagnostics: &[String]) -> String {
    if diagnostics.is_empty() {
        return String::new();
    }
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<&str> = diagnostics
        .iter()
        .map(String::as_str)
        .filter(|d| seen.insert(*d))
        .collect();
    let count = unique.len();
    let first = escape_html(unique[0]);
    let extra = if count > 1 {
        format!(" (+{} more)", count - 1)
    } else {
        String::new()
    };
    let tip = escape_html(&unique.join("\n"));
    let issue_word = if count == 1 {
        "workspace issue"
    } else {
        "workspace issues"
    };
    if count == 1 {
        return format!(
            r#"  <div class="cb-diag-strip small t-err" role="alert" title="{tip}"><span class="cb-diag-text"><strong>1 workspace issue:</strong> {first}</span></div>"#
        );
    }
    let items: String = unique
        .iter()
        .map(|d| format!("<li>{}</li>", escape_html(d)))
        .collect();
    format!(
        r#"  <details class="cb-diag-strip small t-err" role="alert" title="{tip}"><summary class="cb-diag-text" style="cursor:pointer;list-style:none"><strong>{count} {issue_word}:</strong> {first}{extra}</summary><ul class="cm-diag-list" style="margin:6px 0 2px;padding-left:18px">{items}</ul></details>"#
    )
}

fn render_board_lanes_and_edges(
    layout: &crate::graph::DagLayout,
    shift_x: f64,
    shift_y: f64,
    mode: AccessMode,
) -> (String, String) {
    let mut lanes_html = String::new();
    for lane in &layout.lanes {
        lanes_html.push_str(&super::project_map::render_workspace_lane_html(
            lane, shift_x, shift_y, mode,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, VerificationMode};
    use crate::workspace::{create_card, create_thread, init_workspace};
    use tempfile::tempdir;

    #[test]
    fn single_thread_card_deps_retains_local_and_cross_thread_bridge_edges() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t2", "T2", "", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t3", "T3", "", VerificationMode::Hybrid).unwrap();

        create_card(root, "t1", "a", "A", CardKind::Claim).unwrap();
        create_card(root, "t1", "c", "C", CardKind::Claim).unwrap();
        create_card(root, "t2", "b1", "B1", CardKind::Claim).unwrap();
        create_card(root, "t2", "b2", "B2", CardKind::Claim).unwrap();
        create_card(root, "t3", "u1", "U1", CardKind::Claim).unwrap();
        create_card(root, "t3", "u2", "U2", CardKind::Claim).unwrap();

        // Bridge: t1/c -> t2/b1 -> t2/b2 -> t1/a; unrelated: t3/u2 -> t3/u1
        std::fs::write(
            root.join("threads/t2/cards/b2.md"),
            "+++\ntitle = \"B2\"\ndeps = [\"t1/a\"]\n+++\n\n## Statement\n\n$1$.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/b1.md"),
            "+++\ntitle = \"B1\"\ndeps = [\"b2\"]\n+++\n\n## Statement\n\n$1$.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c.md"),
            "+++\ntitle = \"C\"\ndeps = [\"t2/b1\"]\n+++\n\n## Statement\n\n$1$.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t3/cards/u2.md"),
            "+++\ntitle = \"U2\"\ndeps = [\"u1\"]\n+++\n\n## Statement\n\n$1$.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ev = crate::merkle::evaluate_workspace(&ws);
        let layout = crate::graph::build_dag_layout_with_opts(
            &ws,
            &ev,
            GraphScope::Thread("t1"),
            &crate::graph::WorkspaceViewOpts::default(),
        );
        let deps = collect_scoped_card_deps(&ws, &layout, false, AccessMode::LocalEdit, None);
        assert_eq!(
            deps.get("t1/c").map(Vec::as_slice),
            Some(&["t2/b1".to_string()][..])
        );
        assert_eq!(
            deps.get("t2/b1").map(Vec::as_slice),
            Some(&["t2/b2".to_string()][..])
        );
        assert_eq!(
            deps.get("t2/b2").map(Vec::as_slice),
            Some(&["t1/a".to_string()][..])
        );
        assert!(
            !deps.contains_key("t3/u2"),
            "unreachable unrelated thread edges must be excluded"
        );
    }
}
