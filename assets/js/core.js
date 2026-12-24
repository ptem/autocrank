(function () {
  var cfg = { macros: {}, symbolOrigins: {}, activeThread: "", csrf: "", liveSync: false, swarmPoll: false, settingsJsUrl: "" };
  var cfgEl = document.getElementById("autocrank-shell-config");
  if (cfgEl) {
    try {
      var p = JSON.parse(cfgEl.textContent || "{}");
      if (p && typeof p === "object") {
        cfg.macros = (p.macros && typeof p.macros === "object") ? p.macros : {};
        cfg.symbolOrigins = (p.symbolOrigins && typeof p.symbolOrigins === "object") ? p.symbolOrigins : {};
        cfg.activeThread = typeof p.activeThread === "string" ? p.activeThread : "";
        cfg.csrf = typeof p.csrf === "string" ? p.csrf : "";
        cfg.liveSync = !!p.liveSync; cfg.swarmPoll = !!p.swarmPoll;
        cfg.settingsJsUrl = typeof p.settingsJsUrl === "string" ? p.settingsJsUrl : "";
      }
    } catch (_) {}
  }
  window.Autocrank.shellConfig = cfg; window.Autocrank.macros = cfg.macros; window.Autocrank.csrf = cfg.csrf;
})();

var KATEX_DELIMS_FAST = [
  { left: "$$", right: "$$", display: true }, { left: "\\[", right: "\\]", display: true },
  { left: "$", right: "$", display: false }, { left: "\\(", right: "\\)", display: false }
];
var KATEX_DELIMS_FULL = KATEX_DELIMS_FAST.slice(0, 2).concat([
  "equation", "equation*", "align", "align*", "alignat", "alignat*", "gather", "gather*", "CD"
].map(function (e) { return { left: "\\begin{" + e + "}", right: "\\end{" + e + "}", display: true }; }), KATEX_DELIMS_FAST.slice(2));

function readScopeMacros(el) {
  var sc = el && el.querySelector(':scope > script[data-katex-macros="1"]');
  if (!sc) return null;
  try { var p = JSON.parse(sc.textContent || "{}"); return p && typeof p === "object" ? p : null; } catch (_) { return null; }
}

function renderAutocrankMath(root, extraMacros) {
  if (typeof window.renderMathInElement !== "function") return;
  var target = root || document.body;
  if (!target) return;
  var txt = target.textContent || "";
  var isScope = !!(target.classList && target.classList.contains("katex-macro-scope"));
  if (txt.indexOf("$") === -1 && txt.indexOf("\\") === -1) {
    if (typeof window.Autocrank.renderDiagrams === "function") {
      try { window.Autocrank.renderDiagrams(target, Object.assign({}, window.Autocrank.macros || {}, extraMacros || {})); } catch (_) {}
    }
    if (!isScope) {
      try {
        document.dispatchEvent(new CustomEvent("autocrank:math-rendered", { detail: { target: target } }));
      } catch (_) {}
    }
    return;
  }
  var scopeMacros = isScope ? readScopeMacros(target) : null;
  var inheritedMacros = null;
  for (var anc = target; anc; anc = anc.parentElement) {
    if (anc._acExtraMacros) { inheritedMacros = anc._acExtraMacros; break; }
  }
  var macros = Object.assign({}, scopeMacros || window.Autocrank.macros || {}, inheritedMacros || {}, extraMacros || {});
  var skippedDetails = [];
  if (target.querySelectorAll) {
    target.querySelectorAll("details:not([open])").forEach(function (d) {
      if (d === target) return;
      for (var c = d.firstElementChild; c; c = c.nextElementSibling) {
        if (c.tagName !== "SUMMARY" && !c.classList.contains("ac-math-skip")) { c.classList.add("ac-math-skip"); skippedDetails.push(c); }
      }
    });
  }
  try {
    window.renderMathInElement(target, {
      delimiters: txt.indexOf("\\begin{") === -1 ? KATEX_DELIMS_FAST : KATEX_DELIMS_FULL,
      ignoredClasses: ["diff-view", "sync-diff-code", "lib-tex-diff"].concat(isScope ? ["ac-math-skip", "katex"] : ["ac-math-skip", "katex", "katex-macro-scope"]),
      macros: macros, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false, errorColor: "var(--error)"
    });
  } catch (_) {}
  if (typeof window.Autocrank.renderDiagrams === "function") {
    try { window.Autocrank.renderDiagrams(target, macros); } catch (_) {}
  }
  for (var i = 0; i < skippedDetails.length; i++) skippedDetails[i].classList.remove("ac-math-skip");
  if (!isScope && target.querySelectorAll) {
    target.querySelectorAll(".katex-macro-scope").forEach(function (scEl) {
      if (!(scEl.closest && scEl.closest("details:not([open])"))) renderAutocrankMath(scEl);
    });
  }
  if (!isScope) {
    try {
      document.dispatchEvent(new CustomEvent("autocrank:math-rendered", { detail: { target: target } }));
    } catch (_) {}
  }
}
window.Autocrank.renderMath = renderAutocrankMath;

function applyRailState(side, hidden, persist) {
  document.documentElement.removeAttribute("data-boot-hide-" + side);
  var shell = document.querySelector(".shell-3col");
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
  document.documentElement.style.setProperty("--rail-" + side + "-w", px + "px");
  if (persist) {
    try { localStorage.setItem("autocrank_" + side + "_w", String(px)); } catch (_) {}
  }
}

function initDragSashes() {
  var specs = [
    { shellSel: ".shell-3col", side: "left",  defW: 272, minW: 196, maxW: 440, dir: 1 },
    { shellSel: ".shell-3col", side: "right", defW: 336, minW: 220, maxW: 480, dir: -1 }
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
    var dragState = null;
    window.Autocrank.dom.bindDragHandle(sash, {
      draggingClass: "is-active",
      useWindow: true,
      canStart: function (ev) { return ev.button === 0; },
      onStart: function (ev) {
        shell.classList.add("is-dragging");
        var attr = sp.side === "right" ? "data-hide-right" : "data-hide-left";
        var wasCollapsed = shell.hasAttribute(attr);
        dragState = {
          wasCollapsed: wasCollapsed,
          startX: ev.clientX,
          startW: wasCollapsed ? 0 : rail.getBoundingClientRect().width,
          moved: false
        };
      },
      onMove: function (e) {
        if (!dragState) return;
        var dx = (e.clientX - dragState.startX) * sp.dir;
        if (Math.abs(dx) > 3) dragState.moved = true;
        var rawW = dragState.startW + dx;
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
      },
      onEnd: function () {
        shell.classList.remove("is-dragging");
        var st = dragState;
        dragState = null;
        if (st && !st.moved && st.wasCollapsed) {
          applyRailState(sp.side, false, true);
          setRailWidth(sp.side, lastW, true);
        }
      },
      onReset: function () {
        lastW = sp.defW;
        applyRailState(sp.side, false, true);
        setRailWidth(sp.side, sp.defW, true);
      }
    });
  });
}

function toggleRail(side) {
  var shell = document.querySelector(".shell-3col");
  if (!shell) return;
  if (!shell.querySelector('.sash[data-sash="' + side + '"]')) return;
  var attr = side === "right" ? "data-hide-right" : "data-hide-left";
  var nextHidden = !shell.hasAttribute(attr);
  applyRailState(side, nextHidden, window.innerWidth > 1200);
}

function writeClipboardText(text) {
  return window.Autocrank.dom.copyText(text);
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

window.Autocrank.copyText = function (btn, text, copiedLabel, ms) {
  var doneLabel = copiedLabel || "Copied";
  var delay = typeof ms === "number" ? ms : 1500;
  return writeClipboardText(text).then(function () {
    flashButtonLabel(btn, doneLabel, delay);
  }).catch(function () {
    flashButtonLabel(btn, "Copy failed", delay);
  });
};

function copyAutocrankRef(el, text) {
  window.Autocrank.copyText(el, text, "copied", 1100);
}

function copyStatsPayload(btn, id, unwrapJsonString) {
  var el = document.getElementById(id);
  if (!el) return;
  var text = el.textContent || "";
  if (unwrapJsonString) {
    try { text = JSON.parse(text); } catch (_) {}
  }
  window.Autocrank.copyText(btn, text, "Copied", 1600);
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
  if (refEl && !refEl.closest("#lib-shell")) {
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
    return;
  }
  var copyPayloadBtn = ev.target && ev.target.closest && ev.target.closest("[data-copy-payload]");
  if (copyPayloadBtn) {
    ev.preventDefault();
    copyStatsPayload(
      copyPayloadBtn,
      copyPayloadBtn.getAttribute("data-copy-payload") || "",
      copyPayloadBtn.getAttribute("data-copy-unwrap") === "1"
    );
    return;
  }
  var dismissBtn = ev.target && ev.target.closest && ev.target.closest("[data-dismiss-parent]");
  if (dismissBtn && dismissBtn.parentElement) {
    ev.preventDefault();
    dismissBtn.parentElement.remove();
    return;
  }
  var reloadBtn = ev.target && ev.target.closest && ev.target.closest("[data-reload-page]");
  if (reloadBtn) {
    ev.preventDefault();
    reloadPreservingScroll();
  }
});

document.addEventListener("change", function (ev) {
  var sel = ev.target && ev.target.closest && ev.target.closest("[data-switch-thread]");
  if (sel && typeof window.Autocrank.switchThread === "function") {
    window.Autocrank.switchThread(sel);
  }
});

window.Autocrank.parseJsonResponse = function (r) {
  return window.Autocrank.dom.parseJsonResponse(r);
};

window.Autocrank.fmtElapsed = function (ms) {
  var s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  return s < 60 ? (s + "s") : (Math.floor(s / 60) + "m " + (s % 60) + "s");
};

window.Autocrank.ensureLiveChip = function (sw, stageCode) {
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
};

function reloadPreservingScroll() {
  try {
    if (typeof window.Autocrank.boardSaveRestore === "function") window.Autocrank.boardSaveRestore();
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
window.Autocrank.reloadPreservingScroll = reloadPreservingScroll;

window.Autocrank.toast = function (msg, isErr) {
  var host = document.querySelector("#cm-toast, #lib-toast, #ac-global-toast");
  if (!host) {
    host = document.createElement("div");
    host.id = "ac-global-toast";
    host.className = "cm-toast";
    host.setAttribute("role", "status");
    host.setAttribute("aria-live", "polite");
    document.body.appendChild(host);
  }
  host.textContent = String(msg || "");
  host.classList.toggle("is-err", !!isErr);
  host.classList.add("show");
  host.hidden = false;
  clearTimeout(host._acToastTimer);
  host._acToastTimer = setTimeout(function () {
    host.classList.remove("show");
    if (host.id === "lib-toast") host.hidden = true;
  }, isErr ? 4500 : 2600);
};

var _acLegacyDirty = false;
var _acDirtyScopes = Object.create(null);
Object.defineProperty(window.Autocrank, "dirty", {
  configurable: true,
  enumerable: true,
  get: function () {
    if (_acLegacyDirty) return true;
    for (var k in _acDirtyScopes) {
      if (_acDirtyScopes[k]) return true;
    }
    return false;
  },
  set: function (v) {
    _acLegacyDirty = !!v;
    if (!v) _acDirtyScopes = Object.create(null);
  }
});
window.Autocrank.dirtyScope = function (id, isDirty) {
  if (!id) return;
  if (isDirty) _acDirtyScopes[id] = true;
  else delete _acDirtyScopes[id];
};
window.Autocrank.clearAllDirtyScopes = function () {
  _acLegacyDirty = false;
  _acDirtyScopes = Object.create(null);
};
window.addEventListener("beforeunload", function (e) {
  if (window.Autocrank.dirty) {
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
  if (typeof window.Autocrank.busyStart === "function") window.Autocrank.busyStart();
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
      if (typeof window.Autocrank.busyEnd === "function") window.Autocrank.busyEnd();
      if (res.ok && res.body && res.body.ok && res.body.redirect) {
        window.Autocrank.clearAllDirtyScopes();
        if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
        var nextUrl = new URL(res.body.redirect, location.href);
        if (nextUrl.origin === location.origin && nextUrl.pathname === location.pathname && nextUrl.search === location.search) {
          if (nextUrl.hash !== location.hash) location.hash = nextUrl.hash;
          location.reload();
        } else {
          location.assign(res.body.redirect);
        }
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
      if (typeof window.Autocrank.busyEnd === "function") window.Autocrank.busyEnd();
      submitBtns.forEach(function (b) { b.disabled = false; });
      showInlineSaveError(form, "Save failed: " + (err && err.message ? err.message : String(err)));
    });
}

document.addEventListener("input", function (e) {
  if (e.target && e.target.closest) {
    if (e.target.closest("[data-no-dirty]")) return;
    var f = e.target.closest("form[method='post']");
    if (f && !f.hasAttribute("data-no-dirty")) {
      window.Autocrank.dirtyScope(f.getAttribute("data-dirty-scope") || "core-form", true);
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
  if (form.getAttribute("data-js-submit") === "1") {
    return;
  }
  if (form.getAttribute("data-save-form") === "1") {
    window.Autocrank.clearAllDirtyScopes();
    return;
  }
  if (
    window.Autocrank.dirty
    && (!form.target || form.target === "_self")
    && form.dataset.confirmed !== "1"
  ) {
    if (!window.confirm("You have unsaved edits on this page. Submitting will discard them. Continue?")) {
      e.preventDefault();
      return;
    }
  }
  window.Autocrank.clearAllDirtyScopes();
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
        if (!saveForms[si].closest("[hidden]") && !saveForms[si].closest("dialog:not([open])") && !saveForms[si].closest("[data-no-dirty]")) {
          form = saveForms[si];
          break;
        }
      }
    }
    if (form) {
      e.preventDefault();
      if (typeof form.requestSubmit === "function") form.requestSubmit();
      else {
        window.Autocrank.clearAllDirtyScopes();
        if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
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

  if (window.Autocrank.crankInit) {
    var handoff = window.Autocrank.crankInit;
    window.Autocrank.crankInit = null;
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

  window.Autocrank.busyNav = function () {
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

  window.Autocrank.busyStart = function () {
    busyCount++;
    if (reducedMotion()) return;
    if (busyTimer || (root.classList.contains("is-busy") && !isFinishing)) return;
    busyTimer = setTimeout(function () {
      busyTimer = null;
      if (busyCount > 0) engageInfiniteSpin();
    }, DELAY_MS);
  };

  window.Autocrank.busyEnd = function () {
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
  document.addEventListener("submit", function (ev) {
    if (!ev.defaultPrevented && ev.target && ev.target.tagName === "FORM") {
      if (ev.target.getAttribute && ev.target.getAttribute("data-js-submit") === "1") return;
      if (ev.target.target && ev.target.target !== "_self") return;
      window.Autocrank.busyNav();
    }
  });
})();

document.addEventListener("toggle", function (e) {
  var d = e.target;
  if (!d || d.tagName !== "DETAILS" || !d.open) return;
  if (d.dataset && d.dataset.acMathDone !== "1") {
    d.dataset.acMathDone = "1";
    renderAutocrankMath(d);
  }
  if (!d.classList || !d.classList.contains("pdf-drawer")) return;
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

document.addEventListener("DOMContentLoaded", function () {
  if (document.getElementById("ms-paper-doc")) {
    var msHdr = document.getElementById("ms-paper-header");
    var msRight = document.getElementById("ms-right");
    if (msHdr) renderAutocrankMath(msHdr);
    if (msRight) renderAutocrankMath(msRight);
  } else if (!document.getElementById("lib-app") && !document.getElementById("conv-ledger-data") && !document.getElementById("cb-board-data")) {
    renderAutocrankMath(document.body);
  }
  initDragSashes();
  var isHalfScreen = window.innerWidth <= 1200 && window.innerWidth > 820;
  var shell = document.querySelector(".shell-3col");
  if (shell) {
    var defaultHideRight = shell.getAttribute("data-default-hide-right") === "1";
    if (isHalfScreen) {
      applyRailState("left", true, false);
      applyRailState("right", defaultHideRight, false);
    } else {
      try {
        applyRailState("left", localStorage.getItem("autocrank_hide_left") === "1", false);
        applyRailState("right", defaultHideRight ? true : (localStorage.getItem("autocrank_hide_right") === "1"), false);
      } catch (_) {
        applyRailState("left", false, false);
        applyRailState("right", defaultHideRight, false);
      }
    }
  }
  ["left", "right"].forEach(function (s) {
    document.documentElement.removeAttribute("data-boot-hide-" + s);
  });
  window.Autocrank.initJobLiveStream = function (preEl, opts) {
    var pre = preEl || document.getElementById("job-live-log") || document.getElementById("note-job-log");
    if (!pre || typeof EventSource !== "function") return null;
    var cfg = opts || {};
    var streamUrl = cfg.streamUrl || pre.getAttribute("data-job-stream-url");
    if (!streamUrl) return null;
    var isNote = pre.id === "note-job-log";
    var st = cfg.statusEl || document.getElementById(isNote ? "note-job-status" : "job-live-status");
    var refBtn = cfg.refreshEl || document.getElementById(isNote ? "note-job-refresh" : "job-live-refresh");
    var cancelBtn = cfg.cancelEl !== undefined ? cfg.cancelEl : (isNote ? null : document.getElementById("job-live-cancel"));
    var autoRefresh = cfg.autoRefresh !== undefined ? !!cfg.autoRefresh : (pre.getAttribute("data-job-auto-refresh") === "1");
    var redirectUrl = cfg.redirectUrl !== undefined ? cfg.redirectUrl : (pre.getAttribute("data-job-redirect-url") || "");
    var clearPlaceholder = cfg.clearPlaceholder !== undefined ? !!cfg.clearPlaceholder : (pre.getAttribute("data-job-clear-placeholder") === "1");
    if (cancelBtn && !cancelBtn.dataset.jobCancelBound) {
      cancelBtn.dataset.jobCancelBound = "1";
      cancelBtn.addEventListener("click", function () {
        var cancelUrl = cancelBtn.getAttribute("data-job-cancel-url");
        if (!cancelUrl || cancelBtn.disabled) return;
        cancelBtn.disabled = true;
        cancelBtn.textContent = "Cancelling...";
        if (st) st.textContent = "Cancelling...";
        fetch(cancelUrl, {
          method: "POST",
          headers: { "X-Autocrank-Csrf": window.Autocrank.csrf || "" }
        })
          .then(function (r) {
            return r.json().catch(function () { return {}; }).then(function (body) {
              return { ok: r.ok, status: r.status, body: body };
            });
          })
          .then(function (res) {
            if (!res.ok) {
              cancelBtn.disabled = false;
              cancelBtn.textContent = "Cancel";
              if (st) st.textContent = (res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")");
            }
          })
          .catch(function () {
            cancelBtn.disabled = false;
            cancelBtn.textContent = "Cancel";
            if (st) st.textContent = "Cancel request failed";
          });
      });
    }
    var handle = window.Autocrank.dom.streamJob(pre, {
      streamUrl: streamUrl,
      clearOnFirst: clearPlaceholder,
      stickToBottom: false,
      localOnly: !!cfg.localOnly,
      onDone: function (line, wasCancelled) {
        if (cancelBtn) cancelBtn.hidden = true;
        if (refBtn) refBtn.hidden = false;
        var doneLabel = wasCancelled ? "Cancelled" : "Finished";
        if (typeof cfg.onDone === "function") {
          if (st) st.textContent = doneLabel;
          cfg.onDone(line, wasCancelled);
          return;
        }
        if (autoRefresh && redirectUrl) {
          if (window.Autocrank.dirty) {
            if (st) st.textContent = doneLabel + " (unsaved edits; refresh when ready)";
          } else {
            if (st) st.textContent = doneLabel + ", refreshing...";
            window.Autocrank.jobRedirectTimer = setTimeout(function () {
              window.Autocrank.jobRedirectTimer = null;
              if (window.Autocrank.dirty) {
                if (st) st.textContent = doneLabel + " (unsaved edits; refresh when ready)";
                return;
              }
              window.location = redirectUrl;
            }, 800);
          }
        } else if (st) {
          st.textContent = doneLabel;
        }
      },
      onError: function (line, hadNoMsg) {
        if (cancelBtn) cancelBtn.hidden = true;
        if (hadNoMsg && clearPlaceholder) pre.textContent = "Stream unavailable or expired.\n";
        if (line === "[error] stream closed") {
          if (st && (st.textContent === "Running..." || st.textContent === "Running\u2026")) {
            st.textContent = "Stream closed";
          }
        } else if (st) {
          st.textContent = "Failed";
        }
        if (refBtn) refBtn.hidden = false;
        if (typeof cfg.onError === "function") cfg.onError(line);
      },
    });
    return handle ? handle.es : null;
  };

  if (document.getElementById("job-live-log") || document.getElementById("note-job-log")) {
    window.Autocrank.initJobLiveStream();
  }

  var staticPage = document.querySelector(".cm-static-page");
  if (staticPage) {
    staticPage.addEventListener("click", function (ev) {
      var tab = ev.target && ev.target.closest && ev.target.closest("[data-cm-tab]");
      if (tab) {
        var name = tab.getAttribute("data-cm-tab");
        staticPage.querySelectorAll("[data-cm-tab]").forEach(function (b) {
          var on = b.getAttribute("data-cm-tab") === name;
          b.classList.toggle("is-active", on);
          b.setAttribute("aria-selected", on ? "true" : "false");
        });
        staticPage.querySelectorAll("[data-cm-panel]").forEach(function (p) {
          p.hidden = p.getAttribute("data-cm-panel") !== name;
        });
        return;
      }
      var more = ev.target && ev.target.closest && ev.target.closest("[data-cm-more]");
      if (more) {
        var gid = more.getAttribute("data-cm-more");
        staticPage.querySelectorAll('[data-cm-extra="' + gid + '"]').forEach(function (x) { x.hidden = false; });
        more.remove();
      }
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

  // KaTeX symbol provenance hover popover & spool wikilink preview popover.
  var symPop = null;
  var symHideTimer = null;
  var spoolItemCache = Object.create(null);

  function ensureSymPop() {
    if (!symPop) {
      symPop = document.createElement("div");
      symPop.className = "ac-sym-pop";
      symPop.setAttribute("role", "tooltip");
      symPop.hidden = true;
      symPop.addEventListener("mouseenter", function () {
        if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
      });
      symPop.addEventListener("mouseleave", function () {
        symPop.hidden = true;
      });
      document.body.appendChild(symPop);
    }
    return symPop;
  }

  function positionSymPop(el, pop) {
    var r = el.getBoundingClientRect();
    var vw = window.innerWidth || 1280;
    var left = Math.max(10, Math.min(r.left, vw - 330));
    var top = r.bottom + 6;
    if (top + 130 > (window.innerHeight || 800)) top = Math.max(10, r.top - 120);
    pop.style.left = Math.round(left) + "px";
    pop.style.top = Math.round(top) + "px";
  }

  document.addEventListener("mouseover", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    var esc = (window.Autocrank.dom && window.Autocrank.dom.esc) || function (s) { return String(s || ""); };

    var spoolA = t.closest("a.wikilink[data-spool-ref]");
    if (spoolA && !spoolA.closest("#lib-spools-detail")) {
      var refStr = spoolA.getAttribute("data-spool-ref");
      if (!refStr) return;
      if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
      var pop = ensureSymPop();
      var spoolDlgHost = spoolA.closest && spoolA.closest("dialog[open]");
      var spoolWantParent = spoolDlgHost || document.body;
      if (pop.parentNode !== spoolWantParent) spoolWantParent.appendChild(pop);
      var showItem = function (d) {
        pop.innerHTML = '<div class="mono small muted">' + esc(d.ref) + " &middot; " + esc(d.kind || "spool") + "</div>"
          + '<div class="ac-sym-pop-title">' + esc(d.title || d.ref) + "</div>"
          + (d.statement_html ? ('<div class="ac-sym-pop-body">' + d.statement_html + "</div>") : "")
          + '<div class="small muted"><a href="/library/' + esc(d.ref) + '">Open in Library &rarr;</a></div>';
        pop.hidden = false;
        positionSymPop(spoolA, pop);
        if (typeof window.Autocrank.renderMath === "function") {
          var spoolMacros = {};
          var syms = (d && d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
          syms.forEach(function (s) { if (s && s.stem && s.tex) spoolMacros["\\" + s.stem] = s.tex; });
          window.Autocrank.renderMath(pop, spoolMacros);
        }
      };
      if (spoolItemCache[refStr]) { showItem(spoolItemCache[refStr]); return; }
      fetch("/api/spools/item?peek=1&ref=" + encodeURIComponent(refStr))
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (d) {
          if (d) { spoolItemCache[refStr] = d; showItem(d); }
        }).catch(function () {});
      return;
    }

    var kEl = t.closest(".katex");
    if (kEl) {
      var origins = (window.Autocrank.shellConfig && window.Autocrank.shellConfig.symbolOrigins) || {};
      var keys = Object.keys(origins);
      if (!keys.length) return;
      var ann = kEl.querySelector('annotation[encoding="application/x-tex"]');
      if (!ann) return;
      var rawTex = ann.textContent || "";
      var matched = [];
      for (var i = 0; i < keys.length; i++) {
        var cmd = keys[i];
        var entry = origins[cmd];
        if (!entry || typeof entry !== "object") continue;
        var escCmd = cmd.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        if (new RegExp(escCmd + "(?![A-Za-z])").test(rawTex)) matched.push(entry);
      }
      if (!matched.length) return;
      if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
      var pop2 = ensureSymPop();
      var dlgHost = kEl.closest && kEl.closest("dialog[open]");
      var wantParent = dlgHost || document.body;
      if (pop2.parentNode !== wantParent) wantParent.appendChild(pop2);
      pop2.innerHTML = matched.slice(0, 3).map(function (m) {
        return '<div class="ac-sym-pop-row">'
          + '<span class="mono">\\' + esc(m.key) + "</span> "
          + '<span>' + esc(m.definition || m.tex) + "</span>"
          + (m.origin ? (' <span class="mono small muted">(' + esc(m.origin) + ")</span>") : "")
          + "</div>";
      }).join("");
      pop2.hidden = false;
      positionSymPop(kEl, pop2);
    }
  });

  document.addEventListener("mouseout", function (ev) {
    if (!symPop || symPop.hidden) return;
    var rel = ev.relatedTarget;
    if (rel && (rel === symPop || (symPop.contains && symPop.contains(rel)))) return;
    if (ev.target && ev.target.closest && (ev.target.closest(".katex") || ev.target.closest("a.wikilink[data-spool-ref]"))) {
      symHideTimer = setTimeout(function () { if (symPop) symPop.hidden = true; }, 180);
    }
  });
});
