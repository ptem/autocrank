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
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var frontierPeek = false;
  var boardReloadPending = false;
  var pinnedId = null;
  var hoveredId = null;
  var runningRefs = Object.assign(Object.create(null), DATA.activeReferees || {});
  var runningDetails = Object.assign(Object.create(null), DATA.activeRefDetails || {});
  var origCardChips = Object.create(null);
  var startingKey = null;
  var pollTimer = null;
  var RESTORE_KEY = "autocrank-board-restore:" + window.location.pathname;
  var baseStageH = parseFloat(stage.style.height) || 400;

  var nodeEls = [];
  var edgeEls = [];
  var nodeById = Object.create(null);
  var cardElByKey = Object.create(null);
  var overlays = null;
  var layers = null;

  function saveRestoreState() {
    try {
      sessionStorage.setItem(RESTORE_KEY, JSON.stringify({
        pinnedId: pinnedId,
        frontierOnly: frontierOnly,
        showSources: showSources,
        showDead: layers ? layers.getShowDead() : false,
        previewOpen: overlays ? overlays.getPreviewOpen() : false,
        tx: tx,
        ty: ty,
        scale: scale
      }));
    } catch (e) {}
  }

  function openNodeTarget(id, ev) {
    var info = DATA.nodes && DATA.nodes[id];
    var isCardNode = !!(info && (info.kind === "card" || info.kind === "dead_end") && info.thread && info.slug);
    var modified = !!(ev && (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey || (typeof ev.button === "number" && ev.button !== 0)));
    if (isCardNode && !DATA.staticExport && !modified && typeof window.Autocrank.openCardModal === "function") {
      if (ev) ev.preventDefault();
      window.Autocrank.openCardModal(info.thread, info.slug);
      return true;
    }
    var el = nodeById[id];
    var openA = el && el.querySelector("a.cb-open-link");
    var dest = (openA && openA.getAttribute("href")) || (info && info.href);
    if (!dest) return false;
    if (ev && (ev.metaKey || ev.ctrlKey)) {
      ev.preventDefault();
      window.open(dest, "_blank", "noopener");
      return true;
    }
    if (ev) ev.preventDefault();
    if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
    window.location = dest;
    return true;
  }

  function isSwarmLogVisible() {
    return !!(swarmApi && swarmApi.isLogsOpen());
  }

  function hasBlockingOverlay() {
    return !!((overlays && overlays.isAnyModalOpen()) || (swarmApi && swarmApi.isModalOpen()) || isSwarmLogVisible() || document.querySelector("dialog[open]"));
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
        openNodeTarget(id, ev);
        return;
      }
      if (ev.metaKey || ev.ctrlKey) {
        openNodeTarget(id, ev);
        return;
      }
      if (ev.altKey) return;
      ev.preventDefault();
      if (layers) layers.closeDeadPopovers();
      if (pinnedId === id) {
        pinnedId = null;
        hoveredId = null;
      } else {
        pinnedId = id;
      }
      renderHighlight();
      if (layers && layers.getShowDead()) layers.renderDeadEnds();
      if (overlays && overlays.getPreviewOpen()) {
        if (pinnedId) overlays.loadPreviewForNode(pinnedId);
        else overlays.renderEmptyPreview();
      }
    });
    el.addEventListener("dblclick", function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest("[data-toggle-stack]")) return;
      if (ev.target && ev.target.closest && ev.target.closest("a.cb-open-link")) return;
      ev.stopPropagation();
      openNodeTarget(id, ev);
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

    if (overlays && overlays.syncRefReportsBtn) overlays.syncRefReportsBtn(info);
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
        if (liveLbl) liveLbl.textContent = "Cooking \u00b7 Log";
      }
    } else if (jid) {
      if (inspDriver) inspDriver.hidden = true;
      if (inspRefBtn) inspRefBtn.hidden = true;
      if (inspCopyPrompt) inspCopyPrompt.hidden = true;
      if (inspRefLive) {
        inspRefLive.hidden = false;
        inspRefLive.setAttribute("data-job-id", jid);
        inspRefLive.removeAttribute("data-swarm-key");
        if (liveLbl) liveLbl.textContent = "Referee running \u00b7 Log";
      }
    } else {
      if (inspDriver) inspDriver.hidden = false;
      if (inspRefBtn) {
        inspRefBtn.hidden = false;
        var busy = startingKey === info.cardKey;
        inspRefBtn.disabled = busy;
        if (busy) {
          inspRefBtn.textContent = "Starting\u2026";
          inspRefBtn.removeAttribute("title");
        } else if (info.unchangedRefBlocked) {
          inspRefBtn.textContent = "Re-run referee";
          inspRefBtn.setAttribute("title", "Current revision already has a referee gap, abstain, or fail. Revise the proof, add a helper lemma, or sign off before re-running.");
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
        var stageCode = swCard.phase === "developing"
          ? ("COOK " + (swCard.step || 1) + "/" + (swCard.max_steps || 1))
          : (swCard.phase === "falsifying"
              ? "FALS"
              : (swCard.phase === "checking" ? "CHK" : (swCard.phase === "refereeing" ? "REF" : (swCard.phase === "landing" ? "LAND" : "QUEUE"))));
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running", "is-swarm-active");
        window.Autocrank.ensureLiveChip(sw, stageCode);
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
        window.Autocrank.ensureLiveChip(sw, (det && det.stage_code) || "REF");
        if (fl) {
          fl.textContent = (det && det.label) || "referee";
          fl.title = (det && (det.full_label || det.label)) || "";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = (det && det.started_ms) ? window.Autocrank.fmtElapsed(det.started_ms) : "live";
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
        fr.textContent = window.Autocrank.fmtElapsed(det.started_ms);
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

  function drawerLeftInset() {
    var d = document.getElementById("cb-cards-drawer");
    if (!d || d.hidden) return 0;
    var dr = d.getBoundingClientRect();
    var vr = vp.getBoundingClientRect();
    return dr.width > 0 ? Math.max(0, Math.min(vr.width * 0.6, dr.right - vr.left)) : 0;
  }

  function fitBounds(b, maxScale) {
    var r = vp.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var leftInset = drawerLeftInset();
    var availW = Math.max(160, r.width - leftInset);
    var bw = Math.max(260, b.maxX - b.minX);
    var bh = Math.max(180, b.maxY - b.minY);
    var pad = 42;
    scale = Math.min(maxScale || 1.15, Math.max(0.12, Math.min((availW - pad * 2) / bw, (r.height - pad * 2) / bh)));
    tx = leftInset + (availW - bw * scale) * 0.5 - b.minX * scale;
    ty = (r.height - bh * scale) * 0.5 - b.minY * scale;
    applyTransform();
  }

  function fitBoard() {
    var b = showSources ? DATA.allBounds : DATA.cardBounds;
    fitBounds(b, 1.15);
  }

  function focusNode(id) {
    var info = DATA.nodes[id];
    if (!info) return;
    if (info.kind === "dead_end") {
      var anchorCard = (info.downstream && info.downstream[0]) || (info.upstream && info.upstream[0]) || null;
      if (layers) layers.focusDeadEndAnchor(id, anchorCard);
      if (anchorCard && nodeById[anchorCard]) {
        var aEl = nodeById[anchorCard];
        var vr = vp.getBoundingClientRect();
        var deadInset = drawerLeftInset();
        var ax = (parseFloat(aEl.style.left) || 0) + (parseFloat(aEl.style.width) || 244) * 0.5;
        var ay = (parseFloat(aEl.style.top) || 0) + (parseFloat(aEl.style.height) || 96) * 0.5;
        scale = Math.max(scale, 0.92);
        tx = deadInset + Math.max(160, vr.width - deadInset) * 0.5 - ax * scale;
        ty = vr.height * 0.5 - ay * scale;
        applyTransform();
      }
      return;
    }
    if (layers) layers.unfoldSourceForNode(id, info);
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
    if (overlays && overlays.getPreviewOpen()) overlays.loadPreviewForNode(id);
    var r = vp.getBoundingClientRect();
    var leftInset = drawerLeftInset();
    var x = 0, y = 0;
    var gm = (el.classList.contains("is-in-scroll") && info.sourceId && layers) ? layers.getScrollGroupMeta(info.sourceId) : null;
    if (gm) {
      var sc = gm.scrollEl;
      if (sc && sc.scrollHeight > sc.clientHeight) {
        sc.scrollTop = Math.max(0, el.offsetTop - (sc.clientHeight - layers.SRC_ITEM_H) * 0.5);
        layers.updateScrollGroupEdges(info.sourceId);
      }
      x = gm.frameX + gm.frameW * 0.5;
      y = gm.bodyTop + el.offsetTop - (sc ? sc.scrollTop : 0) + layers.SRC_ITEM_H * 0.5;
    } else {
      x = (parseFloat(el.style.left) || 0) + (parseFloat(el.style.width) || 248) * 0.5;
      y = (parseFloat(el.style.top) || 0) + (parseFloat(el.style.height) || 92) * 0.5;
    }
    scale = Math.max(scale, 0.92);
    tx = leftInset + Math.max(160, r.width - leftInset) * 0.5 - x * scale;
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
        el.classList.remove("is-selected", "chain-prereq", "chain-dep", "chain-direct", "chain-trans");
        el.classList.toggle("is-dim", !isF);
      });
      edgeEls.forEach(function (el) {
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.add("is-dim");
      });
      if (layers) layers.syncDeadSkirtDimming();
      return;
    }
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {
      var info = DATA.nodes[activeId];
      var chain = layers ? layers.getDependencyChain(activeId) : { prereqs: info.prereqs || [], dependents: info.dependents || [] };
      var prereqSet = Object.create(null);
      var depSet = Object.create(null);
      var directSet = Object.create(null);
      chain.prereqs.forEach(function (x) {
        prereqSet[x] = true;
        var stId = layers ? layers.getActiveStackForChild(x) : null;
        if (stId) prereqSet[stId] = true;
      });
      chain.dependents.forEach(function (x) { depSet[x] = true; });
      edgeEls.forEach(function (el) {
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        if (f === activeId) directSet[t] = true;
        if (t === activeId) directSet[f] = true;
      });

      nodeEls.forEach(function (el) {
        var id = el.getAttribute("data-id");
        var isSel = id === activeId;
        var isPrereq = !!prereqSet[id];
        var isDep = !!depSet[id];
        var inChain = !isSel && (isPrereq || isDep);
        el.classList.toggle("is-selected", isSel);
        el.classList.toggle("chain-prereq", isPrereq);
        el.classList.toggle("chain-dep", isDep);
        el.classList.toggle("chain-direct", inChain && !!directSet[id]);
        el.classList.toggle("chain-trans", inChain && !directSet[id]);
        el.classList.toggle("is-dim", !(isSel || isPrereq || isDep));
      });
      edgeEls.forEach(function (el) {
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        var inPrereq = (prereqSet[f] || f === activeId) && (prereqSet[t] || t === activeId) && (t === activeId || prereqSet[t]);
        var inDep = (depSet[f] || f === activeId) && (depSet[t] || t === activeId) && (f === activeId || depSet[f]);
        var lit = inPrereq || inDep;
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
      if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(inspTitle);
      inspTitle.setAttribute("title", info.title);
      inspRef.textContent = (info.kind === "card" || info.kind === "dead_end") ? (info.thread + "/" + info.slug + " \u00b7 " + info.hash) : info.slug;
      if (info.kind === "dead_end") {
        var tLen = info.dependents ? info.dependents.length : 0;
        var dLen = info.prereqs ? info.prereqs.length : 0;
        inspCounts.textContent = (tLen || dLen)
          ? ("Targets: " + tLen + " \u00b7 Branched from: " + dLen)
          : "Thread-wide dead end";
        inspBlockers.className = "cb-insp-blockers muted";
        inspBlockers.textContent = info.revisitWhen
          ? ("Revisit when: " + info.revisitWhen)
          : "Pruned approach \u00b7 excluded from Frontier & Referee";
      } else if (info.kind === "source" && info.sourceBlob === "spool") {
        inspCounts.textContent = "Spool item \u00b7 Read-only \u00b7 Cited by " + info.dependentCards + (info.dependentCards === 1 ? " card" : " cards");
        if (info.isSuspect) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          inspBlockers.textContent = "Suspect spool item: dependent frontier paused.";
        } else if (info.state === "adopted") {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "Adopted pack (adds a caveat until promoted to trusted in Library).";
        } else {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "Read-only reference pack.";
        }
      } else if (info.kind === "stack" && info.sourceBlob === "spool") {
        inspCounts.textContent = "Spool pack \u00b7 Cited by " + info.dependentCards + (info.dependentCards === 1 ? " card" : " cards");
        if (info.isSuspect) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          inspBlockers.textContent = "Contains suspect spool item.";
        } else if (info.state === "adopted") {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "Read-only reference pack (adopted trust).";
        } else {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "Read-only reference pack.";
        }
      } else {
        inspCounts.textContent = "Prerequisites: " + chain.prereqs.length + " \u00b7 Dependents: " + info.dependentCards + (info.dependentCards === 1 ? " card" : " cards");
        if (info.blockers && info.blockers.length > 0) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          var firstB = info.blockers[0] || "";
          var hasPrefix = /^(Referee gap:|Pre-check blocked:|Referee FAIL:|Referee ABSTAIN:)/.test(firstB);
          inspBlockers.textContent = (hasPrefix ? "" : "Blockers: ") + info.blockers.slice(0, 3).join(" \u00b7 ");
        } else if (info.frontierRank) {
          inspBlockers.className = "cb-insp-blockers cb-insp-frontier";
          inspBlockers.textContent = "Frontier #" + info.frontierRank + ": " + (info.frontierAction || "");
        } else if (info.isSuspect) {
          inspBlockers.className = "cb-insp-blockers cb-insp-err";
          inspBlockers.textContent = "Suspect source: dependent frontier paused.";
        } else if (info.directSignoff > 0 || info.inheritedSignoff > 0) {
          inspBlockers.className = "cb-insp-blockers cb-insp-signoff";
          var parts = [];
          if (info.directSignoff > 0) parts.push(info.directSignoff + " direct");
          if (info.inheritedSignoff > 0) parts.push(info.inheritedSignoff + " inherited");
          inspBlockers.textContent = "Human sign-off: " + parts.join(" \u00b7 ") + " (agents unblocked)";
        } else {
          inspBlockers.className = "cb-insp-blockers muted";
          inspBlockers.textContent = "No active blockers.";
        }
      }
      inspBlockers.setAttribute("title", inspBlockers.textContent);
      var domHref = nodeById[activeId] && nodeById[activeId].querySelector("a.cb-open-link") && nodeById[activeId].querySelector("a.cb-open-link").getAttribute("href");
      var href = domHref || info.href;
      var modalRef = (!DATA.staticExport && (info.kind === "card" || info.kind === "dead_end") && info.thread && info.slug) ? (info.thread + "/" + info.slug) : "";
      if (href) {
        inspTitle.setAttribute("href", href);
        inspOpen.setAttribute("href", href);
        inspOpen.textContent = (info.kind === "card" || info.kind === "dead_end")
          ? "Open card \u2192"
          : (info.sourceBlob === "spool" ? "Open in Spools \u2192" : "Open source \u2192");
        inspOpen.hidden = false;
      } else {
        inspTitle.removeAttribute("href");
        inspOpen.removeAttribute("href");
        inspOpen.hidden = true;
      }
      if (href && modalRef) {
        inspTitle.setAttribute("data-card-modal", modalRef);
        inspOpen.setAttribute("data-card-modal", modalRef);
        inspOpen.setAttribute("title", "Open card (Ctrl/Cmd-click for permalink)");
      } else {
        inspTitle.removeAttribute("data-card-modal");
        inspOpen.removeAttribute("data-card-modal");
        inspOpen.removeAttribute("title");
      }
      syncInspActions(info);
    } else {
      nodeEls.forEach(function (el) {
        el.classList.remove("is-selected", "chain-prereq", "chain-dep", "chain-direct", "chain-trans");
        el.classList.toggle("is-dim", frontierOnly && !el.classList.contains("is-frontier"));
      });
      edgeEls.forEach(function (el) {
        el.classList.remove("is-lit", "is-direct", "is-trans");
        el.classList.toggle("is-dim", frontierOnly);
      });
      if (!isSwarmLogVisible()) {
        inspLegend.hidden = false;
        inspDetail.hidden = true;
      }
      syncInspActions(null);
    }
    if (layers) layers.syncDeadSkirtDimming();
  }

  // ---- Board overlays (preview drawer, sign-off modal, referee log modal) ----
  function createBoardOverlays(ctx) {
    var DATA = ctx.DATA;
    var inspLegend = ctx.inspLegend;
    var inspDetail = ctx.inspDetail;
    var inspDriver = ctx.inspDriver;
    var inspRefBtn = ctx.inspRefBtn;
    var inspCopyPrompt = ctx.inspCopyPrompt;
    var inspRefLive = ctx.inspRefLive;
    var inspSignoffBtn = ctx.inspSignoffBtn;
    var signoffBtn = ctx.signoffBtn;
    var previewBtn = ctx.previewBtn;
    var previewDrawer = ctx.previewDrawer;
    var drawerSash = ctx.drawerSash;
    var signoffModal = ctx.signoffModal;
    var modalTitle = ctx.modalTitle;
    var modalBody = ctx.modalBody;
    var modalClose = ctx.modalClose;
    var refLogModal = ctx.refLogModal;
    var refLogTitle = ctx.refLogTitle;
    var refLogStatus = ctx.refLogStatus;
    var refLogOpen = ctx.refLogOpen;
    var refLogClose = ctx.refLogClose;
    var refLogPre = ctx.refLogPre;
    var refLogCancel = document.getElementById("cb-ref-log-cancel");
    var inspRefReportsBtn = document.getElementById("cb-insp-ref-reports");
    var inspErrEl = document.getElementById("cb-insp-err");
    var inspErrMsg = document.getElementById("cb-insp-err-msg");
    var inspErrClose = document.getElementById("cb-insp-err-close");
    var inspErrNodeId = null;
    var refReportModal = document.getElementById("cb-ref-report-modal");
    var refReportSeq = 0;

    function setInspError(msg, nodeId) {
      if (!inspErrEl || !inspErrMsg) return;
      inspErrMsg.textContent = String(msg || "Request failed.");
      inspErrNodeId = nodeId || null;
      inspErrEl.hidden = false;
    }
    function clearInspError() {
      if (!inspErrEl || !inspErrMsg) return;
      inspErrMsg.textContent = "";
      inspErrNodeId = null;
      inspErrEl.hidden = true;
    }
    if (inspErrClose) {
      inspErrClose.addEventListener("click", clearInspError);
    }
    function setModalRowError(row, msg) {
      if (!row) return;
      var el = row.querySelector(".cb-modal-row-err");
      if (!msg) {
        if (el) el.remove();
        return;
      }
      if (!el) {
        el = document.createElement("div");
        el.className = "cb-modal-row-err small t-err";
        el.setAttribute("role", "alert");
        row.appendChild(el);
      }
      el.textContent = String(msg);
    }

    var previewOpen = false;
    var previewH = 220;
    try {
      var savedPh = parseInt(localStorage.getItem("autocrank_board_preview_h") || "", 10);
      if (!isNaN(savedPh) && savedPh >= 120 && savedPh <= 460) previewH = savedPh;
    } catch (e) {}
    var previewCache = window.Autocrank.dom.createLruCache(32);
    var previewLoadedId = null;

    var footerTabsEl = document.getElementById("cb-footer-tabs");
    var tabPreviewBtn = document.getElementById("cb-tab-preview");
    var tabLogsBtn = document.getElementById("cb-tab-logs");
    var tabLogsDot = document.getElementById("cb-tab-logs-dot");
    var tabLogsCount = document.getElementById("cb-tab-logs-count");
    var swarmBarMeta = document.getElementById("cb-swarm-bar-meta");
    var bottomTab = "preview";

    var signoffSeq = 0;
    var signoffAbort = null;
    var refLogEs = null;
    var refLogJobId = null;

    // ---- Inline Expandable KaTeX Preview Drawer ----
    function previewUrlForNode(id, info) {
      if (!info) return null;
      var libTq = DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : "";
      if (info.kind === "card" || info.kind === "dead_end") {
        return "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/preview-drawer";
      }
      if (info.kind === "source" && info.sourceBlob === "spool" && info.sourceId && info.excerptSlug) {
        return "/library/spools/" + encodeURIComponent(info.sourceId) + "/" + encodeURIComponent(info.excerptSlug) + "/preview-drawer" + libTq;
      }
      if (info.kind === "stack" && info.sourceBlob === "spool" && (info.sourceId || info.slug)) {
        return "/library/spools/" + encodeURIComponent(info.sourceId || info.slug) + "/preview-drawer" + libTq;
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

    function syncBottomDrawer() {
      var swarmApi = ctx.getSwarmApi();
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
          var focusId = ctx.getFocusId();
          var hasFocus = !!(focusId && DATA.nodes[focusId]);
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
        var tInfo = typeof window.Autocrank.classifySwarm === "function" ? window.Autocrank.classifySwarm(swRun) : null;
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
        if (typeof window.Autocrank.syncSwarmIndicator === "function") {
          window.Autocrank.syncSwarmIndicator(swRun);
        }
      }
    }

    function renderPreviewDrawerMath(drawer) {
      if (!drawer) return;
      var extraMacros = null;
      var island = drawer.querySelector('script[data-spool-macros="1"]');
      if (island) {
        try { extraMacros = JSON.parse(island.textContent || "{}"); } catch (_) {}
      }
      drawer._acExtraMacros = extraMacros;
      if (typeof renderAutocrankMath === "function") {
        renderAutocrankMath(drawer, extraMacros || undefined);
      }
    }

    function loadPreviewForNode(id) {
      if (!previewDrawer || !id || !DATA.nodes[id]) return;
      var url = previewUrlForNode(id, DATA.nodes[id]);
      if (!url) return;
      if (previewLoadedId === id && previewCache.has(id) && !previewDrawer.querySelector(".pm-inline-drawer")) return;
      var cachedPreview = previewCache.get(id);
      if (cachedPreview) {
        previewLoadedId = id;
        previewDrawer.innerHTML = cachedPreview;
        renderPreviewDrawerMath(previewDrawer);
        return;
      }
      previewLoadedId = id;
      previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Loading preview&hellip;</div><div class="cb-preview-ctx-col"></div>';
      fetch(url, { cache: "no-store" })
        .then(function (r) { if (!r.ok) throw new Error("HTTP " + r.status); return r.text(); })
        .then(function (html) {
          previewCache.set(id, html);
          if (previewLoadedId !== id || !previewOpen) return;
          previewDrawer.innerHTML = html;
          renderPreviewDrawerMath(previewDrawer);
        })
        .catch(function () {
          if (previewLoadedId !== id) return;
          previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Preview unavailable.</div><div class="cb-preview-ctx-col"></div>';
        });
    }

    function setPreviewOpen(open) {
      if (!previewDrawer || !previewBtn) return;
      previewOpen = !!open;
      var pinnedId = ctx.getPinnedId();
      if (previewOpen && bottomTab === "preview") {
        if (pinnedId) loadPreviewForNode(pinnedId);
        else renderEmptyPreview();
      }
      syncBottomDrawer();
      var swarmApi = ctx.getSwarmApi();
      var swRun = swarmApi ? swarmApi.getRun() : null;
      if (previewOpen && bottomTab === "logs" && swRun && swRun.cards && swRun.cards.length) {
        var pick = swarmApi.pickDefaultCard(swRun);
        if (pick) swarmApi.openLog(pick);
        swarmApi.renderState(swRun);
      }
      if (!previewOpen) ctx.flushPendingBoardReload();
    }

    if (tabPreviewBtn) {
      tabPreviewBtn.addEventListener("click", function () {
        bottomTab = "preview";
        setPreviewOpen(true);
        var pinnedId = ctx.getPinnedId();
        if (pinnedId) loadPreviewForNode(pinnedId);
        else renderEmptyPreview();
        ctx.flushPendingBoardReload();
      });
    }
    if (tabLogsBtn) {
      tabLogsBtn.addEventListener("click", function () {
        var swarmApi = ctx.getSwarmApi();
        if (!swarmApi) return;
        swarmApi.openLogs(true);
        var swRun = swarmApi.getRun();
        if (swRun) swarmApi.renderState(swRun);
      });
    }

    if (previewBtn) {
      previewBtn.addEventListener("click", function () {
        setPreviewOpen(!previewOpen);
      });
    }

    if (previewDrawer) {
      previewDrawer.addEventListener("click", function (ev) {
        var expBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-expand-stack]") : null;
        if (expBtn) {
          ev.preventDefault();
          var sid = expBtn.getAttribute("data-cb-expand-stack");
          if (sid) {
            var toggle = document.querySelector('#cb-stage [data-toggle-stack="' + CSS.escape(sid) + '"]');
            if (toggle) toggle.click();
          }
          return;
        }
        var jump = ev.target && ev.target.closest ? ev.target.closest("[data-cb-jump]") : null;
        if (!jump) return;
        ev.preventDefault();
        var targetId = jump.getAttribute("data-cb-jump");
        if (targetId) ctx.focusNode(targetId);
      });
    }

    if (drawerSash && previewDrawer) {
      var dStartY = 0, dStartH = 0;
      function activeBottomPane() {
        var swarmApi = ctx.getSwarmApi();
        var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
        if (bottomTab === "logs" && swDrawer && !swDrawer.hidden) return swDrawer;
        return previewDrawer;
      }
      function finishDrawerDrag() {
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
        if (previewH < 90) {
          previewH = 220;
          setPreviewOpen(false);
        } else {
          previewH = Math.max(120, previewH);
          previewDrawer.style.height = previewH + "px";
          var swarmApi = ctx.getSwarmApi();
          var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
          if (swDrawer) swDrawer.style.height = previewH + "px";
          previewOpen = true;
          syncBottomDrawer();
          try { localStorage.setItem("autocrank_board_preview_h", String(previewH)); } catch (e) {}
        }
      }
      window.Autocrank.dom.bindDragHandle(drawerSash, {
        draggingClass: "is-active",
        canStart: function (ev) { return ev.button === 0; },
        onStart: function (ev) {
          dStartY = ev.clientY;
          var pane = activeBottomPane();
          dStartH = previewOpen ? pane.getBoundingClientRect().height : 0;
          document.body.style.cursor = "row-resize";
          document.body.style.userSelect = "none";
          if (!previewOpen) setPreviewOpen(true);
        },
        onMove: function (ev) {
          var maxH = Math.max(180, Math.min(620, window.innerHeight - 200));
          var nextH = Math.max(60, Math.min(maxH, dStartH + (dStartY - ev.clientY)));
          previewH = Math.round(nextH);
          previewDrawer.style.height = previewH + "px";
          var swarmApi = ctx.getSwarmApi();
          var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
          if (swDrawer) swDrawer.style.height = previewH + "px";
        },
        onEnd: finishDrawerDrag,
        onReset: function () { setPreviewOpen(!previewOpen); },
      });
    }

    // ---- Sign-off Queue Modal ----
    var lastSignoffUrl = null;
    var lastSignoffHeading = null;
    function openSignoffModal(url, heading) {
      if (!signoffModal || !modalBody) return;
      lastSignoffUrl = url;
      lastSignoffHeading = heading;
      var seq = ++signoffSeq;
      if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
      var opts = { cache: "no-store" };
      if (typeof AbortController === "function") {
        signoffAbort = new AbortController();
        opts.signal = signoffAbort.signal;
      }
      if (modalTitle) modalTitle.textContent = heading || "Human sign-off";
      modalBody.innerHTML = '<div class="cb-modal-empty small muted">Loading sign-off items\u2026</div>';
      if (!signoffModal.open && typeof signoffModal.showModal === "function") signoffModal.showModal();
      fetch(url, opts)
        .then(function (r) {
          return r.text().then(function (txt) {
            if (!r.ok) {
              var parsed = null;
              try { parsed = JSON.parse(txt); } catch (_) {}
              var msg = window.Autocrank.dom && window.Autocrank.dom.extractHttpError
                ? window.Autocrank.dom.extractHttpError(r.status, parsed, txt)
                : ((txt || "").trim() || ("HTTP " + r.status));
              throw new Error(msg);
            }
            return txt;
          });
        })
        .then(function (html) {
          if (seq !== signoffSeq || !signoffModal.open) return;
          modalBody.innerHTML = html;
          if (typeof renderAutocrankMath === "function") renderAutocrankMath(modalBody);
        })
        .catch(function (err) {
          if (seq !== signoffSeq || !signoffModal.open) return;
          var box = document.createElement("div");
          box.className = "cb-modal-empty small t-err";
          box.setAttribute("role", "alert");
          box.textContent = "Failed to load sign-off items: " + ((err && err.message) ? err.message : "network error");
          modalBody.innerHTML = "";
          modalBody.appendChild(box);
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
        ctx.flushPendingBoardReload();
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
            vBtn.textContent = wasVerified ? "Reverting\u2026" : "Verifying\u2026";
            var row = vBtn.closest(".cb-modal-row");
            setModalRowError(row, null);
            window.Autocrank.dom.postForm(vUrl, { csrf: DATA.csrf, status: targetStatus }, { headers: { "Accept": "application/json" } })
              .then(function (r) { if (!r.ok) throw new Error(r.error || ("HTTP " + r.status)); return r.data; })
              .then(function () {
                ctx.markBoardReloadPending();
                vBtn.disabled = false;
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
                  vBtn.textContent = "Verified \u2713";
                  vBtn.setAttribute("title", "Click again to undo verification");
                  if (row) {
                    row.classList.add("is-verified");
                    var badge = row.querySelector(".cb-modal-status");
                    if (badge) { badge.className = "badge success cb-modal-status"; badge.textContent = "verified"; }
                  }
                }
              })
              .catch(function (err) {
                vBtn.disabled = false;
                vBtn.textContent = wasVerified ? "Retry undo" : "Retry verify";
                setModalRowError(row, (err && err.message) ? err.message : "Verification request failed.");
              });
            return;
          }
          var cBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-clear-suspect-url]") : null;
          if (cBtn) {
            ev.preventDefault();
            var cUrl = cBtn.getAttribute("data-cb-clear-suspect-url");
            var cRow = cBtn.closest(".cb-modal-row");
            setModalRowError(cRow, null);
            if (cBtn.getAttribute("data-cb-armed") !== "1") {
              cBtn.setAttribute("data-cb-armed", "1");
              cBtn.textContent = "Confirm clear suspect";
              cBtn.classList.add("danger");
              if (cRow) {
                var det = cRow.querySelector("details.cb-modal-preview");
                if (det) det.open = true;
              }
              return;
            }
            var stillUnverified = cBtn.getAttribute("data-cb-still-unverified") === "1";
            var clearSeq = signoffSeq;
            cBtn.disabled = true;
            cBtn.textContent = "Clearing\u2026";
            window.Autocrank.dom.postForm(cUrl, { csrf: DATA.csrf, suspect: "0" }, { headers: { "Accept": "application/json" } })
              .then(function (r) { if (!r.ok) throw new Error(r.error || ("HTTP " + r.status)); return r.data; })
              .then(function () {
                ctx.markBoardReloadPending();
                if (stillUnverified && lastSignoffUrl && signoffModal && signoffModal.open && clearSeq === signoffSeq) {
                  openSignoffModal(lastSignoffUrl, lastSignoffHeading);
                  return;
                }
                cBtn.textContent = "Cleared \u2713";
                cBtn.classList.remove("danger");
                if (cRow) {
                  cRow.classList.add("is-verified");
                  var badge = cRow.querySelector(".cb-modal-status");
                  if (badge) { badge.className = "badge muted cb-modal-status"; badge.textContent = "cleared"; }
                }
              })
              .catch(function (err) {
                cBtn.disabled = false;
                cBtn.setAttribute("data-cb-armed", "1");
                cBtn.textContent = "Retry clear";
                setModalRowError(cRow, (err && err.message) ? err.message : "Clear suspect request failed.");
              });
          }
        });
      }
    }

    // ---- Referee Launch & Live Log Modal ----
    if (inspRefBtn && inspDriver) {
      inspRefBtn.addEventListener("click", function () {
        var activeId = ctx.getFocusId();
        var info = activeId ? DATA.nodes[activeId] : null;
        if (!info || !info.canReferee || !info.cardKey || !DATA.liveRef) return;
        ctx.setPinnedId(activeId);
        ctx.setStartingKey(info.cardKey);
        ctx.syncInspActions(info);
        clearInspError();
        var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/run-referee";
        window.Autocrank.dom.postForm(url, { csrf: DATA.csrf, driver: inspDriver.value }, { headers: { "X-Autocrank-Async": "1" } })
          .then(function (r) {
            if (!r.ok) throw new Error(r.error || ("HTTP " + r.status));
            return r.data;
          })
          .then(function (res) {
            ctx.setStartingKey(null);
            if (res && res.key && res.job_id) {
              ctx.getRunningRefs()[res.key] = res.job_id;
            }
            ctx.syncRefLights();
            ctx.scheduleRefPoll();
          })
          .catch(function (err) {
            ctx.setStartingKey(null);
            ctx.syncRefLights();
            setInspError("Run referee failed: " + ((err && err.message) ? err.message : "network error"), activeId);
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
      var det = (info && info.cardKey) ? ctx.getRunningDetails()[info.cardKey] : null;
      if (refLogTitle) refLogTitle.textContent = "Referee log: " + ((info && info.title) || (info && info.cardKey) || jid);
      if (refLogOpen && info && info.thread && info.slug) {
        refLogOpen.setAttribute("href", "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug));
        if (!DATA.staticExport) refLogOpen.setAttribute("data-card-modal", info.thread + "/" + info.slug);
      }
      if (!refLogModal.open) {
        refLogModal.showModal();
      }
      if (!same) {
        closeRefLogStream();
        refLogPre.textContent = "";
        if (refLogCancel) {
          refLogCancel.hidden = false;
          refLogCancel.disabled = false;
          refLogCancel.textContent = "Cancel";
        }
        if (refLogStatus) {
          var prefix = (det && det.label) ? (det.label + " \u00b7 ") : "";
          refLogStatus.textContent = prefix + "Running\u2026";
        }
        var refStreamRunning = true;
        var refStream = window.Autocrank.dom.streamJob(refLogPre, {
          streamUrl: "/api/jobs/" + encodeURIComponent(jid) + "/stream",
          localOnly: true,
          stickToBottom: true,
          onDone: function (_line, wasCancelled) {
            refStreamRunning = false;
            if (refLogCancel) refLogCancel.hidden = true;
            if (refLogStatus) refLogStatus.textContent = wasCancelled ? "Cancelled" : "Finished";
            ctx.markBoardReloadPending();
            refLogEs = null;
          },
          onError: function (line) {
            var wasRunning = refStreamRunning;
            refStreamRunning = false;
            if (refLogCancel) refLogCancel.hidden = true;
            if (line === "[error] stream closed") {
              if (refLogStatus && wasRunning) {
                refLogStatus.textContent = "Stream closed";
              }
            } else {
              if (refLogStatus) refLogStatus.textContent = "Failed";
              ctx.markBoardReloadPending();
            }
            refLogEs = null;
          },
        });
        refLogEs = refStream;
      }
    }

    if (refLogCancel) {
      refLogCancel.addEventListener("click", function () {
        if (!refLogJobId || refLogCancel.disabled) return;
        var jid = refLogJobId;
        refLogCancel.disabled = true;
        refLogCancel.textContent = "Cancelling\u2026";
        if (refLogStatus) refLogStatus.textContent = "Cancelling\u2026";
        window.Autocrank.dom.postJson("/api/jobs/" + encodeURIComponent(jid) + "/cancel")
          .then(function (res) {
            if (!res.ok) {
              refLogCancel.disabled = false;
              refLogCancel.textContent = "Cancel";
              if (refLogStatus) {
                refLogStatus.textContent = (res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")");
              }
            }
          })
          .catch(function () {
            refLogCancel.disabled = false;
            refLogCancel.textContent = "Cancel";
            if (refLogStatus) refLogStatus.textContent = "Cancel request failed";
          });
      });
    }

    function closeRefLogModal() {
      if (refLogModal && refLogModal.open) refLogModal.close();
    }

    if (refLogModal) {
      if (refLogClose) refLogClose.addEventListener("click", closeRefLogModal);
      window.Autocrank.dom.bindDialog(refLogModal, {
        onBackdropClose: closeRefLogModal,
        onClose: function () {
          closeRefLogStream();
          refLogJobId = null;
          ctx.flushPendingBoardReload();
        },
      });
    }

    if (inspRefLive) {
      inspRefLive.addEventListener("click", function () {
        var activeId = ctx.getFocusId();
        var info = activeId ? DATA.nodes[activeId] : null;
        var swKey = inspRefLive.getAttribute("data-swarm-key");
        var swarmApi = ctx.getSwarmApi();
        var swRun = swarmApi ? swarmApi.getRun() : null;
        if (swKey && swRun && swRun.cards) {
          var swCard = null;
          for (var si = 0; si < swRun.cards.length; si++) {
            if (swRun.cards[si].key === swKey) { swCard = swRun.cards[si]; break; }
          }
          if (swCard) {
            if (activeId) ctx.setPinnedId(activeId);
            swarmApi.openLogs(true, swCard);
            swarmApi.renderState(swRun);
            return;
          }
        }
        var jid = inspRefLive.getAttribute("data-job-id") || (info && info.cardKey ? ctx.getRunningRefs()[info.cardKey] : null);
        if (!jid) return;
        if (activeId) ctx.setPinnedId(activeId);
        openRefLogModal(info, jid);
      });
    }

    if (inspCopyPrompt) {
      inspCopyPrompt.addEventListener("click", function () {
        var activeId = ctx.getFocusId();
        var info = activeId ? DATA.nodes[activeId] : null;
        if (!info || !info.canReferee) return;
        var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-prompt";
        copyRefereePrompt(inspCopyPrompt, url);
      });
    }
    if (inspSignoffBtn) {
      inspSignoffBtn.addEventListener("click", function () {
        var activeId = ctx.getFocusId();
        var info = activeId ? DATA.nodes[activeId] : null;
        if (!info || info.kind !== "card") return;
        ctx.setPinnedId(activeId);
        var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/signoff-modal";
        openSignoffModal(url, "Human sign-off \u2014 " + info.title);
      });
    }
    if (signoffBtn) {
      signoffBtn.addEventListener("click", function () {
        openSignoffModal(DATA.signoffScopeUrl, "Human sign-off queue");
      });
    }

    function syncRefReportsBtn(info) {
      var curId = ctx.getFocusId();
      if (inspErrEl && !inspErrEl.hidden && inspErrNodeId && curId !== inspErrNodeId) {
        clearInspError();
      }
      if (!inspRefReportsBtn) return;
      var count = (info && info.kind === "card" && !DATA.staticExport) ? (info.refereeReportCount || 0) : 0;
      inspRefReportsBtn.hidden = count <= 0;
      if (count > 0) {
        inspRefReportsBtn.textContent = count === 1 ? "Report" : ("Reports (" + count + ")");
        inspRefReportsBtn.disabled = false;
      }
    }
    if (inspRefReportsBtn) {
      inspRefReportsBtn.addEventListener("click", function () {
        var activeId = ctx.getFocusId();
        var info = activeId ? DATA.nodes[activeId] : null;
        if (!info || info.kind !== "card" || !refReportModal) return;
        clearInspError();
        ctx.setPinnedId(activeId);
        var mySeq = ++refReportSeq;
        var origLabel = inspRefReportsBtn.textContent;
        inspRefReportsBtn.disabled = true;
        inspRefReportsBtn.textContent = "Loading\u2026";
        var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-report";
        window.Autocrank.dom.getJson(url, { cache: "no-store" })
          .then(function (res) {
            if (!res.ok) throw new Error((res.body && res.body.error) || ("HTTP " + res.status));
            return res.body;
          })
          .then(function (data) {
            if (mySeq !== refReportSeq) return;
            inspRefReportsBtn.disabled = false;
            inspRefReportsBtn.textContent = origLabel;
            if (typeof window.Autocrank.openRefereeReportModal === "function") {
              window.Autocrank.openRefereeReportModal(refReportModal, data, null);
            }
          })
          .catch(function (err) {
            if (mySeq !== refReportSeq) return;
            inspRefReportsBtn.disabled = false;
            inspRefReportsBtn.textContent = origLabel;
            setInspError("Could not load referee reports: " + ((err && err.message) ? err.message : "network error"), activeId);
          });
      });
    }

    return {
      getPreviewOpen: function () { return previewOpen; },
      setPreviewOpenRaw: function (v) { previewOpen = !!v; previewLoadedId = null; },
      setPreviewOpen: setPreviewOpen,
      getBottomTab: function () { return bottomTab; },
      setBottomTab: function (v) { bottomTab = v; },
      syncBottomDrawer: syncBottomDrawer,
      syncRefReportsBtn: syncRefReportsBtn,
      loadPreviewForNode: loadPreviewForNode,
      renderEmptyPreview: renderEmptyPreview,
      isAnyModalOpen: function () {
        return !!((signoffModal && signoffModal.open) || (refLogModal && refLogModal.open) || (refReportModal && refReportModal.open));
      }
    };
  }

  // ---- Board layers (source frames, stack edges, dead ends) ----
  function createBoardLayers(ctx) {
    var DATA = ctx.DATA;
    var vp = ctx.vp;
    var stage = ctx.stage;
    var svgEl = ctx.svgEl;
    var staticEdgesG = ctx.staticEdgesG;
    var stackEdgesG = ctx.stackEdgesG;
    var srcFramesEl = ctx.srcFramesEl;
    var nodesWrap = ctx.nodesWrap;
    var deadLayerEl = ctx.deadLayerEl;
    var deadUnattachedEl = ctx.deadUnattachedEl;
    var deadBtn = ctx.deadBtn;
    var frontierBtn = ctx.frontierBtn;
    var previewDrawer = ctx.previewDrawer;
    var baseStageH = ctx.baseStageH;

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

    var showDead = false;
    var openDeadSkirtCardId = null;
    var openUnattachedDead = false;

    // ---- Collapsible Source Paper Stacks ----
    var D = window.Autocrank.dom;
    var escHtml = D.esc;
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

    var fwdAdj = null;
    var revAdj = null;
    var chainCache = Object.create(null);

    function ensureGraphAdj() {
      if (fwdAdj) return;
      fwdAdj = Object.create(null);
      revAdj = Object.create(null);
      var edges = DATA.graphEdges || [];
      for (var i = 0; i < edges.length; i++) {
        var u = edges[i][0], v = edges[i][1];
        if (!fwdAdj[u]) fwdAdj[u] = [];
        fwdAdj[u].push(v);
        if (!revAdj[v]) revAdj[v] = [];
        revAdj[v].push(u);
      }
    }

    function bfsChain(start, adj) {
      var seen = Object.create(null);
      seen[start] = true;
      var q = [start], out = [];
      for (var head = 0; head < q.length; head++) {
        var nbrs = adj[q[head]];
        if (!nbrs) continue;
        for (var i = 0; i < nbrs.length; i++) {
          var n = nbrs[i];
          if (!seen[n]) { seen[n] = true; out.push(n); q.push(n); }
        }
      }
      return out;
    }

    function getDependencyChain(id) {
      var inf = DATA.nodes[id];
      if (!inf) return { prereqs: [], dependents: [] };
      if (Array.isArray(inf.prereqs) && Array.isArray(inf.dependents)) {
        return { prereqs: inf.prereqs, dependents: inf.dependents };
      }
      if (chainCache[id]) return chainCache[id];
      ensureGraphAdj();
      var res = { prereqs: bfsChain(id, revAdj), dependents: bfsChain(id, fwdAdj) };
      chainCache[id] = res;
      return res;
    }

    function summarizeSourceGroup(g) {
      var total = g.items.length;
      var ver = 0, susp = 0, todo = 0;
      var depMap = Object.create(null);
      var citeCards = Object.create(null);
      var directSignoff = 0;
      g.items.forEach(function (id) {
        var inf = DATA.nodes[id];
        if (inf.isSuspect || inf.statusTone === "err") susp++;
        else if (inf.statusTone === "ok") ver++;
        else todo++;
        getDependencyChain(id).dependents.forEach(function (d) { depMap[d] = true; });
        if (inf.statusTone !== "ok") directSignoff++;
      });
      (DATA.sourceEdges || []).forEach(function (se) {
        if (g.items.indexOf(se.from) !== -1) citeCards[se.to] = true;
      });
      var isSpool = g.blob === "spool";
      var tone = "ok", code = "", stateLabel = isSpool ? "spool" : "verified", badgeTone = "success";
      if (susp > 0) { tone = "err"; code = susp + " SUSP"; stateLabel = susp + " suspect"; badgeTone = "error"; }
      else if (todo > 0) {
        tone = "warn";
        if (isSpool) {
          code = "ADOPT";
          stateLabel = "adopted";
        } else {
          code = ver + "/" + total + " VER";
          stateLabel = ver + "/" + total + " verified";
        }
        badgeTone = "warning";
      }
      var depList = Object.keys(depMap);
      var dependentCards = depList.filter(function (id) { return id.indexOf("card:") === 0; }).length;
      return {
        total: total, ver: ver, susp: susp, todo: todo,
        tone: tone, code: code, stateLabel: stateLabel, badgeTone: badgeTone,
        dependents: depList, dependentCards: dependentCards,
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
      // Batch all layout reads (offsetTop) BEFORE mutating SVG paths/classes to prevent O(E) forced reflows.
      var computed = meta.edgePaths.map(function (entry) {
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
        return { path: entry.path, d: d, clipped: clipped };
      });
      for (var i = 0; i < computed.length; i++) {
        computed[i].path.setAttribute("d", computed[i].d);
        computed[i].path.classList.toggle("is-clipped-edge", computed[i].clipped);
      }
    }

    function layoutSourceStacks() {
      if (!hasAnyMultiSource || !nodesWrap || !srcFramesEl || !stackEdgesG) return;

      // Hide static source edges once; dynamic <g id="cb-stack-edges"> renders all source stack wires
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

      var nodeById = ctx.getNodeById();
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
          var isSpool = g.blob === "spool";
          var stackId = "stack:" + g.sid;
          var rect = { x: baseX, y: curY, w: 224, h: 76 };
          geomById[stackId] = rect;

          // Hide individual excerpt nodes while folded & derive live/static-safe source href
          var stackHref = "";
          g.items.forEach(function (cid) {
            activeStackForChild[cid] = stackId;
            var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
            if (childEl) {
              if (!stackHref && !isSpool) {
                var ca = childEl.querySelector("a.cb-open-link");
                var rawH = ca ? (ca.getAttribute("href") || "") : "";
                if (rawH) {
                  stackHref = rawH.replace(/\/e\/[^/?]+\/index\.html$/, "/index.html").replace(/\/e\/[^/?]+(?=(\?|$))/, "");
                }
              }
              childEl.classList.remove("is-in-scroll");
              childEl.hidden = true;
            }
            if (ctx.getPinnedId() === cid) ctx.setPinnedId(stackId);
          });
          if (isSpool) {
            stackHref = "/library/spools?mount=" + encodeURIComponent(g.sid) + (DATA.activeThread ? ("&t=" + encodeURIComponent(DATA.activeThread)) : "");
          } else if (!stackHref) {
            stackHref = "/library/" + encodeURIComponent(g.sid);
          }

          // Register stack metadata in DATA.nodes
          DATA.nodes[stackId] = {
            kind: "stack",
            sourceId: g.sid,
            sourceBlob: g.blob,
            sourceCitation: g.citation,
            slug: isSpool ? ("@" + g.sid) : g.sid,
            title: g.citation,
            state: sum.stateLabel,
            tone: sum.badgeTone,
            statusTone: sum.tone,
            isSuspect: sum.susp > 0,
            prereqs: [],
            dependents: sum.dependents,
            dependentCards: sum.dependentCards,
            blockers: sum.susp > 0 ? [isSpool ? "Contains suspect spool item. Expand stack to inspect." : "Contains suspect excerpt. Expand stack to inspect."] : [],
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
          var kindBadge = isSpool ? "SPOOL" : ("SRC &middot; " + escHtml(g.blob));
          var itemWord = isSpool ? "items" : "excerpts";
          stackEl.innerHTML =
            '<div class="slot-top">' +
              '<span class="slot-top-left">' +
                '<button type="button" class="cb-stack-chev" aria-expanded="false" data-toggle-stack="' + escHtml(g.sid) + '" title="Expand ' + sum.total + ' ' + itemWord + '" aria-label="Expand ' + itemWord + '">' + chevSvg() + '</button>' +
                '<span class="c-kind is-src">' + kindBadge + '</span>' +
              '</span>' +
              '<span class="slot-top-right">' +
                '<span class="slot-status-wrap">' + statusChipHtml(sum.tone, sum.code) + '</span>' +
                '<a class="cb-open-link" draggable="false" title="' + (isSpool ? 'Open in Spools' : 'Open in Library') + '" aria-label="' + (isSpool ? 'Open spool' : 'Open source') + '">&#8599;</a>' +
              '</span>' +
            '</div>' +
            '<button type="button" class="cb-card-title slot-title-1" aria-pressed="false" style="padding-left:19px">' + escHtml(g.citation) + '</button>' +
            '<div class="slot-foot" style="padding-left:19px">' +
              '<span class="slot-foot-left mono t-sub">' + sum.total + ' ' + itemWord + ' &middot; click &rsaquo;</span>' +
              '<span class="slot-foot-right mono t-sub">' + sum.citeCount + (sum.citeCount === 1 ? ' use' : ' uses') + '</span>' +
            '</div>';
          var stackLink = stackEl.querySelector("a.cb-open-link");
          if (stackLink) stackLink.setAttribute("href", stackHref);
          nodesWrap.appendChild(stackEl);
          if (typeof window.Autocrank.renderMath === "function") {
            var stTitle = stackEl.querySelector(".cb-card-title");
            if (stTitle) window.Autocrank.renderMath(stTitle);
          }
          ctx.bindNodeInteractions(stackEl);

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

          if (ctx.getPinnedId() === "stack:" + g.sid) ctx.setPinnedId(g.items[0] || null);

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

      // Render live SVG Bezier curves in stage coordinates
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
          ctx.renderHighlight();
        });
      });

      ctx.refreshNodeAndEdgeIndex();
    }

    // ---- Dead Ends Flush Nest Layer ----
    function clearDeadPeerHighlights() {
      ctx.getNodeEls().forEach(function (el) {
        el.classList.remove("is-dead-peer");
      });
    }

    function highlightDeadPeers(deadItem) {
      clearDeadPeerHighlights();
      if (!deadItem) return;
      var nodeById = ctx.getNodeById();
      var peers = (deadItem.targets || []).concat(deadItem.deps || []);
      peers.forEach(function (cid) {
        if (nodeById[cid]) nodeById[cid].classList.add("is-dead-peer");
      });
    }

    function selectDeadEnd(deadId) {
      if (!deadId || !DATA.nodes[deadId]) return;
      ctx.setPinnedId(deadId);
      ctx.setHoveredId(null);
      ctx.setFrontierOnly(false);
      if (frontierBtn) {
        frontierBtn.setAttribute("aria-pressed", "false");
        frontierBtn.classList.remove("is-on");
      }
      ctx.renderHighlight();
      if (!DATA.staticExport && previewDrawer) {
        if (!ctx.isPreviewOpen()) ctx.setPreviewOpen(true);
        else ctx.loadPreviewForNode(deadId);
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

      // Group dead ends under attached live cards (targets as x, deps as down-right; deduplicated per card)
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
          byCard[cid].push({ dead: d, role: "\u00d7", roleLabel: "Failed attack targeting this card" });
        });
        (d.deps || []).forEach(function (cid) {
          if (!DATA.nodes[cid]) return;
          attachedAny = true;
          if (seenForThis[cid]) return;
          seenForThis[cid] = true;
          if (!byCard[cid]) byCard[cid] = [];
          byCard[cid].push({ dead: d, role: "\u2198", roleLabel: "Failed branch depending on this card" });
        });
        if (!attachedAny) {
          unattached.push(d);
        }
      });

      var pinnedId = ctx.getPinnedId();
      function makeDeadRow(d, glyph, titleAttr, withHover) {
        var onMap = {
          click: function (ev) { ev.stopPropagation(); selectDeadEnd(d.id); }
        };
        if (withHover) {
          onMap.mouseenter = function () { highlightDeadPeers(d); };
          onMap.mouseleave = clearDeadPeerHighlights;
        }
        return D.el("button", {
          type: "button",
          className: "cb-dead-row" + (ctx.getPinnedId() === d.id ? " is-selected" : ""),
          title: titleAttr,
          on: onMap
        }, [
          D.el("span", { className: "mono t-mute cb-dead-row-glyph", text: glyph }),
          D.el("span", { className: "cb-dead-row-title", text: d.title }),
          d.hasCx ? D.el("span", { className: "mono t-mute dead-cx-tag", text: "cx" }) : null
        ]);
      }

      deadLayerEl.innerHTML = "";
      Object.keys(byCard).forEach(function (cid) {
        var host = DATA.nodes[cid];
        if (!host) return;
        var entries = byCard[cid];
        var isOpen = openDeadSkirtCardId === cid;
        var anyCx = entries.some(function (e) { return !!e.dead.hasCx; });
        var hasActiveDead = entries.some(function (e) { return e.dead.id === pinnedId; });

        var skirt = D.el("div", {
          className: "cb-dead-skirt" + (isOpen ? " is-open" : "") + (hasActiveDead ? " is-active" : ""),
          "data-host-id": cid,
          style: { left: host.x.toFixed(1) + "px", top: (host.y + host.h - 1).toFixed(1) + "px", width: host.w.toFixed(1) + "px" }
        }, [
          D.el("button", {
            type: "button",
            className: "cb-dead-skirt-btn",
            "aria-expanded": isOpen ? "true" : "false",
            on: {
              click: function (ev) {
                ev.stopPropagation();
                openUnattachedDead = false;
                openDeadSkirtCardId = isOpen ? null : cid;
                clearDeadPeerHighlights();
                renderDeadEnds();
              }
            }
          }, [
            D.el("span", { className: "cb-dead-skirt-left" }, [
              D.el("span", { className: "c-kind is-dead", text: "DEAD" }),
              D.el("span", { className: "mono t-sub", text: "\u00b7 " + entries.length + " pruned" }),
              anyCx ? D.el("span", { className: "mono t-mute dead-cx-tag", text: "cx" }) : null
            ]),
            D.el("span", { className: "cb-dead-skirt-chev", text: isOpen ? "\u25be" : "\u25b8" })
          ]),
          isOpen ? D.el("div", { className: "cb-dead-pop" }, entries.map(function (item) {
            return makeDeadRow(item.dead, item.role, item.dead.title + " \u2014 " + item.roleLabel, true);
          })) : null
        ]);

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
            deadUnattachedEl.appendChild(D.el("div", { className: "cb-dead-unattached-pop" }, unattached.map(function (d) {
              return makeDeadRow(d, "\u00d7", d.title, false);
            })));
          }
          deadUnattachedEl.appendChild(D.el("button", {
            type: "button",
            className: "cb-hud-btn cb-dead-unattached-btn" + (openUnattachedDead ? " is-on" : ""),
            "aria-expanded": openUnattachedDead ? "true" : "false",
            html: '<span class="c-kind is-dead">DEAD</span><span>Thread dead ends (' + unattached.length + ')</span><span class="cb-dead-skirt-chev">' + (openUnattachedDead ? '\u25be' : '\u25b8') + '</span>',
            on: {
              click: function (ev) {
                ev.stopPropagation();
                openDeadSkirtCardId = null;
                openUnattachedDead = !openUnattachedDead;
                renderDeadEnds();
              }
            }
          }));
        }
      }
      syncDeadSkirtDimming();
    }

    function syncDeadSkirtDimming() {
      if (!deadLayerEl) return;
      var nodeById = ctx.getNodeById();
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
        var pinnedId = ctx.getPinnedId();
        if (pinnedId && pinnedId.indexOf("dead:") === 0) {
          ctx.setPinnedId(null);
          if (ctx.isPreviewOpen()) ctx.renderEmptyPreview();
          ctx.renderHighlight();
        }
      }
      renderDeadEnds();
    }

    if (typeof window.Autocrank.renderMath === "function") {
      stage.querySelectorAll(".cb-node .cb-card-title").forEach(function (el) {
        var t = el.textContent || "";
        if (t.indexOf("$") !== -1 || t.indexOf("\\") !== -1) window.Autocrank.renderMath(el);
      });
    }
    if (hasAnyMultiSource) {
      layoutSourceStacks();
    }

    return {
      SRC_ITEM_H: SRC_ITEM_H,
      getDependencyChain: getDependencyChain,
      updateScrollGroupEdges: updateScrollGroupEdges,
      getActiveStackForChild: function (id) { return activeStackForChild[id] || null; },
      getScrollGroupMeta: function (sid) { return scrollGroupMeta[sid] || null; },
      unfoldSourceForNode: function (id, info) {
        if (info && info.kind === "source" && activeStackForChild[id] && info.sourceId) {
          expandedSources[info.sourceId] = true;
          layoutSourceStacks();
        }
      },
      getShowDead: function () { return showDead; },
      setShowDead: setShowDead,
      renderDeadEnds: renderDeadEnds,
      syncDeadSkirtDimming: syncDeadSkirtDimming,
      closeDeadPopovers: closeDeadPopovers,
      focusDeadEndAnchor: function (id, anchorCard) {
        if (!showDead) showDead = true;
        if (anchorCard && DATA.nodes[anchorCard]) {
          openDeadSkirtCardId = anchorCard;
          openUnattachedDead = false;
        } else {
          openDeadSkirtCardId = null;
          openUnattachedDead = true;
        }
        selectDeadEnd(id);
      }
    };
  }

  // Initialize board overlays (preview drawer, sign-off modal, referee log modal) & layers (stacks, dead ends)
  overlays = createBoardOverlays({
      DATA: DATA,
      inspLegend: inspLegend,
      inspDetail: inspDetail,
      inspDriver: inspDriver,
      inspRefBtn: inspRefBtn,
      inspCopyPrompt: inspCopyPrompt,
      inspRefLive: inspRefLive,
      inspSignoffBtn: inspSignoffBtn,
      signoffBtn: signoffBtn,
      previewBtn: previewBtn,
      previewDrawer: previewDrawer,
      drawerSash: drawerSash,
      signoffModal: signoffModal,
      modalTitle: modalTitle,
      modalBody: modalBody,
      modalClose: modalClose,
      refLogModal: refLogModal,
      refLogTitle: refLogTitle,
      refLogStatus: refLogStatus,
      refLogOpen: refLogOpen,
      refLogClose: refLogClose,
      refLogPre: refLogPre,
      getSwarmApi: function () { return swarmApi; },
      getPinnedId: function () { return pinnedId; },
      setPinnedId: function (id) { pinnedId = id; },
      getFocusId: function () { return pinnedId || hoveredId; },
      getRunningRefs: function () { return runningRefs; },
      getRunningDetails: function () { return runningDetails; },
      setStartingKey: function (k) { startingKey = k; },
      markBoardReloadPending: function () { boardReloadPending = true; },
      flushPendingBoardReload: flushPendingBoardReload,
      focusNode: focusNode,
      syncInspActions: syncInspActions,
      syncRefLights: syncRefLights,
      scheduleRefPoll: scheduleRefPoll
  });

  layers = createBoardLayers({
      DATA: DATA,
      vp: vp,
      stage: stage,
      svgEl: svgEl,
      staticEdgesG: staticEdgesG,
      stackEdgesG: stackEdgesG,
      srcFramesEl: srcFramesEl,
      nodesWrap: nodesWrap,
      deadLayerEl: deadLayerEl,
      deadUnattachedEl: deadUnattachedEl,
      deadBtn: deadBtn,
      frontierBtn: frontierBtn,
      previewDrawer: previewDrawer,
      baseStageH: baseStageH,
      getPinnedId: function () { return pinnedId; },
      setPinnedId: function (id) { pinnedId = id; },
      setHoveredId: function (id) { hoveredId = id; },
      setFrontierOnly: function (v) { frontierOnly = !!v; },
      getNodeEls: function () { return nodeEls; },
      getNodeById: function () { return nodeById; },
      refreshNodeAndEdgeIndex: refreshNodeAndEdgeIndex,
      bindNodeInteractions: bindNodeInteractions,
      renderHighlight: renderHighlight,
      isPreviewOpen: function () { return !!(overlays && overlays.getPreviewOpen()); },
      setPreviewOpen: function (open) { if (overlays) overlays.setPreviewOpen(open); },
      loadPreviewForNode: function (id) { if (overlays) overlays.loadPreviewForNode(id); },
      renderEmptyPreview: function () { if (overlays) overlays.renderEmptyPreview(); }
  });

  // Pan on drag
  var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false;
  vp.addEventListener("mousedown", function (ev) {
    if (ev.button !== 0) return;
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached") || ev.target.closest(".cb-cards-drawer"))) return;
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
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached") || ev.target.closest(".cb-cards-drawer"))) return;
    if (!moved) {
      if (layers) layers.closeDeadPopovers();
      if (pinnedId || hoveredId) {
        pinnedId = null;
        hoveredId = null;
        if (overlays && overlays.getPreviewOpen()) overlays.renderEmptyPreview();
        renderHighlight();
      }
    }
  });
  vp.addEventListener("dblclick", function (ev) {
    if (ev.target.closest && (ev.target.closest(".cb-node") || ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-src-group-frame") || ev.target.closest(".cb-dead-skirt") || ev.target.closest(".cb-dead-unattached") || ev.target.closest(".cb-cards-drawer"))) return;
    fitBoard();
  });
  vp.addEventListener("wheel", function (ev) {
    if (ev.target.closest && (ev.target.closest(".cb-canvas-hud") || ev.target.closest(".cb-dead-unattached") || ev.target.closest(".cb-cards-drawer"))) return;
    var scrollBox = ev.target.closest && (ev.target.closest(".cb-src-group-scroll") || ev.target.closest(".cb-dead-pop"));
    if (scrollBox && scrollBox.scrollHeight > scrollBox.clientHeight + 1) return;
    ev.preventDefault();
    if (ev.ctrlKey || ev.metaKey) {
      if (!ev.deltaY) return;
      var r = vp.getBoundingClientRect();
      var factor = ev.deltaMode !== 0
        ? (ev.deltaY < 0 ? 1.12 : 0.89)
        : Math.exp(-Math.max(-60, Math.min(60, ev.deltaY)) * 0.01);
      zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
    } else {
      var mult = ev.deltaMode === 1 ? 28 : (ev.deltaMode === 2 ? 240 : 1);
      tx -= ev.deltaX * mult;
      ty -= ev.deltaY * mult;
      applyTransform();
    }
  }, { passive: false });

  var zIn = document.getElementById("cb-zoom-in");
  var zOut = document.getElementById("cb-zoom-out");
  var zFit = document.getElementById("cb-zoom-fit");
  if (zIn) zIn.addEventListener("click", function () { var r = vp.getBoundingClientRect(); var li = drawerLeftInset(); zoomAt(1.2, li + Math.max(160, r.width - li) * 0.5, r.height * 0.5); });
  if (zOut) zOut.addEventListener("click", function () { var r = vp.getBoundingClientRect(); var li = drawerLeftInset(); zoomAt(0.82, li + Math.max(160, r.width - li) * 0.5, r.height * 0.5); });
  if (zFit) zFit.addEventListener("click", fitBoard);

  if (frontierBtn) frontierBtn.addEventListener("click", function () {
    frontierOnly = !frontierOnly;
    pinnedId = null;
    if (overlays && overlays.getPreviewOpen()) overlays.renderEmptyPreview();
    frontierBtn.setAttribute("aria-pressed", frontierOnly ? "true" : "false");
    frontierBtn.classList.toggle("is-on", frontierOnly);
    renderHighlight();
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
      else if (ev.key === "Escape") { ev.preventDefault(); findInput.blur(); }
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
    if (layers) layers.setShowDead(!layers.getShowDead());
  });

  // Compact filterable Cards drawer (#cb-cards-drawer)
  var cardsToggleBtn = document.getElementById("cb-cards-toggle");
  var cardsDrawer = document.getElementById("cb-cards-drawer");
  var cardsCloseBtn = document.getElementById("cb-cards-close");
  var cardsSearchInp = document.getElementById("cb-cards-search");
  var cardsListEl = document.getElementById("cb-cards-list");
  var cardsCountEl = document.getElementById("cb-cards-count");
  var cardsFilter = "all";
  var cardsHighlightId = null;

  function activeDrawerCards() {
    var out = [];
    Object.keys(DATA.nodes || {}).forEach(function (id) {
      var info = DATA.nodes[id];
      if (!info || info.kind !== "card") return;
      if (!DATA.isWorkspace && info.isExternal) return;
      out.push({ id: id, info: info });
    });
    return out;
  }

  function resolveCardEditHref(id, info) {
    var el = nodeById[id];
    var a = el && el.querySelector("a.cb-open-link");
    return (a && a.getAttribute("href")) || (info && info.href) || "#";
  }

  function renderCardsDrawer() {
    if (!cardsListEl) return;
    var q = (cardsSearchInp ? cardsSearchInp.value : "").trim().toLowerCase();
    cardsListEl.innerHTML = "";
    var archived = Array.isArray(DATA.archivedCards) ? DATA.archivedCards : [];
    var items = [];
    if (cardsFilter === "archived") {
      items = archived.filter(function (c) {
        if (!q) return true;
        return (c.title + " " + c.thread + "/" + c.slug + " " + c.lifecycle).toLowerCase().indexOf(q) !== -1;
      });
    } else {
      items = activeDrawerCards().filter(function (entry) {
        var n = entry.info;
        if (cardsFilter === "frontier" && n.frontierRank == null) return false;
        if (cardsFilter === "todo" && !n.isTodo) return false;
        if (cardsFilter === "clean" && !n.isClean) return false;
        if (cardsFilter === "signoff" && !n.isSignoff) return false;
        if (!q) return true;
        return (n.title + " " + n.thread + "/" + n.slug + " " + (n.quietCode || "")).toLowerCase().indexOf(q) !== -1;
      });
      items.sort(function (a, b) {
        if (cardsFilter === "frontier") {
          var fa = a.info.frontierRank == null ? 1e9 : a.info.frontierRank;
          var fb = b.info.frontierRank == null ? 1e9 : b.info.frontierRank;
          if (fa !== fb) return fa - fb;
        }
        var ta = (a.info.thread + "/" + a.info.slug).toLowerCase();
        var tb = (b.info.thread + "/" + b.info.slug).toLowerCase();
        return ta < tb ? -1 : ta > tb ? 1 : 0;
      });
    }
    if (cardsCountEl) cardsCountEl.textContent = String(items.length);
    if (items.length === 0) {
      var empty = document.createElement("div");
      empty.className = "cb-cards-empty small muted";
      empty.textContent = cardsFilter === "archived"
        ? "No archived cards in this scope."
        : "No cards match this filter.";
      cardsListEl.appendChild(empty);
      return;
    }
    var frag = document.createDocumentFragment();
    items.forEach(function (it) {
      if (cardsFilter === "archived") {
        var row = document.createElement("div");
        row.className = "cb-card-row is-archived" + (cardsHighlightId === it.id ? " is-selected" : "");
        row.setAttribute("data-drawer-id", it.id);
        var main = document.createElement(DATA.staticExport ? "a" : "button");
        main.className = "cb-card-row-main";
        if (DATA.staticExport) {
          main.setAttribute("href", it.href);
        } else {
          main.type = "button";
          main.addEventListener("click", function () {
            cardsHighlightId = it.id;
            renderCardsDrawer();
            if (typeof window.Autocrank.openCardModal === "function") {
              window.Autocrank.openCardModal(it.thread, it.slug);
            } else {
              window.location = it.href;
            }
          });
        }
        var top = document.createElement("span");
        top.className = "cb-card-row-top";
        var kindEl = document.createElement("span");
        kindEl.className = "c-kind";
        kindEl.textContent = it.kindCode || "CARD";
        var lifeEl = document.createElement("span");
        lifeEl.className = "mono small muted";
        lifeEl.textContent = it.lifecycle;
        top.appendChild(kindEl);
        top.appendChild(lifeEl);
        var titleEl = document.createElement("span");
        titleEl.className = "cb-card-row-title";
        titleEl.textContent = it.title;
        var slugEl = document.createElement("span");
        slugEl.className = "cb-card-row-slug mono";
        slugEl.textContent = DATA.isWorkspace ? (it.thread + "/" + it.slug) : it.slug;
        main.appendChild(top);
        main.appendChild(titleEl);
        main.appendChild(slugEl);
        row.appendChild(main);
        var editA = document.createElement("a");
        editA.className = "cb-card-row-edit";
        editA.href = it.href;
        if (!DATA.staticExport) {
          editA.setAttribute("data-card-modal", it.thread + "/" + it.slug);
          editA.addEventListener("click", function (ev) {
            if (ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
            if (typeof window.Autocrank.openCardModal === "function") {
              ev.preventDefault();
              window.Autocrank.openCardModal(it.thread, it.slug);
            }
          });
        }
        editA.title = "Inspect card (Ctrl/middle-click opens full editor)";
        editA.setAttribute("aria-label", "Inspect " + it.title);
        editA.textContent = "\u2197";
        row.appendChild(editA);
        frag.appendChild(row);
        return;
      }
      var id = it.id;
      var n = it.info;
      var rowEl = document.createElement("div");
      rowEl.className = "cb-card-row st-" + (n.statusTone || "mute") + (pinnedId === id ? " is-selected" : "");
      rowEl.setAttribute("data-drawer-id", id);
      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "cb-card-row-main";
      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        if (overlays && !DATA.staticExport && !overlays.getPreviewOpen()) {
          overlays.setPreviewOpen(true);
        }
        focusNode(id);
        cardsListEl.querySelectorAll(".cb-card-row.is-selected").forEach(function (r) {
          r.classList.remove("is-selected");
        });
        rowEl.classList.add("is-selected");
      });
      var topLine = document.createElement("span");
      topLine.className = "cb-card-row-top";
      var kSpan = document.createElement("span");
      kSpan.className = "c-kind";
      kSpan.textContent = n.kindCode || (n.cardKind === "definition" ? "DEF" : n.cardKind === "example" ? "EX" : n.cardKind === "dead_end" ? "DEAD" : "CLAIM");
      topLine.appendChild(kSpan);
      if (n.frontierRank != null) {
        var fSpan = document.createElement("span");
        fSpan.className = "mono small cb-card-row-rank";
        fSpan.textContent = "#" + n.frontierRank;
        topLine.appendChild(fSpan);
      }
      var stSpan = document.createElement("span");
      stSpan.className = "mono small cb-card-row-st st-" + (n.statusTone || "mute");
      stSpan.textContent = n.quietCode || n.headerCode || n.state || "";
      topLine.appendChild(stSpan);
      var tSpan = document.createElement("span");
      tSpan.className = "cb-card-row-title";
      tSpan.textContent = n.title;
      var sSpan = document.createElement("span");
      sSpan.className = "cb-card-row-slug mono";
      sSpan.textContent = DATA.isWorkspace ? (n.thread + "/" + n.slug) : n.slug;
      btn.appendChild(topLine);
      btn.appendChild(tSpan);
      btn.appendChild(sSpan);
      rowEl.appendChild(btn);
      var openLink = document.createElement("a");
      openLink.className = "cb-card-row-edit";
      openLink.href = resolveCardEditHref(id, n);
      if (!DATA.staticExport) {
        openLink.setAttribute("data-card-modal", n.thread + "/" + n.slug);
        openLink.addEventListener("click", function (ev) {
          if (ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
          if (typeof window.Autocrank.openCardModal === "function") {
            ev.preventDefault();
            window.Autocrank.openCardModal(n.thread, n.slug);
          }
        });
      }
      openLink.title = "Inspect card (Ctrl/middle-click opens full editor)";
      openLink.setAttribute("aria-label", "Inspect " + n.title);
      openLink.textContent = "\u2197";
      rowEl.appendChild(openLink);
      frag.appendChild(rowEl);
    });
    cardsListEl.appendChild(frag);
  }

  function setCardsDrawerOpen(open, filterOverride) {
    if (!cardsDrawer) return;
    if (filterOverride) {
      cardsFilter = filterOverride;
      cardsDrawer.querySelectorAll("[data-cb-cf]").forEach(function (b) {
        var active = b.getAttribute("data-cb-cf") === cardsFilter;
        b.classList.toggle("is-active", active);
        b.setAttribute("aria-selected", active ? "true" : "false");
      });
    }
    cardsDrawer.hidden = !open;
    if (cardsToggleBtn) {
      cardsToggleBtn.setAttribute("aria-pressed", open ? "true" : "false");
      cardsToggleBtn.classList.toggle("is-on", open);
    }
    if (open) renderCardsDrawer();
  }

  if (cardsToggleBtn && cardsDrawer) {
    cardsToggleBtn.addEventListener("click", function () {
      setCardsDrawerOpen(cardsDrawer.hidden);
    });
  }
  if (cardsCloseBtn) {
    cardsCloseBtn.addEventListener("click", function () {
      setCardsDrawerOpen(false);
    });
  }
  if (cardsDrawer) {
    cardsDrawer.addEventListener("mousedown", function (ev) { ev.stopPropagation(); });
    cardsDrawer.addEventListener("click", function (ev) { ev.stopPropagation(); });
    cardsDrawer.addEventListener("dblclick", function (ev) { ev.stopPropagation(); });
    cardsDrawer.querySelectorAll("[data-cb-cf]").forEach(function (b) {
      b.addEventListener("click", function () {
        setCardsDrawerOpen(true, b.getAttribute("data-cb-cf") || "all");
      });
    });
  }
  var newCardKind = document.getElementById("cb-new-card-kind");
  var newCardThread = document.getElementById("cb-new-card-thread");
  var newCardTitle = document.getElementById("cb-new-card-title");
  var newCardSubmit = document.getElementById("cb-new-card-submit");
  var newCardErr = document.getElementById("cb-new-card-err");
  function submitBoardNewCard() {
    if (!newCardTitle || !newCardSubmit || newCardSubmit.disabled) return;
    var title = newCardTitle.value.trim();
    if (!title) {
      if (newCardErr) { newCardErr.textContent = "Enter a card title."; newCardErr.hidden = false; }
      newCardTitle.focus();
      return;
    }
    var targetThread = (newCardThread && newCardThread.value) || DATA.activeThread || "";
    if (!targetThread) return;
    newCardSubmit.disabled = true;
    if (newCardErr) newCardErr.hidden = true;
    var kindVal = newCardKind ? newCardKind.value : "claim";
    var url = "/t/" + encodeURIComponent(targetThread) + "/cards/new";
    window.Autocrank.dom.postForm(url, {
      csrf: window.Autocrank.dom.csrf(),
      kind: kindVal,
      title: title
    }, { headers: { "Accept": "application/json" } }).then(function (res) {
      newCardSubmit.disabled = false;
      if (res.ok && res.data && res.data.ok && res.data.card) {
        newCardTitle.value = "";
        setCardsDrawerOpen(false);
        if (typeof window.Autocrank.ackWorkspaceVersion === "function") window.Autocrank.ackWorkspaceVersion();
        if (typeof window.Autocrank.openCardModal === "function") {
          window.Autocrank.openCardModal(res.data.thread || targetThread, res.data.card, { openEdit: true, hostNeedsRefresh: true });
        }
      } else if (newCardErr) {
        newCardErr.textContent = (res.data && res.data.error) || res.error || "Could not create card.";
        newCardErr.hidden = false;
      }
    });
  }
  if (newCardSubmit) newCardSubmit.addEventListener("click", submitBoardNewCard);
  if (newCardTitle) {
    newCardTitle.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); submitBoardNewCard(); }
      else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); newCardTitle.blur(); }
    });
  }

  ["cb-ref-log-modal", "cb-signoff-modal"].forEach(function (mid) {
    var md = document.getElementById(mid);
    if (!md) return;
    md.addEventListener("click", function (ev) {
      var trg = ev.target && ev.target.closest && ev.target.closest("[data-card-modal]");
      if (trg && md.open && ev.button === 0 && !ev.metaKey && !ev.ctrlKey && !ev.shiftKey && !ev.altKey) {
        md.close();
      }
    }, true);
  });

  if (cardsSearchInp) {
    cardsSearchInp.addEventListener("input", renderCardsDrawer);
    cardsSearchInp.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        cardsSearchInp.blur();
        setCardsDrawerOpen(false);
      }
    });
  }

  function clearModifierPeeks() {
    vp.setAttribute("data-peek-sources", "0");
    if (frontierPeek) {
      frontierPeek = false;
      renderHighlight();
    }
  }

  document.addEventListener("keydown", function (ev) {
    if ((overlays && overlays.isAnyModalOpen()) || (swarmApi && swarmApi.isModalOpen()) || document.querySelector("dialog[open]")) return;
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Shift" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
      if (!showSources) vp.setAttribute("data-peek-sources", "1");
      return;
    }
    if (ev.shiftKey && ev.key !== "Shift") {
      vp.setAttribute("data-peek-sources", "0");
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
      if (previewBtn && overlays) {
        ev.preventDefault();
        if (!pinnedId && hoveredId) { pinnedId = hoveredId; renderHighlight(); }
        overlays.setPreviewOpen(!overlays.getPreviewOpen());
      }
    } else if (ev.key === "Enter" && pinnedId && !(ev.target && /BUTTON|A/.test(ev.target.tagName))) {
      openNodeTarget(pinnedId, ev);
    } else if (ev.key === "Escape") {
      if (cardsDrawer && !cardsDrawer.hidden) {
        setCardsDrawerOpen(false);
        return;
      } else if (layers && layers.closeDeadPopovers()) {
        return;
      } else if (isSwarmLogVisible()) {
        swarmApi.openLogs(false);
        swarmApi.renderState(swarmApi.getRun());
      } else if (pinnedId) {
        pinnedId = null;
        hoveredId = null;
        if (overlays && overlays.getPreviewOpen()) overlays.renderEmptyPreview();
        renderHighlight();
      } else if (overlays && overlays.getPreviewOpen()) {
        overlays.setPreviewOpen(false);
      }
    } else if (ev.key === "0") { fitBoard(); }
    else if (ev.key === "/") { if (findInput) { ev.preventDefault(); findInput.focus(); findInput.select(); } }
    else if (ev.key === "l" || ev.key === "L") { if (cardsToggleBtn) cardsToggleBtn.click(); }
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

  function resolveSelectParam(raw) {
    var s = String(raw || "").trim();
    if (!s) return null;
    var t = DATA.activeThread || "";
    var slug = s;
    var slash = s.indexOf("/");
    if (slash > 0 && slash < s.length - 1) {
      t = s.slice(0, slash);
      slug = s.slice(slash + 1);
    }
    if (t) {
      var cardId = "card:" + t + "/" + slug;
      if (DATA.nodes[cardId]) return { kind: "node", id: cardId };
      var deadId = "dead:" + t + "/" + slug;
      if (DATA.nodes[deadId]) return { kind: "node", id: deadId };
    }
    var matchedNodes = Object.keys(DATA.nodes || {}).filter(function (id) {
      var n = DATA.nodes[id];
      return n && (n.kind === "card" || n.kind === "dead_end") && n.slug === slug && (slash <= 0 || n.thread === t);
    });
    if (matchedNodes.length === 1) return { kind: "node", id: matchedNodes[0] };
    var archived = Array.isArray(DATA.archivedCards) ? DATA.archivedCards : [];
    for (var i = 0; i < archived.length; i++) {
      var a = archived[i];
      if (a.slug === slug && (!t || a.thread === t || slash <= 0)) {
        return { kind: "archived", item: a };
      }
    }
    return null;
  }

  var initialSelectTarget = null;
  var initialCardModalRef = null;
  try {
    var bootParams = new URLSearchParams(window.location.search);
    var rawSelect = bootParams.get("select");
    var rawCard = bootParams.get("card");
    var urlChanged = false;
    if (rawSelect) {
      initialSelectTarget = resolveSelectParam(rawSelect);
      bootParams.delete("select");
      urlChanged = true;
    }
    if (rawCard) {
      var rc = String(rawCard).trim();
      if (rc) {
        var sl = rc.indexOf("/");
        var ct = (sl > 0 && sl < rc.length - 1) ? rc.slice(0, sl) : (DATA.activeThread || "");
        var cs = (sl > 0 && sl < rc.length - 1) ? rc.slice(sl + 1) : rc;
        if (ct && cs) initialCardModalRef = { thread: ct, slug: cs, resolved: resolveSelectParam(rc) };
      }
      bootParams.delete("card");
      urlChanged = true;
    }
    if (urlChanged) {
      var nextQs = bootParams.toString();
      var cleanUrl = window.location.pathname + (nextQs ? "?" + nextQs : "") + window.location.hash;
      window.history.replaceState(window.history.state, "", cleanUrl);
      if (typeof window.Autocrank.syncNavUrl === "function") window.Autocrank.syncNavUrl();
    }
  } catch (e) {}

  var restoredPreviewPref = null;
  var restoredViewport = null;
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
      if (st && st.showDead && deadBtn && layers) {
        layers.setShowDead(true);
      }
      if (st && st.pinnedId && DATA.nodes[st.pinnedId]) {
        pinnedId = st.pinnedId;
        renderHighlight();
      } else if (st && st.frontierOnly && frontierBtn && !initialSelectTarget && !initialCardModalRef) {
        frontierOnly = true;
        frontierBtn.setAttribute("aria-pressed", "true");
        frontierBtn.classList.add("is-on");
        renderHighlight();
      }
      if (st && typeof st.previewOpen === "boolean") {
        restoredPreviewPref = st.previewOpen;
      }
      if (st && typeof st.tx === "number" && typeof st.ty === "number" && typeof st.scale === "number" && st.scale > 0) {
        restoredViewport = { tx: st.tx, ty: st.ty, scale: st.scale };
      }
    }
  } catch (e) {}
  var openPreviewOnBoot = !initialCardModalRef && ((initialSelectTarget && initialSelectTarget.kind === "node" && !DATA.staticExport)
    || restoredPreviewPref === true
    || (restoredPreviewPref === null && DATA.boardPreviewDefaultOpen));
  if (overlays && openPreviewOnBoot) {
    overlays.setPreviewOpen(true);
  }
  if (restoredViewport && !initialSelectTarget && !initialCardModalRef) {
    tx = restoredViewport.tx;
    ty = restoredViewport.ty;
    scale = restoredViewport.scale;
    applyTransform();
  } else {
    fitBoard();
  }
  if (initialSelectTarget) {
    if (initialSelectTarget.kind === "node") {
      focusNode(initialSelectTarget.id);
    } else if (initialSelectTarget.kind === "archived" && initialSelectTarget.item) {
      cardsHighlightId = initialSelectTarget.item.id;
      setCardsDrawerOpen(true, "archived");
    }
  }
  if (initialCardModalRef && !DATA.staticExport) {
    if (initialCardModalRef.resolved && initialCardModalRef.resolved.kind === "node") {
      focusNode(initialCardModalRef.resolved.id);
    }
    if (typeof window.Autocrank.openCardModal === "function") {
      window.Autocrank.openCardModal(initialCardModalRef.thread, initialCardModalRef.slug);
    }
  }
  window.Autocrank.boardSaveRestore = saveRestoreState;
  window.Autocrank.board = {
    DATA: DATA,
    inspCookBtn: inspCookBtn,
    getCardElByKey: function () { return cardElByKey; },
    getFocusId: function () { return pinnedId || hoveredId; },
    getPreviewOpen: function () { return !!(overlays && overlays.getPreviewOpen()); },
    setPreviewOpenRaw: function (v) { if (overlays) overlays.setPreviewOpenRaw(v); },
    getBottomTab: function () { return overlays ? overlays.getBottomTab() : "preview"; },
    setBottomTab: function (v) { if (overlays) overlays.setBottomTab(v); },
    syncBottomDrawer: function () { if (overlays) overlays.syncBottomDrawer(); },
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
