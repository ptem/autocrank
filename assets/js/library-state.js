(function () {
  "use strict";

  var dom = window.autocrankDom || {};
  var esc = dom.esc || function (s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  };

  function byId(id) { return document.getElementById(id); }
  function exKey(sid, slug) { return sid + "#" + slug; }
  function parseExKey(key) {
    var s = String(key || "");
    var idx = s.indexOf("#");
    return idx < 0 ? { sid: s, slug: "" } : { sid: s.slice(0, idx), slug: s.slice(idx + 1) };
  }
  function plural(n, one, many) { return n + " " + (n === 1 ? one : many); }

  var SEARCH_SUBS = [
    [/\\lambda/g, "lambda"], [/λ/g, "lambda"],
    [/\\varepsilon|\\epsilon/g, "epsilon"], [/ε/g, "epsilon"],
    [/\\mu/g, "mu"], [/μ/g, "mu"],
    [/\\delta/g, "delta"], [/δ/g, "delta"],
    [/\\kappa/g, "kappa"], [/κ/g, "kappa"],
    [/\\alpha/g, "alpha"], [/α/g, "alpha"],
    [/\\beta/g, "beta"], [/β/g, "beta"],
    [/\\gamma/g, "gamma"], [/γ/g, "gamma"],
    [/\\sigma/g, "sigma"], [/σ/g, "sigma"],
    [/\\chi/g, "chi"], [/χ/g, "chi"],
    [/\\ell/g, "l"], [/ℓ/g, "l"],
    [/\\mathbb\{?f\}?/g, "f"], [/\\mathbb\{?z\}?/g, "z"],
    [/\\mathbb\{?r\}?/g, "r"], [/\\mathbb\{?c\}?/g, "c"],
    [/\\mathbb\{?q\}?/g, "q"],
    [/₀/g, "0"], [/₁/g, "1"], [/₂/g, "2"], [/₃/g, "3"], [/₄/g, "4"],
    [/₅/g, "5"], [/₆/g, "6"], [/₇/g, "7"], [/₈/g, "8"], [/₉/g, "9"],
    [/⁰/g, "0"], [/¹/g, "1"], [/²/g, "2"], [/³/g, "3"],
    [/\\le\b|\\leq\b|≤/g, "<="], [/\\ge\b|\\geq\b|≥/g, ">="],
    [/\\operatorname\{([^}]+)\}/g, "$1"],
    [/[_{}\\$*]/g, " "]
  ];

  function normalizeSearch(s) {
    var t = String(s || "").toLowerCase();
    for (var i = 0; i < SEARCH_SUBS.length; i++) t = t.replace(SEARCH_SUBS[i][0], SEARCH_SUBS[i][1]);
    return t.replace(/\s+/g, " ").trim();
  }

  function matchesTokens(hayNorm, queryNorm) {
    if (!queryNorm) return true;
    var toks = queryNorm.split(" ").filter(Boolean);
    for (var i = 0; i < toks.length; i++) {
      if (hayNorm.indexOf(toks[i]) === -1) return false;
    }
    return true;
  }

  function shortRef(src) {
    if (!src) return "";
    if (src.ref_code) return src.ref_code;
    var raw = src.cite_key || src.id || "";
    if (raw.length <= 6) return raw;
    var parts = String(src.id || "").split("-").filter(Boolean);
    if (parts.length >= 2) {
      var last = parts[parts.length - 1];
      if (/^\d{4}$/.test(last)) {
        var letters = parts.slice(0, -1).map(function (p) { return p.slice(0, 1); }).join("").toUpperCase();
        if (letters.length >= 2 && letters.length <= 4) return letters + last.slice(2);
      }
    }
    return raw.slice(0, 6);
  }

  function texToPlain(text) {
    return String(text || "")
      .replace(/\\begin\{[^}]+\}(?:\[[^\]]*\])?/g, " ")
      .replace(/\\end\{[^}]+\}/g, " ")
      .replace(/\\label\{[^}]+\}/g, "")
      .replace(/\\(?:mathrm|operatorname|text|mathbf|mathcal|mathfrak)\{([^}]+)\}/g, "$1")
      .replace(/\\mathbb\{?([A-Za-z])\}?/g, function (_, ch) {
        var m = { R: "ℝ", C: "ℂ", Z: "ℤ", Q: "ℚ", N: "ℕ", F: "𝔽", P: "ℙ" };
        return m[ch.toUpperCase()] || ch;
      })
      .replace(/\\lambda\b/g, "λ").replace(/\\varepsilon\b|\\epsilon\b/g, "ε")
      .replace(/\\delta\b/g, "δ").replace(/\\mu\b/g, "μ").replace(/\\kappa\b/g, "κ")
      .replace(/\\alpha\b/g, "α").replace(/\\beta\b/g, "β").replace(/\\gamma\b/g, "γ")
      .replace(/\\le\b|\\leq\b/g, "≤").replace(/\\ge\b|\\geq\b/g, "≥")
      .replace(/\\neq\b|\\ne\b/g, "≠").replace(/\\in\b/g, "∈").replace(/\\to\b|\\rightarrow\b/g, "→")
      .replace(/\\infty\b/g, "∞").replace(/\\cdot\b/g, "·").replace(/\\times\b/g, "×").replace(/\\sum\b/g, "∑")
      .replace(/\$\$?/g, "").replace(/[{}]/g, "").replace(/\s+/g, " ").trim();
  }

  function formatExcerptLoc(ex) {
    if (!ex) return "";
    if (ex.display_locator) return ex.display_locator;
    if (ex.locator) return ex.locator;
    if (ex.pages) return /^\d/.test(String(ex.pages).trim()) ? ("p. " + ex.pages) : String(ex.pages);
    if (ex.page_start != null) return "p. " + ex.page_start;
    return ex.slug || "";
  }

  function locHasPage(loc, pg) {
    return !!loc && /\bpp?\.?\s*\d+/i.test(String(loc)) && pg != null;
  }

  function readPref(key, fallback) {
    try {
      var v = localStorage.getItem(key);
      if (v === null) return fallback;
      if (typeof fallback === "boolean") return v === "1";
      if (typeof fallback === "number") {
        var n = parseFloat(v);
        return isNaN(n) ? fallback : n;
      }
      return v;
    } catch (_) {
      return fallback;
    }
  }

  function savePref(key, val) {
    try {
      localStorage.setItem(key, typeof val === "boolean" ? (val ? "1" : "0") : String(val));
    } catch (_) {}
  }

  function parsePageRange(ex) {
    if (!ex) return [];
    var raw = String(ex.pages || "").trim();
    if (!raw) return ex.page_start != null ? [ex.page_start] : [];
    var m = raw.match(/(\d+)\s*[–-]\s*(\d+)/);
    if (m) {
      var a = parseInt(m[1], 10), b = parseInt(m[2], 10);
      if (!isNaN(a) && !isNaN(b) && b >= a && b - a <= 12) {
        var arr = [];
        for (var p = a; p <= b; p++) arr.push(p);
        return arr;
      }
      return !isNaN(a) ? [a] : [];
    }
    var n = parseInt(raw.replace(/[^\d]/g, ""), 10);
    if (!isNaN(n) && n > 0) return [n];
    return ex.page_start != null ? [ex.page_start] : [];
  }

  function isReceiptBroken(eff) {
    return eff === "modified_after_verify" || eff === "missing_receipt" || eff === "unreadable_receipt";
  }

  function statusBadgeLabel(eff) {
    switch (eff) {
      case "verified": return "Verified";
      case "ocr_unverified": return "OCR unverified";
      case "modified_after_verify": return "Changed since verified";
      case "missing_receipt": return "Missing receipt";
      case "unreadable_receipt": return "Unreadable receipt";
      default: return "Draft";
    }
  }

  function isMissingPdf(src) { return !!(src && src.expects_pdf && !src.has_pdf); }
  function isExternalOnly(src) { return !!(src && !src.has_pdf && !src.expects_pdf && !src.has_transcript); }
  function hasDoc(src) {
    if (!src) return false;
    var pdfOk = src.has_pdf && (!L.state || !L.state.staticExport || L.state.includePdfs);
    return !!(pdfOk || src.has_transcript);
  }
  function hasSevereScanFlag(src) {
    return !!(src && src.scan_flags && src.scan_flags.some(function (f) {
      return f.code === "hidden_pdf_text" || f.code === "prompt_injection";
    }));
  }

  function renderMath(el) {
    if (el && typeof window.renderAutocrankMath === "function") window.renderAutocrankMath(el);
  }

  function renderPaneMathLazy(host, preserveScroll) {
    if (!host) return;
    if (typeof window.renderAutocrankMathLazy !== "function") {
      renderMath(host);
      return;
    }
    var notBody = host.querySelector(".lib-not-body");
    if (notBody) renderMath(notBody);
    host.querySelectorAll(".lib-paper-title, .lib-rail-paper-title, .lib-outline-item, .lib-center-paper-title").forEach(function (el) {
      var t = el.textContent || "";
      if (t.indexOf("$") !== -1 || t.indexOf("\\") !== -1) renderMath(el);
    });
    var atTop = !preserveScroll;
    var exScroll = host.querySelector("#lib-reader-scroll, #lib-verify-scroll");
    var exRows = host.querySelectorAll(".lib-ex-row");
    if (exRows.length) {
      window.renderAutocrankMathLazy(exScroll || host, exRows, { atTop: atTop, eagerCount: 8, eagerMargin: 450, rootMargin: "450px 0px" });
    }
    var trBody = host.querySelector(".lib-transcript-body");
    if (trBody && trBody.children && trBody.children.length) {
      var trScroll = host.querySelector("#lib-doc-canvas") || trBody.closest(".lib-doc-canvas, .lib-pane-scroll") || host;
      window.renderAutocrankMathLazy(trScroll, trBody.children, { atTop: atTop, eagerCount: 10, eagerMargin: 450, rootMargin: "450px 0px" });
    }
  }

  function copyText(text, label) {
    var str = String(text || "");
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(str).then(function () { L.showToast(label || "Copied"); }).catch(function () { fallbackCopy(str, label); });
    } else fallbackCopy(str, label);
  }

  function fallbackCopy(str, label) {
    try {
      var ta = document.createElement("textarea");
      ta.value = str; ta.style.position = "fixed"; ta.style.opacity = "0";
      document.body.appendChild(ta); ta.select(); document.execCommand("copy"); ta.remove();
      L.showToast(label || "Copied");
    } catch (_) { L.showToast("Copy failed"); }
  }

  function formatBibtexEntry(src) {
    if (src.bibtex && src.bibtex.trim()) return src.bibtex.trim();
    var ty = src.kind === "book" ? "book" : (src.kind === "paper" || src.kind === "arxiv") ? "article" : "misc";
    var lines = ["@" + ty + "{" + (src.cite_key || src.id) + ","];
    if (src.authors) lines.push("  author = {" + src.authors + "},");
    lines.push("  title = {" + (src.title || src.citation) + "},");
    if (src.year) lines.push("  year = {" + src.year + "},");
    if (src.doi) lines.push("  doi = {" + src.doi + "},");
    if (src.arxiv_id) lines.push("  eprint = {" + src.arxiv_id + "},");
    if (src.url) lines.push("  url = {" + src.url + "},");
    lines.push("}");
    return lines.join("\n");
  }

  function uniqueCitedCards(exList) {
    var s = new Set();
    (exList || []).forEach(function (e) {
      (e.used_by || []).forEach(function (c) { s.add(c.key); });
    });
    return Array.from(s);
  }

  function renderWordDiffPair(delLine, addLine) {
    var a = String(delLine || "").split(/(\s+)/);
    var b = String(addLine || "").split(/(\s+)/);
    var pre = 0;
    while (pre < a.length && pre < b.length && a[pre] === b[pre]) pre++;
    var suf = 0;
    while (suf < (a.length - pre) && suf < (b.length - pre) && a[a.length - 1 - suf] === b[b.length - 1 - suf]) suf++;
    var aMid = a.slice(pre, a.length - suf).join("");
    var bMid = b.slice(pre, b.length - suf).join("");
    var aPre = esc(a.slice(0, pre).join("")), aSuf = esc(a.slice(a.length - suf).join(""));
    var bPre = esc(b.slice(0, pre).join("")), bSuf = esc(b.slice(b.length - suf).join(""));
    return {
      delHtml: aPre + (aMid ? '<span class="tok-del">' + esc(aMid) + "</span>" : "") + aSuf,
      addHtml: bPre + (bMid ? '<span class="tok-ins">' + esc(bMid) + "</span>" : "") + bSuf
    };
  }

  /* ---------- PDF Frame & Lazy PNG Stack Renderers ---------- */
  function swapPdfFrame(stage, url, sourceId, page) {
    if (!stage) return;
    if (!url) {
      stage.innerHTML = "";
      stage.setAttribute("data-pdf-ready", "0");
      return;
    }
    var curUrl = stage.getAttribute("data-pdf-url") || "";
    var curFrame = stage.querySelector("iframe.pdf-frame.is-active");
    if (curFrame && curUrl === url) return;
    stage.querySelectorAll("iframe.pdf-frame.is-incoming").forEach(function (f) { f.remove(); });
    stage.setAttribute("data-pdf-source", sourceId || "");
    stage.setAttribute("data-pdf-page", page != null ? String(page) : "");
    stage.setAttribute("data-pdf-url", url);

    var frame = document.createElement("iframe");
    frame.className = curFrame ? "pdf-frame is-incoming" : "pdf-frame is-active";
    frame.title = "Source PDF";
    frame.src = url;
    var seq = (stage._pdfSwapSeq || 0) + 1;
    stage._pdfSwapSeq = seq;

    if (!curFrame) {
      stage.setAttribute("data-pdf-ready", "0");
      var done0 = false;
      var rev0 = function () {
        if (done0 || stage._pdfSwapSeq !== seq) return;
        done0 = true;
        stage.setAttribute("data-pdf-ready", "1");
      };
      frame.addEventListener("load", function () { setTimeout(rev0, 40); }, { once: true });
      setTimeout(rev0, 900);
      stage.innerHTML = "";
      stage.appendChild(frame);
      return;
    }
    var done1 = false;
    var promote = function () {
      if (done1 || stage._pdfSwapSeq !== seq) { if (stage._pdfSwapSeq !== seq) frame.remove(); return; }
      done1 = true;
      frame.classList.remove("is-incoming");
      frame.classList.add("is-active");
      stage.setAttribute("data-pdf-ready", "1");
      setTimeout(function () {
        if (stage._pdfSwapSeq !== seq) return;
        stage.querySelectorAll("iframe.pdf-frame").forEach(function (f) { if (f !== frame) f.remove(); });
      }, 90);
    };
    frame.addEventListener("load", function () { setTimeout(promote, 40); }, { once: true });
    setTimeout(promote, 1600);
    stage.appendChild(frame);
  }

  function swapPdfStage(stage, src, page, opts) {
    if (!stage || !src) return;
    var o = opts || {};
    var pg = (page != null && page > 0) ? page : 1;
    var usePng = !o.forceIframe && L.state && L.state.snap && L.state.snap.pdf_png_available && !L.state.staticExport;
    if (!usePng) {
      swapPdfFrame(stage, L.pdfUrl(src.id, pg), src.id, pg);
      return;
    }
    var dpi = o.dpi || (L.state.hires ? 300 : 150);
    var pngUrl = L.pdfPageUrl(src.id, pg, dpi);
    var curUrl = stage.getAttribute("data-pdf-url") || "";
    var curImg = stage.querySelector("img.lib-pdf-page-img");
    if (curImg && curUrl === pngUrl && stage.getAttribute("data-pdf-ready") === "1") return;

    var seq = (stage._pdfSwapSeq || 0) + 1;
    stage._pdfSwapSeq = seq;
    stage.setAttribute("data-pdf-source", src.id);
    stage.setAttribute("data-pdf-page", String(pg));
    stage.setAttribute("data-pdf-url", pngUrl);
    if (!curImg) stage.setAttribute("data-pdf-ready", "0");

    var img = new Image();
    img.className = "lib-pdf-page-img";
    img.alt = (src._ref || src.id) + " page " + pg;
    img.decoding = "async";
    img.onload = function () {
      if (stage._pdfSwapSeq !== seq) return;
      stage.innerHTML = "";
      stage.appendChild(img);
      stage.setAttribute("data-pdf-ready", "1");
      var det = L.detailCache.get(src.id);
      var maxPg = det && det.pdf_page_count;
      if (maxPg && pg < maxPg) {
        var pre = new Image();
        pre.src = L.pdfPageUrl(src.id, pg + 1, dpi);
      }
    };
    img.onerror = function () {
      if (stage._pdfSwapSeq !== seq) return;
      swapPdfFrame(stage, L.pdfUrl(src.id, pg), src.id, pg);
    };
    img.src = pngUrl;
  }

  var stackObservers = new WeakMap();
  function mountPdfPageStack(canvas, src, opts) {
    if (!canvas || !src) return;
    var prevObs = stackObservers.get(canvas);
    if (prevObs) { prevObs.disconnect(); stackObservers.delete(canvas); }

    var o = opts || {};
    var det = L.detailCache.get(src.id);
    var maxPg = (det && det.pdf_page_count && det.pdf_page_count > 0) ? det.pdf_page_count : null;
    var activePg = Math.max(1, Math.min(maxPg || 5000, o.page || 1));
    var dpi = o.dpi || (L.state.hires ? 300 : 150);
    var useStack = !!(src.has_pdf && L.state.snap.pdf_png_available && !L.state.staticExport && maxPg && maxPg > 0);
    var idPrefix = o.idPrefix || "pdf-p-";

    canvas.classList.toggle("is-dark-paper", !!L.state.darkPaper);
    canvas.classList.toggle("is-hires", !!L.state.hires);

    if (!useStack) {
      var singleId = o.stageId || (idPrefix + "single");
      canvas.innerHTML = '<div class="lib-pdf-single-stage lib-pdf-stage" id="' + esc(singleId) + '" data-pdf-ready="0"></div>';
      var stg = byId(singleId);
      swapPdfStage(stg, src, activePg, { dpi: dpi, forceIframe: !L.state.snap.pdf_png_available || L.state.staticExport });
      return;
    }

    var slots = [];
    for (var pn = 1; pn <= maxPg; pn++) {
      slots.push(
        '<div class="lib-pdf-page-slot' + (pn === activePg ? " is-target" : "") + '" id="' + esc(idPrefix + pn)
        + '" data-page-num="' + pn + '" data-loaded="0">'
        + '<div class="lib-pdf-slot-ph"><span class="mono subtle">p. ' + pn + " / " + maxPg + "</span></div></div>"
      );
    }
    canvas.innerHTML = slots.join("");
    canvas.setAttribute("data-stack-src", src.id);
    canvas.setAttribute("data-stack-dpi", String(dpi));
    canvas.setAttribute("data-stack-max", String(maxPg));

    var queue = [];
    var inFlight = 0;
    var MAX_CONC = 3;
    var pump = function () {
      while (inFlight < MAX_CONC && queue.length) {
        var slot = queue.shift();
        if (!slot || !document.contains(slot) || slot.getAttribute("data-loaded") !== "queued") continue;
        var pn = parseInt(slot.getAttribute("data-page-num"), 10) || 1;
        slot.setAttribute("data-loaded", "loading");
        inFlight++;
        (function (el, pageNum) {
          var img = new Image();
          img.className = "lib-pdf-page-img";
          img.alt = (src._ref || src.id) + " page " + pageNum;
          img.decoding = "async";
          img.onload = function () {
            inFlight = Math.max(0, inFlight - 1);
            if (!document.contains(el)) { pump(); return; }
            el.innerHTML = "";
            el.appendChild(img);
            el.setAttribute("data-loaded", "1");
            el.setAttribute("data-pdf-ready", "1");
            canvas.setAttribute("data-pdf-ready", "1");
            pump();
          };
          img.onerror = function () {
            inFlight = Math.max(0, inFlight - 1);
            if (document.contains(el)) {
              el.setAttribute("data-loaded", "err");
              el.innerHTML = '<div class="lib-pdf-slot-ph"><span class="t-err">Could not render p. ' + pageNum + "</span></div>";
            }
            pump();
          };
          img.src = L.pdfPageUrl(src.id, pageNum, dpi);
        })(slot, pn);
      }
    };

    var enqueue = function (slot, highPrio) {
      if (!slot || slot.getAttribute("data-loaded") !== "0") return;
      slot.setAttribute("data-loaded", "queued");
      if (highPrio) queue.unshift(slot);
      else queue.push(slot);
      pump();
    };

    // Prioritize active page and immediate neighbors before observer ticks.
    enqueue(byId(idPrefix + activePg), true);
    if (activePg + 1 <= maxPg) enqueue(byId(idPrefix + (activePg + 1)), false);
    if (activePg - 1 >= 1) enqueue(byId(idPrefix + (activePg - 1)), false);

    if (typeof IntersectionObserver === "function") {
      var obs = new IntersectionObserver(function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting) {
            enqueue(entry.target, false);
            obs.unobserve(entry.target);
          }
        });
      }, { root: canvas, rootMargin: "550px 0px" });
      canvas.querySelectorAll(".lib-pdf-page-slot").forEach(function (el) { obs.observe(el); });
      stackObservers.set(canvas, obs);
    }

    var targetEl = byId(idPrefix + activePg);
    if (targetEl) {
      canvas._ignoreScrollUntil = Date.now() + 220;
      canvas.scrollTop = Math.max(0, targetEl.offsetTop - 14);
    }

    if (typeof o.onVisiblePage === "function") {
      canvas.onscroll = function () {
        if (Date.now() < (canvas._ignoreScrollUntil || 0)) return;
        var items = canvas.querySelectorAll("[data-page-num]");
        if (!items.length) return;
        var probe = canvas.scrollTop + Math.min(180, canvas.clientHeight * 0.3);
        var vis = 1;
        items.forEach(function (el) {
          if (el.offsetTop <= probe) vis = parseInt(el.getAttribute("data-page-num"), 10) || vis;
        });
        o.onVisiblePage(vis);
      };
    }
  }

  var L = {
    esc: esc, byId: byId, exKey: exKey, parseExKey: parseExKey, plural: plural,
    normalizeSearch: normalizeSearch, matchesTokens: matchesTokens,
    shortRef: shortRef, texToPlain: texToPlain, formatExcerptLoc: formatExcerptLoc,
    locHasPage: locHasPage, readPref: readPref, savePref: savePref,
    parsePageRange: parsePageRange, isReceiptBroken: isReceiptBroken,
    statusBadgeLabel: statusBadgeLabel, isMissingPdf: isMissingPdf,
    isExternalOnly: isExternalOnly, hasDoc: hasDoc, hasSevereScanFlag: hasSevereScanFlag,
    renderMath: renderMath, renderPaneMathLazy: renderPaneMathLazy, copyText: copyText, formatBibtexEntry: formatBibtexEntry,
    uniqueCitedCards: uniqueCitedCards, renderWordDiffPair: renderWordDiffPair,
    swapPdfFrame: swapPdfFrame, swapPdfStage: swapPdfStage, mountPdfPageStack: mountPdfPageStack,
    state: null, detailCache: new Map(), detailPending: new Map(), dismissedTexDiffs: new Set()
  };

  function loadSavedOpenPapers(snap, selSrc) {
    var validIds = new Set((snap.sources || []).map(function (s) { return s.id; }));
    var saved = [];
    try {
      var raw = localStorage.getItem("autocrank_lib_open_papers");
      if (raw) {
        var parsed = JSON.parse(raw);
        if (Array.isArray(parsed)) saved = parsed.filter(function (id) { return validIds.has(id); });
      }
    } catch (_) {}
    if (selSrc && validIds.has(selSrc)) {
      saved = [selSrc].concat(saved.filter(function (id) { return id !== selSrc; }));
    }
    if (!saved.length && snap.sources && snap.sources.length) saved = [snap.sources[0].id];
    return saved.slice(0, 12);
  }

  L.saveOpenPapers = function () {
    if (!L.state || L.state.staticExport) return;
    try { localStorage.setItem("autocrank_lib_open_papers", JSON.stringify(L.state.openPaperIds.slice(0, 12))); } catch (_) {}
  };

  L.initFromBoot = function (boot) {
    var snap = boot.snapshot;
    var initTab = boot.initial_tab || "sources";
    var selSrc = boot.selected_source || null;
    var selEx = boot.selected_excerpt || null;
    var openPaperIds = loadSavedOpenPapers(snap, selSrc);
    var activePaperId = selSrc || openPaperIds[0] || null;
    var activeSrc = (snap.sources || []).find(function (s) { return s.id === activePaperId; }) || null;
    var activeEx = null;
    if (activeSrc) {
      if (selEx) activeEx = activeSrc.excerpts.find(function (e) { return e.slug === selEx; }) || null;
      if (!activeEx && activeSrc.excerpts.length) activeEx = L.orderedExcerpts(activeSrc)[0] || null;
    }

    var savedView = readPref("autocrank_lib_sources_view", "cards");
    if (savedView !== "cards" && savedView !== "table") savedView = "cards";
    var savedLayout = readPref("autocrank_lib_reader_layout", "split");
    if (savedLayout !== "excerpts" && savedLayout !== "split" && savedLayout !== "source") savedLayout = "split";
    var savedSplit = Math.max(28, Math.min(72, readPref("autocrank_lib_split_pct", 49)));

    L.state = {
      snap: snap,
      etag: snap.version_etag || "",
      tab: initTab,
      activeThread: snap.active_thread || "",
      fromCard: boot.initial_from || null,
      readOnly: !!snap.read_only,
      staticExport: !!snap.static_export,
      includePdfs: !!snap.include_pdfs,
      staticPrefix: snap.static_prefix || "",
      filters: { thread: "", kind: "", doc: "", query: (boot.initial_query || "").trim() },
      sourcesView: savedView,
      srcBucket: "all",
      shelfExpanded: readPref("autocrank_lib_shelf_exp", (snap.sources || []).length <= 15),
      shelfShowLimit: 40,
      sortKey: readPref("autocrank_lib_sort_key", "attention"),
      sortDir: readPref("autocrank_lib_sort_dir", "asc"),
      previewSourceId: null, // Zero default selection on Sources!
      selectedSources: new Set(),
      lastSelectedSrcId: null,
      filterPopOpen: false,

      openPaperIds: openPaperIds,
      activePaperId: activePaperId,
      activeExSlug: activeEx ? activeEx.slug : null,
      activePage: boot.initial_page || (activeEx && activeEx.page_start) || 1,
      backCrumb: null,
      readerLayout: savedLayout,
      splitPct: savedSplit,
      railCollapsed: (window.innerWidth || 1440) < 1420,
      railManual: false,
      railFilter: "",
      railSearchIdx: 0,
      docModeBySource: {},
      darkPaper: readPref("autocrank_lib_dark_paper", false), // Light paper by default!
      hires: false,
      notOpenBySource: {},
      noteOpenOverrides: {},
      notesExpandedAll: false,
      openDepPeeks: new Set(),

      editingFullKey: null,
      editingNoteKey: null,
      activeDraft: null,
      newDraftPage: null,

      verifyPaperId: (initTab === "verify" && selSrc) ? selSrc : null,
      verifyExSlug: (initTab === "verify" && selEx) ? selEx : null,
      verifyViewPage: null,
      stagedMap: new Map(),
      expandedStaged: new Set(),
      extAttestedMap: new Map(),

      searchQuery: (boot.initial_query || "").trim(),
      searchOpen: false,
      searchActiveIdx: 0,
      remoteSearch: { query: "", hits: [], loading: false, error: false },
      issuesOpen: false,
      fullModal: null,
      agentDeltas: [],
      flashMsg: boot.flash || null,
      flashErr: boot.flash_err || null
    };

    if (boot.initial_detail && boot.initial_detail.source_id) {
      L.detailCache.set(boot.initial_detail.source_id, boot.initial_detail);
    }
    L.rebuildSearchIndex();
  };

  L.rebuildSearchIndex = function () {
    var st = L.state;
    if (!st || !st.snap) return;
    var convMap = {};
    (st.snap.conventions || []).forEach(function (c) { convMap[c.key] = c; });
    (st.snap.sources || []).forEach(function (src) {
      src._ref = shortRef(src);
      src._searchNorm = normalizeSearch([
        src._ref, src.id, src.cite_key, src.title, src.authors, src.citation,
        src.year, src.kind, src.arxiv_id || "", src.doi || "", src.identifier || "", src.ref_note || ""
      ].join(" "));
      (src.excerpts || []).forEach(function (ex) {
        ex._key = exKey(src.id, ex.slug);
        var convTxt = (ex.conventions || []).map(function (k) {
          var c = convMap[k];
          return c ? (c.key + " " + c.symbol + " " + c.definition + " " + (c.source_notation || "")) : k;
        }).join(" ");
        ex._searchNorm = normalizeSearch([
          src._ref, src.id, ex.slug, ex.locator || "", ex.pages || "", ex.title,
          ex.verbatim_text || "", ex.notes_text || "", ex.suspect_reason || "", ex.erratum || "", convTxt
        ].join(" "));
      });
    });
  };

  L.findSource = function (sid) {
    var srcs = (L.state && L.state.snap && L.state.snap.sources) || [];
    for (var i = 0; i < srcs.length; i++) if (srcs[i].id === sid) return srcs[i];
    return null;
  };
  L.findExcerpt = function (sid, slug) {
    var src = L.findSource(sid);
    if (!src) return null;
    for (var i = 0; i < src.excerpts.length; i++) if (src.excerpts[i].slug === slug) return { src: src, ex: src.excerpts[i] };
    return null;
  };
  L.findExcerptByKey = function (key) {
    var p = parseExKey(key);
    return p.slug ? L.findExcerpt(p.sid, p.slug) : null;
  };
  L.getConvention = function (key) {
    var convs = (L.state && L.state.snap && L.state.snap.conventions) || [];
    for (var i = 0; i < convs.length; i++) if (convs[i].key === key) return convs[i];
    return null;
  };

  L.orderedExcerpts = function (src) {
    if (!src || !src.excerpts) return [];
    return src.excerpts.slice().sort(function (a, b) {
      return (a.page_start || 9999) - (b.page_start || 9999) || a.slug.localeCompare(b.slug);
    });
  };
  L.pendingExs = function (src) {
    return L.orderedExcerpts(src).filter(function (e) { return e.effective_status !== "verified"; });
  };
  L.totalPending = function () {
    return ((L.state && L.state.snap && L.state.snap.sources) || []).reduce(function (n, s) {
      return n + L.pendingExs(s).length;
    }, 0);
  };
  L.verifyQueuePapers = function () {
    return ((L.state && L.state.snap && L.state.snap.sources) || []).filter(function (s) {
      return L.pendingExs(s).length > 0;
    }).sort(function (a, b) {
      var pa = L.pendingExs(a), pb = L.pendingExs(b);
      var sa = (pa.some(function (e) { return e.suspect || isReceiptBroken(e.effective_status); }) ? 4 : 0) + (uniqueCitedCards(pa).length > 0 ? 2 : 0) + (isMissingPdf(a) ? -3 : 0);
      var sb = (pb.some(function (e) { return e.suspect || isReceiptBroken(e.effective_status); }) ? 4 : 0) + (uniqueCitedCards(pb).length > 0 ? 2 : 0) + (isMissingPdf(b) ? -3 : 0);
      return sb - sa || (a._ref || a.id).localeCompare(b._ref || b.id);
    });
  };

  L.docModeFor = function (src) {
    if (!src) return "none";
    var saved = L.state && L.state.docModeBySource[src.id];
    var pdfOk = src.has_pdf && (!L.state.staticExport || L.state.includePdfs);
    if (saved === "transcript" && src.has_transcript) return "transcript";
    if (saved === "scan" && pdfOk) return "scan";
    if (pdfOk) return "scan";
    if (src.has_transcript) return "transcript";
    return "none";
  };

  L.effectiveReaderLayout = function (src) {
    if (!hasDoc(src)) return "excerpts";
    return (L.state && L.state.readerLayout) || "split";
  };

  L.getTexDiff = function (sid, slug) {
    var k = exKey(sid, slug);
    if (L.dismissedTexDiffs.has(k)) return null;
    var det = L.detailCache.get(sid);
    if (!det || !det.tex_diffs) return null;
    var td = det.tex_diffs[slug];
    if (!td || td.exact) return null;
    var found = L.findExcerpt(sid, slug);
    if (found && found.ex.effective_status === "verified" && td.formatting_only) return null;
    return td;
  };
  L.hasSubstantiveTexDiff = function (sid, slug) {
    var td = L.getTexDiff(sid, slug);
    return !!(td && !td.formatting_only);
  };

  L.excerptHtml = function (sid, ex) {
    var det = L.detailCache.get(sid);
    if (det && det.excerpts && det.excerpts[ex.slug] != null) return det.excerpts[ex.slug].verbatim_html || "";
    return "<p>" + esc(ex.verbatim_text || "").replace(/\n\n+/g, "</p><p>").replace(/\n/g, "<br/>") + "</p>";
  };
  L.notesHtml = function (sid, ex) {
    var det = L.detailCache.get(sid);
    if (det && det.excerpts && det.excerpts[ex.slug] != null) return det.excerpts[ex.slug].notes_html || "";
    return ex.notes_text ? "<p>" + esc(ex.notes_text).replace(/\n/g, "<br/>") + "</p>" : "";
  };
  L.hasDisplayNotes = function (sid, ex) {
    var html = L.notesHtml(sid, ex);
    return !!(html && html.replace(/<[^>]+>/g, "").trim());
  };

  L.sourceUrl = function (sid, slug, tab) {
    var st = L.state;
    if (st.staticExport) {
      var pref = st.staticPrefix || "";
      if (!sid) return pref + "library/index.html";
      if (!slug) return pref + "library/" + encodeURIComponent(sid) + "/index.html";
      return pref + "library/" + encodeURIComponent(sid) + "/e/" + encodeURIComponent(slug) + "/index.html";
    }
    var base = !sid ? "/library" : !slug ? ("/library/" + encodeURIComponent(sid)) : ("/library/" + encodeURIComponent(sid) + "/e/" + encodeURIComponent(slug));
    var params = [];
    if (st.activeThread) params.push("t=" + encodeURIComponent(st.activeThread));
    if (tab && ((sid && tab !== "reader") || (!sid && tab !== "sources"))) params.push("tab=" + encodeURIComponent(tab));
    if (st.fromCard) params.push("from=" + encodeURIComponent(st.fromCard));
    return params.length ? (base + "?" + params.join("&")) : base;
  };

  L.pdfUrl = function (sid, page) {
    var st = L.state;
    var hash = (page != null && page > 0) ? ("#page=" + page + "&toolbar=0&navpanes=0&view=FitH") : "#toolbar=0&navpanes=0&view=FitH";
    if (st.staticExport) return st.includePdfs ? ((st.staticPrefix || "") + "library/pdf/" + encodeURIComponent(sid) + ".pdf" + hash) : null;
    return "/library/pdf/" + encodeURIComponent(sid) + hash;
  };

  L.pdfPageUrl = function (sid, page, dpi) {
    var st = L.state;
    if (!st || st.staticExport || !st.snap || !st.snap.pdf_png_available) return null;
    return "/library/pdf/" + encodeURIComponent(sid) + "/page/" + encodeURIComponent(String(page || 1)) + "?dpi=" + encodeURIComponent(String(dpi || 150));
  };

  L.isExtAttestedFresh = function (src, ex) {
    return L.state.extAttestedMap.get(exKey(src.id, ex.slug)) === ex.body_hash;
  };
  L.isStagedFresh = function (src, ex) {
    var e = L.state.stagedMap.get(exKey(src.id, ex.slug));
    return !!(e && e.body_hash === ex.body_hash && e.raw_sha256 === ex.raw_sha256 && ex.effective_status !== "verified" && !ex.suspect);
  };
  L.canStageExcerpt = function (src, ex) {
    if (L.state.readOnly) return { ok: false, reason: "Read-only mode" };
    if (ex.effective_status === "verified") return { ok: false, reason: "Already verified" };
    if (ex.suspect) return { ok: false, reason: "Suspect excerpt cannot be signed; resolve flag or audit as claim" };
    if (isMissingPdf(src)) return { ok: false, reason: "Fetch or attach local PDF before verifying" };
    if (ex.is_stub) return { ok: false, reason: "Placeholder stub; edit statement before signing" };
    return { ok: true, reason: "" };
  };
  L.isCleanStageable = function (src, ex) {
    if (!L.canStageExcerpt(src, ex).ok) return false;
    if (isExternalOnly(src)) return false;
    return !src.scan_flags.length && !L.hasSubstantiveTexDiff(src.id, ex.slug) && !isReceiptBroken(ex.effective_status) && !ex.has_doubt;
  };
  L.getActiveStagedList = function () {
    var list = [];
    L.state.stagedMap.forEach(function (_, k) {
      var found = L.findExcerptByKey(k);
      if (found && L.isStagedFresh(found.src, found.ex)) list.push(found);
    });
    return list;
  };

  L.sourceHealth = function (src) {
    var suspect = 0, unverified = 0, blocking = 0, errata = 0, activeErrata = 0, verified = 0, broken = 0, doubts = 0;
    var cites = src.bare_cites || 0;
    var msCited = !!(src.manuscripts && src.manuscripts.length);
    for (var i = 0; i < src.excerpts.length; i++) {
      var ex = src.excerpts[i];
      var hasCiters = ex.used_by.length > 0 || (ex.manuscripts && ex.manuscripts.length > 0);
      if (ex.suspect) suspect++;
      if (ex.erratum) { errata++; if (hasCiters) activeErrata++; }
      if (isReceiptBroken(ex.effective_status)) broken++;
      if (ex.has_doubt) doubts++;
      if (ex.effective_status === "verified") verified++;
      else { unverified++; if (hasCiters) blocking++; }
      cites += ex.used_by.length + (ex.manuscripts ? ex.manuscripts.length : 0);
    }
    var missingPdf = isMissingPdf(src);
    var citedPreprint = !!(src.is_caveat && (msCited || src.used_by.length > 0));
    var citedUnbacked = !!(src.is_tainted && src.bare_cites > 0 && src.excerpts.length === 0);
    var attention = suspect + broken + blocking + (hasSevereScanFlag(src) ? 1 : 0) + (citedPreprint ? 1 : 0) + (citedUnbacked ? 1 : 0) + activeErrata;
    var bucket = (attention > 0 || unverified > 0 || src.scan_flags.length > 0 || missingPdf)
      ? "attention"
      : (src.threads.length > 0 ? "active" : "shelf");
    return {
      suspect: suspect, broken: broken, unverified: unverified, blocking: blocking, errata: errata,
      activeErrata: activeErrata, doubts: doubts, verified: verified, cites: cites,
      missingPdf: missingPdf, citedPreprint: citedPreprint, citedUnbacked: citedUnbacked,
      attention: attention, total: src.excerpts.length, bucket: bucket
    };
  };

  L.computeSourceIssues = function () {
    var list = [];
    ((L.state && L.state.snap && L.state.snap.sources) || []).forEach(function (s) {
      if (isMissingPdf(s)) list.push({ sev: "err", kind: "missing-pdf", sid: s.id, ref: s._ref || s.id, text: "Local PDF missing", action: s.can_hydrate_remote ? "Fetch PDF" : "Open", page: 1 });
      if (s.scan_flags && s.scan_flags.length) {
        list.push({ sev: hasSevereScanFlag(s) ? "err" : "warn", kind: "scan-flag", sid: s.id, ref: s._ref || s.id, text: "Scan note: " + s.scan_flags.map(function (f) { return f.label; }).join(", "), action: "Inspect scan", page: 1 });
      }
      (s.excerpts || []).forEach(function (e) {
        if (e.has_doubt) list.push({ sev: "warn", kind: "doubt", sid: s.id, ref: s._ref || s.id, slug: e.slug, text: formatExcerptLoc(e) + ": Open question in note", action: "Open →", page: e.page_start || 1 });
      });
    });
    list.sort(function (a, b) { return (a.sev === "err" ? 0 : 1) - (b.sev === "err" ? 0 : 1); });
    return list;
  };

  L.hasActiveFilters = function () {
    var f = L.state.filters;
    return !!(f.thread || f.kind || f.doc || (f.query && f.query.trim()));
  };

  L.sourceMatchesQuery = function (src, q) {
    var nq = normalizeSearch(q);
    if (!nq) return true;
    if (matchesTokens(src._searchNorm || "", nq)) return true;
    for (var i = 0; i < src.excerpts.length; i++) if (matchesTokens(src.excerpts[i]._searchNorm || "", nq)) return true;
    return false;
  };

  L.getScopedSources = function () {
    var f = L.state.filters;
    return (L.state.snap.sources || []).filter(function (src) {
      if (f.thread && src.threads.indexOf(f.thread) === -1) return false;
      if (f.kind && src.kind !== f.kind) return false;
      if (f.doc === "pdf" && !src.has_pdf) return false;
      if (f.doc === "missing" && !isMissingPdf(src)) return false;
      if (f.doc === "citation" && !isExternalOnly(src)) return false;
      if (f.query && f.query.trim() && !L.sourceMatchesQuery(src, f.query)) return false;
      return true;
    });
  };

  L.ensureSourceDetail = function (sid, opts) {
    var st = L.state;
    if (!sid || !st || st.staticExport) return Promise.resolve(L.detailCache.get(sid) || null);
    var force = !!(opts && opts.force);
    if (!force && L.detailCache.has(sid)) return Promise.resolve(L.detailCache.get(sid));
    if (!force && L.detailPending.has(sid)) return L.detailPending.get(sid);
    var url = "/library/" + encodeURIComponent(sid) + "/detail" + (st.activeThread ? ("?t=" + encodeURIComponent(st.activeThread)) : "");
    var p = fetch(url, { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (det) {
        L.detailPending.delete(sid);
        if (det && det.source_id) {
          L.detailCache.set(sid, det);
          if (typeof L.onDetailLoaded === "function") L.onDetailLoaded(sid, det);
        }
        return det;
      })
      .catch(function () { L.detailPending.delete(sid); return null; });
    L.detailPending.set(sid, p);
    return p;
  };

  L.fetchSnapshotState = function (opts) {
    var st = L.state;
    if (!st || st.staticExport) return Promise.resolve(false);
    var o = opts || {};
    var url = "/api/library/state" + (st.activeThread ? ("?t=" + encodeURIComponent(st.activeThread)) : "");
    var hdrs = { "Accept": "application/json" };
    if (!o.force && st.etag) hdrs["If-None-Match"] = "\"" + st.etag + "\"";
    return fetch(url, { headers: hdrs, cache: "no-store" })
      .then(function (r) { return (r.status === 304 || !r.ok) ? null : r.json(); })
      .then(function (nextSnap) {
        if (!nextSnap || !Array.isArray(nextSnap.sources)) return false;
        var prevSnap = st.snap;
        var prevByKey = new Map();
        (prevSnap.sources || []).forEach(function (s) {
          (s.excerpts || []).forEach(function (e) { prevByKey.set(exKey(s.id, e.slug), { src: s, ex: e }); });
        });
        var changedSources = new Set();
        var deltas = [];
        nextSnap.sources.forEach(function (s) {
          var prevS = prevSnap.sources.find(function (x) { return x.id === s.id; });
          if (!prevS || (s.version_etag && prevS.version_etag !== s.version_etag) || prevS.has_pdf !== s.has_pdf || prevS.has_transcript !== s.has_transcript || prevS.scan_flags.length !== s.scan_flags.length || prevS.excerpts.length !== s.excerpts.length) {
            changedSources.add(s.id);
          }
          s.excerpts.forEach(function (e) {
            var k = exKey(s.id, e.slug), old = prevByKey.get(k);
            if (!old) {
              changedSources.add(s.id);
              if (o.fromLiveSync) deltas.push({ msg: "Added " + shortRef(s) + " " + (e.locator || e.slug), sourceId: s.id, exKey: k });
            } else if (old.ex.raw_sha256 !== e.raw_sha256 || old.ex.effective_status !== e.effective_status || old.ex.suspect !== e.suspect || old.ex.erratum !== e.erratum) {
              changedSources.add(s.id);
              var wasStaged = st.stagedMap.has(k);
              if (old.ex.body_hash !== e.body_hash || e.suspect || e.effective_status === "verified") {
                st.stagedMap.delete(k);
              }
              if (o.fromLiveSync) {
                var suf = (wasStaged && old.ex.body_hash !== e.body_hash) ? " (auto-unstaged)" : "";
                deltas.push({ msg: "Updated " + shortRef(s) + " " + (e.locator || e.slug) + suf, sourceId: s.id, exKey: k });
              }
            }
          });
        });
        var convsChanged = JSON.stringify(prevSnap.conventions || []) !== JSON.stringify(nextSnap.conventions || []);
        if (convsChanged) {
          L.detailCache.clear();
          L.detailPending.clear();
        } else {
          changedSources.forEach(function (sid) { L.detailCache.delete(sid); L.detailPending.delete(sid); });
        }
        var countChanged = nextSnap.sources.length !== (prevSnap.sources || []).length;
        st.snap = nextSnap;
        st.etag = nextSnap.version_etag || "";
        if (deltas.length) st.agentDeltas = st.agentDeltas.concat(deltas).slice(-12);
        L.rebuildSearchIndex();

        var affects = !o.fromLiveSync || countChanged || convsChanged || changedSources.size > 0;
        if (o.fromLiveSync && !countChanged && !convsChanged && changedSources.size > 0) {
          if (st.tab === "reader") affects = changedSources.has(st.activePaperId);
          else if (st.tab === "verify") affects = changedSources.has(st.verifyPaperId) || st.stagedMap.size > 0;
        }
        if (affects && typeof L.renderAll === "function") {
          L.renderAll({ preserveScroll: !o.resetScroll, skipUrl: true });
        } else if (typeof L.renderChrome === "function") {
          L.renderChrome();
        }
        if (typeof window.autocrankAckWorkspaceVersion === "function") window.autocrankAckWorkspaceVersion();
        return true;
      })
      .catch(function () { return false; });
  };

  var toastTimer = null;
  L.showToast = function (msg, undoLabel, onUndo) {
    var el = byId("lib-toast");
    if (!el) return;
    el.hidden = false;
    el.innerHTML = "<span>" + esc(msg) + "</span>"
      + (undoLabel ? '<button type="button" class="ctrl-xs" id="lib-toast-undo">' + esc(undoLabel) + "</button>" : "");
    if (undoLabel && onUndo) {
      var uBtn = byId("lib-toast-undo");
      if (uBtn) uBtn.onclick = function () { el.classList.remove("show"); el.hidden = true; onUndo(); };
    }
    el.classList.add("show");
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { el.classList.remove("show"); el.hidden = true; }, undoLabel ? 4600 : 2800);
  };

  window.autocrankLib = L;
})();
