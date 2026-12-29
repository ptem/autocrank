use super::super::shell::AccessMode;
use super::super::ui::{
    badge_class, card_kind_code, render_live_chip, render_priority_badge, render_status_chip,
};
use crate::frontier::{check_card_cookable, compute_open_upstream_previews};
use crate::graph::GraphScope;
use crate::markdown::escape_html;
use crate::merkle::{CardKey, WorkspaceEvaluation};
use crate::model::{CardKind, CardPriority, CheckKind};
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoardNodeMeta<'a> {
    kind: &'a str,
    card_kind: Option<&'static str>,
    kind_code: Option<&'static str>,
    card_key: Option<&'a str>,
    can_referee: bool,
    can_cook: bool,
    is_non_frontier: bool,
    has_formal_proof: bool,
    thread: &'a str,
    slug: &'a str,
    title: &'a str,
    state: &'a str,
    tone: &'static str,
    status_tone: &'a str,
    quiet_code: &'a str,
    header_code: &'a str,
    human_verified: bool,
    foot_left: &'a str,
    foot_right: &'a str,
    source_id: &'a Option<String>,
    excerpt_slug: &'a Option<String>,
    source_citation: &'a Option<String>,
    source_pages: &'a Option<String>,
    source_blob: &'a Option<String>,
    cite_count: usize,
    href: &'a str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    hash: &'a str,
    locked: bool,
    lock_broken: bool,
    check_modified: bool,
    unchanged_ref_blocked: bool,
    is_suspect: bool,
    is_external: bool,
    needs_proof_work: bool,
    is_todo: bool,
    is_clean: bool,
    is_signoff: bool,
    frontier_rank: Option<usize>,
    frontier_action: &'a Option<String>,
    raw_priority: &'static str,
    effective_priority: &'static str,
    signoff_rank: Option<usize>,
    direct_signoff: usize,
    inherited_signoff: usize,
    blockers: &'a [String],
    dependent_cards: usize,
    referee_report_count: usize,
}

pub(super) struct BoardNodesRender<'a> {
    pub(super) nodes_html: String,
    pub(super) meta_map: BTreeMap<String, serde_json::Value>,
    pub(super) frontier_claims: Vec<(&'a crate::graph::GraphNode, bool)>,
    pub(super) non_frontier_claims: Vec<(&'a crate::graph::GraphNode, Vec<String>, usize, bool)>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal board node HTML and metadata serializer"
)]
pub(super) fn render_board_nodes_and_meta<'a>(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    layout: &'a crate::graph::DagLayout,
    shift: (f64, f64),
    is_workspace: bool,
    mode: AccessMode,
    active_refs: Option<&BTreeMap<String, String>>,
    active_details: Option<&BTreeMap<String, crate::web::types::ActiveJobInfo>>,
    show_full_slugs: bool,
    collect_open_lists: bool,
    cached_open_upstream: Option<&BTreeMap<CardKey, (Vec<String>, usize)>>,
) -> BoardNodesRender<'a> {
    let (shift_x, shift_y) = shift;
    let mut nodes_html = String::new();
    let mut meta_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut frontier_claims: Vec<(&crate::graph::GraphNode, bool)> = Vec::new();
    let mut non_frontier_claims: Vec<(&crate::graph::GraphNode, Vec<String>, usize, bool)> =
        Vec::new();
    let owned_open_up;
    let open_up_previews: &BTreeMap<CardKey, (Vec<String>, usize)> = if mode.is_read_only() {
        owned_open_up = BTreeMap::new();
        &owned_open_up
    } else if let Some(cached) = cached_open_upstream {
        cached
    } else {
        owned_open_up =
            compute_open_upstream_previews(ws, ws_eval, if collect_open_lists { 3 } else { 0 });
        &owned_open_up
    };

    for n in &layout.nodes {
        let dep_cards = layout.dependent_cards.get(&n.id).copied().unwrap_or(0);
        let card_key = format!("{}/{}", n.thread, n.slug);
        let can_referee = n.node_kind == "card" && n.card_kind == Some(CardKind::Claim);
        let in_cook_scope = is_workspace || !n.is_external;
        let can_cook = !mode.is_read_only()
            && n.node_kind == "card"
            && in_cook_scope
            && check_card_cookable(ws, ws_eval, &n.thread, &n.slug).is_ok();
        let open_entry = if can_cook {
            open_up_previews.get(&CardKey::new(&n.thread, &n.slug))
        } else {
            None
        };
        let is_non_frontier = can_cook && open_entry.is_some();
        let has_formal_proof = n.node_kind == "card"
            && ws.card(&n.thread, &n.slug).is_some_and(|d| {
                d.frontmatter
                    .checks
                    .iter()
                    .any(|c| c.kind == CheckKind::FormalProof)
            });
        if can_cook {
            if let Some((preview, total)) = open_entry {
                non_frontier_claims.push((n, preview.clone(), *total, has_formal_proof));
            } else {
                frontier_claims.push((n, has_formal_proof));
            }
        }
        let nx = n.x + shift_x;
        let ny = n.y + shift_y;
        let node_href = if n.node_kind == "source"
            && !mode.is_static_export()
            && !active_thread.slug.is_empty()
            && n.href.starts_with("/library")
        {
            format!(
                "{}?t={}",
                n.href,
                crate::web::types::percent_encode_query(&active_thread.slug)
            )
        } else if n.node_kind == "ext_stub" && mode.is_static_export() {
            format!("../../../t/{}/graph/index.html", n.thread)
        } else {
            n.href.clone()
        };
        let referee_report_count = if n.node_kind == "card" {
            ws.threads
                .get(&n.thread)
                .and_then(|td| td.evidence.get(&n.slug))
                .map(|ev| super::super::referee_report::count_card_referee_reports(Some(ev)))
                .unwrap_or(0)
        } else {
            0
        };
        let meta = BoardNodeMeta {
            kind: &n.node_kind,
            card_kind: n.card_kind.map(|k| k.label()),
            kind_code: n.card_kind.map(card_kind_code),
            card_key: if n.node_kind == "card" {
                Some(card_key.as_str())
            } else {
                None
            },
            can_referee,
            can_cook,
            is_non_frontier,
            has_formal_proof,
            thread: &n.thread,
            slug: &n.slug,
            title: &n.title,
            state: &n.state_label,
            tone: badge_class(n.tone),
            status_tone: &n.status_tone,
            quiet_code: &n.quiet_code,
            header_code: &n.header_code,
            human_verified: n.human_verified,
            foot_left: &n.foot_left,
            foot_right: &n.foot_right,
            source_id: &n.source_id,
            excerpt_slug: &n.excerpt_slug,
            source_citation: &n.source_citation,
            source_pages: &n.source_pages,
            source_blob: &n.source_blob,
            cite_count: n.cite_count,
            href: &node_href,
            x: nx,
            y: ny,
            w: n.w,
            h: n.h,
            hash: &n.short_hash,
            locked: n.statement_locked,
            lock_broken: n.statement_lock_broken,
            check_modified: n.check_modified_since_referee,
            unchanged_ref_blocked: n.has_unchanged_ref_block,
            is_suspect: n.is_suspect,
            is_external: n.is_external,
            needs_proof_work: n.needs_proof_work,
            is_todo: n.is_todo,
            is_clean: n.is_clean,
            is_signoff: n.is_signoff,
            frontier_rank: n.frontier_rank,
            frontier_action: &n.frontier_action,
            raw_priority: n.raw_priority.label(),
            effective_priority: n.effective_priority.label(),
            signoff_rank: n.signoff_rank,
            direct_signoff: n.direct_signoff_count,
            inherited_signoff: n.inherited_signoff_count,
            blockers: &n.blockers,
            dependent_cards: dep_cards,
            referee_report_count,
        };
        meta_map.insert(
            n.id.clone(),
            serde_json::to_value(&meta).unwrap_or(serde_json::Value::Null),
        );

        let id_esc = escape_html(&n.id);
        let href_esc = escape_html(&node_href);
        let title_esc = escape_html(&n.title);

        if n.node_kind == "source" {
            let is_spool = n.source_blob.as_deref() == Some("spool");
            let kind_lbl = if is_spool { "SPOOL" } else { "SRC" };
            let sus_cls = if n.is_suspect { " is-suspect" } else { "" };
            let st_tone = n.status_tone.as_str();
            let pages_html = n
                .source_pages
                .as_deref()
                .filter(|p| p.trim() != n.title.trim())
                .map(|p| format!(r#"<span class="mono slot-sub">{}</span>"#, escape_html(p)))
                .unwrap_or_default();
            let chip_html = render_status_chip(st_tone, &n.quiet_code, false);
            let fl_cls = if n.foot_left_err { "t-err" } else { "t-sub" };
            let sid_attr = n.source_id.as_deref().map(escape_html).unwrap_or_default();
            nodes_html.push_str(&format!(
                r#"<div class="cb-node cb-source st-{st_tone}{sus_cls}" role="group" data-id="{id_esc}" data-role="source" data-source-id="{sid_attr}" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-src">{kind_lbl}</span>{pages_html}</span>
    <span class="slot-top-right"><span class="slot-status-wrap">{chip_html}</span><a class="cb-open-link" href="{href_esc}" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a></span>
  </div>
  <button type="button" class="cb-card-title slot-title-1" aria-pressed="false">{title_esc}</button>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}">{fl}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr}</span>
  </div>
</div>"#,
                w = n.w,
                h = n.h,
                fl = escape_html(&n.foot_left),
                fr = escape_html(&n.foot_right),
                fr_tone = escape_html(&n.foot_right_tone),
            ));
        } else {
            nodes_html.push_str(&render_card_node_html(
                n,
                &card_key,
                &id_esc,
                &href_esc,
                &title_esc,
                nx,
                ny,
                mode,
                active_refs,
                active_details,
                show_full_slugs,
            ));
        }
    }

    BoardNodesRender {
        nodes_html,
        meta_map,
        frontier_claims,
        non_frontier_claims,
    }
}

fn status_code_tooltip(code: &str, state_label: &str) -> &'static str {
    match code {
        "SUSP" => "Cited source flagged as suspect (frontier paused)",
        "SRC?" => "Cited source needs human verification or has a caveat",
        "DEPS" => "Waiting on open or stale upstream prerequisites",
        "LOCK!" => "Statement lock mismatch (statement edited while locked)",
        "GAP" => "Blind referee found a proof gap",
        "FAIL" => "Bound check failed or falsified",
        "STALE" => "Card or check changed since last verification",
        "ABST" => "Referee abstained",
        "CYCLE" => "Dependency cycle detected",
        "LINK" => "Broken dependency or source reference",
        "ERR" => "Corrupt or unreadable evidence receipt",
        "ERRATUM" => "Cited source has an erratum recorded",
        _ if !state_label.is_empty() => "",
        _ => "",
    }
}

fn footer_right_tooltip(n: &crate::graph::GraphNode) -> String {
    if !n.blockers.is_empty() {
        let ct = n.blockers.len();
        format!(
            "{ct} open {} on this card",
            if ct == 1 { "blocker" } else { "blockers" }
        )
    } else if n.direct_signoff_count > 0 {
        let ct = n.direct_signoff_count;
        format!(
            "{ct} cited {} awaiting human sign-off",
            if ct == 1 { "source" } else { "sources" }
        )
    } else if n.inherited_signoff_count > 0 {
        let ct = n.inherited_signoff_count;
        format!(
            "{ct} upstream sign-off {} inherited from prerequisites",
            if ct == 1 { "item" } else { "items" }
        )
    } else if n.foot_right.contains("caveat") {
        "Cited source caveat recorded on this card".to_string()
    } else if n.foot_right.contains("upstream") {
        "Caveat inherited from upstream prerequisites".to_string()
    } else {
        n.foot_right.clone()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal single-card board node HTML renderer"
)]
fn render_card_node_html(
    n: &crate::graph::GraphNode,
    card_key: &str,
    id_esc: &str,
    href_esc: &str,
    title_esc: &str,
    nx: f64,
    ny: f64,
    mode: AccessMode,
    active_refs: Option<&BTreeMap<String, String>>,
    active_details: Option<&BTreeMap<String, crate::web::types::ActiveJobInfo>>,
    show_full_slugs: bool,
) -> String {
    let is_ref_running = active_refs.is_some_and(|m| m.contains_key(card_key));
    let live_det = active_details.and_then(|m| m.get(card_key));
    let st_tone = n.status_tone.as_str();
    let active_tone = if is_ref_running { "live" } else { st_tone };
    let mut ncls = format!("cb-node cb-card st-{active_tone}");
    if n.is_external {
        ncls.push_str(" is-external");
    }
    if n.frontier_rank.is_some() {
        ncls.push_str(" is-frontier");
    }
    if n.signoff_rank.is_some() {
        ncls.push_str(" is-signoff");
    }
    if n.statement_lock_broken {
        ncls.push_str(" is-lock-broken");
    }
    if is_ref_running {
        ncls.push_str(" is-ref-running");
    }
    let card_key_esc = escape_html(card_key);
    let kind_lbl = if n.node_kind == "ext_stub" {
        "THREAD"
    } else {
        n.card_kind.map(card_kind_code).unwrap_or("CLAIM")
    };
    let thread_prefix = if n.is_external {
        format!(
            r#"<span class="mono slot-sub truncate" style="flex:0 1 auto;min-width:0">{}/</span>"#,
            escape_html(&n.thread)
        )
    } else {
        String::new()
    };
    let frontier_pill = n
        .frontier_rank
        .map(|r| {
            format!(
                r#"<span class="c-rank" title="Frontier priority #{r} (ready to prove next)">#{r}</span>"#
            )
        })
        .unwrap_or_default();
    let prio_pill = if n.card_kind == Some(CardKind::Claim) {
        let eff_display = if n.raw_priority == CardPriority::High
            || (n.effective_priority == CardPriority::High && n.needs_proof_work)
        {
            CardPriority::High
        } else if n.effective_priority == CardPriority::Low {
            CardPriority::Low
        } else {
            CardPriority::Normal
        };
        render_priority_badge(n.raw_priority, eff_display, "Low frontier priority")
    } else {
        String::new()
    };
    let lock_icon = if n.statement_lock_broken {
        r#"<span class="c-lock is-err" title="Statement lock broken">&#x1F513;</span>"#
    } else if n.statement_locked {
        r#"<span class="c-lock" title="Statement locked">&#x1F512;</span>"#
    } else if n.is_external && n.thread_settled {
        r#"<span class="c-lock" title="Settled foundation thread">&#x1F512;</span>"#
    } else {
        ""
    };
    let static_chip_html = render_status_chip(st_tone, &n.quiet_code, n.human_verified);
    let (chip_html, static_chip_attr) = if is_ref_running {
        let stage = live_det.map_or("REF", |d| d.stage_code.as_str());
        (
            render_live_chip(stage),
            format!(r#" data-static-chip="{}""#, escape_html(&static_chip_html)),
        )
    } else {
        (static_chip_html, String::new())
    };
    let (fl_text, fl_title, fl_cls, fr_text, fr_tone) = if is_ref_running {
        let raw_m = live_det.map_or("referee", |d| d.model_raw.as_str());
        let lbl = crate::settings::format_model_label(raw_m, show_full_slugs);
        (lbl, raw_m.to_string(), "t-sub", "0s".to_string(), "t-live")
    } else {
        (
            n.foot_left.clone(),
            n.foot_left.clone(),
            if n.foot_left_err { "t-err" } else { "t-sub" },
            n.foot_right.clone(),
            n.foot_right_tone.as_str(),
        )
    };
    let open_modal_attr = if mode.is_static_export() || n.node_kind != "card" {
        String::new()
    } else {
        format!(r#" data-card-modal="{card_key_esc}""#)
    };
    let status_tip = {
        let mapped = status_code_tooltip(&n.quiet_code, &n.state_label);
        if mapped.is_empty() {
            n.state_label.as_str()
        } else {
            mapped
        }
    };
    let status_tip_attr = if status_tip.is_empty() {
        String::new()
    } else {
        format!(r#" title="{}""#, escape_html(status_tip))
    };
    let fr_title = if is_ref_running {
        "Elapsed referee time".to_string()
    } else {
        footer_right_tooltip(n)
    };
    let fr_title_attr = if fr_title.is_empty() {
        String::new()
    } else {
        format!(r#" title="{}""#, escape_html(&fr_title))
    };
    format!(
        r#"<div class="{ncls}" role="group" data-id="{id_esc}" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}"{static_chip_attr} data-foot-left="{s_fl}" data-foot-left-err="{s_fl_err}" data-foot-right="{s_fr}" data-foot-right-tone="{s_fr_tone}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left">{thread_prefix}<span class="c-kind">{kind_lbl}</span>{frontier_pill}{prio_pill}{lock_icon}</span>
    <span class="slot-top-right"><span class="slot-status-wrap"{status_tip_attr}>{chip_html}</span><a class="cb-open-link" href="{href_esc}"{open_modal_attr} draggable="false" title="Open card" aria-label="Open card">&#8599;</a></span>
  </div>
  <button type="button" class="cb-card-title slot-title-2" aria-pressed="false">{title_esc}</button>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}" title="{fl_title_esc}">{fl_esc}</span>
    <span class="slot-foot-right mono {fr_tone}"{fr_title_attr}>{fr_esc}</span>
  </div>
</div>"#,
        w = n.w,
        h = n.h,
        s_fl = escape_html(&n.foot_left),
        s_fl_err = if n.foot_left_err { "1" } else { "0" },
        s_fr = escape_html(&n.foot_right),
        s_fr_tone = escape_html(&n.foot_right_tone),
        fl_title_esc = escape_html(&fl_title),
        fl_esc = escape_html(&fl_text),
        fr_esc = escape_html(&fr_text),
    )
}

pub(super) fn collect_board_archived_cards(
    ws: &Workspace,
    scope: GraphScope<'_>,
    ws_opts: &crate::graph::WorkspaceViewOpts,
    mode: AccessMode,
) -> Vec<serde_json::Value> {
    let is_workspace = matches!(scope, GraphScope::Workspace);
    let threads: Vec<(&str, &ThreadData)> = match scope {
        GraphScope::Workspace => {
            let tg = crate::workspace_ops::compute_thread_graph(ws);
            ws_opts
                .visible_threads(ws, &tg)
                .into_iter()
                .filter_map(|slug| {
                    ws.threads
                        .get_key_value(&slug)
                        .map(|(k, v)| (k.as_str(), v))
                })
                .collect()
        }
        GraphScope::Thread(slug) => ws
            .threads
            .get(slug)
            .map(|td| vec![(slug, td)])
            .unwrap_or_default(),
    };
    let mut out = Vec::new();
    for (t_slug, td) in threads {
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active {
                continue;
            }
            let href = if mode.is_static_export() {
                if is_workspace {
                    format!("../t/{t_slug}/c/{c_id}/index.html")
                } else {
                    format!("../../../t/{t_slug}/c/{c_id}/index.html")
                }
            } else {
                format!("/t/{t_slug}/c/{c_id}")
            };
            out.push(serde_json::json!({
                "id": format!("archived:{t_slug}/{c_id}"),
                "thread": t_slug,
                "slug": c_id,
                "title": doc.frontmatter.title,
                "cardKind": doc.frontmatter.kind.label(),
                "kindCode": card_kind_code(doc.frontmatter.kind),
                "lifecycle": doc.frontmatter.lifecycle.to_string(),
                "href": href,
            }));
        }
    }
    out
}

pub(super) fn collect_board_dead_ends(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    mode: AccessMode,
    meta_map: &mut BTreeMap<String, serde_json::Value>,
) -> Vec<serde_json::Value> {
    let is_workspace = matches!(scope, GraphScope::Workspace);
    let mut dead_ends_json: Vec<serde_json::Value> = Vec::new();
    let dead_thread_iter: Vec<(&String, &ThreadData)> = match scope {
        GraphScope::Workspace => ws.threads.iter().collect(),
        GraphScope::Thread(slug) => ws.threads.get_key_value(slug).into_iter().collect(),
    };
    for (dt_slug, dtd) in dead_thread_iter {
        for (dc_id, ddoc) in &dtd.claims {
            if ddoc.frontmatter.kind != CardKind::DeadEnd
                || ddoc.frontmatter.lifecycle != crate::model::Lifecycle::Active
            {
                continue;
            }
            let dead_id = format!("dead:{dt_slug}/{dc_id}");
            let st_opt = ws_eval.card(dt_slug, dc_id);
            let glyph_code = st_opt
                .map(|s| crate::graph::card_status_glyph(s).quiet_code)
                .unwrap_or("");
            let has_cx = st_opt.is_some_and(|s| s.has_cx_witness);
            let state_lbl = st_opt.map(|s| s.label.as_str()).unwrap_or("Dead end");
            let short_hash = st_opt.map(|s| s.short_hash.as_str()).unwrap_or("");
            let href = if mode.is_static_export() {
                if is_workspace {
                    format!("../t/{dt_slug}/c/{dc_id}/index.html")
                } else {
                    format!("../../../t/{dt_slug}/c/{dc_id}/index.html")
                }
            } else {
                format!("/t/{dt_slug}/c/{dc_id}")
            };
            let target_ids: Vec<String> = ddoc
                .frontmatter
                .targets
                .iter()
                .map(|raw| {
                    let (tt, tc) = crate::merkle::parse_card_ref(dt_slug, raw);
                    format!("card:{tt}/{tc}")
                })
                .filter(|nid| meta_map.contains_key(nid))
                .collect();
            let dep_ids: Vec<String> = ddoc
                .frontmatter
                .deps
                .iter()
                .map(|raw| {
                    let (dep_t, dep_c) = crate::merkle::parse_card_ref(dt_slug, raw);
                    format!("card:{dep_t}/{dep_c}")
                })
                .filter(|nid| meta_map.contains_key(nid))
                .collect();
            let revisit = ddoc
                .frontmatter
                .revisit_when
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            meta_map.insert(
                dead_id.clone(),
                serde_json::json!({
                    "kind": "dead_end",
                    "cardKind": "dead_end",
                    "cardKey": format!("{dt_slug}/{dc_id}"),
                    "canReferee": false,
                    "canCook": false,
                    "isNonFrontier": false,
                    "hasFormalProof": false,
                    "thread": dt_slug,
                    "slug": dc_id,
                    "title": ddoc.frontmatter.title,
                    "state": state_lbl,
                    "tone": "muted",
                    "statusTone": "mute",
                    "quietCode": glyph_code,
                    "headerCode": "DEAD",
                    "humanVerified": false,
                    "footLeft": "",
                    "footRight": "",
                    "href": href,
                    "hash": short_hash,
                    "locked": false,
                    "lockBroken": false,
                    "checkModified": false,
                    "unchangedRefBlocked": false,
                    "isSuspect": false,
                    "needsProofWork": false,
                    "directSignoff": 0,
                    "inheritedSignoff": 0,
                    "blockers": [],
                    "prereqs": dep_ids,
                    "dependents": target_ids,
                    "dependentCards": 0,
                    "revisitWhen": revisit,
                    "hasCx": has_cx,
                }),
            );
            dead_ends_json.push(serde_json::json!({
                "id": dead_id,
                "thread": dt_slug,
                "slug": dc_id,
                "title": ddoc.frontmatter.title,
                "hasCx": has_cx,
                "revisitWhen": revisit,
                "targets": target_ids,
                "deps": dep_ids,
                "href": href,
            }));
        }
    }
    dead_ends_json
}
