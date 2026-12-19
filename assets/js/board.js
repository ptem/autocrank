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
        previewOpen: overlays ? overlays.getPreviewOpen() : false
      }));
    } catch (e) {}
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
        window.autocrankEnsureLiveChip(sw, stageCode);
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
        window.autocrankEnsureLiveChip(sw, (det && det.stage_code) || "REF");
        if (fl) {
          fl.textContent = (det && det.label) || "referee";
          fl.title = (det && (det.full_label || det.label)) || "";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = (det && det.started_ms) ? window.autocrankFmtElapsed(det.started_ms) : "live";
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
        fr.textContent = window.autocrankFmtElapsed(det.started_ms);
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

  function focusNode(id) {
    var info = DATA.nodes[id];
    if (!info) return;
    if (info.kind === "dead_end") {
      var anchorCard = (info.downstream && info.downstream[0]) || (info.upstream && info.upstream[0]) || null;
      if (layers) layers.focusDeadEndAnchor(id, anchorCard);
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
      if (layers) layers.syncDeadSkirtDimming();
      return;
    }
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {
      var info = DATA.nodes[activeId];
      var cones = layers ? layers.getCones(activeId) : { upstream: info.upstream || [], downstream: info.downstream || [] };
      var upSet = Object.create(null);
      var downSet = Object.create(null);
      var directSet = Object.create(null);
      cones.upstream.forEach(function (x) {
        upSet[x] = true;
        var stId = layers ? layers.getActiveStackForChild(x) : null;
        if (stId) upSet[stId] = true;
      });
      cones.downstream.forEach(function (x) { downSet[x] = true; });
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
      if (typeof window.renderAutocrankMath === "function") window.renderAutocrankMath(inspTitle);
      inspTitle.setAttribute("title", info.title);
      inspRef.textContent = (info.kind === "card" || info.kind === "dead_end") ? (info.thread + "/" + info.slug + " \u00b7 " + info.hash) : info.slug;
      if (info.kind === "dead_end") {
        var tLen = info.downstream ? info.downstream.length : 0;
        var dLen = info.upstream ? info.upstream.length : 0;
        inspCounts.textContent = (tLen || dLen)
          ? ("Targets: " + tLen + " \u00b7 Branched from: " + dLen)
          : "Thread-wide dead end";
        inspBlockers.className = "cb-insp-blockers muted";
        inspBlockers.textContent = info.revisitWhen
          ? ("Revisit when: " + info.revisitWhen)
          : "Pruned approach \u00b7 excluded from Frontier & Referee";
      } else {
        inspCounts.textContent = "Upstream: " + cones.upstream.length + " \u00b7 Blast radius: " + info.blastCards + (info.blastCards === 1 ? " card" : " cards");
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
          inspBlockers.textContent = "Suspect source — downstream frontier paused.";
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
        inspOpen.textContent = (info.kind === "card" || info.kind === "dead_end") ? "Open card \u2192" : "Open source \u2192";
        inspOpen.hidden = false;
      } else {
        inspTitle.removeAttribute("href");
        inspOpen.removeAttribute("href");
        inspOpen.hidden = true;
      }
      if (href && modalRef) {
        inspTitle.setAttribute("data-card-modal", modalRef);
        inspOpen.setAttribute("data-card-modal", modalRef);
        inspOpen.setAttribute("title", "Inspect card in modal (Ctrl/Cmd-click to open in Workbench)");
      } else {
        inspTitle.removeAttribute("data-card-modal");
        inspOpen.removeAttribute("data-card-modal");
        inspOpen.removeAttribute("title");
      }
      syncInspActions(info);
    } else {
      nodeEls.forEach(function (el) {
        el.classList.remove("is-selected", "cone-up", "cone-down", "cone-direct", "cone-trans");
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

  // Initialize board overlays (preview drawer, sign-off modal, referee log modal) & layers (stacks, dead ends)
  if (typeof window.__autocrankBoardOverlays === "function") {
    overlays = window.__autocrankBoardOverlays({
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
  }

  if (typeof window.__autocrankBoardLayers === "function") {
    layers = window.__autocrankBoardLayers({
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
      var pinnedEl = nodeById[pinnedId];
      var openA = pinnedEl && pinnedEl.querySelector("a.cb-open-link");
      var dest = (openA && openA.getAttribute("href")) || (DATA.nodes[pinnedId] && DATA.nodes[pinnedId].href);
      if (dest) {
        ev.preventDefault();
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        window.location = dest;
      }
    } else if (ev.key === "Escape") {
      if (layers && layers.closeDeadPopovers()) {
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
      if (st && st.showDead && deadBtn && layers) {
        layers.setShowDead(true);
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
  if (overlays && (restoredPreviewPref === true || (restoredPreviewPref === null && DATA.boardPreviewDefaultOpen))) {
    overlays.setPreviewOpen(true);
  }
  fitBoard();
  window.autocrankBoardSaveRestore = saveRestoreState;
  window.__autocrankBoard = {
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
