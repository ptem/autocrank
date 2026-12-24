window.Autocrank.syncTopbarThread = function (target) {
  if (!target || !document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return false;
  var sel = document.querySelector('header.topbar select[data-switch-thread="1"]');
  if (!sel) return false;
  var valid = Array.from(sel.options).some(function (o) { return o.value === target; });
  if (!valid) return false;
  try { sessionStorage.setItem("autocrank_last_thread", target); } catch (_) {}
  var enc = encodeURIComponent(target);
  sel.value = target;
  sel.setAttribute("data-prev-thread", target);
  Array.from(sel.options).forEach(function (o) { o.defaultSelected = o.value === target; });
  var selOpt = sel.options[sel.selectedIndex];
  var modeEl = document.querySelector("header.topbar .topbar-meta > span:first-child");
  if (selOpt && modeEl && selOpt.getAttribute("data-mode")) {
    modeEl.textContent = selOpt.getAttribute("data-mode");
  }
  var brand = document.querySelector("header.topbar a.brand");
  if (brand) brand.setAttribute("href", "/t/" + enc + "/graph");
  document.querySelectorAll("header.topbar nav.nav a").forEach(function (a) {
    var href = a.getAttribute("href") || "";
    if (/^\/t\/[^\/]+$/.test(href)) a.setAttribute("href", "/t/" + enc);
    else if (/^\/t\/[^\/]+\/notes$/.test(href)) a.setAttribute("href", "/t/" + enc + "/notes");
    else if (/^\/t\/[^\/]+\/graph$/.test(href)) a.setAttribute("href", "/t/" + enc + "/graph");
    else if (/^\/t\/[^\/]+\/ledger$/.test(href)) a.setAttribute("href", "/t/" + enc + "/ledger");
    else if (/^\/library(\?|$)/.test(href)) a.setAttribute("href", "/library?t=" + enc);
    else if (/^\/manuscript(\/|\?|$)/.test(href)) a.setAttribute("href", "/manuscript?t=" + enc);
    else if (/^\/sync(\?|$)/.test(href)) a.setAttribute("href", "/sync?t=" + enc);
  });
  document.querySelectorAll("header.topbar .topbar-right a").forEach(function (a) {
    var href = a.getAttribute("href") || "";
    if (/^\/stats(\?|$)/.test(href)) a.setAttribute("href", "/stats?t=" + enc);
    else if (/^\/settings(\?|$)/.test(href)) a.setAttribute("href", "/settings?t=" + enc);
  });
  var swarmOpen = document.getElementById("swarm-strip-open");
  if (swarmOpen) swarmOpen.setAttribute("href", "/t/" + enc + "/graph");
  if (typeof window.Autocrank.syncBoardScope === "function") {
    window.Autocrank.syncBoardScope();
  }
  return true;
};

window.Autocrank.syncLibraryThread = function () {
  if (!document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return;
  if (!/^\/library(\/|$)/.test(location.pathname)) return;
  var urlT = null;
  try { urlT = new URLSearchParams(location.search || "").get("t"); } catch (_) {}
  var saved = null;
  try { saved = sessionStorage.getItem("autocrank_last_thread"); } catch (_) {}
  var target = (!window.Autocrank.libUrlSynced && urlT) ? urlT : (saved || urlT);
  window.Autocrank.libUrlSynced = true;
  if (!window.Autocrank.syncTopbarThread(target)) return;
  var enc = encodeURIComponent(target);
  if (urlT && urlT !== target && window.history && typeof window.history.replaceState === "function") {
    try {
      var u = new URL(location.href);
      u.searchParams.set("t", target);
      window.history.replaceState(window.history.state, "", u.pathname + u.search + u.hash);
    } catch (_) {}
  }
  document.querySelectorAll("input.js-active-thread").forEach(function (inp) {
    inp.value = target;
  });
  if (typeof window.Autocrank.onLibraryThreadChange === "function") {
    window.Autocrank.onLibraryThreadChange(target);
  }
};

window.Autocrank.syncBoardScope = function () {
  if (!document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return;
  var sel = document.querySelector('header.topbar select[data-switch-thread="1"]');
  if (!sel || sel.options.length <= 1) return;
  var p = location.pathname || "";
  try {
    if (p === "/graph/map" || p === "/graph/map/") {
      localStorage.setItem("autocrank_board_scope", "map");
    } else if (p === "/graph" || p === "/graph/") {
      localStorage.setItem("autocrank_board_scope", "active");
      localStorage.setItem("autocrank_board_active_qs", location.search || "");
    } else if (/^\/t\/[^\/]+\/graph\/?$/.test(p)) {
      localStorage.setItem("autocrank_board_scope", "this");
    }
  } catch (_) {}

  var scope = "this";
  var activeQs = "";
  try {
    scope = localStorage.getItem("autocrank_board_scope") || "this";
    activeQs = localStorage.getItem("autocrank_board_active_qs") || "";
  } catch (_) {}

  var curThread = sel.value || "";
  var boardLink = document.querySelector('header.topbar nav.nav a[data-nav="board"]');
  if (!boardLink) return;
  if (scope === "map") {
    boardLink.setAttribute(
      "href",
      curThread ? "/graph/map?thread=" + encodeURIComponent(curThread) : "/graph/map"
    );
  } else if (scope === "active") {
    var qs = activeQs && activeQs.charAt(0) === "?" ? activeQs : "";
    boardLink.setAttribute("href", "/graph" + qs);
  } else if (curThread) {
    boardLink.setAttribute("href", "/t/" + encodeURIComponent(curThread) + "/graph");
  }
};

window.Autocrank.switchThread = function (sel) {
  if (!sel || !sel.value) return;
  var next = sel.value;
  var curOpt = sel.querySelector("option[selected]");
  var prev = sel.getAttribute("data-prev-thread") || (curOpt ? curOpt.value : "");
  var enc = encodeURIComponent(next);
  var activeTab = sel.getAttribute("data-active-tab") || "";
  var isStatic = !!(document.body && document.body.hasAttribute("data-static-export")) || location.protocol === "file:";
  var p = location.pathname || "";

  if (window.Autocrank.dirty) {
    if (!window.confirm("You have unsaved edits. Discard them and switch threads?")) {
      if (prev) sel.value = prev;
      return;
    }
    window.Autocrank.clearAllDirtyScopes();
  }

  sel.setAttribute("data-prev-thread", next);
  if ((activeTab === "library" || /^\/library(\/|$)/.test(p)) && !isStatic && typeof window.Autocrank.syncLibraryThread === "function") {
    try { sessionStorage.setItem("autocrank_last_thread", next); } catch (_) {}
    window.Autocrank.syncLibraryThread();
    return;
  }

  if (!isStatic) {
    try { sessionStorage.setItem("autocrank_last_thread", next); } catch (_) {}
  }

  var dest;
  if (isStatic) {
    var pref = sel.getAttribute("data-static-prefix") || "";
    if (activeTab === "graph") dest = pref + "t/" + enc + "/graph/index.html";
    else if (activeTab === "ledger") dest = pref + "t/" + enc + "/ledger/index.html";
    else if ((activeTab === "lab" || /\/notes(\/|$)/.test(p)) && document.querySelector('header.topbar nav.nav a[href*="/notes"]')) dest = pref + "t/" + enc + "/notes/index.html";
    else dest = pref + "t/" + enc + "/graph/index.html";
  } else if (p === "/graph/map" || p === "/graph/map/") {
    dest = "/graph/map?thread=" + enc;
  } else if (activeTab === "graph" || p === "/graph" || /^\/t\/[^\/]+\/graph\/?$/.test(p)) {
    dest = "/t/" + enc + "/graph";
  } else if (activeTab === "ledger" || /^\/t\/[^\/]+\/ledger\/?$/.test(p)) {
    dest = "/t/" + enc + "/ledger";
  } else if (activeTab === "lab" || /^\/t\/[^\/]+\/notes\/?$/.test(p)) {
    dest = "/t/" + enc + "/notes";
  } else if (/^\/t\/[^\/]+\/routes\/?$/.test(p)) {
    dest = "/t/" + enc + "/graph";
  } else if (activeTab === "manuscript" || /^\/manuscript(\/|$)/.test(p)) {
    var msp = new URLSearchParams(location.search || "");
    msp.set("t", next);
    msp.delete("msg");
    msp.delete("err");
    dest = p + "?" + msp.toString() + (location.hash || "");
  } else if (activeTab === "settings" || activeTab === "stats" || activeTab === "sync" || /^\/(settings|stats|sync)\/?$/.test(p)) {
    var sp = new URLSearchParams(location.search || "");
    sp.set("t", next);
    sp.delete("msg");
    sp.delete("err");
    dest = p + "?" + sp.toString() + (location.hash || "");
  } else {
    dest = "/t/" + enc + "/graph";
  }

  if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
  window.location = dest;
};

document.addEventListener("DOMContentLoaded", function () {
  if (document.body && !document.body.hasAttribute("data-static-export") && location.protocol !== "file:") {
    var tm = location.pathname.match(/^\/t\/([^\/]+)/);
    if (tm && tm[1]) {
      try { sessionStorage.setItem("autocrank_last_thread", decodeURIComponent(tm[1])); } catch (_) {}
    } else {
      var spInit = new URLSearchParams(location.search || "");
      var qt = spInit.get("t") || spInit.get("thread");
      if (qt) {
        try { sessionStorage.setItem("autocrank_last_thread", qt); } catch (_) {}
      }
      window.Autocrank.syncLibraryThread();
    }
    window.Autocrank.syncBoardScope();
  }

  var cfg = window.Autocrank.shellConfig || {};
  if (cfg.liveSync && typeof fetch === "function" && location.protocol !== "file:") {
    var lastFp = null;
    var pollTimer = null;
    window.Autocrank.pendingReload = false;
    function isSwarmLogOpen() {
      var sp = document.getElementById("cb-swarm-log-pane");
      var sd = document.getElementById("cb-swarm-drawer");
      return !!(sp && !sp.hidden && !(sd && sd.hidden));
    }
    function getJobLogEl() {
      return document.getElementById("job-live-log") || document.getElementById("note-job-log");
    }
    function hasActiveJobLog() {
      if (!getJobLogEl()) return false;
      var es = window.Autocrank.jobES;
      return !!(es && es.readyState !== 2);
    }
    function isLibTreeEditing() {
      return typeof window.Autocrank.isLibTreeEditing === "function" && window.Autocrank.isLibTreeEditing();
    }
    function isTypingInput(el) {
      if (window.Autocrank.dom && window.Autocrank.dom.isTypingInput) {
        return window.Autocrank.dom.isTypingInput(el);
      }
      if (!el) return false;
      var tag = el.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
    }
    function checkWorkspaceVersion() {
      if (document.visibilityState === "hidden") return;
      var openDialogNow = document.querySelector("dialog[open]");
      if (window.Autocrank.pendingReload && !openDialogNow && !isSwarmLogOpen() && !getJobLogEl() && !isLibTreeEditing()) {
        var typingNow = isTypingInput(document.activeElement);
        var openPopNow = document.querySelector("details.pop-wrap[open]");
        if (!window.Autocrank.dirty && !typingNow && !openPopNow) {
          window.Autocrank.pendingReload = false;
          if (typeof window.Autocrank.softRefreshLab === "function" && window.Autocrank.softRefreshLab()) {
            return;
          }
          if (typeof window.Autocrank.softRefreshLibrary === "function" && window.Autocrank.softRefreshLibrary()) {
            return;
          }
          if (typeof window.Autocrank.softRefreshManuscript === "function" && window.Autocrank.softRefreshManuscript()) {
            return;
          }
          if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
          reloadPreservingScroll();
          return;
        }
      }
      fetch("/api/version", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.text() : null; })
        .then(function (fp) {
          if (!fp) return;
          if (lastFp === null) { lastFp = fp; return; }
          if (fp !== lastFp) {
            lastFp = fp;
            var typing = isTypingInput(document.activeElement);
            var openPop = document.querySelector("details.pop-wrap[open]");
            var openDialog = document.querySelector("dialog[open]");
            if (hasActiveJobLog()) {
              return;
            } else if (getJobLogEl()) {
              var jb = document.getElementById("sync-banner");
              if (jb) jb.classList.add("visible");
              else window.Autocrank.pendingReload = true;
            } else if (openDialog || isSwarmLogOpen() || isLibTreeEditing()) {
              window.Autocrank.pendingReload = true;
            } else if (window.Autocrank.dirty || typing || openPop) {
              if (typeof window.Autocrank.softRefreshLab === "function") {
                window.Autocrank.softRefreshLab();
              } else {
                var b = document.getElementById("sync-banner");
                if (b) b.classList.add("visible");
                else window.Autocrank.pendingReload = true;
              }
            } else {
              if (typeof window.Autocrank.softRefreshLab === "function" && window.Autocrank.softRefreshLab()) {
                return;
              }
              if (typeof window.Autocrank.softRefreshLibrary === "function" && window.Autocrank.softRefreshLibrary()) {
                return;
              }
              if (typeof window.Autocrank.softRefreshManuscript === "function" && window.Autocrank.softRefreshManuscript()) {
                return;
              }
              if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
              reloadPreservingScroll();
            }
          }
        })
        .catch(function () {});
    }
    window.Autocrank.ackWorkspaceVersion = function () {
      fetch("/api/version", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.text() : null; })
        .then(function (fp) { if (fp) lastFp = fp; })
        .catch(function () {});
    };
    window.Autocrank.ensureLiveSync = function () {
      if (!pollTimer) {
        checkWorkspaceVersion();
        pollTimer = setInterval(checkWorkspaceVersion, 2000);
      }
    };
    window.Autocrank.ensureLiveSync();
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") checkWorkspaceVersion();
    });
  }
});

(function () {
  function isStaticOrFile() {
    return !document.body
      || document.body.hasAttribute("data-static-export")
      || location.protocol === "file:"
      || typeof fetch !== "function"
      || !window.history
      || typeof window.history.pushState !== "function";
  }

  function isMountedLibraryUrl(url) {
    return !!(
      document.querySelector('[data-lib-root="1"]')
      && /^\/library(\/|$)/.test(url.pathname)
      && url.pathname.indexOf("/library/pdf/") !== 0
    );
  }

  var lastPathSearch = location.pathname + location.search;
  var lastHref = location.href;
  window.Autocrank.syncNavUrl = function () {
    lastPathSearch = location.pathname + location.search;
    lastHref = location.href;
  };
  window.addEventListener("hashchange", function () {
    lastHref = location.href;
  });

  // Listen on window in the bubble phase so document-level feature handlers
  // (card-modal.js, etc.) run first and set defaultPrevented.
  window.addEventListener("click", function (ev) {
    if (ev.defaultPrevented || ev.button !== 0 || ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) {
      return;
    }
    var a = ev.target && ev.target.closest ? ev.target.closest("a[href]") : null;
    if (!a) return;
    if ((a.target && a.target !== "_self") || a.hasAttribute("download")) {
      return;
    }
    var url;
    try { url = new URL(a.href, location.href); } catch (_) { return; }
    if (url.origin !== location.origin) return;

    if (a.hasAttribute("data-settings-trigger") || a.hasAttribute("data-settings-open")) {
      if (typeof window.Autocrank.openSettingsOverlay === "function") {
        ev.preventDefault();
        window.Autocrank.openSettingsOverlay(a);
        return;
      }
      var sUrl = window.Autocrank.shellConfig && window.Autocrank.shellConfig.settingsJsUrl;
      if (sUrl && document.getElementById("settings-dialog")) {
        ev.preventDefault();
        var pending = window.Autocrank.settingsJsPromise;
        if (!pending) {
          pending = window.Autocrank.settingsJsPromise = new Promise(function (resolve, reject) {
            var sc = document.createElement("script");
            sc.src = sUrl;
            sc.onload = resolve;
            sc.onerror = reject;
            document.head.appendChild(sc);
          });
        }
        pending.then(function () {
          if (typeof window.Autocrank.openSettingsOverlay === "function") {
            window.Autocrank.openSettingsOverlay(a);
          } else {
            location.assign(a.href);
          }
        }).catch(function () {
          location.assign(a.href);
        });
        return;
      }
    }

    var samePathSearch = url.pathname + url.search === location.pathname + location.search;
    if (!samePathSearch && window.Autocrank.dirty) {
      if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
        ev.preventDefault();
        return;
      }
      window.Autocrank.clearAllDirtyScopes();
    }

    if (
      !isStaticOrFile()
      && !isMountedLibraryUrl(url)
      && /^\/library(\/|$)/.test(url.pathname)
      && url.pathname.indexOf("/library/pdf/") !== 0
      && !url.searchParams.has("t")
    ) {
      var tSel = document.querySelector('header.topbar select[data-switch-thread="1"]');
      var libT = (tSel && tSel.value) ? tSel.value : "";
      if (!libT) {
        try { libT = sessionStorage.getItem("autocrank_last_thread") || ""; } catch (_) {}
      }
      if (libT) {
        url.searchParams.set("t", libT);
        ev.preventDefault();
        if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
        location.assign(url.pathname + url.search + (url.hash || ""));
        return;
      }
    }
    if (!samePathSearch && typeof window.Autocrank.busyNav === "function") {
      window.Autocrank.busyNav();
    }
  });

  window.addEventListener("popstate", function () {
    if (isStaticOrFile()) return;
    var url;
    try { url = new URL(location.href); } catch (_) { return; }
    var nextPathSearch = url.pathname + url.search;
    if (nextPathSearch === lastPathSearch) {
      lastHref = location.href;
      return;
    }
    if (window.Autocrank.dirty) {
      if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
        try { history.pushState(null, "", lastHref); } catch (_) {}
        return;
      }
      window.Autocrank.clearAllDirtyScopes();
    }
    lastPathSearch = nextPathSearch;
    lastHref = location.href;
    if (isMountedLibraryUrl(url)) {
      return;
    }
    if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
    location.reload();
  });
})();
