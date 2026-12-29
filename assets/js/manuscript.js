// Manuscript editor controller: Fisheye/Full Stream, zero-jump beat focus,
// server Undo/Redo, / Jump filter, Gates drawer, Stash/Ghosts popovers, and Split PDF bridge.
(function () {
  var cfgEl = document.getElementById("autocrank-manuscript-config");
  var shell = document.getElementById("ms-shell");
  if (!cfgEl || !shell) return;

  var msCfg = {
    slug: "", sourceSha: "", manifestSha: "", hasPdf: false, pdfIsStale: false,
    readOnly: false, staticExport: false,
    history: { can_undo: false, can_redo: false, undo_label: null, redo_label: null },
    loomGraph: { sections: [], slots: [], unplacedPool: [], pdfAnchors: {} }
  };
  try {
    var parsed = JSON.parse(cfgEl.textContent || "{}");
    if (parsed && typeof parsed === "object") {
      msCfg.slug = String(parsed.slug || "");
      msCfg.sourceSha = String(parsed.sourceSha || "");
      msCfg.manifestSha = String(parsed.manifestSha || "");
      msCfg.hasPdf = !!parsed.hasPdf;
      msCfg.pdfIsStale = !!parsed.pdfIsStale;
      msCfg.readOnly = !!parsed.readOnly;
      msCfg.staticExport = !!parsed.staticExport;
      if (parsed.history) msCfg.history = parsed.history;
      if (parsed.loomGraph) msCfg.loomGraph = parsed.loomGraph;
    }
  } catch (_) {}

  function msLang() {
    return shell.getAttribute("data-ms-engine") === "typst" ? "Typst" : "TeX";
  }
  function msSrcFile() {
    return shell.getAttribute("data-ms-engine") === "typst" ? "paper.typ" : "paper.tex";
  }

  var ui = {
    view: "paper", loomMode: "fisheye", focalSecId: "", allFolded: false,
    foldedSecs: Object.create(null), focusedSlot: "", indentHierarchy: true, focusFade: false,
    ghostStrand: "none", ghostSearch: "", ghostPopOpen: false, stashPopOpen: false,
    gatesOpen: false, rightTab: "checks", rawEditing: false,
    pins: [], pinCollapsed: Object.create(null), dockMinimized: false
  };

  try {
    var savedMode = sessionStorage.getItem("autocrank_ms_loom_mode");
    if (savedMode === "all" || savedMode === "fisheye") {
      ui.loomMode = savedMode;
    } else if (
      msCfg.loomGraph &&
      Array.isArray(msCfg.loomGraph.sections) &&
      msCfg.loomGraph.sections.length <= 3 &&
      Array.isArray(msCfg.loomGraph.slots) &&
      msCfg.loomGraph.slots.length <= 5
    ) {
      ui.loomMode = "all";
    }
    var savedInd = localStorage.getItem("autocrank_ms_indent");
    if (savedInd === "0") ui.indentHierarchy = false;
    else if (savedInd === "1") ui.indentHierarchy = true;
    var savedFade = localStorage.getItem("autocrank_ms_fade");
    if (savedFade === "0") ui.focusFade = false;
    else if (savedFade === "1") ui.focusFade = true;
  } catch (_) {}

  function openSection(sid) {
    if (!sid) return;
    ui.allFolded = false;
    delete ui.foldedSecs[sid];
    ui.focalSecId = sid;
  }

  // Default focal section to first section (or first with cards); default Ghosts to "missing" if any exist.
  function ensureInitialSelection() {
    var secs = (msCfg.loomGraph && msCfg.loomGraph.sections) || [];
    if (!ui.allFolded && (!ui.focalSecId || !secs.some(function (s) { return s.id === ui.focalSecId; }))) {
      var withCards = secs.find(function (s) { return (s.itemKeys || []).length > 0; }) || secs[0];
      ui.focalSecId = withCards ? withCards.id : "";
    }
    var slots = (msCfg.loomGraph && msCfg.loomGraph.slots) || [];
    if (ui.focusedSlot && !slots.some(function (s) { return s.slot === ui.focusedSlot; })) {
      ui.focusedSlot = "";
    }
    if (ui.ghostStrand === "none") {
      var hasMiss = ((msCfg.loomGraph && msCfg.loomGraph.unplacedPool) || []).some(function (p) {
        return p.needed_by_slots && p.needed_by_slots.length > 0;
      });
      if (hasMiss) ui.ghostStrand = "missing";
    }
  }
  ensureInitialSelection();

  var initialDrawer = document.getElementById("ms-right");
  if (initialDrawer && !initialDrawer.hidden) ui.gatesOpen = true;

  var csrf = function () { return window.Autocrank.dom.csrf(); };
  function ackVersion() { window.Autocrank.dom.ackVersion(); }
  function showToast(msg, isErr, opts) {
    var host = document.getElementById("ms-center");
    if (!host) return;
    if (texCtl && typeof texCtl.renderFlash === "function") {
      texCtl.renderFlash(host, msg, isErr, opts);
      return;
    }
    var existing = host.querySelector(".ms-flash");
    if (existing) existing.remove();
    if (!msg) return;
    var div = document.createElement("div");
    div.className = "ms-flash " + (isErr ? "is-err" : "is-ok is-toast");
    div.setAttribute("role", isErr ? "alert" : "status");
    div.setAttribute("aria-live", isErr ? "assertive" : "polite");
    div.textContent = msg;
    var head = host.querySelector(".ms-center-head");
    if (head && head.nextSibling) host.insertBefore(div, head.nextSibling);
    else host.prepend(div);
  }

  function postJson(url, payload) {
    return window.Autocrank.dom.postJson(url, payload || {}, { headers: { "Accept": "application/json" } }).then(function (r) {
      return { ok: !!(r.ok && r.body && r.body.ok), status: r.status, body: r.body };
    });
  }

  // Manuscript drag-and-drop: handle-initiated pointer drag with floating ghost,
  // edge auto-scrolling, magnetic upper/lower-half drop snapping, click-Move labeled slots,
  // and section subtree drag.
  function initManuscriptDnd(shell, opts) {
    if (!shell || !opts || opts.readOnly) return;
    if (shell._msDndBound) return;
    shell._msDndBound = true;

    var sendStructure = opts.sendStructure;
    var onMoveStateChange = opts.onMoveStateChange || function () {};
    var ptrDrag = null;
    var clickMove = null;
    var scrollRaf = 0;

    var esc = window.Autocrank.dom.esc;

    function clearDropHighlights() {
      shell.querySelectorAll(".is-drag-over, .is-drop-hit").forEach(function (el) {
        el.classList.remove("is-drag-over", "is-drop-hit");
      });
    }

    function describeItemNode(el) {
      if (!el) return "";
      if (el.classList.contains("ms-card-slab")) {
        var env = el.querySelector(".ms-beat-env");
        var txt = env ? env.textContent.trim().replace(/\.$/, "") : "";
        return txt || "card";
      }
      if (el.classList.contains("ms-prose-block")) return "prose";
      return "";
    }

    function describeSecNode(secEl) {
      if (!secEl) return "section";
      var num = secEl.querySelector(".ms-sec-num, .ms-rib-num");
      var inp = secEl.querySelector("input[data-ms-sec-title]");
      var title = (inp && inp.value) || (secEl.querySelector(".ms-rib-title, .ms-sec-title-ro") || {}).textContent || "";
      var n = num ? num.textContent.trim() : "";
      var t = title.trim();
      return (n && t) ? (n + " " + t) : (n || t || "section");
    }

    function clearMoveSlotDecorations() {
      shell.querySelectorAll(".ms-move-slot-lbl, .ms-moving-strip, .ms-rib-drop-tag").forEach(function (n) {
        n.remove();
      });
      shell.querySelectorAll(".is-move-slot, .is-move-noop, .is-moving-collapsed").forEach(function (el) {
        el.classList.remove("is-move-slot", "is-move-noop", "is-moving-collapsed");
      });
    }

    function decorateMoveTargets(spec, label, originEl, isClickMode) {
      clearMoveSlotDecorations();
      if (!spec) return;
      var hint = isClickMode ? "click to place" : "drop here";

      // In click-Move mode, collapse giant moving cards into a compact strip so destinations fit in view.
      if (isClickMode && originEl && originEl.parentNode) {
        originEl.classList.add("is-moving-collapsed");
        var strip = document.createElement("div");
        strip.className = "ms-moving-strip";
        strip.innerHTML = '<span>Moving <strong>' + esc(label) + '</strong></span>'
          + '<button type="button" class="ms-txt-act" data-ms-cancel-move="1">Cancel</button>';
        originEl.parentNode.insertBefore(strip, originEl);
      }

      if (spec.kind === "item") {
        shell.querySelectorAll(".ms-prose-seam[data-ms-drop-seam]").forEach(function (seam) {
          var sp = (seam.getAttribute("data-ms-drop-seam") || "").split("|");
          var tc = sp[0];
          var ti = parseInt(sp[1], 10);
          if (tc === spec.container && (ti === spec.index || ti === spec.index + 1)) {
            seam.classList.add("is-move-noop");
            return;
          }
          var nextSibling = seam.nextElementSibling;
          while (nextSibling && (nextSibling.classList.contains("ms-ghost-beat") || nextSibling.classList.contains("ms-moving-strip"))) {
            nextSibling = nextSibling.nextElementSibling;
          }
          var secEl = seam.closest(".ms-sec-block");
          var nextDesc = nextSibling && nextSibling.classList.contains("ms-reorder-item")
            ? describeItemNode(nextSibling)
            : "";
          var slotText = nextDesc
            ? ("Place <strong>" + esc(label) + "</strong> before " + esc(nextDesc))
            : ("Place <strong>" + esc(label) + "</strong> at end of " + esc(describeSecNode(secEl)));
          seam.classList.add("is-move-slot");
          var lblEl = document.createElement("div");
          lblEl.className = "ms-move-slot-lbl";
          lblEl.innerHTML = '<span>&#8627; ' + slotText + '</span><span class="mono ms-move-slot-hint">' + hint + '</span>';
          seam.appendChild(lblEl);
        });
        shell.querySelectorAll(".ms-rib-row[data-ms-drop-sec]").forEach(function (rib) {
          var right = rib.querySelector(".ms-rib-right");
          if (right) {
            var tag = document.createElement("span");
            tag.className = "mono ms-rib-drop-tag";
            tag.textContent = isClickMode ? "Click to move here" : "Drop into section";
            right.prepend(tag);
          }
        });
      } else if (spec.kind === "sec") {
        shell.querySelectorAll(".ms-prose-seam.is-sec-seam[data-ms-sec-seam]").forEach(function (seam) {
          var ti = parseInt(seam.getAttribute("data-ms-sec-seam") || "0", 10);
          if (ti === spec.index || ti === spec.index + 1) {
            seam.classList.add("is-move-noop");
            return;
          }
          var nextSec = seam.nextElementSibling;
          var slotText = (nextSec && nextSec.classList.contains("ms-sec-block"))
            ? ("Move <strong>" + esc(label) + "</strong> before " + esc(describeSecNode(nextSec)))
            : ("Move <strong>" + esc(label) + "</strong> to end of paper");
          seam.classList.add("is-move-slot");
          var lblEl = document.createElement("div");
          lblEl.className = "ms-move-slot-lbl";
          lblEl.innerHTML = '<span>&#8627; ' + slotText + '</span><span class="mono ms-move-slot-hint">' + hint + '</span>';
          seam.appendChild(lblEl);
        });
      }
    }

    function setMoveVisuals(active, spec, label, originEl, isClickMode) {
      shell.classList.toggle("is-move-mode", !!active);
      shell.classList.toggle("is-click-move", !!(active && isClickMode));
      var banner = document.getElementById("ms-move-banner");
      var lblEl = document.getElementById("ms-move-label");
      if (banner) banner.hidden = !(active && isClickMode);
      if (lblEl && label) lblEl.textContent = label;
      shell.querySelectorAll(".is-moving-origin").forEach(function (el) {
        el.classList.remove("is-moving-origin");
      });
      if (active && originEl) originEl.classList.add("is-moving-origin");
      shell.querySelectorAll(".ms-rib-row[data-ms-drop-sec]").forEach(function (r) {
        r.classList.toggle("is-drop-ready", !!active);
      });
      if (active) decorateMoveTargets(spec, label, originEl, isClickMode);
      else clearMoveSlotDecorations();
      onMoveStateChange(!!active);
    }

    function cancelClickMove() {
      if (!clickMove) return;
      clickMove = null;
      clearDropHighlights();
      setMoveVisuals(false, null, "", null, false);
    }

    function parseSpec(raw) {
      var parts = String(raw || "").split("|");
      if (parts[0] === "item") {
        return { kind: "item", container: parts[1], index: parseInt(parts[2], 10) };
      }
      if (parts[0] === "sec") {
        return { kind: "sec", index: parseInt(parts[1], 10) };
      }
      return null;
    }

    function executeDrop(spec, dz) {
      if (!spec || !dz || dz.classList.contains("is-move-noop")) return false;
      if (spec.kind === "item") {
        var dropSec = dz.getAttribute("data-ms-drop-sec");
        if (dropSec) {
          sendStructure({
            op: "drag_move",
            container: spec.container,
            index: spec.index,
            target_container: "sec:" + dropSec
          });
          return true;
        }
        var dropSeam = dz.getAttribute("data-ms-drop-seam");
        if (dropSeam) {
          var sp = dropSeam.split("|");
          var targetContainer = sp[0];
          var targetIdx = parseInt(sp[1], 10);
          if (targetContainer === spec.container && (targetIdx === spec.index || targetIdx === spec.index + 1)) {
            return false;
          }
          sendStructure({
            op: "drag_move",
            container: spec.container,
            index: spec.index,
            target_container: targetContainer,
            target_index: targetIdx
          });
          return true;
        }
      } else if (spec.kind === "sec") {
        var secEl = dz.closest ? dz.closest(".ms-sec-block[data-ms-sec-idx]") : null;
        var targetSecIdx = null;
        if (dz.hasAttribute && dz.hasAttribute("data-ms-sec-seam")) {
          targetSecIdx = parseInt(dz.getAttribute("data-ms-sec-seam"), 10);
        } else if (secEl) {
          targetSecIdx = parseInt(secEl.getAttribute("data-ms-sec-idx"), 10);
        }
        if (targetSecIdx != null && !isNaN(targetSecIdx) && targetSecIdx !== spec.index) {
          sendStructure({
            op: "drag_move_section",
            index: spec.index,
            target_index: targetSecIdx
          });
          return true;
        }
      }
      return false;
    }

    // Magnetic drop-target hit testing: dragging over the top/bottom half of any card or prose beat
    // automatically snaps to its adjacent insertion seam so you never have to pixel-hunt a thin gap.
    function resolvePointerDropZone(spec, clientX, clientY) {
      var under = document.elementFromPoint(clientX, clientY);
      if (!under || !under.closest) return null;
      if (spec.kind === "sec") {
        var secDirect = under.closest("[data-ms-sec-seam], .ms-rib-row[data-ms-drop-sec], .ms-sec-head");
        if (secDirect && !secDirect.classList.contains("is-move-noop")) return secDirect;
        var secBlk = under.closest(".ms-sec-block[data-ms-sec-idx]");
        if (secBlk) {
          var sr = secBlk.getBoundingClientRect();
          var pick = clientY < sr.top + sr.height / 2 ? secBlk.previousElementSibling : secBlk.nextElementSibling;
          if (pick && pick.hasAttribute("data-ms-sec-seam") && !pick.classList.contains("is-move-noop")) return pick;
        }
        return null;
      }
      var direct = under.closest("[data-ms-drop-sec], [data-ms-drop-seam]");
      if (direct && !direct.classList.contains("is-move-noop")) return direct;
      var beat = under.closest(".ms-reorder-item");
      if (beat) {
        var br = beat.getBoundingClientRect();
        var useBefore = clientY < br.top + br.height / 2;
        var sib = useBefore ? beat.previousElementSibling : beat.nextElementSibling;
        while (sib && sib.classList.contains("ms-ghost-beat")) {
          sib = useBefore ? sib.previousElementSibling : sib.nextElementSibling;
        }
        if (sib && sib.hasAttribute("data-ms-drop-seam") && !sib.classList.contains("is-move-noop")) {
          return sib;
        }
      }
      var body = under.closest(".ms-sec-body[data-ms-item-list]");
      if (body) {
        var seams = body.querySelectorAll(":scope > .ms-prose-seam[data-ms-drop-seam]:not(.is-move-noop)");
        var best = null;
        var bestDist = Infinity;
        for (var i = 0; i < seams.length; i++) {
          var r = seams[i].getBoundingClientRect();
          var d = Math.abs(clientY - (r.top + r.height / 2));
          if (d < bestDist) { bestDist = d; best = seams[i]; }
        }
        return best;
      }
      return null;
    }

    function updatePointerHit(clientX, clientY) {
      if (!ptrDrag || !ptrDrag.active) return;
      var dz = resolvePointerDropZone(ptrDrag.spec, clientX, clientY);
      if (ptrDrag.hitEl && ptrDrag.hitEl !== dz) {
        ptrDrag.hitEl.classList.remove("is-drag-over", "is-drop-hit");
      }
      ptrDrag.hitEl = dz;
      if (dz) {
        dz.classList.add(dz.classList.contains("ms-prose-seam") ? "is-drop-hit" : "is-drag-over");
      }
    }

    // Smooth edge auto-scroll inside #ms-paper-scroll while holding pointer drag near top/bottom edges.
    function stopAutoScroll() {
      if (scrollRaf) {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = 0;
      }
    }

    function stepAutoScroll() {
      scrollRaf = 0;
      if (!ptrDrag || !ptrDrag.active) return;
      var scroller = document.getElementById("ms-paper-scroll");
      if (scroller) {
        var sr = scroller.getBoundingClientRect();
        var zone = Math.min(96, Math.max(48, sr.height * 0.16));
        var y = ptrDrag.lastY;
        var delta = 0;
        if (y < sr.top + zone) {
          var tTop = Math.min(1, Math.max(0, (sr.top + zone - y) / zone));
          delta = -Math.round(4 + 18 * tTop * tTop);
        } else if (y > sr.bottom - zone) {
          var tBot = Math.min(1, Math.max(0, (y - (sr.bottom - zone)) / zone));
          delta = Math.round(4 + 18 * tBot * tBot);
        }
        if (delta !== 0) {
          var prev = scroller.scrollTop;
          scroller.scrollTop = prev + delta;
          if (scroller.scrollTop !== prev) {
            updatePointerHit(ptrDrag.lastX, ptrDrag.lastY);
          }
        }
      }
      scrollRaf = requestAnimationFrame(stepAutoScroll);
    }

    function finishPointerDrag(commit) {
      stopAutoScroll();
      if (!ptrDrag) return;
      var st = ptrDrag;
      ptrDrag = null;
      shell.classList.remove("is-dragging");
      if (st.handle && st.pointerId != null) {
        try { st.handle.releasePointerCapture(st.pointerId); } catch (_) {}
      }
      if (st.ghostEl && st.ghostEl.parentNode) st.ghostEl.parentNode.removeChild(st.ghostEl);
      var hit = st.hitEl;
      clearDropHighlights();
      setMoveVisuals(false, null, "", null, false);
      if (commit && st.active && hit) {
        executeDrop(st.spec, hit);
      }
    }

    shell.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      var handle = ev.target && ev.target.closest ? ev.target.closest("[data-ms-ptr-drag]") : null;
      if (!handle) return;
      var origin = handle.closest(".ms-reorder-item, .ms-sec-block");
      if (origin && origin.classList.contains("is-editing")) return;
      var spec = parseSpec(handle.getAttribute("data-ms-ptr-drag"));
      if (!spec) return;
      ev.preventDefault();
      cancelClickMove();
      var title = handle.getAttribute("data-ms-drag-title") || (spec.kind === "sec" ? "Section" : "Item");
      ptrDrag = {
        handle: handle,
        pointerId: ev.pointerId,
        spec: spec,
        title: title,
        originEl: origin,
        startX: ev.clientX,
        startY: ev.clientY,
        lastX: ev.clientX,
        lastY: ev.clientY,
        active: false,
        ghostEl: null,
        hitEl: null
      };
      try { handle.setPointerCapture(ev.pointerId); } catch (_) {}
    });

    window.addEventListener("pointermove", function (ev) {
      if (!ptrDrag) return;
      ptrDrag.lastX = ev.clientX;
      ptrDrag.lastY = ev.clientY;
      if (!ptrDrag.active) {
        if (Math.hypot(ev.clientX - ptrDrag.startX, ev.clientY - ptrDrag.startY) < 5) return;
        ptrDrag.active = true;
        shell.classList.add("is-dragging");
        setMoveVisuals(true, ptrDrag.spec, ptrDrag.title, ptrDrag.originEl, false);
        var g = document.createElement("div");
        g.className = "ms-drag-ghost";
        g.innerHTML = '<span class="mono ms-drag-ghost-tag">'
          + esc(ptrDrag.spec.kind === "sec" ? "SECTION" : "MOVE")
          + '</span><span class="truncate">' + esc(ptrDrag.title) + "</span>";
        document.body.appendChild(g);
        ptrDrag.ghostEl = g;
        if (!scrollRaf) scrollRaf = requestAnimationFrame(stepAutoScroll);
      }
      if (ptrDrag.ghostEl) {
        ptrDrag.ghostEl.style.left = (ev.clientX + 14) + "px";
        ptrDrag.ghostEl.style.top = (ev.clientY - 14) + "px";
      }
      updatePointerHit(ev.clientX, ev.clientY);
    });

    window.addEventListener("pointerup", function () {
      if (ptrDrag) finishPointerDrag(true);
    });
    window.addEventListener("pointercancel", function () {
      if (ptrDrag) finishPointerDrag(false);
    });

    // Click-Move fallback for keyboard/trackpad users with explicit labeled drop slots.
    shell.addEventListener("click", function (ev) {
      var startBtn = ev.target && ev.target.closest ? ev.target.closest("[data-ms-start-move]") : null;
      if (startBtn) {
        ev.stopPropagation();
        var spec = parseSpec(startBtn.getAttribute("data-ms-start-move"));
        if (!spec) return;
        if (clickMove && clickMove.raw === startBtn.getAttribute("data-ms-start-move")) {
          cancelClickMove();
          return;
        }
        clickMove = {
          raw: startBtn.getAttribute("data-ms-start-move"),
          spec: spec,
          label: startBtn.getAttribute("data-ms-move-label") || "Item"
        };
        setMoveVisuals(true, clickMove.spec, clickMove.label, startBtn.closest(".ms-reorder-item"), true);
        return;
      }
      if (ev.target && ev.target.closest && ev.target.closest("[data-ms-cancel-move]")) {
        cancelClickMove();
        return;
      }
      if (clickMove) {
        var targetZone = ev.target && ev.target.closest
          ? ev.target.closest("[data-ms-drop-sec], [data-ms-drop-seam]")
          : null;
        if (targetZone && !targetZone.classList.contains("is-move-noop")) {
          ev.preventDefault();
          ev.stopPropagation();
          var sp = clickMove.spec;
          cancelClickMove();
          executeDrop(sp, targetZone);
        }
      }
    }, true);

    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        if (ptrDrag) finishPointerDrag(false);
        if (clickMove) cancelClickMove();
      }
    });
  }

  // Split PDF preview pane with flicker-free double-buffered iframe swaps and
  // optional Follow Selection click-to-jump (#nameddest= or #page= from paper.aux).
  function createManuscriptPdf(ctx) {
    var shell = ctx.shell;
    var FOLLOW_KEY = "autocrank_ms_pdf_follow";
    var open = false;
    var follow = true;
    var pdfVersion = "";
    var anchors = { slots: {}, sections: {} };
    var swapSeq = 0;
    var lastUrl = "";

    try {
      var saved = localStorage.getItem(FOLLOW_KEY);
      if (saved === "0") follow = false;
      else if (saved === "1") follow = true;
    } catch (_) {}

    function isStatic() {
      return !!(ctx.isStaticExport && ctx.isStaticExport()) || location.protocol === "file:";
    }

    function setAnchors(nextAnchors) {
      if (nextAnchors && typeof nextAnchors === "object") {
        anchors = {
          slots: (nextAnchors.slots && typeof nextAnchors.slots === "object") ? nextAnchors.slots : {},
          sections: (nextAnchors.sections && typeof nextAnchors.sections === "object") ? nextAnchors.sections : {}
        };
      }
    }

    function syncControls() {
      var stageWrap = document.getElementById("ms-paper-stage");
      var pane = document.getElementById("ms-split-pdf-pane");
      var toggleBtn = document.getElementById("ms-split-pdf-btn");
      var followBtn = document.getElementById("ms-pdf-follow-btn");
      if (stageWrap) stageWrap.classList.toggle("is-split-pdf", open);
      if (pane) pane.hidden = !open;
      if (toggleBtn) {
        toggleBtn.classList.toggle("primary", open);
        toggleBtn.setAttribute("aria-pressed", open ? "true" : "false");
        toggleBtn.textContent = open ? "Close Split PDF" : "Split PDF";
      }
      if (followBtn) {
        followBtn.classList.toggle("is-toggled", follow);
        followBtn.setAttribute("aria-pressed", follow ? "true" : "false");
      }
      // Show/hide per-beat manual "Show in PDF" buttons when Split PDF is open and PDF exists.
      var hasPdf = hasPdfAvailable();
      shell.querySelectorAll("[data-ms-show-pdf]").forEach(function (b) {
        b.hidden = !(open && hasPdf);
      });
    }

    function getStage() {
      return document.getElementById("ms-pdf-stage");
    }

    function basePdfSrc() {
      var stage = getStage();
      return (stage && stage.getAttribute("data-pdf-src")) || "";
    }

    function hasPdfAvailable() {
      return !!basePdfSrc();
    }

    function resolveAnchor(kind, id) {
      if (!id) return null;
      if (kind === "slot") return anchors.slots[id] || null;
      if (kind === "section") return anchors.sections[id] || null;
      return anchors.slots[id] || anchors.sections[id] || null;
    }

    function buildTargetUrl(anchor) {
      var base = basePdfSrc();
      if (!base) return "";
      var url = base;
      if (pdfVersion && !isStatic()) {
        url += (url.indexOf("?") >= 0 ? "&" : "?") + "v=" + encodeURIComponent(pdfVersion);
      }
      if (anchor) {
        if (anchor.dest) {
          url += "#nameddest=" + encodeURIComponent(anchor.dest) + "&navpanes=0&pagemode=none";
        } else if (anchor.page) {
          url += "#page=" + encodeURIComponent(String(anchor.page)) + "&navpanes=0&pagemode=none";
        } else {
          url += "#navpanes=0&pagemode=none";
        }
      } else {
        url += "#navpanes=0&pagemode=none";
      }
      return url;
    }

    function updateLocReadout(anchor, label) {
      var loc = document.getElementById("ms-pdf-loc");
      if (!loc) return;
      if (!anchor) {
        loc.textContent = label ? (label + " · compile for anchor") : "";
        return;
      }
      if (anchor.page) {
        loc.textContent = (label ? (label + " · ") : "") + "p. " + anchor.page;
      } else if (anchor.dest) {
        loc.textContent = label || anchor.dest;
      } else {
        loc.textContent = "";
      }
    }

    // Flicker-free double-buffered iframe swap (matches nav.js .pdf-stage contract).
    function loadIntoStage(nextUrl, forceSwap) {
      var stage = getStage();
      var emptyBox = document.getElementById("ms-pdf-empty");
      if (!stage) return;
      if (!nextUrl) {
        if (emptyBox) emptyBox.hidden = false;
        return;
      }
      if (emptyBox) emptyBox.hidden = true;

      var curFrame = stage.querySelector("iframe.pdf-frame.is-active");
      if (curFrame && !forceSwap && lastUrl === nextUrl) {
        return;
      }
      lastUrl = nextUrl;

      stage.querySelectorAll("iframe.pdf-frame.is-incoming").forEach(function (f) {
        f.remove();
      });

      var nextFrame = document.createElement("iframe");
      nextFrame.className = curFrame ? "pdf-frame is-incoming" : "pdf-frame is-active";
      nextFrame.title = "Compiled manuscript PDF";
      nextFrame.src = nextUrl;

      var token = ++swapSeq;
      if (!curFrame) {
        stage.setAttribute("data-pdf-ready", "0");
        var initDone = false;
        function revealInitial() {
          if (initDone || token !== swapSeq) return;
          initDone = true;
          stage.setAttribute("data-pdf-ready", "1");
        }
        nextFrame.addEventListener("load", function () {
          setTimeout(revealInitial, 70);
        }, { once: true });
        setTimeout(revealInitial, 1200);
        stage.appendChild(nextFrame);
        return;
      }

      var done = false;
      function promote() {
        if (done) return;
        done = true;
        if (token !== swapSeq) {
          nextFrame.remove();
          return;
        }
        nextFrame.classList.remove("is-incoming");
        nextFrame.classList.add("is-active");
        stage.setAttribute("data-pdf-ready", "1");
        setTimeout(function () {
          if (token !== swapSeq) return;
          stage.querySelectorAll("iframe.pdf-frame").forEach(function (f) {
            if (f !== nextFrame) f.remove();
          });
        }, 120);
      }
      nextFrame.addEventListener("load", function () {
        setTimeout(promote, 70);
      }, { once: true });
      setTimeout(promote, 2500);
      stage.appendChild(nextFrame);
    }

    function jumpTo(kind, id, label, manual) {
      if (!open || !hasPdfAvailable()) return;
      if (!manual && !follow) return;
      var anchor = resolveAnchor(kind, id);
      updateLocReadout(anchor, label);
      if (!anchor) {
        // Still make sure the base PDF is loaded if stage has no active iframe yet.
        var stage = getStage();
        if (stage && !stage.querySelector("iframe.pdf-frame.is-active")) {
          loadIntoStage(buildTargetUrl(null), false);
        }
        return;
      }
      loadIntoStage(buildTargetUrl(anchor), manual);
    }

    function setOpen(nextOpen, focusedSlotId, focusedLabel) {
      open = !!nextOpen;
      syncControls();
      if (open && hasPdfAvailable()) {
        var anchor = focusedSlotId ? resolveAnchor("slot", focusedSlotId) : null;
        if (anchor && follow) {
          updateLocReadout(anchor, focusedLabel);
          loadIntoStage(buildTargetUrl(anchor), false);
        } else {
          var stage = getStage();
          if (stage && !stage.querySelector("iframe.pdf-frame.is-active")) {
            loadIntoStage(buildTargetUrl(null), false);
          }
        }
      }
      if (ctx.onToggle) ctx.onToggle(open);
    }

    function toggleOpen(focusedSlotId, focusedLabel) {
      setOpen(!open, focusedSlotId, focusedLabel);
    }

    function toggleFollow() {
      follow = !follow;
      try { localStorage.setItem(FOLLOW_KEY, follow ? "1" : "0"); } catch (_) {}
      syncControls();
    }

    function onCompiled(pdfUrl, version, nextAnchors, focusedSlotId, focusedLabel) {
      if (version) pdfVersion = String(version);
      else pdfVersion = String(Date.now());
      if (nextAnchors) setAnchors(nextAnchors);

      var stage = getStage();
      if (stage && pdfUrl && !isStatic()) {
        stage.setAttribute("data-pdf-src", pdfUrl);
      }
      var stale = document.getElementById("ms-pdf-stale-badge");
      if (stale) stale.hidden = true;
      var openTab = document.getElementById("ms-pdf-open-tab");
      if (!openTab && pdfUrl) {
        var barR = shell.querySelector(".ms-pdf-bar-right");
        var closeBtn = barR && barR.querySelector("[data-ms-toggle-pdf]");
        if (barR && closeBtn) {
          var a = document.createElement("a");
          a.className = "btn ms-xs ghost";
          a.id = "ms-pdf-open-tab";
          a.href = pdfUrl;
          a.target = "_blank";
          a.rel = "noopener";
          a.innerHTML = "Open &nearr;";
          barR.insertBefore(a, closeBtn);
        }
      }
      syncControls();
      if (open && hasPdfAvailable()) {
        var anchor = focusedSlotId && follow ? resolveAnchor("slot", focusedSlotId) : null;
        updateLocReadout(anchor, focusedLabel);
        loadIntoStage(buildTargetUrl(anchor), true);
      }
    }

    function onPartialUpdated(hasPdf, pdfIsStale, nextAnchors) {
      if (nextAnchors) setAnchors(nextAnchors);
      var stale = document.getElementById("ms-pdf-stale-badge");
      if (stale) stale.hidden = !(hasPdf && pdfIsStale);
      syncControls();
    }

    return {
      isOpen: function () { return open; },
      isFollow: function () { return follow; },
      setAnchors: setAnchors,
      syncControls: syncControls,
      setOpen: setOpen,
      toggleOpen: toggleOpen,
      toggleFollow: toggleFollow,
      jumpTo: jumpTo,
      onCompiled: onCompiled,
      onPartialUpdated: onPartialUpdated
    };
  }

  // Manuscript inline prose editor, on-demand card diff drawer, confirm/stash modals,
  // and paper formatting form handler.
  function createManuscriptProse(ctx) {
    var shell = ctx.shell;
    var proseSaveTimers = Object.create(null);
    var pendingConfirm = null;

    var esc = window.Autocrank.dom.esc;

    function openProseEditor(proseId) {
      if (ctx.isReadOnly()) return;
      shell.querySelectorAll(".ms-prose-block.is-editing").forEach(function (blk) {
        var oid = blk.getAttribute("data-ms-prose-id");
        if (oid && oid !== proseId) closeProseEditor(oid, true);
      });
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return;
      blk.classList.add("is-editing");
      var row = blk.querySelector(".ms-prose-row");
      var wrap = blk.querySelector(".ms-prose-edit-wrap");
      var ta = blk.querySelector("textarea[data-ms-prose-ta]");
      if (row) row.hidden = true;
      if (wrap) wrap.hidden = false;
      if (ta) {
        ta.dataset.msOrigText = ta.value;
        ta.style.height = "auto";
        ta.style.height = Math.max(66, ta.scrollHeight + 4) + "px";
        if (typeof window.Autocrank.attachMdHighlight === "function") {
          var msMode = shell.getAttribute("data-ms-engine") === "typst" ? "typst" : "tex";
          window.Autocrank.attachMdHighlight(ta, { mode: msMode, autoHeight: true });
        }
        ta.focus();
        ta.setSelectionRange(ta.value.length, ta.value.length);
      }
      ctx.redrawBrackets();
    }

    function saveProseBlock(proseId, closeAfter) {
      if (ctx.isReadOnly()) return Promise.resolve();
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return Promise.resolve();
      var ta = blk.querySelector("textarea[data-ms-prose-ta]");
      if (!ta) return Promise.resolve();
      var stEl = blk.querySelector('[data-ms-prose-status="' + CSS.escape(proseId) + '"]');
      if (stEl) stEl.textContent = "saving...";
      var savedText = ta.value;
      return ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/prose/save", {
        prose_id: proseId,
        text: savedText,
        expected_source_sha256: ctx.getSourceSha()
      }).then(function (res) {
        if (res.ok && res.body) {
          ta.dataset.msOrigText = savedText;
          if (res.body.source_sha256) ctx.setSourceSha(res.body.source_sha256);
          if (res.body.history) ctx.syncHistory(res.body.history);
          var typedAfterSave = ta.value !== savedText;
          window.Autocrank.dirtyScope(
            "manuscript",
            typedAfterSave || !!shell.querySelector('.is-editing:not([data-ms-prose-id="' + CSS.escape(proseId) + '"])')
          );
          ctx.ackVersion();
          if (stEl) stEl.textContent = typedAfterSave ? "unsaved..." : "saved";
          var ren = blk.querySelector(".ms-prose-rendered");
          if (ren && typeof res.body.rendered_html === "string") {
            ren.innerHTML = res.body.rendered_html;
            if (typeof renderAutocrankMath === "function") renderAutocrankMath(ren);
          }
          if (closeAfter && !typedAfterSave) {
            closeProseEditor(proseId, false, { restoreFocus: false, clearTimers: false });
          }
        } else {
          if (stEl) stEl.textContent = "save failed";
          ctx.showToast((res.body && res.body.error) || "Failed saving prose block", true);
        }
      }).catch(function (e) {
        if (stEl) stEl.textContent = "save error";
        ctx.showToast("Save error: " + (e.message || String(e)), true);
      });
    }

    function closeProseEditor(proseId, saveFirst, opts) {
      var o = opts || {};
      if (o.clearTimers !== false && proseSaveTimers[proseId]) {
        clearTimeout(proseSaveTimers[proseId]);
        delete proseSaveTimers[proseId];
      }
      if (saveFirst) { saveProseBlock(proseId, true); return; }
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return;
      var closeTa = blk.querySelector("textarea[data-ms-prose-ta]");
      if (closeTa && closeTa.__acHlCtrl && typeof closeTa.__acHlCtrl.destroy === "function") {
        try { closeTa.__acHlCtrl.destroy(); } catch (_) {}
      }
      blk.classList.remove("is-editing");
      var row = blk.querySelector(".ms-prose-row");
      var wrap = blk.querySelector(".ms-prose-edit-wrap");
      if (row) row.hidden = false;
      if (wrap) wrap.hidden = true;
      window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
      if (o.restoreFocus !== false) {
        var editBtn = blk.querySelector('button[data-ms-open-prose]');
        if (editBtn) editBtn.focus();
      }
      ctx.redrawBrackets();
    }

    function bindProseEditors() {
      shell.querySelectorAll("textarea[data-ms-prose-ta]").forEach(function (ta) {
        if (ta._msBound) return;
        ta._msBound = true;
        var pid = ta.getAttribute("data-ms-prose-ta");
        ta.addEventListener("input", function () {
          window.Autocrank.dirtyScope("manuscript", true);
          ta.style.height = "auto";
          ta.style.height = Math.max(66, ta.scrollHeight + 4) + "px";
          if (ta.__acHlCtrl && typeof ta.__acHlCtrl.syncMetrics === "function") {
            ta.__acHlCtrl.syncMetrics();
          }
          var stEl = shell.querySelector('[data-ms-prose-status="' + CSS.escape(pid) + '"]');
          if (stEl) stEl.textContent = "unsaved...";
          if (proseSaveTimers[pid]) clearTimeout(proseSaveTimers[pid]);
          proseSaveTimers[pid] = setTimeout(function () { saveProseBlock(pid, false); }, 700);
          ctx.redrawBrackets();
        });
        ta.addEventListener("keydown", function (ev) {
          if (ev.key === "Escape") {
            ev.preventDefault();
            var orig = ta.dataset.msOrigText != null ? ta.dataset.msOrigText : ta.value;
            if (ta.value !== orig && !window.confirm("Discard unsaved prose edits?")) return;
            ta.value = orig;
            closeProseEditor(pid, false);
            return;
          }
          if ((ev.metaKey || ev.ctrlKey) && (ev.key === "Enter" || ev.key.toLowerCase() === "s")) {
            ev.preventDefault();
            ev.stopPropagation();
            closeProseEditor(pid, true);
          }
        });
      });
    }

    function openConfirmModal(opts) {
      var dlg = document.getElementById("ms-confirm-dialog");
      if (!dlg || typeof dlg.showModal !== "function") return;
      var titleEl = document.getElementById("ms-confirm-title");
      var bodyEl = document.getElementById("ms-confirm-body");
      var stashBtn = document.getElementById("ms-confirm-stash");
      var delBtn = document.getElementById("ms-confirm-delete");
      if (titleEl) titleEl.textContent = opts.title || "Remove item?";
      if (bodyEl) bodyEl.textContent = opts.body || "";
      if (stashBtn) {
        stashBtn.hidden = !opts.allowStash;
        if (opts.stashLabel) stashBtn.textContent = opts.stashLabel;
      }
      if (delBtn) {
        delBtn.textContent = opts.deleteLabel || "Delete permanently";
        delBtn.className = opts.softDelete ? "btn primary" : "btn-danger";
      }
      pendingConfirm = opts;
      dlg.showModal();
    }

    function askDeleteProse(el) {
      var dp = (el.getAttribute("data-ms-ask-del-prose") || "").split("|");
      var hasText = el.getAttribute("data-ms-has-text") === "1";
      openConfirmModal({
        title: "Remove prose block?",
        body: hasText
          ? ("Stash this prose snippet in Stash so you can restore it later, or delete it permanently from " + msSrcFile() + ".")
          : "This prose block is empty. Delete it permanently?",
        allowStash: hasText,
        stashLabel: "Stash prose",
        deleteLabel: "Delete permanently",
        onStash: function () { ctx.sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: true, title: "Prose snippet" }); },
        onDelete: function () { ctx.sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: false }); }
      });
    }

    function askDeleteSection(el) {
      var secId = el.getAttribute("data-ms-ask-del-sec");
      var sTitle = el.getAttribute("data-ms-title") || "this section";
      var lvlNum = parseInt(el.getAttribute("data-ms-level") || "1", 10);
      var kindLbl = lvlNum === 1 ? "section" : (lvlNum === 2 ? "subsection" : "subsubsection");
      var chCt = parseInt(el.getAttribute("data-ms-child-ct") || "0", 10);
      var pCt = parseInt(el.getAttribute("data-ms-prose-ct") || "0", 10);
      var cCt = parseInt(el.getAttribute("data-ms-card-ct") || "0", 10);
      var msg = 'Remove ' + kindLbl + ' "' + sTitle + '"' + (chCt > 0 ? (" (and " + chCt + " nested heading" + (chCt === 1 ? "" : "s") + ")") : "") + "? ";
      if (cCt > 0) msg += cCt + " placed card(s) return to unplaced cards (files under threads/ stay untouched). ";
      if (pCt > 0) msg += pCt + " prose block(s) can be stashed or deleted.";
      openConfirmModal({
        title: "Remove " + kindLbl + "?",
        body: msg,
        allowStash: pCt > 0,
        stashLabel: "Stash prose & remove",
        deleteLabel: pCt > 0 ? ("Delete " + kindLbl + " & prose") : ("Remove " + kindLbl),
        softDelete: pCt === 0,
        onStash: function () { ctx.sendStructure({ op: "delete_section", sec_id: secId, stash_prose: true }); },
        onDelete: function () { ctx.sendStructure({ op: "delete_section", sec_id: secId, stash_prose: false }); }
      });
    }

    function askDeleteCard(el) {
      var dc = (el.getAttribute("data-ms-ask-del-card") || "").split("|");
      var cTitle = el.getAttribute("data-ms-title") || "this card";
      var localEd = el.getAttribute("data-ms-local-edit") === "1";
      openConfirmModal({
        title: "Remove card from manuscript?",
        body: 'Return "' + cTitle + '" to unplaced cards? The underlying card file under threads/ is untouched.'
          + (localEd ? (" Local " + msLang() + " wording override inside this block will be discarded (Undo restores it).") : ""),
        allowStash: false,
        deleteLabel: "Remove from manuscript",
        softDelete: !localEd,
        onDelete: function () { ctx.sendStructure({ op: "remove_card", container: dc[0], index: parseInt(dc[1], 10) }); }
      });
    }

    function askDeleteStash(el) {
      var stashId = el.getAttribute("data-ms-ask-delete-stash");
      openConfirmModal({
        title: "Delete stashed prose?",
        body: "Permanently remove this stashed prose snippet from stash.toml?",
        allowStash: false,
        deleteLabel: "Delete permanently",
        onDelete: function () { ctx.sendStructure({ op: "delete_stash", stash_id: stashId }); }
      });
    }

    function toggleCardDiff(slotId, cardRef) {
      var slotWrap = shell.querySelector('[data-ms-diff-slot="' + CSS.escape(slotId) + '"]');
      var slab = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]');
      if (!slotWrap) return;
      if (!slotWrap.hidden) {
        slotWrap.hidden = true;
        if (slab) slab.classList.remove("is-open");
        ctx.redrawBrackets();
        return;
      }
      var parts = (cardRef || "").split("/");
      if (parts.length !== 2) return;
      var url = "/manuscript/" + encodeURIComponent(ctx.getSlug())
        + "/diff/" + encodeURIComponent(parts[0])
        + "/" + encodeURIComponent(parts[1])
        + "?slot=" + encodeURIComponent(slotId);
      slotWrap.innerHTML = '<div class="ms-diff-loading small muted">Loading diff...</div>';
      slotWrap.hidden = false;
      if (slab) slab.classList.add("is-open");
      fetch(url, { headers: { "Accept": "text/html" } })
        .then(function (r) { return r.ok ? r.text() : Promise.reject(new Error("HTTP " + r.status)); })
        .then(function (html) {
          slotWrap.innerHTML = html;
          ctx.redrawBrackets();
        })
        .catch(function (e) {
          slotWrap.innerHTML = '<div class="ms-diff-loading small t-err">Could not load diff: ' + esc(e.message || String(e)) + "</div>";
        });
    }

    document.addEventListener("click", function (ev) {
      var t = ev.target;
      if (!t) return;
      var closeId = t.getAttribute && t.getAttribute("data-ms-close-dialog");
      if (closeId) {
        var d = document.getElementById(closeId);
        if (d && d.open) d.close();
        return;
      }
      if (t.id === "ms-confirm-cancel" || t.id === "ms-confirm-stash" || t.id === "ms-confirm-delete") {
        var cd = document.getElementById("ms-confirm-dialog");
        var pend = pendingConfirm;
        pendingConfirm = null;
        if (cd && cd.open) cd.close();
        var fn = t.id === "ms-confirm-stash" ? (pend && pend.onStash) : (t.id === "ms-confirm-delete" ? (pend && pend.onDelete) : null);
        if (typeof fn === "function") fn();
      }
    });

    var fmtForm = document.getElementById("ms-format-form");
    if (fmtForm) {
      fmtForm.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var fd = new URLSearchParams(new FormData(fmtForm));
        fetch(fmtForm.getAttribute("action"), {
          method: "POST",
          headers: {
            "Content-Type": "application/x-www-form-urlencoded",
            "Accept": "application/json",
            "X-Autocrank-Csrf": ctx.csrf()
          },
          body: fd.toString()
        }).then(function (r) { return r.json().then(function (b) { return { ok: r.ok && b && b.ok, body: b }; }); })
          .then(function (res) {
            var dlg = document.getElementById("ms-format-dialog");
            if (dlg && dlg.open) dlg.close();
            if (res.ok && res.body && res.body.partial) {
              ctx.applyPartial(res.body.partial, null, null);
              ctx.ackVersion();
              ctx.showToast("Paper formatting updated.", false);
            } else {
              ctx.showToast((res.body && res.body.error) || "Failed saving formatting", true);
            }
          }).catch(function (e) {
            ctx.showToast("Format save failed: " + (e.message || String(e)), true);
          });
      });
    }

    function syncFormatForm(fmt) {
      if (!fmt || !fmtForm) return;
      var dlg = document.getElementById("ms-format-dialog");
      if (dlg && dlg.open) return;
      ["preset", "font_size", "margins", "eq_numbering", "thm_numbering", "bib_style", "extra_preamble"].forEach(function (k) {
        if (fmt[k] == null) return;
        var field = fmtForm.querySelector('[name="' + k + '"]');
        if (field) field.value = String(fmt[k]);
      });
    }

    return {
      openProseEditor: openProseEditor,
      closeProseEditor: closeProseEditor,
      saveProseBlock: saveProseBlock,
      bindProseEditors: bindProseEditors,
      askDeleteProse: askDeleteProse,
      askDeleteSection: askDeleteSection,
      askDeleteCard: askDeleteCard,
      askDeleteStash: askDeleteStash,
      toggleCardDiff: toggleCardDiff,
      syncFormatForm: syncFormatForm
    };
  }

  var loomCtl = typeof window.Autocrank.createManuscriptLoom === "function"
    ? window.Autocrank.createManuscriptLoom({
        shell: shell,
        getFocusedSlot: function () { return ui.focusedSlot; },
        isReadOnly: function () { return msCfg.readOnly; }
      })
    : null;

  var pdfCtl = createManuscriptPdf({
        shell: shell,
        isStaticExport: function () { return msCfg.staticExport; },
        onToggle: function () {
          if (loomCtl) {
            loomCtl.renderFloatPins(ui.pins, ui.pinCollapsed, ui.dockMinimized, pdfCtl.isOpen());
            loomCtl.scheduleBrackets();
          }
        }
      });

  var texCtl = typeof window.Autocrank.createManuscriptTex === "function"
    ? window.Autocrank.createManuscriptTex({
        getSlug: function () { return msCfg.slug; },
        getSourceSha: function () { return msCfg.sourceSha; },
        postJson: postJson,
        ackVersion: ackVersion,
        showToast: showToast,
        onMathTypeset: function () { if (loomCtl) loomCtl.scheduleBrackets(); },
        setTexReadView: function () {
          ui.view = "tex";
          ui.rawEditing = false;
          applyUiState();
        },
        onRawSaved: function (partial, ackCard) {
          var rawTa = document.getElementById("ms-raw-source-ta");
          if (rawTa) rawTa.classList.remove("is-editing");
          ui.rawEditing = false;
          applyPartial(partial, null, null);
          ackVersion();
          showToast(ackCard ? ("Saved " + msLang() + " with local card wording override.") : "Saved manuscript source.", false);
        },
        onCompiled: function (body) {
          msCfg.hasPdf = true;
          msCfg.pdfIsStale = false;
          if (pdfCtl) {
            var sInfo = ui.focusedSlot && loomCtl ? loomCtl.getSlot(ui.focusedSlot) : null;
            var lbl = sInfo ? (sInfo.envLabel + " " + sInfo.num) : "";
            pdfCtl.onCompiled(body.pdf_url, body.pdf_version, body.pdf_anchors, ui.focusedSlot, lbl);
          }
        }
      })
    : null;

  if (loomCtl) loomCtl.setGraph(msCfg.loomGraph);
  if (pdfCtl) pdfCtl.setAnchors(msCfg.loomGraph && msCfg.loomGraph.pdfAnchors);

  var proseCtl = createManuscriptProse({
        shell: shell,
        isReadOnly: function () { return msCfg.readOnly; },
        getSlug: function () { return msCfg.slug; },
        getSourceSha: function () { return msCfg.sourceSha; },
        setSourceSha: function (sha) { msCfg.sourceSha = sha; },
        csrf: csrf,
        postJson: postJson,
        syncHistory: syncHistoryButtons,
        ackVersion: ackVersion,
        showToast: showToast,
        sendStructure: sendStructure,
        applyPartial: applyPartial,
        redrawBrackets: function () { if (loomCtl) loomCtl.scheduleBrackets(); }
      });

  function syncHistoryButtons(hist) {
    if (hist) msCfg.history = hist;
    var h = msCfg.history || {};
    var uBtn = document.getElementById("ms-undo-btn");
    var rBtn = document.getElementById("ms-redo-btn");
    if (uBtn) { uBtn.disabled = !h.can_undo; var uTip = h.undo_label ? ("Undo: " + h.undo_label + " (Ctrl+Z)") : "Undo (Ctrl+Z)"; uBtn.title = uTip; uBtn.setAttribute("aria-label", uTip); }
    if (rBtn) { rBtn.disabled = !h.can_redo; var rTip = h.redo_label ? ("Redo: " + h.redo_label + " (Ctrl+Shift+Z)") : "Redo (Ctrl+Shift+Z)"; rBtn.title = rTip; rBtn.setAttribute("aria-label", rTip); }
  }

  function applyFisheyeState() {
    var doc = document.getElementById("ms-paper-doc");
    if (!doc) return;
    var isAll = ui.loomMode === "all";
    doc.classList.toggle("is-full-stream", isAll);

    var focusedSec = "";
    if (ui.focusedSlot && loomCtl) {
      var fs = loomCtl.getSlot(ui.focusedSlot);
      if (fs) focusedSec = fs.secId;
    }

    doc.querySelectorAll(":scope > section.ms-sec-block").forEach(function (sec) {
      var sid = sec.getAttribute("data-ms-sec-id");
      var isOpen = isAll
        ? (!ui.foldedSecs[sid] || (focusedSec && sid === focusedSec))
        : (!ui.allFolded && (sid === ui.focalSecId || (focusedSec && sid === focusedSec)));
      sec.classList.toggle("is-rib-folded", !isOpen);
      var rib = sec.querySelector(":scope > .ms-rib-row");
      var head = sec.querySelector(":scope > .ms-sec-head");
      var body = sec.querySelector(":scope > .ms-sec-body");
      var texWrap = sec.querySelector(":scope > .ms-sec-tex-wrap");
      if (rib) rib.hidden = isOpen;
      if (head) head.hidden = !isOpen;
      if (texWrap && !isOpen) {
        if (texWrap.classList.contains("is-editing")) {
          var hasUnsavedTex = Array.prototype.some.call(
            texWrap.querySelectorAll("textarea"),
            function (ta) { return ta.value !== ta.defaultValue; }
          );
          if (!hasUnsavedTex) {
            texWrap.classList.remove("is-editing");
            var hdrBtn = sec.querySelector(".ms-sec-head [data-ms-sec-unfurl]");
            if (hdrBtn) {
              hdrBtn.classList.remove("is-on");
              hdrBtn.textContent = "Section " + msLang();
            }
          }
        }
        texWrap.hidden = true;
      } else if (texWrap && isOpen && texWrap.classList.contains("is-editing")) {
        texWrap.hidden = false;
      }
      if (body) body.hidden = !isOpen || (texWrap && !texWrap.hidden);
    });
    window.Autocrank.dirtyScope("manuscript", !!(ui.rawEditing || shell.querySelector(".is-editing")));
  }

  function applyUiState() {
    // Paper vs Raw TeX panels
    shell.querySelectorAll("[data-ms-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-ms-panel") !== ui.view;
    });
    var rawBtn = document.getElementById("ms-raw-toggle-btn");
    if (rawBtn) {
      var inTex = ui.view === "tex";
      rawBtn.classList.toggle("is-toggled", inTex);
      rawBtn.setAttribute("aria-pressed", inTex ? "true" : "false");
    }

    // Raw TeX edit mode controls
    var codePane = document.getElementById("ms-code-pane");
    var rawTa = document.getElementById("ms-raw-source-ta");
    var rawSaveBtn = document.getElementById("ms-raw-save-btn");
    var rawEditBtn = document.getElementById("ms-raw-edit-toggle");
    if (codePane) codePane.hidden = ui.rawEditing;
    if (rawTa) {
      rawTa.hidden = !ui.rawEditing;
      if (ui.view === "tex" && ui.rawEditing) {
        if (typeof window.Autocrank.attachMdHighlight === "function") {
          var msMode = shell.getAttribute("data-ms-engine") === "typst" ? "typst" : "tex";
          window.Autocrank.attachMdHighlight(rawTa, { mode: msMode, autoHeight: false });
        }
      } else if (rawTa.__acHlCtrl && typeof rawTa.__acHlCtrl.destroy === "function") {
        try { rawTa.__acHlCtrl.destroy(); } catch (_) {}
      }
    }
    if (rawSaveBtn) rawSaveBtn.hidden = !ui.rawEditing;
    if (rawEditBtn) rawEditBtn.textContent = ui.rawEditing ? "Cancel edit" : ("Edit raw " + msLang());
    if (ui.view === "tex" && texCtl) texCtl.ensureCodePane();

    // Mode segmented buttons: Fisheye | Full Stream
    shell.querySelectorAll("[data-ms-loom-mode]").forEach(function (b) {
      var on = b.getAttribute("data-ms-loom-mode") === ui.loomMode;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    });

    // Indent § & Focus dim toggles
    var canvas = document.getElementById("ms-loom-canvas");
    if (canvas) canvas.classList.toggle("is-indented", ui.indentHierarchy);
    var indBtn = document.getElementById("ms-indent-btn");
    if (indBtn) {
      indBtn.classList.toggle("is-toggled", ui.indentHierarchy);
      indBtn.setAttribute("aria-pressed", ui.indentHierarchy ? "true" : "false");
    }
    var fadeBtn = document.getElementById("ms-fade-btn");
    if (fadeBtn) {
      fadeBtn.classList.toggle("is-toggled", ui.focusFade);
      fadeBtn.setAttribute("aria-pressed", ui.focusFade ? "true" : "false");
    }

    // Popovers
    var gPop = document.getElementById("ms-ghost-pop");
    var gBtn = document.getElementById("ms-ghosts-btn");
    if (gPop) gPop.hidden = !ui.ghostPopOpen;
    if (gBtn) gBtn.setAttribute("aria-expanded", ui.ghostPopOpen ? "true" : "false");
    var sPop = document.getElementById("ms-stash-pop");
    var sBtn = document.getElementById("ms-stash-btn");
    if (sPop) {
      sPop.hidden = !ui.stashPopOpen;
      if (ui.stashPopOpen && sPop.dataset.msMathDone !== "1" && typeof renderAutocrankMath === "function") {
        renderAutocrankMath(sPop);
        sPop.dataset.msMathDone = "1";
      }
    }
    if (sBtn) sBtn.setAttribute("aria-expanded", ui.stashPopOpen ? "true" : "false");

    // Gates side pane on desktop (> 1024px) or modal slide-over drawer on narrow viewports
    var rightEl = document.getElementById("ms-right");
    var wasGatesOpen = !!(rightEl && !rightEl.hidden);
    var isOverlay = window.innerWidth <= 1024;
    if (rightEl) {
      rightEl.hidden = !ui.gatesOpen;
      rightEl.setAttribute("role", isOverlay ? "dialog" : "complementary");
      rightEl.setAttribute("aria-modal", isOverlay && ui.gatesOpen ? "true" : "false");
    }
    var centerMain = document.getElementById("ms-center");
    if (centerMain) centerMain.inert = !!(ui.gatesOpen && isOverlay);
    var backdrop = document.getElementById("ms-gates-backdrop");
    if (backdrop) backdrop.hidden = !(ui.gatesOpen && isOverlay);
    var gatesBtn = document.getElementById("ms-gates-btn");
    if (gatesBtn) {
      gatesBtn.classList.toggle("is-toggled", ui.gatesOpen);
      gatesBtn.setAttribute("aria-expanded", ui.gatesOpen ? "true" : "false");
    }
    if (typeof window.Autocrank.syncManuscriptGatesFocus === "function") {
      window.Autocrank.syncManuscriptGatesFocus(ui.gatesOpen, wasGatesOpen);
    }
    shell.querySelectorAll("[data-ms-rtab]").forEach(function (b) {
      var active = b.getAttribute("data-ms-rtab") === ui.rightTab;
      b.classList.toggle("is-active", active);
      b.setAttribute("aria-selected", active ? "true" : "false");
    });
    shell.querySelectorAll("[data-ms-rpanel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-ms-rpanel") !== ui.rightTab;
    });

    // Focused beat class
    shell.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
      slab.classList.toggle("is-focused", slab.getAttribute("data-ms-slot") === ui.focusedSlot);
    });

    applyFisheyeState();
    syncHistoryButtons();

    if (loomCtl) {
      loomCtl.renderGhostPopover(ui.ghostStrand, ui.ghostSearch, msCfg.readOnly);
      loomCtl.renderGhostBeats(ui.ghostStrand, msCfg.readOnly);
      loomCtl.applyFocusDim(ui.focusedSlot, ui.focusFade);
      loomCtl.applyFolds();
      loomCtl.renderFloatPins(ui.pins, ui.pinCollapsed, ui.dockMinimized, pdfCtl ? pdfCtl.isOpen() : false);
      loomCtl.syncPaneWidths();
      loomCtl.bindScrollRedraw();
    }
    if (pdfCtl) pdfCtl.syncControls();

    if (ui.view === "paper" && texCtl) {
      texCtl.observeLazyMath(document.getElementById("ms-paper-doc"));
    }
    if (loomCtl) loomCtl.scheduleBrackets();
  }

  function applyUiAnchoredToSection(secId) {
    var scroller = document.getElementById("ms-paper-scroll");
    var secEl = secId ? document.getElementById("ms-sec-" + secId) : null;
    var beforeTop = (secEl && scroller && secEl.offsetParent !== null) ? secEl.getBoundingClientRect().top : null;
    applyUiState();
    if (secEl && scroller && beforeTop !== null) {
      var delta = secEl.getBoundingClientRect().top - beforeTop;
      if (Math.abs(delta) > 0.5) scroller.scrollTop += delta;
    }
    if (loomCtl) loomCtl.scheduleBrackets();
  }

  // Zero-vertical-jump card focus: locks clicked beat to exact viewport Y before & after height change!
  function focusBeat(slotId, opts) {
    var o = opts || {};
    var scroller = document.getElementById("ms-paper-scroll");
    var targetEl = slotId
      ? shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]')
      : null;
    var beforeTop = (targetEl && scroller && targetEl.offsetParent !== null)
      ? targetEl.getBoundingClientRect().top
      : null;

    if (targetEl) {
      var sec = targetEl.closest(".ms-sec-block");
      if (sec) {
        var sid = sec.getAttribute("data-ms-sec-id");
        if (sid && (ui.allFolded || ui.foldedSecs[sid] || (ui.loomMode === "fisheye" && ui.focalSecId !== sid))) {
          openSection(sid);
          beforeTop = null;
        }
      }
    }

    ui.focusedSlot = slotId || "";
    applyUiState();

    if (targetEl && scroller && beforeTop !== null) {
      var afterTop = targetEl.getBoundingClientRect().top;
      var delta = afterTop - beforeTop;
      if (Math.abs(delta) > 0.5) scroller.scrollTop += delta;
    }
    if (targetEl && texCtl) {
      texCtl.ensureMathFor(targetEl);
      requestAnimationFrame(function () { texCtl.markOverfullDisplayMath(targetEl); });
    }
    if (slotId && pdfCtl && !o.skipPdf) {
      var sInfo = loomCtl ? loomCtl.getSlot(slotId) : null;
      var lbl = sInfo ? (sInfo.envLabel + " " + sInfo.num) : slotId;
      pdfCtl.jumpTo("slot", slotId, lbl, !!o.manualPdf);
    }
  }

  var partialSeq = 0;
  var softRefreshAbort = null;
  var historyBusy = false;

  function confirmDiscardNonSlotEdits() {
    var hasNonSlot = !!(
      ui.rawEditing
      || shell.querySelector(".ms-prose-block.is-editing, .ms-sec-tex-wrap.is-editing, #ms-paper-header.is-editing, #ms-raw-source-ta.is-editing")
    );
    if (!hasNonSlot) return true;
    return window.confirm("You have unsaved manuscript edits (prose, section TeX, header, or raw source). Discard them and continue?");
  }

  function applyPartial(partial, focusProseId, focusSecId) {
    if (!partial) return;
    partialSeq += 1;
    if (softRefreshAbort) {
      try { softRefreshAbort.abort(); } catch (_) {}
      softRefreshAbort = null;
    }
    var centerEl = document.getElementById("ms-center");
    var rightEl = document.getElementById("ms-right");
    var prevScroll = document.getElementById("ms-paper-scroll") ? document.getElementById("ms-paper-scroll").scrollTop : 0;
    var prevCodeScroll = document.getElementById("ms-code-pane") ? document.getElementById("ms-code-pane").scrollTop : 0;

    var patchedInPlace = false;
    if (centerEl && typeof partial.center_html === "string") {
      if (texCtl) patchedInPlace = texCtl.applyCenterPartial(centerEl, partial.center_html);
      else centerEl.innerHTML = partial.center_html;
    }
    if (rightEl && typeof partial.right_html === "string") rightEl.innerHTML = partial.right_html;

    if (partial.source_sha256) msCfg.sourceSha = partial.source_sha256;
    if (partial.manifest_sha256) msCfg.manifestSha = partial.manifest_sha256;
    if (typeof partial.has_pdf === "boolean") msCfg.hasPdf = partial.has_pdf;
    if (typeof partial.pdf_is_stale === "boolean") msCfg.pdfIsStale = partial.pdf_is_stale;
    if (partial.history) msCfg.history = partial.history;
    if (partial.format_form && proseCtl && proseCtl.syncFormatForm) proseCtl.syncFormatForm(partial.format_form);
    if (partial.loom_graph) {
      msCfg.loomGraph = partial.loom_graph;
      if (loomCtl) loomCtl.setGraph(msCfg.loomGraph);
    }
    if (partial.title) document.title = partial.title + " \u00b7 Manuscript \u00b7 autocrank";

    var syncBanner = document.getElementById("sync-banner");
    if (syncBanner) syncBanner.classList.remove("visible");
    window.Autocrank.pendingReload = false;
    var liveRawTa = document.getElementById("ms-raw-source-ta");
    if (!liveRawTa || !liveRawTa.classList.contains("is-editing")) ui.rawEditing = false;
    window.Autocrank.dirtyScope("manuscript", !!(ui.rawEditing || shell.querySelector(".is-editing")));
    if (focusSecId) openSection(focusSecId);
    ensureInitialSelection();
    applyUiState();
    bindManuscriptEvents();

    if (pdfCtl) {
      pdfCtl.onPartialUpdated(msCfg.hasPdf, msCfg.pdfIsStale, msCfg.loomGraph && msCfg.loomGraph.pdfAnchors);
    }
    if (typeof renderAutocrankMath === "function" && rightEl) renderAutocrankMath(rightEl);
    if (texCtl) {
      requestAnimationFrame(function () {
        texCtl.markOverfullDisplayMath(document.getElementById("ms-paper-doc"));
      });
    }

    if (!patchedInPlace) {
      var newScroller = document.getElementById("ms-paper-scroll");
      if (newScroller && !focusProseId && !focusSecId) newScroller.scrollTop = prevScroll;
    }
    var curCodePane = document.getElementById("ms-code-pane");
    if (ui.view === "tex" && curCodePane && prevCodeScroll > 0) curCodePane.scrollTop = prevCodeScroll;

    if (focusProseId) {
      ui.view = "paper";
      applyUiState();
      if (proseCtl) proseCtl.openProseEditor(focusProseId);
    } else if (focusSecId) {
      ui.view = "paper";
      applyUiState();
      var secEl = document.getElementById("ms-sec-" + focusSecId);
      if (secEl) secEl.scrollIntoView({ block: "nearest" });
      var inp = shell.querySelector('input[data-ms-sec-title="' + CSS.escape(focusSecId) + '"]');
      if (inp) {
        inp.focus();
        if (inp.value.indexOf("New ") === 0) inp.select();
      }
    }
    shell.dataset.msRefreshSeq = String((parseInt(shell.dataset.msRefreshSeq || "0", 10) || 0) + 1);
  }

  function sendStructure(payload) {
    if (msCfg.readOnly) return Promise.resolve();
    if (!confirmDiscardNonSlotEdits()) return Promise.resolve();
    payload.expected_manifest_sha256 = msCfg.manifestSha;
    return postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/structure", payload).then(function (res) {
      if (res.ok && res.body && res.body.partial) {
        if (res.body.statement_slot) ui.focusedSlot = res.body.statement_slot;
        applyPartial(res.body.partial, res.body.focus_prose_id || null, res.body.focus_sec_id || null);
        ackVersion();
      } else {
        showToast((res.body && res.body.error) || "Update failed", true);
      }
    }).catch(function (e) {
      showToast("Update failed: " + (e.message || String(e)), true);
    });
  }

  function sendCardSync(payload) {
    if (msCfg.readOnly) return Promise.resolve();
    if (!confirmDiscardNonSlotEdits()) return Promise.resolve();
    return postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/cards/sync", payload).then(function (res) {
      if (res.ok && res.body && res.body.partial) {
        applyPartial(res.body.partial, null, null);
        ackVersion();
      } else {
        showToast((res.body && res.body.error) || "Card sync failed", true);
      }
    }).catch(function (e) {
      showToast("Card sync failed: " + (e.message || String(e)), true);
    });
  }

  function performHistory(kind) {
    if (msCfg.readOnly || historyBusy) return;
    if (!confirmDiscardNonSlotEdits()) return;
    historyBusy = true;
    var uBtn = document.getElementById("ms-undo-btn");
    var rBtn = document.getElementById("ms-redo-btn");
    if (uBtn) uBtn.disabled = true;
    if (rBtn) rBtn.disabled = true;
    var finishHist = function () {
      historyBusy = false;
      syncHistoryButtons(msCfg.history);
    };
    postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/" + kind, {}).then(function (res) {
      if (res.body && res.body.history) msCfg.history = res.body.history;
      finishHist();
      if (res.ok && res.body && res.body.partial) {
        applyPartial(res.body.partial, null, null);
        ackVersion();
      } else {
        if (res.body && res.body.partial) applyPartial(res.body.partial, null, null);
        showToast((res.body && res.body.error) || ("Cannot " + kind), true);
      }
    }).catch(function (e) {
      finishHist();
      showToast(kind + " failed: " + (e.message || String(e)), true);
    });
  }

  function jumpToSlot(slotId) {
    if (!slotId) return;
    ui.view = "paper";
    if (loomCtl) loomCtl.unfoldBeat(slotId);
    focusBeat(slotId);
    var el = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]');
    if (el) el.scrollIntoView({ block: "center" });
  }

  function jumpToSection(secId) {
    if (!secId) return;
    ui.view = "paper";
    openSection(secId);
    applyUiState();
    var secEl = document.getElementById("ms-sec-" + secId);
    if (secEl) secEl.scrollIntoView({ block: "start" });
    if (pdfCtl) {
      var hitSec = ((msCfg.loomGraph && msCfg.loomGraph.sections) || []).find(function (s) { return s.id === secId; });
      pdfCtl.jumpTo("section", secId, hitSec ? ("§" + hitSec.num) : secId, false);
    }
  }

  function bindManuscriptEvents() {
    var paperSel = document.getElementById("ms-paper-select");
    if (paperSel && !paperSel._msBound) {
      paperSel._msBound = true;
      paperSel.addEventListener("change", function () {
        var nextSlug = paperSel.value;
        if (!nextSlug || nextSlug === msCfg.slug) return;
        if (msCfg.staticExport || location.protocol === "file:") {
          var pref = paperSel.getAttribute("data-static-prefix") || "";
          location.href = pref + "manuscript/" + encodeURIComponent(nextSlug) + "/index.html";
        } else {
          var q = new URLSearchParams(location.search || "");
          var t = q.get("t");
          location.href = "/manuscript/" + encodeURIComponent(nextSlug) + (t ? ("?t=" + encodeURIComponent(t)) : "");
        }
      });
    }

    if (proseCtl) proseCtl.bindProseEditors();

    shell.querySelectorAll("input[data-ms-sec-title]").forEach(function (inp) {
      if (inp._msBound) return;
      inp._msBound = true;
      var sid = inp.getAttribute("data-ms-sec-title");
      inp.addEventListener("change", function () {
        sendStructure({ op: "rename_section", sec_id: sid, title: inp.value });
      });
      inp.addEventListener("keydown", function (ev) {
        if (ev.altKey && ev.shiftKey && !ev.ctrlKey && !ev.metaKey) {
          var canProm = inp.getAttribute("data-ms-can-promote") === "1";
          var canDem = inp.getAttribute("data-ms-can-demote") === "1";
          if (ev.key === "ArrowLeft" && canProm) { ev.preventDefault(); sendStructure({ op: "promote_heading", sec_id: sid }); }
          else if (ev.key === "ArrowRight" && canDem) { ev.preventDefault(); sendStructure({ op: "demote_heading", sec_id: sid }); }
          return;
        }
        if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
        if (ev.key === "Enter") { ev.preventDefault(); inp.blur(); }
        else if (ev.key === "Escape") { inp.value = inp.defaultValue; inp.blur(); }
      });
    });

    initManuscriptDnd(shell, {
      readOnly: msCfg.readOnly,
      sendStructure: sendStructure,
      onMoveStateChange: function () { if (loomCtl) loomCtl.scheduleBrackets(); }
    });
  }

  // Ghost search input delegation inside popover
  shell.addEventListener("input", function (ev) {
    if (ev.target && ev.target.id === "ms-ghost-search") {
      ui.ghostSearch = ev.target.value;
      if (loomCtl) loomCtl.renderGhostPopover(ui.ghostStrand, ui.ghostSearch, msCfg.readOnly);
      var ref = document.getElementById("ms-ghost-search");
      if (ref) { ref.focus(); ref.setSelectionRange(ref.value.length, ref.value.length); }
    }
  });

  // Double-click beat to open Edit LaTeX drawer
  shell.addEventListener("dblclick", function (ev) {
    if (msCfg.readOnly) return;
    var slab = ev.target && ev.target.closest ? ev.target.closest(".ms-card-slab[data-ms-slot]") : null;
    if (slab && !slab.classList.contains("is-editing") && !ev.target.closest("button, a, input, textarea, select")) {
      if (typeof window.Autocrank.openManuscriptSlotEditor === "function") {
        window.Autocrank.openManuscriptSlotEditor(slab);
      }
    }
  });

  // Primary click delegation on #ms-shell
  shell.addEventListener("click", function (ev) {
    var target = ev.target;
    if (!target) return;

    // Close popovers when clicking outside them
    if (ui.ghostPopOpen && !target.closest(".ms-ghost-anchor")) { ui.ghostPopOpen = false; applyUiState(); }
    if (ui.stashPopOpen && !target.closest(".ms-stash-anchor")) { ui.stashPopOpen = false; applyUiState(); }
    if (target.id === "ms-gates-backdrop") { ui.gatesOpen = false; applyUiState(); return; }

    // SVG clickable brackets (pin dot or ↑ Fix order-knot)
    var svgPin = target.closest && target.closest(".ms-bracket-hit[data-ms-pin-slot]");
    if (svgPin) {
      ev.stopPropagation();
      togglePin(svgPin.getAttribute("data-ms-pin-slot"));
      return;
    }
    var svgFix = target.closest && target.closest("[data-ms-move-dep]");
    if (svgFix && svgFix.tagName && svgFix.tagName.toLowerCase() !== "button") {
      ev.stopPropagation();
      var mdSvg = (svgFix.getAttribute("data-ms-move-dep") || "").split("|");
      if (mdSvg[0] && mdSvg[1]) {
        sendStructure({ op: "move_dep_before", card_ref: mdSvg[0], container: mdSvg[1], index: parseInt(mdSvg[2] || "0", 10) });
      }
      return;
    }

    var el = target.closest ? target.closest("button, [data-ms-open-prose], [data-ms-rib], .ms-card-slab[data-ms-slot]") : null;
    if (!el) {
      if (ui.focusedSlot && !target.closest(".ms-float-dock, .ms-gates-drawer, .ms-center-head, .ms-ws-bar, .ms-sec-head, .ms-prose-block, .ms-ghost-beat, .ms-pdf-pane, .ms-editor-sash, .ms-split-sash, a, input, textarea, select")) {
        focusBeat("");
      }
      return;
    }

    // Fisheye / Full Stream rib click -> expand section in place (zero viewport jump)
    if (el.hasAttribute("data-ms-rib") && !target.closest(".ms-drag-grip")) {
      var rSid = el.getAttribute("data-ms-rib");
      if (ui.loomMode === "all") delete ui.foldedSecs[rSid];
      else openSection(rSid);
      applyUiAnchoredToSection(rSid);
      if (pdfCtl) {
        var secMeta = (msCfg.loomGraph.sections || []).find(function (s) { return s.id === rSid; });
        pdfCtl.jumpTo("section", rSid, secMeta ? ("§" + secMeta.num) : rSid, false);
      }
      return;
    }

    // Section number click -> collapse section back to a hairline rib in place
    var colSec = el.getAttribute("data-ms-collapse-sec");
    if (colSec) {
      if (ui.focusedSlot && loomCtl) {
        var fsCur = loomCtl.getSlot(ui.focusedSlot);
        if (fsCur && fsCur.secId === colSec) ui.focusedSlot = "";
      }
      if (ui.loomMode === "all") ui.foldedSecs[colSec] = true;
      else { ui.allFolded = true; ui.focalSecId = ""; }
      applyUiAnchoredToSection(colSec);
      return;
    }

    // Calm beat click -> zero-jump card focus
    if (el.classList.contains("ms-card-slab")) {
      if (target.closest("button, a, input, textarea, select, .ms-drag-grip, .ms-slab-editor, .ms-diff-drawer")) return;
      var slotId = el.getAttribute("data-ms-slot");
      if (slotId && ui.focusedSlot !== slotId) {
        focusBeat(slotId);
      } else if (slotId && pdfCtl && pdfCtl.isOpen() && pdfCtl.isFollow()) {
        var si2 = loomCtl ? loomCtl.getSlot(slotId) : null;
        pdfCtl.jumpTo("slot", slotId, si2 ? (si2.envLabel + " " + si2.num) : slotId, false);
      }
      return;
    }

    if (el.hasAttribute("data-ms-undo")) { performHistory("undo"); return; }
    if (el.hasAttribute("data-ms-redo")) { performHistory("redo"); return; }
    if (el.hasAttribute("data-ms-toggle-gates")) { ui.gatesOpen = !ui.gatesOpen; applyUiState(); return; }
    if (el.hasAttribute("data-ms-close-gates")) { ui.gatesOpen = false; applyUiState(); return; }

    var loomM = el.getAttribute("data-ms-loom-mode");
    if (loomM) {
      ui.loomMode = loomM;
      if (loomM === "fisheye") { ui.allFolded = false; ensureInitialSelection(); }
      else ui.foldedSecs = Object.create(null);
      try { sessionStorage.setItem("autocrank_ms_loom_mode", loomM); } catch (_) {}
      applyUiState();
      return;
    }
    var focusRib = el.getAttribute("data-ms-focus-rib");
    if (focusRib) {
      ui.loomMode = "fisheye";
      openSection(focusRib);
      try { sessionStorage.setItem("autocrank_ms_loom_mode", "fisheye"); } catch (_) {}
      applyUiAnchoredToSection(focusRib);
      return;
    }
    if (el.hasAttribute("data-ms-toggle-indent")) {
      ui.indentHierarchy = !ui.indentHierarchy;
      try { localStorage.setItem("autocrank_ms_indent", ui.indentHierarchy ? "1" : "0"); } catch (_) {}
      applyUiState();
      return;
    }
    if (el.hasAttribute("data-ms-toggle-fade")) {
      ui.focusFade = !ui.focusFade;
      try { localStorage.setItem("autocrank_ms_fade", ui.focusFade ? "1" : "0"); } catch (_) {}
      applyUiState();
      return;
    }
    if (el.hasAttribute("data-ms-cycle-width")) { if (loomCtl) loomCtl.cycleEditorWidth(); return; }
    if (el.hasAttribute("data-ms-toggle-ghosts")) { ui.ghostPopOpen = !ui.ghostPopOpen; ui.stashPopOpen = false; applyUiState(); return; }
    if (el.hasAttribute("data-ms-show-missing")) { ui.ghostStrand = "missing"; ui.ghostPopOpen = false; applyUiState(); return; }
    var gStrand = el.getAttribute("data-ms-ghost-strand");
    if (gStrand) { ui.ghostStrand = gStrand; ui.ghostPopOpen = false; applyUiState(); return; }
    if (el.hasAttribute("data-ms-toggle-stash")) { ui.stashPopOpen = !ui.stashPopOpen; ui.ghostPopOpen = false; applyUiState(); return; }

    if (el.hasAttribute("data-ms-toggle-raw")) {
      if (ui.view === "tex" && ui.rawEditing && texCtl && !texCtl.confirmDiscardRawEdit()) return;
      ui.view = ui.view === "tex" ? "paper" : "tex";
      ui.rawEditing = false;
      applyUiState();
      return;
    }
    if (el.hasAttribute("data-ms-toggle-pdf")) {
      ui.view = "paper";
      if (pdfCtl) {
        var sInf = ui.focusedSlot && loomCtl ? loomCtl.getSlot(ui.focusedSlot) : null;
        pdfCtl.toggleOpen(ui.focusedSlot, sInf ? (sInf.envLabel + " " + sInf.num) : "");
      }
      applyUiState();
      return;
    }
    if (el.hasAttribute("data-ms-pdf-follow")) { if (pdfCtl) pdfCtl.toggleFollow(); return; }
    var showPdfSlot = el.getAttribute("data-ms-show-pdf");
    if (showPdfSlot && pdfCtl) {
      ev.stopPropagation();
      var spInf = loomCtl ? loomCtl.getSlot(showPdfSlot) : null;
      if (!pdfCtl.isOpen()) pdfCtl.setOpen(true, showPdfSlot, spInf ? (spInf.envLabel + " " + spInf.num) : showPdfSlot);
      else pdfCtl.jumpTo("slot", showPdfSlot, spInf ? (spInf.envLabel + " " + spInf.num) : showPdfSlot, true);
      return;
    }

    var pinSlot = el.getAttribute("data-ms-pin-slot");
    if (pinSlot) { ev.stopPropagation(); togglePin(pinSlot); return; }
    var colPin = el.getAttribute("data-ms-colpin");
    if (colPin) { ui.pinCollapsed[colPin] = !ui.pinCollapsed[colPin]; applyUiState(); return; }
    if (el.hasAttribute("data-ms-clear-pins")) { ui.pins = []; applyUiState(); return; }
    if (el.hasAttribute("data-ms-dock-min")) { ui.dockMinimized = !ui.dockMinimized; applyUiState(); return; }

    if (el.id === "ms-jump-clear") { if (texCtl) texCtl.clearSourceJump(); return; }
    if (el.id === "ms-raw-edit-toggle") {
      if (ui.rawEditing && texCtl && !texCtl.confirmDiscardRawEdit()) return;
      var savedLine = texCtl ? texCtl.consumeJumpLine() : null;
      ui.rawEditing = !ui.rawEditing;
      applyUiState();
      if (ui.rawEditing && savedLine && texCtl) {
        texCtl.scrollRawTextareaToLine(document.getElementById("ms-raw-source-ta"), savedLine);
      }
      return;
    }
    if (el.id === "ms-raw-save-btn") { if (texCtl) texCtl.saveRawSource(false); return; }

    var rtab = el.getAttribute("data-ms-rtab");
    if (rtab) { ui.rightTab = rtab; applyUiState(); return; }

    var jumpSlot = el.getAttribute("data-ms-jump-slot");
    if (jumpSlot) {
      ev.stopPropagation();
      jumpToSlot(jumpSlot);
      return;
    }
    var jumpProse = el.getAttribute("data-ms-jump-prose");
    if (jumpProse && texCtl) { texCtl.jumpToSourceBlock("prose:" + jumpProse, el.getAttribute("data-ms-jump-label") || "Prose"); return; }
    var jumpSlotTex = el.getAttribute("data-ms-jump-slot-tex");
    if (jumpSlotTex && texCtl) { texCtl.jumpToSourceBlock("slot:" + jumpSlotTex, el.getAttribute("data-ms-jump-label") || jumpSlotTex); return; }

    var openProse = el.getAttribute("data-ms-open-prose");
    if (openProse && proseCtl && !target.closest("a")) { proseCtl.openProseEditor(openProse); return; }
    var doneProse = el.getAttribute("data-ms-prose-done");
    if (doneProse && proseCtl) { proseCtl.closeProseEditor(doneProse, true); return; }

    // Structural actions
    var insSec = el.getAttribute("data-ms-insert-sec");
    if (insSec != null) { sendStructure({ op: "add_section", index: parseInt(insSec, 10), level: 1 }); return; }
    var splitHd = el.getAttribute("data-ms-split-heading");
    if (splitHd) {
      var sh = splitHd.split("|");
      sendStructure({ op: "split_heading", container: sh[0], index: parseInt(sh[1], 10), level: parseInt(sh[2], 10) });
      return;
    }
    var addChild = el.getAttribute("data-ms-add-child");
    if (addChild) {
      var ac = addChild.split("|");
      sendStructure({ op: "add_child_heading", sec_id: ac[0], level: parseInt(ac[1], 10) });
      return;
    }
    var insProse = el.getAttribute("data-ms-insert-prose");
    if (insProse) {
      var pp = insProse.split("|");
      sendStructure({ op: "add_prose", container: pp[0], index: parseInt(pp[1], 10) });
      return;
    }
    var placeCard = el.getAttribute("data-ms-place-card");
    if (placeCard) {
      ui.ghostPopOpen = false;
      sendStructure({ op: "place_card", card_ref: placeCard, container: ui.focalSecId ? ("sec:" + ui.focalSecId) : "" });
      return;
    }
    var placePrereqs = el.getAttribute("data-ms-place-prereqs");
    if (placePrereqs) {
      ui.ghostPopOpen = false;
      var pc = placePrereqs.split("|");
      var payload = { op: "place_card_prereqs", card_ref: pc[0], container: pc[1] || (ui.focalSecId ? ("sec:" + ui.focalSecId) : "") };
      if (pc[2] !== undefined && pc[2] !== "") payload.index = parseInt(pc[2], 10);
      sendStructure(payload);
      return;
    }
    var placeDep = el.getAttribute("data-ms-place-dep");
    if (placeDep) {
      var pd = placeDep.split("|");
      sendStructure({ op: "place_card", card_ref: pd[0], container: pd[1], index: parseInt(pd[2], 10) });
      return;
    }
    var moveDep = el.getAttribute("data-ms-move-dep");
    if (moveDep) {
      ev.stopPropagation();
      var md = moveDep.split("|");
      sendStructure({ op: "move_dep_before", card_ref: md[0], container: md[1], index: parseInt(md[2], 10) });
      return;
    }
    var restoreStash = el.getAttribute("data-ms-restore-stash");
    if (restoreStash) { ui.stashPopOpen = false; sendStructure({ op: "restore_stash", stash_id: restoreStash }); return; }

    // Confirm delete/stash dialogs
    if (el.hasAttribute("data-ms-ask-del-prose") && proseCtl) { proseCtl.askDeleteProse(el); return; }
    if (el.hasAttribute("data-ms-ask-del-sec") && proseCtl) { proseCtl.askDeleteSection(el); return; }
    if (el.hasAttribute("data-ms-ask-del-card") && proseCtl) { ev.stopPropagation(); proseCtl.askDeleteCard(el); return; }
    if (el.hasAttribute("data-ms-ask-delete-stash") && proseCtl) { proseCtl.askDeleteStash(el); return; }

    // Diff & Sync & Compile & Export & Dialogs
    var togDiff = el.getAttribute("data-ms-toggle-diff");
    if (togDiff && proseCtl) { ev.stopPropagation(); proseCtl.toggleCardDiff(togDiff, el.getAttribute("data-ms-card-ref")); return; }
    var openDiffFromRail = el.getAttribute("data-ms-open-diff");
    if (openDiffFromRail) {
      shell.dataset.msSkipGatesFocusRestore = "1";
      ui.view = "paper";
      ui.gatesOpen = false;
      focusBeat(openDiffFromRail);
      var targetBtn = shell.querySelector('[data-ms-toggle-diff="' + CSS.escape(openDiffFromRail) + '"]');
      if (targetBtn) {
        targetBtn.scrollIntoView({ block: "center" });
        var wrap = shell.querySelector('[data-ms-diff-slot="' + CSS.escape(openDiffFromRail) + '"]');
        if (wrap && wrap.hidden && proseCtl) proseCtl.toggleCardDiff(openDiffFromRail, targetBtn.getAttribute("data-ms-card-ref"));
      }
      return;
    }
    var closeDiff = el.getAttribute("data-ms-close-diff");
    if (closeDiff) {
      var cw = shell.querySelector('[data-ms-diff-slot="' + CSS.escape(closeDiff) + '"]');
      var cs = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(closeDiff) + '"]');
      if (cw) cw.hidden = true;
      if (cs) cs.classList.remove("is-open");
      if (loomCtl) loomCtl.scheduleBrackets();
      return;
    }
    var dmode = el.getAttribute("data-ms-dmode");
    if (dmode) {
      var drawer = el.closest("[data-ms-diff-body]");
      if (drawer) {
        drawer.querySelectorAll("[data-ms-dmode]").forEach(function (b) { b.classList.toggle("is-active", b.getAttribute("data-ms-dmode") === dmode); });
        drawer.querySelectorAll("[data-ms-dview]").forEach(function (v) { v.hidden = v.getAttribute("data-ms-dview") !== dmode; });
      }
      return;
    }
    var accSlot = el.getAttribute("data-ms-accept-slot");
    if (accSlot) { ev.stopPropagation(); sendCardSync({ action: "accept_slot", slot: accSlot }); return; }
    var keepLoc = el.getAttribute("data-ms-keep-local");
    if (keepLoc) { ev.stopPropagation(); sendCardSync({ action: "keep_local", slot: keepLoc }); return; }
    if (el.hasAttribute("data-ms-accept-clean")) { sendCardSync({ action: "accept_all_clean" }); return; }
    if (el.hasAttribute("data-ms-strip-llm")) { sendStructure({ op: "strip_llm_blockers" }); return; }
    if (el.hasAttribute("data-ms-compile")) { if (!msCfg.readOnly && texCtl) texCtl.runCompile(); return; }
    if (el.hasAttribute("data-ms-export-gerby")) { if (texCtl) texCtl.runGerbyExport(); return; }
    if (el.hasAttribute("data-ms-open-new")) {
      var nd = document.getElementById("ms-new-dialog");
      if (nd && typeof nd.showModal === "function") nd.showModal();
      return;
    }
    if (el.hasAttribute("data-ms-open-format")) {
      var fd = document.getElementById("ms-format-dialog");
      if (fd && typeof fd.showModal === "function") fd.showModal();
    }
  });

  function togglePin(slotId) {
    if (!slotId) return;
    var idx = ui.pins.indexOf(slotId);
    if (idx >= 0) ui.pins.splice(idx, 1);
    else {
      ui.pins.push(slotId);
      ui.dockMinimized = false;
    }
    applyUiState();
  }

  // Global keyboard shortcuts: Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y, /, Escape
  document.addEventListener("keydown", function (ev) {
    if (document.querySelector("dialog[open]")) return;
    var typing = window.Autocrank.dom.isTypingInput(ev.target);
    if ((ev.ctrlKey || ev.metaKey) && !typing) {
      var k = (ev.key || "").toLowerCase();
      if (k === "z") {
        ev.preventDefault();
        performHistory(ev.shiftKey ? "redo" : "undo");
        return;
      }
      if (k === "y") {
        ev.preventDefault();
        performHistory("redo");
        return;
      }
    }
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (ev.key === "/" && !typing) {
      ev.preventDefault();
      var jInp = document.getElementById("ms-quick-jump");
      if (jInp) { jInp.focus(); jInp.select(); }
      return;
    }
    if (ev.key === "Escape") {
      if (ui.gatesOpen) {
        var isOverlayEsc = window.innerWidth <= 1024;
        var rightElEsc = document.getElementById("ms-right");
        var focusInGates = !!(rightElEsc && rightElEsc.contains(document.activeElement));
        if (isOverlayEsc || !typing || focusInGates) {
          ui.gatesOpen = false;
          applyUiState();
          return;
        }
      }
      if (typing) return;
      if (ui.ghostPopOpen || ui.stashPopOpen) { ui.ghostPopOpen = false; ui.stashPopOpen = false; applyUiState(); return; }
      if (ui.focusedSlot && !shell.querySelector(".ms-card-slab.is-editing")) { focusBeat(""); return; }
      if (ui.view === "tex" && texCtl) { texCtl.clearSourceJump(); }
    }
  });

  if (typeof window.matchMedia === "function") {
    var gatesMq = window.matchMedia("(max-width: 1024px)");
    var onGatesBpChange = function () { if (ui.gatesOpen) applyUiState(); };
    if (typeof gatesMq.addEventListener === "function") {
      gatesMq.addEventListener("change", onGatesBpChange);
    } else if (typeof gatesMq.addListener === "function") {
      gatesMq.addListener(onGatesBpChange);
    }
  }

  // Shared bridge for sibling manuscript modules (slots, audits, PDF, Loom).
  window.Autocrank.manuscript = {
    cfg: msCfg,
    applyPartial: applyPartial,
    sendStructure: sendStructure,
    ackVersion: ackVersion,
    showToast: showToast,
    focusBeat: focusBeat,
    unfoldBeat: function (sid) { if (loomCtl) loomCtl.unfoldBeat(sid); },
    jumpToSlot: jumpToSlot,
    jumpToSection: jumpToSection,
    saveProse: function (pid, closeAfter) { if (proseCtl) proseCtl.saveProseBlock(pid, !!closeAfter); },
    redrawBrackets: function () { if (loomCtl) loomCtl.scheduleBrackets(); },
    setRightTab: function (tab) {
      ui.rightTab = tab;
      ui.gatesOpen = true;
      applyUiState();
    },
    refreshPartial: function () {
      if (typeof window.Autocrank.softRefreshManuscript === "function") {
        window.Autocrank.softRefreshManuscript();
      }
    }
  };

  // Soft-refresh hook invoked by nav.js: never fall through to location.reload() while editing!
  window.Autocrank.softRefreshManuscript = function () {
    if (!document.getElementById("ms-shell") || !msCfg.slug || msCfg.staticExport) return false;
    var isEditing = function () { return !!(window.Autocrank.dirty || ui.rawEditing || shell.querySelector(".is-editing")); };
    if (isEditing()) {
      var syncBanner = document.getElementById("sync-banner");
      if (syncBanner) syncBanner.classList.add("visible");
      return true;
    }
    var reqSeq = partialSeq;
    if (softRefreshAbort) {
      try { softRefreshAbort.abort(); } catch (_) {}
      softRefreshAbort = null;
    }
    var ac = typeof AbortController === "function" ? new AbortController() : null;
    softRefreshAbort = ac;
    fetch("/manuscript/" + encodeURIComponent(msCfg.slug) + "/partial", {
      headers: { "Accept": "application/json" },
      cache: "no-store",
      signal: ac ? ac.signal : undefined
    })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (reqSeq !== partialSeq) return;
        if (isEditing()) {
          var sb = document.getElementById("sync-banner");
          if (sb) sb.classList.add("visible");
          return;
        }
        if (data && data.ok && data.partial) applyPartial(data.partial, null, null);
      })
      .catch(function () {});
    return true;
  };

  applyUiState();
  bindManuscriptEvents();
  if (texCtl) texCtl.watchLayoutForOverfull(shell);
})();
