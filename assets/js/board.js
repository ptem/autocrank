(function () {
  var rawDataEl = document.getElementById("cb-board-data");
  if (!rawDataEl) return;
  var DATA;
  try { DATA = JSON.parse(rawDataEl.textContent || "{}"); } catch (_) { return; }
  var swarmApi = null;
  var vp = document.getElementById("cb-viewport");
  var stage = document.getElementById("cb-stage");
  var svgEl = stage ? stage.querySelector(".cb-svg") : null;
  var staticEdgesG = document.getElementById("cb-static-edges");
  var stackEdgesG = document.getElementById("cb-stack-edges");
  var srcFramesEl = document.getElementById("cb-src-frames");
  var nodesWrap = stage ? stage.querySelector(".cb-nodes") : null;
  var zoomPct = document.getElementById("cb-zoom-pct");
  var frontierBtn = document.getElementById("cb-frontier-btn");
  var signoffBtn = document.getElementById("cb-signoff-btn");
  var sourcesBtn = document.getElementById("cb-sources-btn");
  var deadBtn = document.getElementById("cb-dead-btn");
  var deadLayerEl = document.getElementById("cb-dead-layer");
  var deadUnattachedEl = document.getElementById("cb-dead-unattached");
  var inspLegend = document.getElementById("cb-insp-legend");
  var inspDetail = document.getElementById("cb-insp-detail");
  var inspBadge = document.getElementById("cb-insp-badge");
  var inspPrio = document.getElementById("cb-insp-prio");
  var inspTitle = document.getElementById("cb-insp-title");
  var inspRef = document.getElementById("cb-insp-ref");
  var inspCounts = document.getElementById("cb-insp-counts");
  var inspBlockers = document.getElementById("cb-insp-blockers");
  var inspOpen = document.getElementById("cb-insp-open");
  var inspRefWrap = document.getElementById("cb-insp-ref-wrap");
  var inspDriver = document.getElementById("cb-insp-driver");
  var inspRefBtn = document.getElementById("cb-insp-ref-btn");
  var inspCopyPrompt = document.getElementById("cb-insp-copy-prompt");
  var inspRefLive = document.getElementById("cb-insp-ref-live");
  var inspCookBtn = document.getElementById("cb-insp-cook-btn");
  var inspSignoffBtn = document.getElementById("cb-insp-signoff-btn");
  var previewBtn = document.getElementById("cb-preview-btn");
  var previewDrawer = document.getElementById("cb-preview-drawer");
  var drawerSash = document.getElementById("cb-drawer-sash");
  var signoffModal = document.getElementById("cb-signoff-modal");
  var modalTitle = document.getElementById("cb-modal-title");
  var modalBody = document.getElementById("cb-modal-body");
  var modalClose = document.getElementById("cb-modal-close");
  var refLogModal = document.getElementById("cb-ref-log-modal");
  var refLogTitle = document.getElementById("cb-ref-log-title");
  var refLogStatus = document.getElementById("cb-ref-log-status");
  var refLogOpen = document.getElementById("cb-ref-log-open");
  var refLogClose = document.getElementById("cb-ref-log-close");
  var refLogPre = document.getElementById("cb-ref-log-pre");
  var refLogEs = null;
  var refLogJobId = null;
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var frontierPeek = false;
  var boardReloadPending = false;
  var pinnedId = null;
  var hoveredId = null;
  var previewOpen = false;
  var previewH = 220;
  try {
    var savedPh = parseInt(localStorage.getItem("autocrank_board_preview_h") || "", 10);
    if (!isNaN(savedPh) && savedPh >= 120 && savedPh <= 460) previewH = savedPh;
  } catch (e) {}
  var previewCache = Object.create(null);
  var previewLoadedId = null;
  var runningRefs = Object.assign(Object.create(null), DATA.activeReferees || {});
  var runningDetails = Object.assign(Object.create(null), DATA.activeRefDetails || {});
  var origCardChips = Object.create(null);
  var startingKey = null;
  var pollTimer = null;
  var RESTORE_KEY = "autocrank-board-restore:" + window.location.pathname;
  var baseStageH = parseFloat(stage.style.height) || 400;

  var showDead = false;
  var openDeadSkirtCardId = null;
  var openUnattachedDead = false;

  function saveRestoreState() {
    try {
      sessionStorage.setItem(RESTORE_KEY, JSON.stringify({
        pinnedId: pinnedId,
        frontierOnly: frontierOnly,
        showSources: showSources,
        showDead: showDead,
        previewOpen: previewOpen
      }));
    } catch (e) {}
  }

  function isSwarmLogVisible() {
    return !!(swarmApi && swarmApi.isLogsOpen());
  }

  function hasBlockingOverlay() {
    return !!(
      (signoffModal && signoffModal.open)
      || (swarmApi && swarmApi.isModalOpen())
      || (refLogModal && refLogModal.open)
      || isSwarmLogVisible()
    );
  }

  function flushPendingBoardReload() {
    if (boardReloadPending && !hasBlockingOverlay()) {
      boardReloadPending = false;
      saveRestoreState();
      window.location.reload();
    }
  }

  function scheduleOrRunBoardReload() {
    if (!hasBlockingOverlay()) {
      boardReloadPending = false;
      saveRestoreState();
      window.location.reload();
      return true;
    }
    boardReloadPending = true;
    return false;
  }

  var nodeEls = [];
  var edgeEls = [];
  var nodeById = Object.create(null);
  var cardElByKey = Object.create(null);
  var activeStackForChild = Object.create(null);
  var expandedSources = Object.create(null);
  var scrollGroupMeta = Object.create(null);
  var groupScrollTop = Object.create(null);
  var MAX_VISIBLE_EXCERPTS = 5;
  var SRC_ITEM_H = 66;
  var SRC_ITEM_GAP = 6;
  var SRC_BODY_PAD = 6;
  var SRC_BAR_H = 24;
  var SRC_FRAME_W = 232;

  function refreshNodeAndEdgeIndex() {
    nodeEls = Array.from(stage.querySelectorAll(".cb-node"));
    edgeEls = Array.from(stage.querySelectorAll(".cb-edge")).filter(function (el) {
      return el.style.display !== "none";
    });
    nodeById = Object.create(null);
    nodeEls.forEach(function (el) {
      var id = el.getAttribute("data-id");
      if (id) nodeById[id] = el;
    });
  }

  function ensureNodeInView(el) {
    if (!el || !vp) return;
    var vr = vp.getBoundingClientRect();
    var nr = el.getBoundingClientRect();
    if (!vr.width || !vr.height || !nr.width || !nr.height) return;
    var pad = 28;
    if (nr.left >= vr.left + pad && nr.right <= vr.right - pad && nr.top >= vr.top + pad && nr.bottom <= vr.bottom - pad) {
      return;
    }
    var dx = 0, dy = 0;
    if (nr.left < vr.left + pad) dx = (vr.left + pad) - nr.left;
    else if (nr.right > vr.right - pad) dx = (vr.right - pad) - nr.right;
    if (nr.top < vr.top + pad) dy = (vr.top + pad) - nr.top;
    else if (nr.bottom > vr.bottom - pad) dy = (vr.bottom - pad) - nr.bottom;
    tx += dx;
    ty += dy;
    applyTransform();
  }

  function bindNodeInteractions(el) {
    if (el.getAttribute("data-cb-bound") === "1") return;
    el.setAttribute("data-cb-bound", "1");
    var id = el.getAttribute("data-id");
    el.addEventListener("focusin", function () {
      ensureNodeInView(el);
    });
    el.addEventListener("mouseenter", function () {
      if (!pinnedId) { hoveredId = id; renderHighlight(); }
    });
    el.addEventListener("mouseleave", function () {
      if (hoveredId === id) {
        hoveredId = null;
        if (!pinnedId) renderHighlight();
      }
    });
    el.addEventListener("click", function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest("[data-toggle-stack]")) return;
      ev.stopPropagation();
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-open-link")) {
        if (ev.shiftKey && !ev.metaKey && !ev.ctrlKey) {
          ev.preventDefault();
          var openHref = ev.target.closest("a.cb-open-link").getAttribute("href");
          if (openHref) {
            if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
            window.location = openHref;
          }
        } else if (!ev.metaKey && !ev.ctrlKey && !ev.altKey && ev.button === 0) {
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        }
        return;
      }
      if (ev.metaKey || ev.ctrlKey) {
        var metaLink = el.querySelector("a.cb-open-link");
        if (metaLink && metaLink.getAttribute("href")) {
          ev.preventDefault();
          window.open(metaLink.getAttribute("href"), "_blank", "noopener");
        }
        return;
      }
      if (ev.altKey) return;
      ev.preventDefault();
      closeDeadPopovers();
      if (pinnedId === id) {
        pinnedId = null;
        hoveredId = null;
      } else {
        pinnedId = id;
      }
      renderHighlight();
      if (showDead) renderDeadEnds();
      if (previewOpen) {
        if (pinnedId) loadPreviewForNode(pinnedId);
        else renderEmptyPreview();
      }
    });
    el.addEventListener("dblclick", function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest("[data-toggle-stack]")) return;
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-open-link")) return;
      ev.stopPropagation();
      var a = el.querySelector("a.cb-open-link");
      if (a && a.getAttribute("href")) {
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        window.location = a.getAttribute("href");
      }
    });
  }

  // Index initial cards
  Array.from(stage.querySelectorAll(".cb-node")).forEach(function (el) {
    bindNodeInteractions(el);
    var ck = el.getAttribute("data-card-key");
    if (ck) {
      cardElByKey[ck] = el;
      var sw = el.querySelector(".slot-status-wrap");
      if (sw) {
        var staticChip = el.getAttribute("data-static-chip");
        if (staticChip != null) {
          origCardChips[ck] = staticChip;
        } else if (!el.classList.contains("is-ref-running")) {
          origCardChips[ck] = sw.innerHTML;
        }
      }
    }
  });
  refreshNodeAndEdgeIndex();

  // ---- Layer -1 Collapsible Paper Stacks ----
  function escHtml(s) {
    return String(s || "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }
  function chevSvg() {
    return '<svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 3.5L10.5 8L6 12.5"/></svg>';
  }
  function statusChipHtml(tone, code) {
    var cls = tone === "err" ? "t-err" : (tone === "warn" ? "t-warn" : "t-mute");
    return '<span class="st-chip ' + cls + '"><span class="st-dot ' + tone + '"></span>' + (code ? '<span>' + escHtml(code) + '</span>' : '') + '</span>';
  }

  // Collect source groups in vertical layout order
  var sourceGroups = [];
  var sourceGroupById = Object.create(null);
  var sourceNodesOrdered = Object.keys(DATA.nodes)
    .filter(function (id) { return DATA.nodes[id].kind === "source"; })
    .sort(function (a, b) { return (DATA.nodes[a].y || 0) - (DATA.nodes[b].y || 0); });

  sourceNodesOrdered.forEach(function (id) {
    var info = DATA.nodes[id];
    var sid = info.sourceId || info.slug;
    var g = sourceGroupById[sid];
    if (!g) {
      g = {
        sid: sid,
        citation: info.sourceCitation || sid,
        blob: info.sourceBlob || "SRC",
        items: [],
        firstX: info.x || 0,
        firstY: info.y || 0
      };
      sourceGroupById[sid] = g;
      sourceGroups.push(g);
    }
    g.items.push(id);
  });

  var hasAnyMultiSource = sourceGroups.some(function (g) { return g.items.length >= 2; });
  if (hasAnyMultiSource) {
    sourceGroups.forEach(function (g) {
      if (g.items.length >= 2) {
        var hasSuspect = g.items.some(function (id) { return !!DATA.nodes[id].isSuspect; });
        expandedSources[g.sid] = !DATA.boardGroupSources || hasSuspect;
      }
    });
  }

  function summarizeSourceGroup(g) {
    var total = g.items.length;
    var ver = 0, susp = 0, todo = 0;
    var downMap = Object.create(null);
    var citeCards = Object.create(null);
    var directSignoff = 0;
    g.items.forEach(function (id) {
      var inf = DATA.nodes[id];
      if (inf.isSuspect || inf.statusTone === "err") susp++;
      else if (inf.statusTone === "ok") ver++;
      else todo++;
      (inf.downstream || []).forEach(function (d) { downMap[d] = true; });
      if (inf.statusTone !== "ok") directSignoff++;
    });
    (DATA.sourceEdges || []).forEach(function (se) {
      if (g.items.indexOf(se.from) !== -1) citeCards[se.to] = true;
    });
    var tone = "ok", code = "", stateLabel = "verified", badgeTone = "success";
    if (susp > 0) { tone = "err"; code = susp + " SUSP"; stateLabel = susp + " suspect"; badgeTone = "error"; }
    else if (todo > 0) { tone = "warn"; code = ver + "/" + total + " VER"; stateLabel = ver + "/" + total + " verified"; badgeTone = "warning"; }
    var downList = Object.keys(downMap);
    var blastCards = downList.filter(function (id) { return id.indexOf("card:") === 0; }).length;
    return {
      total: total, ver: ver, susp: susp, todo: todo,
      tone: tone, code: code, stateLabel: stateLabel, badgeTone: badgeTone,
      downstream: downList, blastCards: blastCards,
      citeCount: Object.keys(citeCards).length,
      directSignoff: directSignoff
    };
  }

  function updateScrollGroupEdges(sid) {
    var meta = scrollGroupMeta[sid];
    if (!meta || !meta.scrollEl) return;
    var sc = meta.scrollEl;
    var st = sc.scrollTop;
    groupScrollTop[sid] = st;
    if (meta.frameEl) {
      meta.frameEl.classList.toggle("has-scroll-top", st > 2);
      meta.frameEl.classList.toggle("has-scroll-bottom", st + sc.clientHeight < sc.scrollHeight - 2);
    }
    var minY = meta.bodyTop + 6;
    var maxY = meta.bodyBottom - 6;
    var x1 = meta.frameX + meta.frameW;
    meta.edgePaths.forEach(function (entry) {
      var childEl = meta.childEls[entry.from];
      var itemTop = childEl ? childEl.offsetTop : (SRC_BODY_PAD + entry.idx * (SRC_ITEM_H + SRC_ITEM_GAP));
      var rawY = meta.bodyTop + itemTop - st + SRC_ITEM_H * 0.5;
      var clipped = rawY < meta.bodyTop + 2 || rawY > meta.bodyBottom - 2;
      var y1 = Math.max(minY, Math.min(maxY, rawY));
      var x2 = entry.toNode.x;
      var y2 = entry.toNode.y + entry.toNode.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      entry.path.setAttribute("d", d);
      entry.path.classList.toggle("is-clipped-edge", clipped);
    });
  }

  function layoutSourceStacks() {
    if (!hasAnyMultiSource || !nodesWrap || !srcFramesEl || !stackEdgesG) return;

    // Hide static source edges once; dynamic <g id="cb-stack-edges"> renders all Layer -1 wires
    if (staticEdgesG) {
      Array.from(staticEdgesG.querySelectorAll(".edge-source")).forEach(function (p) {
        p.style.display = "none";
      });
    }
    // Reparent any excerpt nodes currently inside scroll containers back to nodesWrap before rebuilding
    Array.from(srcFramesEl.querySelectorAll(".cb-node.cb-source")).forEach(function (el) {
      el.classList.remove("is-in-scroll");
      nodesWrap.appendChild(el);
    });
    // Clear previous synthesized stack nodes, group frames, and stack edges
    Array.from(nodesWrap.querySelectorAll(".cb-src-stack-collapsed")).forEach(function (el) {
      el.remove();
    });
    srcFramesEl.innerHTML = "";
    stackEdgesG.innerHTML = "";
    activeStackForChild = Object.create(null);
    scrollGroupMeta = Object.create(null);

    var baseX = sourceGroups.length ? sourceGroups[0].firstX : 72;
    var curY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : 92;
    var geomById = Object.create(null);
    var dynEdges = [];
    var edgeSeen = Object.create(null);

    sourceGroups.forEach(function (g) {
      var sum = summarizeSourceGroup(g);
      var hasMulti = g.items.length >= 2;
      var expanded = !hasMulti || !!expandedSources[g.sid];

      if (hasMulti && !expanded) {
        var stackId = "stack:" + g.sid;
        var rect = { x: baseX, y: curY, w: 224, h: 76 };
        geomById[stackId] = rect;

        // Hide individual excerpt nodes while folded & derive live/static-safe source href
        var stackHref = "";
        g.items.forEach(function (cid) {
          activeStackForChild[cid] = stackId;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {
            if (!stackHref) {
              var ca = childEl.querySelector("a.cb-open-link");
              var rawH = ca ? (ca.getAttribute("href") || "") : "";
              if (rawH) {
                stackHref = rawH.replace(/\/e\/[^/?]+\/index\.html$/, "/index.html").replace(/\/e\/[^/?]+(?=(\?|$))/, "");
              }
            }
            childEl.classList.remove("is-in-scroll");
            childEl.hidden = true;
          }
          if (pinnedId === cid) pinnedId = stackId;
        });
        if (!stackHref) stackHref = "/library/" + encodeURIComponent(g.sid);

        // Register stack metadata in DATA.nodes
        DATA.nodes[stackId] = {
          kind: "stack",
          sourceId: g.sid,
          sourceCitation: g.citation,
          slug: g.sid,
          title: g.citation,
          state: sum.stateLabel,
          tone: sum.badgeTone,
          statusTone: sum.tone,
          isSuspect: sum.susp > 0,
          upstream: [],
          downstream: sum.downstream,
          blastCards: sum.blastCards,
          blockers: sum.susp > 0 ? ["Contains suspect excerpt — unfold stack to inspect."] : [],
          directSignoff: sum.directSignoff,
          inheritedSignoff: 0,
          href: stackHref,
          x: rect.x, y: rect.y, w: rect.w, h: rect.h
        };

        var stackEl = document.createElement("div");
        stackEl.className = "cb-node cb-source cb-src-stack-collapsed st-" + sum.tone + (sum.susp > 0 ? " is-suspect" : "");
        stackEl.setAttribute("role", "group");
        stackEl.setAttribute("data-id", stackId);
        stackEl.setAttribute("data-role", "source");
        stackEl.setAttribute("data-source-id", g.sid);
        stackEl.style.left = rect.x.toFixed(1) + "px";
        stackEl.style.top = rect.y.toFixed(1) + "px";
        stackEl.style.width = rect.w.toFixed(1) + "px";
        stackEl.style.height = rect.h.toFixed(1) + "px";
        stackEl.innerHTML =
          '<div class="slot-top">' +
            '<span class="slot-top-left">' +
              '<button type="button" class="cb-stack-chev" aria-expanded="false" data-toggle-stack="' + escHtml(g.sid) + '" title="Expand ' + sum.total + ' excerpts" aria-label="Expand excerpts">' + chevSvg() + '</button>' +
              '<span class="c-kind is-src">SRC &middot; ' + escHtml(g.blob) + '</span>' +
            '</span>' +
            '<span class="slot-top-right">' +
              '<span class="slot-status-wrap">' + statusChipHtml(sum.tone, sum.code) + '</span>' +
              '<a class="cb-open-link" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a>' +
            '</span>' +
          '</div>' +
          '<button type="button" class="cb-card-title slot-title-1" aria-pressed="false" style="padding-left:19px">' + escHtml(g.citation) + '</button>' +
          '<div class="slot-foot" style="padding-left:19px">' +
            '<span class="slot-foot-left mono t-sub">' + sum.total + ' excerpts &middot; click &rsaquo;</span>' +
            '<span class="slot-foot-right mono t-sub">' + sum.citeCount + (sum.citeCount === 1 ? ' use' : ' uses') + '</span>' +
          '</div>';
        var stackLink = stackEl.querySelector("a.cb-open-link");
        if (stackLink) stackLink.setAttribute("href", stackHref);
        nodesWrap.appendChild(stackEl);
        bindNodeInteractions(stackEl);

        // Deduplicated stack edges
        (DATA.sourceEdges || []).forEach(function (se) {
          if (g.items.indexOf(se.from) === -1) return;
          var key = stackId + "->" + se.to;
          if (edgeSeen[key]) return;
          edgeSeen[key] = true;
          var sev = sum.tone === "err" ? "edge-blocker" : (sum.tone === "warn" ? "edge-warn" : (sum.tone === "ok" ? "edge-clean" : "edge-muted"));
          dynEdges.push({ from: stackId, to: se.to, severity: sev, isSuspect: sum.susp > 0, groupSid: null });
        });

        curY += rect.h + 18;
      } else if (hasMulti) {
        // Expanded paper group frame (scrollable above MAX_VISIBLE_EXCERPTS with live-bending edges)
        var frameTop = curY;
        var naturalBodyH = g.items.length * SRC_ITEM_H + Math.max(0, g.items.length - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var maxBodyH = MAX_VISIBLE_EXCERPTS * SRC_ITEM_H + (MAX_VISIBLE_EXCERPTS - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var isScrollable = g.items.length > MAX_VISIBLE_EXCERPTS;
        var bodyH = isScrollable ? maxBodyH : naturalBodyH;
        var frameH = SRC_BAR_H + bodyH;

        var frameEl = document.createElement("div");
        frameEl.className = "cb-src-group-frame st-" + sum.tone + (sum.susp > 0 ? " has-suspect" : "") + (isScrollable ? " is-scrollable" : "");
        frameEl.setAttribute("data-source-id", g.sid);
        frameEl.style.left = baseX.toFixed(1) + "px";
        frameEl.style.top = frameTop.toFixed(1) + "px";
        frameEl.style.width = SRC_FRAME_W.toFixed(1) + "px";
        frameEl.style.height = frameH.toFixed(1) + "px";
        frameEl.innerHTML =
          '<button type="button" class="cb-src-group-bar" aria-expanded="true" data-toggle-stack="' + escHtml(g.sid) + '" title="Collapse ' + escHtml(g.citation) + '">' +
            '<span class="cb-src-group-bar-left">' +
              '<span class="cb-stack-chev is-open">' + chevSvg() + '</span>' +
              '<span class="cb-src-group-name">' + escHtml(g.citation) + '</span>' +
            '</span>' +
            statusChipHtml(sum.tone, sum.code) +
          '</button>' +
          '<div class="cb-src-group-scroll" style="height:' + bodyH.toFixed(1) + 'px"></div>';
        var scrollEl = frameEl.querySelector(".cb-src-group-scroll");
        var childEls = Object.create(null);
        var idxById = Object.create(null);
        var firstSuspectEl = null;

        g.items.forEach(function (cid, idx) {
          idxById[cid] = idx;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {
            childEl.hidden = false;
            childEl.classList.add("is-in-scroll");
            childEl.style.left = "";
            childEl.style.top = "";
            childEl.style.width = "";
            childEl.style.height = "";
            scrollEl.appendChild(childEl);
            childEls[cid] = childEl;
            if (!firstSuspectEl && childEl.classList.contains("is-suspect")) firstSuspectEl = childEl;
          }
          var estY = frameTop + SRC_BAR_H + SRC_BODY_PAD + idx * (SRC_ITEM_H + SRC_ITEM_GAP);
          geomById[cid] = { x: baseX, y: estY, w: SRC_FRAME_W, h: SRC_ITEM_H };
          if (DATA.nodes[cid]) {
            DATA.nodes[cid].x = baseX;
            DATA.nodes[cid].y = estY;
            DATA.nodes[cid].w = SRC_FRAME_W;
            DATA.nodes[cid].h = SRC_ITEM_H;
          }
        });

        srcFramesEl.appendChild(frameEl);
        if (typeof groupScrollTop[g.sid] === "number") {
          scrollEl.scrollTop = groupScrollTop[g.sid];
        } else if (firstSuspectEl && isScrollable) {
          scrollEl.scrollTop = Math.max(0, firstSuspectEl.offsetTop - SRC_BODY_PAD);
        }

        var meta = {
          sid: g.sid,
          frameEl: frameEl,
          scrollEl: scrollEl,
          frameX: baseX,
          frameY: frameTop,
          frameW: SRC_FRAME_W,
          frameH: frameH,
          bodyTop: frameTop + SRC_BAR_H,
          bodyBottom: frameTop + frameH,
          childEls: childEls,
          idxById: idxById,
          edgePaths: []
        };
        scrollGroupMeta[g.sid] = meta;

        var scrollRaf = 0;
        scrollEl.addEventListener("scroll", function () {
          if (scrollRaf) return;
          scrollRaf = window.requestAnimationFrame(function () {
            scrollRaf = 0;
            updateScrollGroupEdges(g.sid);
          });
        }, { passive: true });

        if (pinnedId === "stack:" + g.sid) pinnedId = g.items[0] || null;

        (DATA.sourceEdges || []).forEach(function (se) {
          if (g.items.indexOf(se.from) === -1) return;
          dynEdges.push({
            from: se.from,
            to: se.to,
            severity: se.severity,
            isSuspect: se.isSuspect,
            groupSid: g.sid
          });
        });
        curY = frameTop + frameH + 14;
      } else {
        // Single-excerpt source renders directly as a slip
        var cid = g.items[0];
        var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
        var rect = { x: baseX, y: curY, w: 224, h: 68 };
        geomById[cid] = rect;
        if (childEl) {
          childEl.classList.remove("is-in-scroll");
          childEl.hidden = false;
          childEl.style.left = rect.x.toFixed(1) + "px";
          childEl.style.top = rect.y.toFixed(1) + "px";
          childEl.style.width = rect.w.toFixed(1) + "px";
          childEl.style.height = rect.h.toFixed(1) + "px";
        }
        if (DATA.nodes[cid]) {
          DATA.nodes[cid].x = rect.x;
          DATA.nodes[cid].y = rect.y;
          DATA.nodes[cid].w = rect.w;
          DATA.nodes[cid].h = rect.h;
        }
        (DATA.sourceEdges || []).forEach(function (se) {
          if (se.from === cid) dynEdges.push({ from: se.from, to: se.to, severity: se.severity, isSuspect: se.isSuspect, groupSid: null });
        });
        curY += rect.h + 14;
      }
    });

    // Render live SVG Bézier curves in stage coordinates
    var svgNS = "http://www.w3.org/2000/svg";
    dynEdges.forEach(function (se) {
      var a = geomById[se.from];
      var b = DATA.nodes[se.to];
      if (!a || !b) return;
      var x1 = a.x + a.w, y1 = a.y + a.h * 0.5;
      var x2 = b.x, y2 = b.y + b.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      var p = document.createElementNS(svgNS, "path");
      var cls = "cb-edge " + se.severity + " edge-source" + (se.isSuspect ? " edge-suspect-source" : "");
      var marker = se.severity === "edge-blocker" ? "url(#cb-arr-blocker)"
                 : (se.severity === "edge-clean" ? "url(#cb-arr-clean)"
                 : (se.severity === "edge-warn" ? "url(#cb-arr-warn)" : "url(#cb-arr-muted)"));
      p.setAttribute("class", cls);
      p.setAttribute("data-from", se.from);
      p.setAttribute("data-to", se.to);
      p.setAttribute("d", d);
      p.setAttribute("marker-end", marker);
      stackEdgesG.appendChild(p);
      if (se.groupSid && scrollGroupMeta[se.groupSid]) {
        var gm = scrollGroupMeta[se.groupSid];
        gm.edgePaths.push({ path: p, from: se.from, toNode: b, idx: gm.idxById[se.from] || 0 });
      }
    });

    // Sync initial curved edge endpoints & top/bottom scroll shadow indicators
    Object.keys(scrollGroupMeta).forEach(function (sid) {
      updateScrollGroupEdges(sid);
    });

    // Expand stage height if unfolded stacks exceed base height and sync live allBounds
    var nextH = Math.max(baseStageH, curY + 96);
    stage.style.height = nextH.toFixed(1) + "px";
    if (svgEl) {
      var sw = parseFloat(svgEl.getAttribute("width")) || 800;
      svgEl.setAttribute("height", nextH.toFixed(1));
      svgEl.setAttribute("viewBox", "0 0 " + sw.toFixed(1) + " " + nextH.toFixed(1));
    }
    if (DATA.allBounds && DATA.cardBounds) {
      var minSrcY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : DATA.cardBounds.minY;
      DATA.allBounds.minY = Math.min(DATA.cardBounds.minY, minSrcY);
      DATA.allBounds.maxY = Math.max(DATA.cardBounds.maxY, curY + 24);
    }

    // Bind stack toggle buttons
    stage.querySelectorAll("[data-toggle-stack]").forEach(function (btn) {
      if (btn.getAttribute("data-stack-bound") === "1") return;
      btn.setAttribute("data-stack-bound", "1");
      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        ev.preventDefault();
        var sid = btn.getAttribute("data-toggle-stack");
        if (!sid) return;
        expandedSources[sid] = !expandedSources[sid];
        layoutSourceStacks();
        renderHighlight();
      });
    });

    refreshNodeAndEdgeIndex();
  }

  if (hasAnyMultiSource) {
    layoutSourceStacks();
  }

  // ---- Inline Expandable KaTeX Preview Drawer ----
  function previewUrlForNode(id, info) {
    if (!info) return null;
    var libTq = DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : "";
    if (info.kind === "card" || info.kind === "dead_end") {
      return "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/preview-drawer";
    }
    if (info.kind === "source" && info.sourceId && info.excerptSlug) {
      return "/library/" + encodeURIComponent(info.sourceId) + "/e/" + encodeURIComponent(info.excerptSlug) + "/preview-drawer" + libTq;
    }
    if ((info.kind === "source" || info.kind === "stack") && (info.sourceId || info.slug)) {
      return "/library/" + encodeURIComponent(info.sourceId || info.slug) + "/preview-drawer" + libTq;
    }
    return null;
  }

  function renderEmptyPreview() {
    if (!previewDrawer) return;
    previewLoadedId = null;
    previewDrawer.innerHTML =
      '<div class="cb-preview-math-col small muted">Select a card, paper stack, or excerpt to preview its statement and proof here.</div>' +
      '<div class="cb-preview-ctx-col"><div class="cb-prev-sec-lbl mono">ATTENTION &amp; CONTEXT</div><div class="small muted">No node selected.</div></div>';
  }

  var footerTabsEl = document.getElementById("cb-footer-tabs");
  var tabPreviewBtn = document.getElementById("cb-tab-preview");
  var tabLogsBtn = document.getElementById("cb-tab-logs");
  var tabLogsDot = document.getElementById("cb-tab-logs-dot");
  var tabLogsCount = document.getElementById("cb-tab-logs-count");
  var swarmBarMeta = document.getElementById("cb-swarm-bar-meta");
  var bottomTab = "preview";

  function syncBottomDrawer() {
    var swRun = swarmApi ? swarmApi.getRun() : null;
    var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
    var hasLogs = !!(swRun && swRun.cards && swRun.cards.length);
    if (!hasLogs && bottomTab === "logs") bottomTab = "preview";
    var showLogs = !!(previewOpen && bottomTab === "logs" && hasLogs && swDrawer);
    var showPrev = !!(previewOpen && !showLogs);
    if (previewDrawer) {
      previewDrawer.hidden = !showPrev;
      previewDrawer.classList.toggle("is-open", showPrev);
      if (showPrev) previewDrawer.style.height = previewH + "px";
    }
    if (swDrawer) {
      swDrawer.hidden = !showLogs;
      swDrawer.classList.toggle("is-open", showLogs);
      if (showLogs) swDrawer.style.height = previewH + "px";
    }
    if (swarmBarMeta) swarmBarMeta.hidden = !showLogs;
    if (inspLegend && inspDetail) {
      if (showLogs) {
        inspLegend.hidden = true;
        inspDetail.hidden = true;
      } else {
        var hasFocus = !!(pinnedId || hoveredId) && !!DATA.nodes[pinnedId || hoveredId];
        inspLegend.hidden = hasFocus;
        inspDetail.hidden = !hasFocus;
      }
    }
    if (previewBtn) {
      previewBtn.setAttribute("aria-expanded", previewOpen ? "true" : "false");
      previewBtn.classList.toggle("is-on", previewOpen);
    }
    if (footerTabsEl) footerTabsEl.hidden = !hasLogs;
    if (tabLogsCount) tabLogsCount.textContent = hasLogs ? String(swRun.cards.length) : "";
    if (tabLogsDot && hasLogs) {
      var tInfo = typeof window.autocrankClassifySwarm === "function" ? window.autocrankClassifySwarm(swRun) : null;
      tabLogsDot.className = "cb-tab-dot tone-" + (tInfo ? tInfo.tone : "live");
    }
    if (tabPreviewBtn) {
      var pAct = bottomTab !== "logs";
      tabPreviewBtn.classList.toggle("active", pAct);
      tabPreviewBtn.setAttribute("aria-selected", pAct ? "true" : "false");
    }
    if (tabLogsBtn) {
      var lAct = bottomTab === "logs";
      tabLogsBtn.classList.toggle("active", lAct);
      tabLogsBtn.setAttribute("aria-selected", lAct ? "true" : "false");
    }
    if (swarmApi) {
      swarmApi.setLogsOpen(showLogs);
      if (!showLogs) swarmApi.closeStream();
      if (typeof window.autocrankSyncSwarmIndicator === "function") {
        window.autocrankSyncSwarmIndicator(swRun);
      }
    }
  }

  function setPreviewOpen(open) {
    if (!previewDrawer || !previewBtn) return;
    previewOpen = !!open;
    if (previewOpen && bottomTab === "preview") {
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
    }
    syncBottomDrawer();
    var swRun = swarmApi ? swarmApi.getRun() : null;
    if (previewOpen && bottomTab === "logs" && swRun && swRun.cards && swRun.cards.length) {
      var pick = swarmApi.pickDefaultCard(swRun);
      if (pick) swarmApi.openLog(pick);
      swarmApi.renderState(swRun);
    }
    if (!previewOpen) flushPendingBoardReload();
  }

  if (tabPreviewBtn) {
    tabPreviewBtn.addEventListener("click", function () {
      bottomTab = "preview";
      setPreviewOpen(true);
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
      flushPendingBoardReload();
    });
  }
  if (tabLogsBtn) {
    tabLogsBtn.addEventListener("click", function () {
      if (!swarmApi) return;
      swarmApi.openLogs(true);
      var swRun = swarmApi.getRun();
      if (swRun) swarmApi.renderState(swRun);
    });
  }

  function loadPreviewForNode(id) {
    if (!previewDrawer || !id || !DATA.nodes[id]) return;
    var url = previewUrlForNode(id, DATA.nodes[id]);
    if (!url) return;
    if (previewLoadedId === id && previewCache[id]) return;
    if (previewCache[id]) {
      previewLoadedId = id;
      previewDrawer.innerHTML = previewCache[id];
      if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      return;
    }
    previewLoadedId = id;
    previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Loading preview&hellip;</div><div class="cb-preview-ctx-col"></div>';
    fetch(url, { cache: "no-store" })
      .then(function (r) { if (!r.ok) throw new Error("HTTP " + r.status); return r.text(); })
      .then(function (html) {
        previewCache[id] = html;
        if (previewLoadedId !== id || !previewOpen) return;
        previewDrawer.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      })
      .catch(function () {
        if (previewLoadedId !== id) return;
        previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Preview unavailable.</div><div class="cb-preview-ctx-col"></div>';
      });
  }

  if (previewBtn) {
    previewBtn.addEventListener("click", function () {
      setPreviewOpen(!previewOpen);
    });
  }

  if (previewDrawer) {
    previewDrawer.addEventListener("click", function (ev) {
      var jump = ev.target && ev.target.closest ? ev.target.closest("[data-cb-jump]") : null;
      if (!jump) return;
      ev.preventDefault();
      var targetId = jump.getAttribute("data-cb-jump");
      if (targetId) focusNode(targetId);
    });
  }

  if (drawerSash && previewDrawer) {
    var dDrag = false, dStartY = 0, dStartH = 0;
    function activeBottomPane() {
      var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
      if (bottomTab === "logs" && swDrawer && !swDrawer.hidden) return swDrawer;
      return previewDrawer;
    }
    var dPointerId = null;
    function finishDrawerDrag() {
      if (!dDrag) return;
      dDrag = false;
      if (dPointerId !== null && typeof drawerSash.releasePointerCapture === "function") {
        try { drawerSash.releasePointerCapture(dPointerId); } catch (_) {}
      }
      dPointerId = null;
      drawerSash.classList.remove("is-active");
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      if (previewH < 90) {
        previewH = 220;
        setPreviewOpen(false);
      } else {
        previewH = Math.max(120, previewH);
        previewDrawer.style.height = previewH + "px";
        var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
        if (swDrawer) swDrawer.style.height = previewH + "px";
        setPreviewOpen(true);
        try { localStorage.setItem("autocrank_board_preview_h", String(previewH)); } catch (e) {}
      }
    }
    drawerSash.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      ev.preventDefault();
      dDrag = true;
      dPointerId = ev.pointerId;
      dStartY = ev.clientY;
      var pane = activeBottomPane();
      dStartH = previewOpen ? pane.getBoundingClientRect().height : 0;
      if (typeof drawerSash.setPointerCapture === "function") {
        try { drawerSash.setPointerCapture(ev.pointerId); } catch (_) {}
      }
      drawerSash.classList.add("is-active");
      document.body.style.cursor = "row-resize";
      document.body.style.userSelect = "none";
      if (!previewOpen) {
        setPreviewOpen(true);
      }
    });
    drawerSash.addEventListener("pointermove", function (ev) {
      if (!dDrag) return;
      var maxH = Math.max(180, Math.min(620, window.innerHeight - 200));
      var nextH = Math.max(60, Math.min(maxH, dStartH + (dStartY - ev.clientY)));
      previewH = Math.round(nextH);
      previewDrawer.style.height = previewH + "px";
      var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
      if (swDrawer) swDrawer.style.height = previewH + "px";
    });
    drawerSash.addEventListener("pointerup", finishDrawerDrag);
    drawerSash.addEventListener("pointercancel", finishDrawerDrag);
    drawerSash.addEventListener("dblclick", function () {
      setPreviewOpen(!previewOpen);
    });
  }

  function syncInspActions(info) {
    var totalSignoff = info ? ((info.directSignoff || 0) + (info.inheritedSignoff || 0)) : 0;
    var hasSignoff = !!(!DATA.staticExport && info && info.kind === "card" && (totalSignoff > 0 || info.signoffRank));
    var signoffPrimary = !!(hasSignoff && !info.needsProofWork);

    if (inspSignoffBtn) {
      if (hasSignoff) {
        inspSignoffBtn.hidden = false;
        if (totalSignoff > 0) {
          inspSignoffBtn.textContent = "Review excerpts (" + totalSignoff + ")";
        } else {
          inspSignoffBtn.textContent = "Review sign-off";
        }
      } else {
        inspSignoffBtn.hidden = true;
      }
    }

    var swCard = null;
    var swRun = swarmApi ? swarmApi.getRun() : null;
    if (info && info.cardKey && swRun && swRun.cards) {
      for (var si = 0; si < swRun.cards.length; si++) {
        if (swRun.cards[si].key === info.cardKey && swarmApi.isPhaseActive(swRun.cards[si].phase)) {
          swCard = swRun.cards[si];
          break;
        }
      }
    }
    var jid = (info && info.cardKey) ? runningRefs[info.cardKey] : null;
    if (inspCookBtn) {
      var showCook = !!(DATA.liveRef && DATA.hasCliDevDriver && info && info.canCook && info.cardKey && !swCard && !jid);
      inspCookBtn.hidden = !showCook;
      if (showCook) {
        var waveBusy = !!(swRun && swRun.active);
        inspCookBtn.disabled = waveBusy;
        if (waveBusy) {
          inspCookBtn.setAttribute("title", "A cook run is already active.");
        } else if (info.isNonFrontier) {
          inspCookBtn.setAttribute("title", "Upstream dependencies are open; card remains DEPS until upstream settles.");
        } else {
          inspCookBtn.setAttribute("title", "Run bounded cook + blind referee pass in an isolated git worktree.");
        }
      } else {
        inspCookBtn.disabled = false;
        inspCookBtn.removeAttribute("title");
      }
    }

    if (!inspRefWrap || !DATA.liveRef) return;
    if (!info || !info.canReferee || !info.cardKey || (signoffPrimary && !jid && !swCard)) {
      inspRefWrap.hidden = true;
      return;
    }
    inspRefWrap.hidden = false;
    var liveLbl = inspRefLive ? inspRefLive.querySelector(".cb-insp-live-lbl") : null;
    if (swCard) {
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("data-swarm-key", swCard.key);
        inspRefLive.removeAttribute("data-job-id");
        if (liveLbl) liveLbl.textContent = "Cooking · Log";
      }
    } else if (jid) {
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("data-job-id", jid);
        inspRefLive.removeAttribute("data-swarm-key");
        if (liveLbl) liveLbl.textContent = "Referee running · Log";
      }
    } else {
      if (inspDriver) inspDriver.hidden = false;
      if (inspRefBtn) {
        inspRefBtn.hidden = false;
        var busy = startingKey === info.cardKey;
        inspRefBtn.disabled = busy;
        if (busy) {
          inspRefBtn.textContent = "Starting…";
          inspRefBtn.removeAttribute("title");
        } else if (info.unchangedRefBlocked) {
          inspRefBtn.textContent = "Re-run referee";
          inspRefBtn.setAttribute("title", "Current revision already has a referee gap, abstain, or fail — expand ## Proof, split a helper lemma, pin a verified #excerpt, or sign off before re-running");
        } else {
          inspRefBtn.textContent = "Run referee";
          inspRefBtn.removeAttribute("title");
        }
      }
      if (inspCopyPrompt) inspCopyPrompt.hidden = false;
      if (inspRefLive) {
        inspRefLive.hidden = true;
        inspRefLive.removeAttribute("data-job-id");
        inspRefLive.removeAttribute("data-swarm-key");
      }
    }
  }

  function fmtLiveElapsed(ms) {
    var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    return s < 60 ? (s + "s") : (Math.floor(s / 60) + "m " + (s % 60) + "s");
  }
  function ensureLiveChip(sw, stageCode) {
    if (!sw) return;
    var stage = String(stageCode || "REF");
    if (sw.getAttribute("data-live-stage") === stage && sw.querySelector(".cb-ref-light")) {
      return;
    }
    var existingStage = sw.querySelector(".cb-ref-light .live-stage");
    if (existingStage) {
      existingStage.textContent = stage;
      sw.setAttribute("data-live-stage", stage);
      return;
    }
    sw.innerHTML = '<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage"></span></span>';
    var lbl = sw.querySelector(".live-stage");
    if (lbl) lbl.textContent = stage;
    sw.setAttribute("data-live-stage", stage);
  }

  function activeSwarmCardMap() {
    var swarmByKey = Object.create(null);
    var swRun = swarmApi ? swarmApi.getRun() : null;
    if (swRun && swRun.cards) {
      swRun.cards.forEach(function (c) {
        if (swarmApi.isPhaseActive(c.phase)) swarmByKey[c.key] = c;
      });
    }
    return swarmByKey;
  }

  function syncRefLights() {
    var swRun = swarmApi ? swarmApi.getRun() : null;
    var swarmByKey = activeSwarmCardMap();
    Object.keys(cardElByKey).forEach(function (ck) {
      var el = cardElByKey[ck];
      var swCard = swarmByKey[ck];
      var refJid = runningRefs[ck];
      var det = runningDetails[ck];
      var sw = el.querySelector(".slot-status-wrap");
      var fl = el.querySelector(".slot-foot-left");
      var fr = el.querySelector(".slot-foot-right");
      var staticTone = el.getAttribute("data-static-tone") || "st-mute";

      if (swCard) {
        var stage = swCard.phase === "developing"
          ? ("COOK " + (swCard.step || 1) + "/" + (swCard.max_steps || 1))
          : (swCard.phase === "falsifying"
              ? "FALS"
              : (swCard.phase === "checking" ? "CHK" : (swCard.phase === "refereeing" ? "REF" : (swCard.phase === "landing" ? "LAND" : "QUEUE"))));
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running", "is-swarm-active");
        ensureLiveChip(sw, stage);
        if (fl) {
          fl.textContent = (swRun && swRun.dev_driver) ? swRun.dev_driver : "cook";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = swCard.phase === "queued" ? "queued" : "live";
          fr.className = "slot-foot-right mono t-live";
        }
      } else if (refJid) {
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute", "is-swarm-active");
        el.classList.add("st-live", "is-ref-running");
        ensureLiveChip(sw, (det && det.stage_code) || "REF");
        if (fl) {
          fl.textContent = (det && det.label) || "referee";
          fl.title = (det && (det.full_label || det.label)) || "";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = (det && det.started_ms) ? fmtLiveElapsed(det.started_ms) : "live";
          fr.className = "slot-foot-right mono t-live";
        }
      } else if (
        el.classList.contains("st-live")
        || el.classList.contains("is-ref-running")
        || el.classList.contains("is-swarm-active")
        || (sw && sw.hasAttribute("data-live-stage"))
      ) {
        el.classList.remove("st-live", "is-ref-running", "is-swarm-active");
        el.classList.add(staticTone);
        if (sw) {
          sw.removeAttribute("data-live-stage");
          if (origCardChips[ck] != null) sw.innerHTML = origCardChips[ck];
        }
        if (fl) {
          fl.textContent = el.getAttribute("data-foot-left") || "";
          fl.title = el.getAttribute("data-foot-left") || "";
          fl.className = "slot-foot-left mono " + (el.getAttribute("data-foot-left-err") === "1" ? "t-err" : "t-sub");
        }
        if (fr) {
          fr.textContent = el.getAttribute("data-foot-right") || "";
          fr.className = "slot-foot-right mono " + (el.getAttribute("data-foot-right-tone") || "t-sub");
        }
      }
    });
    var activeId = pinnedId || hoveredId;
    syncInspActions(activeId ? DATA.nodes[activeId] : null);
  }

  function tickLiveElapsed() {
    var keys = Object.keys(runningRefs);
    if (!keys.length) return;
    var swarmByKey = activeSwarmCardMap();
    keys.forEach(function (ck) {
      if (swarmByKey[ck]) return;
      var el = cardElByKey[ck];
      if (!el) return;
      var det = runningDetails[ck];
      var fr = el.querySelector(".slot-foot-right");
      if (fr && det && det.started_ms) {
        fr.textContent = fmtLiveElapsed(det.started_ms);
      }
    });
  }

  setInterval(tickLiveElapsed, 1000);

  function scheduleRefPoll() {
    if (!DATA.liveRef) return;
    if (pollTimer) { clearTimeout(pollTimer); pollTimer = null; }
    var anyActive = Object.keys(runningRefs).length > 0;
    pollTimer = setTimeout(pollRefStatus, anyActive ? 2500 : 5000);
  }

  function pollRefStatus() {
    if (!DATA.liveRef) return;
    if (document.hidden) { scheduleRefPoll(); return; }
    fetch("/api/referee-status", { headers: { "Accept": "application/json" }, cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (!data || !data.running) return;
        var next = data.running;
        var finishedAny = false;
        Object.keys(runningRefs).forEach(function (ck) {
          if (!next[ck]) finishedAny = true;
        });
        runningRefs = Object.assign(Object.create(null), next);
        runningDetails = Object.assign(Object.create(null), data.details || {});
        if (finishedAny) {
          if (scheduleOrRunBoardReload()) return;
        }
        syncRefLights();
      })
      .catch(function () {})
      .finally(scheduleRefPoll);
  }

  function applyTransform() {
    stage.style.transform = "translate(" + tx.toFixed(1) + "px," + ty.toFixed(1) + "px) scale(" + scale.toFixed(4) + ")";
    if (zoomPct) zoomPct.textContent = Math.round(scale * 100) + "%";
  }

  function fitBounds(b, maxScale) {
    var r = vp.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var bw = Math.max(260, b.maxX - b.minX);
    var bh = Math.max(180, b.maxY - b.minY);
    var pad = 42;
    scale = Math.min(maxScale || 1.15, Math.max(0.12, Math.min((r.width - pad * 2) / bw, (r.height - pad * 2) / bh)));
    tx = (r.width - bw * scale) * 0.5 - b.minX * scale;
    ty = (r.height - bh * scale) * 0.5 - b.minY * scale;
    applyTransform();
  }

  function fitBoard() {
    var b = showSources ? DATA.allBounds : DATA.cardBounds;
    fitBounds(b, 1.15);
  }

  // ---- Dead Ends Flush Nest Layer ----
  function clearDeadPeerHighlights() {
    nodeEls.forEach(function (el) {
      el.classList.remove("is-dead-peer");
    });
  }

  function highlightDeadPeers(deadItem) {
    clearDeadPeerHighlights();
    if (!deadItem) return;
    var peers = (deadItem.targets || []).concat(deadItem.deps || []);
    peers.forEach(function (cid) {
      if (nodeById[cid]) nodeById[cid].classList.add("is-dead-peer");
    });
  }

  function selectDeadEnd(deadId) {
    if (!deadId || !DATA.nodes[deadId]) return;
    pinnedId = deadId;
    hoveredId = null;
    frontierOnly = false;
    if (frontierBtn) {
      frontierBtn.setAttribute("aria-pressed", "false");
      frontierBtn.classList.remove("is-on");
    }
    renderHighlight();
    if (!DATA.staticExport && previewDrawer) {
      if (!previewOpen) setPreviewOpen(true);
      else loadPreviewForNode(deadId);
    }
    renderDeadEnds();
  }

  function closeDeadPopovers() {
    if (!openDeadSkirtCardId && !openUnattachedDead) return false;
    openDeadSkirtCardId = null;
    openUnattachedDead = false;
    clearDeadPeerHighlights();
    renderDeadEnds();
    return true;
  }

  function renderDeadEnds() {
    if (!deadLayerEl) return;
    var list = DATA.deadEnds || [];
    vp.setAttribute("data-show-dead", showDead ? "1" : "0");
    if (deadBtn) {
      deadBtn.setAttribute("aria-pressed", showDead ? "true" : "false");
      deadBtn.classList.toggle("is-on", showDead);
    }
    if (!showDead || !list.length) {
      deadLayerEl.innerHTML = "";
      if (deadUnattachedEl) {
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      }
      clearDeadPeerHighlights();
      return;
    }

    // Group dead ends under attached live cards (targets as ×, deps as ↘; deduplicated per card)
    var byCard = Object.create(null);
    var unattached = [];
    list.forEach(function (d) {
      var attachedAny = false;
      var seenForThis = Object.create(null);
      (d.targets || []).forEach(function (cid) {
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({ dead: d, role: "×", roleLabel: "Failed attack targeting this card" });
      });
      (d.deps || []).forEach(function (cid) {
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        if (seenForThis[cid]) return;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({ dead: d, role: "↘", roleLabel: "Failed branch depending on this card" });
      });
      if (!attachedAny) {
        unattached.push(d);
      }
    });

    deadLayerEl.innerHTML = "";
    Object.keys(byCard).forEach(function (cid) {
      var host = DATA.nodes[cid];
      if (!host) return;
      var entries = byCard[cid];
      var isOpen = openDeadSkirtCardId === cid;
      var anyCx = entries.some(function (e) { return !!e.dead.hasCx; });
      var hasActiveDead = entries.some(function (e) { return e.dead.id === pinnedId; });

      var skirt = document.createElement("div");
      skirt.className = "cb-dead-skirt" + (isOpen ? " is-open" : "") + (hasActiveDead ? " is-active" : "");
      skirt.setAttribute("data-host-id", cid);
      skirt.style.left = host.x.toFixed(1) + "px";
      skirt.style.top = (host.y + host.h - 1).toFixed(1) + "px";
      skirt.style.width = host.w.toFixed(1) + "px";

      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "cb-dead-skirt-btn";
      btn.setAttribute("aria-expanded", isOpen ? "true" : "false");

      var leftSpan = document.createElement("span");
      leftSpan.className = "cb-dead-skirt-left";
      var tag = document.createElement("span");
      tag.className = "c-kind is-dead";
      tag.textContent = "DEAD";
      var cnt = document.createElement("span");
      cnt.className = "mono t-sub";
      cnt.textContent = "· " + entries.length + " pruned";
      leftSpan.appendChild(tag);
      leftSpan.appendChild(cnt);
      if (anyCx) {
        var cx = document.createElement("span");
        cx.className = "mono t-mute dead-cx-tag";
        cx.textContent = "cx";
        leftSpan.appendChild(cx);
      }
      var chev = document.createElement("span");
      chev.className = "cb-dead-skirt-chev";
      chev.textContent = isOpen ? "▾" : "▸";
      btn.appendChild(leftSpan);
      btn.appendChild(chev);

      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        openUnattachedDead = false;
        openDeadSkirtCardId = isOpen ? null : cid;
        clearDeadPeerHighlights();
        renderDeadEnds();
      });
      skirt.appendChild(btn);

      if (isOpen) {
        var pop = document.createElement("div");
        pop.className = "cb-dead-pop";
        entries.forEach(function (item) {
          var row = document.createElement("button");
          row.type = "button";
          row.className = "cb-dead-row" + (pinnedId === item.dead.id ? " is-selected" : "");
          row.title = item.dead.title + " — " + item.roleLabel;
          var rGlyph = document.createElement("span");
          rGlyph.className = "mono t-mute cb-dead-row-glyph";
          rGlyph.textContent = item.role;
          var rTitle = document.createElement("span");
          rTitle.className = "cb-dead-row-title";
          rTitle.textContent = item.dead.title;
          row.appendChild(rGlyph);
          row.appendChild(rTitle);
          if (item.dead.hasCx) {
            var rCx = document.createElement("span");
            rCx.className = "mono t-mute dead-cx-tag";
            rCx.textContent = "cx";
            row.appendChild(rCx);
          }
          row.addEventListener("mouseenter", function () { highlightDeadPeers(item.dead); });
          row.addEventListener("mouseleave", function () { clearDeadPeerHighlights(); });
          row.addEventListener("click", function (ev) {
            ev.stopPropagation();
            selectDeadEnd(item.dead.id);
          });
          pop.appendChild(row);
        });
        skirt.appendChild(pop);
      }

      deadLayerEl.appendChild(skirt);
    });

    if (deadUnattachedEl) {
      if (!unattached.length) {
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      } else {
        deadUnattachedEl.hidden = false;
        deadUnattachedEl.innerHTML = "";
        if (openUnattachedDead) {
          var uPop = document.createElement("div");
          uPop.className = "cb-dead-unattached-pop";
          unattached.forEach(function (d) {
            var row = document.createElement("button");
            row.type = "button";
            row.className = "cb-dead-row" + (pinnedId === d.id ? " is-selected" : "");
            row.title = d.title;
            var rGlyph = document.createElement("span");
            rGlyph.className = "mono t-mute cb-dead-row-glyph";
            rGlyph.textContent = "×";
            var rTitle = document.createElement("span");
            rTitle.className = "cb-dead-row-title";
            rTitle.textContent = d.title;
            row.appendChild(rGlyph);
            row.appendChild(rTitle);
            if (d.hasCx) {
              var rCx = document.createElement("span");
              rCx.className = "mono t-mute dead-cx-tag";
              rCx.textContent = "cx";
              row.appendChild(rCx);
            }
            row.addEventListener("click", function (ev) {
              ev.stopPropagation();
              selectDeadEnd(d.id);
            });
            uPop.appendChild(row);
          });
          deadUnattachedEl.appendChild(uPop);
        }
        var uBtn = document.createElement("button");
        uBtn.type = "button";
        uBtn.className = "cb-hud-btn cb-dead-unattached-btn" + (openUnattachedDead ? " is-on" : "");
        uBtn.setAttribute("aria-expanded", openUnattachedDead ? "true" : "false");
        uBtn.innerHTML = '<span class="c-kind is-dead">DEAD</span><span>Thread dead ends (' + unattached.length + ')</span><span class="cb-dead-skirt-chev">' + (openUnattachedDead ? '▾' : '▸') + '</span>';
        uBtn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          openDeadSkirtCardId = null;
          openUnattachedDead = !openUnattachedDead;
          renderDeadEnds();
        });
        deadUnattachedEl.appendChild(uBtn);
      }
    }
    syncDeadSkirtDimming();
  }

  function syncDeadSkirtDimming() {
    if (!deadLayerEl) return;
    deadLayerEl.querySelectorAll(".cb-dead-skirt").forEach(function (sk) {
      var hid = sk.getAttribute("data-host-id");
      var hostEl = hid ? nodeById[hid] : null;
      var dim = !!(hostEl && hostEl.classList.contains("is-dim")) && !sk.classList.contains("is-open") && !sk.classList.contains("is-active");
      sk.classList.toggle("is-dim", dim);
    });
  }

  function setShowDead(next) {
    showDead = !!next;
    if (!showDead) {
      openDeadSkirtCardId = null;
      openUnattachedDead = false;
      if (pinnedId && pinnedId.indexOf("dead:") === 0) {
        pinnedId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      }
    }
    renderDeadEnds();
  }

  function focusNode(id) {
    var info = DATA.nodes[id];
    if (!info) return;
    if (info.kind === "dead_end") {
      if (!showDead) showDead = true;
      var anchorCard = (info.downstream && info.downstream[0]) || (info.upstream && info.upstream[0]) || null;
      if (anchorCard && DATA.nodes[anchorCard]) {
        openDeadSkirtCardId = anchorCard;
        openUnattachedDead = false;
      } else {
        openDeadSkirtCardId = null;
        openUnattachedDead = true;
      }
      selectDeadEnd(id);
      if (anchorCard && nodeById[anchorCard]) {
        var aEl = nodeById[anchorCard];
        var vr = vp.getBoundingClientRect();
        var ax = (parseFloat(aEl.style.left) || 0) + (parseFloat(aEl.style.width) || 244) * 0.5;
        var ay = (parseFloat(aEl.style.top) || 0) + (parseFloat(aEl.style.height) || 96) * 0.5;
        scale = Math.max(scale, 0.92);
        tx = vr.width * 0.5 - ax * scale;
        ty = vr.height * 0.5 - ay * scale;
        applyTransform();
      }
      return;
    }
    // Unfold parent paper stack if targeting an excerpt inside a collapsed stack
    if (info.kind === "source" && activeStackForChild[id] && info.sourceId) {
      expandedSources[info.sourceId] = true;
      layoutSourceStacks();
    }
    if ((info.kind === "source" || info.kind === "stack") && !showSources && sourcesBtn) {
      showSources = true;
      vp.setAttribute("data-show-sources", "1");
      vp.setAttribute("data-peek-sources", "0");
      sourcesBtn.setAttribute("aria-pressed", "true");
      sourcesBtn.classList.add("is-on");
    }
    var el = nodeById[id];
    if (!el) return;
    pinnedId = id;
    frontierOnly = false;
    if (frontierBtn) { frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("is-on"); }
    renderHighlight();
    if (previewOpen) loadPreviewForNode(id);
    var r = vp.getBoundingClientRect();
    var x = 0, y = 0;
    if (el.classList.contains("is-in-scroll") && info.sourceId && scrollGroupMeta[info.sourceId]) {
      var gm = scrollGroupMeta[info.sourceId];
      var sc = gm.scrollEl;
      if (sc && sc.scrollHeight > sc.clientHeight) {
        sc.scrollTop = Math.max(0, el.offsetTop - (sc.clientHeight - SRC_ITEM_H) * 0.5);
        updateScrollGroupEdges(info.sourceId);
      }
      x = gm.frameX + gm.frameW * 0.5;
      y = gm.bodyTop + el.offsetTop - (sc ? sc.scrollTop : 0) + SRC_ITEM_H * 0.5;
    } else {
      x = (parseFloat(el.style.left) || 0) + (parseFloat(el.style.width) || 248) * 0.5;
      y = (parseFloat(el.style.top) || 0) + (parseFloat(el.style.height) || 92) * 0.5;
    }
    scale = Math.max(scale, 0.92);
    tx = r.width * 0.5 - x * scale;
    ty = r.height * 0.5 - y * scale;
    applyTransform();
  }

  function zoomAt(factor, cx, cy) {
    var next = Math.min(2.2, Math.max(0.10, scale * factor));
    var ratio = next / scale;
    tx = cx - (cx - tx) * ratio;
    ty = cy - (cy - ty) * ratio;
    scale = next;
    applyTransform();
  }

  function syncNodeAriaPressed() {
    nodeEls.forEach(function (el) {
      var btn = el.querySelector(".cb-card-title");
      if (btn) btn.setAttribute("aria-pressed", el.getAttribute("data-id") === pinnedId ? "true" : "false");
    });
  }

  function renderHighlight() {
    syncNodeAriaPressed();
    if (frontierPeek) {
      nodeEls.forEach(function (el) {
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans");
        el.classList.toggle("is-dim", !isF);
      });
      edgeEls.forEach(function (el) {
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.add("is-dim");
      });
      syncDeadSkirtDimming();
      return;
    }
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {
      var info = DATA.nodes[activeId];
      var upSet = Object.create(null);
      var downSet = Object.create(null);
      var directSet = Object.create(null);
      (info.upstream || []).forEach(function (x) {
        upSet[x] = true;
        if (activeStackForChild[x]) upSet[activeStackForChild[x]] = true;
      });
      (info.downstream || []).forEach(function (x) {
        downSet[x] = true;
      });
      edgeEls.forEach(function (el) {
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        if (f === activeId) directSet[t] = true;
        if (t === activeId) directSet[f] = true;
      });

      nodeEls.forEach(function (el) {
        var id = el.getAttribute("data-id");
        var isSel = id === activeId;
        var isUp = !!upSet[id];
        var isDown = !!downSet[id];
        var inCone = !isSel && (isUp || isDown);
        el.classList.toggle("is-selected", isSel);
        el.classList.toggle("cone-up", isUp);
        el.classList.toggle("cone-down", isDown);
        el.classList.toggle("cone-direct", inCone && !!directSet[id]);
        el.classList.toggle("cone-trans", inCone && !directSet[id]);
        el.classList.toggle("is-dim", !(isSel || isUp || isDown));
      });
      edgeEls.forEach(function (el) {
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        var inUp = (upSet[f] || f === activeId) && (upSet[t] || t === activeId) && (t === activeId || upSet[t]);
        var inDown = (downSet[f] || f === activeId) && (downSet[t] || t === activeId) && (f === activeId || downSet[f]);
        var lit = inUp || inDown;
        var isDirect = lit && (f === activeId || t === activeId);
        el.classList.toggle("is-lit", lit);
        el.classList.toggle("is-direct", isDirect);
        el.classList.toggle("is-trans", lit && !isDirect);
        el.classList.toggle("is-dim", !lit);
      });

      var logsActive = isSwarmLogVisible();
      if (!logsActive) {
        inspLegend.hidden = true;
        inspDetail.hidden = false;
      }
      inspBadge.className = "badge " + info.tone;
      inspBadge.textContent = info.state;
      if (inspPrio) {
        var showHigh = info.kind === "card" && info.cardKind === "claim" && (info.rawPriority === "high" || (info.effectivePriority === "high" && info.needsProofWork));
        var showLow = info.kind === "card" && info.cardKind === "claim" && info.effectivePriority === "low";
        if (showHigh) {
          inspPrio.className = "rail-prio is-high";
          inspPrio.textContent = "HIGH";
          inspPrio.title = info.rawPriority === "high" ? "High frontier priority" : "Inherited high frontier priority (blocks a high-priority card)";
          inspPrio.hidden = false;
        } else if (showLow) {
          inspPrio.className = "rail-prio is-low";
          inspPrio.textContent = "LOW";
          inspPrio.title = "Low frontier priority";
          inspPrio.hidden = false;
        } else {
          inspPrio.hidden = true;
          inspPrio.textContent = "";
          inspPrio.title = "";
        }
      }
      inspTitle.textContent = info.title;
      inspTitle.setAttribute("title", info.title);
      inspRef.textContent = (info.kind === "card" || info.kind === "dead_end") ? (info.thread + "/" + info.slug + " · " + info.hash) : info.slug;
      if (info.kind === "dead_end") {
        var tLen = info.downstream ? info.downstream.length : 0;
        var dLen = info.upstream ? info.upstream.length : 0;
        inspCounts.textContent = (tLen || dLen)
          ? ("Targets: " + tLen + " · Branched from: " + dLen)
          : "Thread-wide dead end";
        inspBlockers.className = "cb-insp-blockers muted";
        inspBlockers.textContent = info.revisitWhen
          ? ("Revisit when: " + info.revisitWhen)
          : "Pruned approach · excluded from Frontier & Referee";
      } else {
        inspCounts.textContent = "Upstream: " + (info.upstream ? info.upstream.length : 0) + " · Blast radius: " + info.blastCards + (info.blastCards === 1 ? " card" : " cards");
        if (info.blockers && info.blockers.length > 0) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          var firstB = info.blockers[0] || "";
          var hasPrefix = /^(Referee gap:|Pre-check blocked:|Referee FAIL:|Referee ABSTAIN:)/.test(firstB);
          inspBlockers.textContent = (hasPrefix ? "" : "Blockers: ") + info.blockers.slice(0, 3).join(" · ");
        } else if (info.frontierRank) {
          inspBlockers.className = "cb-insp-blockers cb-insp-frontier";
          inspBlockers.textContent = "Frontier #" + info.frontierRank + ": " + (info.frontierAction || "");
        } else if (info.isSuspect) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          inspBlockers.textContent = "Suspect source — downstream frontier paused.";
        } else if (info.directSignoff > 0 || info.inheritedSignoff > 0) {
          inspBlockers.className = "cb-insp-blockers cb-insp-signoff";
          var parts = [];
          if (info.directSignoff > 0) parts.push(info.directSignoff + " direct");
          if (info.inheritedSignoff > 0) parts.push(info.inheritedSignoff + " inherited");
          inspBlockers.textContent = "Human sign-off: " + parts.join(" · ") + " (agents unblocked)";
        } else {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "No active blockers.";
        }
      }
      inspBlockers.setAttribute("title", inspBlockers.textContent);
      var domHref = nodeById[activeId] && nodeById[activeId].querySelector("a.cb-open-link") && nodeById[activeId].querySelector("a.cb-open-link").getAttribute("href");
      var href = domHref || info.href;
      if (href) {
        inspTitle.setAttribute("href", href);
        inspOpen.setAttribute("href", href);
        inspOpen.textContent = (info.kind === "card" || info.kind === "dead_end") ? "Open card →" : "Open source →";
        inspOpen.hidden = false;
      } else {
        inspTitle.removeAttribute("href");
        inspOpen.removeAttribute("href");
        inspOpen.hidden = true;
      }
      syncInspActions(info);
    } else if (frontierOnly) {
      nodeEls.forEach(function (el) {
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans");
        el.classList.toggle("is-dim", !isF);
      });
      edgeEls.forEach(function (el) {
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.add("is-dim");
      });
      var logsActiveF = isSwarmLogVisible();
      if (!logsActiveF) {
        inspLegend.hidden = false;
        inspDetail.hidden = true;
      }
      syncInspActions(null);
    } else {
      nodeEls.forEach(function (el) {
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans", "is-dim");
      });
      edgeEls.forEach(function (el) {
        el.classList.remove("is-lit", "is-direct", "is-trans", "is-dim");
      });
      var logsActiveN = isSwarmLogVisible();
      if (!logsActiveN) {
        inspLegend.hidden = false;
        inspDetail.hidden = true;
      }
      syncInspActions(null);
    }
    syncDeadSkirtDimming();
  }

  var signoffSeq = 0;
  var signoffAbort = null;
  function openSignoffModal(url, heading) {
    if (!signoffModal || !modalBody) return;
    var seq = ++signoffSeq;
    if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
    var opts = { cache: "no-store" };
    if (typeof AbortController === "function") {
      signoffAbort = new AbortController();
      opts.signal = signoffAbort.signal;
    }
    if (modalTitle) modalTitle.textContent = heading || "Human sign-off";
    modalBody.innerHTML = '<div class="cb-modal-empty small muted">Loading sign-off items…</div>';
    if (typeof signoffModal.showModal === "function") signoffModal.showModal();
    fetch(url, opts)
      .then(function (r) {
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      })
      .then(function (html) {
        if (seq !== signoffSeq || !signoffModal.open) return;
        modalBody.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(modalBody);
      })
      .catch(function () {
        if (seq !== signoffSeq || !signoffModal.open) return;
        modalBody.innerHTML = '<div class="cb-modal-empty small muted">Failed to load sign-off items.</div>';
      });
  }

  function closeSignoffModal() {
    signoffSeq++;
    if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
    if (signoffModal && signoffModal.open) signoffModal.close();
  }

  if (signoffModal) {
    if (modalClose) modalClose.addEventListener("click", closeSignoffModal);
    signoffModal.addEventListener("click", function (ev) {
      if (ev.target === signoffModal) closeSignoffModal();
    });
    signoffModal.addEventListener("close", function () {
      signoffSeq++;
      if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
      flushPendingBoardReload();
    });
    if (modalBody) {
      modalBody.addEventListener("click", function (ev) {
        var vBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-verify-url]") : null;
        if (vBtn) {
          ev.preventDefault();
          var vUrl = vBtn.getAttribute("data-cb-verify-url");
          var wasVerified = vBtn.getAttribute("data-cb-verified") === "1";
          var origStatus = vBtn.getAttribute("data-cb-orig-status") || "draft";
          var origLabel = vBtn.getAttribute("data-cb-orig-label") || origStatus;
          var origBcls = vBtn.getAttribute("data-cb-orig-bcls") || "warning";
          var targetStatus = wasVerified ? origStatus : "verified";
          vBtn.disabled = true;
          vBtn.textContent = wasVerified ? "Reverting…" : "Verifying…";
          var body = new URLSearchParams({ csrf: DATA.csrf, status: targetStatus }).toString();
          fetch(vUrl, {
            method: "POST",
            headers: {
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            },
            body: body
          })
            .then(function (r) { if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); })
            .then(function () {
              boardReloadPending = true;
              vBtn.disabled = false;
              var row = vBtn.closest(".cb-modal-row");
              if (wasVerified) {
                vBtn.setAttribute("data-cb-verified", "0");
                vBtn.classList.add("primary");
                vBtn.textContent = "Mark verified";
                vBtn.removeAttribute("title");
                if (row) {
                  row.classList.remove("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) { badge.className = "badge " + origBcls + " cb-modal-status"; badge.textContent = origLabel; }
                }
              } else {
                vBtn.setAttribute("data-cb-verified", "1");
                vBtn.classList.remove("primary");
                vBtn.textContent = "Verified ✓";
                vBtn.setAttribute("title", "Click again to undo verification");
                if (row) {
                  row.classList.add("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) { badge.className = "badge success cb-modal-status"; badge.textContent = "verified"; }
                }
              }
            })
            .catch(function () {
              vBtn.disabled = false;
              vBtn.textContent = wasVerified ? "Retry undo" : "Retry verify";
            });
          return;
        }
        var cBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-clear-suspect-url]") : null;
        if (cBtn) {
          ev.preventDefault();
          var cUrl = cBtn.getAttribute("data-cb-clear-suspect-url");
          cBtn.disabled = true;
          cBtn.textContent = "Clearing…";
          var cBody = new URLSearchParams({ csrf: DATA.csrf, suspect: "0" }).toString();
          fetch(cUrl, {
            method: "POST",
            headers: {
              "Content-Type": "application/x-www-form-urlencoded",
              "X-Autocrank-Csrf": DATA.csrf,
              "Accept": "application/json"
            },
            body: cBody
          })
            .then(function (r) { if (!r.ok) throw new Error("HTTP " + r.status); return r.json(); })
            .then(function () {
              boardReloadPending = true;
              cBtn.textContent = "Cleared ✓";
              var row = cBtn.closest(".cb-modal-row");
              if (row) {
                row.classList.add("is-verified");
                var badge = row.querySelector(".cb-modal-status");
                if (badge) { badge.className = "badge muted cb-modal-status"; badge.textContent = "cleared"; }
              }
            })
            .catch(function () {
              cBtn.disabled = false;
              cBtn.textContent = "Retry clear";
            });
        }
      });
    }
  }

  // Pan on drag
  var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false;
  vp.addEventListener("mousedown", function (ev) {
    if (ev.button !== 0) return;
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    dragging = true; moved = false;
    startX = ev.clientX; startY = ev.clientY;
    origTx = tx; origTy = ty;
    vp.classList.add("is-panning");
  });
  window.addEventListener("mousemove", function (ev) {
    if (!dragging) return;
    var dx = ev.clientX - startX, dy = ev.clientY - startY;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
    tx = origTx + dx; ty = origTy + dy;
    applyTransform();
  });
  window.addEventListener("mouseup", function () {
    if (!dragging) return;
    dragging = false;
    vp.classList.remove("is-panning");
  });
  vp.addEventListener("click", function (ev) {
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    if (!moved) {
      closeDeadPopovers();
      if (pinnedId || hoveredId) {
        pinnedId = null;
        hoveredId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      }
    }
  });
  vp.addEventListener("dblclick", function (ev) {
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached"))) return;
    fitBoard();
  });
  vp.addEventListener("wheel", function (ev) {
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-dead-unattached"))) return;
    var scrollBox = ev.target.closest && (ev.target.closest(".cb-src-group-scroll") || ev.target.closest(".cb-dead-pop"));
    if (scrollBox && scrollBox.scrollHeight > scrollBox.clientHeight + 1) return;
    ev.preventDefault();
    var r = vp.getBoundingClientRect();
    var factor = ev.deltaY < 0 ? 1.12 : 0.89;
    zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
  }, { passive: false });

  var zIn = document.getElementById("cb-zoom-in");
  var zOut = document.getElementById("cb-zoom-out");
  var zFit = document.getElementById("cb-zoom-fit");
  if (zIn) zIn.addEventListener("click", function () { var r = vp.getBoundingClientRect(); zoomAt(1.2, r.width * 0.5, r.height * 0.5); });
  if (zOut) zOut.addEventListener("click", function () { var r = vp.getBoundingClientRect(); zoomAt(0.82, r.width * 0.5, r.height * 0.5); });
  if (zFit) zFit.addEventListener("click", fitBoard);
  if (inspRefBtn && inspDriver) {
    inspRefBtn.addEventListener("click", function () {
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee || !info.cardKey || !DATA.liveRef) return;
      pinnedId = activeId;
      startingKey = info.cardKey;
      syncInspActions(info);
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/run-referee";
      var body = new URLSearchParams({ csrf: DATA.csrf, driver: inspDriver.value }).toString();
      fetch(url, {
        method: "POST",
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Autocrank-Csrf": DATA.csrf,
          "X-Autocrank-Async": "1"
        },
        body: body
      })
        .then(function (r) {
          if (!r.ok) throw new Error("HTTP " + r.status);
          return r.json();
        })
        .then(function (res) {
          startingKey = null;
          if (res && res.key && res.job_id) {
            runningRefs[res.key] = res.job_id;
          }
          syncRefLights();
          scheduleRefPoll();
        })
        .catch(function () {
          startingKey = null;
          inspRefBtn.disabled = false;
          inspRefBtn.textContent = "Failed";
          setTimeout(function () { syncRefLights(); }, 1800);
        });
    });
  }
  function closeRefLogStream() {
    if (refLogEs) {
      try { refLogEs.close(); } catch (_) {}
      refLogEs = null;
    }
  }

  function openRefLogModal(info, jid) {
    if (!refLogModal || !refLogPre || !jid) return;
    var same = refLogModal.open && refLogJobId === jid && refLogEs;
    refLogJobId = jid;
    var det = (info && info.cardKey) ? runningDetails[info.cardKey] : null;
    if (refLogTitle) refLogTitle.textContent = "Referee log: " + ((info && info.title) || (info && info.cardKey) || jid);
    if (refLogOpen && info && info.thread && info.slug) {
      refLogOpen.setAttribute("href", "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug));
    }
    if (!refLogModal.open) {
      refLogModal.showModal();
    }
    if (!same) {
      closeRefLogStream();
      refLogPre.textContent = "";
      if (refLogStatus) {
        var prefix = (det && det.label) ? (det.label + " · ") : "";
        refLogStatus.textContent = prefix + "Running…";
      }
      refLogEs = new EventSource("/api/jobs/" + encodeURIComponent(jid) + "/stream");
      refLogEs.onmessage = function (ev) {
        var atBottom = (refLogPre.scrollHeight - refLogPre.scrollTop - refLogPre.clientHeight) < 36;
        refLogPre.textContent += ev.data + "\n";
        if (atBottom) refLogPre.scrollTop = refLogPre.scrollHeight;
        if (ev.data.indexOf("[done]") === 0) {
          if (refLogStatus) refLogStatus.textContent = "Finished";
          boardReloadPending = true;
          closeRefLogStream();
        } else if (ev.data.indexOf("[error]") === 0) {
          if (refLogStatus) refLogStatus.textContent = "Failed";
          boardReloadPending = true;
          closeRefLogStream();
        }
      };
      refLogEs.onerror = function () {
        closeRefLogStream();
        if (refLogStatus && refLogStatus.textContent.indexOf("Running") !== -1) {
          refLogStatus.textContent = "Stream closed";
        }
      };
    }
  }

  function closeRefLogModal() {
    if (refLogModal && refLogModal.open) refLogModal.close();
  }

  if (refLogModal) {
    if (refLogClose) refLogClose.addEventListener("click", closeRefLogModal);
    refLogModal.addEventListener("click", function (ev) {
      if (ev.target === refLogModal) closeRefLogModal();
    });
    refLogModal.addEventListener("close", function () {
      closeRefLogStream();
      refLogJobId = null;
      flushPendingBoardReload();
    });
  }

  if (inspRefLive) {
    inspRefLive.addEventListener("click", function () {
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      var swKey = inspRefLive.getAttribute("data-swarm-key");
      var swRun = swarmApi ? swarmApi.getRun() : null;
      if (swKey && swRun && swRun.cards) {
        var swCard = null;
        for (var si = 0; si < swRun.cards.length; si++) {
          if (swRun.cards[si].key === swKey) { swCard = swRun.cards[si]; break; }
        }
        if (swCard) {
          if (activeId) pinnedId = activeId;
          swarmApi.openLogs(true, swCard);
          swarmApi.renderState(swRun);
          return;
        }
      }
      var jid = inspRefLive.getAttribute("data-job-id") || (info && info.cardKey ? runningRefs[info.cardKey] : null);
      if (!jid) return;
      if (activeId) pinnedId = activeId;
      openRefLogModal(info, jid);
    });
  }

  if (inspCopyPrompt) {
    inspCopyPrompt.addEventListener("click", function () {
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee) return;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-prompt";
      if (typeof copyRefereePrompt === "function") {
        copyRefereePrompt(inspCopyPrompt, url);
      } else {
        fetch(url).then(function (r) { return r.text(); }).then(function (txt) {
          if (typeof window.autocrankCopyText === "function") {
            window.autocrankCopyText(inspCopyPrompt, txt, "Copied!", 1800);
          }
        }).catch(function () {});
      }
    });
  }
  if (inspSignoffBtn) {
    inspSignoffBtn.addEventListener("click", function () {
      var activeId = pinnedId || hoveredId;
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || info.kind !== "card") return;
      pinnedId = activeId;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/signoff-modal";
      openSignoffModal(url, "Human sign-off — " + info.title);
    });
  }
  if (frontierBtn) frontierBtn.addEventListener("click", function () {
    frontierOnly = !frontierOnly;
    pinnedId = null;
    if (previewOpen) renderEmptyPreview();
    frontierBtn.setAttribute("aria-pressed", frontierOnly ? "true" : "false");
    frontierBtn.classList.toggle("is-on", frontierOnly);
    renderHighlight();
  });
  if (signoffBtn) signoffBtn.addEventListener("click", function () {
    openSignoffModal(DATA.signoffScopeUrl, "Human sign-off queue");
  });
  var findInput = document.getElementById("cb-find");
  if (findInput) {
    function tryJump(q) {
      var ql = (q || "").trim().toLowerCase();
      if (!ql) return;
      var best = null;
      Object.keys(DATA.nodes).forEach(function (id) {
        if (best) return;
        var info = DATA.nodes[id];
        if (info.kind !== "card" && info.kind !== "dead_end") return;
        var prefix = info.kind === "dead_end" ? "[dead] " : "";
        var full = (prefix + info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        var plain = (info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        if (full === ql || plain === ql || (info.thread + "/" + info.slug).toLowerCase() === ql || info.slug.toLowerCase() === ql) {
          best = id;
        }
      });
      if (!best) {
        Object.keys(DATA.nodes).forEach(function (id) {
          if (best) return;
          var info = DATA.nodes[id];
          if (info.kind !== "card" && info.kind !== "dead_end") return;
          var hay = (info.title + " " + info.thread + "/" + info.slug).toLowerCase();
          if (hay.indexOf(ql) !== -1) best = id;
        });
      }
      if (best) { focusNode(best); findInput.blur(); }
    }
    findInput.addEventListener("change", function () { tryJump(findInput.value); });
    findInput.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); tryJump(findInput.value); }
    });
  }
  if (sourcesBtn) sourcesBtn.addEventListener("click", function () {
    showSources = !showSources;
    vp.setAttribute("data-show-sources", showSources ? "1" : "0");
    vp.setAttribute("data-peek-sources", "0");
    sourcesBtn.setAttribute("aria-pressed", showSources ? "true" : "false");
    sourcesBtn.classList.toggle("is-on", showSources);
  });
  if (deadBtn) deadBtn.addEventListener("click", function () {
    setShowDead(!showDead);
  });

  function clearModifierPeeks() {
    vp.setAttribute("data-peek-sources", "0");
    if (frontierPeek) {
      frontierPeek = false;
      renderHighlight();
    }
  }

  document.addEventListener("keydown", function (ev) {
    if (signoffModal && signoffModal.open) return;
    if (swarmApi && swarmApi.isModalOpen()) return;
    if (refLogModal && refLogModal.open) return;
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Shift" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
      if (!showSources) vp.setAttribute("data-peek-sources", "1");
      return;
    }
    if (ev.key === "Control" && !ev.shiftKey && !ev.metaKey && !ev.altKey) {
      if (!ev.repeat && !frontierPeek) {
        frontierPeek = true;
        renderHighlight();
      }
      return;
    }
    if (frontierPeek) {
      frontierPeek = false;
      renderHighlight();
    }
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (ev.key === " " && !(ev.target && /BUTTON|A/.test(ev.target.tagName))) {
      if (previewBtn) {
        ev.preventDefault();
        if (!pinnedId && hoveredId) { pinnedId = hoveredId; renderHighlight(); }
        setPreviewOpen(!previewOpen);
      }
    } else if (ev.key === "Enter" && pinnedId && !(ev.target && /BUTTON|A/.test(ev.target.tagName))) {
      var pinnedEl = nodeById[pinnedId];
      var openA = pinnedEl && pinnedEl.querySelector("a.cb-open-link");
      var dest = (openA && openA.getAttribute("href")) || (DATA.nodes[pinnedId] && DATA.nodes[pinnedId].href);
      if (dest) {
        ev.preventDefault();
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        window.location = dest;
      }
    } else if (ev.key === "Escape") {
      if (closeDeadPopovers()) {
        return;
      } else if (isSwarmLogVisible()) {
        swarmApi.openLogs(false);
        swarmApi.renderState(swarmApi.getRun());
      } else if (pinnedId) {
        pinnedId = null;
        hoveredId = null;
        if (previewOpen) renderEmptyPreview();
        renderHighlight();
      } else if (previewOpen) {
        setPreviewOpen(false);
      }
    } else if (ev.key === "0") { fitBoard(); }
    else if (ev.key === "/") { if (findInput) { ev.preventDefault(); findInput.focus(); findInput.select(); } }
    else if (ev.key === "f" || ev.key === "F") { if (frontierBtn) frontierBtn.click(); }
    else if (ev.key === "v" || ev.key === "V") { if (signoffBtn) signoffBtn.click(); }
    else if (ev.key === "s" || ev.key === "S") { if (sourcesBtn) sourcesBtn.click(); }
    else if (ev.key === "d" || ev.key === "D") { if (deadBtn) deadBtn.click(); }
  });
  document.addEventListener("keyup", function (ev) {
    if (ev.key === "Shift") {
      vp.setAttribute("data-peek-sources", "0");
    } else if (ev.key === "Control" && frontierPeek) {
      frontierPeek = false;
      renderHighlight();
    }
  });
  window.addEventListener("blur", clearModifierPeeks);

  var restoredPreviewPref = null;
  try {
    var rawRestore = sessionStorage.getItem(RESTORE_KEY);
    if (rawRestore) {
      sessionStorage.removeItem(RESTORE_KEY);
      var st = JSON.parse(rawRestore);
      if (st && st.showSources && sourcesBtn) {
        showSources = true;
        vp.setAttribute("data-show-sources", "1");
        sourcesBtn.setAttribute("aria-pressed", "true");
        sourcesBtn.classList.add("is-on");
      }
      if (st && st.showDead && deadBtn) {
        setShowDead(true);
      }
      if (st && st.pinnedId && DATA.nodes[st.pinnedId]) {
        pinnedId = st.pinnedId;
        renderHighlight();
      } else if (st && st.frontierOnly && frontierBtn) {
        frontierOnly = true;
        frontierBtn.setAttribute("aria-pressed", "true");
        frontierBtn.classList.add("is-on");
        renderHighlight();
      }
      if (st && typeof st.previewOpen === "boolean") {
        restoredPreviewPref = st.previewOpen;
      }
    }
  } catch (e) {}
  if (restoredPreviewPref === true || (restoredPreviewPref === null && DATA.boardPreviewDefaultOpen)) {
    setPreviewOpen(true);
  }
  fitBoard();
  window.autocrankBoardSaveRestore = saveRestoreState;
  window.__autocrankBoard = {
    DATA: DATA,
    inspCookBtn: inspCookBtn,
    getCardElByKey: function () { return cardElByKey; },
    getFocusId: function () { return pinnedId || hoveredId; },
    getPreviewOpen: function () { return previewOpen; },
    setPreviewOpenRaw: function (v) { previewOpen = !!v; },
    getBottomTab: function () { return bottomTab; },
    setBottomTab: function (v) { bottomTab = v; },
    syncBottomDrawer: syncBottomDrawer,
    flushPendingBoardReload: flushPendingBoardReload,
    scheduleOrRunBoardReload: scheduleOrRunBoardReload,
    saveRestoreState: saveRestoreState,
    syncRefLights: syncRefLights,
    syncInspActions: syncInspActions,
    registerSwarm: function (api) { swarmApi = api; }
  };
  syncRefLights();
  scheduleRefPoll();
  window.addEventListener("resize", fitBoard);
})();
