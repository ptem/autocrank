// Global Card Studio Modal controller: read, diff, check/referee/fidelity SSE,
// sign-off, properties, draggable sash, host sync, and editor bridge.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  var SASH_STORAGE_KEY = "autocrank_cm_right_w";
  var DEFAULT_RIGHT_W = 420;

  var fetchSeq = 0;
  var currentCard = null;
  var currentItem = null;
  var currentState = null;
  var navStack = [];
  var activeTab = "audit";
  var expandedRight = false;
  var diffLoadedFor = null;
  var modalMutated = false;
  var activeES = null;
  var toastTimer = null;
  var sashDrag = null;
  var rightW = DEFAULT_RIGHT_W;

  try {
    var savedW = parseInt(localStorage.getItem(SASH_STORAGE_KEY) || "", 10);
    if (savedW >= 280 && savedW <= 1000) rightW = savedW;
  } catch (_) {}

  function domApi() { return window.Autocrank.dom || {}; }
  var escHtml = window.Autocrank.dom.esc;

  function getDialog() { return document.getElementById("card-modal"); }
  function getMount(dlg) { return dlg && dlg.querySelector(".cm-mount"); }

  function showToast(msg, isErr) {
    var dlg = getDialog();
    var el = dlg && dlg.querySelector("#cm-toast");
    if (!el) return;
    el.textContent = String(msg || "");
    el.classList.toggle("is-err", !!isErr);
    el.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { el.classList.remove("show"); }, isErr ? 3200 : 2100);
  }

  function stopLocalJobES() {
    if (activeES) {
      try { activeES.close(); } catch (_) {}
      activeES = null;
    }
  }

  function editorApi() { return window.Autocrank._cmEditor || null; }

  function parseRef(raw) {
    if (!raw) return null;
    var s = String(raw).trim();
    if (!s || s.charAt(0) === "/") return null;
    var idx = s.indexOf("/");
    if (idx <= 0 || idx >= s.length - 1) return null;
    var t = s.slice(0, idx).trim();
    var c = s.slice(idx + 1).trim();
    if (!t || !c || c.indexOf("/") !== -1) return null;
    return { thread: t, card: c };
  }

  function parseExcerptRef(raw) {
    if (!raw) return null;
    var s = String(raw).trim();
    var idx = s.indexOf("#");
    if (idx <= 0 || idx >= s.length - 1) return null;
    var src = s.slice(0, idx).trim();
    var ex = s.slice(idx + 1).trim();
    if (!src || !ex) return null;
    return { source: src, excerpt: ex };
  }

  function detectActiveThread(trigger) {
    if (trigger && trigger.getAttribute && trigger.getAttribute("data-thread")) {
      return trigger.getAttribute("data-thread");
    }
    var labShell = document.getElementById("lab-shell") || document.querySelector("[data-lab-thread]");
    if (labShell && labShell.getAttribute("data-lab-thread")) {
      return labShell.getAttribute("data-lab-thread");
    }
    var m = /^\/t\/([^/]+)/.exec(window.location.pathname || "");
    return m ? decodeURIComponent(m[1]) : "";
  }

  function parseHref(href) {
    if (!href) return null;
    try {
      var u = new URL(href, window.location.origin);
      if (u.origin !== window.location.origin) return null;
      var m = /^\/t\/([^/]+)\/c\/([^/]+)\/?$/.exec(u.pathname);
      if (!m) return null;
      return { thread: decodeURIComponent(m[1]), card: decodeURIComponent(m[2]) };
    } catch (_) {
      return null;
    }
  }

  function renderMathIn(root) {
    if (!root || typeof window.Autocrank.renderMath !== "function") return;
    var macros = null;
    var origins = null;
    var dlg = getDialog();
    var sc = dlg && dlg.querySelector('script[data-cm-macros="1"]');
    if (sc && sc.textContent) {
      try { macros = JSON.parse(sc.textContent); } catch (_) { macros = null; }
    }
    var scOrig = dlg && dlg.querySelector('script[data-cm-origins="1"]');
    if (scOrig && scOrig.textContent) {
      try { origins = JSON.parse(scOrig.textContent); } catch (_) { origins = null; }
    }
    var mount = dlg && dlg.querySelector(".cm-mount");
    if (mount) {
      mount._acExtraMacros = macros;
      mount._acExtraOrigins = origins;
    }
    window.Autocrank.renderMath(root, macros, origins);
    if (typeof window.Autocrank.syncNotationToggles === "function") {
      window.Autocrank.syncNotationToggles();
    }
  }

  function readEmbeddedState(dlg) {
    var sc = dlg && dlg.querySelector('script[data-cm-state="1"]');
    if (!sc || !sc.textContent) return null;
    try { return JSON.parse(sc.textContent); } catch (_) { return null; }
  }

  function syncBackBtn(dlg) {
    var back = dlg && dlg.querySelector('[data-cm-back="1"]');
    if (back) back.hidden = navStack.length === 0;
  }

  function syncHostContext(dlg) {
    var isOnBoard = !!document.querySelector(".cb-shell");
    var sb = dlg && dlg.querySelector('[data-cm-show-board="1"]');
    if (sb) sb.hidden = isOnBoard;
  }

  function applySashWidth(dlg) {
    var grid = dlg && dlg.querySelector("#cm-grid");
    if (!grid) return;
    var isCodeTab = activeTab === "lean" || activeTab === "diff";
    grid.classList.toggle("is-expanded-right", expandedRight);
    grid.classList.toggle("is-code-tab", isCodeTab);
    if (!expandedRight) {
      var effW = isCodeTab ? Math.max(rightW, 560) : rightW;
      grid.style.setProperty("--cm-right-w", effW + "px");
    }
  }

  function setActiveTab(dlg, name) {
    if (!dlg) return;
    var tabs = dlg.querySelectorAll("[data-cm-tab]");
    var hasTab = false;
    tabs.forEach(function (b) {
      if (b.getAttribute("data-cm-tab") === name && !b.hidden) hasTab = true;
    });
    if (!hasTab) name = "audit";
    activeTab = name;
    tabs.forEach(function (b) {
      var on = b.getAttribute("data-cm-tab") === name;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    dlg.querySelectorAll("[data-cm-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-cm-panel") !== name;
    });
    var expBtn = dlg.querySelector('[data-cm-act="toggle-expand"]');
    if (expBtn) {
      var expandable = name === "preview" || name === "diff" || name === "referee" || name === "lean";
      expBtn.hidden = !expandable;
      if (!expandable) expandedRight = false;
      expBtn.textContent = expandedRight ? "Split" : "Expand";
    }
    applySashWidth(dlg);
    if (name === "diff") {
      var ed = editorApi();
      if (!(ed && ed.isShowingConflictDiff && ed.isShowingConflictDiff())) {
        loadDiffIfNeeded(dlg);
      }
    }
    if (name === "referee") {
      var rp = dlg.querySelector('[data-cm-panel="referee"]');
      if (rp) renderMathIn(rp);
    }
  }

  function loadDiffIfNeeded(dlg) {
    if (!currentCard) return;
    var key = currentCard.thread + "/" + currentCard.card;
    if (diffLoadedFor === key) return;
    var body = dlg && dlg.querySelector("#cm-diff-body");
    if (!body) return;
    body.innerHTML = '<div class="small muted">Loading diff...</div>';
    var url = "/t/" + encodeURIComponent(currentCard.thread) + "/c/" + encodeURIComponent(currentCard.card) + "/diff";
    fetch(url, { cache: "no-store", headers: { "X-Requested-With": "autocrank-card-modal" } })
      .then(function (r) { return r.text().then(function (t) { return { ok: r.ok, html: t }; }); })
      .then(function (res) {
        if (!currentCard || currentCard.thread + "/" + currentCard.card !== key) return;
        if (res.ok) {
          diffLoadedFor = key;
          body.innerHTML = res.html;
        } else {
          body.innerHTML = '<div class="small t-err">Could not load diff.</div>';
        }
      })
      .catch(function () {
        if (body) body.innerHTML = '<div class="small t-err">Network error loading diff.</div>';
      });
  }

  function syncFidelityControls(dlg) {
    var modeSel = dlg && dlg.querySelector("#cm-fid-mode");
    if (!modeSel) return;
    var refInp = dlg.querySelector("#cm-fid-ref");
    var runBtn = dlg.querySelector("#cm-fid-run");
    var copyBtn = dlg.querySelector("#cm-fid-copy");
    var val = modeSel.value;
    var hasAuto = modeSel.getAttribute("data-has-auto") === "1";
    var isGit = val === "git";
    if (refInp) refInp.hidden = !isGit;
    var ok = val === "excerpt" || (val === "auto" && hasAuto) || (isGit && refInp && refInp.value.trim().length > 0);
    var ed = editorApi();
    var editDis = !!(ed && ed.isFullEdit && ed.isFullEdit());
    if (runBtn) runBtn.disabled = !ok || editDis;
    if (copyBtn) copyBtn.disabled = !ok;
  }

  function startInlineJobStream(dlg, streamUrl, cancelUrl) {
    stopLocalJobES();
    var tray = dlg && dlg.querySelector("#cm-job-tray");
    var pre = dlg && dlg.querySelector("#cm-job-log");
    var st = dlg && dlg.querySelector("#cm-job-status");
    var cancelBtn = dlg && dlg.querySelector("#cm-job-cancel");
    if (!tray || !pre || typeof window.Autocrank.initJobLiveStream !== "function") return;
    tray.hidden = false;
    pre.textContent = "";
    if (st) st.textContent = "Running...";
    if (cancelBtn) {
      cancelBtn.hidden = !cancelUrl;
      cancelBtn.disabled = false;
      cancelBtn.textContent = "Cancel";
      if (cancelUrl) cancelBtn.setAttribute("data-job-cancel-url", cancelUrl);
      else cancelBtn.removeAttribute("data-job-cancel-url");
    }
    activeES = window.Autocrank.initJobLiveStream(pre, {
      localOnly: true,
      streamUrl: streamUrl,
      statusEl: st,
      cancelEl: cancelBtn,
      autoRefresh: false,
      clearPlaceholder: false,
      onDone: function (_line, cancelled) {
        activeES = null;
        markMutated();
        var ed = editorApi();
        if (ed && ed.isDirty && ed.isDirty()) {
          showToast((cancelled ? "Job cancelled" : "Job finished") + " \u00B7 save or cancel draft to refresh");
          return;
        }
        showToast(cancelled ? "Job cancelled" : "Job finished");
        refreshCurrentCard({ preserveTab: true });
      },
      onError: function () {
        activeES = null;
        showToast("Job stream ended with error", true);
      }
    });
  }

  function attachExistingActiveJob(dlg) {
    var pre = dlg && dlg.querySelector("#cm-job-log");
    if (!pre) return;
    var url = pre.getAttribute("data-job-stream-url");
    if (!url) return;
    var cancelBtn = dlg.querySelector("#cm-job-cancel");
    var cancelUrl = cancelBtn && !cancelBtn.hidden ? cancelBtn.getAttribute("data-job-cancel-url") : null;
    startInlineJobStream(dlg, url, cancelUrl);
  }

  function markMutated(overrideThread, overrideCard) {
    modalMutated = true;
    diffLoadedFor = null;
    window.Autocrank.dom.ackVersion();
    var t = overrideThread || (currentCard && currentCard.thread);
    var c = overrideCard || (currentCard && currentCard.card);
    if (t && c) {
      document.dispatchEvent(new CustomEvent("autocrank:card-mutated", {
        detail: { thread: t, card: c }
      }));
    }
  }

  function flushHostRefreshAfterClose() {
    if (!modalMutated) return;
    modalMutated = false;
    window.Autocrank.pendingReload = false;
    if (typeof window.Autocrank.softRefreshLibrary === "function" && window.Autocrank.softRefreshLibrary()) return;
    if (typeof window.Autocrank.softRefreshManuscript === "function" && window.Autocrank.softRefreshManuscript()) return;
    if (typeof window.Autocrank.softRefreshLab === "function" && window.Autocrank.softRefreshLab()) return;
    if (typeof window.Autocrank.reloadPreservingScroll === "function") {
      window.Autocrank.reloadPreservingScroll();
    } else if (typeof window.reloadPreservingScroll === "function") {
      window.reloadPreservingScroll();
    } else {
      window.location.reload();
    }
  }

  function renderUnlockBannerHtml(st) {
    var deps = (st && st.staleDependents) || 0;
    var slots = (st && st.manuscriptSlots) || 0;
    var extra = slots > 0 ? (" and <strong>" + slots + " manuscript slot(s)</strong>") : "";
    return '<div class="cm-unlock-confirm">'
      + '<span>Unlocking takes effect immediately and allows edits affecting <strong>' + deps + ' downstream card(s)</strong>' + extra + '.</span>'
      + '<div class="cm-foot-acts">'
      + '<button type="button" class="btn xs ghost" data-cm-act="cancel-unlock">Cancel</button>'
      + '<button type="button" class="btn xs warn" data-cm-act="confirm-unlock">Confirm unlock</button>'
      + '</div></div>';
  }

  function postCardForm(pathSuffix, params, opts) {
    if (!currentCard) return Promise.resolve({ ok: false, error: "No card open" });
    var url = "/t/" + encodeURIComponent(currentCard.thread) + "/c/" + encodeURIComponent(currentCard.card) + pathSuffix;
    var body = Object.assign({ csrf: domApi().csrf ? domApi().csrf() : (window.Autocrank.csrf || "") }, params || {});
    var headers = Object.assign({ "Accept": "application/json" }, (opts && opts.headers) || {});
    return domApi().postForm(url, body, { headers: headers });
  }

  function handleReadAction(dlg, el, act) {
    if (act === "close") {
      attemptCloseModal(dlg);
      return true;
    }
    if (act === "toggle-expand") {
      expandedRight = !expandedRight;
      el.textContent = expandedRight ? "Split" : "Expand";
      applySashWidth(dlg);
      return true;
    }
    if (act === "open-unlock-prompt") {
      var slot = dlg.querySelector('[data-cm-unlock-slot="1"]');
      if (slot && currentState) {
        slot.innerHTML = renderUnlockBannerHtml(currentState);
        slot.hidden = false;
      }
      return true;
    }
    if (act === "cancel-unlock") {
      var slot2 = dlg.querySelector('[data-cm-unlock-slot="1"]');
      if (slot2) { slot2.innerHTML = ""; slot2.hidden = true; }
      return true;
    }
    if (act === "confirm-unlock" || act === "lock-stmt") {
      var op = act === "confirm-unlock" ? "unlock" : "lock";
      el.disabled = true;
      postCardForm("/lock-statement", { op: op }).then(function (res) {
        if (res.ok && (!res.data || res.data.ok !== false)) {
          markMutated();
          showToast(op === "unlock" ? "Statement unlocked" : "Statement locked");
          var ed = editorApi();
          if (ed && ed.onStatementLockChanged && ed.isFullEdit && ed.isFullEdit()) {
            ed.onStatementLockChanged(op === "lock");
          } else {
            refreshCurrentCard({ preserveTab: true });
          }
        } else {
          el.disabled = false;
          showToast((res.data && res.data.error) || res.error || "Lock update failed", true);
        }
      }).catch(function () {
        el.disabled = false;
        showToast("Network error updating lock", true);
      });
      return true;
    }
    if (act === "run-referee") {
      var drvEl = dlg.querySelector("#cm-ref-driver");
      var drv = drvEl ? drvEl.value : "";
      el.disabled = true;
      el.textContent = "Starting...";
      postCardForm("/run-referee", { driver: drv, model: "", effort: "" }, { headers: { "X-Autocrank-Async": "1" } })
        .then(function (res) {
          if (res.ok && res.data && res.data.job_id) {
            var jid = encodeURIComponent(res.data.job_id);
            startInlineJobStream(dlg, "/api/jobs/" + jid + "/stream", "/api/jobs/" + jid + "/cancel");
            showToast(res.data.already_running ? "Attached to running referee" : "Blind referee started");
          } else {
            el.disabled = false;
            el.textContent = "Run referee";
            showToast((res.data && res.data.error) || res.error || "Could not start referee", true);
          }
        }).catch(function () {
          el.disabled = false;
          el.textContent = "Run referee";
          showToast("Network error starting referee", true);
        });
      return true;
    }
    if (act === "run-fidelity") {
      var modeEl = dlg.querySelector("#cm-fid-mode");
      var refEl = dlg.querySelector("#cm-fid-ref");
      var drvEl2 = dlg.querySelector("#cm-fid-driver");
      el.disabled = true;
      postCardForm("/run-fidelity", {
        mode: modeEl ? modeEl.value : "auto",
        against: refEl ? refEl.value.trim() : "",
        driver: drvEl2 ? drvEl2.value : "",
        model: "",
        effort: ""
      }, { headers: { "X-Autocrank-Async": "1" } }).then(function (res) {
        if (res.ok && res.data && res.data.job_id) {
          var jid = encodeURIComponent(res.data.job_id);
          startInlineJobStream(dlg, "/api/jobs/" + jid + "/stream", "/api/jobs/" + jid + "/cancel");
          showToast("Statement fidelity check started");
        } else {
          el.disabled = false;
          showToast((res.data && res.data.error) || res.error || "Could not start fidelity check", true);
        }
      }).catch(function () {
        el.disabled = false;
        showToast("Network error starting fidelity check", true);
      });
      return true;
    }
    if (act === "signoff") {
      var noteEl = dlg.querySelector("#cm-signoff-note");
      var waiveEl = dlg.querySelector("#cm-waive-gap");
      el.disabled = true;
      var payload = { note: noteEl ? noteEl.value : "" };
      if (waiveEl && waiveEl.checked) payload.waive_gap = "1";
      postCardForm("/verify", payload).then(function (res) {
        if (res.ok && (!res.data || res.data.ok !== false)) {
          markMutated();
          showToast((res.data && res.data.message) || "Human sign-off recorded");
          refreshCurrentCard({ preserveTab: true });
        } else {
          el.disabled = false;
          showToast((res.data && res.data.error) || res.error || "Sign-off failed", true);
        }
      }).catch(function () {
        el.disabled = false;
        showToast("Network error recording sign-off", true);
      });
      return true;
    }
    if (act === "manual-verdict") {
      var vEl = dlg.querySelector("#cm-man-verdict");
      var rEl = dlg.querySelector("#cm-man-reviewer");
      var nEl = dlg.querySelector("#cm-man-notes");
      el.disabled = true;
      postCardForm("/referee", {
        verdict: vEl ? vEl.value : "PASS",
        reviewer: rEl ? rEl.value : "",
        notes: nEl ? nEl.value : ""
      }).then(function (res) {
        if (res.ok && (!res.data || res.data.ok !== false)) {
          markMutated();
          showToast("Referee verdict recorded");
          refreshCurrentCard({ preserveTab: true });
        } else {
          el.disabled = false;
          showToast((res.data && res.data.error) || res.error || "Could not record verdict", true);
        }
      }).catch(function () {
        el.disabled = false;
        showToast("Network error recording verdict", true);
      });
      return true;
    }
    return false;
  }

  function handleRunCheck(dlg, checkId, btn) {
    if (!checkId) return;
    if (btn) btn.disabled = true;
    setActiveTab(dlg, "audit");
    postCardForm("/run-check", { check_id: checkId }, { headers: { "X-Autocrank-Async": "1" } })
      .then(function (res) {
        if (res.ok && res.data && res.data.job_id) {
          var jid = encodeURIComponent(res.data.job_id);
          startInlineJobStream(dlg, "/api/jobs/" + jid + "/stream", null);
          showToast("Running check " + checkId);
        } else {
          if (btn) btn.disabled = false;
          showToast((res.data && res.data.error) || res.error || "Check failed to start", true);
        }
      }).catch(function () {
        if (btn) btn.disabled = false;
        showToast("Network error starting check", true);
      });
  }

  function handleCompilePdf(dlg, btn) {
    var url = btn.getAttribute("data-cm-compile-pdf");
    var src = btn.getAttribute("data-cm-pdf-source");
    if (!url || !src) return;
    var msg = btn.parentElement && btn.parentElement.querySelector(".cm-pdf-msg");
    btn.disabled = true;
    if (msg) msg.textContent = "Compiling...";
    domApi().postForm(url, { source: src })
      .then(function (res) {
        btn.disabled = false;
        if (msg) msg.innerHTML = res.text || (res.ok ? "Compiled" : "Compile failed");
        var hxTrig = (res.headers && res.headers.get && res.headers.get("HX-Trigger")) || "";
        var compiled = !!(res.ok && hxTrig.indexOf("pdf-compiled") !== -1);
        if (compiled) {
          markMutated();
          refreshCurrentCard({ preserveTab: true });
        }
      }).catch(function () {
        btn.disabled = false;
        if (msg) msg.textContent = "Network error compiling PDF";
        showToast("Network error compiling PDF", true);
      });
  }

  function handlePropertyChange(sel) {
    var prop = sel.getAttribute("data-cm-prop");
    if (!prop || !currentState) return;
    var val = sel.value;
    var path = prop === "kind" ? "/kind" : prop === "lifecycle" ? "/lifecycle" : "/priority";
    var params = {};
    params[prop] = val;
    if (prop === "kind" && currentState.kind === "claim" && val !== "claim") {
      if (!window.confirm("Downgrade this Claim to " + val + "?")) {
        sel.value = currentState.kind;
        return;
      }
      params.force = "1";
    }
    sel.disabled = true;
    postCardForm(path, params).then(function (res) {
      if (res.ok && (!res.data || res.data.ok !== false)) {
        markMutated();
        showToast((res.data && res.data.message) || ("Updated " + prop));
        refreshCurrentCard({ preserveTab: true });
      } else {
        sel.disabled = false;
        showToast((res.data && res.data.error) || res.error || ("Failed to update " + prop), true);
        refreshCurrentCard({ preserveTab: true });
      }
    }).catch(function () {
      sel.disabled = false;
      showToast("Network error updating " + prop, true);
      refreshCurrentCard({ preserveTab: true });
    });
  }

  function attemptCloseModal(dlg) {
    var ed = editorApi();
    if (ed && ed.handleEscapeStep && ed.handleEscapeStep(dlg)) return;
    if (dlg && dlg.open) dlg.close();
  }

  function bindDialog(dlg) {
    if (!dlg || dlg.dataset.cmBound === "1") return;
    dlg.dataset.cmBound = "1";

    function handleDialogEscape() {
      if (typeof window.Autocrank.dismissSymPop === "function" && window.Autocrank.dismissSymPop()) {
        return;
      }
      var unlockSlot = dlg.querySelector('[data-cm-unlock-slot="1"]');
      var ed = editorApi();
      if (ed && ed.handleEscapeBeforeUnlock && ed.handleEscapeBeforeUnlock(dlg)) return;
      if (unlockSlot && !unlockSlot.hidden) {
        unlockSlot.innerHTML = "";
        unlockSlot.hidden = true;
        return;
      }
      if (ed && ed.handleEscapeAfterUnlock && ed.handleEscapeAfterUnlock(dlg)) return;
      if (dlg.open) dlg.close();
    }

    // Intercept Escape on document (plus closedby="none") so Chromium CloseWatcher never forces
    // an uncancelable close on repeated Escapes when the user clicks Cancel, and Escape still
    // works if focus falls back to document.body after a re-render.
    document.addEventListener("keydown", function (ev) {
      if (!dlg.open || ev.key !== "Escape" || ev.defaultPrevented || ev.isComposing) return;
      var targetDlg = ev.target && ev.target.closest && ev.target.closest("dialog[open]");
      if (targetDlg && targetDlg !== dlg) return;
      if (!targetDlg) {
        var openDlgs = document.querySelectorAll("dialog[open]");
        if (openDlgs.length > 1 && openDlgs[openDlgs.length - 1] !== dlg) return;
      }
      ev.preventDefault();
      ev.stopPropagation();
      handleDialogEscape();
    });

    // Fallback cancel guard for browsers without closedby="none".
    dlg.addEventListener("cancel", function (ev) {
      ev.preventDefault();
      handleDialogEscape();
    });
    dlg.addEventListener("close", function () {
      if (typeof window.Autocrank.dismissSymPop === "function") window.Autocrank.dismissSymPop();
    });

    domApi().bindDialog(dlg, {
      onBackdropClose: function () { attemptCloseModal(dlg); }
    });

    domApi().bindDragHandle(dlg, {
      selector: "#cm-sash",
      draggingClass: "is-dragging",
      canStart: function (_ev, sash) { return !sash.classList.contains("is-static"); },
      onStart: function () {
        var ed = editorApi();
        if (ed && ed.closePicker) ed.closePicker(false);
        var grid = dlg.querySelector("#cm-grid");
        sashDrag = grid ? { gridRect: grid.getBoundingClientRect() } : null;
      },
      onMove: function (ev) {
        if (!sashDrag) return;
        var r = sashDrag.gridRect;
        var minRight = 280;
        var maxRight = Math.max(minRight, Math.round(r.width - 321));
        rightW = Math.round(Math.min(maxRight, Math.max(minRight, r.right - ev.clientX)));
        var grid = dlg.querySelector("#cm-grid");
        if (grid) grid.style.setProperty("--cm-right-w", rightW + "px");
      },
      onEnd: function () {
        if (!sashDrag) return;
        sashDrag = null;
        try { localStorage.setItem(SASH_STORAGE_KEY, String(rightW)); } catch (_) {}
        var ed = editorApi();
        if (ed && ed.autoGrowAll) ed.autoGrowAll();
      },
      canReset: function (_ev, sash) { return !sash.classList.contains("is-static"); },
      onReset: function () {
        rightW = DEFAULT_RIGHT_W;
        try { localStorage.setItem(SASH_STORAGE_KEY, String(rightW)); } catch (_) {}
        applySashWidth(dlg);
        var ed = editorApi();
        if (ed && ed.autoGrowAll) ed.autoGrowAll();
        showToast("Reset panel width to " + DEFAULT_RIGHT_W + "px");
      }
    });

    dlg.addEventListener("click", function (ev) {
      var el = ev.target && ev.target.closest && ev.target.closest("button, a");
      if (!el || el.disabled) return;

      if (el.hasAttribute("data-cm-close")) {
        ev.preventDefault();
        attemptCloseModal(dlg);
        return;
      }
      if (el.hasAttribute("data-cm-back")) {
        ev.preventDefault();
        goBack(dlg);
        return;
      }
      if (el.hasAttribute("data-cm-tab")) {
        ev.preventDefault();
        setActiveTab(dlg, el.getAttribute("data-cm-tab"));
        return;
      }
      if (el.hasAttribute("data-cm-more")) {
        ev.preventDefault();
        var gid = el.getAttribute("data-cm-more");
        dlg.querySelectorAll('[data-cm-extra="' + gid + '"]').forEach(function (x) { x.hidden = false; });
        el.remove();
        return;
      }
      if (el.hasAttribute("data-cm-copy-text")) {
        ev.preventDefault();
        var txt = el.getAttribute("data-cm-copy-text");
        if (domApi().copyText) {
          domApi().copyText(txt).then(function () { showToast("Copied " + txt); }).catch(function () {});
        }
        return;
      }
      if (el.hasAttribute("data-cm-run-check")) {
        ev.preventDefault();
        handleRunCheck(dlg, el.getAttribute("data-cm-run-check"), el);
        return;
      }
      if (el.hasAttribute("data-cm-compile-pdf")) {
        ev.preventDefault();
        handleCompilePdf(dlg, el);
        return;
      }

      var ed = editorApi();
      if (ed && ed.handleClick && ed.handleClick(dlg, el, ev)) return;

      var act = el.getAttribute("data-cm-act");
      if (act && handleReadAction(dlg, el, act)) {
        ev.preventDefault();
        return;
      }

      var cbJump = el.getAttribute("data-cb-jump");
      if (cbJump && !ev.metaKey && !ev.ctrlKey && !ev.shiftKey && !ev.altKey && ev.button === 0) {
        if (cbJump.indexOf("card:") === 0) {
          var cref = parseRef(cbJump.slice(5));
          if (cref) {
            ev.preventDefault();
            openCardModal(cref.thread, cref.card, { pushHistory: true });
            return;
          }
        } else if (cbJump.indexOf("excerpt:") === 0) {
          var eref = parseExcerptRef(cbJump.slice(8));
          if (eref) {
            ev.preventDefault();
            var th = (currentItem && currentItem.thread) || detectActiveThread(el);
            openExcerptModal(eref.source, eref.excerpt, th, { pushHistory: true });
            return;
          }
        }
      }

      var wiki = el.matches("a.wikilink-card") ? el : null;
      if (wiki && wiki.closest(".cm-doc-col") && !ev.metaKey && !ev.ctrlKey && !ev.shiftKey && !ev.altKey && ev.button === 0) {
        var ref = parseHref(wiki.getAttribute("href"));
        if (ref) {
          ev.preventDefault();
          openCardModal(ref.thread, ref.card, { pushHistory: true });
        }
      }
    });

    dlg.addEventListener("change", function (ev) {
      var t = ev.target;
      if (!t) return;
      if (t.id === "cm-fid-mode") { syncFidelityControls(dlg); return; }
      if (t.hasAttribute("data-cm-prop")) { handlePropertyChange(t); return; }
    });

    dlg.addEventListener("input", function (ev) {
      if (ev.target && ev.target.id === "cm-fid-ref") syncFidelityControls(dlg);
    });

    dlg.addEventListener("keydown", function (ev) {
      if (ev.altKey && ev.key === "ArrowLeft" && navStack.length > 0) {
        ev.preventDefault();
        goBack(dlg);
      }
    });

    dlg.addEventListener("close", function () {
      fetchSeq += 1;
      stopLocalJobES();
      var ed = editorApi();
      if (ed && ed.reset) ed.reset();
      currentCard = null;
      currentItem = null;
      currentState = null;
      navStack = [];
      activeTab = "audit";
      expandedRight = false;
      diffLoadedFor = null;
      dlg.classList.remove("is-loading");
      var mount = getMount(dlg);
      if (mount) mount.innerHTML = "";
      flushHostRefreshAfterClose();
    });
  }

  function goBack(dlg) {
    if (!navStack.length) return;
    var ed = editorApi();
    if (ed && ed.confirmDiscardIfDirty && !ed.confirmDiscardIfDirty()) return;
    var prev = navStack.pop();
    if (prev && prev.kind === "excerpt") {
      openExcerptModal(prev.source, prev.excerpt, prev.thread || "", { pushHistory: false });
    } else if (prev) {
      openCardModal(prev.thread, prev.card, { pushHistory: false });
    }
  }

  function renderErrorInModal(dlg, thread, card, statusText) {
    stopLocalJobES();
    var ed = editorApi();
    if (ed && ed.reset) ed.reset();
    currentState = null;
    var mount = getMount(dlg);
    if (!mount) return;
    mount.innerHTML =
      '<div class="cm-shell">'
      + '<div class="cm-head">'
      + '<div class="cm-head-main"><h2 class="cm-title" id="card-modal-title">' + escHtml(thread + "/" + card) + "</h2></div>"
      + '<div class="cm-head-acts">'
      + '<button type="button" class="btn ctrl-sm ghost cm-close-btn" data-cm-close="1" aria-label="Close">&times;</button>'
      + "</div></div>"
      + '<div class="cm-loading t-err">' + escHtml(statusText || "Could not load card.") + "</div>"
      + "</div>";
  }

  function mountHtmlFragment(dlg, html, opts) {
    var mount = getMount(dlg);
    if (!mount) return;
    var prevScroll = null;
    if (opts && opts.preserveScroll) {
      var docC = dlg.querySelector("[data-cm-doc-col]");
      var rC = dlg.querySelector(".cm-right-scroll");
      prevScroll = { doc: docC ? docC.scrollTop : 0, right: rC ? rC.scrollTop : 0 };
    }
    stopLocalJobES();
    var ed = editorApi();
    if (ed && ed.reset) ed.reset();
    mount.innerHTML = html;
    currentState = readEmbeddedState(dlg);
    syncBackBtn(dlg);
    syncHostContext(dlg);
    applySashWidth(dlg);
    syncFidelityControls(dlg);
    renderMathIn(mount);
    attachExistingActiveJob(dlg);

    var targetTab = (opts && opts.preserveTab) ? activeTab : "audit";
    setActiveTab(dlg, targetTab);

    if (prevScroll) {
      var docC2 = dlg.querySelector("[data-cm-doc-col]");
      var rC2 = dlg.querySelector(".cm-right-scroll");
      if (docC2) docC2.scrollTop = prevScroll.doc;
      if (rC2) rC2.scrollTop = prevScroll.right;
    }
    if (opts && opts.openEdit && ed && ed.startEdit) {
      ed.startEdit(dlg, typeof opts.openEdit === "string" ? opts.openEdit : "sections");
    }
  }

  function refreshCurrentCard(opts) {
    if (!currentCard) return Promise.resolve();
    return openCardModal(currentCard.thread, currentCard.card, Object.assign({ pushHistory: false, isRefresh: true }, opts || {}));
  }

  function openCardModal(thread, card, pushOrOpts) {
    var dlg = getDialog();
    var mount = getMount(dlg);
    if (!dlg || !mount || !thread || !card) return Promise.resolve(false);
    var opts = typeof pushOrOpts === "boolean" ? { pushHistory: pushOrOpts } : (pushOrOpts || {});
    if (!opts.isRefresh) {
      var ed = editorApi();
      if (ed && ed.confirmDiscardIfDirty && !ed.confirmDiscardIfDirty()) return Promise.resolve(false);
    }
    bindDialog(dlg);

    if (opts.pushHistory && currentItem) {
      var sameCard = currentItem.kind === "card" && currentItem.thread === thread && currentItem.card === card;
      if (!sameCard) {
        navStack.push(currentItem);
        if (navStack.length > 24) navStack.shift();
      }
    } else if (!opts.pushHistory && !opts.isRefresh && !dlg.open) {
      navStack = [];
    }

    var seq = ++fetchSeq;
    currentCard = { thread: thread, card: card };
    currentItem = { kind: "card", thread: thread, card: card };
    if (opts.hostNeedsRefresh) modalMutated = true;
    if (!opts.isRefresh) {
      diffLoadedFor = null;
      expandedRight = false;
    }

    if (!dlg.open) {
      mount.innerHTML = '<div class="cm-shell"><div class="cm-loading">Loading ' + escHtml(thread + "/" + card) + "...</div></div>";
      dlg.showModal();
    } else {
      dlg.classList.add("is-loading");
    }

    var url = "/t/" + encodeURIComponent(thread) + "/c/" + encodeURIComponent(card) + "/modal";
    return fetch(url, { cache: "no-store", headers: { "X-Requested-With": "autocrank-card-modal" } })
      .then(function (r) {
        return r.text().then(function (text) { return { ok: r.ok, status: r.status, html: text }; });
      })
      .then(function (res) {
        if (seq !== fetchSeq || !dlg.open) return false;
        dlg.classList.remove("is-loading");
        if (!res.ok) {
          renderErrorInModal(dlg, thread, card, "Failed to load card (HTTP " + res.status + ").");
          return false;
        }
        mountHtmlFragment(dlg, res.html, opts);
        return true;
      })
      .catch(function () {
        if (seq !== fetchSeq || !dlg.open) return false;
        dlg.classList.remove("is-loading");
        renderErrorInModal(dlg, thread, card, "Network error loading card.");
        return false;
      });
  }

  function openExcerptModal(source, excerpt, thread, opts) {
    var dlg = getDialog();
    var mount = getMount(dlg);
    if (!dlg || !mount || !source || !excerpt) return Promise.resolve(false);
    var o = opts || {};
    var ed = editorApi();
    if (ed && ed.confirmDiscardIfDirty && !ed.confirmDiscardIfDirty()) return Promise.resolve(false);
    bindDialog(dlg);

    var th = thread || detectActiveThread(null);
    if (o.pushHistory && currentItem) {
      var sameEx = currentItem.kind === "excerpt" && currentItem.source === source && currentItem.excerpt === excerpt;
      if (!sameEx) {
        navStack.push(currentItem);
        if (navStack.length > 24) navStack.shift();
      }
    } else if (!o.pushHistory && !dlg.open) {
      navStack = [];
    }

    var seq = ++fetchSeq;
    stopLocalJobES();
    if (ed && ed.reset) ed.reset();
    currentCard = null;
    currentState = null;
    currentItem = { kind: "excerpt", source: source, excerpt: excerpt, thread: th };
    diffLoadedFor = null;
    expandedRight = false;

    if (!dlg.open) {
      mount.innerHTML = '<div class="cm-shell"><div class="cm-loading">Loading ' + escHtml(source + "#" + excerpt) + "...</div></div>";
      dlg.showModal();
    } else {
      dlg.classList.add("is-loading");
    }

    var q = th ? ("?t=" + encodeURIComponent(th)) : "";
    var url = "/library/" + encodeURIComponent(source) + "/e/" + encodeURIComponent(excerpt) + "/preview-drawer" + q;
    var libHref = "/library/" + encodeURIComponent(source) + "/e/" + encodeURIComponent(excerpt) + q;
    return fetch(url, { cache: "no-store", headers: { "X-Requested-With": "autocrank-card-modal" } })
      .then(function (r) {
        return r.text().then(function (text) { return { ok: r.ok, status: r.status, html: text }; });
      })
      .then(function (res) {
        if (seq !== fetchSeq || !dlg.open) return false;
        dlg.classList.remove("is-loading");
        if (!res.ok) {
          renderErrorInModal(dlg, source, excerpt, "Failed to load source excerpt (HTTP " + res.status + ").");
          return false;
        }
        var tmp = document.createElement("div");
        tmp.innerHTML = res.html;
        var rootEl = tmp.firstElementChild;
        var exTitle = (rootEl && rootEl.getAttribute("data-excerpt-title")) || (source + "#" + excerpt);
        // Hide the drawer's inner close/header title if redundant, while preserving all content cleanly.
        var drawerHead = tmp.querySelector(".cb-dr-head");
        if (drawerHead) drawerHead.remove();
        mount.innerHTML =
          '<div class="cm-shell cm-excerpt-shell">'
          + '<div class="cm-head">'
          + '<div class="cm-head-main">'
          + '<button type="button" class="btn ctrl-sm ghost" data-cm-back="1" aria-label="Back"' + (navStack.length ? "" : " hidden") + '>&larr; Back</button>'
          + '<span class="kind-tag kind-source">SRC</span>'
          + '<h2 class="cm-title" id="card-modal-title">' + escHtml(exTitle) + "</h2>"
          + '<span class="cm-sub mono subtle">' + escHtml(source + "#" + excerpt) + "</span>"
          + "</div>"
          + '<div class="cm-head-acts">'
          + '<a class="btn ctrl-sm ghost" href="' + escHtml(libHref) + '">Open in Library</a>'
          + '<button type="button" class="btn ctrl-sm ghost cm-close-btn" data-cm-close="1" aria-label="Close">&times;</button>'
          + "</div></div>"
          + '<div class="cm-excerpt-body"><div class="cm-excerpt-grid">' + tmp.innerHTML + "</div></div>"
          + "</div>";
        syncBackBtn(dlg);
        renderMathIn(mount);
        return true;
      })
      .catch(function () {
        if (seq !== fetchSeq || !dlg.open) return false;
        dlg.classList.remove("is-loading");
        renderErrorInModal(dlg, source, excerpt, "Network error loading source excerpt.");
        return false;
      });
  }

  // Shared bridge for card-modal-editor.js (loaded in LocalEdit only)
  window.Autocrank._cm = {
    getDialog: getDialog,
    getState: function () { return currentState; },
    getCurrentCard: function () { return currentCard; },
    setActiveTab: setActiveTab,
    renderMathIn: renderMathIn,
    showToast: showToast,
    markMutated: markMutated,
    invalidateDiff: function () { diffLoadedFor = null; },
    refreshCurrentCard: refreshCurrentCard,
    handleRunCheck: handleRunCheck,
    renderUnlockBannerHtml: renderUnlockBannerHtml,
    domApi: domApi
  };

  if (!document.documentElement.hasAttribute("data-static-export")) {
    document.addEventListener("click", function (ev) {
      if (ev.defaultPrevented || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
      var target = ev.target;
      if (!target || !target.closest) return;
      var exTrig = target.closest("[data-excerpt-modal]");
      if (exTrig) {
        var eref = parseExcerptRef(exTrig.getAttribute("data-excerpt-modal"));
        var dlgEx = getDialog();
        if (eref && dlgEx) {
          ev.preventDefault();
          var fromInsideEx = !!exTrig.closest("#card-modal");
          var thEx = detectActiveThread(exTrig);
          openExcerptModal(eref.source, eref.excerpt, thEx, { pushHistory: fromInsideEx });
          return;
        }
      }
      var trigger = target.closest("[data-card-modal]");
      if (!trigger) return;
      var ref = parseRef(trigger.getAttribute("data-card-modal")) || parseHref(trigger.getAttribute("href"));
      if (!ref) return;
      var dlg = getDialog();
      if (!dlg) return;
      ev.preventDefault();
      var fromInside = !!trigger.closest("#card-modal");
      openCardModal(ref.thread, ref.card, { pushHistory: fromInside });
    });
  }

  window.Autocrank.openCardModal = function (thread, card, opts) {
    if (typeof thread === "string" && (card == null || typeof card === "object")) {
      var ref = parseRef(thread);
      if (!ref) return Promise.resolve(false);
      return openCardModal(ref.thread, ref.card, card || { pushHistory: false });
    }
    return openCardModal(thread, card, opts || { pushHistory: false });
  };
})();
