// Proof Loom overlay engine: viewport-windowed orthogonal SVG brackets,
// Ghosts popover + inline Ghost Beat projection, Floating Pin Stack, and Focus dim.
(function () {
  window.autocrankCreateManuscriptLoom = function (ctx) {
    var shell = ctx.shell;
    var graph = { sections: [], slots: [], unplacedPool: [], pdfAnchors: {} };
    var slotById = Object.create(null);
    var slotByCard = Object.create(null);
    var drawRaf = 0;

    // View-only per-beat and per-proof folds (persisted per manuscript in sessionStorage).
    var foldKey = "autocrank_ms_folds:" + (shell.getAttribute("data-ms-slug") || "");
    var foldedBeats = Object.create(null);
    var foldedProofs = Object.create(null);
    try {
      var savedFolds = JSON.parse(sessionStorage.getItem(foldKey) || "null");
      if (savedFolds && typeof savedFolds === "object") {
        (savedFolds.beats || []).forEach(function (k) { foldedBeats[k] = true; });
        (savedFolds.proofs || []).forEach(function (k) { foldedProofs[k] = true; });
      }
    } catch (_) {}

    function persistFolds() {
      try {
        sessionStorage.setItem(foldKey, JSON.stringify({
          beats: Object.keys(foldedBeats),
          proofs: Object.keys(foldedProofs)
        }));
      } catch (_) {}
    }

    function applyFolds() {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      doc.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
        var sid = slab.getAttribute("data-ms-slot") || "";
        var bf = !!foldedBeats[sid];
        var pf = !!foldedProofs[sid];
        slab.classList.toggle("is-beat-folded", bf);
        slab.classList.toggle("is-proof-folded", pf);
        slab.querySelectorAll("[data-ms-fold-beat]").forEach(function (b) {
          b.setAttribute("aria-expanded", bf ? "false" : "true");
        });
        slab.querySelectorAll("[data-ms-fold-proof]").forEach(function (b) {
          b.setAttribute("aria-expanded", pf ? "false" : "true");
        });
      });
    }

    function toggleFoldAnchored(kind, slotId) {
      if (!slotId) return;
      var scroller = document.getElementById("ms-paper-scroll");
      var slab = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]');
      var beforeTop = (slab && scroller && slab.offsetParent !== null) ? slab.getBoundingClientRect().top : null;
      var map = kind === "proof" ? foldedProofs : foldedBeats;
      if (map[slotId]) delete map[slotId];
      else map[slotId] = true;
      persistFolds();
      applyFolds();
      if (slab && scroller && beforeTop !== null) {
        var delta = slab.getBoundingClientRect().top - beforeTop;
        if (Math.abs(delta) > 0.5) scroller.scrollTop += delta;
      }
      scheduleBrackets();
    }

    function unfoldBeat(slotId) {
      if (!slotId || !foldedBeats[slotId]) return;
      delete foldedBeats[slotId];
      persistFolds();
      applyFolds();
      scheduleBrackets();
    }

    shell.addEventListener("click", function (ev) {
      var t = ev.target;
      if (!t || !t.closest) return;
      var bBtn = t.closest("[data-ms-fold-beat]");
      if (bBtn) {
        ev.preventDefault();
        ev.stopPropagation();
        toggleFoldAnchored("beat", bBtn.getAttribute("data-ms-fold-beat"));
        return;
      }
      var pBtn = t.closest("[data-ms-fold-proof]");
      if (pBtn) {
        ev.preventDefault();
        ev.stopPropagation();
        toggleFoldAnchored("proof", pBtn.getAttribute("data-ms-fold-proof"));
      }
    });

    // Resizable panes state (Editor width, Floating Pin width, Split PDF ratio)
    var ED_W_KEY = "autocrank_ms_editor_w";
    var PIN_W_KEY = "autocrank_ms_pin_w";
    var SPLIT_KEY = "autocrank_ms_pdf_split";
    var DEFAULT_PIN_W = 356;
    var WIDE_PRESET_W = 1160;
    var editorWidthPref = "page"; // "page" | "full" | "<px>"
    var pinWidthPx = DEFAULT_PIN_W;
    var splitPct = 50;

    try {
      var svEd = localStorage.getItem(ED_W_KEY);
      if (svEd === "full" || svEd === "page" || (/^\d+$/.test(svEd || "") && parseInt(svEd, 10) >= 480)) {
        editorWidthPref = svEd;
      }
      var svPin = parseInt(localStorage.getItem(PIN_W_KEY) || "", 10);
      if (svPin >= 260 && svPin <= 2400) pinWidthPx = svPin;
      var svSp = parseFloat(localStorage.getItem(SPLIT_KEY) || "");
      if (svSp >= 20 && svSp <= 80) splitPct = svSp;
    } catch (_) {}

    function persistLayout() {
      try {
        localStorage.setItem(ED_W_KEY, String(editorWidthPref));
        localStorage.setItem(PIN_W_KEY, String(Math.round(pinWidthPx)));
        localStorage.setItem(SPLIT_KEY, String(Math.round(splitPct * 10) / 10));
      } catch (_) {}
    }

    function baseCanvasMeasurePx(canvas) {
      if (!canvas) return 804;
      var raw = parseFloat(canvas.style.getPropertyValue("--ms-text-w") || "680");
      return (isNaN(raw) ? 680 : raw) + 124;
    }

    function syncPaneWidths() {
      var stage = document.getElementById("ms-paper-stage");
      var pane = shell.querySelector(".ms-loom-pane");
      var scroller = document.getElementById("ms-paper-scroll");
      var canvas = document.getElementById("ms-loom-canvas");
      var dock = document.getElementById("ms-float-dock");
      var widthBtn = document.getElementById("ms-width-btn");
      var splitOpen = !!(stage && stage.classList.contains("is-split-pdf"));

      if (stage) {
        stage.style.setProperty("--ms-split-left", splitPct + "%");
      }

      var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
      var maxPin = Math.max(360, Math.floor(paneW * 0.82));
      var effPinW = Math.min(maxPin, Math.max(260, Math.round(pinWidthPx)));
      if (dock) {
        dock.style.setProperty("--ms-pin-w", effPinW + "px");
      }

      if (canvas) {
        canvas.classList.remove("is-custom-width", "is-full-width");
        canvas.style.removeProperty("--ms-editor-w");
        if (!splitOpen) {
          if (editorWidthPref === "full") {
            canvas.classList.add("is-full-width");
          } else if (editorWidthPref !== "page") {
            var px = parseInt(editorWidthPref, 10);
            if (!isNaN(px) && px >= 480) {
              canvas.classList.add("is-custom-width");
              canvas.style.setProperty("--ms-editor-w", px + "px");
            }
          }
        }
      }

      if (widthBtn) {
        if (editorWidthPref === "full") widthBtn.textContent = "Width: Full";
        else if (editorWidthPref === "page") widthBtn.textContent = "Width: Page";
        else if (parseInt(editorWidthPref, 10) === WIDE_PRESET_W) widthBtn.textContent = "Width: Wide";
        else widthBtn.textContent = "Width: " + editorWidthPref + "px";
        widthBtn.classList.toggle("is-toggled", editorWidthPref !== "page");
      }

      if (scroller && pane) {
        var dockOpen = !!(dock && !dock.hidden && !dock.classList.contains("is-minimized") && !splitOpen);
        if (!dockOpen) {
          scroller.style.paddingRight = "";
        } else {
          var D = effPinW + 28;
          var desiredEdW = editorWidthPref === "full"
            ? Math.max(480, paneW - D)
            : (editorWidthPref === "page" ? baseCanvasMeasurePx(canvas) : Math.max(480, parseInt(editorWidthPref, 10) || 804));
          // Continuous zero-shift / zero-overlap margin formula: 0px shift when free right margin
          // accommodates the dock, smoothly widening padding-right only as panes approach contact.
          var padRight = Math.min(D, Math.max(0, Math.ceil(desiredEdW + 2 * D - paneW)));
          scroller.style.paddingRight = padRight > 0 ? (padRight + "px") : "";
        }
      }
      scheduleBrackets();
    }

    function cycleEditorWidth() {
      if (editorWidthPref === "page") editorWidthPref = String(WIDE_PRESET_W);
      else if (editorWidthPref === String(WIDE_PRESET_W)) editorWidthPref = "full";
      else if (editorWidthPref === "full") editorWidthPref = "page";
      else editorWidthPref = "full";
      persistLayout();
      syncPaneWidths();
    }

    var activeResize = null;
    function finishResize() {
      if (!activeResize) return;
      var st = activeResize;
      activeResize = null;
      shell.classList.remove("is-dragging", "is-resizing-pane");
      if (st.handle) {
        st.handle.classList.remove("is-active");
        try { st.handle.releasePointerCapture(st.pointerId); } catch (_) {}
      }
      persistLayout();
      syncPaneWidths();
    }

    shell.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0 || !ev.target || !ev.target.closest) return;
      var edHandle = ev.target.closest("[data-ms-resize-editor]");
      var pinHandle = ev.target.closest("[data-ms-resize-pin]");
      var splitHandle = ev.target.closest("[data-ms-resize-split]");
      if (!edHandle && !pinHandle && !splitHandle) return;
      ev.preventDefault();
      ev.stopPropagation();

      var handle = edHandle || pinHandle || splitHandle;
      handle.classList.add("is-active");
      shell.classList.add("is-dragging", "is-resizing-pane");
      try { handle.setPointerCapture(ev.pointerId); } catch (_) {}

      if (edHandle) {
        var canvas = document.getElementById("ms-loom-canvas");
        var scroller = document.getElementById("ms-paper-scroll");
        var pane = shell.querySelector(".ms-loom-pane");
        var curW = canvas ? canvas.getBoundingClientRect().width : 804;
        var padR = scroller ? (parseFloat(scroller.style.paddingRight) || 0) : 0;
        var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
        activeResize = {
          kind: "editor",
          side: edHandle.getAttribute("data-ms-resize-editor"),
          handle: handle,
          pointerId: ev.pointerId,
          startX: ev.clientX,
          startW: curW,
          centered: padR === 0 && curW < paneW - 16
        };
      } else if (pinHandle) {
        var dock = document.getElementById("ms-float-dock");
        activeResize = {
          kind: "pin",
          handle: handle,
          pointerId: ev.pointerId,
          startX: ev.clientX,
          startW: dock ? dock.getBoundingClientRect().width : pinWidthPx
        };
      } else {
        var stage = document.getElementById("ms-paper-stage");
        activeResize = {
          kind: "split",
          handle: handle,
          pointerId: ev.pointerId,
          stageRect: stage ? stage.getBoundingClientRect() : { left: 0, width: window.innerWidth || 1280 }
        };
      }
    });

    window.addEventListener("pointermove", function (ev) {
      if (!activeResize) return;
      var pane = shell.querySelector(".ms-loom-pane");
      var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
      if (activeResize.kind === "editor") {
        var dx = ev.clientX - activeResize.startX;
        var sign = activeResize.side === "left" ? -1 : 1;
        var mult = activeResize.centered ? 2 : 1;
        var maxEd = Math.max(540, paneW - 12);
        var nextW = Math.round(Math.min(maxEd, Math.max(480, activeResize.startW + dx * sign * mult)));
        editorWidthPref = nextW >= maxEd - 18 ? "full" : String(nextW);
        syncPaneWidths();
      } else if (activeResize.kind === "pin") {
        var dxPin = activeResize.startX - ev.clientX;
        var maxPin = Math.max(360, Math.floor(paneW * 0.82));
        pinWidthPx = Math.round(Math.min(maxPin, Math.max(260, activeResize.startW + dxPin)));
        syncPaneWidths();
      } else if (activeResize.kind === "split") {
        var r = activeResize.stageRect;
        if (r.width > 0) {
          var pct = ((ev.clientX - r.left) / r.width) * 100;
          splitPct = Math.min(80, Math.max(20, pct));
          syncPaneWidths();
        }
      }
    });

    window.addEventListener("pointerup", finishResize);
    window.addEventListener("pointercancel", finishResize);

    shell.addEventListener("dblclick", function (ev) {
      if (!ev.target || !ev.target.closest) return;
      if (ev.target.closest("[data-ms-resize-editor]")) {
        editorWidthPref = "page";
        persistLayout();
        syncPaneWidths();
      } else if (ev.target.closest("[data-ms-resize-pin]")) {
        pinWidthPx = DEFAULT_PIN_W;
        persistLayout();
        syncPaneWidths();
      } else if (ev.target.closest("[data-ms-resize-split]")) {
        splitPct = 50;
        persistLayout();
        syncPaneWidths();
      }
    });

    function cardHrefFor(cardRef) {
      if (!cardRef || cardRef.indexOf("/") <= 0) return "";
      var parts = cardRef.split("/");
      var t = encodeURIComponent(parts[0]);
      var c = encodeURIComponent(parts[1]);
      if (document.body && document.body.hasAttribute("data-static-export")) {
        var pref = shell.getAttribute("data-static-prefix") || "";
        return pref + "t/" + t + "/c/" + c + "/index.html";
      }
      return "/t/" + t + "/c/" + c;
    }

    function cardInspectLink(cardRef) {
      var href = cardHrefFor(cardRef);
      if (!href) return "";
      var isStatic = !!(document.body && document.body.hasAttribute("data-static-export"));
      var modalAttr = isStatic ? "" : (' data-card-modal="' + esc(cardRef) + '"');
      return '<a class="ms-txt-act" href="' + esc(href) + '"' + modalAttr + ' title="Inspect full card details before placing">Card</a>';
    }

    var esc = window.autocrankDom.esc;

    function setGraph(nextGraph) {
      graph = (nextGraph && typeof nextGraph === "object")
        ? nextGraph
        : { sections: [], slots: [], unplacedPool: [], pdfAnchors: {} };
      if (!Array.isArray(graph.sections)) graph.sections = [];
      if (!Array.isArray(graph.slots)) graph.slots = [];
      if (!Array.isArray(graph.unplacedPool)) graph.unplacedPool = [];
      slotById = Object.create(null);
      slotByCard = Object.create(null);
      for (var i = 0; i < graph.slots.length; i++) {
        var s = graph.slots[i];
        slotById[s.slot] = s;
        if (s.mode !== "proof" && !slotByCard[s.cardRef]) {
          slotByCard[s.cardRef] = s;
        }
      }
    }

    function getSlot(slotId) {
      return slotById[slotId] || null;
    }

    function getGraph() {
      return graph;
    }

    // ---- Focus Cone Dynamic Fading (3-tier: focused, direct uses/used-by neighbors, everything else dimmed) ----
    function computeRelationMaps(activeSlotId) {
      var up = Object.create(null);
      var down = Object.create(null);
      var relSecs = Object.create(null);
      if (!activeSlotId) return { up: up, down: down, relSecs: relSecs };
      var s = slotById[activeSlotId];
      if (!s) return { up: up, down: down, relSecs: relSecs };
      if (s.secId) relSecs[s.secId] = "active";
      (s.depSlots || []).forEach(function (d) {
        up[d] = true;
        var ds = slotById[d];
        if (ds && ds.secId && !relSecs[ds.secId]) relSecs[ds.secId] = "up";
      });
      for (var i = 0; i < graph.slots.length; i++) {
        var cand = graph.slots[i];
        if (cand.slot === activeSlotId) continue;
        if ((cand.depSlots || []).indexOf(activeSlotId) >= 0 || cand.cardRef === s.cardRef) {
          down[cand.slot] = true;
          if (cand.secId && !relSecs[cand.secId]) relSecs[cand.secId] = "down";
        }
      }
      return { up: up, down: down, relSecs: relSecs };
    }

    function applyFocusDim(activeSlotId, focusFade) {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      var doFade = !!(focusFade && activeSlotId && slotById[activeSlotId]);
      var maps = doFade ? computeRelationMaps(activeSlotId) : null;

      // 1. Paper header fades softly while a card is focused (unless editing header/abstract).
      var hdr = doc.querySelector("#ms-paper-header");
      if (hdr) {
        hdr.classList.toggle("is-faded", !!(doFade && !hdr.querySelector(".is-editing") && !hdr.querySelector("#ms-meta-editor:not([hidden])")));
      }

      // 2. Cards: focused = 100%, direct USES = blue edge, direct USED BY = green edge, unrelated = dimmed.
      doc.querySelectorAll(".ms-paper-beat[data-ms-slot]").forEach(function (el) {
        var sid = el.getAttribute("data-ms-slot");
        var isSel = doFade && sid === activeSlotId;
        var isUp = !!(doFade && !isSel && sid && maps.up[sid]);
        var isDown = !!(doFade && !isSel && !isUp && sid && maps.down[sid]);
        el.classList.toggle("is-rel-up", isUp);
        el.classList.toggle("is-rel-down", isDown);
        el.classList.toggle("is-faded", !!(doFade && !isSel && !isUp && !isDown));
      });

      // 3. Prose blocks fade consistently with unrelated content (unless actively being edited).
      doc.querySelectorAll(".ms-prose-block").forEach(function (el) {
        if (el.closest("#ms-paper-header")) return;
        el.classList.toggle("is-faded", !!(doFade && !el.classList.contains("is-editing")));
      });

      // 4. Section headers & folded ribs: keep active/neighbor sections legible, fade unrelated sections.
      doc.querySelectorAll("section.ms-sec-block[data-ms-sec-id]").forEach(function (sec) {
        var secId = sec.getAttribute("data-ms-sec-id");
        var relKind = doFade && secId ? (maps.relSecs[secId] || "") : "";
        var head = sec.querySelector(":scope > .ms-sec-head");
        var rib = sec.querySelector(":scope > .ms-rib-row");
        if (head) head.classList.toggle("is-faded", !!(doFade && !relKind));
        if (rib) {
          rib.classList.toggle("is-faded", !!(doFade && !relKind));
          rib.classList.toggle("is-rel-up", relKind === "up");
          rib.classList.toggle("is-rel-down", relKind === "down");
        }
      });

      // 5. Inline Ghost Beats fade unless attached to the focused card.
      doc.querySelectorAll(".ms-ghost-beat[data-loom-ghost]").forEach(function (gEl) {
        var parts = (gEl.getAttribute("data-loom-ghost") || "").split("|");
        var tid = parts[1] || "";
        gEl.classList.toggle("is-faded", !!(doFade && tid && tid !== activeSlotId));
      });
    }

    // ---- Ghosts Popover + Inline Ghost Beat Projection ----
    function ghostStrandsMeta() {
      var pool = graph.unplacedPool || [];
      var missingCt = 0;
      var threadUnplaced = Object.create(null);
      var threadPlaced = Object.create(null);
      for (var i = 0; i < pool.length; i++) {
        var p = pool[i];
        if (p.needed_by_slots && p.needed_by_slots.length) missingCt++;
        threadUnplaced[p.thread] = (threadUnplaced[p.thread] || 0) + 1;
      }
      for (var j = 0; j < graph.slots.length; j++) {
        var th = (graph.slots[j].cardRef || "").split("/")[0];
        if (th) threadPlaced[th] = (threadPlaced[th] || 0) + 1;
      }
      var opts = [{ id: "missing", label: "Missing prereqs (" + missingCt + ")" }];
      Object.keys(threadUnplaced).sort().forEach(function (t) {
        var pl = threadPlaced[t] || 0;
        var un = threadUnplaced[t] || 0;
        opts.push({ id: "thread:" + t, label: t + "  " + pl + "/" + (pl + un) });
      });
      opts.push({ id: "all", label: "All unplaced (" + pool.length + ")" });
      opts.push({ id: "none", label: "Hide ghosts" });
      return opts;
    }

    function renderGhostPopover(activeStrand, searchQuery, readOnly) {
      var pop = document.getElementById("ms-ghost-pop");
      var btn = document.getElementById("ms-ghosts-btn");
      var opts = ghostStrandsMeta();
      var chosen = opts[0];
      for (var i = 0; i < opts.length; i++) {
        if (opts[i].id === activeStrand) { chosen = opts[i]; break; }
      }
      if (btn) {
        var isOn = activeStrand !== "none";
        btn.classList.toggle("warn-quiet", isOn && (graph.unplacedPool || []).length > 0);
        btn.classList.toggle("ghost", !isOn || !(graph.unplacedPool || []).length);
        btn.innerHTML = "Ghosts: " + esc(chosen.label) + " &#9662;";
      }
      if (!pop || pop.hidden) return;

      var q = (searchQuery || "").trim().toLowerCase();
      var html = '<div class="ms-pop-head mono">PROJECT UNPLACED CARDS INTO LOOM</div>';
      opts.forEach(function (o) {
        var act = o.id === activeStrand ? " is-active" : "";
        html += '<button type="button" class="ms-ghost-pop-row mono' + act + '" data-ms-ghost-strand="' + esc(o.id) + '">'
          + '<span>' + esc(o.label) + '</span><span>' + (act ? "&#10003;" : "") + '</span></button>';
      });

      var pool = graph.unplacedPool || [];
      if (pool.length > 0 && !readOnly) {
        html += '<div class="ms-pop-sep"></div>'
          + '<input type="text" class="ms-inp ms-ghost-search" id="ms-ghost-search" value="' + esc(searchQuery || "") + '" placeholder="Quick place card..." aria-label="Filter unplaced cards" />';
        var matches = pool.filter(function (p) {
          if (!q) return p.needed_by_slots && p.needed_by_slots.length > 0;
          var hay = (p.title + " " + p.card_ref + " " + p.thread).toLowerCase();
          return hay.indexOf(q) >= 0;
        });
        if (!q && !matches.length) matches = pool.slice(0, 6);
        else matches = matches.slice(0, 8);
        if (matches.length) {
          html += '<div class="ms-ghost-quick-list">';
          matches.forEach(function (p) {
            var coneBtn = p.missing_cone_size > 1
              ? '<button type="button" class="ms-txt-act" data-ms-place-cone="' + esc(p.card_ref) + '|" title="Place card with its ' + (p.missing_cone_size - 1) + ' missing upstream prerequisite(s)">+Cone (' + p.missing_cone_size + ')</button>'
              : "";
            var inspectBtn = cardInspectLink(p.card_ref);
            html += '<div class="ms-ghost-quick-row">'
              + '<div class="ms-ghost-quick-meta"><span class="mono subtle">' + esc(p.kind_code) + '</span> <span class="truncate" title="' + esc(p.title) + '">' + esc(p.title) + '</span></div>'
              + '<div class="ms-ghost-quick-acts">' + inspectBtn + coneBtn
              + '<button type="button" class="ms-txt-act" data-ms-place-card="' + esc(p.card_ref) + '" title="Place this card into the active section">+ Place</button></div></div>';
          });
          html += '</div>';
        }
      }
      pop.innerHTML = html;
    }

    function renderGhostBeats(activeStrand, readOnly) {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      doc.querySelectorAll(".ms-ghost-beat").forEach(function (el) { el.remove(); });
      if (activeStrand === "none") return;

      var pool = graph.unplacedPool || [];
      if (!pool.length) return;
      var selected = pool.filter(function (p) {
        if (activeStrand === "missing") return p.needed_by_slots && p.needed_by_slots.length > 0;
        if (activeStrand === "all") return true;
        if (activeStrand.indexOf("thread:") === 0) return p.thread === activeStrand.slice(7);
        return false;
      });
      if (!selected.length) return;

      var fallbackBody = doc.querySelector(".ms-sec-block:not(.is-rib-folded) > .ms-sec-body")
        || doc.querySelector(".ms-sec-body");
      if (!fallbackBody) return;

      // Cap projected inline ghosts to keep huge workspaces snappy (rest remain in popover search).
      selected.slice(0, 18).forEach(function (card) {
        var isNeed = !!(card.needed_by_slots && card.needed_by_slots.length);
        var targetSlotId = isNeed
          ? card.needed_by_slots[0]
          : (card.extends_slots && card.extends_slots[0]) || "";
        var targetEl = targetSlotId
          ? doc.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(targetSlotId) + '"]')
          : null;

        var hostBody = (targetEl && targetEl.closest(".ms-sec-body")) || fallbackBody;
        var hostCkey = hostBody.getAttribute("data-ms-item-list") || "";
        var targetIdx = targetEl ? parseInt(targetEl.getAttribute("data-ms-idx") || "0", 10) : 0;
        var insertIdx = targetEl ? (isNeed ? targetIdx : targetIdx + 1) : hostBody.querySelectorAll(":scope > .ms-reorder-item").length;

        var reason = isNeed
          ? "Missing prereq for " + (slotById[targetSlotId] ? (slotById[targetSlotId].envLabel + " " + slotById[targetSlotId].num) : targetSlotId)
          : (targetSlotId && slotById[targetSlotId]
              ? "Extends " + slotById[targetSlotId].envLabel + " " + slotById[targetSlotId].num
              : "Unplaced in " + card.thread);

        var ghostInspect = cardInspectLink(card.card_ref);
        var acts = '<div class="ms-ghost-acts">' + ghostInspect
          + (readOnly ? "" : (
              (card.missing_cone_size > 1
                ? '<button type="button" class="ms-txt-act" data-ms-place-cone="' + esc(card.card_ref) + '|' + esc(hostCkey) + '|' + insertIdx + '" title="Place this card together with its ' + (card.missing_cone_size - 1) + ' missing upstream prerequisite(s)">Place cone (+' + (card.missing_cone_size - 1) + ')</button>'
                : "")
              + '<button type="button" class="ms-txt-act warn" data-ms-place-dep="' + esc(card.card_ref) + '|' + esc(hostCkey) + '|' + insertIdx + '" title="Insert this card directly at this position in the paper">+ Place here</button>'
            ))
          + '</div>';

        var g = document.createElement("div");
        g.className = "ms-ghost-beat" + (isNeed ? "" : " is-soft");
        g.setAttribute("data-loom-ghost", card.card_ref + "|" + targetSlotId);
        g.innerHTML = '<div class="ms-ghost-head">'
          + '<div class="ms-ghost-title-wrap"><span class="mono subtle">' + esc(card.kind_code) + '</span> '
          + '<strong class="ms-ghost-title">' + esc(card.title) + '</strong> '
          + '<span class="mono ms-ghost-reason">' + esc(reason) + '</span></div>'
          + acts + '</div>'
          + (card.gist ? '<div class="ms-ghost-gist small muted">' + esc(card.gist) + '</div>' : "");

        if (targetEl && targetEl.parentNode === hostBody) {
          if (isNeed) hostBody.insertBefore(g, targetEl);
          else hostBody.insertBefore(g, targetEl.nextSibling);
        } else {
          hostBody.appendChild(g);
        }
        if (typeof renderAutocrankMath === "function") {
          renderAutocrankMath(g);
        }
      });
    }

    // ---- Zero-Shift Floating Pin Stack ----
    function renderFloatPins(pins, pinCollapsed, dockMinimized, splitPdfOpen) {
      var dock = document.getElementById("ms-float-dock");
      // Sync highlight-only USES pin chips and beat Pin buttons regardless of dock visibility.
      shell.querySelectorAll("[data-ms-pin-slot]").forEach(function (btn) {
        var sid = btn.getAttribute("data-ms-pin-slot");
        var on = pins.indexOf(sid) >= 0;
        btn.classList.toggle("is-pinned", on);
        if (btn.classList.contains("ms-txt-act")) {
          btn.classList.toggle("is-on", on);
          btn.textContent = on ? "Pinned" : "Pin";
          btn.title = on
            ? "Unpin this card from the floating reference dock"
            : "Pin card statement in floating reference dock";
        }
      });

      if (!dock) return;
      var validPins = pins.filter(function (pid) { return !!slotById[pid]; });
      if (splitPdfOpen || !validPins.length) {
        dock.hidden = true;
        dock.innerHTML = "";
        syncPaneWidths();
        return;
      }
      dock.hidden = false;
      dock.classList.toggle("is-minimized", !!dockMinimized);

      if (dockMinimized) {
        dock.innerHTML = '<div class="ms-float-dock-box">'
          + '<div class="ms-float-dock-head is-min">'
          + '<button type="button" class="ms-txt-act is-on mono" data-ms-dock-min="1" title="Expand floating pinned references">Pinned references (' + validPins.length + ') &#9662;</button>'
          + '<button type="button" class="ms-txt-act" data-ms-clear-pins="1" title="Remove all pinned references">Clear</button>'
          + '</div></div>';
        syncPaneWidths();
        return;
      }

      var rows = validPins.map(function (pid) {
        var tr = slotById[pid];
        var col = !!pinCollapsed[pid];
        var titleTxt = tr.envLabel + " " + tr.num + " · " + tr.title;
        var insBtn = tr.labelKey
          ? '<button type="button" class="ms-txt-act mono" data-ms-ins-ref="' + esc(tr.labelKey) + '" title="Insert \\ref{' + esc(tr.labelKey) + '}">+\\ref</button>'
          : "";
        var bodyHtml = "";
        if (!col) {
          var liveStmt = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(pid) + '"] .ms-slab-stmt');
          if (liveStmt) {
            bodyHtml = '<div class="ms-pin-stmt' + (liveStmt.classList.contains("is-upright") ? " is-upright" : "") + '">' + liveStmt.innerHTML + '</div>';
          } else {
            bodyHtml = '<div class="ms-pin-stmt">' + esc(tr.stmtTex || "").replace(/\n\n+/g, "<br><br>").replace(/\n/g, " ") + '</div>';
          }
        }
        return '<div class="ms-pin-item">'
          + '<div class="ms-pin-head">'
          + '<button type="button" class="ms-pin-title-btn mono" data-ms-colpin="' + esc(pid) + '" title="' + esc(titleTxt) + '">'
          + (col ? "&#9656; " : "&#9662; ") + esc(titleTxt) + '</button>'
          + '<div class="ms-pin-acts">' + insBtn
          + '<button type="button" class="ms-txt-act" data-ms-pin-slot="' + esc(pid) + '" aria-label="Unpin ' + esc(titleTxt) + '" title="Unpin">&times;</button></div>'
          + '</div>' + bodyHtml + '</div>';
      }).join("");

      dock.innerHTML = '<div class="ms-float-dock-box">'
        + '<div class="ms-pin-sash" data-ms-resize-pin="1" title="Drag to resize pinned references · double-click to reset" aria-hidden="true"></div>'
        + '<div class="ms-float-dock-head">'
        + '<span class="mono subtle ms-pin-hdr-lbl">PINNED REFERENCES (' + validPins.length + ')</span>'
        + '<div class="ms-pin-acts"><button type="button" class="ms-txt-act" data-ms-dock-min="1" title="Collapse pinned references dock to a compact bar">Minimize</button>'
        + '<button type="button" class="ms-txt-act" data-ms-clear-pins="1" title="Remove all pinned references">Clear</button></div>'
        + '</div><div class="ms-pane-scroll ms-pin-scroll">' + rows + '</div></div>';

      if (typeof renderAutocrankMath === "function") {
        renderAutocrankMath(dock);
      }
      syncPaneWidths();
    }

    // ---- Viewport-Windowed Orthogonal Left-Gutter SVG Bracket Router ----
    var cachedLoomLayout = null;
    var loomLayoutDirty = true;
    var lastSvgWindow = null;

    function scheduleBrackets() {
      loomLayoutDirty = true;
      if (drawRaf) return;
      drawRaf = requestAnimationFrame(function () {
        drawRaf = 0;
        drawBracketsNow(false);
      });
    }

    function scheduleScrollBrackets() {
      if (drawRaf) return;
      drawRaf = requestAnimationFrame(function () {
        drawRaf = 0;
        drawBracketsNow(true);
      });
    }

    function measureLoomLayout(canvas, cr) {
      var anchors = Object.create(null);
      canvas.querySelectorAll(".ms-card-slab[data-loom-node]").forEach(function (el) {
        if (el.offsetParent === null) return;
        var r = el.getBoundingClientRect();
        if (r.height <= 0) return;
        anchors[el.getAttribute("data-loom-node")] = {
          y: Math.round((r.top - cr.top) + Math.min(20, r.height / 2)),
          x: Math.round(r.left - cr.left)
        };
      });
      var secAnchors = Object.create(null);
      canvas.querySelectorAll("[data-loom-sec-folded]").forEach(function (el) {
        if (el.hidden || el.offsetParent === null) return;
        var r = el.getBoundingClientRect();
        if (r.height <= 0) return;
        secAnchors[el.getAttribute("data-loom-sec-folded")] = {
          y: Math.round((r.top - cr.top) + r.height / 2),
          x: Math.round(r.left - cr.left)
        };
      });
      return {
        anchors: anchors,
        secAnchors: secAnchors,
        canvasH: Math.max(canvas.scrollHeight, 240),
        w: Math.max(Math.round(cr.width), 260)
      };
    }

    function drawBracketsNow(scrollOnly) {
      var canvas = document.getElementById("ms-loom-canvas");
      var svg = document.getElementById("ms-loom-svg");
      var scroller = document.getElementById("ms-paper-scroll");
      if (!canvas || !svg || !scroller) return;

      var paperPanel = shell.querySelector('[data-ms-panel="paper"]');
      if (paperPanel && paperPanel.hidden) return;

      var activeId = ctx.getFocusedSlot();
      var hasGhosts = !!canvas.querySelector(".ms-ghost-beat");
      var hasKnots = !!(graph && graph.order_knots && graph.order_knots.length);
      if (scrollOnly && !loomLayoutDirty && !activeId && !hasGhosts && !hasKnots && svg.childNodes.length === 0) {
        return;
      }

      var cr = canvas.getBoundingClientRect();
      var sr = scroller.getBoundingClientRect();
      if (cr.width <= 0 || sr.height <= 0) return;

      // Batch all DOM reads BEFORE mutating svg attributes/styles (zero read-after-write reflow).
      if (loomLayoutDirty || !cachedLoomLayout) {
        cachedLoomLayout = measureLoomLayout(canvas, cr);
        loomLayoutDirty = false;
        lastSvgWindow = null;
      }

      var overscan = 280;
      var visTop = Math.max(0, Math.floor(sr.top - cr.top));
      var visBot = Math.min(cachedLoomLayout.canvasH, Math.ceil(sr.bottom - cr.top));
      if (
        scrollOnly
        && lastSvgWindow
        && lastSvgWindow.activeId === activeId
        && visTop >= lastSvgWindow.winTop + 60
        && visBot <= lastSvgWindow.winBot - 60
      ) {
        return;
      }

      var winTop = Math.max(0, visTop - overscan);
      var winBot = Math.min(cachedLoomLayout.canvasH, visBot + overscan);
      var winH = Math.max(240, winBot - winTop);
      var w = cachedLoomLayout.w;
      lastSvgWindow = { winTop: winTop, winBot: winBot, activeId: activeId };

      var anchors = cachedLoomLayout.anchors;
      var secAnchors = cachedLoomLayout.secAnchors;

      function anchorOf(slotId) {
        if (anchors[slotId]) return anchors[slotId];
        var s = slotById[slotId];
        return (s && secAnchors[s.secId]) || null;
      }

      function intersectsWindow(y1, y2) {
        var lo = Math.min(y1, y2);
        var hi = Math.max(y1, y2);
        return hi >= winTop && lo <= winBot;
      }

      var parts = [];
      var selA = activeId ? anchorOf(activeId) : null;
      var selSlot = activeId ? slotById[activeId] : null;
      var R = 6;

      // 1. Blue Upstream Bracket (Lane x = 50)
      if (selA && selSlot) {
        var upNodes = [];
        (selSlot.depSlots || []).forEach(function (depSid) {
          var a = anchorOf(depSid);
          if (a && a.y < selA.y - 4) upNodes.push({ id: depSid, y: a.y, x: a.x });
        });
        if (upNodes.length) {
          upNodes.sort(function (a, b) { return a.y - b.y; });
          var topN = upNodes[0];
          var botY = selA.y - 5;
          if (intersectsWindow(topN.y, botY)) {
            var xB = 50;
            var rEff = Math.min(R, Math.max(2, Math.floor((botY - topN.y) / 2)));
            var mainPath = "M " + topN.x + " " + topN.y + " H " + (xB + rEff)
              + " Q " + xB + " " + topN.y + " " + xB + " " + (topN.y + rEff)
              + " V " + (botY - rEff) + " Q " + xB + " " + botY + " " + (xB + rEff) + " " + botY
              + " H " + (selA.x - 3);
            var grp = ['<g class="ms-bracket-group">'];
            grp.push('<path d="' + mainPath + '" fill="none" stroke="var(--primary)" stroke-width="1.65" opacity="0.92" />');
            grp.push('<polygon points="' + selA.x + ',' + botY + ' ' + (selA.x - 6) + ',' + (botY - 3.5) + ' ' + (selA.x - 6) + ',' + (botY + 3.5) + '" fill="var(--primary)" />');
            var seenY = Object.create(null);
            upNodes.forEach(function (n, idx) {
              if (idx > 0 && !seenY[n.y]) {
                grp.push('<path d="M ' + xB + ' ' + n.y + ' H ' + n.x + '" fill="none" stroke="var(--primary)" stroke-width="1.5" opacity="0.86" />');
              }
              seenY[n.y] = true;
              var ds = slotById[n.id];
              var lbl = ds ? (ds.envLabel + " " + ds.num) : n.id;
              grp.push('<g class="ms-bracket-hit" data-ms-pin-slot="' + esc(n.id) + '"><title>Click to pin ' + esc(lbl) + '</title>'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="8" fill="transparent" />'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="2.8" fill="var(--primary)" /></g>');
            });
            grp.push("</g>");
            parts.push(grp.join(""));
          }
        }

        // 2. Green Downstream Bracket (Lane x = 64)
        var downNodes = [];
        for (var i = 0; i < graph.slots.length; i++) {
          var cand = graph.slots[i];
          if ((cand.depSlots || []).indexOf(activeId) >= 0) {
            var b = anchorOf(cand.slot);
            if (b && b.y > selA.y + 4) downNodes.push({ id: cand.slot, y: b.y, x: b.x });
          }
        }
        if (downNodes.length) {
          downNodes.sort(function (a, b) { return a.y - b.y; });
          var dTop = selA.y + 5;
          var lastD = downNodes[downNodes.length - 1];
          if (intersectsWindow(dTop, lastD.y)) {
            var xG = 64;
            var rG = Math.min(R, Math.max(2, Math.floor((lastD.y - dTop) / 2)));
            var dPath = "M " + selA.x + " " + dTop + " H " + (xG + rG)
              + " Q " + xG + " " + dTop + " " + xG + " " + (dTop + rG)
              + " V " + (lastD.y - rG) + " Q " + xG + " " + lastD.y + " " + (xG + rG) + " " + lastD.y
              + " H " + lastD.x;
            var dgrp = ['<g class="ms-bracket-group" opacity="0.72">'];
            dgrp.push('<path d="' + dPath + '" fill="none" stroke="var(--success)" stroke-width="1.55" />');
            var seenDY = Object.create(null);
            downNodes.forEach(function (n, idx) {
              if (idx < downNodes.length - 1 && !seenDY[n.y]) {
                dgrp.push('<path d="M ' + xG + ' ' + n.y + ' H ' + n.x + '" fill="none" stroke="var(--success)" stroke-width="1.45" />');
              }
              seenDY[n.y] = true;
              var ds = slotById[n.id];
              var lbl = ds ? (ds.envLabel + " " + ds.num) : n.id;
              dgrp.push('<g class="ms-bracket-hit" data-ms-pin-slot="' + esc(n.id) + '"><title>Click to pin ' + esc(lbl) + '</title>'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="8" fill="transparent" />'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="2.6" fill="var(--success)" /></g>');
            });
            dgrp.push("</g>");
            parts.push(dgrp.join(""));
          }
        }
      }

      // 3. Amber Ghost Staples
      canvas.querySelectorAll(".ms-ghost-beat[data-loom-ghost]").forEach(function (gEl) {
        var sp = (gEl.getAttribute("data-loom-ghost") || "").split("|");
        var tid = sp[1];
        var tgt = tid ? anchorOf(tid) : null;
        if (!tgt) return;
        var gr = gEl.getBoundingClientRect();
        if (gr.height <= 0) return;
        var gx = Math.round(gr.left - cr.left);
        var gy = Math.round((gr.top - cr.top) + Math.min(20, gr.height / 2));
        if (Math.abs(gy - tgt.y) < 6 || !intersectsWindow(gy, tgt.y)) return;
        var isRel = !activeId || tid === activeId;
        var xA = Math.min(gx, tgt.x) - 10;
        var rA = Math.min(4, Math.floor(Math.abs(tgt.y - gy) / 2));
        var gPath = "M " + gx + " " + gy + " H " + (xA + rA)
          + " Q " + xA + " " + gy + " " + xA + " " + (gy < tgt.y ? gy + rA : gy - rA)
          + " V " + (gy < tgt.y ? tgt.y - rA : tgt.y + rA)
          + " Q " + xA + " " + tgt.y + " " + (xA + rA) + " " + tgt.y + " H " + tgt.x;
        parts.push('<g class="ms-bracket-group' + (isRel ? "" : " is-dim") + '">'
          + '<path d="' + gPath + '" fill="none" stroke="var(--warning)" stroke-width="1.4" stroke-dasharray="3 3" />'
          + '<circle cx="' + gx + '" cy="' + gy + '" r="2.4" fill="var(--warning)" /></g>');
      });

      // 4. Red Outer Order-Knot Brackets (Lane x = 24) with clickable ↑ Fix button
      var readOnly = ctx.isReadOnly();
      for (var k = 0; k < graph.slots.length; k++) {
        var consumer = graph.slots[k];
        var oooSlots = consumer.outOfOrderSlots || [];
        var oooRefs = consumer.outOfOrderRefs || [];
        for (var m = 0; m < oooSlots.length; m++) {
          var depSid = oooSlots[m];
          var depRef = oooRefs[m] || (slotById[depSid] && slotById[depSid].cardRef) || "";
          var aNode = anchorOf(depSid);
          var bNode = anchorOf(consumer.slot);
          if (!aNode || !bNode || !intersectsWindow(aNode.y, bNode.y)) continue;
          var isRelKnot = !activeId || consumer.slot === activeId || depSid === activeId;
          var topY = Math.min(aNode.y, bNode.y);
          var botY2 = Math.max(aNode.y, bNode.y);
          var topX = aNode.y < bNode.y ? aNode.x : bNode.x;
          var botX = aNode.y < bNode.y ? bNode.x : aNode.x;
          var xR = 24;
          var rR = Math.min(R, Math.max(2, Math.floor((botY2 - topY) / 2)));
          var midY = Math.round((topY + botY2) / 2);
          var rPath = "M " + botX + " " + botY2 + " H " + (xR + rR)
            + " Q " + xR + " " + botY2 + " " + xR + " " + (botY2 - rR)
            + " V " + (topY + rR) + " Q " + xR + " " + topY + " " + (xR + rR) + " " + topY
            + " H " + (topX - 3);
          var fixAttr = !readOnly && depRef
            ? ' class="ms-clickable-arc" data-ms-move-dep="' + esc(depRef + "|" + consumer.container + "|" + consumer.index) + '"'
            : "";
          var pill = !readOnly && depRef
            ? '<g' + fixAttr + '><title>Move dependency before ' + esc(consumer.envLabel + " " + consumer.num) + '</title>'
              + '<rect x="3" y="' + (midY - 9) + '" width="42" height="17" rx="2" fill="var(--bg)" stroke="var(--error)" stroke-width="1" />'
              + '<text x="24" y="' + (midY + 3) + '" text-anchor="middle" fill="var(--error)" font-size="10" font-family="ui-monospace,monospace" font-weight="600">&uarr; Fix</text></g>'
            : "";
          parts.push('<g class="ms-bracket-group' + (isRelKnot ? "" : " is-dim") + '">'
            + (fixAttr ? '<path' + fixAttr + ' d="' + rPath + '" fill="none" stroke="transparent" stroke-width="14" />' : "")
            + '<path d="' + rPath + '" fill="none" stroke="var(--error)" stroke-width="1.6" stroke-dasharray="4 3" />'
            + '<polygon points="' + topX + ',' + topY + ' ' + (topX - 6) + ',' + (topY - 3.5) + ' ' + (topX - 6) + ',' + (topY + 3.5) + '" fill="var(--error)" />'
            + pill + "</g>");
        }
      }

      svg.style.top = winTop + "px";
      svg.setAttribute("width", String(w));
      svg.setAttribute("height", String(winH));
      svg.setAttribute("viewBox", "0 " + winTop + " " + w + " " + winH);
      svg.innerHTML = parts.join("");
    }

    function bindScrollRedraw() {
      var scroller = document.getElementById("ms-paper-scroll");
      if (scroller && !scroller._msLoomScroll) {
        scroller._msLoomScroll = true;
        scroller.addEventListener("scroll", scheduleScrollBrackets, { passive: true });
      }
    }

    window.addEventListener("resize", function () {
      syncPaneWidths();
    });

    return {
      setGraph: setGraph,
      getGraph: getGraph,
      getSlot: getSlot,
      applyFocusDim: applyFocusDim,
      applyFolds: applyFolds,
      unfoldBeat: unfoldBeat,
      renderGhostPopover: renderGhostPopover,
      renderGhostBeats: renderGhostBeats,
      renderFloatPins: renderFloatPins,
      syncPaneWidths: syncPaneWidths,
      cycleEditorWidth: cycleEditorWidth,
      scheduleBrackets: scheduleBrackets,
      bindScrollRedraw: bindScrollRedraw
    };
  };
})();
