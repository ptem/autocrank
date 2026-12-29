use super::{
    CARD_H, CARD_W, COL_STEP, LANE_GAP, LANE_PAD_BOT, LANE_PAD_TOP, LANE_PAD_X, ROW_STEP,
    ThreadLane, barycenter_order, kind_sort_rank,
};
use crate::merkle::{CardKey, WorkspaceEvaluation};
use crate::model::{ClaimDoc, ThreadStatus};
use crate::workspace::Workspace;
use crate::workspace_ops::ThreadGraph;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Active-card threshold above which `/graph` defaults to collapsed thread-summary lanes
/// (click any thread lane to expand, or click "Expand all" / `?expand=all`).
pub const WORKSPACE_AUTO_COLLAPSE_THRESHOLD: usize = 250;

/// Optional view controls for the multi-thread `Active threads` board (`/graph`) and single-thread
/// board (`/t/<slug>/graph`): subset filtering (`all`, `active`, or `upstream:<thread>`),
/// per-thread collapse/expand state, explicit `expand_all`, and `expand_external` override.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct WorkspaceViewOpts {
    pub filter_spec: Option<String>,
    pub expand_threads: BTreeSet<String>,
    pub collapse_threads: BTreeSet<String>,
    pub expand_all: bool,
    pub expand_external: bool,
}

impl WorkspaceViewOpts {
    /// Resolve which threads are visible under `filter_spec` (in topological order, parked last).
    pub fn visible_threads(&self, ws: &Workspace, tg: &ThreadGraph) -> Vec<String> {
        let allowed: Option<BTreeSet<String>> = match self.filter_spec.as_deref() {
            None | Some("") | Some("all") => None,
            Some("active") => Some(
                ws.threads
                    .iter()
                    .filter(|(_, td)| td.config.status != ThreadStatus::Parked)
                    .map(|(k, _)| k.clone())
                    .collect(),
            ),
            Some(spec) => {
                if let Some(target) = spec.strip_prefix("upstream:")
                    && ws.threads.contains_key(target)
                {
                    let mut set = BTreeSet::new();
                    let mut queue = VecDeque::new();
                    set.insert(target.to_string());
                    queue.push_back(target.to_string());
                    while let Some(cur) = queue.pop_front() {
                        for edge in tg.upstream_of(&cur) {
                            if set.insert(edge.provider.clone()) {
                                queue.push_back(edge.provider.clone());
                            }
                        }
                    }
                    Some(set)
                } else {
                    None
                }
            }
        };

        let mut non_parked = Vec::new();
        let mut parked = Vec::new();
        for slug in &tg.topo_order {
            if allowed.as_ref().is_some_and(|a| !a.contains(slug)) {
                continue;
            }
            if ws
                .threads
                .get(slug)
                .is_some_and(|td| td.config.status == ThreadStatus::Parked)
            {
                parked.push(slug.clone());
            } else {
                non_parked.push(slug.clone());
            }
        }
        non_parked.extend(parked);
        non_parked
    }

    pub fn auto_summary_active(&self, ws: &Workspace, tg: &ThreadGraph) -> bool {
        if self.expand_all {
            return false;
        }
        let total_active: usize = self
            .visible_threads(ws, tg)
            .iter()
            .filter_map(|slug| ws.threads.get(slug))
            .filter(|td| td.config.status == ThreadStatus::Active)
            .map(|td| {
                td.claims
                    .values()
                    .filter(|d| d.is_active_work_card())
                    .count()
            })
            .sum();
        total_active > WORKSPACE_AUTO_COLLAPSE_THRESHOLD
    }

    pub fn is_thread_collapsed_in(
        &self,
        slug: &str,
        status: ThreadStatus,
        auto_summary: bool,
    ) -> bool {
        if self.expand_all {
            return self.collapse_threads.contains(slug);
        }
        if self.expand_threads.contains(slug) {
            false
        } else if self.collapse_threads.contains(slug) || auto_summary {
            true
        } else {
            status != ThreadStatus::Active
        }
    }
}

pub(super) fn collect_workspace_scope_cards(
    ws: &Workspace,
    tg: &ThreadGraph,
    ws_opts: &WorkspaceViewOpts,
    primary_cards: &mut BTreeSet<CardKey>,
) {
    let auto_summary = ws_opts.auto_summary_active(ws, tg);
    for t_slug in ws_opts.visible_threads(ws, tg) {
        let Some(td) = ws.threads.get(&t_slug) else {
            continue;
        };
        let collapsed = ws_opts.is_thread_collapsed_in(&t_slug, td.config.status, auto_summary);
        if collapsed {
            if td.config.status == ThreadStatus::Settled
                && let Some(iface) = tg.interfaces.get(&t_slug)
            {
                for cid in iface.collapsed_display_cards() {
                    if td
                        .claims
                        .get(cid)
                        .is_some_and(ClaimDoc::is_active_work_card)
                    {
                        primary_cards.insert(CardKey::new(&t_slug, cid));
                    }
                }
            }
            continue;
        }
        for (cid, doc) in &td.claims {
            if doc.is_active_work_card() {
                primary_cards.insert(CardKey::new(&t_slug, cid));
            }
        }
    }
}

pub(super) struct WorkspaceLaneLayoutCtx<'a> {
    pub ws: &'a Workspace,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub tg: &'a ThreadGraph,
    pub ws_opts: &'a WorkspaceViewOpts,
    pub all_cards: &'a BTreeSet<CardKey>,
    pub layer_of: &'a BTreeMap<CardKey, i32>,
    pub preds: &'a BTreeMap<CardKey, BTreeSet<CardKey>>,
    pub succs: &'a BTreeMap<CardKey, BTreeSet<CardKey>>,
    pub back_edges: &'a BTreeSet<(CardKey, CardKey)>,
    pub max_layer: i32,
}

pub(super) fn layout_workspace_lanes(
    ctx: &WorkspaceLaneLayoutCtx<'_>,
    pos_of: &mut BTreeMap<CardKey, (f64, f64)>,
    lanes: &mut Vec<ThreadLane>,
) {
    let mut lane_y = 0.0f64;
    let visible_threads = ctx.ws_opts.visible_threads(ctx.ws, ctx.tg);
    let auto_summary = ctx.ws_opts.auto_summary_active(ctx.ws, ctx.tg);
    let mut max_cols = (ctx.max_layer + 1).max(1) as usize;
    for t_slug in &visible_threads {
        if let Some(td) = ctx.ws.threads.get(t_slug)
            && td.config.status == ThreadStatus::Settled
            && ctx
                .ws_opts
                .is_thread_collapsed_in(t_slug, td.config.status, auto_summary)
        {
            let n = ctx.all_cards.iter().filter(|k| &k.thread == t_slug).count();
            max_cols = max_cols.max(n);
        }
    }
    let lane_w =
        (((max_cols.max(1) as f64) - 1.0) * COL_STEP + CARD_W + LANE_PAD_X * 2.0).max(920.0);
    let empty_frontier: BTreeMap<String, usize> = BTreeMap::new();

    for t_slug in visible_threads {
        let Some(td) = ctx.ws.threads.get(&t_slug) else {
            continue;
        };
        let collapsed = ctx
            .ws_opts
            .is_thread_collapsed_in(&t_slug, td.config.status, auto_summary);
        let default_collapsed = if ctx.ws_opts.expand_all {
            false
        } else {
            auto_summary || td.config.status != ThreadStatus::Active
        };
        let total_cards = td
            .claims
            .values()
            .filter(|d| d.is_active_work_card())
            .count();
        let t_cards: Vec<CardKey> = ctx
            .all_cards
            .iter()
            .filter(|k| k.thread == t_slug)
            .cloned()
            .collect();
        if total_cards == 0 && td.config.status != ThreadStatus::Parked {
            continue;
        }

        let progress_label = crate::workspace_ops::summarize_thread(
            ctx.ws,
            ctx.ws_eval,
            ctx.tg,
            &empty_frontier,
            &t_slug,
        )
        .map(|s| s.progress_label())
        .unwrap_or_else(|| format!("{total_cards} cards"));
        let unsettled_upstreams: Vec<String> = if td.config.status == ThreadStatus::Settled {
            ctx.tg
                .upstream_of(&t_slug)
                .into_iter()
                .filter(|e| {
                    !e.imported_cards.is_empty()
                        && ctx
                            .ws
                            .threads
                            .get(&e.provider)
                            .is_some_and(|p| p.config.status != ThreadStatus::Settled)
                })
                .map(|e| e.provider.clone())
                .collect()
        } else {
            Vec::new()
        };

        let lane_h = if collapsed && t_cards.is_empty() {
            38.0
        } else if collapsed && td.config.status == ThreadStatus::Settled {
            let mut sorted_cards = t_cards.clone();
            sorted_cards.sort();
            for (idx, k) in sorted_cards.iter().enumerate() {
                let x = (idx as f64) * COL_STEP;
                let y = lane_y + LANE_PAD_TOP;
                pos_of.insert(k.clone(), (x, y));
            }
            LANE_PAD_TOP + CARD_H + LANE_PAD_BOT
        } else {
            let mut cols: BTreeMap<i32, Vec<CardKey>> = BTreeMap::new();
            for k in &t_cards {
                cols.entry(ctx.layer_of[k]).or_default().push(k.clone());
            }
            for vec in cols.values_mut() {
                vec.sort_by(|a, b| {
                    let ka = td
                        .claims
                        .get(&a.card)
                        .map_or(1, |d| kind_sort_rank(d.frontmatter.kind));
                    let kb = td
                        .claims
                        .get(&b.card)
                        .map_or(1, |d| kind_sort_rank(d.frontmatter.kind));
                    ka.cmp(&kb).then_with(|| a.card.cmp(&b.card))
                });
            }
            barycenter_order(&mut cols, ctx.preds, ctx.succs, ctx.back_edges, 3);
            let max_rows = cols.values().map(|v| v.len()).max().unwrap_or(1);
            let inner_h = (max_rows as f64 - 1.0) * ROW_STEP + CARD_H;
            for (l, keys) in &cols {
                let col_h = (keys.len() as f64 - 1.0) * ROW_STEP + CARD_H;
                let y_offset = lane_y + LANE_PAD_TOP + (inner_h - col_h) * 0.5;
                let x = (*l as f64) * COL_STEP;
                for (row_idx, k) in keys.iter().enumerate() {
                    let y = y_offset + (row_idx as f64) * ROW_STEP;
                    pos_of.insert(k.clone(), (x, y));
                }
            }
            LANE_PAD_TOP + inner_h + LANE_PAD_BOT
        };

        lanes.push(ThreadLane {
            slug: t_slug.clone(),
            title: td.config.title.clone(),
            mode: td.config.mode.to_string(),
            status: td.config.status,
            collapsed,
            default_collapsed,
            total_cards,
            progress_label,
            unsettled_upstreams,
            card_count: t_cards.len(),
            x: -LANE_PAD_X,
            y: lane_y,
            w: lane_w,
            h: lane_h,
        });
        lane_y += lane_h + LANE_GAP;
    }
}
