window.autocrankSyncTopbarThread = function (target) {
  if (!target || !document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return false;
  var sel = document.querySelector('header.topbar select[aria-label="Select thread"]');
  if (!sel) return false;
  var valid = Array.from(sel.options).some(function (o) { return o.value === target; });
  if (!valid) return false;
  try { sessionStorage.setItem("autocrank_last_thread", target); } catch (_) {}
  var enc = encodeURIComponent(target);
  sel.value = target;
  var selOpt = sel.options[sel.selectedIndex];
  var modeEl = document.querySelector("header.topbar .topbar-meta > span:first-child");
  if (selOpt && modeEl && selOpt.getAttribute("data-mode")) {
    modeEl.textContent = selOpt.getAttribute("data-mode");
  }
  var brand = document.querySelector("header.topbar a.brand");
  if (brand) brand.setAttribute("href", "/t/" + enc);
  document.querySelectorAll("header.topbar nav.nav a").forEach(function (a) {
    var href = a.getAttribute("href") || "";
    if (/^\/t\/[^\/]+$/.test(href)) a.setAttribute("href", "/t/" + enc);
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
  if (typeof window.autocrankSyncBoardScope === "function") {
    window.autocrankSyncBoardScope();
  }
  return true;
};

window.autocrankSyncLibraryThread = function () {
  if (!document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return;
  if (!/^\/library(\/|$)/.test(location.pathname)) return;
  var urlT = null;
  try { urlT = new URLSearchParams(location.search || "").get("t"); } catch (_) {}
  var saved = null;
  try { saved = sessionStorage.getItem("autocrank_last_thread"); } catch (_) {}
  var target = (!window.__autocrankLibUrlSynced && urlT) ? urlT : (saved || urlT);
  window.__autocrankLibUrlSynced = true;
  if (!window.autocrankSyncTopbarThread(target)) return;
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
  document.querySelectorAll("textarea[hx-post]").forEach(function (ta) {
    var hp = ta.getAttribute("hx-post") || "";
    var nextHp = "/t/" + enc + "/api/preview-excerpt";
    if (/^\/t\/[^\/]+\/api\/preview-excerpt$/.test(hp) && hp !== nextHp) {
      ta.setAttribute("hx-post", nextHp);
      if (window.htmx && typeof window.htmx.process === "function") window.htmx.process(ta);
    }
  });
};

window.autocrankSyncBoardScope = function () {
  if (!document.body || document.body.hasAttribute("data-static-export") || location.protocol === "file:") return;
  var sel = document.querySelector('header.topbar select[aria-label="Select thread"]');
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

window.autocrankSwitchThread = function (sel) {
  if (!sel || !sel.value) return;
  var next = sel.value;
  var enc = encodeURIComponent(next);
  var activeTab = sel.getAttribute("data-active-tab") || "";
  var isStatic = !!(document.body && document.body.hasAttribute("data-static-export")) || location.protocol === "file:";
  var p = location.pathname || "";

  if ((activeTab === "library" || /^\/library(\/|$)/.test(p)) && !isStatic && typeof window.autocrankSyncLibraryThread === "function") {
    try { sessionStorage.setItem("autocrank_last_thread", next); } catch (_) {}
    window.autocrankSyncLibraryThread();
    return;
  }

  if (window.AUTOCRANK_DIRTY) {
    if (!window.confirm("You have unsaved edits. Discard them and switch threads?")) {
      var curOpt = sel.querySelector("option[selected]");
      if (curOpt) sel.value = curOpt.value;
      return;
    }
    window.AUTOCRANK_DIRTY = false;
  }

  if (!isStatic) {
    try { sessionStorage.setItem("autocrank_last_thread", next); } catch (_) {}
  }

  var dest;
  if (isStatic) {
    var pref = sel.getAttribute("data-static-prefix") || "";
    if (activeTab === "graph") dest = pref + "t/" + enc + "/graph/index.html";
    else if (activeTab === "ledger") dest = pref + "t/" + enc + "/ledger/index.html";
    else if (/\/notes(\/|$)/.test(p)) dest = pref + "t/" + enc + "/notes/index.html";
    else dest = pref + "t/" + enc + "/index.html";
  } else if (p === "/graph/map" || p === "/graph/map/") {
    dest = "/graph/map?thread=" + enc;
  } else if (activeTab === "graph" || p === "/graph" || /^\/t\/[^\/]+\/graph\/?$/.test(p)) {
    dest = "/t/" + enc + "/graph";
  } else if (activeTab === "ledger" || /^\/t\/[^\/]+\/ledger\/?$/.test(p)) {
    dest = "/t/" + enc + "/ledger";
  } else if (/^\/t\/[^\/]+\/notes\/?$/.test(p)) {
    dest = "/t/" + enc + "/notes";
  } else if (/^\/t\/[^\/]+\/routes\/?$/.test(p)) {
    dest = "/t/" + enc + "/routes";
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
    dest = "/t/" + enc;
  }

  if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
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
      window.autocrankSyncLibraryThread();
    }
    window.autocrankSyncBoardScope();
  }

  var cfg = window.__autocrankShellConfig || {};
  if (cfg.liveSync && typeof fetch === "function" && location.protocol !== "file:") {
    var lastFp = null;
    var pollTimer = null;
    window.__autocrankPendingReload = false;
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
      var es = window.__autocrankJobES;
      return !!(es && es.readyState !== 2);
    }
    function isLibTreeEditing() {
      return typeof window.__autocrankIsLibTreeEditing === "function" && window.__autocrankIsLibTreeEditing();
    }
    function isTypingInput(el) {
      if (!el) return false;
      var tag = el.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
    }
    function checkWorkspaceVersion() {
      if (document.visibilityState === "hidden") return;
      var openDialogNow = document.querySelector("dialog[open]");
      if (window.__autocrankPendingReload && !openDialogNow && !isSwarmLogOpen() && !getJobLogEl() && !isLibTreeEditing()) {
        var typingNow = isTypingInput(document.activeElement);
        var openPopNow = document.querySelector("details.pop-wrap[open]");
        if (!window.AUTOCRANK_DIRTY && !typingNow && !openPopNow) {
          window.__autocrankPendingReload = false;
          if (typeof window.autocrankSoftRefreshLibrary === "function" && window.autocrankSoftRefreshLibrary()) {
            return;
          }
          if (typeof window.autocrankSoftRefreshManuscript === "function" && window.autocrankSoftRefreshManuscript()) {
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
              else window.__autocrankPendingReload = true;
            } else if (openDialog || isSwarmLogOpen() || isLibTreeEditing()) {
              window.__autocrankPendingReload = true;
            } else if (window.AUTOCRANK_DIRTY || typing || openPop) {
              var b = document.getElementById("sync-banner");
              if (b) b.classList.add("visible");
              else window.__autocrankPendingReload = true;
            } else {
              if (typeof window.autocrankSoftRefreshLibrary === "function" && window.autocrankSoftRefreshLibrary()) {
                return;
              }
              if (typeof window.autocrankSoftRefreshManuscript === "function" && window.autocrankSoftRefreshManuscript()) {
                return;
              }
              if (pollTimer) { clearInterval(pollTimer); pollTimer = null; }
              reloadPreservingScroll();
            }
          }
        })
        .catch(function () {});
    }
    window.autocrankAckWorkspaceVersion = function () {
      fetch("/api/version", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.text() : null; })
        .then(function (fp) { if (fp) lastFp = fp; })
        .catch(function () {});
    };
    window.autocrankEnsureLiveSync = function () {
      if (!pollTimer) {
        checkWorkspaceVersion();
        pollTimer = setInterval(checkWorkspaceVersion, 2000);
      }
    };
    window.autocrankEnsureLiveSync();
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") checkWorkspaceVersion();
    });
  }
});

(function () {
  var navSeq = 0;
  var navCtrl = null;
  var pdfSwapSeq = 0;

  function isStaticOrFile() {
    return !document.body
      || document.body.hasAttribute("data-static-export")
      || location.protocol === "file:"
      || typeof fetch !== "function"
      || !window.history
      || typeof window.history.pushState !== "function";
  }

  function matchWorkbenchCard(url) {
    var wbCenter = document.getElementById("wb-center");
    var wbRight = document.getElementById("wb-right");
    var shell = document.querySelector(".shell-3col[data-wb-thread]");
    if (!wbCenter || !wbRight || !shell) return false;
    if (url.searchParams.has("job")) return false;
    var curFilter = shell.getAttribute("data-wb-filter") || "all";
    var curInactive = shell.getAttribute("data-wb-inactive") === "1";
    var nextFilter = url.searchParams.get("filter") || "all";
    var nextInactive = url.searchParams.has("inactive") && url.searchParams.get("inactive") !== "0";
    if (nextFilter !== curFilter || nextInactive !== curInactive) return false;
    var curThread = shell.getAttribute("data-wb-thread") || "";
    var m = url.pathname.match(/^\/t\/([^/]+)(?:\/c\/([^/]+))?$/);
    if (!m) return false;
    try {
      return decodeURIComponent(m[1]) === curThread;
    } catch (_) {
      return m[1] === curThread;
    }
  }

  function matchLibraryRoute(url) {
    if (!document.getElementById("lib-pane")) return false;
    var p = url.pathname;
    if (p === "/library") return true;
    if (p.indexOf("/library/pdf/") === 0) {
      return false;
    }
    return /^\/library\/[^/]+(?:\/e\/[^/]+)?$/.test(p);
  }

  function syncLibraryPdf(data, preserveScroll) {
    var bar = document.getElementById("lib-pdf-bar");
    var barTitle = document.getElementById("lib-pdf-title");
    var openLink = document.getElementById("lib-pdf-open");
    var stage = document.getElementById("lib-pdf-stage");
    var trPane = document.getElementById("lib-transcript-pane");
    var emptyBox = document.getElementById("lib-pdf-empty");
    if (!stage) return;

    var nextUrl = data.pdf_iframe_url || "";
    if (!nextUrl) {
      if (bar) bar.hidden = true;
      stage.hidden = true;
      if (trPane) {
        trPane.innerHTML = "";
        trPane.hidden = true;
      }
      if (typeof window.autocrankSyncLibRightMode === "function") {
        window.autocrankSyncLibRightMode(false, false);
      }
      if (data.mode !== "other") {
        ++pdfSwapSeq;
        stage.__pdfRevealGen = (stage.__pdfRevealGen || 0) + 1;
        stage.removeAttribute("data-pdf-ready");
        stage.innerHTML = "";
        stage.setAttribute("data-pdf-source", "");
        stage.setAttribute("data-pdf-page", "");
        stage.setAttribute("data-pdf-url", "");
      }
      if (emptyBox) {
        emptyBox.innerHTML = data.pdf_empty_html || "";
        emptyBox.hidden = false;
      }
      return;
    }

    var curSource = stage.getAttribute("data-pdf-source") || "";
    var curUrl = stage.getAttribute("data-pdf-url") || "";
    var nextSource = data.pdf_source || "";
    var sameSource = curSource && curSource === nextSource;
    var prevTrScroll = (preserveScroll && sameSource && trPane) ? trPane.scrollTop : 0;

    if (emptyBox) emptyBox.hidden = true;
    stage.hidden = false;
    if (bar) bar.hidden = false;
    if (barTitle) barTitle.textContent = data.pdf_bar_title || "Original PDF";
    if (openLink) {
      openLink.href = data.pdf_tab_url || "#";
      openLink.hidden = !data.pdf_tab_url;
    }
    var hasTr = !!(data.transcript_html && String(data.transcript_html).trim());
    if (trPane) {
      trPane.innerHTML = hasTr ? data.transcript_html : "";
      if (preserveScroll && sameSource) trPane.scrollTop = prevTrScroll;
    }
    if (typeof window.autocrankSyncLibRightMode === "function") {
      window.autocrankSyncLibRightMode(hasTr, !!(preserveScroll || sameSource));
    }

    var nextPage = data.pdf_page != null ? String(data.pdf_page) : "";
    var curFrame = stage.querySelector("iframe.pdf-frame.is-active");

    if (curFrame && (curUrl === nextUrl || (curSource === nextSource && nextPage === ""))) {
      return;
    }

    stage.querySelectorAll("iframe.pdf-frame.is-incoming").forEach(function (f) {
      f.remove();
    });
    stage.setAttribute("data-pdf-source", nextSource);
    stage.setAttribute("data-pdf-page", nextPage);
    stage.setAttribute("data-pdf-url", nextUrl);

    var nextFrame = document.createElement("iframe");
    nextFrame.className = curFrame ? "pdf-frame is-incoming" : "pdf-frame is-active";
    nextFrame.title = "Source PDF";
    nextFrame.src = nextUrl;

    if (!curFrame) {
      var initToken = ++pdfSwapSeq;
      stage.__pdfRevealGen = (stage.__pdfRevealGen || 0) + 1;
      stage.setAttribute("data-pdf-ready", "0");
      var initDone = false;
      function revealInitial() {
        if (initDone) return;
        initDone = true;
        if (initToken !== pdfSwapSeq) return;
        stage.setAttribute("data-pdf-ready", "1");
      }
      nextFrame.addEventListener("load", function () {
        setTimeout(revealInitial, 70);
      }, { once: true });
      setTimeout(revealInitial, 1200);
      stage.innerHTML = "";
      stage.appendChild(nextFrame);
      return;
    }

    var token = ++pdfSwapSeq;
    var done = false;
    function promote() {
      if (done) return;
      done = true;
      if (token !== pdfSwapSeq) {
        nextFrame.remove();
        return;
      }
      stage.__pdfRevealGen = (stage.__pdfRevealGen || 0) + 1;
      nextFrame.classList.remove("is-incoming");
      nextFrame.classList.add("is-active");
      stage.setAttribute("data-pdf-ready", "1");
      setTimeout(function () {
        if (token !== pdfSwapSeq) return;
        stage.querySelectorAll("iframe.pdf-frame").forEach(function (f) {
          if (f !== nextFrame) f.remove();
        });
      }, 120);
    }
    nextFrame.addEventListener("load", function () {
      setTimeout(promote, 70);
    });
    setTimeout(promote, 2500);
    stage.appendChild(nextFrame);
  }

  function applyWorkbenchPartial(data, targetUrl, opts) {
    var wbCenter = document.getElementById("wb-center");
    var wbRight = document.getElementById("wb-right");
    if (!wbCenter || !wbRight) {
      if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
      location.assign(targetUrl);
      return;
    }
    var preserveScroll = !!(opts && opts.preserveScroll);
    var prevWs = document.getElementById("split-ws");
    var prevViewMode = prevWs ? prevWs.getAttribute("data-view-mode") : null;
    var prevP = preserveScroll ? document.querySelector(".ws-preview-col") : null;
    var prevR = preserveScroll ? (document.querySelector(".rr-body") || document.querySelector(".right-rail")) : null;
    var prevPreviewTop = prevP ? prevP.scrollTop : 0;
    var prevRightTop = prevR ? prevR.scrollTop : 0;

    wbCenter.innerHTML = data.center_html || "";
    wbRight.innerHTML = data.right_html || "";
    window.AUTOCRANK_DIRTY = false;
    window.__autocrankPendingReload = false;
    var wbSyncBanner = document.getElementById("sync-banner");
    if (wbSyncBanner) wbSyncBanner.classList.remove("visible");
    if (data.title) document.title = data.title;

    if (window.htmx && typeof window.htmx.process === "function") {
      window.htmx.process(wbCenter);
      window.htmx.process(wbRight);
    }
    renderAutocrankMath(wbCenter);
    renderAutocrankMath(wbRight);

    if (
      window.AUTOCRANK_MANUAL_MODE
      && prevViewMode
      && prevViewMode !== "diff"
      && document.querySelector('[data-mode-btn="' + prevViewMode + '"]')
    ) {
      setViewMode(prevViewMode, true);
    } else {
      window.AUTOCRANK_MANUAL_MODE = false;
      applyResponsiveViewMode(true);
    }
    initRightRailTabs();

    var key = (data.thread || "") + "/" + (data.card_id || "");
    var rail = document.querySelector(".shell-3col > .left-rail");
    if (rail) {
      rail.querySelectorAll("a.scard.active, a.rail-item.active").forEach(function (el) {
        el.classList.remove("active");
      });
      var activeCard = null;
      rail.querySelectorAll("a.scard[data-card-key]").forEach(function (el) {
        if (el.getAttribute("data-card-key") === key) activeCard = el;
      });
      if (activeCard) {
        activeCard.classList.add("active");
        var deadDetails = activeCard.closest ? activeCard.closest("details.wb-dead-details") : null;
        if (deadDetails) deadDetails.open = true;
        if (!preserveScroll) {
          try { activeCard.scrollIntoView({ block: "nearest" }); } catch (_) {}
        }
      }
      if (data.thread && data.card_id) {
        var nextBase = "/t/" + encodeURIComponent(data.thread) + "/c/" + encodeURIComponent(data.card_id);
        rail.querySelectorAll('a[data-wb-rail-filter="1"]').forEach(function (a) {
          try {
            var u = new URL(a.getAttribute("href") || "", location.origin);
            a.setAttribute("href", nextBase + u.search);
          } catch (_) {}
        });
      }
    }

    var nextP = document.querySelector(".ws-preview-col");
    var nextR = document.querySelector(".rr-body") || document.querySelector(".right-rail");
    if (nextP) nextP.scrollTop = preserveScroll ? prevPreviewTop : 0;
    if (nextR) nextR.scrollTop = preserveScroll ? prevRightTop : 0;

    if (opts && opts.push) {
      history.pushState({ autocrankSoft: "wb" }, "", targetUrl);
    }
    lastPathSearch = location.pathname + location.search;
    lastHref = location.href;
    if (typeof window.autocrankEnsureLiveSync === "function") {
      window.autocrankEnsureLiveSync();
    }
    if (opts && opts.hash) {
      var anchor = document.getElementById(opts.hash.slice(1));
      if (anchor) {
        try { anchor.scrollIntoView({ block: "start" }); } catch (_) {}
      }
    }
  }

  function applyLibraryPartial(data, targetUrl, opts) {
    var pane = document.getElementById("lib-pane");
    var headSlot = document.getElementById("lib-head-slot");
    var leftSlot = document.getElementById("lib-left-slot");
    if (!pane || !headSlot || !leftSlot) {
      if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
      location.assign(targetUrl);
      return;
    }
    var preserveScroll = !!(opts && opts.preserveScroll);
    var prevExPrev = preserveScroll ? document.getElementById("ex-preview") : null;
    var prevExScroll = prevExPrev ? prevExPrev.scrollTop : 0;
    var prevLeftScroll = preserveScroll ? leftSlot.scrollTop : 0;
    var emptyBox = document.getElementById("lib-pdf-empty");
    var prevEmptyScroll = (preserveScroll && emptyBox) ? emptyBox.scrollTop : 0;

    pane.setAttribute("data-lib-mode", data.mode || "other");
    headSlot.innerHTML = data.head_html || "";
    leftSlot.innerHTML = data.left_html || "";
    window.AUTOCRANK_DIRTY = false;
    var libSyncBanner = document.getElementById("sync-banner");
    if (libSyncBanner) libSyncBanner.classList.remove("visible");
    if (data.title) document.title = data.title;
    if (typeof data.tree_html === "string" && typeof window.autocrankRefreshLibTree === "function") {
      window.autocrankRefreshLibTree(
        data.tree_html,
        data.source_count,
        data.excerpt_count,
        data.active_source || null,
        data.active_excerpt || null,
        { preserveScroll: preserveScroll }
      );
    } else if (typeof window.autocrankSetLibActive === "function") {
      window.autocrankSetLibActive(data.active_source || null, data.active_excerpt || null, { preserveScroll: preserveScroll });
    }
    if (typeof window.autocrankSyncLibraryThread === "function") {
      window.autocrankSyncLibraryThread();
    }
    if (window.htmx && typeof window.htmx.process === "function") {
      window.htmx.process(headSlot);
      window.htmx.process(leftSlot);
    }
    renderAutocrankMath(headSlot);
    renderAutocrankMath(leftSlot);
    syncLibraryPdf(data, preserveScroll);
    if (emptyBox && !emptyBox.hidden) {
      renderAutocrankMath(emptyBox);
      emptyBox.scrollTop = preserveScroll ? prevEmptyScroll : 0;
    }

    var nextExPrev = document.getElementById("ex-preview");
    if (nextExPrev) nextExPrev.scrollTop = preserveScroll ? prevExScroll : 0;
    leftSlot.scrollTop = preserveScroll ? prevLeftScroll : 0;

    if (opts && opts.push) {
      history.pushState({ autocrankSoft: "lib" }, "", targetUrl);
    }
    lastPathSearch = location.pathname + location.search;
    lastHref = location.href;
    if (typeof window.autocrankEnsureLiveSync === "function") {
      window.autocrankEnsureLiveSync();
    }
  }

  var lastPathSearch = location.pathname + location.search;
  var lastHref = location.href;
  window.addEventListener("hashchange", function () {
    lastHref = location.href;
  });

  function softNavigate(kind, urlObj, opts) {
    if (kind === "lib" && !urlObj.searchParams.has("t")) {
      var libT = "";
      try { libT = new URLSearchParams(location.search).get("t") || ""; } catch (_) {}
      if (!libT) {
        try { libT = sessionStorage.getItem("autocrank_last_thread") || ""; } catch (_) {}
      }
      if (!libT) {
        var tSel = document.querySelector('header.topbar select[aria-label="Select thread"]');
        if (tSel && tSel.value) libT = tSel.value;
      }
      if (libT) urlObj.searchParams.set("t", libT);
    }
    var targetUrl = urlObj.pathname + urlObj.search + (urlObj.hash || "");
    var seq = ++navSeq;
    if (navCtrl) {
      try { navCtrl.abort(); } catch (_) {}
    }
    navCtrl = typeof AbortController === "function" ? new AbortController() : null;
    if (window.__autocrankJobES) {
      try { window.__autocrankJobES.close(); } catch (_) {}
      window.__autocrankJobES = null;
    }
    if (window.__autocrankJobRedirectTimer) {
      clearTimeout(window.__autocrankJobRedirectTimer);
      window.__autocrankJobRedirectTimer = null;
    }

    var didStartBusy = false;
    if (typeof window.autocrankBusyStart === "function") {
      window.autocrankBusyStart();
      didStartBusy = true;
    }
    function endBusy() {
      if (didStartBusy) {
        didStartBusy = false;
        if (typeof window.autocrankBusyEnd === "function") window.autocrankBusyEnd();
      }
    }

    fetch(urlObj.pathname + urlObj.search, {
      headers: { "X-Autocrank-Partial": "1", "Accept": "application/json" },
      cache: "no-store",
      signal: navCtrl ? navCtrl.signal : undefined
    })
      .then(function (resp) {
        var ct = resp.headers.get("content-type") || "";
        if (!resp.ok || ct.indexOf("application/json") === -1) {
          throw new Error("non-partial response");
        }
        return resp.json();
      })
      .then(function (data) {
        endBusy();
        if (seq !== navSeq) return;
        if (opts && opts.preserveScroll) {
          var act = document.activeElement;
          var libEditing = typeof window.__autocrankIsLibTreeEditing === "function" && window.__autocrankIsLibTreeEditing();
          var activeEditing = !!(
            act && (act.tagName === "INPUT" || act.tagName === "TEXTAREA" || act.tagName === "SELECT" || act.isContentEditable)
          );
          if (window.AUTOCRANK_DIRTY || document.querySelector("dialog[open]") || activeEditing || libEditing) {
            window.__autocrankPendingReload = true;
            return;
          }
        }
        var merged = {
          push: !!(opts && opts.push),
          preserveScroll: !!(opts && opts.preserveScroll),
          hash: urlObj.hash || ""
        };
        if (kind === "wb") applyWorkbenchPartial(data, targetUrl, merged);
        else applyLibraryPartial(data, targetUrl, merged);
      })
      .catch(function (err) {
        endBusy();
        if (err && err.name === "AbortError") return;
        if (seq !== navSeq) return;
        if (!(opts && opts.preserveScroll)) {
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          location.assign(urlObj.href);
        }
      });
  }

  window.autocrankSoftRefreshLibrary = function () {
    if (isStaticOrFile() || !document.getElementById("lib-pane")) return false;
    try {
      var u = new URL(location.href);
      if (!matchLibraryRoute(u)) return false;
      u.searchParams.delete("msg");
      u.searchParams.delete("err");
      softNavigate("lib", u, { push: false, preserveScroll: true });
      return true;
    } catch (_) {
      return false;
    }
  };

  // Listen on window in the bubble phase so document-level feature handlers
  // (card-modal.js, premise-peek.js, etc.) run first and set defaultPrevented.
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

    if ((a.hasAttribute("data-settings-trigger") || a.hasAttribute("data-settings-open")) && typeof window.autocrankOpenSettingsOverlay === "function") {
      ev.preventDefault();
      window.autocrankOpenSettingsOverlay(a);
      return;
    }

    var samePathSearch = url.pathname + url.search === location.pathname + location.search;
    if (!samePathSearch && window.AUTOCRANK_DIRTY) {
      if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
        ev.preventDefault();
        return;
      }
      window.AUTOCRANK_DIRTY = false;
    }

    var allowSoft = !isStaticOrFile() && !a.hasAttribute("data-no-soft-nav");
    var kind = null;
    if (allowSoft) {
      if (matchWorkbenchCard(url)) kind = "wb";
      else if (matchLibraryRoute(url)) kind = "lib";
    }
    if (!kind) {
      if (
        !isStaticOrFile()
        && /^\/library(\/|$)/.test(url.pathname)
        && url.pathname.indexOf("/library/pdf/") !== 0
        && !url.searchParams.has("t")
      ) {
        var tSel = document.querySelector('header.topbar select[aria-label="Select thread"]');
        var libT = (tSel && tSel.value) ? tSel.value : "";
        if (!libT) {
          try { libT = sessionStorage.getItem("autocrank_last_thread") || ""; } catch (_) {}
        }
        if (libT) {
          url.searchParams.set("t", libT);
          ev.preventDefault();
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          location.assign(url.pathname + url.search + (url.hash || ""));
          return;
        }
      }
      if (!samePathSearch && typeof window.autocrankBusyNav === "function") {
        window.autocrankBusyNav();
      }
      return;
    }

    ev.preventDefault();
    if (samePathSearch) {
      if (url.hash) {
        var el = document.getElementById(url.hash.slice(1));
        if (el) { try { el.scrollIntoView({ block: "start" }); } catch (_) {} }
      }
      return;
    }
    softNavigate(kind, url, { push: true, preserveScroll: false });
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
    if (window.AUTOCRANK_DIRTY) {
      if (!window.confirm("You have unsaved edits. Discard them and switch views?")) {
        try { history.pushState(null, "", lastHref); } catch (_) {}
        return;
      }
      window.AUTOCRANK_DIRTY = false;
    }
    lastPathSearch = nextPathSearch;
    lastHref = location.href;
    if (matchWorkbenchCard(url)) {
      softNavigate("wb", url, { push: false, preserveScroll: false });
    } else if (matchLibraryRoute(url)) {
      softNavigate("lib", url, { push: false, preserveScroll: false });
    } else {
      if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
      location.reload();
    }
  });
})();
