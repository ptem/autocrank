// Proof Loom manuscript controller: Fisheye/Full Stream, zero-jump beat focus,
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

  var ui = {
    view: "paper", loomMode: "fisheye", focalSecId: "", allFolded: false,
    foldedSecs: Object.create(null), focusedSlot: "", indentHierarchy: true, focusFade: true,
    ghostStrand: "none", ghostSearch: "", ghostPopOpen: false, stashPopOpen: false,
    gatesOpen: false, rightTab: "checks", rawEditing: false,
    pins: [], pinCollapsed: Object.create(null), dockMinimized: false
  };

  try {
    var savedMode = sessionStorage.getItem("autocrank_ms_loom_mode");
    if (savedMode === "all" || savedMode === "fisheye") ui.loomMode = savedMode;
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

  var csrf = function () { return window.autocrankDom.csrf(); };
  function isTypingEl(el) {
    if (!el) return false;
    var tag = el.tagName ? el.tagName.toUpperCase() : "";
    return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
  }
  function ackVersion() {
    if (typeof window.autocrankAckWorkspaceVersion === "function") {
      window.autocrankAckWorkspaceVersion();
    }
  }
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
    return window.autocrankDom.postJson(url, payload || {}, { headers: { "Accept": "application/json" } }).then(function (r) {
      return { ok: !!(r.ok && r.body && r.body.ok), status: r.status, body: r.body };
    });
  }

  var loomCtl = typeof window.autocrankCreateManuscriptLoom === "function"
    ? window.autocrankCreateManuscriptLoom({
        shell: shell,
        getFocusedSlot: function () { return ui.focusedSlot; },
        isReadOnly: function () { return msCfg.readOnly; }
      })
    : null;

  var pdfCtl = typeof window.autocrankCreateManuscriptPdf === "function"
    ? window.autocrankCreateManuscriptPdf({
        shell: shell,
        isStaticExport: function () { return msCfg.staticExport; },
        onToggle: function () {
          if (loomCtl) {
            loomCtl.renderFloatPins(ui.pins, ui.pinCollapsed, ui.dockMinimized, pdfCtl.isOpen());
            loomCtl.scheduleBrackets();
          }
        }
      })
    : null;

  var texCtl = typeof window.autocrankCreateManuscriptTex === "function"
    ? window.autocrankCreateManuscriptTex({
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
          showToast(ackCard ? "Saved TeX with local card wording override." : "Saved manuscript source.", false);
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

  var proseCtl = typeof window.autocrankCreateManuscriptProse === "function"
    ? window.autocrankCreateManuscriptProse({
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
      })
    : null;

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
      if (body) body.hidden = !isOpen || (texWrap && !texWrap.hidden);
      if (texWrap && !isOpen) texWrap.hidden = true;
    });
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
    if (rawTa) rawTa.hidden = !ui.rawEditing;
    if (rawSaveBtn) rawSaveBtn.hidden = !ui.rawEditing;
    if (rawEditBtn) rawEditBtn.textContent = ui.rawEditing ? "Cancel edit" : "Edit raw TeX";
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

    // Gates slide-over drawer
    var rightEl = document.getElementById("ms-right");
    var wasGatesOpen = !!(rightEl && !rightEl.hidden);
    if (rightEl) rightEl.hidden = !ui.gatesOpen;
    var centerMain = document.getElementById("ms-center");
    if (centerMain) centerMain.inert = !!ui.gatesOpen;
    var backdrop = document.getElementById("ms-gates-backdrop");
    if (backdrop) backdrop.hidden = !ui.gatesOpen;
    var gatesBtn = document.getElementById("ms-gates-btn");
    if (gatesBtn) {
      gatesBtn.classList.toggle("is-toggled", ui.gatesOpen);
      gatesBtn.setAttribute("aria-expanded", ui.gatesOpen ? "true" : "false");
    }
    if (typeof window.autocrankSyncManuscriptGatesFocus === "function") {
      window.autocrankSyncManuscriptGatesFocus(ui.gatesOpen, wasGatesOpen);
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

  function applyPartial(partial, focusProseId, focusSecId) {
    if (!partial) return;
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
    if (partial.title) document.title = partial.title + " — Manuscript — autocrank";

    var syncBanner = document.getElementById("sync-banner");
    if (syncBanner) syncBanner.classList.remove("visible");
    window.__autocrankPendingReload = false;
    var liveRawTa = document.getElementById("ms-raw-source-ta");
    if (!liveRawTa || !liveRawTa.classList.contains("is-editing")) ui.rawEditing = false;
    window.AUTOCRANK_DIRTY = !!(ui.rawEditing || shell.querySelector(".is-editing"));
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
    if (msCfg.readOnly) return;
    postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/" + kind, {}).then(function (res) {
      if (res.body && res.body.history) syncHistoryButtons(res.body.history);
      if (res.ok && res.body && res.body.partial) {
        applyPartial(res.body.partial, null, null);
        ackVersion();
      } else {
        if (res.body && res.body.partial) applyPartial(res.body.partial, null, null);
        showToast((res.body && res.body.error) || ("Cannot " + kind), true);
      }
    }).catch(function (e) {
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

    if (typeof window.autocrankInitManuscriptDnd === "function") {
      window.autocrankInitManuscriptDnd(shell, {
        readOnly: msCfg.readOnly,
        sendStructure: sendStructure,
        onMoveStateChange: function () { if (loomCtl) loomCtl.scheduleBrackets(); }
      });
    }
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
      if (typeof window.autocrankOpenManuscriptSlotEditor === "function") {
        window.autocrankOpenManuscriptSlotEditor(slab);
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
    var placeCone = el.getAttribute("data-ms-place-cone");
    if (placeCone) {
      ui.ghostPopOpen = false;
      var pc = placeCone.split("|");
      var payload = { op: "place_card_cone", card_ref: pc[0], container: pc[1] || (ui.focalSecId ? ("sec:" + ui.focalSecId) : "") };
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
    var typing = isTypingEl(ev.target);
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
      if (ui.gatesOpen) { ui.gatesOpen = false; applyUiState(); return; }
      if (typing) return;
      if (ui.ghostPopOpen || ui.stashPopOpen) { ui.ghostPopOpen = false; ui.stashPopOpen = false; applyUiState(); return; }
      if (ui.focusedSlot && !shell.querySelector(".ms-card-slab.is-editing")) { focusBeat(""); return; }
      if (ui.view === "tex" && texCtl) { texCtl.clearSourceJump(); }
    }
  });

  // Shared bridge for sibling manuscript modules (slots, audits, PDF, Loom).
  window.autocrankManuscript = {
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
      if (typeof window.autocrankSoftRefreshManuscript === "function") {
        window.autocrankSoftRefreshManuscript();
      }
    }
  };

  // Soft-refresh hook invoked by nav.js: never fall through to location.reload() while editing!
  window.autocrankSoftRefreshManuscript = function () {
    if (!document.getElementById("ms-shell") || !msCfg.slug || msCfg.staticExport) return false;
    var isEditing = function () { return !!(window.AUTOCRANK_DIRTY || ui.rawEditing || shell.querySelector(".is-editing")); };
    if (isEditing()) {
      var syncBanner = document.getElementById("sync-banner");
      if (syncBanner) syncBanner.classList.add("visible");
      return true;
    }
    fetch("/manuscript/" + encodeURIComponent(msCfg.slug) + "/partial", {
      headers: { "Accept": "application/json" },
      cache: "no-store"
    })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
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
