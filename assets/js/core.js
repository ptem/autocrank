(function () {
  var cfg = { macros: {}, csrf: "", liveSync: false, swarmPoll: false };
  var cfgEl = document.getElementById("autocrank-shell-config");
  if (cfgEl) {
    try {
      var parsed = JSON.parse(cfgEl.textContent || "{}");
      if (parsed && typeof parsed === "object") {
        cfg.macros = (parsed.macros && typeof parsed.macros === "object") ? parsed.macros : {};
        cfg.csrf = typeof parsed.csrf === "string" ? parsed.csrf : "";
        cfg.liveSync = !!parsed.liveSync;
        cfg.swarmPoll = !!parsed.swarmPoll;
      }
    } catch (_) {}
  }
  window.__autocrankShellConfig = cfg;
  window.AUTOCRANK_MACROS = cfg.macros;
  window.AUTOCRANK_CSRF = cfg.csrf;
})();

window.__autocrankIsLibTreeEditing = function () {
  if (document.querySelector('#lib-tree details.lib-add-ex[open]')) return true;
  var act = document.activeElement;
  if (!act || !act.closest) return false;
  return !!(
    act.closest('#lib-tree, #lib-search-form') &&
    (act.tagName === "INPUT" || act.tagName === "TEXTAREA" || act.tagName === "SELECT")
  );
};

function renderAutocrankMath(root, extraMacros) {
  if (typeof window.renderMathInElement !== "function") return;
  var macros = extraMacros
    ? Object.assign({}, window.AUTOCRANK_MACROS || {}, extraMacros)
    : (window.AUTOCRANK_MACROS || {});
  try {
    window.renderMathInElement(root || document.body, {
      delimiters: [
        { left: "$$", right: "$$", display: true },
        { left: "\\[", right: "\\]", display: true },
        { left: "$", right: "$", display: false },
        { left: "\\(", right: "\\)", display: false }
      ],
      ignoredClasses: ["ws-lean-col", "ws-diff-col", "diff-view", "sync-diff-code"],
      macros: macros,
      throwOnError: false,
      errorColor: "var(--muted)"
    });
  } catch (_) {}
}

window.AUTOCRANK_MANUAL_MODE = false;

function setViewMode(mode, persist) {
  var el = document.getElementById("split-ws");
  if (!el) return;
  if (mode === "lean" && !el.querySelector(".ws-lean-col")) {
    mode = el.hasAttribute("data-readonly") ? "preview" : (window.innerWidth >= 1720 ? "split" : "preview");
  }
  el.setAttribute("data-view-mode", mode);
  document.querySelectorAll("[data-mode-btn]").forEach(function (b) {
    b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
  });
  if (persist !== false) {
    window.AUTOCRANK_MANUAL_MODE = true;
  }
}

function selectLeanFile(idx) {
  var targetIdx = String(idx);
  var sel = document.getElementById("wb-lean-file-sel");
  if (sel && sel.value !== targetIdx) sel.value = targetIdx;
  document.querySelectorAll(".lean-file-panel").forEach(function (p) {
    if (p.getAttribute("data-lean-file-idx") === targetIdx) p.removeAttribute("hidden");
    else p.setAttribute("hidden", "");
  });
}

function jumpToLeanLine(idx, line) {
  selectLeanFile(idx);
  if (!line || line <= 0) return;
  var panel = document.querySelector('.lean-file-panel[data-lean-file-idx="' + String(idx) + '"]');
  if (!panel) return;
  var row = panel.querySelector('.lean-line[data-lean-line="' + String(line) + '"]');
  if (!row) return;
  row.scrollIntoView({ block: "center", behavior: "smooth" });
  row.classList.add("is-flash");
  setTimeout(function () { row.classList.remove("is-flash"); }, 1100);
}

function jumpToLeanTarget() {
  var panel = document.querySelector(".lean-file-panel:not([hidden])");
  if (!panel) return;
  var idx = panel.getAttribute("data-lean-file-idx") || "0";
  var line = parseInt(panel.getAttribute("data-target-line") || "0", 10);
  if (line > 0) jumpToLeanLine(idx, line);
}

function inspectLeanCheck(idx, line) {
  setViewMode("lean", true);
  selectLeanFile(idx);
  if (line && line > 0) {
    requestAnimationFrame(function () { jumpToLeanLine(idx, line); });
  }
}

function applyResponsiveViewMode(force) {
  var ws = document.getElementById("split-ws");
  if (!ws || ws.hasAttribute("data-readonly") || (!force && window.AUTOCRANK_MANUAL_MODE)) return;
  if (ws.hasAttribute("data-keep-editor")) {
    setViewMode(window.innerWidth >= 1100 ? "split" : "edit", false);
    return;
  }
  var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
  if (pref === "preview" || pref === "split") {
    setViewMode(pref, false);
    return;
  }
  setViewMode(window.innerWidth >= 1720 ? "split" : "preview", false);
}

function applyRailState(side, hidden, persist) {
  var isLib = side === "lib";
  var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
  if (!shell) return;
  var attr = side === "right" ? "data-hide-right" : "data-hide-left";
  if (hidden) shell.setAttribute(attr, "1");
  else shell.removeAttribute(attr);
  var sash = shell.querySelector('.sash[data-sash="' + side + '"]');
  if (sash) {
    sash.classList.toggle("is-collapsed", !!hidden);
  }
  if (persist) {
    try { localStorage.setItem("autocrank_hide_" + side, hidden ? "1" : "0"); } catch (_) {}
  }
}

function setRailWidth(side, px, persist) {
  var isLib = side === "lib";
  var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
  if (!shell) return;
  var rail = side === "right"
    ? shell.querySelector(":scope > .right-rail")
    : shell.querySelector(":scope > .left-rail");
  if (!rail) return;
  rail.style.width = px + "px";
  if (persist) {
    try { localStorage.setItem("autocrank_" + side + "_w", String(px)); } catch (_) {}
  }
}

function initDragSashes() {
  var specs = [
    { shellSel: ".shell-3col", side: "left",  defW: 272, minW: 196, maxW: 440, dir: 1 },
    { shellSel: ".shell-3col", side: "right", defW: 336, minW: 220, maxW: 480, dir: -1 },
    { shellSel: ".shell-lib",  side: "lib",   defW: 296, minW: 210, maxW: 440, dir: 1 }
  ];
  specs.forEach(function (sp) {
    var shell = document.querySelector(sp.shellSel);
    if (!shell) return;
    var sash = shell.querySelector('.sash[data-sash="' + sp.side + '"]');
    var rail = sp.side === "right"
      ? shell.querySelector(":scope > .right-rail")
      : shell.querySelector(":scope > .left-rail");
    if (!sash || !rail) return;
    var tip = sash.querySelector(".sash-tip");
    var lastW = sp.defW;
    try {
      var saved = parseInt(localStorage.getItem("autocrank_" + sp.side + "_w") || "", 10);
      if (!isNaN(saved) && saved >= sp.minW && saved <= sp.maxW) {
        lastW = saved;
        setRailWidth(sp.side, saved, false);
      } else if (window.innerWidth <= 1200 && sp.side === "right") {
        lastW = 304;
        setRailWidth(sp.side, 304, false);
      } else {
        setRailWidth(sp.side, sp.defW, false);
      }
    } catch (_) {
      setRailWidth(sp.side, sp.defW, false);
    }
    if (sp.side === "lib") {
      try {
        applyRailState("lib", localStorage.getItem("autocrank_hide_lib") === "1", false);
      } catch (_) {}
    }
    sash.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      ev.preventDefault();
      try { if (sash.setPointerCapture) sash.setPointerCapture(ev.pointerId); } catch (_) {}
      sash.classList.add("is-active");
      shell.classList.add("is-dragging");
      var attr = sp.side === "right" ? "data-hide-right" : "data-hide-left";
      var wasCollapsed = shell.hasAttribute(attr);
      var startX = ev.clientX;
      var startW = wasCollapsed ? 0 : rail.getBoundingClientRect().width;
      var moved = false;
      function onMove(e) {
        var dx = (e.clientX - startX) * sp.dir;
        if (Math.abs(dx) > 3) moved = true;
        var rawW = startW + dx;
        if (rawW < 120) {
          applyRailState(sp.side, true, true);
          if (tip) tip.textContent = "collapsed";
        } else {
          var clamped = Math.max(sp.minW, Math.min(sp.maxW, Math.round(rawW)));
          lastW = clamped;
          applyRailState(sp.side, false, true);
          setRailWidth(sp.side, clamped, true);
          if (tip) tip.textContent = clamped + "px";
        }
      }
      function onUp(e) {
        try { if (sash.releasePointerCapture && e && e.pointerId != null) sash.releasePointerCapture(e.pointerId); } catch (_) {}
        sash.classList.remove("is-active");
        shell.classList.remove("is-dragging");
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        window.removeEventListener("pointercancel", onUp);
        if (!moved && wasCollapsed) {
          applyRailState(sp.side, false, true);
          setRailWidth(sp.side, lastW, true);
        }
      }
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
      window.addEventListener("pointercancel", onUp);
    });
    sash.addEventListener("dblclick", function () {
      lastW = sp.defW;
      applyRailState(sp.side, false, true);
      setRailWidth(sp.side, sp.defW, true);
    });
  });
}

function setRightRailTab(tab, persist) {
  var bar = document.querySelector(".rr-tabs");
  if (!bar) return;
  var target = document.querySelector(".rr-panel[data-rr-panel='" + tab + "']");
  if (!target) return;
  document.querySelectorAll(".rr-tab[data-rr-tab]").forEach(function (b) {
    var active = b.getAttribute("data-rr-tab") === tab;
    b.classList.toggle("active", active);
    b.setAttribute("aria-selected", active ? "true" : "false");
  });
  document.querySelectorAll(".rr-panel[data-rr-panel]").forEach(function (p) {
    p.classList.toggle("active", p.getAttribute("data-rr-panel") === tab);
  });
  if (persist !== false) {
    try { sessionStorage.setItem("autocrank_rr_tab", tab); } catch (_) {}
  }
}

function jumpToRefereeReport() {
  setRightRailTab("audit", true);
  var sec = document.getElementById("rr-referee-section");
  if (sec) sec.scrollIntoView({ behavior: "smooth", block: "start" });
}

function initRightRailTabs() {
  var bar = document.querySelector(".rr-tabs");
  if (!bar) return;
  var defTab = bar.getAttribute("data-default-tab") || "audit";
  var cardKind = bar.getAttribute("data-card-kind") || "claim";
  var chosen = defTab;
  try {
    var saved = sessionStorage.getItem("autocrank_rr_tab");
    if (saved && document.querySelector(".rr-panel[data-rr-panel='" + saved + "']")) {
      if (!(cardKind === "definition" && saved === "audit" && defTab !== "audit")) {
        chosen = saved;
      }
    }
  } catch (_) {}
  setRightRailTab(chosen, false);
}

function toggleRail(side) {
  var isLib = side === "lib";
  var shell = document.querySelector(isLib ? ".shell-lib" : ".shell-3col");
  if (!shell) return;
  if (!shell.querySelector('.sash[data-sash="' + side + '"]')) return;
  var attr = side === "right" ? "data-hide-right" : "data-hide-left";
  var nextHidden = !shell.hasAttribute(attr);
  applyRailState(side, nextHidden, window.innerWidth > 1200 || isLib);
}

function writeClipboardText(text) {
  if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
    return navigator.clipboard.writeText(text).catch(function () {
      return fallbackCopyText(text);
    });
  }
  return fallbackCopyText(text);
}

function fallbackCopyText(text) {
  return new Promise(function (resolve, reject) {
    var ta = document.createElement("textarea");
    ta.value = String(text == null ? "" : text);
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    var ok = false;
    try { ok = document.execCommand("copy"); } catch (_) {}
    document.body.removeChild(ta);
    if (ok) resolve();
    else reject(new Error("copy failed"));
  });
}

function flashButtonLabel(btn, nextLabel, ms) {
  if (!btn) return;
  if (!btn.dataset.origLabel) btn.dataset.origLabel = btn.textContent;
  if (btn._copyTimer) clearTimeout(btn._copyTimer);
  btn.textContent = nextLabel;
  if (ms > 0) {
    btn._copyTimer = setTimeout(function () {
      btn._copyTimer = null;
      if (btn.dataset.origLabel) btn.textContent = btn.dataset.origLabel;
    }, ms);
  }
}

window.autocrankCopyText = function (btn, text, copiedLabel, ms) {
  var doneLabel = copiedLabel || "Copied";
  var delay = typeof ms === "number" ? ms : 1500;
  return writeClipboardText(text).then(function () {
    flashButtonLabel(btn, doneLabel, delay);
  }).catch(function () {
    flashButtonLabel(btn, "Copy failed", delay);
  });
};

function copyAutocrankRef(el, text) {
  window.autocrankCopyText(el, text, "copied", 1100);
}

function copyStatsPayload(btn, id, unwrapJsonString) {
  var el = document.getElementById(id);
  if (!el) return;
  var text = el.textContent || "";
  if (unwrapJsonString) {
    try { text = JSON.parse(text); } catch (_) {}
  }
  window.autocrankCopyText(btn, text, "Copied", 1600);
}

function copyRefereePrompt(btn, url, copiedLabel) {
  if (!btn || typeof fetch !== "function") return;
  var doneLabel = copiedLabel || "Copied blind prompt";
  flashButtonLabel(btn, "Loading...", 0);
  fetch(url, { cache: "no-store" })
    .then(function (r) { if (!r.ok) throw new Error("fetch failed"); return r.text(); })
    .then(function (txt) { return writeClipboardText(txt); })
    .then(function () { flashButtonLabel(btn, doneLabel, 1600); })
    .catch(function () { flashButtonLabel(btn, "Copy failed", 1600); });
}

function copyFidelityPrompt(btn, baseUrl, modeSelId, refInputId, errOutId) {
  if (!btn || typeof fetch !== "function") return;
  var errEl = errOutId ? document.getElementById(errOutId) : null;
  if (errEl) { errEl.textContent = ""; errEl.hidden = true; }
  var modeEl = modeSelId ? document.getElementById(modeSelId) : null;
  var refEl = refInputId ? document.getElementById(refInputId) : null;
  var mode = modeEl ? modeEl.value : "auto";
  var refVal = refEl ? refEl.value.trim() : "";
  var qs = [];
  if (mode && mode !== "auto") qs.push("mode=" + encodeURIComponent(mode));
  if (mode === "git" && refVal) qs.push("against=" + encodeURIComponent(refVal));
  var url = baseUrl + (qs.length ? "?" + qs.join("&") : "");
  flashButtonLabel(btn, "Loading...", 0);
  fetch(url, { cache: "no-store" })
    .then(function (r) {
      return r.text().then(function (txt) {
        if (!r.ok) throw new Error(txt || ("HTTP " + r.status));
        return txt;
      });
    })
    .then(function (txt) { return writeClipboardText(txt); })
    .then(function () { flashButtonLabel(btn, "Copied fidelity prompt", 1600); })
    .catch(function (e) {
      flashButtonLabel(btn, "Copy failed", 1600);
      if (errEl) {
        errEl.textContent = (e && e.message) ? e.message : "Could not build fidelity prompt";
        errEl.hidden = false;
      }
    });
}

document.addEventListener("click", function (ev) {
  var t = ev.target && ev.target.closest ? ev.target : null;
  if (!t) return;
  var refEl = t.closest("[data-copy-ref]");
  if (refEl) {
    copyAutocrankRef(refEl, refEl.getAttribute("data-copy-ref") || "");
    return;
  }
  var promptBtn = t.closest("[data-copy-prompt-url]");
  if (promptBtn) {
    copyRefereePrompt(
      promptBtn,
      promptBtn.getAttribute("data-copy-prompt-url") || "",
      promptBtn.getAttribute("data-copy-prompt-label") || ""
    );
    return;
  }
  var fidBtn = t.closest("[data-copy-fidelity-url]");
  if (fidBtn) {
    copyFidelityPrompt(
      fidBtn,
      fidBtn.getAttribute("data-copy-fidelity-url") || "",
      fidBtn.getAttribute("data-fid-mode-id") || "",
      fidBtn.getAttribute("data-fid-ref-id") || "",
      fidBtn.getAttribute("data-fid-err-id") || ""
    );
  }
});

function syncWorkbenchFidelityForm() {
  var modeEl = document.getElementById("wb-fid-mode");
  if (!modeEl) return;
  var refEl = document.getElementById("wb-fid-ref");
  var runBtn = document.getElementById("wb-fid-run");
  var copyBtn = document.getElementById("wb-fid-copy");
  var hintEl = document.getElementById("wb-fid-hint");
  var errEl = document.getElementById("wb-fid-copy-err");
  var mode = modeEl.value || "auto";
  var hasAuto = modeEl.getAttribute("data-has-auto") === "1";
  var canGit = modeEl.getAttribute("data-can-git") === "1";
  if (refEl) refEl.hidden = (mode !== "git");
  var refVal = refEl ? refEl.value.trim() : "";
  var usable = mode === "auto" ? hasAuto : (mode === "git" ? refVal.length > 0 : true);
  if (runBtn) runBtn.disabled = !usable;
  if (copyBtn) copyBtn.disabled = !usable;
  if (hintEl) {
    if (!usable && mode === "auto") {
      hintEl.textContent = canGit
        ? "No prior statement edit or audited excerpt to compare yet. Edit the statement or select Specific git ref."
        : "No prior statement edit or audited excerpt to compare yet.";
      hintEl.hidden = false;
    } else if (!usable && mode === "git") {
      hintEl.textContent = "Enter a git revision (e.g. HEAD~1) to compare against.";
      hintEl.hidden = false;
    } else {
      hintEl.textContent = "";
      hintEl.hidden = true;
    }
  }
  if (errEl) {
    errEl.textContent = "";
    errEl.hidden = true;
  }
}

document.addEventListener("change", function (ev) {
  if (ev.target && ev.target.id === "wb-fid-mode") syncWorkbenchFidelityForm();
});
document.addEventListener("input", function (ev) {
  if (ev.target && ev.target.id === "wb-fid-ref") syncWorkbenchFidelityForm();
});

function reloadPreservingScroll() {
  try {
    if (typeof window.autocrankBoardSaveRestore === "function") window.autocrankBoardSaveRestore();
    var p = document.querySelector(".ws-preview-col");
    var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
    sessionStorage.setItem("autocrank_scroll", JSON.stringify({
      path: location.pathname + location.search,
      preview: p ? p.scrollTop : 0,
      right: r ? r.scrollTop : 0,
      win: window.scrollY || 0
    }));
  } catch (_) {}
  location.reload();
}

window.AUTOCRANK_DIRTY = false;
var pendingUnlinkForm = null;
window.addEventListener("beforeunload", function (e) {
  if (window.AUTOCRANK_DIRTY) {
    e.preventDefault();
    e.returnValue = "";
  }
});

function showInlineSaveError(form, msg) {
  var ta = form.querySelector('textarea[name="raw_text"]');
  var host = (ta && ta.parentElement) || form;
  var box = host.querySelector(".inline-save-alert");
  if (!box) {
    box = document.createElement("div");
    box.className = "alert error inline-save-alert";
    box.setAttribute("role", "alert");
    var span = document.createElement("span");
    var closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "btn-ghost ctrl-sm";
    closeBtn.setAttribute("aria-label", "Dismiss error");
    closeBtn.textContent = "\u00d7";
    closeBtn.addEventListener("click", function () { box.remove(); });
    box.appendChild(span);
    box.appendChild(closeBtn);
    if (ta && ta.parentElement === host) host.insertBefore(box, ta);
    else host.prepend(box);
  }
  var textEl = box.querySelector("span");
  if (textEl) textEl.textContent = msg;
  else box.textContent = msg;
}

function clearInlineSaveError(form) {
  var box = form.querySelector(".inline-save-alert");
  if (box) box.remove();
}

function submitInlineSaveForm(form, submitter) {
  if (form.dataset.inlineSaving === "1") return;
  form.dataset.inlineSaving = "1";
  clearInlineSaveError(form);
  var params = new URLSearchParams();
  try {
    var fd = new FormData(form);
    fd.forEach(function (val, key) {
      if (typeof val === "string") params.append(key, val);
    });
  } catch (_) {}
  if (submitter && submitter.name && submitter.form === form) {
    var alreadyHas = false;
    params.forEach(function (v, k) {
      if (k === submitter.name && v === (submitter.value || "")) alreadyHas = true;
    });
    if (!alreadyHas) params.append(submitter.name, submitter.value || "");
  }
  var submitBtns = Array.from(form.querySelectorAll('button[type="submit"], input[type="submit"]'));
  submitBtns.forEach(function (b) { b.disabled = true; });
  if (typeof window.autocrankBusyStart === "function") window.autocrankBusyStart();
  fetch(form.action, {
    method: "POST",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded;charset=UTF-8",
      "Accept": "application/json"
    },
    body: params.toString(),
    cache: "no-store"
  })
    .then(function (resp) {
      return resp.text().then(function (txt) {
        var parsed = null;
        try { parsed = txt ? JSON.parse(txt) : null; } catch (_) {}
        return { ok: resp.ok, status: resp.status, body: parsed, raw: txt };
      });
    })
    .then(function (res) {
      form.dataset.inlineSaving = "0";
      if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
      if (res.ok && res.body && res.body.ok && res.body.redirect) {
        window.AUTOCRANK_DIRTY = false;
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        location.assign(res.body.redirect);
        return;
      }
      submitBtns.forEach(function (b) { b.disabled = false; });
      var msg = (res.body && typeof res.body.error === "string" && res.body.error)
        || (res.raw && res.raw.trim())
        || ("Save failed (HTTP " + res.status + ").");
      if (res.status === 403 && /csrf/i.test(msg)) {
        msg = "Session expired after server restart. Copy your edits, reload the page, and save again.";
      }
      showInlineSaveError(form, msg);
    })
    .catch(function (err) {
      form.dataset.inlineSaving = "0";
      if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
      submitBtns.forEach(function (b) { b.disabled = false; });
      showInlineSaveError(form, "Save failed: " + (err && err.message ? err.message : String(err)));
    });
}

document.addEventListener("input", function (e) {
  if (e.target && e.target.closest) {
    if (e.target.closest("[data-no-dirty]")) return;
    var f = e.target.closest("form[method='post']");
    if (f && !f.hasAttribute("data-no-dirty")) {
      window.AUTOCRANK_DIRTY = true;
    }
  }
});

document.addEventListener("submit", function (e) {
  if (e.defaultPrevented) return;
  var form = e.target;
  if (!form || !form.getAttribute) return;
  var msg = form.getAttribute("data-confirm-msg");
  if (msg && !window.confirm(msg)) {
    e.preventDefault();
    return;
  }
  if (form.getAttribute("data-inline-save") === "1" && typeof fetch === "function") {
    e.preventDefault();
    submitInlineSaveForm(form, e.submitter || null);
    return;
  }
  if (form.getAttribute("data-save-form") === "1") {
    window.AUTOCRANK_DIRTY = false;
    return;
  }
  if (form.classList && form.classList.contains("unlink-form") && form.dataset.confirmed !== "1") {
    var dlg = document.getElementById("unlink-dialog");
    if (dlg && typeof dlg.showModal === "function") {
      e.preventDefault();
      pendingUnlinkForm = form;
      var kind = form.getAttribute("data-unlink-kind") || "item";
      var label = form.getAttribute("data-unlink-label") || "";
      var titleEl = document.getElementById("unlink-dialog-title");
      var bodyEl = document.getElementById("unlink-dialog-body");
      if (titleEl) titleEl.textContent = "Unlink " + kind + "?";
      if (bodyEl) {
        bodyEl.textContent = "Remove \"" + label + "\" from this card? This edits the card frontmatter and updates its Merkle hash."
          + (window.AUTOCRANK_DIRTY ? " Unsaved editor edits on this page will also be discarded." : "");
      }
      dlg.showModal();
      return;
    }
  }
  if (
    window.AUTOCRANK_DIRTY
    && !form.hasAttribute("hx-post")
    && !form.hasAttribute("hx-get")
    && (!form.target || form.target === "_self")
    && form.dataset.confirmed !== "1"
  ) {
    if (!window.confirm("You have unsaved edits on this page. Submitting will discard them. Continue?")) {
      e.preventDefault();
      return;
    }
  }
  window.AUTOCRANK_DIRTY = false;
});

document.addEventListener("keydown", function (e) {
  if ((e.ctrlKey || e.metaKey) && e.key && e.key.toLowerCase() === "s") {
    var openDlg = document.querySelector("dialog[open]");
    if (openDlg) return;
    var active = document.activeElement;
    var form = active && active.closest && active.closest('form[data-save-form="1"]');
    if (!form || form.closest("[hidden]")) {
      form = null;
      var saveForms = document.querySelectorAll('form[data-save-form="1"]');
      for (var si = 0; si < saveForms.length; si++) {
        if (!saveForms[si].closest("[hidden]")) {
          form = saveForms[si];
          break;
        }
      }
    }
    if (form) {
      e.preventDefault();
      if (typeof form.requestSubmit === "function") form.requestSubmit();
      else {
        window.AUTOCRANK_DIRTY = false;
        if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
        form.submit();
      }
    }
    return;
  }
  if (!e.ctrlKey && !e.metaKey && !e.altKey && (e.key === "[" || e.key === "]")) {
    var t = e.target;
    var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
    var openDlg2 = document.querySelector("dialog[open]");
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable) || openDlg2) {
      return;
    }
    if (document.querySelector(".shell-3col")) {
      e.preventDefault();
      toggleRail(e.key === "[" ? "left" : "right");
    } else if (e.key === "[" && document.querySelector(".shell-lib")) {
      e.preventDefault();
      toggleRail("lib");
    }
  }
});

(function () {
  var BUSY_CYCLE_MS = 1300;
  var NAV_CYCLE_MS = 650;
  var DELAY_MS = 250;
  var NAV_KEY = "autocrank_crank_nav";
  var root = document.documentElement;
  var busyCount = 0;
  var busyTimer = null;
  var finishTimer = null;
  var isFinishing = false;
  var activeCycleMs = BUSY_CYCLE_MS;
  var spinOrigin = 0;
  var boundRotor = null;

  function reducedMotion() {
    return !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
  }

  function getRotor() {
    return document.querySelector(".brand-logo .brand-o-rotor");
  }

  function clearFinishTimer() {
    if (finishTimer) {
      clearTimeout(finishTimer);
      finishTimer = null;
    }
  }

  function clearSpinVisuals() {
    clearFinishTimer();
    isFinishing = false;
    activeCycleMs = BUSY_CYCLE_MS;
    spinOrigin = 0;
    root.classList.remove("is-busy");
    root.style.removeProperty("--crank-dur");
    root.style.removeProperty("--crank-delay");
    root.style.removeProperty("--crank-iters");
  }

  function resetAll() {
    busyCount = 0;
    if (busyTimer) {
      clearTimeout(busyTimer);
      busyTimer = null;
    }
    clearSpinVisuals();
  }

  function onRotorEnd(ev) {
    if (ev && ev.animationName && ev.animationName !== "autocrank-crank-flywheel") return;
    if (!isFinishing) return;
    clearSpinVisuals();
  }

  function bindRotorEnd() {
    var r = getRotor();
    if (!r || r === boundRotor) return r;
    if (boundRotor) boundRotor.removeEventListener("animationend", onRotorEnd);
    boundRotor = r;
    boundRotor.addEventListener("animationend", onRotorEnd);
    return boundRotor;
  }

  function scheduleFinishFallback(ms) {
    clearFinishTimer();
    finishTimer = setTimeout(function () {
      finishTimer = null;
      if (isFinishing) clearSpinVisuals();
    }, Math.max(80, ms) + 250);
  }

  function getLivePhaseMs() {
    var r = getRotor();
    if (r && typeof r.getAnimations === "function") {
      try {
        var anims = r.getAnimations();
        for (var i = 0; i < anims.length; i++) {
          if (anims[i].animationName === "autocrank-crank-flywheel" && anims[i].effect) {
            var timing = anims[i].effect.getComputedTiming();
            if (timing && typeof timing.progress === "number" && !isNaN(timing.progress)) {
              return {
                iter: Math.floor(timing.currentIteration || 0),
                phaseMs: Math.round(timing.progress * activeCycleMs),
                progress: timing.progress
              };
            }
          }
        }
      } catch (_) {}
    }
    if (spinOrigin > 0) {
      var elapsed = Math.max(0, Date.now() - spinOrigin);
      var phaseMs = elapsed % activeCycleMs;
      return {
        iter: Math.floor(elapsed / activeCycleMs),
        phaseMs: phaseMs,
        progress: phaseMs / activeCycleMs
      };
    }
    return null;
  }

  function engageInfiniteSpin() {
    if (reducedMotion()) return;
    clearFinishTimer();
    if (root.classList.contains("is-busy")) {
      isFinishing = false;
      root.style.removeProperty("--crank-iters");
      if (!spinOrigin) spinOrigin = Date.now();
      bindRotorEnd();
      return;
    }
    isFinishing = false;
    activeCycleMs = BUSY_CYCLE_MS;
    spinOrigin = Date.now();
    root.style.removeProperty("--crank-dur");
    root.style.removeProperty("--crank-delay");
    root.style.removeProperty("--crank-iters");
    root.classList.add("is-busy");
    bindRotorEnd();
  }

  function finishCurrentTurn() {
    if (!root.classList.contains("is-busy")) return;
    if (reducedMotion()) {
      clearSpinVisuals();
      return;
    }
    var r = bindRotorEnd();
    var live = getLivePhaseMs();
    if (!r || !live) {
      clearSpinVisuals();
      return;
    }
    isFinishing = true;
    root.style.setProperty("--crank-iters", String(live.iter + 1));
    scheduleFinishFallback(Math.max(0, activeCycleMs - live.phaseMs));
  }

  if (window.__autocrankCrankInit) {
    var handoff = window.__autocrankCrankInit;
    window.__autocrankCrankInit = null;
    activeCycleMs = handoff.activeCycleMs || NAV_CYCLE_MS;
    spinOrigin = handoff.spinOrigin || Date.now();
    isFinishing = true;
    scheduleFinishFallback(handoff.remMs || NAV_CYCLE_MS);
  }

  document.addEventListener("DOMContentLoaded", function () {
    var r = bindRotorEnd();
    if (isFinishing && r && typeof r.getAnimations === "function") {
      try {
        var anims = r.getAnimations();
        for (var i = 0; i < anims.length; i++) {
          if (anims[i].animationName === "autocrank-crank-flywheel" && anims[i].playState === "finished") {
            clearSpinVisuals();
            break;
          }
        }
      } catch (_) {}
    }
  });

  window.autocrankBusyNav = function () {
    if (reducedMotion()) return;
    var now = Date.now();
    var live = root.classList.contains("is-busy") ? getLivePhaseMs() : null;
    var phaseInNav = live ? Math.round(live.progress * NAV_CYCLE_MS) : 0;
    var origin = now - phaseInNav;
    try {
      sessionStorage.setItem(NAV_KEY, JSON.stringify({ t: origin, navAt: now, cycle: NAV_CYCLE_MS }));
    } catch (_) {}
    if (busyTimer) {
      clearTimeout(busyTimer);
      busyTimer = null;
    }
    clearFinishTimer();
    isFinishing = false;
    if (root.classList.contains("is-busy") && activeCycleMs === NAV_CYCLE_MS) {
      spinOrigin = origin;
      root.style.removeProperty("--crank-iters");
      bindRotorEnd();
    } else {
      activeCycleMs = NAV_CYCLE_MS;
      spinOrigin = origin;
      root.style.setProperty("--crank-dur", NAV_CYCLE_MS + "ms");
      if (phaseInNav > 0) root.style.setProperty("--crank-delay", "-" + phaseInNav + "ms");
      else root.style.removeProperty("--crank-delay");
      root.style.removeProperty("--crank-iters");
      root.classList.add("is-busy");
      bindRotorEnd();
    }
  };

  window.autocrankBusyStart = function () {
    busyCount++;
    if (reducedMotion()) return;
    if (busyTimer || (root.classList.contains("is-busy") && !isFinishing)) return;
    busyTimer = setTimeout(function () {
      busyTimer = null;
      if (busyCount > 0) engageInfiniteSpin();
    }, DELAY_MS);
  };

  window.autocrankBusyEnd = function () {
    if (busyCount > 0) busyCount--;
    if (busyCount === 0) {
      if (busyTimer) {
        clearTimeout(busyTimer);
        busyTimer = null;
      }
      if (root.classList.contains("is-busy") && !isFinishing) {
        finishCurrentTurn();
      }
    }
  };

  window.addEventListener("pageshow", function (ev) {
    if (ev && ev.persisted) {
      try { sessionStorage.removeItem(NAV_KEY); } catch (_) {}
      resetAll();
    }
  });
  document.addEventListener("htmx:beforeRequest", function () { window.autocrankBusyStart(); });
  document.addEventListener("htmx:afterRequest", function () { window.autocrankBusyEnd(); });
  document.addEventListener("submit", function (ev) {
    if (!ev.defaultPrevented && ev.target && ev.target.tagName === "FORM") {
      if (ev.target.target && ev.target.target !== "_self") return;
      window.autocrankBusyNav();
    }
  });
})();

window.autocrankClassifySwarm = function (run) {
  if (!run || !Array.isArray(run.cards) || !run.cards.length) return null;
  var cards = run.cards;
  var activeCt = 0, doneCt = 0, landedCt = 0, passedCt = 0, reviewCt = 0;
  var gapCt = 0, abstainedCt = 0, conflictCt = 0, falsifiedCt = 0, failedCt = 0, cancelledCt = 0;
  for (var i = 0; i < cards.length; i++) {
    var p = cards[i] && cards[i].phase;
    if (p === "queued" || p === "falsifying" || p === "developing" || p === "checking" || p === "refereeing") {
      activeCt++;
    } else {
      doneCt++;
      if (p === "landed") landedCt++;
      else if (p === "passed") passedCt++;
      else if (p === "review_required") reviewCt++;
      else if (p === "gap") gapCt++;
      else if (p === "abstained") abstainedCt++;
      else if (p === "conflict") conflictCt++;
      else if (p === "falsified") falsifiedCt++;
      else if (p === "failed") failedCt++;
      else if (p === "cancelled") cancelledCt++;
    }
  }
  var isSingle = cards.length === 1;
  var singleCard = isSingle ? (cards[0].card || cards[0].key || "card") : "";
  var singleOpenUp = isSingle && Array.isArray(cards[0].open_upstream_deps) && cards[0].open_upstream_deps.length > 0;
  if (run.active) {
    var liveParts = [activeCt + " active", doneCt + "/" + cards.length + " done"];
    if (run.dev_driver) liveParts.push(run.dev_driver);
    return {
      tone: "live",
      churning: true,
      title: isSingle ? ("Cooking " + singleCard) : "Cooking frontier",
      meta: liveParts.join(" \u00b7 ")
    };
  }
  var okCt = landedCt + passedCt;
  if (okCt === cards.length) {
    var okMeta = landedCt === cards.length
      ? (singleOpenUp ? "landed (DEPS)" : (landedCt + "/" + cards.length + " landed"))
      : (passedCt === cards.length
          ? (singleOpenUp ? "passed (DEPS)" : (passedCt + "/" + cards.length + " passed"))
          : (landedCt + " landed \u00b7 " + passedCt + " passed"));
    return {
      tone: "success",
      churning: false,
      title: isSingle ? ("Cook complete \u00b7 " + singleCard) : "Cook complete",
      meta: okMeta
    };
  }
  var summary = [];
  if (landedCt > 0) summary.push(landedCt + " landed");
  if (passedCt > 0) summary.push(passedCt + " passed");
  if (reviewCt > 0) summary.push(reviewCt + " review");
  if (falsifiedCt > 0) summary.push(falsifiedCt + " falsified");
  if (failedCt > 0) summary.push(failedCt + " failed");
  if (gapCt > 0) summary.push(gapCt + " gap");
  if (abstainedCt > 0) summary.push(abstainedCt + " abstained");
  if (conflictCt > 0) summary.push(conflictCt + " conflict");
  if (cancelledCt > 0 && cancelledCt < cards.length) summary.push(cancelledCt + " cancelled");
  if (failedCt > 0 || falsifiedCt > 0) {
    return {
      tone: "error",
      churning: false,
      title: isSingle ? ("Cook failed \u00b7 " + singleCard) : "Cook failed",
      meta: summary.join(" \u00b7 ")
    };
  }
  if (reviewCt > 0 || gapCt > 0 || abstainedCt > 0 || conflictCt > 0) {
    var warnTitle = reviewCt > 0
      ? "Cook finished \u00b7 review required"
      : "Cook finished \u00b7 needs attention";
    return { tone: "warning", churning: false, title: warnTitle, meta: summary.join(" \u00b7 ") };
  }
  return {
    tone: "muted",
    churning: false,
    title: isSingle ? ("Cook cancelled \u00b7 " + singleCard) : "Cook cancelled",
    meta: okCt + "/" + cards.length + " completed"
  };
};

window.autocrankSyncSwarmIndicator = function (run) {
  window.__autocrankLastSwarmRun = run || null;
  var strip = document.getElementById("swarm-strip");
  if (!strip) return;
  var info = window.autocrankClassifySwarm(run);
  if (!info) {
    strip.hidden = true;
    strip.className = "swarm-strip";
    if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
    return;
  }
  strip.className = "swarm-strip tone-" + info.tone + (info.churning ? " is-churning" : "");
  var titleEl = document.getElementById("swarm-strip-title");
  var metaEl = document.getElementById("swarm-strip-meta");
  if (titleEl) titleEl.textContent = info.title;
  if (metaEl) metaEl.textContent = info.meta;

  var onBoard = !!document.getElementById("cb-swarm-drawer");
  var cancelBtn = document.getElementById("swarm-strip-cancel");
  var openBtn = document.getElementById("swarm-strip-open");
  var logsBtn = document.getElementById("swarm-strip-logs");
  var refreshBtn = document.getElementById("swarm-strip-refresh");
  var dismissBtn = document.getElementById("swarm-strip-dismiss");
  if (cancelBtn) cancelBtn.hidden = !info.churning;
  if (openBtn) openBtn.hidden = onBoard;
  if (logsBtn) {
    logsBtn.hidden = !onBoard;
    var logsOpen = onBoard && typeof window.autocrankBoardIsLogsOpen === "function" && window.autocrankBoardIsLogsOpen();
    logsBtn.textContent = logsOpen ? "Hide logs" : "Open logs";
    logsBtn.setAttribute("aria-expanded", logsOpen ? "true" : "false");
  }
  if (refreshBtn) refreshBtn.hidden = info.churning || !onBoard || info.tone === "muted";
  if (dismissBtn) dismissBtn.hidden = info.churning;
  strip.hidden = false;
  if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
};

document.addEventListener("htmx:confirm", function (e) {
  var elt = e.detail && e.detail.elt;
  if (elt && elt.getAttribute && elt.getAttribute("data-compile-warn-dirty") === "1" && window.AUTOCRANK_DIRTY) {
    if (!window.confirm("You have unsaved edits in this file. Compiling uses the last saved version on disk. Continue?")) {
      e.preventDefault();
    }
  }
});

document.addEventListener("htmx:beforeRequest", function (e) {
  var elt = e.detail && e.detail.elt;
  if (elt && elt.getAttribute && elt.getAttribute("data-compile-pdf-btn") === "1") {
    var targetSel = elt.getAttribute("hx-target");
    var out = targetSel ? document.querySelector(targetSel) : null;
    if (out) out.innerHTML = '<span class="muted">Compiling...</span>';
  }
});

document.addEventListener("toggle", function (e) {
  var d = e.target;
  if (!d || !d.classList || !d.classList.contains("pdf-drawer") || !d.open) return;
  var fr = d.querySelector("iframe.pdf-frame[data-pdf-src]");
  if (fr && !fr.getAttribute("src")) {
    fr.setAttribute("src", fr.getAttribute("data-pdf-src") || "");
    fr.removeAttribute("data-pdf-deferred");
  }
}, true);

document.addEventListener("autocrank:pdf-compiled", function (e) {
  var pdfUrl = e && e.detail && e.detail.pdfUrl;
  if (!pdfUrl) return;
  var bustUrl = pdfUrl + (pdfUrl.indexOf("?") === -1 ? "?" : "&") + "t=" + Date.now() + "#navpanes=0&pagemode=none";
  var noteWrap = document.getElementById("note-pdf-wrap");
  if (noteWrap) {
    var nFrame = noteWrap.querySelector("iframe.pdf-frame");
    if (nFrame) {
      nFrame.src = bustUrl;
    } else {
      var placeholder = noteWrap.querySelector(".note-pdf-empty");
      if (placeholder) placeholder.remove();
      var fr = document.createElement("iframe");
      fr.className = "pdf-frame";
      fr.style.flex = "1";
      fr.style.height = "100%";
      fr.title = noteWrap.getAttribute("data-pdf-title") || "PDF preview";
      fr.src = bustUrl;
      noteWrap.appendChild(fr);
    }
    return;
  }
  var drawer = document.querySelector("details.pdf-drawer");
  if (drawer) {
    var rawLink = drawer.querySelector("[data-pdf-raw-link]");
    if (rawLink) {
      rawLink.href = pdfUrl;
      rawLink.hidden = false;
    }
    var wbEmpty = drawer.querySelector(".pdf-drawer-empty");
    if (wbEmpty) wbEmpty.remove();
    var wFrame = drawer.querySelector("iframe.pdf-frame");
    if (wFrame) {
      wFrame.setAttribute("data-pdf-src", bustUrl);
      if (drawer.open || !wFrame.hasAttribute("data-pdf-deferred")) {
        wFrame.src = bustUrl;
      }
    } else {
      var wfr = document.createElement("iframe");
      wfr.className = "pdf-frame";
      wfr.title = "PDF preview";
      wfr.src = bustUrl;
      drawer.appendChild(wfr);
    }
  }
});

document.addEventListener("htmx:afterSwap", function (e) {
  renderAutocrankMath(e.detail && e.detail.target);
  if (typeof window.autocrankSyncCookingPans === "function") window.autocrankSyncCookingPans();
});

document.addEventListener("htmx:responseError", function (e) {
  var xhr = e.detail && e.detail.xhr;
  var status = xhr ? xhr.status : 0;
  var raw = xhr && typeof xhr.responseText === "string" ? xhr.responseText.trim() : "";
  var msg = raw;
  if (raw && raw.charAt(0) === "{") {
    try {
      var parsed = JSON.parse(raw);
      if (parsed && typeof parsed.error === "string") msg = parsed.error;
    } catch (_) {}
  }
  if (status === 403 && (!msg || /csrf/i.test(msg))) {
    msg = "Session expired after server restart. Reload the page and try again.";
  }
  if (!msg) msg = status ? ("Request failed (HTTP " + status + ").") : "Request failed.";
  var target = e.detail && e.detail.target;
  if (target) {
    var box = document.createElement("span");
    box.className = "small";
    box.style.color = "var(--error)";
    box.setAttribute("role", "alert");
    box.textContent = msg;
    target.replaceChildren(box);
  } else {
    var frame = document.querySelector(".app-frame");
    if (frame) {
      var banner = document.getElementById("htmx-err-banner");
      if (!banner) {
        banner = document.createElement("div");
        banner.id = "htmx-err-banner";
        banner.className = "alert error";
        banner.setAttribute("role", "alert");
        banner.style.margin = "0";
        banner.style.borderRadius = "0";
        var topbar = frame.querySelector(".topbar");
        if (topbar && topbar.nextSibling) frame.insertBefore(banner, topbar.nextSibling);
        else frame.prepend(banner);
      }
      banner.textContent = msg;
    }
  }
});

function initJobLiveStream() {
  var pre = document.getElementById("job-live-log") || document.getElementById("note-job-log");
  if (!pre || typeof EventSource !== "function") return;
  var streamUrl = pre.getAttribute("data-job-stream-url");
  if (!streamUrl) return;
  var isNote = pre.id === "note-job-log";
  var st = document.getElementById(isNote ? "note-job-status" : "job-live-status");
  var refBtn = document.getElementById(isNote ? "note-job-refresh" : "job-live-refresh");
  var autoRefresh = pre.getAttribute("data-job-auto-refresh") === "1";
  var redirectUrl = pre.getAttribute("data-job-redirect-url") || "";
  var clearPlaceholder = pre.getAttribute("data-job-clear-placeholder") === "1";
  var firstMsg = true;
  var es = new EventSource(streamUrl);
  window.__autocrankJobES = es;
  es.onmessage = function (e) {
    if (firstMsg && clearPlaceholder) pre.textContent = "";
    firstMsg = false;
    pre.textContent += e.data + "\n";
    pre.scrollTop = pre.scrollHeight;
    if (e.data.indexOf("[done]") === 0) {
      es.close();
      if (refBtn) refBtn.hidden = false;
      if (autoRefresh && redirectUrl) {
        if (window.AUTOCRANK_DIRTY) {
          if (st) st.textContent = "Finished (unsaved edits \u2014 refresh when ready)";
        } else {
          if (st) st.textContent = "Finished \u2014 refreshing...";
          window.__autocrankJobRedirectTimer = setTimeout(function () {
            window.__autocrankJobRedirectTimer = null;
            if (window.AUTOCRANK_DIRTY) {
              if (st) st.textContent = "Finished (unsaved edits \u2014 refresh when ready)";
              return;
            }
            window.location = redirectUrl;
          }, 800);
        }
      } else {
        if (st) st.textContent = "Finished";
      }
    } else if (e.data.indexOf("[error]") === 0) {
      if (st) st.textContent = "Failed";
      if (refBtn) refBtn.hidden = false;
      es.close();
    }
  };
  es.onerror = function () {
    es.close();
    if (firstMsg && clearPlaceholder) pre.textContent = "Stream unavailable or expired.\n";
    if (st && (st.textContent === "Running..." || st.textContent === "Running\u2026")) {
      st.textContent = "Stream closed";
    }
    if (refBtn) refBtn.hidden = false;
  };
}

function initLeftRail() {
  var activeCard = document.querySelector(".left-rail a.scard.active");
  if (activeCard && activeCard.scrollIntoView) {
    try { activeCard.scrollIntoView({ block: "nearest" }); } catch (_) {}
  }
  var liveRail = document.querySelector('.left-rail[data-live-rail="1"]');
  if (!liveRail || typeof fetch !== "function") return;
  var cards = Array.from(liveRail.querySelectorAll("a.scard[data-card-key]"));
  if (!cards.length) return;
  var origStatus = Object.create(null);
  cards.forEach(function (el) {
    var sw = el.querySelector(".slot-status-wrap");
    origStatus[el.getAttribute("data-card-key")] = sw ? sw.innerHTML : "";
  });
  var activeDetails = Object.create(null);
  function fmtElapsed(ms) {
    var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    return s < 60 ? (s + "s") : (Math.floor(s / 60) + "m " + (s % 60) + "s");
  }
  function ensureRailLiveChip(sw, code) {
    if (!sw) return;
    var stage = String(code || "REF");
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
  function paintLive() {
    cards.forEach(function (el) {
      var ck = el.getAttribute("data-card-key");
      var info = activeDetails[ck];
      var sw = el.querySelector(".slot-status-wrap");
      var fl = el.querySelector(".slot-foot-left");
      var fr = el.querySelector(".slot-foot-right");
      var stTone = el.getAttribute("data-static-tone") || "st-mute";
      if (info) {
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running");
        ensureRailLiveChip(sw, info.stage_code || "REF");
        if (fl) {
          fl.textContent = info.label || "referee";
          fl.title = info.full_label || info.label || "";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = info.started_ms ? fmtElapsed(info.started_ms) : "live";
          fr.className = "slot-foot-right mono t-live";
        }
      } else if (el.classList.contains("st-live") || (sw && sw.hasAttribute("data-live-stage"))) {
        el.classList.remove("st-live", "is-ref-running");
        el.classList.add(stTone);
        if (sw) {
          sw.removeAttribute("data-live-stage");
          sw.innerHTML = origStatus[ck] || "";
        }
        if (fl) {
          fl.textContent = el.getAttribute("data-foot-left") || "";
          fl.className = "slot-foot-left mono " + (el.getAttribute("data-foot-left-err") === "1" ? "t-err" : "t-sub");
          fl.removeAttribute("title");
        }
        if (fr) {
          fr.textContent = el.getAttribute("data-foot-right") || "";
          fr.className = "slot-foot-right mono " + (el.getAttribute("data-foot-right-tone") || "t-sub");
        }
      }
    });
  }
  function tickRailElapsed() {
    if (!Object.keys(activeDetails).length) return;
    cards.forEach(function (el) {
      var info = activeDetails[el.getAttribute("data-card-key")];
      if (!info || !info.started_ms) return;
      var fr = el.querySelector(".slot-foot-right");
      if (fr) fr.textContent = fmtElapsed(info.started_ms);
    });
  }
  function poll() {
    if (document.hidden) return;
    fetch("/api/referee-status", { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (j) {
        if (!j) return;
        activeDetails = Object.create(null);
        var det = j.details || {};
        var run = j.running || {};
        Object.keys(run).forEach(function (k) {
          activeDetails[k] = det[k] || { job_id: run[k], stage_code: "REF", label: "referee", started_ms: Date.now() };
        });
        paintLive();
      })
      .catch(function () {});
  }
  poll();
  setInterval(poll, 3500);
  setInterval(tickRailElapsed, 1000);
}

document.addEventListener("DOMContentLoaded", function () {
  var cfg = window.__autocrankShellConfig || {};
  renderAutocrankMath(document.body);
  initRightRailTabs();
  initDragSashes();
  var isHalfScreen = window.innerWidth <= 1200 && window.innerWidth > 820;
  var shell = document.querySelector(".shell-3col");
  if (shell) {
    if (isHalfScreen) {
      applyRailState("left", true, false);
      applyRailState("right", false, false);
    } else {
      try {
        applyRailState("left", localStorage.getItem("autocrank_hide_left") === "1", false);
        applyRailState("right", localStorage.getItem("autocrank_hide_right") === "1", false);
      } catch (_) {
        applyRailState("left", false, false);
        applyRailState("right", false, false);
      }
    }
  }
  applyResponsiveViewMode();
  window.addEventListener("resize", function () { applyResponsiveViewMode(); });
  var dlg = document.getElementById("unlink-dialog");
  if (dlg) {
    var cancelBtn = document.getElementById("unlink-cancel");
    var confirmBtn = document.getElementById("unlink-confirm");
    if (cancelBtn) cancelBtn.addEventListener("click", function () { pendingUnlinkForm = null; dlg.close(); });
    if (confirmBtn) confirmBtn.addEventListener("click", function () {
      var f = pendingUnlinkForm;
      pendingUnlinkForm = null;
      dlg.close();
      if (f) {
        f.dataset.confirmed = "1";
        if (typeof f.requestSubmit === "function") f.requestSubmit();
        else {
          window.AUTOCRANK_DIRTY = false;
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          f.submit();
        }
      }
    });
    dlg.addEventListener("click", function (ev) {
      if (ev.target === dlg) { pendingUnlinkForm = null; dlg.close(); }
    });
  }
  try {
    var rawSc = sessionStorage.getItem("autocrank_scroll");
    if (rawSc) {
      sessionStorage.removeItem("autocrank_scroll");
      var sc = JSON.parse(rawSc);
      if (sc && sc.path === location.pathname + location.search) {
        var p = document.querySelector(".ws-preview-col");
        var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
        if (p && sc.preview) p.scrollTop = sc.preview;
        if (r && sc.right) r.scrollTop = sc.right;
        if (sc.win) window.scrollTo(0, sc.win);
      }
    }
  } catch (_) {}

  initJobLiveStream();
  initLeftRail();

  if (cfg.swarmPoll && typeof fetch === "function" && location.protocol !== "file:" && !document.getElementById("cb-swarm-drawer")) {
    var stripSwarmTimer = null;
    var swarmPollGen = 0;
    function pollGlobalSwarm() {
      var gen = ++swarmPollGen;
      if (stripSwarmTimer) {
        clearTimeout(stripSwarmTimer);
        stripSwarmTimer = null;
      }
      if (document.visibilityState === "hidden") {
        stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 6000);
        return;
      }
      fetch("/api/swarm/status", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          if (gen !== swarmPollGen) return;
          var run = data && data.run ? data.run : null;
          window.autocrankSyncSwarmIndicator(run);
          stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, (run && run.active) ? 3000 : 10000);
        })
        .catch(function () {
          if (gen !== swarmPollGen) return;
          stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 10000);
        });
    }
    pollGlobalSwarm();
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") {
        pollGlobalSwarm();
      }
    });
  }

  var stripLogs = document.getElementById("swarm-strip-logs");
  if (stripLogs) {
    stripLogs.addEventListener("click", function () {
      if (typeof window.autocrankBoardToggleLogs === "function") {
        window.autocrankBoardToggleLogs();
      }
    });
  }
  function parseStripJson(r) {
    return r.text().then(function (txt) {
      try {
        return { ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null };
      } catch (_) {
        var msg = (txt || "").trim();
        if (r.status === 403 && /csrf/i.test(msg)) {
          msg = "Session expired after server restart. Reload the page and try again.";
        }
        return { ok: r.ok, status: r.status, body: { error: msg || ("HTTP " + r.status) } };
      }
    });
  }
  function showStripError(msg) {
    var strip = document.getElementById("swarm-strip");
    var metaEl = document.getElementById("swarm-strip-meta");
    if (strip) {
      strip.hidden = false;
      strip.classList.add("tone-error");
    }
    if (metaEl) metaEl.textContent = msg || "Request failed.";
  }
  var stripCancel = document.getElementById("swarm-strip-cancel");
  if (stripCancel) {
    stripCancel.addEventListener("click", function () {
      var run = window.__autocrankLastSwarmRun;
      if (!run || !run.id) return;
      stripCancel.disabled = true;
      fetch("/api/swarm/" + encodeURIComponent(run.id) + "/cancel", {
        method: "POST",
        headers: { "X-Autocrank-Csrf": window.AUTOCRANK_CSRF || "" }
      })
        .then(parseStripJson)
        .then(function (res) {
          stripCancel.disabled = false;
          if (!res.ok) {
            showStripError((res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")"));
            return;
          }
          if (res.body) {
            if (typeof window.autocrankBoardOnSwarmUpdate === "function") {
              window.autocrankBoardOnSwarmUpdate(res.body);
            } else {
              window.autocrankSyncSwarmIndicator(res.body);
            }
          }
        })
        .catch(function (err) {
          stripCancel.disabled = false;
          showStripError("Cancel failed: " + err);
        });
    });
  }
  var stripRefresh = document.getElementById("swarm-strip-refresh");
  if (stripRefresh) {
    stripRefresh.addEventListener("click", function () {
      if (typeof window.autocrankBoardSaveRestore === "function") {
        window.autocrankBoardSaveRestore();
      }
      if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
      window.location.reload();
    });
  }
  var stripDismiss = document.getElementById("swarm-strip-dismiss");
  if (stripDismiss) {
    stripDismiss.addEventListener("click", function () {
      stripDismiss.disabled = true;
      fetch("/api/swarm/dismiss", {
        method: "POST",
        headers: { "X-Autocrank-Csrf": window.AUTOCRANK_CSRF || "" }
      })
        .then(parseStripJson)
        .then(function (res) {
          stripDismiss.disabled = false;
          if (!res.ok) {
            showStripError((res.body && res.body.error) || ("Dismiss failed (HTTP " + res.status + ")"));
            return;
          }
          if (typeof window.autocrankBoardOnSwarmUpdate === "function") {
            window.autocrankBoardOnSwarmUpdate(null);
          } else {
            window.autocrankSyncSwarmIndicator(null);
          }
        })
        .catch(function (err) {
          stripDismiss.disabled = false;
          showStripError("Dismiss failed: " + err);
        });
    });
  }
});
