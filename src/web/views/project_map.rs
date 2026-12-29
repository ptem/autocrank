use super::shell::{AccessMode, PageChrome, page_shell};
use crate::graph::{ThreadLane, WorkspaceViewOpts};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, ThreadStatus};
use crate::web::urls;
use crate::workspace::{ThreadData, Workspace};
use crate::workspace_ops::{ThreadGraph, compute_thread_graph, summarize_thread};
use std::collections::{BTreeMap, BTreeSet};

const LOCK_ICON_11: &str = r#"<svg class="pm-lock-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="3" y="7" width="10" height="7" rx="1"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>"#;

pub(super) fn render_board_datalist_opts(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardZoomLevel {
    ThisThread,
    ActiveThreads,
    ProjectMap,
}

/// Shared bottom-left canvas-floor scope switcher (`This thread | Active threads | Project map`).
/// Returns empty string on single-thread workspaces so small repos stay uncluttered.
pub fn render_board_scope_hud(
    ws: &Workspace,
    active_slug: &str,
    zoom: BoardZoomLevel,
    ws_opts: Option<&WorkspaceViewOpts>,
    mode: AccessMode,
) -> String {
    if ws.threads.len() <= 1 {
        return String::new();
    }
    let this_href = urls::thread_board_url(active_slug);
    let active_href = urls::active_threads_board_url();
    let map_href = urls::project_map_url();
    let c_this = if zoom == BoardZoomLevel::ThisThread {
        " is-active"
    } else {
        ""
    };
    let c_act = if zoom == BoardZoomLevel::ActiveThreads {
        " is-active"
    } else {
        ""
    };
    let c_map = if zoom == BoardZoomLevel::ProjectMap {
        " is-active"
    } else {
        ""
    };

    let mut extra = String::new();
    if zoom == BoardZoomLevel::ActiveThreads && !mode.is_static_export() {
        let tg = compute_thread_graph(ws);
        let cur_filter = ws_opts
            .and_then(|o| o.filter_spec.as_deref())
            .unwrap_or("all");
        let total_n = ws.threads.len();
        let non_parked_n = ws
            .threads
            .values()
            .filter(|td| td.config.status != ThreadStatus::Parked)
            .count();

        let mut filter_opts = format!(
            r#"<option value="all"{}>All threads ({total_n})</option>"#,
            if cur_filter == "all" { " selected" } else { "" }
        );
        if non_parked_n < total_n {
            filter_opts.push_str(&format!(
                r#"<option value="active"{}>Hide parked ({non_parked_n})</option>"#,
                if cur_filter == "active" {
                    " selected"
                } else {
                    ""
                }
            ));
        }
        // Offer `<thread> + upstream (N)` options for active threads that actually have upstream threads.
        for slug in &tg.topo_order {
            let Some(td) = ws.threads.get(slug) else {
                continue;
            };
            if td.config.status == ThreadStatus::Parked || tg.upstream_of(slug).is_empty() {
                continue;
            }
            let spec = format!("upstream:{slug}");
            let probe = WorkspaceViewOpts {
                filter_spec: Some(spec.clone()),
                ..Default::default()
            };
            let cnt = probe.visible_threads(ws, &tg).len();
            let sel = if cur_filter == spec { " selected" } else { "" };
            filter_opts.push_str(&format!(
                r#"<option value="{spec_e}"{sel}>{slug_e} + upstream ({cnt})</option>"#,
                spec_e = escape_html(&spec),
                slug_e = escape_html(slug),
            ));
        }

        let auto_summary = ws_opts.is_some_and(|o| o.auto_summary_active(ws, &tg));
        let all_collapsed = ws_opts.is_some_and(|o| {
            let vis = o.visible_threads(ws, &tg);
            !vis.is_empty()
                && vis.iter().all(|s| {
                    ws.threads.get(s).is_some_and(|td| {
                        o.is_thread_collapsed_in(s, td.config.status, auto_summary)
                    })
                })
        });
        let (coll_lbl, coll_action) = if all_collapsed && auto_summary {
            ("Expand all", "expand-all")
        } else if all_collapsed {
            ("Expand active", "expand-active")
        } else {
            ("Collapse all", "collapse-all")
        };
        extra = format!(
            r#"<select id="cb-thread-filter" class="cb-scope-select" aria-label="Filter threads">{filter_opts}</select><button type="button" id="cb-collapse-all-btn" class="cb-scope-btn" data-collapse-action="{coll_action}">{coll_lbl}</button>"#
        );
    }

    format!(
        r#"    <div id="cb-scope-hud" class="cb-scope-hud" role="navigation" aria-label="Board zoom level">
      <a href="{this_href_e}" class="cb-scope-link{c_this}">This thread</a>
      <a href="{active_href_e}" class="cb-scope-link{c_act}">Active threads</a>
      <a href="{map_href_e}" class="cb-scope-link{c_map}">Project map</a>
      {extra}
    </div>"#,
        this_href_e = escape_html(&this_href),
        active_href_e = escape_html(active_href),
        map_href_e = escape_html(map_href),
    )
}

/// Render one collapsible thread lane inside the `Active threads` (`/graph`) view.
pub fn render_workspace_lane_html(
    lane: &ThreadLane,
    shift_x: f64,
    shift_y: f64,
    mode: AccessMode,
) -> String {
    let mut cls = String::from("cb-lane");
    if lane.status == ThreadStatus::Settled {
        cls.push_str(" is-settled");
    } else if lane.status == ThreadStatus::Parked {
        cls.push_str(" is-parked");
    }
    if lane.collapsed {
        cls.push_str(" is-collapsed");
    }
    if lane.collapsed && lane.card_count == 0 {
        cls.push_str(" is-header-only");
    }
    let chev = if lane.collapsed { "&#9656;" } else { "&#9662;" };
    let lock = if lane.status == ThreadStatus::Settled {
        LOCK_ICON_11
    } else {
        ""
    };
    let parked_tag = if lane.status == ThreadStatus::Parked {
        r#"<span class="cb-lane-tag mono">[PARKED]</span>"#
    } else {
        ""
    };
    let up_note = if !lane.unsettled_upstreams.is_empty() {
        format!(
            r#"<span class="cb-lane-up-note mono" title="This settled thread depends on an active upstream thread">&middot; upstream active: {}</span>"#,
            escape_html(&lane.unsettled_upstreams.join(", "))
        )
    } else {
        String::new()
    };
    let ls = escape_html(&lane.slug);
    let lt = escape_html(&lane.title);
    let lm = escape_html(&lane.mode);
    let prog = escape_html(&lane.progress_label);
    let total_hint = if lane.collapsed && lane.status == ThreadStatus::Settled {
        format!(
            " &middot; interface ({}/{})",
            lane.card_count, lane.total_cards
        )
    } else if lane.collapsed && lane.default_collapsed && lane.status == ThreadStatus::Active {
        format!(" &middot; summary ({} cards)", lane.total_cards)
    } else {
        String::new()
    };
    let chev_btn = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="cb-lane-chev" data-lane-toggle="{ls}" data-lane-collapsed="{c}" data-lane-default-collapsed="{dc}" data-lane-status="{st}" title="Collapse or expand thread" aria-expanded="{exp}">{chev}</button>"#,
            c = if lane.collapsed { "1" } else { "0" },
            dc = if lane.default_collapsed { "1" } else { "0" },
            st = lane.status.label(),
            exp = if lane.collapsed { "false" } else { "true" },
        )
    };
    let inspect_btn = if mode.is_static_export() {
        format!(r#"<a href="/t/{ls}/graph" class="cb-lane-slug">{ls}</a>"#)
    } else {
        format!(
            r#"<button type="button" class="cb-lane-slug cb-lane-slug-btn" data-pm-inspect-thread="{ls}" title="Inspect thread in bottom drawer">{ls}</button>"#
        )
    };

    format!(
        r#"<div class="{cls}" data-lane-slug="{ls}" style="left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-lane-head">
    <div class="cb-lane-head-left">
      {chev_btn}{lock}{inspect_btn}{parked_tag}
      <span class="cb-lane-title">{lt}</span>
      {up_note}
    </div>
    <div class="cb-lane-head-right tabular">
      <span class="cb-lane-meta">{lm} &middot; {prog}{total_hint}</span>
      <a href="/t/{ls}/graph" class="cb-lane-focus" title="Open single-thread Board">Focus &rarr;</a>
    </div>
  </div>
</div>"#,
        x = lane.x + shift_x,
        y = lane.y + shift_y,
        w = lane.w,
        h = lane.h,
    )
}

fn edge_visual_kind(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    edge: &crate::workspace_ops::ThreadEdge,
) -> &'static str {
    if edge.imported_cards.is_empty() {
        return "declared";
    }
    let Some(prov) = ws.threads.get(&edge.provider) else {
        return "settled";
    };
    if prov.config.status == ThreadStatus::Settled {
        return "settled";
    }
    let has_moving = edge.imported_cards.iter().any(|cid| {
        ws_eval
            .card(&edge.provider, cid)
            .is_none_or(|st| !st.is_ready())
    });
    if has_moving {
        "active-moving"
    } else {
        "active-clean"
    }
}

fn unsettled_upstreams_for(ws: &Workspace, tg: &ThreadGraph, slug: &str) -> Vec<String> {
    tg.upstream_of(slug)
        .into_iter()
        .filter(|e| {
            !e.imported_cards.is_empty()
                && ws
                    .threads
                    .get(&e.provider)
                    .is_some_and(|p| p.config.status != ThreadStatus::Settled)
        })
        .map(|e| e.provider.clone())
        .collect()
}

/// Unified bottom-drawer Thread Inspector (`GET /t/{thread}/inspector-drawer` & initial Project map drawer).
pub fn render_thread_inspector_drawer(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread_slug: &str,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let Some(td) = ws.threads.get(thread_slug) else {
        return r#"<div class="cb-preview-math-col small muted">Thread not found.</div>"#.into();
    };
    let tg = compute_thread_graph(ws);
    let frontier = crate::frontier::compute_next_frontier(ws, ws_eval, None);
    let mut fc: BTreeMap<String, usize> = BTreeMap::new();
    for item in &frontier {
        *fc.entry(item.thread.clone()).or_default() += 1;
    }
    let Some(summary) = summarize_thread(ws, ws_eval, &tg, &fc, thread_slug) else {
        return r#"<div class="cb-preview-math-col small muted">Thread summary unavailable.</div>"#
            .into();
    };

    let slug_e = escape_html(thread_slug);
    let title_e = escape_html(&td.config.title);
    let prog_e = escape_html(&summary.progress_label());
    let (chip_cls, chip_lbl) = if summary.blocked_cards > 0 {
        (
            "err",
            format!("Active &middot; {} blocked", summary.blocked_cards),
        )
    } else {
        match td.config.status {
            ThreadStatus::Settled => ("ok", "Settled".to_string()),
            ThreadStatus::Parked => ("mute", "Parked".to_string()),
            ThreadStatus::Active => ("mute", "Active".to_string()),
        }
    };

    // Header actions (state-changing lifecycle controls in LocalEdit only)
    let mut actions_html = String::new();
    let down_count = tg.downstream_of(thread_slug).len();
    let unref_count = summary.claims_total.saturating_sub(summary.claims_ready);
    let active_cards = summary.claims_total + summary.definitions_total + summary.examples_total;
    if !mode.is_read_only() {
        let csrf_e = escape_html(csrf_token);
        match td.config.status {
            ThreadStatus::Active => {
                let allow_attr = if unref_count > 0 && summary.blocked_cards == 0 {
                    "1"
                } else {
                    "0"
                };
                actions_html.push_str(&format!(
                    r#"<button type="button" class="btn pm-life-btn" data-pm-action="settle" data-pm-thread="{slug_e}" data-pm-allow-unref="{allow_attr}" data-pm-unref-count="{unref_count}" data-pm-blocked-count="{blk}" data-pm-card-count="{active_cards}" data-pm-down-count="{down_count}" data-pm-csrf="{csrf_e}">Settle</button>"#,
                    blk = summary.blocked_cards,
                ));
                actions_html.push_str(&format!(
                    r#"<button type="button" class="btn pm-life-btn" data-pm-action="park" data-pm-thread="{slug_e}" data-pm-card-count="{active_cards}" data-pm-down-count="{down_count}" data-pm-csrf="{csrf_e}">Park</button>"#
                ));
            }
            ThreadStatus::Settled => {
                actions_html.push_str(&format!(
                    r#"<button type="button" class="btn pm-life-btn" data-pm-action="reopen" data-pm-thread="{slug_e}" data-pm-card-count="{active_cards}" data-pm-down-count="{down_count}" data-pm-csrf="{csrf_e}">Reopen</button>"#
                ));
            }
            ThreadStatus::Parked => {
                actions_html.push_str(&format!(
                    r#"<button type="button" class="btn pm-life-btn" data-pm-action="unpark" data-pm-thread="{slug_e}" data-pm-card-count="{active_cards}" data-pm-down-count="{down_count}" data-pm-csrf="{csrf_e}">Unpark</button>"#
                ));
            }
        }
    }
    actions_html.push_str(&format!(
        r#"<a href="/t/{slug_e}/graph" class="btn primary">Open thread &rarr;</a>"#
    ));

    // Left column: research question + public interface list with inline export toggle
    let iface = &summary.interface;
    let display_cards = iface.collapsed_display_cards();
    let is_fallback = iface.public_cards.is_empty();
    let iface_tag = if is_fallback {
        "terminal cards (no exports yet)".to_string()
    } else {
        format!("{} public", display_cards.len())
    };
    let explicit_set: BTreeSet<&str> = iface.explicit_exports.iter().map(String::as_str).collect();
    let boundary_set: BTreeSet<&str> = iface.boundary_cards.iter().map(String::as_str).collect();

    let mut iface_rows = String::new();
    for cid in display_cards {
        let Some(doc) = td.claims.get(cid) else {
            continue;
        };
        let tone = ws_eval
            .card(thread_slug, cid)
            .map(|s| crate::graph::card_status_glyph(s).tone)
            .unwrap_or("mute");
        let kind_lbl = match doc.frontmatter.kind {
            CardKind::Claim => "CLAIM",
            CardKind::Definition => "DEF",
            CardKind::Example => "EX",
            CardKind::DeadEnd => "DEAD",
        };
        let is_exp = explicit_set.contains(cid.as_str());
        let is_used = boundary_set.contains(cid.as_str());
        let role_lbl = match (is_exp, is_used) {
            (true, _) => "Exported",
            (false, true) => "used cross-thread",
            (false, false) => "terminal",
        };
        let exp_ctrl = if mode.is_read_only() {
            format!(r#"<span class="pm-role-tag mono">{role_lbl}</span>"#)
        } else {
            let act = if is_exp { "remove" } else { "add" };
            let exp_cls = if is_exp { " is-exported" } else { "" };
            format!(
                r#"<button type="button" class="pm-exp-btn{exp_cls}" data-pm-export-thread="{slug_e}" data-pm-export-card="{cid_e}" data-pm-export-action="{act}" data-pm-csrf="{csrf_e}" title="Toggle explicit export (allowed even on settled threads)">{role_lbl}</button>"#,
                cid_e = escape_html(cid),
                csrf_e = escape_html(csrf_token),
            )
        };
        iface_rows.push_str(&format!(
            r#"<div class="pm-iface-row"><div class="pm-iface-l"><span class="st-dot {tone}"></span><span class="pm-kind mono">{kind_lbl}</span><a href="/t/{slug_e}/c/{cid_e}" data-card-modal="{slug_e}/{cid_e}" class="pm-iface-title" title="Open card (Ctrl/middle-click for permalink)">{ct}</a></div>{exp_ctrl}</div>"#,
            cid_e = escape_html(cid),
            ct = escape_html(&doc.frontmatter.title),
        ));
    }
    if iface_rows.is_empty() {
        iface_rows
            .push_str(r#"<div class="small muted">No active cards in this thread yet.</div>"#);
    }

    // Right column: upstream & downstream thread edges + unsettled upstream advisory
    let up_edges = tg.upstream_of(thread_slug);
    let down_edges = tg.downstream_of(thread_slug);
    let mut deps_html = String::new();
    if !up_edges.is_empty() {
        deps_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono">DEPENDS ON ({})</div><div class="pm-edge-list">"#,
            up_edges.len()
        ));
        for e in &up_edges {
            let prov_settled = ws
                .threads
                .get(&e.provider)
                .is_some_and(|p| p.config.status == ThreadStatus::Settled);
            let vkind = edge_visual_kind(ws, ws_eval, e);
            let lock = if prov_settled { LOCK_ICON_11 } else { "" };
            let desc = match vkind {
                "declared" => r#"<span class="subtle mono">declared import</span>"#.to_string(),
                "settled" => format!(
                    r#"<span class="muted mono">{} dep(s) &middot; settled</span>"#,
                    e.imported_cards.len()
                ),
                "active-moving" => format!(
                    r#"<span class="pm-warn-txt mono">{} dep(s) &middot; active (open)</span>"#,
                    e.imported_cards.len()
                ),
                _ => format!(
                    r#"<span class="muted mono">{} dep(s) &middot; active (ready)</span>"#,
                    e.imported_cards.len()
                ),
            };
            let pe = escape_html(&e.provider);
            deps_html.push_str(&format!(
                r#"<div class="pm-edge-row"><button type="button" class="pm-edge-jump mono" data-pm-inspect-thread="{pe}">&larr; {lock}{pe}</button>{desc}</div>"#
            ));
        }
        deps_html.push_str("</div>");
    }
    if !down_edges.is_empty() {
        let mt = if up_edges.is_empty() {
            ""
        } else {
            " style=\"margin-top:10px\""
        };
        deps_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono"{mt}>USED BY ({})</div><div class="pm-edge-list">"#,
            down_edges.len()
        ));
        for e in &down_edges {
            let ce = escape_html(&e.consumer);
            let desc = escape_html(&e.summary());
            deps_html.push_str(&format!(
                r#"<div class="pm-edge-row"><button type="button" class="pm-edge-jump mono" data-pm-inspect-thread="{ce}">&rarr; {ce}</button><span class="muted mono">{desc}</span></div>"#
            ));
        }
        deps_html.push_str("</div>");
    }
    if up_edges.is_empty() && down_edges.is_empty() {
        deps_html.push_str(
            r#"<div class="cb-prev-sec-lbl mono">THREAD DEPENDENCIES</div><div class="small muted">No inter-thread dependencies yet.</div>"#,
        );
    }
    let unsettled_ups = unsettled_upstreams_for(ws, &tg, thread_slug);
    if td.config.status == ThreadStatus::Settled && !unsettled_ups.is_empty() {
        deps_html.push_str(&format!(
            r#"<div class="pm-warn-box">Upstream thread <code>{}</code> is still active. Lock or settle its exported cards to prevent drift.</div>"#,
            escape_html(&unsettled_ups.join(", "))
        ));
    }

    let q_text = if td.config.question.trim().is_empty() {
        "No research question set."
    } else {
        td.config.question.trim()
    };

    format!(
        r#"<div class="pm-drawer-payload" data-pm-title="{title_e}" data-pm-sub="{slug_e} &middot; {tmode} &middot; {prog_e}" data-pm-chip-cls="{chip_cls}" data-pm-chip-lbl="{chip_lbl}">
  <div class="pm-drawer-actions-tpl" hidden>{actions_html}</div>
  <div class="cb-preview-math-col">
    <div class="cb-prev-sec-lbl mono">RESEARCH QUESTION</div>
    <p class="pm-drawer-q">{q_e}</p>
    <div class="cb-prev-sec-lbl mono" style="margin-top:10px;display:flex;justify-content:space-between"><span>PUBLIC INTERFACE</span><span class="subtle">{iface_tag_e}</span></div>
    <div class="pm-iface-list">{iface_rows}</div>
  </div>
  <div class="cb-preview-ctx-col">
    {deps_html}
  </div>
</div>"#,
        tmode = td.config.mode,
        q_e = escape_html(q_text),
        iface_tag_e = escape_html(&iface_tag),
    )
}

struct ProjectMapNodePos {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn compact_node_stats(s: &crate::workspace_ops::ThreadSummary) -> String {
    let mut parts = Vec::new();
    if s.claims_total > 0 {
        parts.push(format!("{}/{} ready", s.claims_ready, s.claims_total));
    }
    if s.definitions_total > 0 {
        parts.push(format!("{} def", s.definitions_total));
    }
    if s.examples_total > 0 {
        parts.push(format!("{} ex", s.examples_total));
    }
    if parts.is_empty() {
        return "0 cards".to_string();
    }
    parts.join(" · ")
}

fn render_project_map_node_html(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    tg: &ThreadGraph,
    fc: &BTreeMap<String, usize>,
    slug: &str,
    selected_slug: &str,
    pos: ProjectMapNodePos,
) -> Option<String> {
    let td = ws.threads.get(slug)?;
    let summary = summarize_thread(ws, ws_eval, tg, fc, slug)?;
    let mut ncls = String::from("pm-node");
    if summary.blocked_cards > 0 {
        ncls.push_str(" is-blocked");
    } else if td.config.status == ThreadStatus::Settled {
        ncls.push_str(" is-settled");
    }
    if slug == selected_slug {
        ncls.push_str(" is-selected");
    }
    let lock = if td.config.status == ThreadStatus::Settled {
        LOCK_ICON_11
    } else {
        ""
    };
    let head_shows_mode = summary.blocked_cards == 0 && td.config.status != ThreadStatus::Settled;
    let status_html = if summary.blocked_cards > 0 {
        format!(
            r#"<span class="pm-st-err">&bull; {} BLK</span>"#,
            summary.blocked_cards
        )
    } else if td.config.status == ThreadStatus::Settled {
        r#"<span class="pm-st-ok">&bull; SETTLED</span>"#.to_string()
    } else {
        format!(r#"<span>{}</span>"#, td.config.mode)
    };
    let right_prog = if td.config.status == ThreadStatus::Active && summary.frontier_count > 0 {
        format!(
            r#"<span class="pm-node-prog-r pm-fr-cnt">{} frontier</span>"#,
            summary.frontier_count
        )
    } else if !head_shows_mode {
        format!(
            r#"<span class="pm-node-prog-r subtle">{}</span>"#,
            td.config.mode
        )
    } else {
        String::new()
    };

    let iface = &summary.interface;
    let disp_cards = iface.collapsed_display_cards();
    let explicit_set: BTreeSet<&str> = iface.explicit_exports.iter().map(String::as_str).collect();
    let boundary_set: BTreeSet<&str> = iface.boundary_cards.iter().map(String::as_str).collect();
    let mut iface_html = String::new();
    for cid in disp_cards.iter().take(2) {
        let Some(doc) = td.claims.get(cid) else {
            continue;
        };
        let tone = ws_eval
            .card(slug, cid)
            .map(|s| crate::graph::card_status_glyph(s).tone)
            .unwrap_or("mute");
        let k = match doc.frontmatter.kind {
            CardKind::Claim => "CLAIM",
            CardKind::Definition => "DEF",
            CardKind::Example => "EX",
            CardKind::DeadEnd => "DEAD",
        };
        let tag = if explicit_set.contains(cid.as_str()) {
            "exp"
        } else if boundary_set.contains(cid.as_str()) {
            "used"
        } else {
            "end"
        };
        iface_html.push_str(&format!(
            r#"<div class="pm-node-irow"><span class="pm-node-icard"><span class="st-dot {tone}"></span><span class="pm-kind mono">{k}</span><span class="pm-node-iname">{ct}</span></span><span class="pm-node-itag mono">{tag}</span></div>"#,
            ct = escape_html(&doc.frontmatter.title),
        ));
    }
    if disp_cards.len() <= 1 {
        let unsettled = unsettled_upstreams_for(ws, tg, slug);
        if td.config.status == ThreadStatus::Settled && !unsettled.is_empty() {
            iface_html.push_str(&format!(
                r#"<div class="pm-node-irow"><span class="pm-warn-txt mono" style="font-size:10px">upstream active: {}</span></div>"#,
                escape_html(&unsettled.join(", "))
            ));
        } else if disp_cards.is_empty() {
            iface_html.push_str(
                r#"<div class="pm-node-irow"><span class="subtle">no active cards yet</span></div>"#,
            );
        } else if iface.public_cards.is_empty() {
            iface_html.push_str(
                r#"<div class="pm-node-irow"><span class="subtle">terminal cards &middot; click to export</span></div>"#,
            );
        }
    } else if disp_cards.len() > 2 {
        iface_html.push_str(&format!(
            r#"<div class="pm-node-irow"><span class="subtle">+{} more</span></div>"#,
            disp_cards.len() - 2
        ));
    }

    let se = escape_html(slug);
    Some(format!(
        r#"<div class="{ncls}" data-pm-node="{se}" style="left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px" tabindex="0" role="button" aria-label="Thread {se}">
  <div class="pm-node-head">
    <span class="pm-node-id">{lock}<span class="pm-node-slug mono">{se}</span></span>
    <span class="pm-node-status mono">{status_html}</span>
  </div>
  <div class="pm-node-title">{tt}</div>
  <div class="pm-node-prog tabular"><span class="pm-node-prog-l">{prog}</span>{right_prog}</div>
  <div class="pm-node-iface">{iface_html}</div>
</div>"#,
        x = pos.x,
        y = pos.y,
        w = pos.w,
        h = pos.h,
        tt = escape_html(&td.config.title),
        prog = escape_html(&compact_node_stats(&summary)),
    ))
}

/// Full-page headerless left-to-right **Project map** (`/graph/map`).
pub fn render_project_map_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let tg = compute_thread_graph(ws);
    let frontier = crate::frontier::compute_next_frontier(ws, ws_eval, None);
    let mut fc: BTreeMap<String, usize> = BTreeMap::new();
    for item in &frontier {
        *fc.entry(item.thread.clone()).or_default() += 1;
    }

    // Determine which threads belong in the main DAG columns vs the quiet Parked tray:
    // parked threads go to the tray unless an active/settled thread actually depends on one.
    let active_depended_parked: BTreeSet<String> = tg
        .edges
        .iter()
        .filter(|e| {
            !e.imported_cards.is_empty()
                && ws
                    .threads
                    .get(&e.consumer)
                    .is_some_and(|c| c.config.status != ThreadStatus::Parked)
                && ws
                    .threads
                    .get(&e.provider)
                    .is_some_and(|p| p.config.status == ThreadStatus::Parked)
        })
        .map(|e| e.provider.clone())
        .collect();

    let mut cols: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut parked_tray: Vec<String> = Vec::new();
    for slug in &tg.topo_order {
        let Some(td) = ws.threads.get(slug) else {
            continue;
        };
        if td.config.status == ThreadStatus::Parked && !active_depended_parked.contains(slug) {
            parked_tray.push(slug.clone());
        } else {
            let layer = tg.layers.get(slug).copied().unwrap_or(0);
            cols.entry(layer).or_default().push(slug.clone());
        }
    }

    // Recompute compact column indices (0, 1, 2, ...) so parked gaps never leave empty columns.
    let ordered_cols: Vec<Vec<String>> = cols.into_values().collect();
    let mut active_n = 0usize;
    let mut settled_n = 0usize;
    let mut parked_n = 0usize;
    let mut total_blocked = 0usize;
    for slug in ws.threads.keys() {
        if let Some(s) = summarize_thread(ws, ws_eval, &tg, &fc, slug) {
            match s.status {
                ThreadStatus::Active => active_n += 1,
                ThreadStatus::Settled => settled_n += 1,
                ThreadStatus::Parked => parked_n += 1,
            }
            total_blocked += s.blocked_cards;
        }
    }

    let selected_slug = active_thread.slug.as_str();

    // Layout coordinates on the pan/zoom stage: crisp fixed 312px x 148px modules.
    const NODE_W: f64 = 312.0;
    const NODE_H: f64 = 148.0;
    const COL_GAP: f64 = 136.0;
    const ROW_GAP: f64 = 20.0;
    const PAD_X: f64 = 48.0;
    const PAD_Y: f64 = 52.0;

    let mut nodes_html = String::new();
    let mut max_col_y = PAD_Y + NODE_H;
    let mut col_idx_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut node_rects: BTreeMap<String, (f64, f64, f64, f64)> = BTreeMap::new();

    for (ci, slugs) in ordered_cols.iter().enumerate() {
        let x = PAD_X + (ci as f64) * (NODE_W + COL_GAP);
        for (ri, slug) in slugs.iter().enumerate() {
            let y = PAD_Y + (ri as f64) * (NODE_H + ROW_GAP);
            max_col_y = max_col_y.max(y + NODE_H);
            col_idx_map.insert(slug.clone(), ci);
            node_rects.insert(slug.clone(), (x, y, NODE_W, NODE_H));

            if let Some(node_html) = render_project_map_node_html(
                ws,
                ws_eval,
                &tg,
                &fc,
                slug,
                selected_slug,
                ProjectMapNodePos {
                    x,
                    y,
                    w: NODE_W,
                    h: NODE_H,
                },
            ) {
                nodes_html.push_str(&node_html);
            }
        }
    }

    let mut parked_html = String::new();
    let stage_w = (PAD_X * 2.0
        + (ordered_cols.len().max(1) as f64) * NODE_W
        + (ordered_cols.len().saturating_sub(1) as f64) * COL_GAP)
        .max(920.0);
    let mut stage_h = (max_col_y + 72.0).max(420.0);
    if !parked_tray.is_empty() {
        let tray_y = max_col_y + 34.0;
        stage_h = (tray_y + 84.0).max(stage_h);
        let mut chips = String::new();
        for slug in &parked_tray {
            let Some(td) = ws.threads.get(slug) else {
                continue;
            };
            let prog = summarize_thread(ws, ws_eval, &tg, &fc, slug)
                .map(|s| s.progress_label())
                .unwrap_or_default();
            let se = escape_html(slug);
            let sel_cls = if slug == selected_slug {
                " is-selected"
            } else {
                ""
            };
            chips.push_str(&format!(
                r#"<button type="button" class="pm-parked-chip{sel_cls}" data-pm-node="{se}"><span class="mono">{se}</span><span class="subtle">&middot;</span><span>{tt}</span><span class="subtle tabular">({prog_e})</span></button>"#,
                tt = escape_html(&td.config.title),
                prog_e = escape_html(&prog),
            ));
        }
        parked_html = format!(
            r#"<div class="pm-parked-tray" style="left:{PAD_X:.1}px;top:{tray_y:.1}px;min-width:{w:.1}px"><span class="pm-parked-lbl mono">PARKED ({n})</span>{chips}</div>"#,
            w = (stage_w - PAD_X * 2.0).max(400.0),
            n = parked_tray.len(),
        );
    }

    // Build edge JSON for crisp Bezier SVG rendering + neighbor highlighting in JS.
    let edges_json: Vec<serde_json::Value> = tg
        .edges
        .iter()
        .filter(|e| node_rects.contains_key(&e.provider) && node_rects.contains_key(&e.consumer))
        .map(|e| {
            let vkind = edge_visual_kind(ws, ws_eval, e);
            let is_back = tg
                .back_edges
                .iter()
                .any(|(p, c)| p == &e.provider && c == &e.consumer);
            serde_json::json!({
                "provider": e.provider,
                "consumer": e.consumer,
                "cardCount": e.imported_cards.len(),
                "vkind": vkind,
                "isBack": is_back,
                "pCol": col_idx_map.get(&e.provider).copied().unwrap_or(0),
                "cCol": col_idx_map.get(&e.consumer).copied().unwrap_or(0),
            })
        })
        .collect();

    let map_payload = crate::web::types::json_for_script(&serde_json::json!({
        "selected": selected_slug,
        "edges": edges_json,
        "stageW": stage_w,
        "stageH": stage_h,
        "staticExport": mode.is_static_export(),
        "readOnly": mode.is_read_only(),
        "csrf": if mode.is_read_only() { "" } else { csrf_token },
    }));

    let scope_hud = render_board_scope_hud(
        ws,
        &active_thread.slug,
        BoardZoomLevel::ProjectMap,
        None,
        mode,
    );
    let initial_drawer_body =
        render_thread_inspector_drawer(ws, ws_eval, selected_slug, mode, csrf_token);
    let blocked_part = if total_blocked > 0 {
        format!(r#" &middot; <span class="pm-st-err">{total_blocked} blocked</span>"#)
    } else {
        String::new()
    };
    let parked_part = if parked_n > 0 {
        format!(" &middot; {parked_n} parked")
    } else {
        String::new()
    };

    let title = format!("Project Map \u{00b7} {}", ws.config.name);
    let title_e = escape_html(&title);
    let body_inner = format!(
        r##"<main class="cb-shell pm-shell">
  <h1 class="sr-only">{title_e}</h1>
  <div class="cb-toolbar">
    <div class="cb-toolbar-left">
      <span class="cb-toolbar-title">Project map</span>
      <span class="small muted tabular cb-stats">&middot; {active_n} active &middot; {settled_n} settled{parked_part}{blocked_part} &middot; {fn_cnt} on frontier</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="pm-find" class="cb-find" placeholder="Jump to thread... (/)" aria-label="Jump to thread" />
    </div>
  </div>
  <div id="cb-viewport" class="cb-viewport pm-viewport">
    <div id="cb-stage" class="cb-stage pm-stage" style="width:{stage_w:.1}px;height:{stage_h:.1}px">
      <svg id="pm-svg" class="cb-svg pm-svg" width="{stage_w:.1}" height="{stage_h:.1}" viewBox="0 0 {stage_w:.1} {stage_h:.1}" aria-hidden="true"></svg>
      <div class="pm-nodes">{nodes_html}</div>
      {parked_html}
    </div>
{scope_hud}
    <div id="cb-canvas-hud" class="cb-canvas-hud" role="toolbar" aria-label="Map legend and zoom">
      <span class="pm-leg-item" title="Dependency on settled foundation thread"><span class="pm-leg-line settled"></span>Settled</span>
      <span class="pm-leg-item" title="Dependency on active (unsettled) thread"><span class="pm-leg-line active"></span>Active</span>
      <span class="pm-leg-item" title="Declared import in thread.toml (0 card deps yet)"><span class="pm-leg-line declared"></span>Imports</span>
      <div class="vsep" style="height:14px" aria-hidden="true"></div>
      <div class="cb-hud-zoom" role="group" aria-label="Zoom controls">
        <button type="button" id="pm-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="pm-zoom-fit" title="Fit map to view (0)"><span id="pm-zoom-pct" class="mono">100%</span></button>
        <button type="button" id="pm-zoom-in" title="Zoom in">+</button>
      </div>
    </div>
  </div>
  <div id="cb-preview-drawer" class="cb-preview-drawer pm-preview-drawer is-open" aria-label="Selected thread inspector">
    <div class="pm-drawer-head">
      <div class="pm-drawer-title-wrap">
        <span id="pm-drawer-chip" class="pm-status-chip"></span>
        <span id="pm-drawer-title" class="pm-drawer-title"></span>
        <span id="pm-drawer-sub" class="pm-drawer-sub mono small muted"></span>
      </div>
      <div id="pm-drawer-actions" class="pm-drawer-actions"></div>
    </div>
    <div id="cb-preview-body" class="pm-drawer-body">{initial_drawer_body}</div>
  </div>
</main>
<script type="application/json" id="pm-map-data">{map_payload}</script>
<script src="/assets/js/board-multithread.js" defer></script>"##,
        fn_cnt = frontier.len(),
    );

    page_shell(ws, active_thread, "graph", &title, chrome, &body_inner)
}
