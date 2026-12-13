(function () {
  var root = document.documentElement;
  if (!root) return;
  root.classList.add("js-boot");

  // Capture iframe.pdf-frame load timestamps before deferred library.js runs so cached or fast
  // PDFs never miss their reveal event while keeping double-buffered .is-incoming swaps intact.
  document.addEventListener("load", function (ev) {
    var t = ev && ev.target;
    if (t && t.tagName === "IFRAME" && t.classList && t.classList.contains("pdf-frame")) {
      t.__autocrankPdfLoadedAt = Date.now();
    }
  }, true);

  // Synchronous pre-paint crank rotor handoff across full-page navigations.
  try {
    var navKey = "autocrank_crank_nav";
    var raw = sessionStorage.getItem(navKey);
    if (raw) {
      sessionStorage.removeItem(navKey);
      if (!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches)) {
        var p = JSON.parse(raw);
        var now = Date.now();
        var t0 = p && typeof p.t === "number" ? p.t : NaN;
        var navAt = p && typeof p.navAt === "number" ? p.navAt : t0;
        var cMs = p && typeof p.cycle === "number" && p.cycle > 0 && p.cycle <= 3000 ? p.cycle : 650;
        var el = now - t0;
        if (!isNaN(t0) && el >= 0 && el < 30000) {
          var ph = el % cMs;
          var sn = Math.max(0, now - navAt);
          var rem = cMs - ph;
          var it = (sn + rem < Math.round(cMs * 0.7)) ? 2 : 1;
          root.style.setProperty("--crank-dur", cMs + "ms");
          root.style.setProperty("--crank-delay", "-" + ph + "ms");
          root.style.setProperty("--crank-iters", String(it));
          root.classList.add("is-busy");
          window.__autocrankCrankInit = { activeCycleMs: cMs, spinOrigin: now - ph, remMs: (it * cMs) - ph };
        }
      }
    }
  } catch (_) {}

  // Pre-paint rail widths and collapsed state matching core.js bounds and half-screen rules.
  var vw = window.innerWidth || 0;
  var isHalf = vw > 820 && vw <= 1200;
  try {
    var specs = [
      { side: "left",  minW: 196, maxW: 440 },
      { side: "right", minW: 220, maxW: 480 },
      { side: "lib",   minW: 210, maxW: 440 }
    ];
    for (var i = 0; i < specs.length; i++) {
      var sp = specs[i];
      var w = parseInt(localStorage.getItem("autocrank_" + sp.side + "_w") || "", 10);
      if (!isNaN(w) && w >= sp.minW && w <= sp.maxW) {
        root.style.setProperty("--rail-" + sp.side + "-w", w + "px");
      } else if (sp.side === "right" && vw > 0 && vw <= 1200) {
        root.style.setProperty("--rail-right-w", "304px");
      }
    }
    if (isHalf) {
      root.setAttribute("data-boot-hide-left", "1");
    } else {
      if (localStorage.getItem("autocrank_hide_left") === "1") root.setAttribute("data-boot-hide-left", "1");
      if (localStorage.getItem("autocrank_hide_right") === "1") root.setAttribute("data-boot-hide-right", "1");
    }
    if (localStorage.getItem("autocrank_hide_lib") === "1") {
      root.setAttribute("data-boot-hide-lib", "1");
    }
  } catch (_) {
    if (vw > 0 && vw <= 1200) root.style.setProperty("--rail-right-w", "304px");
    if (isHalf) root.setAttribute("data-boot-hide-left", "1");
  }

  // Pre-paint Workbench auto layout (< 1720px opens in Preview without flashing Split).
  if (root.getAttribute("data-editor-default") === "auto" && vw > 0 && vw < 1720) {
    root.setAttribute("data-boot-wb-mode", "preview");
  }

  // Pre-paint Library status filter bucket.
  if (/^\/library(\/|$)/.test(location.pathname || "")) {
    try {
      var lf = sessionStorage.getItem("autocrank_lib_filter");
      if (lf === "todo" || lf === "suspect" || lf === "clean") {
        root.setAttribute("data-boot-lib-filter", lf);
      }
    } catch (_) {}
    if (/[?&]msg=/.test(location.search || "")) {
      root.setAttribute("data-boot-lib-msg", "1");
    }
  }
})();
