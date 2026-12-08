use super::shell::{AccessMode, badge_class, page_shell};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::graph::{GraphScope, build_dag_layout};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::model::CardKind;
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

/// Optional live controls passed to the Crank Board in local-edit mode.
pub struct GraphLiveControls<'a> {
    pub drivers: &'a DriversFile,
    pub active_referees: &'a BTreeMap<String, String>,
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
    let default_ref_driver = if live_ctx.is_some() {
        crate::settings::load_effective_settings(ws).default_referee_driver
    } else {
        None
    };
    let active_refs = live_ctx.as_ref().map(|ctx| ctx.active_referees);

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
        let can_referee = n.node_kind == "card" && n.card_kind != Some(CardKind::Definition);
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
                "frontierRank": n.frontier_rank,
                "frontierAction": n.frontier_action,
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
        let bcls = badge_class(n.tone);

        if n.node_kind == "source" {
            nodes_html.push_str(&format!(
                r#"<div class="cb-node cb-source tone-{bcls}" data-id="{id_esc}" data-role="source" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-node-top">
    <span class="scope-pill">SRC</span>
    <span class="badge {bcls}">{st}</span>
  </div>
  <a class="cb-card-link cb-src-title" href="{href_esc}">{title_esc}</a>
</div>"#,
                w = n.w,
                h = n.h,
                st = escape_html(&n.state_label),
            ));
        } else {
            let mut ncls = format!("cb-node cb-card tone-{bcls}");
            if n.is_external {
                ncls.push_str(" is-external");
            }
            if n.frontier_rank.is_some() {
                ncls.push_str(" is-frontier");
            }
            if n.statement_lock_broken {
                ncls.push_str(" is-lock-broken");
            }
            let is_ref_running = active_refs.is_some_and(|m| m.contains_key(&card_key));
            if is_ref_running {
                ncls.push_str(" is-ref-running");
            }
            let card_key_esc = escape_html(&card_key);
            let kind_pill = n
                .card_kind
                .and_then(|k| k.short_badge())
                .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
                .unwrap_or_default();
            let thread_pill = if n.is_external {
                format!(
                    r#"<span class="scope-pill">{}/</span>"#,
                    escape_html(&n.thread)
                )
            } else {
                String::new()
            };
            let frontier_pill = n
                .frontier_rank
                .map(|r| format!(r#"<span class="cb-frontier-pill">NEXT #{r}</span>"#))
                .unwrap_or_default();
            let lock_pill = if n.statement_lock_broken {
                r#"<span class="lock-pill broken" title="Statement lock broken">LOCK!</span>"#
            } else if n.statement_locked {
                r#"<span class="lock-pill" title="Statement locked">LOCK</span>"#
            } else {
                ""
            };
            let blocker_pill = if n.blockers.is_empty() {
                String::new()
            } else {
                let b_word = if n.blockers.len() == 1 {
                    "blocker"
                } else {
                    "blockers"
                };
                format!(
                    r#"<span class="cb-blocker-ct">{} {b_word}</span>"#,
                    n.blockers.len()
                )
            };

            nodes_html.push_str(&format!(
                r#"<div class="{ncls}" data-id="{id_esc}" data-card-key="{card_key_esc}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-node-top">
    <div class="cb-node-tags">{thread_pill}{kind_pill}{frontier_pill}</div>
    <span class="cb-node-hash tabular"><span class="cb-ref-light" title="Referee running" aria-label="Referee running"></span>{lock_pill}{hash}</span>
  </div>
  <a class="cb-card-link cb-card-title" href="{href_esc}">{title_esc}</a>
  <div class="cb-node-foot">
    <span class="badge {bcls}">{st}</span>
    {blocker_pill}
  </div>
</div>"#,
                w = n.w,
                h = n.h,
                hash = escape_html(&n.short_hash),
                st = escape_html(&n.state_label),
            ));
        }
    }

    let empty_refs: BTreeMap<String, String> = BTreeMap::new();
    let payload = serde_json::json!({
        "nodes": meta_map,
        "liveRef": live_ctx.is_some(),
        "hasRunnableDriver": !runnable.is_empty(),
        "activeReferees": active_refs.unwrap_or(&empty_refs),
        "csrf": if live_ctx.is_some() { csrf_token } else { "" },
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

    let scope_thread_cls = if !is_workspace { " active" } else { "" };
    let scope_all_cls = if is_workspace { " active" } else { "" };
    let src_btn = if layout.source_count > 0 {
        format!(
            r#"<button type="button" id="cb-sources-btn" aria-pressed="false" title="Toggle library source &amp; excerpt provenance column (S)">Sources ({})</button>"#,
            layout.source_count
        )
    } else {
        String::new()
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
      <span class="small muted tabular cb-stats">{cc} cards &middot; {ec} deps &middot; {bc} with blockers &middot; {fc} on frontier</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="cb-find" class="cb-find" list="cb-card-list" placeholder="Jump to card... (/)" aria-label="Jump to card" />
      <datalist id="cb-card-list">{datalist_opts}</datalist>
      <button type="button" id="cb-frontier-btn" aria-pressed="false" title="Highlight &amp; frame unblocked next-step frontier (F)">Frontier ({fc})</button>
      {src_btn}
      <div class="seg" role="group" aria-label="Zoom controls">
        <button type="button" id="cb-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="cb-zoom-fit" title="Fit board to view (0)">Fit</button>
        <button type="button" id="cb-zoom-in" title="Zoom in">+</button>
      </div>
      <span id="cb-zoom-pct" class="small muted tabular" style="min-width:40px;text-align:right">100%</span>
    </div>
  </div>
  <div id="cb-viewport" class="cb-viewport" data-show-sources="0">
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
      <span class="cb-legend-hint">Click title to open &middot; click card body for cone &amp; blast radius</span>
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
        <button type="button" id="cb-insp-clear">Clear</button>
        <a id="cb-insp-open" class="btn primary" href="#">Open card &rarr;</a>
      </div>
    </div>
  </div>
</div>
<script>
(function () {{
  var DATA = {payload_json};
  var vp = document.getElementById("cb-viewport");
  var stage = document.getElementById("cb-stage");
  var zoomPct = document.getElementById("cb-zoom-pct");
  var frontierBtn = document.getElementById("cb-frontier-btn");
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
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var pinnedId = null;
  var hoveredId = null;
  var runningRefs = Object.assign(Object.create(null), DATA.activeReferees || {{}});
  var startingKey = null;
  var pollTimer = null;
  var RESTORE_KEY = "autocrank-board-restore:" + window.location.pathname;

  var nodeEls = Array.from(stage.querySelectorAll(".cb-node"));
  var edgeEls = Array.from(stage.querySelectorAll(".cb-edge"));
  var nodeById = Object.create(null);
  var cardElByKey = Object.create(null);
  nodeEls.forEach(function (el) {{
    nodeById[el.getAttribute("data-id")] = el;
    var ck = el.getAttribute("data-card-key");
    if (ck) cardElByKey[ck] = el;
  }});

  function syncInspRef(info) {{
    if (!inspRefWrap || !DATA.liveRef) return;
    if (!info || !info.canReferee || !info.cardKey) {{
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

  function syncRefLights() {{
    Object.keys(cardElByKey).forEach(function (ck) {{
      cardElByKey[ck].classList.toggle("is-ref-running", !!runningRefs[ck]);
    }});
    var activeId = pinnedId || hoveredId;
    syncInspRef(activeId ? DATA.nodes[activeId] : null);
  }}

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
        if (finishedAny) {{
          try {{
            sessionStorage.setItem(RESTORE_KEY, JSON.stringify({{
              pinnedId: pinnedId,
              frontierOnly: frontierOnly,
              showSources: showSources
            }}));
          }} catch (e) {{}}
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
    fitBounds(showSources ? DATA.allBounds : DATA.cardBounds, 1.15);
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
    pinnedId = id;
    frontierOnly = false;
    if (frontierBtn) {{ frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("primary"); }}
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
      syncInspRef(info);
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
      syncInspRef(null);
    }} else {{
      nodeEls.forEach(function (el) {{
        el.classList.remove("is-selected", "cone-up", "cone-down", "is-dim");
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
      syncInspRef(null);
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
      if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-card-link")) {{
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
      syncInspRef(info);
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
  if (frontierBtn) frontierBtn.addEventListener("click", function () {{
    frontierOnly = !frontierOnly;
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
    sourcesBtn.setAttribute("aria-pressed", showSources ? "true" : "false");
    sourcesBtn.classList.toggle("primary", showSources);
    fitBoard();
  }});

  document.addEventListener("keydown", function (ev) {{
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Escape" && pinnedId) {{ pinnedId = null; hoveredId = null; renderHighlight(); }}
    else if (ev.key === "0") {{ fitBoard(); }}
    else if (ev.key === "/") {{ if (findInput) {{ ev.preventDefault(); findInput.focus(); findInput.select(); }} }}
    else if (ev.key === "f" || ev.key === "F") {{ if (frontierBtn) frontierBtn.click(); }}
    else if (ev.key === "s" || ev.key === "S") {{ if (sourcesBtn) sourcesBtn.click(); }}
  }});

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
      }}
    }}
  }} catch (e) {{}}
  syncRefLights();
  scheduleRefPoll();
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
