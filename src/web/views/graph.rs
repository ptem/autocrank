use super::shell::{
    AccessMode, badge_class, card_kind_code, page_shell, render_live_chip, render_status_chip,
};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::graph::{GraphScope, build_dag_layout};
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::{WorkspaceEvaluation, compute_signoff_queue};
use crate::model::{CardKind, TaintCategory};
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};

/// Scope for the Board human sign-off excerpt review modal.
pub enum SignoffModalScope<'a> {
    Card { thread: &'a str, card: &'a str },
    Thread(&'a str),
    Workspace,
}

fn render_excerpt_signoff_row(
    ws: &Workspace,
    thread_slug: &str,
    ex_ref: &str,
    via_origin: Option<&str>,
    mode: AccessMode,
) -> String {
    let (sid, ex_opt) = parse_source_ref(ex_ref);
    let via_html = via_origin
        .map(|o| {
            format!(
                r#"<span class="cb-modal-via">via <code>{}</code></span>"#,
                escape_html(o)
            )
        })
        .unwrap_or_default();

    if let Some(ex) = ex_opt
        && let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex))
    {
        let is_verified = ws.library.is_excerpt_verified(sid, ex);
        let is_stale_rec = ws.library.is_excerpt_receipt_stale(sid, ex);
        let bcls = if is_verified { "success" } else { "warning" };
        let status_lbl = if is_stale_rec {
            "modified"
        } else if is_verified {
            "verified"
        } else {
            ex_doc.frontmatter.status.label()
        };
        let pages = ex_doc
            .frontmatter
            .pages
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(|p| format!(" &middot; p. {}", escape_html(p)))
            .unwrap_or_default();
        let src_cit = ws
            .library
            .index
            .sources
            .get(sid)
            .map(|s| s.citation.as_str())
            .unwrap_or(sid);
        let body_html = render_markdown_in_workspace(&ex_doc.body, ws, thread_slug);
        let verify_btn = if !mode.is_read_only() && !is_verified {
            format!(
                r#"<button type="button" class="primary cb-modal-verify-btn" data-cb-verify-url="/library/{s}/e/{e}/verify">Mark verified</button>"#,
                s = escape_html(sid),
                e = escape_html(ex),
            )
        } else {
            String::new()
        };
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge {bcls} cb-modal-status">{status_lbl}</span>
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn btn-nav" href="/library/{s}/e/{e}" target="_blank" rel="noopener">Open PDF verifier &#8599;</a>
      {verify_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{ex_ref_esc}</code>{pages} &middot; {cit}</div>
  <details class="cb-modal-preview">
    <summary class="small muted">Preview excerpt text</summary>
    <div class="prose cb-modal-excerpt-body">{body_html}</div>
  </details>
</div>"#,
            s = escape_html(sid),
            e = escape_html(ex),
            title = escape_html(&ex_doc.frontmatter.title),
            ex_ref_esc = escape_html(ex_ref),
            cit = escape_html(src_cit),
        )
    } else if let Some(ls) = ws.library.index.sources.get(sid) {
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning cb-modal-status">{prov}</span>
      <span class="cb-modal-row-title">{cit}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="/library/{s}" target="_blank" rel="noopener">Open source &#8599;</a>
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{s}</code> &middot; Pin and verify a <code>#excerpt</code> from this source to clear source taint.</div>
</div>"#,
            prov = escape_html(ls.provenance.label()),
            cit = escape_html(&ls.citation),
            s = escape_html(sid),
        )
    } else {
        format!(
            r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge warning cb-modal-status">source</span>
      <span class="cb-modal-row-title"><code>{ex_ref_esc}</code></span>
      {via_html}
    </div>
  </div>
</div>"#,
            ex_ref_esc = escape_html(ex_ref),
        )
    }
}

fn render_suspect_source_row(
    ws: &Workspace,
    thread_slug: &str,
    sid: &str,
    ex: &str,
    via_origin: Option<&str>,
    mode: AccessMode,
) -> String {
    let ex_doc = ws.library.excerpts.get(sid).and_then(|m| m.get(ex));
    let title = ex_doc.map(|d| d.frontmatter.title.as_str()).unwrap_or(ex);
    let pages = ex_doc
        .and_then(|d| d.frontmatter.pages.as_deref())
        .filter(|p| !p.trim().is_empty())
        .map(|p| format!(" &middot; p. {}", escape_html(p)))
        .unwrap_or_default();
    let src_cit = ws
        .library
        .index
        .sources
        .get(sid)
        .map(|s| s.citation.as_str())
        .unwrap_or(sid);
    let via_html = via_origin
        .map(|o| {
            format!(
                r#"<span class="cb-modal-via">via <code>{}</code></span>"#,
                escape_html(o)
            )
        })
        .unwrap_or_default();
    let clear_btn = if !mode.is_read_only() {
        format!(
            r#"<button type="button" class="cb-modal-verify-btn" data-cb-clear-suspect-url="/library/{s}/e/{e}/suspect">Clear suspect</button>"#,
            s = escape_html(sid),
            e = escape_html(ex),
        )
    } else {
        String::new()
    };
    let preview_html = ex_doc
        .map(|d| {
            format!(
                r#"<details class="cb-modal-preview">
    <summary class="small muted">Preview excerpt text</summary>
    <div class="prose cb-modal-excerpt-body">{}</div>
  </details>"#,
                render_markdown_in_workspace(&d.body, ws, thread_slug)
            )
        })
        .unwrap_or_default();
    format!(
        r#"<div class="cb-modal-row">
  <div class="cb-modal-row-head">
    <div class="cb-modal-row-title-wrap">
      <span class="badge error cb-modal-status">Suspect source</span>
      <span class="cb-modal-row-title">{title}</span>
      {via_html}
    </div>
    <div class="cb-modal-row-actions">
      <a class="btn primary" href="/library/{s}/e/{e}" target="_blank" rel="noopener">Open excerpt &#8599;</a>
      {clear_btn}
    </div>
  </div>
  <div class="cb-modal-row-meta small muted"><code>{s}#{e}</code>{pages} &middot; {cit} &middot; Downstream frontier paused until cleared.</div>
  {preview_html}
</div>"#,
        title = escape_html(title),
        s = escape_html(sid),
        e = escape_html(ex),
        cit = escape_html(src_cit),
    )
}

/// Renders the HTML fragment injected into `#cb-signoff-modal`.
pub fn render_signoff_modal_fragment(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: SignoffModalScope<'_>,
    mode: AccessMode,
    _csrf_token: &str,
) -> String {
    match scope {
        SignoffModalScope::Card { thread, card } => {
            let Some(doc) = ws.card(thread, card) else {
                return r#"<div class="cb-modal-empty small muted">Card not found.</div>"#
                    .to_string();
            };
            let Some(st) = ws_eval.card(thread, card) else {
                return r#"<div class="cb-modal-empty small muted">Card evaluation unavailable.</div>"#
                    .to_string();
            };

            let mut direct_rows = Vec::new();
            let mut seen_direct: BTreeSet<String> = BTreeSet::new();
            let mut direct_excerpt_sources: BTreeSet<String> = BTreeSet::new();
            for entry in &st.taint_entries {
                if entry.direct
                    && entry.category == TaintCategory::SuspectSource
                    && let Some((ref sid, ref ex)) = entry.excerpt_ref
                    && seen_direct.insert(format!("sus:{sid}#{ex}"))
                {
                    direct_rows.push(render_suspect_source_row(ws, thread, sid, ex, None, mode));
                }
            }
            for entry in &st.taint_entries {
                if entry.direct
                    && entry.category == TaintCategory::HumanSignoff
                    && let Some((ref sid, _)) = entry.excerpt_ref
                {
                    direct_excerpt_sources.insert(sid.clone());
                }
            }
            for entry in &st.taint_entries {
                if !entry.direct || entry.category != TaintCategory::HumanSignoff {
                    continue;
                }
                if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                    let ex_ref = format!("{sid}#{ex}");
                    if seen_direct.insert(ex_ref.clone()) {
                        direct_rows
                            .push(render_excerpt_signoff_row(ws, thread, &ex_ref, None, mode));
                    }
                } else if let Some((_, sid)) = entry.message.split_once(" source: ") {
                    if !direct_excerpt_sources.contains(sid)
                        && seen_direct.insert(format!("src:{sid}"))
                    {
                        direct_rows.push(render_excerpt_signoff_row(ws, thread, sid, None, mode));
                    }
                } else if seen_direct.insert(entry.message.clone()) {
                    direct_rows.push(format!(
                        r#"<div class="cb-modal-row"><div class="small">{}</div></div>"#,
                        escape_html(&entry.message)
                    ));
                }
            }

            let mut inherited_rows = Vec::new();
            let mut seen_inherited: BTreeSet<String> = BTreeSet::new();
            let mut inherited_excerpt_sources: BTreeSet<String> = BTreeSet::new();
            for entry in &st.taint_entries {
                if !entry.direct
                    && entry.category == TaintCategory::HumanSignoff
                    && let Some((ref sid, _)) = entry.excerpt_ref
                {
                    inherited_excerpt_sources.insert(sid.clone());
                }
            }
            for entry in &st.taint_entries {
                if entry.direct {
                    continue;
                }
                match entry.category {
                    TaintCategory::SuspectSource => {
                        if let Some((ref sid, ref ex)) = entry.excerpt_ref
                            && seen_inherited.insert(format!("sus:{sid}#{ex}"))
                        {
                            inherited_rows.push(render_suspect_source_row(
                                ws,
                                thread,
                                sid,
                                ex,
                                entry.origin.as_deref(),
                                mode,
                            ));
                        }
                    }
                    TaintCategory::HumanSignoff => {
                        if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                            let ex_ref = format!("{sid}#{ex}");
                            if seen_inherited.insert(format!("ex:{ex_ref}")) {
                                inherited_rows.push(render_excerpt_signoff_row(
                                    ws,
                                    thread,
                                    &ex_ref,
                                    entry.origin.as_deref(),
                                    mode,
                                ));
                            }
                        } else if let Some((_, sid)) = entry.message.split_once(" source: ")
                            && !inherited_excerpt_sources.contains(sid)
                            && seen_inherited.insert(format!("src:{sid}"))
                        {
                            inherited_rows.push(render_excerpt_signoff_row(
                                ws,
                                thread,
                                sid,
                                entry.origin.as_deref(),
                                mode,
                            ));
                        }
                    }
                    _ => {}
                }
            }

            let mut out = format!(
                r#"<div class="cb-modal-summary">
  <div class="cb-modal-card-head">
    <strong>{title}</strong>
    <span class="small muted tabular"><code>{t}/{c}</code> &middot; {nd} direct &middot; {ni} inherited</span>
  </div>
  <div class="small muted">Verifying an excerpt confirms its text matches the PDF without changing card hashes or invalidating refereed proofs.</div>
</div>"#,
                title = escape_html(&doc.frontmatter.title),
                t = escape_html(thread),
                c = escape_html(card),
                nd = direct_rows.len(),
                ni = inherited_rows.len(),
            );

            if direct_rows.is_empty() && inherited_rows.is_empty() {
                out.push_str(
                    r#"<div class="cb-modal-empty small muted">All cited excerpts for this card are verified and healthy.</div>"#,
                );
                return out;
            }

            if !direct_rows.is_empty() {
                out.push_str(&format!(
                    r#"<div class="cb-modal-section">
  <div class="cb-modal-sec-head">Cited directly by this card <span class="tabular muted">({})</span></div>
  <div class="cb-modal-list">{}</div>
</div>"#,
                    direct_rows.len(),
                    direct_rows.join(""),
                ));
            }
            if !inherited_rows.is_empty() {
                let open_attr = if direct_rows.is_empty() { " open" } else { "" };
                out.push_str(&format!(
                    r#"<details class="cb-modal-section cb-modal-group"{open_attr}>
  <summary class="cb-modal-sec-head">Inherited from upstream <span class="tabular muted">({})</span></summary>
  <div class="cb-modal-list">{}</div>
</details>"#,
                    inherited_rows.len(),
                    inherited_rows.join(""),
                ));
            }
            out
        }
        SignoffModalScope::Thread(thread) => {
            render_signoff_queue_modal(ws, ws_eval, Some(thread), mode)
        }
        SignoffModalScope::Workspace => render_signoff_queue_modal(ws, ws_eval, None, mode),
    }
}

fn render_signoff_queue_modal(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    mode: AccessMode,
) -> String {
    let queue = compute_signoff_queue(ws, ws_eval, thread_filter);
    let scope_lbl = thread_filter
        .map(|t| format!("thread <code>{}</code>", escape_html(t)))
        .unwrap_or_else(|| "all threads".to_string());
    let mut out = format!(
        r#"<div class="cb-modal-summary">
  <div class="small muted tabular"><strong>{} root(s)</strong> in {scope_lbl} &middot; Ordered by suspect sources first, then downstream blast radius. Verifying an excerpt clears sign-off taint across every downstream card without re-running referees.</div>
</div>"#,
        queue.len(),
    );
    if queue.is_empty() {
        out.push_str(
            r#"<div class="cb-modal-empty small muted">No pending excerpt verifications or suspect sources in this scope.</div>"#,
        );
        return out;
    }

    let mut seen_global: BTreeSet<String> = BTreeSet::new();
    for item in &queue {
        let Some(st) = ws_eval.card(&item.thread, &item.card) else {
            continue;
        };
        let mut rows = Vec::new();
        let mut item_excerpt_sources: BTreeSet<String> = BTreeSet::new();
        for (sid, ex) in &item.suspect_excerpts {
            if seen_global.insert(format!("sus:{sid}#{ex}")) {
                rows.push(render_suspect_source_row(
                    ws,
                    &item.thread,
                    sid,
                    ex,
                    None,
                    mode,
                ));
            }
        }
        for entry in &st.taint_entries {
            if entry.direct
                && entry.category == TaintCategory::HumanSignoff
                && let Some((ref sid, _)) = entry.excerpt_ref
            {
                item_excerpt_sources.insert(sid.clone());
            }
        }
        for entry in &st.taint_entries {
            if !entry.direct || entry.category != TaintCategory::HumanSignoff {
                continue;
            }
            if let Some((ref sid, ref ex)) = entry.excerpt_ref {
                let ex_ref = format!("{sid}#{ex}");
                if seen_global.insert(format!("ex:{ex_ref}")) {
                    rows.push(render_excerpt_signoff_row(
                        ws,
                        &item.thread,
                        &ex_ref,
                        None,
                        mode,
                    ));
                }
            } else if let Some((_, sid)) = entry.message.split_once(" source: ")
                && !item_excerpt_sources.contains(sid)
                && seen_global.insert(format!("src:{sid}"))
            {
                rows.push(render_excerpt_signoff_row(
                    ws,
                    &item.thread,
                    sid,
                    None,
                    mode,
                ));
            }
        }
        if rows.is_empty() {
            continue;
        }
        let blast_lbl = if item.blast_radius == 0 {
            "0 downstream".to_string()
        } else {
            format!("blocks clean green on {} downstream", item.blast_radius)
        };
        out.push_str(&format!(
            r#"<div class="cb-modal-section">
  <div class="cb-modal-sec-head">
    <a href="/t/{t}/c/{c}">{title}</a>
    <span class="small muted tabular"><code>{t}/{c}</code> &middot; {blast_lbl}</span>
  </div>
  <div class="cb-modal-list">{rows_html}</div>
</div>"#,
            t = escape_html(&item.thread),
            c = escape_html(&item.card),
            title = escape_html(&item.title),
            rows_html = rows.join(""),
        ));
    }
    out
}

/// Optional live controls passed to the Crank Board in local-edit mode.
pub struct GraphLiveControls<'a> {
    pub drivers: &'a DriversFile,
    pub active_referees: &'a BTreeMap<String, String>,
    pub active_details: &'a BTreeMap<String, crate::web::ActiveJobInfo>,
    pub swarm_snapshot: Option<&'a crate::swarm::SwarmRunSnapshot>,
}

/// Deterministic "Crank Board" layered topological DAG audit view (`/t/{thread}/graph` and `/graph`).
pub fn render_graph_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    live: Option<GraphLiveControls<'_>>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let layout = build_dag_layout(ws, ws_eval, scope);
    let slug_esc = escape_html(&active_thread.slug);
    let is_workspace = matches!(scope, GraphScope::Workspace);
    let live_ctx = if mode.is_read_only() { None } else { live };
    let runnable = live_ctx
        .as_ref()
        .map(|ctx| runnable_drivers(ctx.drivers))
        .unwrap_or_default();
    let eff_settings = if live_ctx.is_some() {
        Some(crate::settings::load_effective_settings(ws))
    } else {
        None
    };
    let default_ref_driver = eff_settings
        .as_ref()
        .and_then(|s| s.default_referee_driver.clone());
    let default_dev_driver = eff_settings
        .as_ref()
        .and_then(|s| s.default_dev_driver.clone());
    let active_refs = live_ctx.as_ref().map(|ctx| ctx.active_referees);
    let active_details = live_ctx.as_ref().map(|ctx| ctx.active_details);
    let show_full_slugs = eff_settings
        .as_ref()
        .is_some_and(|s| s.show_full_model_slugs);
    let board_group_sources = eff_settings
        .as_ref()
        .map(|s| s.board_group_sources)
        .unwrap_or(true);
    let cli_dev_drivers: Vec<(&str, &DriverConfig)> = runnable
        .iter()
        .copied()
        .filter(|(_, cfg)| matches!(cfg, DriverConfig::Cli { .. }))
        .collect();

    // Compute positive stage coordinate shift so Layer -1 sources & top cycle arcs never clip.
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

    let card_min_x = layout.min_x + shift_x;
    let card_min_y = layout.min_y + shift_y;
    let card_max_x = layout.max_x + shift_x;
    let card_max_y = layout.max_y + shift_y;

    // 1. Thread swimlanes (Workspace mode)
    let mut lanes_html = String::new();
    for lane in &layout.lanes {
        lanes_html.push_str(&format!(
            r#"<div class="cb-lane" style="left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-lane-head">
    <a href="/t/{ls}/graph" class="cb-lane-slug">{ls}</a>
    <span class="cb-lane-title">{lt}</span>
    <span class="cb-lane-meta tabular">{lm} &middot; {cc} cards &middot; {cl} clean</span>
  </div>
</div>"#,
            x = lane.x + shift_x,
            y = lane.y + shift_y,
            w = lane.w,
            h = lane.h,
            ls = escape_html(&lane.slug),
            lt = escape_html(&lane.title),
            lm = escape_html(&lane.mode),
            cc = lane.card_count,
            cl = lane.clean_count,
        ));
    }

    // 2. SVG wires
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

    // 3. HTML cards & optional Layer -1 source provenance nodes
    let mut nodes_html = String::new();
    let mut meta_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();

    for n in &layout.nodes {
        let up = layout.upstream.get(&n.id).cloned().unwrap_or_default();
        let down = layout.downstream.get(&n.id).cloned().unwrap_or_default();
        let down_cards = down.iter().filter(|id| id.starts_with("card:")).count();
        let card_key = format!("{}/{}", n.thread, n.slug);
        let can_referee = n.node_kind == "card" && n.card_kind == Some(CardKind::Claim);
        meta_map.insert(
            n.id.clone(),
            serde_json::json!({
                "kind": n.node_kind,
                "cardKind": n.card_kind.map(|k| k.label()),
                "cardKey": if n.node_kind == "card" { Some(&card_key) } else { None },
                "canReferee": can_referee,
                "thread": n.thread,
                "slug": n.slug,
                "title": n.title,
                "state": n.state_label,
                "tone": badge_class(n.tone),
                "hash": n.short_hash,
                "locked": n.statement_locked,
                "lockBroken": n.statement_lock_broken,
                "checkModified": n.check_modified_since_referee,
                "unchangedRefBlocked": n.has_unchanged_ref_block,
                "isSuspect": n.is_suspect,
                "needsProofWork": n.needs_proof_work,
                "frontierRank": n.frontier_rank,
                "frontierAction": n.frontier_action,
                "signoffRank": n.signoff_rank,
                "directSignoff": n.direct_signoff_count,
                "inheritedSignoff": n.inherited_signoff_count,
                "blockers": n.blockers,
                "upstream": up,
                "downstream": down,
                "blastCards": down_cards,
            }),
        );

        let nx = n.x + shift_x;
        let ny = n.y + shift_y;
        let id_esc = escape_html(&n.id);
        let href_esc = escape_html(&n.href);
        let title_esc = escape_html(&n.title);

        if n.node_kind == "source" {
            let sus_cls = if n.is_suspect { " is-suspect" } else { "" };
            let st_tone = n.status_tone.as_str();
            let pages_html = n
                .source_pages
                .as_deref()
                .map(|p| format!(r#"<span class="mono slot-sub">{}</span>"#, escape_html(p)))
                .unwrap_or_default();
            let chip_html = render_status_chip(st_tone, &n.quiet_code, false);
            let fl_cls = if n.foot_left_err { "t-err" } else { "t-sub" };
            let sid_attr = n.source_id.as_deref().map(escape_html).unwrap_or_default();
            nodes_html.push_str(&format!(
                r#"<div class="cb-node cb-source st-{st_tone}{sus_cls}" data-id="{id_esc}" data-role="source" data-source-id="{sid_attr}" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-src">SRC</span>{pages_html}</span>
    <span class="slot-status-wrap">{chip_html}</span>
  </div>
  <a class="cb-card-link slot-title-1" href="{href_esc}">{title_esc}</a>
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
            let is_ref_running = active_refs.is_some_and(|m| m.contains_key(&card_key));
            let live_det = active_details.and_then(|m| m.get(&card_key));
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
            let card_key_esc = escape_html(&card_key);
            let kind_lbl = n.card_kind.map(card_kind_code).unwrap_or("CLAIM");
            let thread_prefix = if n.is_external {
                format!(
                    r#"<span class="mono slot-sub">{}/</span>"#,
                    escape_html(&n.thread)
                )
            } else {
                String::new()
            };
            let frontier_pill = n
                .frontier_rank
                .map(|r| format!(r#"<span class="c-rank">#{r}</span>"#))
                .unwrap_or_default();
            let lock_icon = if n.statement_lock_broken {
                r#"<span class="c-lock is-err" title="Statement lock broken">&#x1F513;</span>"#
            } else if n.statement_locked {
                r#"<span class="c-lock" title="Statement locked">&#x1F512;</span>"#
            } else {
                ""
            };
            let chip_html = if is_ref_running {
                let stage = live_det.map_or("REF", |d| d.stage_code.as_str());
                render_live_chip(stage)
            } else {
                render_status_chip(st_tone, &n.quiet_code, n.human_verified)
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

            nodes_html.push_str(&format!(
                r#"<div class="{ncls}" data-id="{id_esc}" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}" data-foot-left="{s_fl}" data-foot-left-err="{s_fl_err}" data-foot-right="{s_fr}" data-foot-right-tone="{s_fr_tone}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left">{thread_prefix}<span class="c-kind">{kind_lbl}</span>{frontier_pill}{lock_icon}</span>
    <span class="slot-status-wrap">{chip_html}</span>
  </div>
  <a class="cb-card-link slot-title-2" href="{href_esc}">{title_esc}</a>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}" title="{fl_title_esc}">{fl_esc}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr_esc}</span>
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
            ));
        }
    }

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
    let payload = serde_json::json!({
        "nodes": meta_map,
        "liveRef": live_ctx.is_some(),
        "staticExport": mode.is_static_export(),
        "hasRunnableDriver": !runnable.is_empty(),
        "showFullModelSlugs": show_full_slugs,
        "boardGroupSources": board_group_sources,
        "activeReferees": active_refs.unwrap_or(&empty_refs),
        "activeRefDetails": initial_ref_details,
        "swarmRun": live_ctx.as_ref().and_then(|ctx| ctx.swarm_snapshot),
        "csrf": if live_ctx.is_some() { csrf_token } else { "" },
        "signoffScopeUrl": signoff_scope_url,
        "cardBounds": {
            "minX": card_min_x,
            "minY": card_min_y,
            "maxX": card_max_x,
            "maxY": card_max_y,
        },
        "allBounds": {
            "minX": 72.0,
            "minY": 92.0,
            "maxX": stage_w - 72.0,
            "maxY": stage_h - 92.0,
        }
    });
    let payload_json = serde_json::to_string(&payload)
        .unwrap_or_else(|_| "{}".into())
        .replace("</", "<\\/");

    let ref_action_html = if live_ctx.is_some() {
        if !runnable.is_empty() {
            let mut ref_opts = String::new();
            let def_name = default_ref_driver.as_deref().unwrap_or("");
            for (name, cfg) in &runnable {
                let sel = if *name == def_name { " selected" } else { "" };
                let kind_lbl = match cfg {
                    DriverConfig::Cli { .. } => "CLI",
                    DriverConfig::OpenAiCompat { .. } => "API/local",
                    DriverConfig::Anthropic { .. } => "API",
                };
                ref_opts.push_str(&format!(
                    r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                    n = escape_html(name)
                ));
            }
            format!(
                r##"<div id="cb-insp-ref-wrap" class="cb-insp-ref-wrap" hidden>
          <select id="cb-insp-driver" class="cb-insp-driver" aria-label="Referee driver">{ref_opts}</select>
          <button type="button" id="cb-insp-ref-btn">Run referee</button>
          <a id="cb-insp-ref-live" class="cb-insp-live-link" href="#" hidden><span class="cb-ref-light is-on" aria-hidden="true"></span><span>Referee running &middot; Log</span></a>
        </div>"##
            )
        } else {
            r##"<div id="cb-insp-ref-wrap" class="cb-insp-ref-wrap" hidden>
          <button type="button" id="cb-insp-copy-prompt" title="No runnable CLI or API driver configured; copy blind referee prompt">Copy referee prompt</button>
          <a id="cb-insp-ref-live" class="cb-insp-live-link" href="#" hidden><span class="cb-ref-light is-on" aria-hidden="true"></span><span>Referee running &middot; Log</span></a>
        </div>"##
                .to_string()
        }
    } else {
        String::new()
    };

    let live_ref_legend = if live_ctx.is_some() {
        r#"<span><i class="cb-ref-light is-on cb-legend-light" aria-hidden="true"></i>Referee running</span>"#
    } else {
        ""
    };

    let mut frontier_claims: Vec<&crate::graph::GraphNode> = layout
        .nodes
        .iter()
        .filter(|n| {
            n.node_kind == "card"
                && n.card_kind == Some(CardKind::Claim)
                && n.frontier_rank.is_some()
        })
        .collect();
    frontier_claims.sort_by_key(|n| n.frontier_rank.unwrap_or(usize::MAX));

    let swarm_btn = if live_ctx.is_some()
        && !frontier_claims.is_empty()
        && !cli_dev_drivers.is_empty()
    {
        format!(
            r#"<button type="button" id="cb-swarm-btn" title="Run parallel isolated cook+referee passes across frontier claims">Swarm ({})</button>"#,
            frontier_claims.len()
        )
    } else {
        String::new()
    };

    let swarm_modal_html = if live_ctx.is_some()
        && !frontier_claims.is_empty()
        && !cli_dev_drivers.is_empty()
    {
        let mut checklist_html = String::new();
        for fc in &frontier_claims {
            let ck = format!("{}/{}", fc.thread, fc.slug);
            checklist_html.push_str(&format!(
                r#"<label class="cb-swarm-check">
  <input type="checkbox" name="swarm_target" value="{ck_esc}" checked />
  <span class="cb-swarm-check-main">
    <span class="cb-swarm-check-title">{title}</span>
    <span class="small muted"><code>{ck_esc}</code> &middot; {state_lbl}</span>
  </span>
</label>"#,
                ck_esc = escape_html(&ck),
                title = escape_html(&fc.title),
                state_lbl = escape_html(&fc.state_label),
            ));
        }
        let def_dev = default_dev_driver.as_deref().unwrap_or("");
        let mut dev_opts = String::new();
        for (name, _) in &cli_dev_drivers {
            let sel = if *name == def_dev { " selected" } else { "" };
            dev_opts.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} (CLI)</option>"#,
                n = escape_html(name)
            ));
        }
        let def_ref = default_ref_driver.as_deref().unwrap_or("");
        let mut ref_opts_sw = String::new();
        for (name, cfg) in &runnable {
            let sel = if *name == def_ref { " selected" } else { "" };
            let kind_lbl = match cfg {
                DriverConfig::Cli { .. } => "CLI",
                DriverConfig::OpenAiCompat { .. } => "API/local",
                DriverConfig::Anthropic { .. } => "API",
            };
            ref_opts_sw.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                n = escape_html(name)
            ));
        }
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
            .as_ref()
            .map(|s| s.default_dev_effort)
            .unwrap_or(crate::model::EffortLevel::High);
        let def_ref_eff = eff_settings
            .as_ref()
            .map(|s| s.default_referee_effort)
            .unwrap_or(crate::model::EffortLevel::High);
        let dev_eff_opts = effort_opts(def_dev_eff);
        let ref_eff_opts = effort_opts(def_ref_eff);

        format!(
            r#"<dialog id="cb-swarm-modal" class="cb-modal cb-swarm-modal" aria-labelledby="cb-swarm-modal-title">
  <div class="cb-modal-head">
    <h2 id="cb-swarm-modal-title">Swarm the frontier</h2>
    <button type="button" id="cb-swarm-modal-close" class="cb-modal-close" aria-label="Close">&times;</button>
  </div>
  <form id="cb-swarm-form" class="cb-modal-body">
    <div class="small muted">Runs one bounded cook + blind referee pass per selected claim in isolated git worktrees. Clean passes auto-land sequentially; gaps and conflicts keep their branches intact.</div>
    <div class="cb-modal-section">
      <div class="cb-modal-sec-head">Frontier claims <span class="tabular muted">({n})</span></div>
      <div class="cb-swarm-checklist">{checklist_html}</div>
    </div>
    <div class="cb-swarm-grid">
      <label class="settings-field">Dev driver (CLI)
        <select id="cb-swarm-dev">{dev_opts}</select>
      </label>
      <label class="settings-field">Referee driver
        <select id="cb-swarm-ref">{ref_opts_sw}</select>
      </label>
      <label class="settings-field">Dev effort
        <select id="cb-swarm-dev-eff">{dev_eff_opts}</select>
      </label>
      <label class="settings-field">Referee effort
        <select id="cb-swarm-ref-eff">{ref_eff_opts}</select>
      </label>
      <label class="settings-field">Max steps per card
        <input type="number" id="cb-swarm-steps" value="3" min="1" max="12" />
      </label>
      <label class="settings-field">Concurrency (1&ndash;4)
        <input type="number" id="cb-swarm-conc" value="3" min="1" max="4" />
      </label>
    </div>
    <label class="sync-opt small"><input type="checkbox" id="cb-swarm-autoland" checked /><span>Auto-land clean referee passes into main branch</span></label>
    <div id="cb-swarm-err" class="alert error inline" hidden></div>
    <div class="cb-swarm-form-actions">
      <button type="button" id="cb-swarm-cancel-modal">Cancel</button>
      <button type="submit" id="cb-swarm-launch-btn" class="primary">Launch swarm</button>
    </div>
  </form>
</dialog>"#,
            n = frontier_claims.len(),
        )
    } else {
        String::new()
    };

    let swarm_drawer_html = if live_ctx.is_some() {
        r#"<div id="cb-swarm-drawer" class="cb-swarm-drawer" hidden>
  <div class="cb-swarm-bar">
    <div class="cb-swarm-bar-left">
      <span id="cb-swarm-status-lbl" class="cb-swarm-status-lbl">Swarm</span>
      <div id="cb-swarm-chips" class="cb-swarm-chips"></div>
    </div>
    <div class="cb-swarm-bar-right">
      <button type="button" id="cb-swarm-cancel-run" class="btn-danger" hidden>Cancel swarm</button>
      <button type="button" id="cb-swarm-refresh-btn" hidden>Refresh board</button>
      <button type="button" id="cb-swarm-dismiss-btn" hidden>Dismiss</button>
    </div>
  </div>
  <div id="cb-swarm-log-pane" class="cb-swarm-log-pane" hidden>
    <div class="cb-swarm-log-head">
      <div class="cb-swarm-log-meta">
        <strong id="cb-swarm-log-card"></strong>
        <span id="cb-swarm-log-summary" class="small muted"></span>
      </div>
      <div class="cb-swarm-log-actions">
        <button type="button" id="cb-swarm-land-btn" class="primary" hidden>Land branch</button>
        <button type="button" id="cb-swarm-discard-btn" hidden>Discard branch</button>
        <button type="button" id="cb-swarm-log-close" class="cb-modal-close" aria-label="Close log">&times;</button>
      </div>
    </div>
    <pre id="cb-swarm-log" class="cb-swarm-log"></pre>
  </div>
</div>"#
    } else {
        ""
    };

    let scope_thread_cls = if !is_workspace { " active" } else { "" };
    let scope_all_cls = if is_workspace { " active" } else { "" };
    let signoff_btn = if layout.signoff_count > 0 {
        format!(
            r#"<button type="button" id="cb-signoff-btn" aria-pressed="false" title="Highlight cards awaiting human excerpt sign-off or suspect source review (V)">Sign-off ({})</button>"#,
            layout.signoff_count
        )
    } else {
        String::new()
    };
    let src_btn = if layout.source_count > 0 {
        let lbl = if layout.suspect_source_count > 0 {
            format!(
                "Sources ({} &middot; {} suspect)",
                layout.source_count, layout.suspect_source_count
            )
        } else {
            format!("Sources ({})", layout.source_count)
        };
        format!(
            r#"<button type="button" id="cb-sources-btn" aria-pressed="false" title="Toggle library SRC excerpts &amp; sources column (S, or hold Shift to peek)">{lbl}</button>"#,
        )
    } else {
        String::new()
    };
    let extra_stats = {
        let mut s = String::new();
        if layout.signoff_count > 0 {
            s.push_str(&format!(" &middot; {} sign-off", layout.signoff_count));
        }
        s
    };
    let signoff_all_btn_html = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<button type="button" id="cb-signoff-all-btn" class="primary" hidden>Review all {} sign-off roots &rarr;</button>"#,
            layout.signoff_count
        )
    };
    let insp_signoff_btn_html = if mode.is_static_export() {
        ""
    } else {
        r#"<button type="button" id="cb-insp-signoff-btn" hidden>Review excerpts</button>"#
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

    let empty_hint = if layout.card_count == 0 {
        r#"<div class="cb-empty">No active cards in this view yet. Add a card from the Workbench or CLI (<code>autocrank new-card</code>).</div>"#
    } else {
        ""
    };
    let datalist_opts: String = layout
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

    let body_inner = format!(
        r##"<div class="cb-shell">
  <div class="cb-toolbar">
    <div class="cb-toolbar-left">
      <div class="seg" role="group" aria-label="Board scope">
        <a href="/t/{slug_esc}/graph" class="seg-link{scope_thread_cls}">This thread</a>
        <a href="/graph" class="seg-link{scope_all_cls}">All threads ({n_threads})</a>
      </div>
      <span class="small muted tabular cb-stats">{cc} cards &middot; {ec} deps &middot; {bc} with blockers &middot; {fc} on frontier{extra_stats}</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="cb-find" class="cb-find" list="cb-card-list" placeholder="Jump to card... (/)" aria-label="Jump to card" />
      <datalist id="cb-card-list">{datalist_opts}</datalist>
      <button type="button" id="cb-frontier-btn" aria-pressed="false" title="Highlight &amp; frame unblocked next-step frontier (F, or hold Ctrl to peek)">Frontier ({fc})</button>
      {swarm_btn}
      {signoff_btn}
      {src_btn}
      <div class="seg" role="group" aria-label="Zoom controls">
        <button type="button" id="cb-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="cb-zoom-fit" title="Fit board to view (0)">Fit</button>
        <button type="button" id="cb-zoom-in" title="Zoom in">+</button>
      </div>
      <span id="cb-zoom-pct" class="small muted tabular" style="min-width:40px;text-align:right">100%</span>
    </div>
  </div>
  <div id="cb-viewport" class="cb-viewport" data-show-sources="0" data-peek-sources="0">
    {empty_hint}
    <div id="cb-stage" class="cb-stage" style="width:{stage_w:.1}px;height:{stage_h:.1}px">
      {lanes_html}
      <svg class="cb-svg" width="{stage_w:.1}" height="{stage_h:.1}" viewBox="0 0 {stage_w:.1} {stage_h:.1}" aria-hidden="true">
        <defs>
          <marker id="cb-arr-blocker" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-blocker" />
          </marker>
          <marker id="cb-arr-clean" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-clean" />
          </marker>
          <marker id="cb-arr-warn" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-warn" />
          </marker>
          <marker id="cb-arr-muted" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-muted" />
          </marker>
        </defs>
        <g transform="translate({shift_x:.1} {shift_y:.1})">
          {edges_svg}
        </g>
      </svg>
      <div class="cb-nodes">{nodes_html}</div>
    </div>
  </div>
  {swarm_drawer_html}
  <div id="cb-inspector" class="cb-inspector">
    <div id="cb-insp-legend" class="cb-legend small muted">
      <div class="cb-legend-items">
        <span><i class="cb-dot dot-blocker"></i>Blocker / Gap / Broken</span>
        <span><i class="cb-dot dot-clean"></i>Clean / Verified</span>
        <span><i class="cb-dot dot-warn"></i>Stale / Tainted</span>
        <span><i class="cb-dot dot-muted"></i>Untested</span>
        {live_ref_legend}
        <span>Dashed = cross-thread</span>
      </div>
      <div class="cb-legend-right">
        {signoff_all_btn_html}
        <span class="cb-legend-hint">Click title to open &middot; Hold Shift: peek sources &middot; Hold Ctrl: peek frontier</span>
      </div>
    </div>
    <div id="cb-insp-detail" class="cb-insp-detail" hidden>
      <div class="cb-insp-main">
        <div class="cb-insp-row-top">
          <span id="cb-insp-badge" class="badge"></span>
          <a id="cb-insp-title" class="cb-insp-title" href="#"></a>
        </div>
        <div class="cb-insp-row-sub">
          <code id="cb-insp-ref" class="cb-insp-ref muted"></code>
          <span id="cb-insp-counts" class="cb-insp-counts muted tabular"></span>
          <span id="cb-insp-blockers" class="cb-insp-blockers"></span>
        </div>
      </div>
      <div class="cb-insp-actions">
        {ref_action_html}
        {insp_signoff_btn_html}
        <button type="button" id="cb-insp-clear" class="btn-ghost">Clear</button>
        <a id="cb-insp-open" class="btn btn-nav" href="#">Open card &rarr;</a>
      </div>
    </div>
  </div>
  {signoff_modal_html}
  {swarm_modal_html}
</div>
<script>
(function () {{
  var DATA = {payload_json};
  var vp = document.getElementById("cb-viewport");
  var stage = document.getElementById("cb-stage");
  var zoomPct = document.getElementById("cb-zoom-pct");
  var frontierBtn = document.getElementById("cb-frontier-btn");
  var signoffBtn = document.getElementById("cb-signoff-btn");
  var sourcesBtn = document.getElementById("cb-sources-btn");
  var inspLegend = document.getElementById("cb-insp-legend");
  var inspDetail = document.getElementById("cb-insp-detail");
  var inspBadge = document.getElementById("cb-insp-badge");
  var inspTitle = document.getElementById("cb-insp-title");
  var inspRef = document.getElementById("cb-insp-ref");
  var inspCounts = document.getElementById("cb-insp-counts");
  var inspBlockers = document.getElementById("cb-insp-blockers");
  var inspOpen = document.getElementById("cb-insp-open");
  var inspClear = document.getElementById("cb-insp-clear");
  var inspRefWrap = document.getElementById("cb-insp-ref-wrap");
  var inspDriver = document.getElementById("cb-insp-driver");
  var inspRefBtn = document.getElementById("cb-insp-ref-btn");
  var inspCopyPrompt = document.getElementById("cb-insp-copy-prompt");
  var inspRefLive = document.getElementById("cb-insp-ref-live");
  var inspSignoffBtn = document.getElementById("cb-insp-signoff-btn");
  var signoffAllBtn = document.getElementById("cb-signoff-all-btn");
  var signoffModal = document.getElementById("cb-signoff-modal");
  var modalTitle = document.getElementById("cb-modal-title");
  var modalBody = document.getElementById("cb-modal-body");
  var modalClose = document.getElementById("cb-modal-close");
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var signoffOnly = false;
  var frontierPeek = false;
  var modalMutated = false;
  var pinnedId = null;
  var hoveredId = null;
  var runningRefs = Object.assign(Object.create(null), DATA.activeReferees || {{}});
  var runningDetails = Object.assign(Object.create(null), DATA.activeRefDetails || {{}});
  var origCardChips = Object.create(null);
  var startingKey = null;
  var pollTimer = null;
  var RESTORE_KEY = "autocrank-board-restore:" + window.location.pathname;

  function saveRestoreState() {{
    try {{
      sessionStorage.setItem(RESTORE_KEY, JSON.stringify({{
        pinnedId: pinnedId,
        frontierOnly: frontierOnly,
        signoffOnly: signoffOnly,
        showSources: showSources
      }}));
    }} catch (e) {{}}
  }}

  var nodeEls = Array.from(stage.querySelectorAll(".cb-node"));
  var edgeEls = Array.from(stage.querySelectorAll(".cb-edge"));
  var nodeById = Object.create(null);
  var cardElByKey = Object.create(null);
  nodeEls.forEach(function (el) {{
    nodeById[el.getAttribute("data-id")] = el;
    var ck = el.getAttribute("data-card-key");
    if (ck) {{
      cardElByKey[ck] = el;
      var sw = el.querySelector(".slot-status-wrap");
      if (sw && !el.classList.contains("is-ref-running")) {{
        origCardChips[ck] = sw.innerHTML;
      }}
    }}
  }});

  function syncInspActions(info) {{
    var totalSignoff = info ? ((info.directSignoff || 0) + (info.inheritedSignoff || 0)) : 0;
    var hasSignoff = !!(!DATA.staticExport && info && info.kind === "card" && (totalSignoff > 0 || info.signoffRank));
    var signoffPrimary = !!(hasSignoff && !info.needsProofWork);

    if (inspSignoffBtn) {{
      if (hasSignoff) {{
        inspSignoffBtn.hidden = false;
        inspSignoffBtn.classList.toggle("primary", signoffPrimary);
        if (totalSignoff > 0) {{
          inspSignoffBtn.textContent = (signoffPrimary ? "Review excerpts (" : "Excerpts (") + totalSignoff + ")";
        }} else {{
          inspSignoffBtn.textContent = "Review sign-off";
        }}
      }} else {{
        inspSignoffBtn.hidden = true;
        inspSignoffBtn.classList.remove("primary");
      }}
    }}
    if (inspOpen) {{
      inspOpen.classList.toggle("primary", !signoffPrimary);
    }}

    if (!inspRefWrap || !DATA.liveRef) return;
    if (!info || !info.canReferee || !info.cardKey || (signoffPrimary && !runningRefs[info.cardKey])) {{
      inspRefWrap.hidden = true;
      return;
    }}
    inspRefWrap.hidden = false;
    var jid = runningRefs[info.cardKey];
    if (jid) {{
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {{
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("href", "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "?job=" + encodeURIComponent(jid));
      }}
    }} else {{
      if (inspDriver) inspDriver.hidden = false;
      if (inspRefBtn) {{
        inspRefBtn.hidden = false;
        var busy = startingKey === info.cardKey;
        inspRefBtn.disabled = busy;
        if (busy) {{
          inspRefBtn.textContent = "Starting…";
          inspRefBtn.removeAttribute("title");
        }} else if (info.unchangedRefBlocked) {{
          inspRefBtn.textContent = "Re-run referee";
          inspRefBtn.setAttribute("title", "Current revision already has a referee gap or fail — expand ## Proof, split a helper lemma, or pin a verified #excerpt before re-running");
        }} else {{
          inspRefBtn.textContent = "Run referee";
          inspRefBtn.removeAttribute("title");
        }}
      }}
      if (inspCopyPrompt) inspCopyPrompt.hidden = false;
      if (inspRefLive) inspRefLive.hidden = true;
    }}
  }}

  function fmtLiveElapsed(ms) {{
    var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    return s < 60 ? (s + "s") : (Math.floor(s / 60) + "m " + (s % 60) + "s");
  }}
  function makeLiveChipHtml(stageCode) {{
    return '<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage">' + stageCode + '</span></span>';
  }}

  function syncRefLights() {{
    var swarmByKey = Object.create(null);
    if (swarmRun && swarmRun.cards) {{
      swarmRun.cards.forEach(function (c) {{
        if (isSwarmPhaseActive(c.phase)) swarmByKey[c.key] = c;
      }});
    }}
    Object.keys(cardElByKey).forEach(function (ck) {{
      var el = cardElByKey[ck];
      var swCard = swarmByKey[ck];
      var refJid = runningRefs[ck];
      var det = runningDetails[ck];
      var sw = el.querySelector(".slot-status-wrap");
      var fl = el.querySelector(".slot-foot-left");
      var fr = el.querySelector(".slot-foot-right");
      var staticTone = el.getAttribute("data-static-tone") || "st-mute";

      if (swCard) {{
        var stage = swCard.phase === "developing"
          ? ("COOK " + (swCard.step || 1) + "/" + (swCard.max_steps || 1))
          : (swCard.phase === "checking" ? "CHK" : (swCard.phase === "refereeing" ? "REF" : (swCard.phase === "landing" ? "LAND" : "QUEUE")));
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running", "is-swarm-active");
        if (sw) sw.innerHTML = makeLiveChipHtml(stage);
        if (fl) {{
          fl.textContent = (swarmRun && swarmRun.dev_driver) ? swarmRun.dev_driver : "swarm";
          fl.className = "slot-foot-left mono t-sub";
        }}
        if (fr) {{
          fr.textContent = swCard.phase === "queued" ? "queued" : "live";
          fr.className = "slot-foot-right mono t-live";
        }}
      }} else if (refJid) {{
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute", "is-swarm-active");
        el.classList.add("st-live", "is-ref-running");
        if (sw) sw.innerHTML = makeLiveChipHtml((det && det.stage_code) || "REF");
        if (fl) {{
          fl.textContent = (det && det.label) || "referee";
          fl.title = (det && (det.full_label || det.label)) || "";
          fl.className = "slot-foot-left mono t-sub";
        }}
        if (fr) {{
          fr.textContent = (det && det.started_ms) ? fmtLiveElapsed(det.started_ms) : "live";
          fr.className = "slot-foot-right mono t-live";
        }}
      }} else {{
        el.classList.remove("st-live", "is-ref-running", "is-swarm-active");
        el.classList.add(staticTone);
        if (sw && origCardChips[ck]) sw.innerHTML = origCardChips[ck];
        if (fl) {{
          fl.textContent = el.getAttribute("data-foot-left") || "";
          fl.className = "slot-foot-left mono " + (el.getAttribute("data-foot-left-err") === "1" ? "t-err" : "t-sub");
        }}
        if (fr) {{
          fr.textContent = el.getAttribute("data-foot-right") || "";
          fr.className = "slot-foot-right mono " + (el.getAttribute("data-foot-right-tone") || "t-sub");
        }}
      }}
    }});
    var activeId = pinnedId || hoveredId;
    syncInspActions(activeId ? DATA.nodes[activeId] : null);
  }}

  setInterval(function () {{
    if (Object.keys(runningRefs).length > 0) syncRefLights();
  }}, 1000);

  function scheduleRefPoll() {{
    if (!DATA.liveRef) return;
    if (pollTimer) {{ clearTimeout(pollTimer); pollTimer = null; }}
    var anyActive = Object.keys(runningRefs).length > 0;
    pollTimer = setTimeout(pollRefStatus, anyActive ? 2500 : 5000);
  }}

  function pollRefStatus() {{
    if (!DATA.liveRef) return;
    if (document.hidden) {{ scheduleRefPoll(); return; }}
    fetch("/api/referee-status", {{ headers: {{ "Accept": "application/json" }}, cache: "no-store" }})
      .then(function (r) {{ return r.ok ? r.json() : null; }})
      .then(function (data) {{
        if (!data || !data.running) return;
        var next = data.running;
        var finishedAny = false;
        Object.keys(runningRefs).forEach(function (ck) {{
          if (!next[ck]) finishedAny = true;
        }});
        runningRefs = Object.assign(Object.create(null), next);
        runningDetails = Object.assign(Object.create(null), data.details || {{}});
        if (finishedAny) {{
          saveRestoreState();
          window.location.reload();
          return;
        }}
        syncRefLights();
      }})
      .catch(function () {{}})
      .finally(scheduleRefPoll);
  }}

  function applyTransform() {{
    stage.style.transform = "translate(" + tx.toFixed(1) + "px," + ty.toFixed(1) + "px) scale(" + scale.toFixed(4) + ")";
    if (zoomPct) zoomPct.textContent = Math.round(scale * 100) + "%";
  }}

  function fitBounds(b, maxScale) {{
    var r = vp.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var bw = Math.max(260, b.maxX - b.minX);
    var bh = Math.max(180, b.maxY - b.minY);
    var pad = 42;
    scale = Math.min(maxScale || 1.15, Math.max(0.12, Math.min((r.width - pad * 2) / bw, (r.height - pad * 2) / bh)));
    tx = (r.width - bw * scale) * 0.5 - b.minX * scale;
    ty = (r.height - bh * scale) * 0.5 - b.minY * scale;
    applyTransform();
  }}

  function fitBoard() {{
    var b = showSources ? DATA.allBounds : DATA.cardBounds;
    fitBounds(b, 1.15);
  }}

  function fitNodeSubset(els, maxScale) {{
    if (!els || !els.length) {{ fitBoard(); return; }}
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    els.forEach(function (el) {{
      var x = parseFloat(el.style.left) || 0;
      var y = parseFloat(el.style.top) || 0;
      var w = parseFloat(el.style.width) || 248;
      var h = parseFloat(el.style.height) || 92;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x + w > maxX) maxX = x + w;
      if (y + h > maxY) maxY = y + h;
    }});
    fitBounds({{ minX: minX - 24, minY: minY - 24, maxX: maxX + 24, maxY: maxY + 24 }}, maxScale || 1.05);
  }}

  function focusNode(id) {{
    var el = nodeById[id];
    if (!el) return;
    var info = DATA.nodes[id];
    if (info && info.kind === "source" && !showSources && sourcesBtn) {{
      showSources = true;
      vp.setAttribute("data-show-sources", "1");
      vp.setAttribute("data-peek-sources", "0");
      sourcesBtn.setAttribute("aria-pressed", "true");
      sourcesBtn.classList.add("primary");
    }}
    pinnedId = id;
    frontierOnly = false;
    signoffOnly = false;
    if (frontierBtn) {{ frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("primary"); }}
    if (signoffBtn) {{ signoffBtn.setAttribute("aria-pressed", "false"); signoffBtn.classList.remove("primary"); }}
    renderHighlight();
    var r = vp.getBoundingClientRect();
    var x = (parseFloat(el.style.left) || 0) + (parseFloat(el.style.width) || 248) * 0.5;
    var y = (parseFloat(el.style.top) || 0) + (parseFloat(el.style.height) || 92) * 0.5;
    scale = Math.max(scale, 0.92);
    tx = r.width * 0.5 - x * scale;
    ty = r.height * 0.5 - y * scale;
    applyTransform();
  }}

  function zoomAt(factor, cx, cy) {{
    var next = Math.min(2.2, Math.max(0.10, scale * factor));
    var ratio = next / scale;
    tx = cx - (cx - tx) * ratio;
    ty = cy - (cy - ty) * ratio;
    scale = next;
    applyTransform();
  }}

  function renderHighlight() {{
    if (signoffAllBtn) {{
      signoffAllBtn.hidden = !signoffOnly;
    }}
    if (frontierPeek) {{
      nodeEls.forEach(function (el) {{
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down");
        el.classList.toggle("is-dim", !isF);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit");
        el.classList.add("is-dim");
      }});
      return;
    }}
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {{
      var info = DATA.nodes[activeId];
      var upSet = Object.create(null);
      var downSet = Object.create(null);
      info.upstream.forEach(function (x) {{ upSet[x] = true; }});
      info.downstream.forEach(function (x) {{ downSet[x] = true; }});

      nodeEls.forEach(function (el) {{
        var id = el.getAttribute("data-id");
        var isSel = id === activeId;
        var isUp = !!upSet[id];
        var isDown = !!downSet[id];
        el.classList.toggle("is-selected", isSel);
        el.classList.toggle("cone-up", isUp);
        el.classList.toggle("cone-down", isDown);
        el.classList.toggle("is-dim", !(isSel || isUp || isDown));
      }});
      edgeEls.forEach(function (el) {{
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        var inUp = (upSet[f] || f === activeId) && (upSet[t] || t === activeId) && (t === activeId || upSet[t]);
        var inDown = (downSet[f] || f === activeId) && (downSet[t] || t === activeId) && (f === activeId || downSet[f]);
        var lit = inUp || inDown;
        el.classList.toggle("is-lit", lit);
        el.classList.toggle("is-dim", !lit);
      }});

      inspLegend.hidden = true;
      inspDetail.hidden = false;
      inspBadge.className = "badge " + info.tone;
      inspBadge.textContent = info.state;
      inspTitle.textContent = info.title;
      inspTitle.setAttribute("title", info.title);
      inspRef.textContent = info.kind === "card" ? (info.thread + "/" + info.slug + " · " + info.hash) : info.slug;
      inspCounts.textContent = "Upstream: " + info.upstream.length + " · Blast radius: " + info.blastCards + (info.blastCards === 1 ? " card" : " cards");
      if (info.blockers && info.blockers.length > 0) {{
        inspBlockers.className = "cb-insp-blockers cb-insp-err";
        var firstB = info.blockers[0] || "";
        var hasPrefix = /^(Referee gap:|Pre-check blocked:|Referee FAIL:)/.test(firstB);
        inspBlockers.textContent = (hasPrefix ? "" : "Blockers: ") + info.blockers.slice(0, 3).join(" · ");
      }} else if (info.frontierRank) {{
        inspBlockers.className = "cb-insp-blockers cb-insp-frontier";
        inspBlockers.textContent = "Frontier #" + info.frontierRank + ": " + (info.frontierAction || "");
      }} else if (info.isSuspect) {{
        inspBlockers.className = "cb-insp-blockers cb-insp-err";
        inspBlockers.textContent = "Suspect source — downstream frontier paused.";
      }} else if (info.directSignoff > 0 || info.inheritedSignoff > 0) {{
        inspBlockers.className = "cb-insp-blockers cb-insp-signoff";
        var parts = [];
        if (info.directSignoff > 0) parts.push(info.directSignoff + " direct");
        if (info.inheritedSignoff > 0) parts.push(info.inheritedSignoff + " inherited");
        inspBlockers.textContent = "Human sign-off: " + parts.join(" · ") + " (agents unblocked)";
      }} else {{
        inspBlockers.className = "cb-insp-blockers muted";
        inspBlockers.textContent = "No active blockers.";
      }}
      inspBlockers.setAttribute("title", inspBlockers.textContent);
      var linkEl = nodeById[activeId] && nodeById[activeId].querySelector("a.cb-card-link");
      if (linkEl) {{
        var href = linkEl.getAttribute("href");
        inspTitle.setAttribute("href", href);
        inspOpen.setAttribute("href", href);
        inspOpen.textContent = info.kind === "source" ? "Open source →" : "Open card →";
      }}
      syncInspActions(info);
    }} else if (frontierOnly) {{
      nodeEls.forEach(function (el) {{
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down");
        el.classList.toggle("is-dim", !isF);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit");
        el.classList.add("is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
      syncInspActions(null);
    }} else if (signoffOnly) {{
      nodeEls.forEach(function (el) {{
        var isS = el.classList.contains("is-signoff");
        el.classList.remove("is-selected", "cone-up", "cone-down");
        el.classList.toggle("is-dim", !isS);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit");
        el.classList.add("is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
      syncInspActions(null);
    }} else {{
      nodeEls.forEach(function (el) {{
        el.classList.remove("is-selected", "cone-up", "cone-down", "is-dim");
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
      syncInspActions(null);
    }}
  }}

  function openSignoffModal(url, heading) {{
    if (!signoffModal || !modalBody) return;
    modalMutated = false;
    if (modalTitle) modalTitle.textContent = heading || "Human sign-off";
    modalBody.innerHTML = '<div class="cb-modal-empty small muted">Loading sign-off items…</div>';
    if (typeof signoffModal.showModal === "function") signoffModal.showModal();
    fetch(url, {{ cache: "no-store" }})
      .then(function (r) {{
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      }})
      .then(function (html) {{
        modalBody.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(modalBody);
      }})
      .catch(function () {{
        modalBody.innerHTML = '<div class="cb-modal-empty small muted">Failed to load sign-off items.</div>';
      }});
  }}

  function closeSignoffModal() {{
    if (signoffModal && signoffModal.open) signoffModal.close();
  }}

  if (signoffModal) {{
    if (modalClose) modalClose.addEventListener("click", closeSignoffModal);
    signoffModal.addEventListener("click", function (ev) {{
      if (ev.target === signoffModal) closeSignoffModal();
    }});
    signoffModal.addEventListener("close", function () {{
      if (modalMutated) {{
        modalMutated = false;
        saveRestoreState();
        window.location.reload();
      }}
    }});
    if (modalBody) {{
      modalBody.addEventListener("click", function (ev) {{
        var vBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-verify-url]") : null;
        if (vBtn) {{
          ev.preventDefault();
          var vUrl = vBtn.getAttribute("data-cb-verify-url");
          vBtn.disabled = true;
          vBtn.textContent = "Verifying…";
          var body = new URLSearchParams({{ csrf: DATA.csrf }}).toString();
          fetch(vUrl, {{
            method: "POST",
            headers: {{
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            }},
            body: body
          }})
            .then(function (r) {{ if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); }})
            .then(function () {{
              modalMutated = true;
              vBtn.textContent = "Verified ✓";
              var row = vBtn.closest(".cb-modal-row");
              if (row) {{
                row.classList.add("is-verified");
                var badge = row.querySelector(".cb-modal-status");
                if (badge) {{ badge.className = "badge success cb-modal-status"; badge.textContent = "verified"; }}
              }}
            }})
            .catch(function () {{
              vBtn.disabled = false;
              vBtn.textContent = "Retry verify";
            }});
          return;
        }}
        var cBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-clear-suspect-url]") : null;
        if (cBtn) {{
          ev.preventDefault();
          var cUrl = cBtn.getAttribute("data-cb-clear-suspect-url");
          cBtn.disabled = true;
          cBtn.textContent = "Clearing…";
          var cBody = new URLSearchParams({{ csrf: DATA.csrf, suspect: "0" }}).toString();
          fetch(cUrl, {{
            method: "POST",
            headers: {{
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            }},
            body: cBody
          }})
            .then(function (r) {{ if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); }})
            .then(function () {{
              modalMutated = true;
              cBtn.textContent = "Cleared ✓";
              var row = cBtn.closest(".cb-modal-row");
              if (row) {{
                row.classList.add("is-verified");
                var badge = row.querySelector(".cb-modal-status");
                if (badge) {{ badge.className = "badge muted cb-modal-status"; badge.textContent = "cleared"; }}
              }}
            }})
            .catch(function () {{
              cBtn.disabled = false;
              cBtn.textContent = "Retry clear";
            }});
        }}
      }});
    }}
  }}

  nodeEls.forEach(function (el) {{
    var id = el.getAttribute("data-id");
    el.addEventListener("mouseenter", function () {{
      if (!pinnedId) {{ hoveredId = id; renderHighlight(); }}
    }});
    el.addEventListener("mouseleave", function () {{
      if (!pinnedId && hoveredId === id) {{ hoveredId = null; renderHighlight(); }}
    }});
    el.addEventListener("click", function (ev) {{
      ev.stopPropagation();
      if (ev.metaKey || ev.ctrlKey || ev.altKey) return;
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-card-link")) {{
        if (ev.shiftKey) {{
          ev.preventDefault();
          var href = ev.target.closest("a.cb-card-link").getAttribute("href");
          if (href) window.location = href;
        }}
        return;
      }}
      ev.preventDefault();
      pinnedId = (pinnedId === id) ? null : id;
      renderHighlight();
    }});
    el.addEventListener("dblclick", function (ev) {{
      ev.stopPropagation();
      var a = el.querySelector("a.cb-card-link");
      if (a) window.location = a.getAttribute("href");
    }});
  }});

  // Pan on drag
  var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false;
  vp.addEventListener("mousedown", function (ev) {{
    if (ev.button !== 0) return;
    if (ev.target.closest && ev.target.closest(".cb-node")) return;
    dragging = true; moved = false;
    startX = ev.clientX; startY = ev.clientY;
    origTx = tx; origTy = ty;
    vp.classList.add("is-panning");
  }});
  window.addEventListener("mousemove", function (ev) {{
    if (!dragging) return;
    var dx = ev.clientX - startX, dy = ev.clientY - startY;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
    tx = origTx + dx; ty = origTy + dy;
    applyTransform();
  }});
  window.addEventListener("mouseup", function () {{
    if (!dragging) return;
    dragging = false;
    vp.classList.remove("is-panning");
  }});
  vp.addEventListener("click", function () {{
    if (!moved && pinnedId) {{ pinnedId = null; hoveredId = null; renderHighlight(); }}
  }});
  vp.addEventListener("dblclick", function (ev) {{
    if (ev.target.closest && ev.target.closest(".cb-node")) return;
    fitBoard();
  }});
  vp.addEventListener("wheel", function (ev) {{
    ev.preventDefault();
    var r = vp.getBoundingClientRect();
    var factor = ev.deltaY < 0 ? 1.12 : 0.89;
    zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
  }}, {{ passive: false }});

  var zIn = document.getElementById("cb-zoom-in");
  var zOut = document.getElementById("cb-zoom-out");
  var zFit = document.getElementById("cb-zoom-fit");
  if (zIn) zIn.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(1.2, r.width * 0.5, r.height * 0.5); }});
  if (zOut) zOut.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(0.82, r.width * 0.5, r.height * 0.5); }});
  if (zFit) zFit.addEventListener("click", fitBoard);
  if (inspClear) inspClear.addEventListener("click", function () {{ pinnedId = null; hoveredId = null; renderHighlight(); }});
  if (inspRefBtn && inspDriver) {{
    inspRefBtn.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee || !info.cardKey || !DATA.liveRef) return;
      pinnedId = activeId;
      startingKey = info.cardKey;
      syncInspActions(info);
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/run-referee";
      var body = new URLSearchParams({{ csrf: DATA.csrf, driver: inspDriver.value }}).toString();
      fetch(url, {{
        method: "POST",
        headers: {{
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Autocrank-Csrf": DATA.csrf,
          "X-Autocrank-Async": "1"
        }},
        body: body
      }})
        .then(function (r) {{
          if (!r.ok) throw new Error("HTTP " + r.status);
          return r.json();
        }})
        .then(function (res) {{
          startingKey = null;
          if (res && res.key && res.job_id) {{
            runningRefs[res.key] = res.job_id;
          }}
          syncRefLights();
          scheduleRefPoll();
        }})
        .catch(function () {{
          startingKey = null;
          inspRefBtn.disabled = false;
          inspRefBtn.textContent = "Failed";
          setTimeout(function () {{ syncRefLights(); }}, 1800);
        }});
    }});
  }}
  if (inspCopyPrompt) {{
    inspCopyPrompt.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee) return;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-prompt";
      if (typeof copyRefereePrompt === "function") {{
        copyRefereePrompt(inspCopyPrompt, url);
      }} else {{
        fetch(url).then(function (r) {{ return r.text(); }}).then(function (txt) {{
          if (navigator.clipboard) navigator.clipboard.writeText(txt);
          inspCopyPrompt.textContent = "Copied!";
          setTimeout(function () {{ inspCopyPrompt.textContent = "Copy referee prompt"; }}, 1800);
        }}).catch(function () {{}});
      }}
    }});
  }}
  if (inspSignoffBtn) {{
    inspSignoffBtn.addEventListener("click", function () {{
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || info.kind !== "card") return;
      pinnedId = activeId;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/signoff-modal";
      openSignoffModal(url, "Human sign-off — " + info.title);
    }});
  }}
  if (signoffAllBtn) {{
    signoffAllBtn.addEventListener("click", function () {{
      openSignoffModal(DATA.signoffScopeUrl, "Human sign-off queue");
    }});
  }}
  if (frontierBtn) frontierBtn.addEventListener("click", function () {{
    frontierOnly = !frontierOnly;
    if (frontierOnly) {{
      signoffOnly = false;
      if (signoffBtn) {{ signoffBtn.setAttribute("aria-pressed", "false"); signoffBtn.classList.remove("primary"); }}
    }}
    pinnedId = null;
    frontierBtn.setAttribute("aria-pressed", frontierOnly ? "true" : "false");
    frontierBtn.classList.toggle("primary", frontierOnly);
    renderHighlight();
    if (frontierOnly) {{
      var fEls = nodeEls.filter(function (el) {{ return el.classList.contains("is-frontier"); }});
      if (fEls.length) fitNodeSubset(fEls, 1.0);
    }} else {{
      fitBoard();
    }}
  }});
  if (signoffBtn) signoffBtn.addEventListener("click", function () {{
    signoffOnly = !signoffOnly;
    if (signoffOnly) {{
      frontierOnly = false;
      if (frontierBtn) {{ frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("primary"); }}
    }}
    pinnedId = null;
    signoffBtn.setAttribute("aria-pressed", signoffOnly ? "true" : "false");
    signoffBtn.classList.toggle("primary", signoffOnly);
    renderHighlight();
    if (signoffOnly) {{
      var sEls = nodeEls.filter(function (el) {{ return el.classList.contains("is-signoff"); }});
      if (sEls.length) fitNodeSubset(sEls, 1.0);
    }} else {{
      fitBoard();
    }}
  }});
  var findInput = document.getElementById("cb-find");
  if (findInput) {{
    function tryJump(q) {{
      var ql = (q || "").trim().toLowerCase();
      if (!ql) return;
      var best = null;
      Object.keys(DATA.nodes).forEach(function (id) {{
        if (best) return;
        var info = DATA.nodes[id];
        if (info.kind !== "card") return;
        var full = (info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        if (full === ql || (info.thread + "/" + info.slug).toLowerCase() === ql || info.slug.toLowerCase() === ql) {{
          best = id;
        }}
      }});
      if (!best) {{
        Object.keys(DATA.nodes).forEach(function (id) {{
          if (best) return;
          var info = DATA.nodes[id];
          if (info.kind !== "card") return;
          var hay = (info.title + " " + info.thread + "/" + info.slug).toLowerCase();
          if (hay.indexOf(ql) !== -1) best = id;
        }});
      }}
      if (best) {{ focusNode(best); findInput.blur(); }}
    }}
    findInput.addEventListener("change", function () {{ tryJump(findInput.value); }});
    findInput.addEventListener("keydown", function (ev) {{
      if (ev.key === "Enter") {{ ev.preventDefault(); tryJump(findInput.value); }}
    }});
  }}
  if (sourcesBtn) sourcesBtn.addEventListener("click", function () {{
    showSources = !showSources;
    vp.setAttribute("data-show-sources", showSources ? "1" : "0");
    vp.setAttribute("data-peek-sources", "0");
    sourcesBtn.setAttribute("aria-pressed", showSources ? "true" : "false");
    sourcesBtn.classList.toggle("primary", showSources);
    fitBoard();
  }});

  function clearModifierPeeks() {{
    vp.setAttribute("data-peek-sources", "0");
    if (frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
  }}

  document.addEventListener("keydown", function (ev) {{
    if (signoffModal && signoffModal.open) return;
    if (swarmModal && swarmModal.open) return;
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Shift" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {{
      if (!showSources) vp.setAttribute("data-peek-sources", "1");
      return;
    }}
    if (ev.key === "Control" && !ev.shiftKey && !ev.metaKey && !ev.altKey) {{
      if (!ev.repeat && !frontierPeek) {{
        frontierPeek = true;
        renderHighlight();
      }}
      return;
    }}
    if (frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (ev.key === "Escape" && pinnedId) {{ pinnedId = null; hoveredId = null; renderHighlight(); }}
    else if (ev.key === "0") {{ fitBoard(); }}
    else if (ev.key === "/") {{ if (findInput) {{ ev.preventDefault(); findInput.focus(); findInput.select(); }} }}
    else if (ev.key === "f" || ev.key === "F") {{ if (frontierBtn) frontierBtn.click(); }}
    else if (ev.key === "v" || ev.key === "V") {{ if (signoffBtn) signoffBtn.click(); }}
    else if (ev.key === "s" || ev.key === "S") {{ if (sourcesBtn) sourcesBtn.click(); }}
  }});
  document.addEventListener("keyup", function (ev) {{
    if (ev.key === "Shift") {{
      vp.setAttribute("data-peek-sources", "0");
    }} else if (ev.key === "Control" && frontierPeek) {{
      frontierPeek = false;
      renderHighlight();
    }}
  }});
  window.addEventListener("blur", clearModifierPeeks);

  fitBoard();
  try {{
    var rawRestore = sessionStorage.getItem(RESTORE_KEY);
    if (rawRestore) {{
      sessionStorage.removeItem(RESTORE_KEY);
      var st = JSON.parse(rawRestore);
      if (st && st.showSources && sourcesBtn) {{
        showSources = true;
        vp.setAttribute("data-show-sources", "1");
        sourcesBtn.setAttribute("aria-pressed", "true");
        sourcesBtn.classList.add("primary");
        fitBoard();
      }}
      if (st && st.pinnedId && DATA.nodes[st.pinnedId]) {{
        pinnedId = st.pinnedId;
        renderHighlight();
      }} else if (st && st.frontierOnly && frontierBtn) {{
        frontierOnly = true;
        frontierBtn.setAttribute("aria-pressed", "true");
        frontierBtn.classList.add("primary");
        renderHighlight();
      }} else if (st && st.signoffOnly && signoffBtn) {{
        signoffOnly = true;
        signoffBtn.setAttribute("aria-pressed", "true");
        signoffBtn.classList.add("primary");
        renderHighlight();
      }}
    }}
  }} catch (e) {{}}
  // ---- Single-wave Swarm the Frontier UI controller ----
  var swarmBtn = document.getElementById("cb-swarm-btn");
  var swarmModal = document.getElementById("cb-swarm-modal");
  var swarmModalClose = document.getElementById("cb-swarm-modal-close");
  var swarmCancelModal = document.getElementById("cb-swarm-cancel-modal");
  var swarmForm = document.getElementById("cb-swarm-form");
  var swarmLaunchBtn = document.getElementById("cb-swarm-launch-btn");
  var swarmErr = document.getElementById("cb-swarm-err");
  var swarmDrawer = document.getElementById("cb-swarm-drawer");
  var swarmStatusLbl = document.getElementById("cb-swarm-status-lbl");
  var swarmChips = document.getElementById("cb-swarm-chips");
  var swarmCancelRunBtn = document.getElementById("cb-swarm-cancel-run");
  var swarmRefreshBtn = document.getElementById("cb-swarm-refresh-btn");
  var swarmDismissBtn = document.getElementById("cb-swarm-dismiss-btn");
  var swarmLogPane = document.getElementById("cb-swarm-log-pane");
  var swarmLogCard = document.getElementById("cb-swarm-log-card");
  var swarmLogSummary = document.getElementById("cb-swarm-log-summary");
  var swarmLandBtn = document.getElementById("cb-swarm-land-btn");
  var swarmDiscardBtn = document.getElementById("cb-swarm-discard-btn");
  var swarmLogClose = document.getElementById("cb-swarm-log-close");
  var swarmLogPre = document.getElementById("cb-swarm-log");

  var swarmRun = DATA.swarmRun || null;
  var swarmPollTimer = null;
  var swarmSelectedKey = null;
  var swarmEs = null;
  var swarmWasActive = !!(swarmRun && swarmRun.active);

  var SWARM_PHASE_LBL = {{
    queued: "Queued",
    falsifying: "Falsifying",
    developing: "Developing",
    checking: "Checking",
    refereeing: "Refereeing",
    passed: "Passed",
    landed: "Landed",
    gap: "Gap",
    falsified: "Falsified",
    conflict: "Conflict",
    failed: "Failed",
    cancelled: "Cancelled"
  }};
  function swarmPhaseTone(phase) {{
    if (phase === "landed" || phase === "passed") return "success";
    if (phase === "gap" || phase === "conflict") return "warning";
    if (phase === "falsified" || phase === "failed") return "error";
    if (phase === "cancelled" || phase === "queued") return "muted";
    return "primary";
  }}
  function isSwarmPhaseActive(phase) {{
    return phase === "queued" || phase === "falsifying" || phase === "developing" || phase === "checking" || phase === "refereeing";
  }}

  function closeSwarmStream() {{
    if (swarmEs) {{
      try {{ swarmEs.close(); }} catch (_) {{}}
      swarmEs = null;
    }}
  }}

  function openSwarmLog(cardObj) {{
    if (!swarmRun || !cardObj || !swarmLogPane || !swarmLogPre) return;
    var same = swarmSelectedKey === cardObj.key && !swarmLogPane.hidden && swarmEs;
    swarmSelectedKey = cardObj.key;
    swarmLogPane.hidden = false;
    if (swarmLogCard) swarmLogCard.textContent = cardObj.title + " (" + cardObj.key + ")";
    if (swarmLogSummary) {{
      var lbl = SWARM_PHASE_LBL[cardObj.phase] || cardObj.phase;
      swarmLogSummary.textContent = lbl + (cardObj.summary ? " · " + cardObj.summary : "");
    }}
    if (swarmLandBtn) swarmLandBtn.hidden = !cardObj.can_land;
    if (swarmDiscardBtn) swarmDiscardBtn.hidden = !cardObj.can_discard;
    if (!same) {{
      closeSwarmStream();
      swarmLogPre.textContent = "";
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/stream/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      swarmEs = new EventSource(url);
      swarmEs.onmessage = function (ev) {{
        swarmLogPre.textContent += ev.data + "\n";
        swarmLogPre.scrollTop = swarmLogPre.scrollHeight;
      }};
      swarmEs.onerror = function () {{ closeSwarmStream(); }};
    }}
  }}

  function renderSwarmState(run) {{
    swarmRun = run;
    Object.keys(cardElByKey).forEach(function (ck) {{
      var el = cardElByKey[ck];
      el.classList.remove("is-swarm-active");
      var pill = el.querySelector(".cb-swarm-pill");
      if (pill) {{ pill.hidden = true; pill.textContent = ""; pill.className = "cb-swarm-pill"; }}
    }});

    if (!swarmDrawer) return;
    if (!run || !run.cards || !run.cards.length) {{
      swarmDrawer.hidden = true;
      closeSwarmStream();
      return;
    }}
    swarmDrawer.hidden = false;

    var doneCt = 0, landedCt = 0, gapCt = 0;
    var selectedCardObj = null;
    if (swarmChips) swarmChips.innerHTML = "";
    run.cards.forEach(function (c) {{
      var active = isSwarmPhaseActive(c.phase);
      if (!active) doneCt++;
      if (c.phase === "landed") landedCt++;
      if (c.phase === "gap" || c.phase === "conflict") gapCt++;
      if (c.key === swarmSelectedKey) selectedCardObj = c;

      var tone = swarmPhaseTone(c.phase);
      var lbl = SWARM_PHASE_LBL[c.phase] || c.phase;
      var el = cardElByKey[c.key];
      if (el) {{
        el.classList.toggle("is-swarm-active", active);
        var pill = el.querySelector(".cb-swarm-pill");
        if (pill) {{
          pill.hidden = false;
          pill.className = "cb-swarm-pill tone-" + tone;
          pill.textContent = active && c.step > 0 ? (lbl + " " + c.step + "/" + c.max_steps) : lbl;
        }}
      }}
      if (swarmChips) {{
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "cb-swarm-chip tone-" + tone + (c.key === swarmSelectedKey ? " active" : "");
        btn.setAttribute("title", c.title + (c.summary ? " — " + c.summary : ""));
        btn.textContent = c.card + " · " + lbl;
        btn.addEventListener("click", function () {{
          openSwarmLog(c);
          renderSwarmState(swarmRun);
        }});
        swarmChips.appendChild(btn);
      }}
    }});

    if (swarmStatusLbl) {{
      if (run.active) {{
        swarmStatusLbl.textContent = "Swarm active · " + doneCt + "/" + run.cards.length + " done";
      }} else {{
        var parts = [];
        if (landedCt > 0) parts.push(landedCt + " landed");
        if (gapCt > 0) parts.push(gapCt + " need attention");
        if (!parts.length) parts.push(doneCt + "/" + run.cards.length + " finished");
        swarmStatusLbl.textContent = "Swarm finished · " + parts.join(", ");
      }}
    }}
    if (swarmCancelRunBtn) swarmCancelRunBtn.hidden = !run.active;
    if (swarmRefreshBtn) swarmRefreshBtn.hidden = run.active;
    if (swarmDismissBtn) swarmDismissBtn.hidden = run.active;
    if (swarmBtn) swarmBtn.disabled = !!run.active;

    if (selectedCardObj && swarmLogPane && !swarmLogPane.hidden) {{
      if (swarmLogSummary) {{
        var slbl = SWARM_PHASE_LBL[selectedCardObj.phase] || selectedCardObj.phase;
        swarmLogSummary.textContent = slbl + (selectedCardObj.summary ? " · " + selectedCardObj.summary : "");
      }}
      if (swarmLandBtn) swarmLandBtn.hidden = !selectedCardObj.can_land;
      if (swarmDiscardBtn) swarmDiscardBtn.hidden = !selectedCardObj.can_discard;
    }}
    syncRefLights();
  }}

  function scheduleSwarmPoll() {{
    if (!DATA.liveRef) return;
    if (swarmPollTimer) {{ clearTimeout(swarmPollTimer); swarmPollTimer = null; }}
    if (swarmRun && swarmRun.active) {{
      swarmPollTimer = setTimeout(pollSwarmStatus, 2000);
    }}
  }}

  function pollSwarmStatus() {{
    if (!DATA.liveRef) return;
    if (document.hidden) {{ scheduleSwarmPoll(); return; }}
    fetch("/api/swarm/status", {{ headers: {{ "Accept": "application/json" }}, cache: "no-store" }})
      .then(function (r) {{ return r.ok ? r.json() : null; }})
      .then(function (data) {{
        if (!data) return;
        var next = data.run || null;
        var justFinished = swarmWasActive && next && !next.active;
        swarmWasActive = !!(next && next.active);
        renderSwarmState(next);
        if (justFinished && next.cards && next.cards.some(function (c) {{ return c.phase === "landed"; }})) {{
          if (!(signoffModal && signoffModal.open) && !(swarmModal && swarmModal.open)) {{
            saveRestoreState();
            window.location.reload();
            return;
          }}
        }}
      }})
      .catch(function () {{}})
      .finally(scheduleSwarmPoll);
  }}

  if (swarmBtn && swarmModal) {{
    swarmBtn.addEventListener("click", function () {{
      if (swarmErr) swarmErr.hidden = true;
      if (typeof swarmModal.showModal === "function") swarmModal.showModal();
    }});
    if (swarmModalClose) swarmModalClose.addEventListener("click", function () {{ swarmModal.close(); }});
    if (swarmCancelModal) swarmCancelModal.addEventListener("click", function () {{ swarmModal.close(); }});
    swarmModal.addEventListener("click", function (ev) {{
      if (ev.target === swarmModal) swarmModal.close();
    }});
  }}
  if (swarmForm) {{
    swarmForm.addEventListener("submit", function (ev) {{
      ev.preventDefault();
      var checked = Array.from(swarmForm.querySelectorAll("input[name='swarm_target']:checked")).map(function (cb) {{
        var parts = cb.value.split("/");
        return {{ thread: parts[0], card: parts.slice(1).join("/") }};
      }});
      if (!checked.length) {{
        if (swarmErr) {{ swarmErr.textContent = "Select at least one frontier claim."; swarmErr.hidden = false; }}
        return;
      }}
      if (swarmErr) swarmErr.hidden = true;
      if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = true; swarmLaunchBtn.textContent = "Launching…"; }}
      var payload = {{
        targets: checked,
        dev_driver: document.getElementById("cb-swarm-dev").value,
        referee_driver: document.getElementById("cb-swarm-ref").value,
        dev_effort: document.getElementById("cb-swarm-dev-eff").value,
        referee_effort: document.getElementById("cb-swarm-ref-eff").value,
        max_steps: parseInt(document.getElementById("cb-swarm-steps").value, 10) || 3,
        concurrency: parseInt(document.getElementById("cb-swarm-conc").value, 10) || 3,
        auto_land: !!document.getElementById("cb-swarm-autoland").checked
      }};
      fetch("/api/swarm/start", {{
        method: "POST",
        headers: {{
          "Content-Type": "application/json",
          "X-Autocrank-Csrf": DATA.csrf
        }},
        body: JSON.stringify(payload)
      }})
        .then(function (r) {{
          return r.json().then(function (j) {{ return {{ ok: r.ok, body: j }}; }});
        }})
        .then(function (res) {{
          if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = "Launch swarm"; }}
          if (!res.ok) {{
            if (swarmErr) {{ swarmErr.textContent = (res.body && res.body.error) || "Failed to start swarm."; swarmErr.hidden = false; }}
            return;
          }}
          if (swarmModal && swarmModal.open) swarmModal.close();
          swarmWasActive = true;
          renderSwarmState(res.body);
          if (res.body && res.body.cards && res.body.cards.length) {{
            openSwarmLog(res.body.cards[0]);
            renderSwarmState(res.body);
          }}
          scheduleSwarmPoll();
        }})
        .catch(function (err) {{
          if (swarmLaunchBtn) {{ swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = "Launch swarm"; }}
          if (swarmErr) {{ swarmErr.textContent = "Launch failed: " + err; swarmErr.hidden = false; }}
        }});
    }});
  }}
  if (swarmCancelRunBtn) {{
    swarmCancelRunBtn.addEventListener("click", function () {{
      if (!swarmRun) return;
      swarmCancelRunBtn.disabled = true;
      fetch("/api/swarm/" + encodeURIComponent(swarmRun.id) + "/cancel", {{
        method: "POST",
        headers: {{ "X-Autocrank-Csrf": DATA.csrf }}
      }})
        .then(function (r) {{ return r.ok ? r.json() : null; }})
        .then(function (next) {{
          swarmCancelRunBtn.disabled = false;
          if (next) renderSwarmState(next);
        }})
        .catch(function () {{ swarmCancelRunBtn.disabled = false; }});
    }});
  }}
  if (swarmRefreshBtn) {{
    swarmRefreshBtn.addEventListener("click", function () {{
      saveRestoreState();
      window.location.reload();
    }});
  }}
  if (swarmDismissBtn) {{
    swarmDismissBtn.addEventListener("click", function () {{
      fetch("/api/swarm/dismiss", {{
        method: "POST",
        headers: {{ "X-Autocrank-Csrf": DATA.csrf }}
      }})
        .then(function () {{
          swarmSelectedKey = null;
          if (swarmLogPane) swarmLogPane.hidden = true;
          renderSwarmState(null);
        }})
        .catch(function () {{}});
    }});
  }}
  if (swarmLogClose && swarmLogPane) {{
    swarmLogClose.addEventListener("click", function () {{
      swarmLogPane.hidden = true;
      closeSwarmStream();
      renderSwarmState(swarmRun);
    }});
  }}
  if (swarmLandBtn) {{
    swarmLandBtn.addEventListener("click", function () {{
      if (!swarmRun || !swarmSelectedKey) return;
      var cardObj = swarmRun.cards.find(function (c) {{ return c.key === swarmSelectedKey; }});
      if (!cardObj) return;
      swarmLandBtn.disabled = true;
      swarmLandBtn.textContent = "Landing…";
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/land/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      fetch(url, {{ method: "POST", headers: {{ "X-Autocrank-Csrf": DATA.csrf }} }})
        .then(function (r) {{ return r.json().then(function (j) {{ return {{ ok: r.ok, body: j }}; }}); }})
        .then(function (res) {{
          swarmLandBtn.disabled = false;
          swarmLandBtn.textContent = "Land branch";
          if (res.ok) {{
            renderSwarmState(res.body);
            saveRestoreState();
            window.location.reload();
          }} else if (res.body && res.body.run) {{
            renderSwarmState(res.body.run);
          }}
        }})
        .catch(function () {{
          swarmLandBtn.disabled = false;
          swarmLandBtn.textContent = "Land branch";
        }});
    }});
  }}
  if (swarmDiscardBtn) {{
    swarmDiscardBtn.addEventListener("click", function () {{
      if (!swarmRun || !swarmSelectedKey) return;
      var cardObj = swarmRun.cards.find(function (c) {{ return c.key === swarmSelectedKey; }});
      if (!cardObj) return;
      swarmDiscardBtn.disabled = true;
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/discard/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      fetch(url, {{ method: "POST", headers: {{ "X-Autocrank-Csrf": DATA.csrf }} }})
        .then(function (r) {{ return r.ok ? r.json() : null; }})
        .then(function (next) {{
          swarmDiscardBtn.disabled = false;
          if (next) renderSwarmState(next);
        }})
        .catch(function () {{ swarmDiscardBtn.disabled = false; }});
    }});
  }}

  syncRefLights();
  scheduleRefPoll();
  if (swarmRun) {{
    renderSwarmState(swarmRun);
    scheduleSwarmPoll();
  }}
  window.addEventListener("resize", fitBoard);
}})();
</script>"##,
        n_threads = ws.threads.len(),
        cc = layout.card_count,
        ec = layout.edge_count,
        bc = layout.blocker_count,
        fc = layout.frontier_count,
    );

    let title = if is_workspace {
        format!("Crank Board — {} (all threads)", ws.config.name)
    } else {
        format!("Crank Board — {}", active_thread.slug)
    };
    page_shell(
        ws,
        active_thread,
        "graph",
        &title,
        mode,
        csrf_token,
        &body_inner,
    )
}
