(function () {
  "use strict";

  var dom = window.Autocrank.dom;
  var esc = dom.esc;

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
    var s = String(text || "")
      .replace(/\\begin\{[^}]+\}(?:\[[^\]]*\])?/g, " ")
      .replace(/\\end\{[^}]+\}/g, " ")
      .replace(/\\label\{[^}]+\}/g, "")
      .replace(/\\(?:left|right|bigl|bigr|Bigl|Bigr|biggl|biggr|Biggl|Biggr|big|Big|bigg|Bigg)(?![A-Za-z])/g, "")
      .replace(/\\q?quad(?![A-Za-z])/g, " ")
      .replace(/\\[,;:!]/g, "");
    for (var pass = 0; pass < 3; pass++) {
      s = s
        .replace(/\\(?:[dtc]?frac)\{([^{}]+)\}\{([^{}]+)\}/g, "$1/$2")
        .replace(/\\(?:[dt]?binom)\{([^{}]+)\}\{([^{}]+)\}/g, "C($1,$2)")
        .replace(/\\sqrt\{([^{}]+)\}/g, function (_, inner) { return inner.length === 1 ? ("√" + inner) : ("√(" + inner + ")"); })
        .replace(/\\pmod\{([^{}]+)\}/g, " (mod $1)")
        .replace(/\\(?:mathrm|operatorname|text|textit|textbf|texttt|textsf|mathsf|emph|mathbf|mathcal|mathfrak|mathscr|mathit|underline|overline|widehat|widetilde|hat|tilde|bar|vec)\{([^{}]+)\}/g, "$1");
    }
    s = s
      .replace(/\\(?:mathfrak|mathcal|mathbf|mathrm|mathit|mathscr|mathsf|mathtt)\s+([A-Za-z0-9])/g, "$1")
      .replace(/\\bmod(?![A-Za-z])/g, " mod ");
    return s
      .replace(/\\mathbb\{?([A-Za-z])\}?/g, function (_, ch) {
        var m = { R: "ℝ", C: "ℂ", Z: "ℤ", Q: "ℚ", N: "ℕ", F: "𝔽", P: "ℙ", H: "ℍ", A: "𝔸", G: "𝔾", T: "𝕋" };
        return m[ch.toUpperCase()] || ch;
      })
      .replace(/\\lambda(?![A-Za-z])/g, "λ").replace(/\\(?:varepsilon|epsilon)(?![A-Za-z])/g, "ε")
      .replace(/\\delta(?![A-Za-z])/g, "δ").replace(/\\mu(?![A-Za-z])/g, "μ").replace(/\\kappa(?![A-Za-z])/g, "κ")
      .replace(/\\alpha(?![A-Za-z])/g, "α").replace(/\\beta(?![A-Za-z])/g, "β").replace(/\\gamma(?![A-Za-z])/g, "γ")
      .replace(/\\(?:varphi|phi)(?![A-Za-z])/g, "φ").replace(/\\psi(?![A-Za-z])/g, "ψ")
      .replace(/\\vartheta(?![A-Za-z])/g, "ϑ").replace(/\\theta(?![A-Za-z])/g, "θ")
      .replace(/\\sigma(?![A-Za-z])/g, "σ").replace(/\\tau(?![A-Za-z])/g, "τ").replace(/\\omega(?![A-Za-z])/g, "ω")
      .replace(/\\zeta(?![A-Za-z])/g, "ζ").replace(/\\eta(?![A-Za-z])/g, "η").replace(/\\pi(?![A-Za-z])/g, "π")
      .replace(/\\nu(?![A-Za-z])/g, "ν").replace(/\\xi(?![A-Za-z])/g, "ξ").replace(/\\chi(?![A-Za-z])/g, "χ")
      .replace(/\\rho(?![A-Za-z])/g, "ρ").replace(/\\ell(?![A-Za-z])/g, "ℓ")
      .replace(/\\Gamma(?![A-Za-z])/g, "Γ").replace(/\\Delta(?![A-Za-z])/g, "Δ").replace(/\\Sigma(?![A-Za-z])/g, "Σ")
      .replace(/\\Omega(?![A-Za-z])/g, "Ω").replace(/\\Pi(?![A-Za-z])/g, "Π").replace(/\\Lambda(?![A-Za-z])/g, "Λ")
      .replace(/\\Theta(?![A-Za-z])/g, "Θ").replace(/\\Phi(?![A-Za-z])/g, "Φ").replace(/\\Psi(?![A-Za-z])/g, "Ψ")
      .replace(/\\Xi(?![A-Za-z])/g, "Ξ")
      .replace(/\\(?:le|leq)(?![A-Za-z])/g, "≤").replace(/\\(?:ge|geq)(?![A-Za-z])/g, "≥")
      .replace(/\\nleq(?![A-Za-z])/g, "≰").replace(/\\ngeq(?![A-Za-z])/g, "≱")
      .replace(/\\(?:neq|ne)(?![A-Za-z])/g, "≠").replace(/\\equiv(?![A-Za-z])/g, "≡")
      .replace(/\\nmid(?![A-Za-z])/g, "∤").replace(/\\mid(?![A-Za-z])/g, " | ")
      .replace(/\\in(?![A-Za-z])/g, "∈").replace(/\\notin(?![A-Za-z])/g, "∉")
      .replace(/\\(?:to|rightarrow)(?![A-Za-z])/g, "→").replace(/\\mapsto(?![A-Za-z])/g, "↦")
      .replace(/\\(?:implies|Rightarrow)(?![A-Za-z])/g, "⇒").replace(/\\(?:iff|Leftrightarrow)(?![A-Za-z])/g, "⇔")
      .replace(/\\subseteq(?![A-Za-z])/g, "⊆").replace(/\\supseteq(?![A-Za-z])/g, "⊇")
      .replace(/\\notsubset(?![A-Za-z])/g, "⊄").replace(/\\subset(?![A-Za-z])/g, "⊂").replace(/\\supset(?![A-Za-z])/g, "⊃")
      .replace(/\\(?:ldots|cdots|dotsb|dotsc|dotsi|dotsm|dotso|dots)(?![A-Za-z])/g, "…").replace(/\\bullet(?![A-Za-z])/g, "•")
      .replace(/\\ncong(?![A-Za-z])/g, "≇").replace(/\\cong(?![A-Za-z])/g, "≅").replace(/\\simeq(?![A-Za-z])/g, "≃").replace(/\\approx(?![A-Za-z])/g, "≈").replace(/\\nsim(?![A-Za-z])/g, "≁").replace(/\\sim(?![A-Za-z])/g, "∼")
      .replace(/\\otimes(?![A-Za-z])/g, "⊗").replace(/\\oplus(?![A-Za-z])/g, "⊕").replace(/\\circ(?![A-Za-z])/g, "∘")
      .replace(/\\setminus(?![A-Za-z])/g, "∖").replace(/\\(?:emptyset|varnothing)(?![A-Za-z])/g, "∅")
      .replace(/\\forall(?![A-Za-z])/g, "∀").replace(/\\exists(?![A-Za-z])/g, "∃")
      .replace(/\\partial(?![A-Za-z])/g, "∂").replace(/\\nabla(?![A-Za-z])/g, "∇")
      .replace(/\\nparallel(?![A-Za-z])/g, "∦").replace(/\\parallel(?![A-Za-z])/g, "∥").replace(/\\perp(?![A-Za-z])/g, "⊥")
      .replace(/\\langle(?![A-Za-z])/g, "⟨").replace(/\\rangle(?![A-Za-z])/g, "⟩")
      .replace(/\\lceil(?![A-Za-z])/g, "⌈").replace(/\\rceil(?![A-Za-z])/g, "⌉")
      .replace(/\\lfloor(?![A-Za-z])/g, "⌊").replace(/\\rfloor(?![A-Za-z])/g, "⌋")
      .replace(/\\propto(?![A-Za-z])/g, "∝").replace(/\\dagger(?![A-Za-z])/g, "†").replace(/\\star(?![A-Za-z])/g, "⋆")
      .replace(/\\wedge(?![A-Za-z])/g, "∧").replace(/\\vee(?![A-Za-z])/g, "∨").replace(/\\(?:neg|lnot)(?![A-Za-z])/g, "¬")
      .replace(/\\oint(?![A-Za-z])/g, "∮").replace(/\\int(?![A-Za-z])/g, "∫").replace(/\\colon(?![A-Za-z])/g, ":")
      .replace(/\\(?:cup|bigcup)(?![A-Za-z])/g, "∪").replace(/\\(?:cap|bigcap)(?![A-Za-z])/g, "∩")
      .replace(/\\pm(?![A-Za-z])/g, "±").replace(/\\mp(?![A-Za-z])/g, "∓").replace(/\\prod(?![A-Za-z])/g, "∏").replace(/\\coprod(?![A-Za-z])/g, "∐")
      .replace(/\\varprojlim(?![A-Za-z])/g, "lim←").replace(/\\varinjlim(?![A-Za-z])/g, "lim→")
      .replace(/\\infty(?![A-Za-z])/g, "∞").replace(/\\cdot(?![A-Za-z])/g, "·").replace(/\\times(?![A-Za-z])/g, "×").replace(/\\sum(?![A-Za-z])/g, "∑")
      .replace(/\^\{([0-9+-]+)\}/g, function (_, inner) {
        var sup = { "0": "⁰", "1": "¹", "2": "²", "3": "³", "4": "⁴", "5": "⁵", "6": "⁶", "7": "⁷", "8": "⁸", "9": "⁹", "+": "⁺", "-": "⁻" };
        return inner.split("").map(function (c) { return sup[c] || c; }).join("");
      })
      .replace(/\^([0-9])/g, function (_, d) { return "⁰¹²³⁴⁵⁶⁷⁸⁹"[parseInt(d, 10)] || ("^" + d); })
      .replace(/_\{([0-9+-]+)\}/g, function (_, inner) {
        var sub = { "0": "₀", "1": "₁", "2": "₂", "3": "₃", "4": "₄", "5": "₅", "6": "₆", "7": "₇", "8": "₈", "9": "₉", "+": "₊", "-": "₋" };
        return inner.split("").map(function (c) { return sub[c] || c; }).join("");
      })
      .replace(/_([0-9])/g, function (_, d) { return "₀₁₂₃₄₅₆₇₈₉"[parseInt(d, 10)] || ("_" + d); })
      .replace(/_\{([^{}]+)\}/g, function (_, inner) { return inner.length > 2 ? ("_(" + inner + ")") : ("_" + inner); })
      .replace(/\^\{([^{}]+)\}/g, function (_, inner) { return inner.length > 2 ? ("^(" + inner + ")") : ("^" + inner); })
      .replace(/(^|[.:;])\s*-\s+/g, "$1 ")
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
    if (el && typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(el);
  }

  function renderPaneMathLazy(host, preserveScroll) {
    if (!host) return;
    if (typeof window.Autocrank.renderMathLazy !== "function") {
      renderMath(host);
      return;
    }
    var notBody = host.querySelector(".lib-not-body");
    if (notBody) renderMath(notBody);
    var scopeBox = host.querySelector(".lib-scope-box");
    if (scopeBox) renderMath(scopeBox);
    host.querySelectorAll(".lib-paper-title, .lib-rail-paper-title, .lib-outline-item, .lib-center-paper-title").forEach(function (el) {
      var t = el.textContent || "";
      if (t.indexOf("$") !== -1 || t.indexOf("\\") !== -1) renderMath(el);
    });
    var atTop = !preserveScroll;
    var exScroll = host.querySelector("#lib-reader-scroll, #lib-verify-scroll");
    var exRows = host.querySelectorAll(".lib-ex-row");
    if (exRows.length) {
      window.Autocrank.renderMathLazy(exScroll || host, exRows, { atTop: atTop, eagerCount: 8, eagerMargin: 450, rootMargin: "450px 0px" });
    }
    var trBody = host.querySelector(".lib-transcript-body");
    if (trBody && trBody.children && trBody.children.length) {
      var trScroll = host.querySelector("#lib-doc-canvas") || trBody.closest(".lib-doc-canvas, .lib-pane-scroll") || host;
      window.Autocrank.renderMathLazy(trScroll, trBody.children, { atTop: atTop, eagerCount: 10, eagerMargin: 450, rootMargin: "450px 0px" });
    }
  }

  function makeExcerptDraft(ek, ex) {
    var defsMap = ex.defaults || {};
    var defsStr = Object.keys(defsMap).sort().map(function (dk) { return dk + " = " + defsMap[dk]; }).join("\n");
    return {
      exKey: ek, baseSha: ex.raw_sha256, baseHash: ex.body_hash,
      locator: ex.locator || "", pages: ex.pages || "",
      stmt: ex.verbatim_text || "", notes: ex.notes_text || "",
      convs: (ex.conventions || []).slice(),
      standing_assumptions: ex.standing_assumptions || "",
      defaults_text: defsStr
    };
  }

  function copyText(text, label) {
    window.Autocrank.dom.copyText(text)
      .then(function () { L.showToast(label || "Copied"); })
      .catch(function () { L.showToast("Copy failed"); });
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
        + '<div class="lib-pdf-slot-ph"><span class="mono">p. ' + pn + " / " + maxPg + "</span></div></div>"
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
    isReceiptBroken: isReceiptBroken,
    statusBadgeLabel: statusBadgeLabel, isMissingPdf: isMissingPdf,
    isExternalOnly: isExternalOnly, hasDoc: hasDoc, hasSevereScanFlag: hasSevereScanFlag,
    renderMath: renderMath, renderPaneMathLazy: renderPaneMathLazy, makeExcerptDraft: makeExcerptDraft, copyText: copyText, formatBibtexEntry: formatBibtexEntry,
    uniqueCitedCards: uniqueCitedCards, renderWordDiffPair: renderWordDiffPair,
    swapPdfFrame: swapPdfFrame, swapPdfStage: swapPdfStage, mountPdfPageStack: mountPdfPageStack,
    state: null, detailCache: dom.createLruCache(32), detailPending: new Map(), dismissedTexDiffs: new Set()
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
      selectedSpoolRef: boot.selected_spool_ref || null,
      initialSpoolMount: boot.initial_spool_mount || "",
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
      previewSourceId: null, // Zero default selection on Sources!
      selectedSources: new Set(),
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

      verifyPaperId: (initTab === "verify" && selSrc) ? selSrc : null,
      verifyExSlug: (initTab === "verify" && selEx) ? selEx : null,
      verifyViewPage: null,
      stagedMap: new Map(),
      expandedStaged: new Set(),
      selectedVerifyDiscard: new Set(),
      bulkBusy: false,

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

  L.pdfUrl = function (sid, page, externalTab) {
    var st = L.state;
    var hash = externalTab
      ? ((page != null && page > 0) ? ("#page=" + page) : "")
      : ((page != null && page > 0) ? ("#page=" + page + "&toolbar=0&navpanes=0&view=FitH") : "#toolbar=0&navpanes=0&view=FitH");
    if (st.staticExport) return st.includePdfs ? ((st.staticPrefix || "") + "library/pdf/" + encodeURIComponent(sid) + ".pdf" + hash) : null;
    return "/library/pdf/" + encodeURIComponent(sid) + hash;
  };

  L.pdfPageUrl = function (sid, page, dpi) {
    var st = L.state;
    if (!st || st.staticExport || !st.snap || !st.snap.pdf_png_available) return null;
    return "/library/pdf/" + encodeURIComponent(sid) + "/page/" + encodeURIComponent(String(page || 1)) + "?dpi=" + encodeURIComponent(String(dpi || 150));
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

  var detailSeqBySid = new Map();
  L.ensureSourceDetail = function (sid, opts) {
    var st = L.state;
    if (!sid || !st || st.staticExport) return Promise.resolve(L.detailCache.get(sid) || null);
    var force = !!(opts && opts.force);
    if (!force && L.detailCache.has(sid)) return Promise.resolve(L.detailCache.get(sid));
    if (!force && L.detailPending.has(sid)) return L.detailPending.get(sid);
    var seq = (detailSeqBySid.get(sid) || 0) + 1;
    detailSeqBySid.set(sid, seq);
    var url = "/library/" + encodeURIComponent(sid) + "/detail" + (st.activeThread ? ("?t=" + encodeURIComponent(st.activeThread)) : "");
    var p = fetch(url, { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (det) {
        if (detailSeqBySid.get(sid) === seq) L.detailPending.delete(sid);
        if (detailSeqBySid.get(sid) !== seq) return L.detailCache.get(sid) || null;
        if (det && det.source_id) {
          L.detailCache.set(sid, det);
          if (typeof L.onDetailLoaded === "function") L.onDetailLoaded(sid, det);
        }
        return det;
      })
      .catch(function () {
        if (detailSeqBySid.get(sid) === seq) L.detailPending.delete(sid);
        return null;
      });
    L.detailPending.set(sid, p);
    return p;
  };

  var snapshotSeq = 0;
  L.fetchSnapshotState = function (opts) {
    var st = L.state;
    if (!st || st.staticExport) return Promise.resolve(false);
    var o = opts || {};
    var seq = ++snapshotSeq;
    var url = "/api/library/state" + (st.activeThread ? ("?t=" + encodeURIComponent(st.activeThread)) : "");
    var hdrs = { "Accept": "application/json" };
    if (!o.force && st.etag) hdrs["If-None-Match"] = "\"" + st.etag + "\"";
    return fetch(url, { headers: hdrs, cache: "no-store" })
      .then(function (r) { return (r.status === 304 || !r.ok) ? null : r.json(); })
      .then(function (nextSnap) {
        if (seq !== snapshotSeq) return false;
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
        var liveSrcIds = new Set(nextSnap.sources.map(function (s) { return s.id; }));
        var livePendingKeys = new Set();
        nextSnap.sources.forEach(function (s) {
          (s.excerpts || []).forEach(function (e) {
            if (e.effective_status !== "verified") livePendingKeys.add(exKey(s.id, e.slug));
          });
        });
        Array.from(st.selectedSources).forEach(function (id) { if (!liveSrcIds.has(id)) st.selectedSources.delete(id); });
        if (st.selectedVerifyDiscard) {
          Array.from(st.selectedVerifyDiscard).forEach(function (k) { if (!livePendingKeys.has(k)) st.selectedVerifyDiscard.delete(k); });
        }
        st.openPaperIds = st.openPaperIds.filter(function (id) { return liveSrcIds.has(id); });
        if (st.previewSourceId && !liveSrcIds.has(st.previewSourceId)) st.previewSourceId = null;
        if (st.activePaperId && !liveSrcIds.has(st.activePaperId)) st.activePaperId = st.openPaperIds[0] || (nextSnap.sources[0] ? nextSnap.sources[0].id : null);
        if (st.verifyPaperId && !liveSrcIds.has(st.verifyPaperId)) st.verifyPaperId = null;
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
        dom.ackVersion();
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

  window.Autocrank.lib = L;
})();

// ---- Sources workspace ----
(function () {
  "use strict";

  var L = window.Autocrank.lib;
  if (!L) return;
  var esc = L.esc;

  function statusSummary(s, h) {
    var parts = [];
    if (h.missingPdf) parts.push('<span class="t-err">Missing PDF</span>');
    if (s.scan_flags.length) parts.push('<span class="t-warn">Scan note</span>');
    if (h.broken) parts.push('<span class="t-warn">' + h.broken + " changed</span>");
    if (h.suspect) parts.push('<span class="t-err">' + h.suspect + " suspect</span>");
    if (h.activeErrata) parts.push('<span class="t-warn">' + h.activeErrata + " erratum</span>");
    if (h.unverified) parts.push('<span class="t-warn">' + h.unverified + " to verify</span>");
    if (h.citedPreprint) parts.push('<span class="t-warn">Preprint</span>');
    if (h.citedUnbacked) parts.push('<span class="t-warn">Unbacked</span>');
    if (h.total) parts.push('<span class="mono subtle">' + h.verified + "/" + h.total + " verified</span>");
    else parts.push('<span class="subtle">0 excerpts' + (L.isExternalOnly(s) ? " · Citation only" : "") + "</span>");
    if (s.threads.length && !L.state.filters.thread) {
      parts.push('<span class="mono subtle">thread: ' + esc(s.threads[0]) + "</span>");
    }
    return parts.join(' <span class="subtle">&middot;</span> ');
  }

  function renderFixedSourceSlots(s) {
    var st = L.state;
    var docSlot = "";
    var pdfOk = s.has_pdf && (!st.staticExport || st.includePdfs);
    if (pdfOk) {
      docSlot = '<button type="button" class="lib-txt-link" data-open-full-modal="' + esc(s.id) + '" title="Preview PDF">PDF</button>';
    } else if (s.has_transcript) {
      docSlot = '<button type="button" class="lib-txt-link" data-open-reader="' + esc(s.id) + '">Text</button>';
    } else if (L.isMissingPdf(s) && !st.readOnly && s.can_hydrate_remote) {
      docSlot = '<button type="button" class="lib-txt-link err" data-hydrate-src="' + esc(s.id) + '">Fetch</button>';
    } else if (s.canonical_url || s.url) {
      docSlot = '<a class="lib-txt-link" href="' + esc(s.canonical_url || s.url) + '" target="_blank" rel="noopener" title="Open online source">Web &#8599;</a>';
    }
    var readCtrl = st.staticExport
      ? '<a class="lib-txt-link live" href="' + esc(L.sourceUrl(s.id, null, "reader")) + '">Read</a>'
      : '<button type="button" class="lib-txt-link live" data-open-reader="' + esc(s.id) + '">Read</button>';
    return '<div class="lib-src-slots" data-stop="1">'
      + '<div class="lib-src-slot-read">' + readCtrl + "</div>"
      + '<div class="lib-src-slot-doc">' + docSlot + "</div>"
      + "</div>";
  }

  L.getVisibleSourcesForSubtab = function () {
    var st = L.state;
    var scoped = L.getScopedSources();
    var groups = { attention: [], active: [], shelf: [] };
    for (var i = 0; i < scoped.length; i++) {
      var h = L.sourceHealth(scoped[i]);
      groups[h.bucket].push({ src: scoped[i], h: h });
    }
    var cmp = function (a, b) {
      switch (st.sortKey) {
        case "ref": return (a.src._ref || a.src.id).localeCompare(b.src._ref || b.src.id);
        case "title": return (a.src.title || a.src.citation).localeCompare(b.src.title || b.src.citation);
        case "year": return (parseInt(b.src.year, 10) || 0) - (parseInt(a.src.year, 10) || 0);
        case "cites": return b.h.total - a.h.total;
        default:
          return ((b.h.attention * 100 + b.h.unverified) - (a.h.attention * 100 + a.h.unverified))
            || (a.src._ref || a.src.id).localeCompare(b.src._ref || b.src.id);
      }
    };
    groups.attention.sort(cmp);
    groups.active.sort(cmp);
    groups.shelf.sort(cmp);

    var forceOpenShelf = L.hasActiveFilters() || st.srcBucket === "shelf" || st.snap.sources.length <= 15;
    var visibleGroups = st.srcBucket === "all"
      ? [
          { key: "attention", label: "Needs attention", items: groups.attention, dot: "err", collapsible: false, paginated: false },
          { key: "active", label: "Ready in active threads", items: groups.active, dot: "live", collapsible: false, paginated: false },
          { key: "shelf", label: "Reference shelf", items: groups.shelf, dot: "ok", collapsible: !forceOpenShelf, paginated: true }
        ]
      : [{
          key: st.srcBucket,
          label: st.srcBucket === "attention" ? "Needs attention" : st.srcBucket === "active" ? "Ready in active threads" : "Reference shelf",
          items: groups[st.srcBucket] || [],
          dot: st.srcBucket === "attention" ? "err" : st.srcBucket === "active" ? "live" : "ok",
          collapsible: false,
          paginated: st.srcBucket === "shelf"
        }];

    var visibleIds = [];
    visibleGroups.forEach(function (g) {
      if (g.collapsible && !st.shelfExpanded) return;
      var slice = g.paginated ? g.items.slice(0, st.shelfShowLimit) : g.items;
      slice.forEach(function (x) { visibleIds.push(x.src.id); });
    });
    return { scoped: scoped, groups: groups, visibleGroups: visibleGroups, visibleIds: visibleIds };
  };

  L.renderPreviewRailHtml = function () {
    var st = L.state;
    if (!st.previewSourceId) return "";
    var sel = L.findSource(st.previewSourceId);
    if (!sel) return "";
    if (!st.staticExport && !L.detailCache.has(sel.id)) L.ensureSourceDetail(sel.id);

    var exs = L.orderedExcerpts(sel);
    var h = L.sourceHealth(sel);
    var missing = L.isMissingPdf(sel);
    var pdfOk = sel.has_pdf && (!st.staticExport || st.includePdfs);
    var docLbl = pdfOk ? (sel.has_transcript ? "Scan + transcript" : "Local PDF") : missing ? "Missing PDF" : (sel.canonical_url || sel.url) ? "Online source" : "Citation only";
    var thTxt = sel.threads.length ? ("Thread: " + sel.threads.join(", ")) : "";
    var msTxt = (sel.manuscripts || []).map(function (slug) {
      var m = (st.snap.manuscripts || []).find(function (x) { return x.slug === slug; });
      return "Manuscript: " + (m ? m.title : slug);
    }).join(", ");

    var openBtn = st.staticExport
      ? '<a class="ctrl-xs primary lib-link-ctrl" href="' + esc(L.sourceUrl(sel.id, null, "reader")) + '">Open excerpts</a>'
      : '<button type="button" class="ctrl-xs primary" data-open-reader="' + esc(sel.id) + '">Open excerpts</button>';

    return '<aside class="lib-preview-rail" id="lib-preview-rail" aria-label="Source preview">'
      + '<div class="lib-rail-head">'
      + '<span class="truncate"><strong class="mono">' + esc(sel._ref || sel.id) + "</strong> &middot; " + esc(docLbl) + "</span>"
      + '<button type="button" class="ctrl-xs ghost" data-act="close-preview" aria-label="Close preview" title="Close preview (Esc)">&times;</button>'
      + "</div>"
      + '<div class="lib-pane-scroll lib-preview-body" id="lib-preview-body">'
      + '<div><div class="lib-prev-title">' + esc(sel.title || sel.citation) + "</div>"
      + '<div class="muted lib-prev-meta">'
      + (sel.authors ? esc(sel.authors) : "") + (sel.year ? (" (" + esc(sel.year) + ")") : "")
      + ((sel.authors || sel.year) ? " &middot; " : "")
      + '<button type="button" class="lib-rel-btn" data-copy-cite="' + esc(sel.cite_key || sel.id) + '">\\cite{' + esc(sel.cite_key || sel.id) + "}</button></div>"
      + (thTxt || msTxt ? '<div class="subtle lib-prev-ctx">' + esc([thTxt, msTxt].filter(Boolean).join(" · ")) + "</div>" : "")
      + '<div class="lib-prev-actions">'
      + (missing && !st.readOnly && sel.can_hydrate_remote
          ? '<button type="button" class="ctrl-xs primary" data-hydrate-src="' + esc(sel.id) + '">Fetch PDF</button><button type="button" class="ctrl-xs" data-open-reader="' + esc(sel.id) + '">Open excerpts</button>'
          : openBtn)
      + (pdfOk ? '<button type="button" class="ctrl-xs" data-open-full-modal="' + esc(sel.id) + '">Preview PDF</button>' : "")
      + (!pdfOk && (sel.canonical_url || sel.url) ? '<a class="ctrl-xs lib-link-ctrl" href="' + esc(sel.canonical_url || sel.url) + '" target="_blank" rel="noopener">Open online &#8599;</a>' : "")
      + (!st.readOnly && h.unverified ? '<button type="button" class="ctrl-xs ' + ((h.suspect || h.broken) ? "err-b" : "warn-b") + '" data-open-verify-src="' + esc(sel.id) + '">Verify ' + h.unverified + "</button>" : "")
      + (!st.readOnly ? '<button type="button" class="ctrl-xs ghost" data-act="src-edit-meta" data-sid="' + esc(sel.id) + '">Edit</button>' : "")
      + "</div></div>"
      + (h.suspect ? '<div class="lib-notice-bar err"><span>' + L.plural(h.suspect, "excerpt", "excerpts") + ' flagged suspect</span><button type="button" class="lib-txt-link err" data-open-verify-src="' + esc(sel.id) + '">Review &rarr;</button></div>' : "")
      + (sel.scan_flags.length ? '<div class="lib-notice-bar"><span>Scan note: ' + esc(sel.scan_flags.map(function (f) { return f.label; }).join(", ")) + '</span><button type="button" class="lib-txt-link warn" data-open-full-modal="' + esc(sel.id) + '">Inspect</button></div>' : "")
      + (sel.is_caveat ? '<div class="lib-notice-bar calm"><span>Unrefereed preprint' + (sel.threads.length ? " &middot; cited in active thread" : "") + "</span></div>" : "")
      + (exs.length
          ? exs.map(function (e) {
              var k = L.exKey(sel.id, e.slug);
              var stLbl = e.suspect ? '<span class="t-err">Suspect</span>'
                : L.isReceiptBroken(e.effective_status) ? '<span class="t-warn">Changed</span>'
                : e.effective_status !== "verified" ? '<span class="t-warn">Needs check</span>'
                : '<span class="subtle">Verified</span>';
              var readBtn = st.staticExport
                ? '<a class="lib-txt-link live" href="' + esc(L.sourceUrl(sel.id, e.slug, "reader")) + '">Read &rarr;</a>'
                : '<button type="button" class="lib-txt-link live" data-open-reader="' + esc(sel.id) + '" data-slug="' + esc(e.slug) + '">Read &rarr;</button>';
              var plainStmt = L.texToPlain(e.verbatim_text || "");
              return '<div class="lib-prev-ex' + ((e.suspect || L.isReceiptBroken(e.effective_status)) ? " err" : e.effective_status !== "verified" ? " warn" : "") + '">'
                + '<div class="lib-prev-ex-head">'
                + '<span><span class="mono">' + esc(L.formatExcerptLoc(e)) + "</span> &middot; " + stLbl + "</span>"
                + readBtn + "</div>"
                + '<div class="lib-prev-ex-title">' + esc(e.title) + "</div>"
                + (e.suspect && e.suspect_reason ? '<div class="t-err lib-prev-ex-susp">' + esc(e.suspect_reason) + "</div>" : "")
                + (e.erratum ? '<div class="t-warn lib-prev-ex-susp">Erratum: ' + esc(e.erratum) + "</div>" : "")
                + '<div class="lib-prev-ex-stmt">' + esc(plainStmt.slice(0, 140)) + (plainStmt.length > 140 ? "…" : "") + "</div></div>";
            }).join("")
          : '<div class="lib-prev-empty">No excerpts yet.' + (sel.ref_note ? (" " + esc(sel.ref_note)) : pdfOk ? " Open Excerpts to add excerpts from the PDF." : " No local PDF attached.")
            + (!st.readOnly ? '<div style="margin-top:8px"><button type="button" class="ctrl-xs" data-add-ex="' + esc(sel.id) + '">+ Add first excerpt</button></div>' : "")
            + "</div>")
      + "</div></aside>";
  };

  L.patchSourcesPreviewInPlace = function () {
    var st = L.state;
    var lay = L.byId("lib-sources-layout");
    if (!lay) return;
    lay.querySelectorAll(".lib-src-row.is-selected, .lib-src-table tr.is-selected").forEach(function (el) {
      el.classList.remove("is-selected");
    });
    if (st.previewSourceId) {
      var row = lay.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]');
      if (row) row.classList.add("is-selected");
    }
    var oldRail = L.byId("lib-preview-rail");
    if (!st.previewSourceId) {
      if (oldRail) oldRail.remove();
      return;
    }
    var html = L.renderPreviewRailHtml();
    var tmp = document.createElement("div");
    tmp.innerHTML = html;
    var nextRail = tmp.firstElementChild;
    if (oldRail && nextRail) oldRail.replaceWith(nextRail);
    else if (nextRail) lay.appendChild(nextRail);
    if (nextRail) L.renderMath(nextRail);
  };

  L.syncSelectionDomInPlace = function () {
    var st = L.state;
    var lay = L.byId("lib-sources-layout");
    if (!lay) return;
    lay.querySelectorAll("[data-bulk-chk]").forEach(function (cb) {
      var sid = cb.getAttribute("data-bulk-chk");
      var on = st.selectedSources.has(sid);
      cb.checked = on;
      var row = cb.closest(".lib-src-row, tr.data-row");
      if (row) row.classList.toggle("is-checked", on);
    });
    var toolsHost = L.byId("lib-sub-tools-host");
    if (toolsHost) toolsHost.innerHTML = renderSourcesSubTools(L.getVisibleSourcesForSubtab().scoped.length);
  };

  function renderFilterPopoverHtml() {
    var st = L.state;
    if (!st.filterPopOpen) return "";
    var threads = (st.snap.threads || []).map(function (t) { return t.slug; });
    var kinds = [];
    (st.snap.sources || []).forEach(function (s) {
      if (s.kind && kinds.indexOf(s.kind) === -1) kinds.push(s.kind);
    });
    kinds.sort();
    var activeCount = (st.filters.thread ? 1 : 0) + (st.filters.kind ? 1 : 0) + (st.filters.doc ? 1 : 0);

    return '<div class="lib-filter-pop" id="lib-filter-popover" data-stop="1">'
      + (threads.length ? '<div><div class="lib-filter-sec">Thread</div><div class="lib-filter-list">'
          + '<button type="button" class="lib-filter-opt' + (!st.filters.thread ? " is-active" : "") + '" data-set-thread=""><span>All threads</span></button>'
          + threads.map(function (th) {
              var cnt = (st.snap.sources || []).filter(function (s) { return s.threads.indexOf(th) >= 0; }).length;
              return '<button type="button" class="lib-filter-opt' + (st.filters.thread === th ? " is-active" : "") + '" data-set-thread="' + esc(th) + '"><span class="mono">' + esc(th) + '</span><span class="mono subtle">' + cnt + "</span></button>";
            }).join("")
          + "</div></div>" : "")
      + '<div><div class="lib-filter-sec">Document</div><div class="lib-filter-list">'
      + [["", "Any document"], ["pdf", "Has local PDF"], ["missing", "Missing PDF"], ["citation", "Citation only"]].map(function (d) {
          return '<button type="button" class="lib-filter-opt' + (st.filters.doc === d[0] ? " is-active" : "") + '" data-set-doc="' + d[0] + '"><span>' + d[1] + "</span></button>";
        }).join("")
      + "</div></div>"
      + (kinds.length ? '<div><div class="lib-filter-sec">Kind</div><div class="lib-filter-list">'
          + '<button type="button" class="lib-filter-opt' + (!st.filters.kind ? " is-active" : "") + '" data-set-kind=""><span>All kinds</span></button>'
          + kinds.map(function (k) {
              return '<button type="button" class="lib-filter-opt' + (st.filters.kind === k ? " is-active" : "") + '" data-set-kind="' + esc(k) + '"><span>' + esc(k) + "</span></button>";
            }).join("")
          + "</div></div>" : "")
      + (activeCount ? '<div class="lib-filter-foot"><button type="button" class="lib-txt-link live" data-act="clear-all-filters">Clear filters</button></div>' : "")
      + "</div>";
  }

  function renderSourcesSubTools(scopedCount) {
    var st = L.state;
    var bulkCount = st.selectedSources.size;
    if (bulkCount > 0) {
      var fetchableCount = Array.from(st.selectedSources).map(L.findSource).filter(function (s) {
        return s && L.isMissingPdf(s) && s.can_hydrate_remote;
      }).length;
      return '<div class="lib-sub-controls">'
        + '<strong class="mono">' + bulkCount + " selected</strong>"
        + (!st.staticExport ? '<button type="button" class="ctrl-xs primary" data-act="bulk-open-reader">Open in Excerpts</button>' : "")
        + '<button type="button" class="ctrl-xs" data-act="bulk-copy-bib">Copy BibTeX</button>'
        + (!st.readOnly && !st.staticExport && fetchableCount > 0
            ? '<button type="button" class="ctrl-xs" data-act="bulk-fetch-pdfs"' + (st.bulkBusy ? " disabled" : "") + '>' + (st.bulkBusy ? "Fetching..." : ("Fetch PDFs (" + fetchableCount + ")")) + "</button>"
            : "")
        + (!st.readOnly && !st.staticExport
            ? '<button type="button" class="ctrl-xs err-b" data-act="bulk-remove-sources"' + (st.bulkBusy ? " disabled" : "") + '>Remove</button>'
            : "")
        + '<button type="button" class="ctrl-xs ghost" data-act="clear-sel">Clear selection</button>'
        + "</div>";
    }
    var activeCount = (st.filters.thread ? 1 : 0) + (st.filters.kind ? 1 : 0) + (st.filters.doc ? 1 : 0);
    var chips = []
      .concat(st.filters.thread ? ['<button type="button" class="lib-filter-chip" data-set-thread="">' + esc(st.filters.thread) + " &times;</button>"] : [])
      .concat(st.filters.doc ? ['<button type="button" class="lib-filter-chip" data-set-doc="">' + esc(st.filters.doc) + " &times;</button>"] : [])
      .concat(st.filters.kind ? ['<button type="button" class="lib-filter-chip" data-set-kind="">' + esc(st.filters.kind) + " &times;</button>"] : [])
      .concat(st.filters.query ? ['<button type="button" class="lib-filter-chip" data-act="clear-src-query">"' + esc(st.filters.query.slice(0, 18)) + '" &times;</button>'] : [])
      .join("");

    return '<div class="lib-sub-controls">'
      + chips
      + (st.filters.thread && scopedCount && !st.staticExport ? '<button type="button" class="ctrl-xs" data-act="open-thread-reader">Open ' + scopedCount + " in Excerpts</button>" : "")
      + '<div class="lib-pop-anchor">'
      + '<button type="button" class="ctrl-xs' + (activeCount || st.filterPopOpen ? " active" : "") + '" id="lib-filter-btn" data-act="toggle-filter-pop" aria-expanded="' + st.filterPopOpen + '">Filter' + (activeCount ? (" (" + activeCount + ")") : "") + ' &#9662;</button>'
      + renderFilterPopoverHtml() + "</div>"
      + '<select class="ctrl-xs lib-sort-sel" id="lib-src-sort" aria-label="Sort sources">'
      + '<option value="attention"' + (st.sortKey === "attention" ? " selected" : "") + '>Sort: Priority</option>'
      + '<option value="ref"' + (st.sortKey === "ref" ? " selected" : "") + '>Sort: Ref</option>'
      + '<option value="year"' + (st.sortKey === "year" ? " selected" : "") + '>Sort: Year</option>'
      + '<option value="cites"' + (st.sortKey === "cites" ? " selected" : "") + '>Sort: Excerpts</option>'
      + '<option value="title"' + (st.sortKey === "title" ? " selected" : "") + '>Sort: Title</option></select>'
      + '<div class="ms-seg ms-seg-xs" role="group" aria-label="Sources layout">'
      + '<button type="button" class="' + (st.sourcesView === "cards" ? "is-active" : "") + '" data-src-view="cards">Cards</button>'
      + '<button type="button" class="' + (st.sourcesView === "table" ? "is-active" : "") + '" data-src-view="table">Table</button>'
      + "</div></div>";
  }

  L.renderSourcesView = function () {
    var st = L.state;
    if (!st.snap.sources.length) {
      return '<div class="lib-sources-layout" id="lib-sources-layout"><div class="lib-sources-main"><div class="lib-pane-scroll">'
        + '<div class="lib-onboard-wrap">'
        + "<h1>Reference library</h1>"
        + '<p>Register papers, books, scanned lecture notes, Stacks/Kerodon tags, or Mathlib declarations once, pin verbatim theorem excerpts with verification receipts, and cite them as <code class="mono">source#excerpt</code>.</p>'
        + (!st.readOnly ? '<div class="lib-onboard-cta"><button type="button" class="ctrl-sm primary" id="lib-empty-add-btn" data-lib-add-open="1">+ Add your first source</button></div>' : "")
        + '<div class="lib-onboard-grid">'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="arxiv"' + (st.readOnly ? " disabled" : "") + '><strong>arXiv &amp; DOIs</strong><code>1812.11256 · 10.1007/...</code><span>Downloads PDF and unpacked .tex for theorem extraction.</span></button>'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="scan"' + (st.readOnly ? " disabled" : "") + '><strong>Scanned lecture notes</strong><code>autocrank source add ./lec.pdf --scanned</code><span>Renders pages for visual reading and supports tracked transcripts.</span></button>'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="grouped"' + (st.readOnly ? " disabled" : "") + '><strong>Grouped &amp; formal refs</strong><code>stacks:01W6 · mathlib:Decl</code><span>Tracks online tags and Lean declarations cleanly.</span></button>'
        + "</div></div></div></div></div>";
    }

    var allSrcs = st.snap.sources;
    var allAtt = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "attention"; }).length;
    var allAct = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "active"; }).length;
    var allShf = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "shelf"; }).length;

    var vis = L.getVisibleSourcesForSubtab();
    var scoped = vis.scoped;
    var visibleGroups = vis.visibleGroups;
    var bodyHtml = "";

    if (!scoped.length) {
      bodyHtml = '<div class="lib-empty-state"><strong>No sources match these filters</strong>'
        + '<button type="button" class="ctrl-xs" data-act="clear-all-filters">Clear filters</button></div>';
    } else if (st.sourcesView === "table") {
      var allChecked = vis.visibleIds.length > 0 && vis.visibleIds.every(function (id) { return st.selectedSources.has(id); });
      var flat = [];
      visibleGroups.forEach(function (g) { g.items.forEach(function (x) { flat.push(x); }); });
      bodyHtml = '<table class="lib-src-table"><thead><tr>'
        + '<th style="width:32px"><input type="checkbox" class="lib-chk" id="lib-select-all-vis" data-act="toggle-vis-sel"' + (allChecked ? " checked" : "") + ' aria-label="Select all visible" /></th>'
        + '<th style="width:76px">Ref</th><th>Title &amp; Authors</th><th style="width:60px">Year</th>'
        + '<th style="width:320px">Status</th><th style="width:128px;text-align:right">Open</th>'
        + "</tr></thead><tbody>"
        + flat.map(function (entry) {
            var s = entry.src, h = entry.h;
            var isSel = st.previewSourceId === s.id;
            var isChk = st.selectedSources.has(s.id);
            return '<tr class="data-row' + (isSel ? " is-selected" : "") + (isChk ? " is-checked" : "") + '" data-src-row="' + esc(s.id) + '">'
              + '<td data-stop="1"><input type="checkbox" class="lib-chk" data-bulk-chk="' + esc(s.id) + '"' + (isChk ? " checked" : "") + ' aria-label="Select ' + esc(s._ref || s.id) + '" /></td>'
              + '<td class="mono" style="font-weight:600">' + esc(s._ref || s.id) + "</td>"
              + '<td><div class="lib-tbl-title">' + esc(s.title || s.citation) + '</div><div class="lib-tbl-sub">' + esc([s.authors, s.kind].filter(Boolean).join(" · ")) + "</div></td>"
              + '<td class="mono muted">' + esc(s.year || "") + "</td>"
              + '<td style="font-size:11.5px">' + statusSummary(s, h) + "</td>"
              + '<td style="text-align:right" data-stop="1">' + renderFixedSourceSlots(s) + "</td></tr>";
          }).join("") + "</tbody></table>";
    } else {
      bodyHtml = visibleGroups.map(function (grp) {
        if (!grp.items.length) return "";
        var collapsed = grp.collapsible && !st.shelfExpanded;
        var slice = grp.paginated ? grp.items.slice(0, st.shelfShowLimit) : grp.items;
        var head = '<div class="lib-grp-head' + (grp.collapsible ? " is-click" : "") + '"'
          + (grp.collapsible ? ' data-act="toggle-shelf" role="button" tabindex="0"' : "") + ">"
          + (grp.collapsible ? '<span class="mono">' + (collapsed ? "&#9656;" : "&#9662;") + "</span>" : '<span class="lib-dot ' + grp.dot + '"></span>')
          + "<span>" + esc(grp.label) + '</span><span class="mono subtle">' + grp.items.length + "</span>"
          + (grp.collapsible && collapsed ? '<span class="subtle" style="margin-left:auto;font-weight:400">Click to expand</span>' : "")
          + "</div>";
        if (collapsed) return head;
        return head + '<div class="lib-src-grid">' + slice.map(function (entry) {
          var s = entry.src, h = entry.h;
          var isSel = st.previewSourceId === s.id;
          var isChk = st.selectedSources.has(s.id);
          return '<div class="lib-src-row' + (isSel ? " is-selected" : "") + (isChk ? " is-checked" : "") + '" data-src-row="' + esc(s.id) + '">'
            + '<div class="lib-src-chk-col" data-stop="1"><input type="checkbox" class="lib-chk" data-bulk-chk="' + esc(s.id) + '"' + (isChk ? " checked" : "") + ' aria-label="Select ' + esc(s._ref || s.id) + '" /></div>'
            + '<div class="lib-src-ref">' + esc(s._ref || s.id) + "</div>"
            + '<div class="lib-src-body">'
            + '<div class="lib-src-title-row"><div class="lib-src-title" title="' + esc(L.texToPlain(s.title || s.citation)) + '">' + esc(s.title || s.citation) + "</div>" + renderFixedSourceSlots(s) + "</div>"
            + '<div class="lib-src-meta">' + esc([s.authors, s.year, s.kind, s.has_transcript ? "Scan + transcript" : ""].filter(Boolean).join(" · ")) + "</div>"
            + '<div class="lib-src-status">' + statusSummary(s, h) + "</div>"
            + "</div></div>";
        }).join("") + "</div>"
          + (grp.paginated && grp.items.length > slice.length
              ? '<div class="lib-shelf-more"><button type="button" class="ctrl-xs" data-act="shelf-more">Show ' + Math.min(40, grp.items.length - slice.length) + " more (" + (grp.items.length - slice.length) + " left)</button></div>"
              : "");
      }).join("");
    }

    var tabsHtml = '<div class="lib-sub-tabs">'
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "all" ? " is-active" : "") + '" data-src-bucket="all">All <span class="mono subtle">' + allSrcs.length + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "attention" ? " is-active" : "") + '" data-src-bucket="attention">' + (allAtt ? '<span class="lib-dot warn"></span>' : "") + 'Needs attention <span class="mono subtle">' + allAtt + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "active" ? " is-active" : "") + '" data-src-bucket="active">Ready (active) <span class="mono subtle">' + allAct + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "shelf" ? " is-active" : "") + '" data-src-bucket="shelf">Shelf <span class="mono subtle">' + allShf + "</span></button>"
      + "</div>";

    return '<div class="lib-sources-layout" id="lib-sources-layout">'
      + '<div class="lib-sources-main">'
      + '<div class="lib-subbar">' + tabsHtml + '<div id="lib-sub-tools-host">' + renderSourcesSubTools(scoped.length) + "</div></div>"
      + '<div class="lib-pane-scroll" id="lib-sources-scroll" data-sources-ws="1">' + bodyHtml + "</div>"
      + "</div>"
      + L.renderPreviewRailHtml()
      + "</div>";
  };
})();

// ---- Library controller & event wiring ----
(function () {
  "use strict";

  var L = window.Autocrank.lib;
  if (!L) return;
  var esc = L.esc;
  var dom = window.Autocrank.dom || {};
  var detailLoadedPending = new Set();
  var detailLoadedRaf = 0;
  var hePreviewDebounce = null;

  L.confirmDiscardDirty = function () {
    if (window.Autocrank.dirty) {
      if (!window.confirm("You have unsaved excerpt edits. Discard them?")) return false;
      window.Autocrank.dirtyScope("library", false);
    }
    if (L.state) { L.state.editingFullKey = null; L.state.editingNoteKey = null; L.state.activeDraft = null; }
    return true;
  };

  /* ---------- Header Chrome, Popovers & Agent Deltas ---------- */
  L.renderChrome = function () {
    var st = L.state;
    if (!st) return;

    var tabBtns = document.querySelectorAll("#lib-mode-tabs [data-lib-tab]");
    tabBtns.forEach(function (b) {
      var k = b.getAttribute("data-lib-tab");
      var on = st.tab === k;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });

    var cntS = L.byId("lib-cnt-sources");
    if (cntS) cntS.textContent = String(st.snap.sources.length);
    var cntP = L.byId("lib-cnt-spools");
    if (cntP) cntP.textContent = String((st.snap.spools || []).length);

    var pend = L.totalPending();
    var stagedN = L.getActiveStagedList().length;
    var cntV = L.byId("lib-cnt-verify");
    if (cntV) cntV.textContent = pend + (stagedN ? (" · " + stagedN + " queued") : "");
    var dotV = L.byId("lib-verify-dot");
    if (dotV) dotV.innerHTML = pend ? '<span class="lib-dot warn"></span>' : "";

    var fromHost = L.byId("lib-from-crumb");
    if (fromHost) {
      if (st.fromCard && !st.staticExport) {
        var parts = st.fromCard.split("/");
        var href = "/t/" + encodeURIComponent(parts[0]) + "/c/" + encodeURIComponent(parts[1] || "");
        var cardRef = parts[0] + "/" + (parts[1] || "");
        fromHost.innerHTML = '<a class="lib-from-crumb" href="' + esc(href) + '" data-card-modal="' + esc(cardRef) + '">&larr; Back to ' + esc(st.fromCard) + "</a>";
      } else fromHost.innerHTML = "";
    }

    var deltaHost = L.byId("lib-delta-host");
    if (deltaHost) {
      if (st.agentDeltas.length) {
        var last = st.agentDeltas[st.agentDeltas.length - 1];
        deltaHost.innerHTML = '<button type="button" class="ctrl-xs lib-delta-btn" data-open-reader="' + esc(last.sourceId) + '" data-slug="' + esc(L.parseExKey(last.exKey).slug) + '">'
          + '<span class="lib-dot live"></span>' + esc(last.msg) + (st.agentDeltas.length > 1 ? (" (+" + (st.agentDeltas.length - 1) + ")") : "") + "</button>";
      } else deltaHost.innerHTML = "";
    }

    // Permanent Reader-only layout switcher in .lib-header-right -> ZERO Excerpts trap!
    var layHost = L.byId("lib-reader-layout-host");
    if (layHost) {
      if (st.tab === "reader") {
        var src = L.findSource(st.activePaperId) || st.snap.sources[0];
        var canDoc = L.hasDoc(src);
        var eff = L.effectiveReaderLayout(src);
        layHost.innerHTML = '<div class="ms-seg" role="group" aria-label="Excerpts pane layout">'
          + '<button type="button" class="' + (eff === "excerpts" ? "is-active" : "") + '" data-layout="excerpts">Excerpts</button>'
          + '<button type="button" class="' + (eff === "split" ? "is-active" : "") + '" data-layout="split"' + (canDoc ? "" : ' disabled title="No local PDF or transcript attached"') + ">Split</button>"
          + '<button type="button" class="' + (eff === "source" ? "is-active" : "") + '" data-layout="source"' + (canDoc ? "" : ' disabled title="No local PDF or transcript attached"') + ">Document</button>"
          + '</div><span class="lib-hdr-div"></span>';
      } else layHost.innerHTML = "";
    }

    var addBtn = L.byId("lib-add-source-btn");
    if (addBtn) {
      addBtn.classList.toggle("primary", st.tab === "sources" || st.tab === "spools");
      addBtn.textContent = st.tab === "spools" ? "+ Add spool" : "+ Add source";
    }
    var searchWrap = L.byId("lib-search-wrap");
    if (searchWrap) searchWrap.hidden = st.tab === "spools";

    L.renderIssuesPopover();
  };

  /* ---------- Navigation & URL Sync ---------- */
  L.openInReader = function (sid, slug, page, saveBackCrumb) {
    var st = L.state;
    if (st.staticExport) { window.location = L.sourceUrl(sid, slug || null, "reader"); return; }
    if (!L.confirmDiscardDirty()) return;
    var src = L.findSource(sid);
    if (!src) return;
    if (saveBackCrumb && st.tab === "reader" && st.activePaperId && st.activePaperId !== sid) {
      var prevS = L.findSource(st.activePaperId);
      if (prevS) st.backCrumb = { sid: prevS.id, ref: prevS._ref || prevS.id, slug: st.activeExSlug, page: st.activePage };
    } else if (!saveBackCrumb) st.backCrumb = null;

    if (st.fullModal) L.closeFullSourceModal();
    st.tab = "reader";
    if (st.openPaperIds.indexOf(sid) === -1) st.openPaperIds.unshift(sid);
    if (st.openPaperIds.length > 12) st.openPaperIds = st.openPaperIds.slice(0, 12);
    L.saveOpenPapers();
    st.activePaperId = sid;
    st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null;
    st.searchOpen = false; st.issuesOpen = false; st.railFilter = "";

    var ordered = L.orderedExcerpts(src);
    var ex = slug ? ordered.find(function (e) { return e.slug === slug; }) : null;
    if (!ex && page) ex = ordered.find(function (e) { return e.page_start === page; }) || null;
    if (!ex && !page) ex = ordered[0] || null;
    st.activeExSlug = ex ? ex.slug : null;
    st.activePage = page || (ex && ex.page_start) || 1;
    L.renderAll({ preserveScroll: false });
    if (st.activeExSlug) {
      requestAnimationFrame(function () {
        var row = L.byId("ex-" + src.id + "__" + st.activeExSlug);
        if (row) row.scrollIntoView({ behavior: "smooth", block: "nearest" });
      });
    }
  };

  L.syncUrl = function (opts) {
    var st = L.state;
    if (!st || st.staticExport || (opts && opts.skipUrl) || !window.history || typeof window.history.pushState !== "function") return;
    var nextUrl;
    if (st.tab === "spools") {
      var basePath = st.selectedSpoolRef ? ("/library/" + st.selectedSpoolRef) : "/library/spools";
      nextUrl = st.activeThread ? (basePath + "?t=" + encodeURIComponent(st.activeThread)) : basePath;
    } else {
      var sid = null, slug = null;
      if (st.tab === "reader") { sid = st.activePaperId; slug = st.activeExSlug; }
      else if (st.tab === "verify") { sid = st.verifyPaperId; slug = st.verifyExSlug; }
      nextUrl = L.sourceUrl(sid, slug, st.tab);
    }
    if (nextUrl !== location.pathname + location.search) {
      try {
        if (opts && opts.replace) history.replaceState({ lib: 1 }, "", nextUrl);
        else history.pushState({ lib: 1 }, "", nextUrl);
        if (typeof window.Autocrank.syncNavUrl === "function") window.Autocrank.syncNavUrl();
      } catch (_) {}
    }
  };

  /* ---------- Main Render Coordinator ---------- */
  L.renderAll = function (opts) {
    var st = L.state;
    if (!st) return;
    var o = opts || {};
    var prevScroll = 0;
    if (o.preserveScroll) {
      var curSc = L.byId(st.tab === "sources" ? "lib-sources-scroll" : st.tab === "reader" ? "lib-reader-scroll" : "lib-verify-scroll");
      if (curSc) prevScroll = curSc.scrollTop;
    }

    L.renderChrome();
    L.renderSearchPopover();

    var host = L.byId("lib-workspace");
    if (!host) return;
    if (typeof L.destroyMdEditor === "function") L.destroyMdEditor();
    if (st.tab === "sources") {
      host.innerHTML = L.renderSourcesView();
      L.renderMath(host);
      if (o.preserveScroll) { var sc = L.byId("lib-sources-scroll"); if (sc) sc.scrollTop = prevScroll; }
    } else if (st.tab === "reader") {
      host.innerHTML = L.renderReaderTab();
      if (o.preserveScroll) { var rsc = L.byId("lib-reader-scroll"); if (rsc) rsc.scrollTop = prevScroll; }
      L.renderPaneMathLazy(host, !!o.preserveScroll);
      L.mountReaderDocument();
      if (typeof L.mountMdEditor === "function") L.mountMdEditor(host);
      bindReaderInputs();
    } else if (st.tab === "spools") {
      host.innerHTML = typeof L.renderSpoolsTab === "function" ? L.renderSpoolsTab() : "";
      if (typeof L.mountSpoolsTab === "function") L.mountSpoolsTab(host);
    } else {
      host.innerHTML = L.renderVerifyTab();
      if (o.preserveScroll) { var vsc = L.byId("lib-verify-scroll"); if (vsc) vsc.scrollTop = prevScroll; }
      L.renderPaneMathLazy(host, !!o.preserveScroll);
      L.mountVerifyWitness();
      if (typeof L.mountMdEditor === "function") L.mountMdEditor(host);
    }
    L.syncUrl(o);
  };

  function bindReaderInputs() {
    var st = L.state;
    var rs = L.byId("lib-rail-search");
    if (rs) {
      rs.oninput = function (ev) {
        st.railFilter = ev.target.value;
        st.railSearchIdx = 0;
        if (!L.patchRailPopoverInPlace || !L.patchRailPopoverInPlace()) {
          var pos = ev.target.selectionStart;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var rs2 = L.byId("lib-rail-search");
          if (rs2) { rs2.focus(); try { rs2.setSelectionRange(pos, pos); } catch (_) {} }
        }
      };
      rs.onkeydown = function (ev) {
        var rows = document.querySelectorAll("#lib-rail-pop .lib-pop-row");
        if (ev.key === "ArrowDown" && rows.length) { ev.preventDefault(); st.railSearchIdx = Math.min(rows.length - 1, st.railSearchIdx + 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.railSearchIdx); }); }
        else if (ev.key === "ArrowUp" && rows.length) { ev.preventDefault(); st.railSearchIdx = Math.max(0, st.railSearchIdx - 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.railSearchIdx); }); }
        else if (ev.key === "Enter" && rows[st.railSearchIdx]) { ev.preventDefault(); rows[st.railSearchIdx].click(); }
      };
    }
    var pi = L.byId("lib-reader-pg-inp");
    if (pi) pi.onchange = function (ev) {
      var det = st.activePaperId ? L.detailCache.get(st.activePaperId) : null;
      var maxPg = (det && det.pdf_page_count) || parseInt(ev.target.max, 10) || 5000;
      var parsed = parseInt(ev.target.value, 10);
      var pg = Math.max(1, Math.min(maxPg, isNaN(parsed) ? 1 : parsed));
      ev.target.value = String(pg);
      st.activePage = pg;
      L.scrollReaderDocToPage(pg);
    };
  }

  /* ---------- Incremental Detail Patching (never clobbers live editors or PDF scroll!) ---------- */
  L.onDetailLoaded = function (sid) {
    if (!L.state || !sid) return;
    detailLoadedPending.add(sid);
    if (!detailLoadedRaf) detailLoadedRaf = requestAnimationFrame(flushDetailLoaded);
  };

  function flushDetailLoaded() {
    detailLoadedRaf = 0;
    var sids = Array.from(detailLoadedPending);
    detailLoadedPending.clear();
    var st = L.state;
    if (!st || !sids.length) return;
    if (st.fullModal && sids.indexOf(st.fullModal.sourceId) >= 0) L.renderFullSourceModal();
    if (st.tab === "sources" && st.previewSourceId && sids.indexOf(st.previewSourceId) >= 0) {
      L.patchSourcesPreviewInPlace();
      return;
    }
    if (st.editingFullKey || st.editingNoteKey) return;
    if (st.tab === "reader" && sids.indexOf(st.activePaperId) >= 0) {
      var src = L.findSource(st.activePaperId);
      var det = L.detailCache.get(st.activePaperId);
      // Patch left column in place; mount full PNG stack if pdf_page_count just arrived!
      var prevTop = (L.byId("lib-reader-scroll") || {}).scrollTop || 0;
      var tmp = document.createElement("div");
      tmp.innerHTML = L.renderReaderTab();
      var oldLeft = L.byId("lib-excerpts-col"), newLeft = tmp.querySelector("#lib-excerpts-col");
      if (oldLeft && newLeft) {
        oldLeft.replaceWith(newLeft);
        var sc2 = L.byId("lib-reader-scroll"); if (sc2) sc2.scrollTop = prevTop;
        L.renderPaneMathLazy(newLeft, prevTop > 0);
      }
      var curCanvas = L.byId("lib-doc-canvas");
      var needStack = det && det.pdf_page_count && curCanvas && curCanvas.getAttribute("data-stack-src") !== src.id;
      var isTr = src && L.docModeFor(src) === "transcript";
      if (needStack || isTr) {
        var oldRight = L.byId("lib-source-col"), newRight = tmp.querySelector("#lib-source-col");
        if (oldRight && newRight) {
          oldRight.replaceWith(newRight);
          L.renderPaneMathLazy(newRight, false);
          L.mountReaderDocument();
          bindReaderInputs();
        }
      }
      return;
    }
    if (st.tab === "verify" && sids.indexOf(st.verifyPaperId) >= 0) {
      L.renderAll({ preserveScroll: true, skipUrl: true });
    }
  }

  function openActionMenu(exKey, btn) {
    var menu = L.byId("lib-action-menu");
    var found = L.findExcerptByKey(exKey);
    if (!menu || !found) return;
    var src = found.src, ex = found.ex;
    var promptUrl = "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/context-prompt";
    menu.innerHTML = '<button type="button" role="menuitem" data-audit-claim="' + esc(exKey) + '">Audit as claim&hellip;</button>'
      + '<button type="button" role="menuitem" data-open-suspect="' + esc(exKey) + '">' + (ex.suspect ? "Resolve suspect flag…" : "Flag as suspect…") + "</button>"
      + '<button type="button" role="menuitem" data-open-erratum="' + esc(exKey) + '">' + (ex.erratum ? "Edit erratum…" : "Record erratum…") + "</button>"
      + '<button type="button" role="menuitem" data-copy-prompt="' + esc(promptUrl) + '">Copy agent context</button>';
    var r = btn.getBoundingClientRect();
    menu.hidden = false;
    menu.style.top = Math.min(window.innerHeight - 160, r.bottom + 4) + "px";
    menu.style.left = Math.max(8, r.right - 176) + "px";
  }

  /* ---------- Event Delegation & Global Listeners ---------- */
  function bindEvents() {
    dom.bindDragHandle(document, {
      selector: "#lib-splitter",
      draggingClass: "dragging",
      onMove: function (ev) {
        var sp = L.byId("lib-split-two"); if (!sp) return;
        var r = sp.getBoundingClientRect();
        if (!r.width || r.width <= 0) return;
        L.state.splitPct = Math.round(Math.max(28, Math.min(72, ((ev.clientX - r.left) / r.width) * 100)) * 10) / 10;
        sp.style.setProperty("--lib-split-pct", L.state.splitPct + "%");
      },
      onEnd: function () {
        L.savePref("autocrank_lib_split_pct", L.state.splitPct);
      },
      onReset: function () {
        L.state.splitPct = 50;
        var sp = L.byId("lib-split-two");
        if (sp) sp.style.setProperty("--lib-split-pct", "50%");
        L.savePref("autocrank_lib_split_pct", 50);
      }
    });

    document.addEventListener("submit", function (ev) {
      var form = ev.target;
      if (!form || !form.matches) return;
      if (form.matches("form.lib-hash-editor")) {
        ev.preventDefault();
        var sub = ev.submitter;
        L.saveHashEditor(form, !!(sub && sub.getAttribute("data-he-stage") === "1"));
      } else if (form.matches("form.lib-note-ed")) {
        ev.preventDefault();
        L.saveQuickNote(form);
      }
    });

    document.addEventListener("input", function (ev) {
      var st = L.state;
      var t = ev.target;
      if (!st || !t || !t.getAttribute) return;
      if (t.matches("form.lib-note-ed textarea")) {
        var nek = t.getAttribute("data-draft-ex") || (t.closest("form.lib-note-ed") && t.closest("form.lib-note-ed").getAttribute("data-note-form"));
        var nfound = nek ? L.findExcerptByKey(nek) : null;
        if (nfound) {
          if (!st.activeDraft || st.activeDraft.exKey !== nek) {
            st.activeDraft = L.makeExcerptDraft(nek, nfound.ex);
          }
          st.activeDraft.notes = t.value;
        }
        window.Autocrank.dirtyScope("library", true);
        return;
      }
      var df = t.getAttribute("data-draft-field");
      if (!df) return;
      var ek = t.getAttribute("data-draft-ex"), found = L.findExcerptByKey(ek);
      if (!found) return;
      if (!st.activeDraft || st.activeDraft.exKey !== ek) {
        st.activeDraft = L.makeExcerptDraft(ek, found.ex);
      }
      st.activeDraft[df] = t.value;
      window.Autocrank.dirtyScope("library", true);
      var lbl = L.byId("lib-ed-status"); if (lbl) lbl.textContent = "Unsaved changes";
      if (df === "stmt") {
        var val = t.value;
        if (hePreviewDebounce) clearTimeout(hePreviewDebounce);
        hePreviewDebounce = setTimeout(function () {
          hePreviewDebounce = null;
          var prev = L.byId("lib-he-preview");
          if (prev) { prev.textContent = val; L.renderMath(prev); }
        }, 120);
      }
    });

    document.addEventListener("change", function (ev) {
      var st = L.state, t = ev.target;
      if (!st || !t || !t.getAttribute) return;
      var addConvEx = t.getAttribute("data-draft-conv-add");
      if (addConvEx && t.value) {
        var found = L.findExcerptByKey(addConvEx);
        if (found) {
          if (!st.activeDraft || st.activeDraft.exKey !== addConvEx) {
            st.activeDraft = L.makeExcerptDraft(addConvEx, found.ex);
          }
          if (st.activeDraft.convs.indexOf(t.value) === -1) st.activeDraft.convs.push(t.value);
          window.Autocrank.dirtyScope("library", true);
          var row = L.byId("lib-he-conv-row");
          if (row) { row.innerHTML = L.renderDraftConvsInner(found.src, addConvEx, st.activeDraft.convs); L.renderMath(row); }
        }
        return;
      }
      if (t.id === "lib-src-sort") {
        st.sortKey = t.value;
        L.savePref("autocrank_lib_sort_key", st.sortKey);
        L.renderAll({ preserveScroll: false, skipUrl: true });
        return;
      }
      var bulkSid = t.getAttribute("data-bulk-chk");
      if (bulkSid) {
        if (t.checked) st.selectedSources.add(bulkSid);
        else st.selectedSources.delete(bulkSid);
        L.syncSelectionDomInPlace();
        return;
      }
      var discKey = t.getAttribute("data-verify-discard-chk");
      if (discKey) {
        if (!st.selectedVerifyDiscard) st.selectedVerifyDiscard = new Set();
        if (t.checked) st.selectedVerifyDiscard.add(discKey);
        else st.selectedVerifyDiscard.delete(discKey);
        if (typeof L.syncVerifyDiscardDomInPlace === "function") L.syncVerifyDiscardDomInPlace();
        else L.renderAll({ preserveScroll: true, skipUrl: true });
      }
    });

    document.addEventListener("click", function (ev) {
      var st = L.state;
      var t = ev.target;
      if (!st || !t || !t.closest) return;

      var menu = L.byId("lib-action-menu");
      if (menu && !menu.hidden && !t.closest("#lib-action-menu") && !t.closest("[data-open-menu]")) menu.hidden = true;
      if (st.issuesOpen && !t.closest("#lib-issues-anchor")) { st.issuesOpen = false; L.renderIssuesPopover(); }
      if (st.searchOpen && !t.closest("#lib-search-wrap")) { st.searchOpen = false; L.renderSearchPopover(); }
      if (st.filterPopOpen && !t.closest("#lib-sub-tools-host")) { st.filterPopOpen = false; L.renderAll({ preserveScroll: true, skipUrl: true }); }

      var tabBtn = t.closest("[data-lib-tab]");
      if (tabBtn) {
        var nextTab = tabBtn.getAttribute("data-lib-tab");
        if (nextTab && nextTab !== st.tab && L.confirmDiscardDirty()) {
          if (st.tab === "reader" && nextTab === "verify" && st.activePaperId) {
            var curS = L.findSource(st.activePaperId);
            if (curS && L.pendingExs(curS).length) st.verifyPaperId = curS.id;
          }
          st.tab = nextTab; st.issuesOpen = false; st.searchOpen = false; st.filterPopOpen = false;
          L.renderAll({ preserveScroll: false });
        }
        return;
      }

      if (t.closest("[data-lib-add-open]")) { L.openAddSourceDialog(st.tab === "spools" ? "spool" : "quick"); return; }
      var preset = t.closest("[data-onboard-preset]");
      if (preset) { L.openAddSourceDialog(preset.getAttribute("data-onboard-preset") === "arxiv" ? "quick" : "manual"); return; }

      if (t.closest("#lib-issues-btn")) { st.issuesOpen = !st.issuesOpen; st.searchOpen = false; L.renderIssuesPopover(); return; }
      if (t.closest("#lib-shortcuts-btn")) { L.openShortcutsModal(); return; }

      var layBtn = t.closest("[data-layout]");
      if (layBtn && !layBtn.disabled) {
        st.readerLayout = layBtn.getAttribute("data-layout");
        L.savePref("autocrank_lib_reader_layout", st.readerLayout);
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var openModalBtn = t.closest("[data-open-full-modal]");
      if (openModalBtn) {
        L.openFullSourceModal(openModalBtn.getAttribute("data-open-full-modal"), parseInt(openModalBtn.getAttribute("data-page"), 10) || null, null);
        return;
      }

      var mPg = t.closest("[data-modal-pg]");
      if (mPg && st.fullModal) {
        var dlg = L.byId("lib-full-modal");
        if (dlg && typeof dlg._scrollModalTo === "function") dlg._scrollModalTo(parseInt(mPg.getAttribute("data-modal-pg"), 10) || 1);
        return;
      }

      var rPg = t.closest("[data-reader-pg]");
      if (rPg && !rPg.disabled) {
        var np = Math.max(1, parseInt(rPg.getAttribute("data-reader-pg"), 10) || 1);
        st.activePage = np;
        L.scrollReaderDocToPage(np);
        return;
      }

      var vPg = t.closest("[data-verify-pg]");
      if (vPg && !vPg.disabled) {
        var curP = L.findSource(st.verifyPaperId);
        if (curP) {
          var vp = Math.max(1, parseInt(vPg.getAttribute("data-verify-pg"), 10) || 1);
          st.verifyViewPage = vp;
          var curEx = curP.excerpts.find(function (e) { return e.slug === st.verifyExSlug; });
          var sc = L.byId("lib-source-col");
          if (sc) { sc.innerHTML = L.renderSourceDocumentPane(curP, vp, { isVerify: true, verifyEx: curEx }); L.mountVerifyWitness(); }
        }
        return;
      }

      var openR = t.closest("[data-open-reader]");
      if (openR) {
        L.openInReader(openR.getAttribute("data-open-reader"), openR.getAttribute("data-slug") || null, parseInt(openR.getAttribute("data-pg"), 10) || null, false);
        return;
      }

      var openV = t.closest("[data-open-verify-src], [data-goto-verify]");
      if (openV) {
        if (!L.confirmDiscardDirty()) return;
        var vsid = openV.getAttribute("data-open-verify-src") || openV.getAttribute("data-goto-verify");
        var vslug = openV.getAttribute("data-slug") || null;
        st.tab = "verify"; st.verifyPaperId = vsid; st.verifyExSlug = vslug; st.verifyViewPage = null; st.issuesOpen = false;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var swP = t.closest("[data-switch-paper]");
      if (swP) { L.openInReader(swP.getAttribute("data-switch-paper"), null, null, false); return; }

      var clP = t.closest("[data-close-paper]");
      if (clP) {
        var cid = clP.getAttribute("data-close-paper");
        st.openPaperIds = st.openPaperIds.filter(function (id) { return id !== cid; });
        L.saveOpenPapers();
        if (st.activePaperId === cid) st.activePaperId = st.openPaperIds[0] || null;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var vpBtn = t.closest("[data-vpaper]");
      if (vpBtn) {
        if (!L.confirmDiscardDirty()) return;
        st.verifyPaperId = vpBtn.getAttribute("data-vpaper"); st.verifyExSlug = null; st.verifyViewPage = null;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var dmBtn = t.closest("[data-doc-mode]");
      if (dmBtn) {
        st.docModeBySource[dmBtn.getAttribute("data-sid")] = dmBtn.getAttribute("data-doc-mode");
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var bucketBtn = t.closest("[data-src-bucket]");
      if (bucketBtn) { st.srcBucket = bucketBtn.getAttribute("data-src-bucket"); L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var viewBtn = t.closest("[data-src-view]");
      if (viewBtn) { st.sourcesView = viewBtn.getAttribute("data-src-view"); L.savePref("autocrank_lib_sources_view", st.sourcesView); L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var thF = t.closest("[data-set-thread]");
      if (thF) { st.filters.thread = thF.getAttribute("data-set-thread") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }
      var docF = t.closest("[data-set-doc]");
      if (docF) { st.filters.doc = docF.getAttribute("data-set-doc") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }
      var kindF = t.closest("[data-set-kind]");
      if (kindF) { st.filters.kind = kindF.getAttribute("data-set-kind") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var issueBtn = t.closest("[data-issue-act]");
      if (issueBtn) {
        var ik = issueBtn.getAttribute("data-issue-act"), isid = issueBtn.getAttribute("data-sid");
        var islug = issueBtn.getAttribute("data-slug") || null, ipg = parseInt(issueBtn.getAttribute("data-pg"), 10) || 1;
        st.issuesOpen = false; L.renderIssuesPopover();
        if (ik === "scan-flag") L.openFullSourceModal(isid, ipg, null);
        else if (ik === "missing-pdf") {
          var ms = L.findSource(isid);
          if (ms && ms.can_hydrate_remote && !st.readOnly) L.hydrateSource(isid);
          else L.openInReader(isid, null, null, false);
        } else L.openInReader(isid, islug, ipg, false);
        return;
      }

      var depBtn = t.closest("[data-toggle-dep]");
      if (depBtn) {
        var pk = depBtn.getAttribute("data-toggle-dep");
        var dsid = depBtn.getAttribute("data-dep-sid");
        if (st.openDepPeeks.has(pk)) st.openDepPeeks.delete(pk);
        else { st.openDepPeeks.add(pk); if (dsid) L.ensureSourceDetail(dsid); }
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var jumpDep = t.closest("[data-jump-dep-sid]");
      if (jumpDep) { L.openInReader(jumpDep.getAttribute("data-jump-dep-sid"), jumpDep.getAttribute("data-jump-dep-slug"), null, true); return; }

      var stageBtn = t.closest("[data-stage-key]");
      if (stageBtn) { L.stageAndAdvance(stageBtn.getAttribute("data-stage-key")); return; }

      var acceptTex = t.closest("[data-accept-tex]");
      if (acceptTex) {
        var ak = acceptTex.getAttribute("data-accept-tex"), sel = acceptTex.getAttribute("data-tex-sel");
        var af = L.findExcerptByKey(ak);
        if (af && !af.ex.suspect) {
          dom.postJson("/library/" + encodeURIComponent(af.src.id) + "/e/" + encodeURIComponent(af.ex.slug) + "/accept-tex", {
            expected_sha256: af.ex.raw_sha256, selector: sel
          }).then(function (res) {
            if (res.ok && res.body && res.body.ok) {
              L.showToast("Updated from arXiv .tex");
              L.fetchSnapshotState({ force: true });
            } else L.showToast((res.body && res.body.error) || "Accept TeX failed");
          });
        }
        return;
      }

      var keepEx = t.closest("[data-keep-ex]");
      if (keepEx) { L.dismissedTexDiffs.add(keepEx.getAttribute("data-keep-ex")); L.renderAll({ preserveScroll: true, skipUrl: true }); return; }

      var hydrateBtn = t.closest("[data-hydrate-src]");
      if (hydrateBtn) { L.hydrateSource(hydrateBtn.getAttribute("data-hydrate-src")); return; }

      var addExBtn = t.closest("[data-add-ex]");
      if (addExBtn) { L.openAddExcerptModal(addExBtn.getAttribute("data-add-ex"), parseInt(addExBtn.getAttribute("data-page"), 10) || null); return; }

      var clearFlagsBtn = t.closest("[data-confirm-clear-flags]");
      if (clearFlagsBtn) { L.openClearScanFlagsModal(clearFlagsBtn.getAttribute("data-confirm-clear-flags")); return; }

      var auditBtn = t.closest("[data-audit-claim]");
      if (auditBtn) { if (menu) menu.hidden = true; L.openAuditAsClaimModal(auditBtn.getAttribute("data-audit-claim")); return; }

      var suspBtn = t.closest("[data-open-suspect]");
      if (suspBtn) { if (menu) menu.hidden = true; L.openSuspectModal(suspBtn.getAttribute("data-open-suspect")); return; }

      var errBtn = t.closest("[data-open-erratum]");
      if (errBtn) { if (menu) menu.hidden = true; L.openErratumModal(errBtn.getAttribute("data-open-erratum")); return; }

      var menuBtn = t.closest("[data-open-menu]");
      if (menuBtn) { openActionMenu(menuBtn.getAttribute("data-open-menu"), menuBtn); return; }

      var copyRef = t.closest("[data-copy-ref]");
      if (copyRef) {
        var r = copyRef.getAttribute("data-copy-ref"), cst = copyRef.getAttribute("data-st");
        L.copyText(r, cst === "verified" ? ("Copied " + r) : ("Copied " + r + " (" + cst + ")"));
        return;
      }
      var copyCite = t.closest("[data-copy-cite]");
      if (copyCite) {
        var ck = copyCite.getAttribute("data-copy-cite"), cl = copyCite.getAttribute("data-loc");
        L.copyText(cl ? ("\\cite[" + cl + "]{" + ck + "}") : ("\\cite{" + ck + "}"), "Copied \\cite{" + ck + "}");
        return;
      }
      var copyPrompt = t.closest("[data-copy-prompt]");
      if (copyPrompt) {
        if (menu) menu.hidden = true;
        fetch(copyPrompt.getAttribute("data-copy-prompt")).then(function (r) { return r.ok ? r.text() : ""; }).then(function (txt) {
          if (txt) L.copyText(txt, "Copied agent context");
        });
        return;
      }

      var draftConv = t.closest("[data-draft-conv]");
      if (draftConv) {
        var dk = draftConv.getAttribute("data-draft-conv"), dex = draftConv.getAttribute("data-draft-ex");
        var dfound = L.findExcerptByKey(dex);
        if (dfound) {
          if (!st.activeDraft || st.activeDraft.exKey !== dex) {
            st.activeDraft = L.makeExcerptDraft(dex, dfound.ex);
          }
          var ci = st.activeDraft.convs.indexOf(dk);
          if (ci >= 0) st.activeDraft.convs.splice(ci, 1); else st.activeDraft.convs.push(dk);
          window.Autocrank.dirtyScope("library", true);
          var crow = L.byId("lib-he-conv-row");
          if (crow) { crow.innerHTML = L.renderDraftConvsInner(dfound.src, dex, st.activeDraft.convs); L.renderMath(crow); }
        }
        return;
      }

      var reloadDr = t.closest("[data-reload-draft]");
      if (reloadDr) { st.activeDraft = null; window.Autocrank.dirtyScope("library", false); L.renderAll({ preserveScroll: true, skipUrl: true }); return; }

      var actEl = t.closest("[data-act]");
      if (actEl) { handleNamedAction(actEl); return; }

      // Sources click #1 -> in-place preview patch (preserves native dblclick!)
      var srcRow = t.closest("[data-src-row]");
      if (srcRow && !t.closest("[data-stop]")) {
        var sid = srcRow.getAttribute("data-src-row");
        st.previewSourceId = sid;
        L.patchSourcesPreviewInPlace();
        return;
      }
      if (t.matches("[data-sources-ws]") && st.previewSourceId) {
        st.previewSourceId = null;
        L.patchSourcesPreviewInPlace();
        return;
      }

      // Reader & Verify excerpt row / outline click (in-place patching!)
      var exClick = t.closest("[data-ex-click], [data-ex-row]");
      if (exClick && !t.closest("[data-stop]")) {
        var slug = exClick.getAttribute("data-ex-click") || exClick.getAttribute("data-ex-row");
        var pg = parseInt(exClick.getAttribute("data-ex-page"), 10) || 1;
        var mode = exClick.getAttribute("data-ex-mode");
        if (mode === "verify") {
          if (exClick.classList.contains("queued-collapsed")) {
            st.expandedStaged.add(L.exKey(st.verifyPaperId, slug));
            st.verifyExSlug = slug; st.verifyViewPage = null;
            L.renderAll({ preserveScroll: true, skipUrl: true });
            return;
          }
          st.verifyExSlug = slug; st.verifyViewPage = null;
          var curP2 = L.findSource(st.verifyPaperId);
          var curE2 = curP2 && curP2.excerpts.find(function (e) { return e.slug === slug; });
          var sc2 = L.byId("lib-source-col");
          if (sc2 && curP2) {
            sc2.innerHTML = L.renderSourceDocumentPane(curP2, pg, { isVerify: true, verifyEx: curE2 });
            L.renderPaneMathLazy(sc2, false);
            L.mountVerifyWitness();
          }
          document.querySelectorAll("details.lib-tex-compare[data-substantive]").forEach(function (d) { d.open = false; });
          var ad = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] details.lib-tex-compare[data-substantive]');
          if (ad) ad.open = true;
          document.querySelectorAll("#lib-excerpts-col .lib-ex-row .ctrl-xs.primary").forEach(function (b) { b.classList.remove("primary"); });
          var npBtn = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] details[data-substantive] [data-accept-tex]')
            || document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] .lib-ex-foot [data-stage-key]');
          if (npBtn && npBtn.classList.contains("ctrl-xs")) npBtn.classList.add("primary");
        } else {
          st.activeExSlug = slug; st.activePage = pg;
          L.scrollReaderDocToPage(pg);
        }
        document.querySelectorAll(".lib-ex-row.active, .lib-outline-item.active").forEach(function (el) { el.classList.remove("active"); });
        document.querySelectorAll('[data-ex-row="' + CSS.escape(slug) + '"], [data-ex-click="' + CSS.escape(slug) + '"]').forEach(function (el) { el.classList.add("active"); });
        if (exClick.hasAttribute("data-ex-click")) {
          var rowEl = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"]');
          if (rowEl) rowEl.scrollIntoView({ behavior: "smooth", block: "nearest" });
        }
      }
    });

    // Split double-click: Source row -> Reader; Excerpt header -> full edit; Note body -> lightweight note; Prose -> normal text select!
    document.addEventListener("dblclick", function (ev) {
      var st = L.state, t = ev.target;
      if (!st || !t || !t.closest || t.closest("[data-stop-dbl]")) return;
      if (!st.readOnly) {
        var noteDbl = t.closest("[data-note-dbl]");
        if (noteDbl) {
          ev.preventDefault();
          st.editingNoteKey = noteDbl.getAttribute("data-note-dbl"); st.editingFullKey = null;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var ta = L.byId("lib-quick-note-ta"); if (ta) ta.focus();
          return;
        }
        var headDbl = t.closest("[data-ex-head-dbl]");
        if (headDbl && !t.closest("[data-stop]")) {
          ev.preventDefault();
          st.editingFullKey = headDbl.getAttribute("data-ex-head-dbl"); st.editingNoteKey = null;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var stTa = L.byId("lib-he-stmt"); if (stTa) stTa.focus();
          return;
        }
      }
      if (t.closest("[data-stop]")) return;
      var srcRow = t.closest("[data-src-row]");
      if (srcRow) L.openInReader(srcRow.getAttribute("data-src-row"), null, null, false);
    });

    var si = L.byId("lib-search-input");
    if (si) {
      si.addEventListener("input", function (ev) {
        var st = L.state;
        st.searchQuery = ev.target.value; st.searchActiveIdx = 0;
        st.searchOpen = !!st.searchQuery.trim();
        st.issuesOpen = false;
        L.renderSearchPopover();
        if (st.searchQuery.trim().length >= 2) L.triggerRemoteSearch(st.searchQuery.trim());
      });
      si.addEventListener("focus", function () {
        if (L.state.searchQuery.trim()) { L.state.searchOpen = true; L.renderSearchPopover(); }
      });
      si.addEventListener("keydown", function (ev) {
        var st = L.state;
        if (ev.key === "Escape") {
          ev.stopPropagation();
          if (st.searchOpen) { st.searchOpen = false; L.renderSearchPopover(); }
          else if (st.searchQuery) { st.searchQuery = ""; si.value = ""; L.renderSearchPopover(); }
          else si.blur();
          return;
        }
        var rows = document.querySelectorAll("#lib-search-popover .lib-sp-row");
        if (!st.searchOpen || !rows.length) return;
        if (ev.key === "ArrowDown") { ev.preventDefault(); st.searchActiveIdx = Math.min(rows.length - 1, st.searchActiveIdx + 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.searchActiveIdx); }); }
        else if (ev.key === "ArrowUp") { ev.preventDefault(); st.searchActiveIdx = Math.max(0, st.searchActiveIdx - 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.searchActiveIdx); }); }
        else if (ev.key === "Enter" && rows[st.searchActiveIdx]) { ev.preventDefault(); rows[st.searchActiveIdx].click(); }
      });
    }
    var sClr = L.byId("lib-search-clear");
    if (sClr) sClr.onclick = function () { L.state.searchQuery = ""; if (si) si.value = ""; L.state.searchOpen = false; L.renderSearchPopover(); };

    document.addEventListener("keydown", function (ev) {
      var cmDlg = document.getElementById("card-modal");
      if (cmDlg && cmDlg.open) return;
      var st = L.state;
      if (!st) return;
      var inInput = dom.isTypingInput(ev.target);

      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        var anyOpen = L.isAnyDialogOpen();
        if (!anyOpen) {
          var f1 = document.querySelector("form.lib-hash-editor");
          if (f1) { ev.preventDefault(); L.saveHashEditor(f1, st.tab === "verify"); return; }
          var f2 = document.querySelector("form.lib-note-ed");
          if (f2) { ev.preventDefault(); L.saveQuickNote(f2); return; }
        }
        var pcBtn = L.byId("lib-pc-commit");
        if (pcBtn && !pcBtn.disabled && anyOpen) { ev.preventDefault(); pcBtn.click(); return; }
        if (st.tab === "verify" && L.getActiveStagedList().length && !anyOpen) { ev.preventDefault(); L.openPreCommitModal([]); return; }
      }

      if (ev.key === "Escape") {
        if (L.isAnyDialogOpen()) return;
        var menu = L.byId("lib-action-menu"); if (menu && !menu.hidden) { menu.hidden = true; return; }
        if (st.searchOpen) { st.searchOpen = false; L.renderSearchPopover(); return; }
        if (st.issuesOpen) { st.issuesOpen = false; L.renderIssuesPopover(); return; }
        if (st.filterPopOpen) { st.filterPopOpen = false; L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
        if (st.openDepPeeks.size) { st.openDepPeeks.clear(); L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
        if (st.editingFullKey || st.editingNoteKey) {
          if (inInput) { ev.target.blur(); L.showToast("Press Esc again to cancel edit"); return; }
          if (!L.confirmDiscardDirty()) return;
          st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null; window.Autocrank.dirtyScope("library", false);
          L.renderAll({ preserveScroll: true, skipUrl: true });
          return;
        }
        if (!inInput && st.tab === "spools" && typeof L.handleSpoolsKeydown === "function" && L.handleSpoolsKeydown(ev)) return;
        if (st.tab === "sources" && st.selectedSources.size) { st.selectedSources.clear(); L.syncSelectionDomInPlace(); return; }
        if (st.tab === "sources" && st.previewSourceId) { st.previewSourceId = null; L.patchSourcesPreviewInPlace(); return; }
        return;
      }

      if (!inInput && !ev.ctrlKey && !ev.metaKey && !ev.altKey && (ev.key === "ArrowLeft" || ev.key === "ArrowRight")) {
        var fullDlg = L.byId("lib-full-modal");
        if (fullDlg && fullDlg.open && document.querySelectorAll("dialog[open]").length === 1) {
          ev.preventDefault();
          var navBtn = L.byId(ev.key === "ArrowLeft" ? "lib-qv-prev" : "lib-qv-next");
          if (navBtn && !navBtn.disabled) navBtn.click();
          return;
        }
      }

      if (!inInput && !L.isAnyDialogOpen() && ev.altKey && !ev.ctrlKey && !ev.metaKey && st.tab === "spools" && typeof L.handleSpoolsKeydown === "function") {
        if (L.handleSpoolsKeydown(ev)) return;
      }

      if (inInput || L.isAnyDialogOpen() || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if (ev.key === "/") {
        ev.preventDefault();
        if (st.tab === "spools") {
          var spi = L.byId("lib-spools-search-input");
          if (spi) { spi.focus(); spi.select(); }
        } else if (si) {
          si.focus(); si.select();
        }
        return;
      }
      if (ev.key === "?") { ev.preventDefault(); L.openShortcutsModal(); return; }
      if (ev.key === "[" && (st.tab === "reader" || st.tab === "verify")) { ev.preventDefault(); st.railCollapsed = !st.railCollapsed; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
      if (ev.key === "p" && st.tab === "reader") { ev.preventDefault(); if (st.railCollapsed) { st.railCollapsed = false; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); } var rs = L.byId("lib-rail-search"); if (rs) rs.focus(); return; }
      if (ev.key === "1" || ev.key === "2" || ev.key === "3" || ev.key === "4") {
        var map = { "1": "sources", "2": "reader", "3": "verify", "4": "spools" };
        if (st.tab !== map[ev.key] && L.confirmDiscardDirty()) { st.tab = map[ev.key]; L.renderAll({ preserveScroll: false }); }
        return;
      }
      if (st.tab === "sources") {
        var vis = L.getVisibleSourcesForSubtab().visibleIds;
        if (!vis.length) return;
        var idx = vis.indexOf(st.previewSourceId);
        if (ev.key === "j") {
          ev.preventDefault();
          st.previewSourceId = vis[idx < 0 ? 0 : Math.min(vis.length - 1, idx + 1)];
          L.patchSourcesPreviewInPlace();
          var r = document.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]'); if (r) r.scrollIntoView({ block: "nearest" });
        } else if (ev.key === "k") {
          ev.preventDefault();
          st.previewSourceId = vis[idx < 0 ? 0 : Math.max(0, idx - 1)];
          L.patchSourcesPreviewInPlace();
          var r2 = document.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]'); if (r2) r2.scrollIntoView({ block: "nearest" });
        } else if ((ev.key === "Enter" || ev.key === " ") && ev.target && ev.target.closest && ev.target.closest('[data-act="toggle-shelf"]')) {
          ev.preventDefault();
          ev.target.closest('[data-act="toggle-shelf"]').click();
          return;
        } else if (ev.key === "Enter" && st.previewSourceId) {
          var tag = (ev.target && ev.target.tagName || "").toLowerCase();
          if (tag !== "button" && tag !== "a" && !(ev.target && ev.target.getAttribute && ev.target.getAttribute("role") === "button")) {
            ev.preventDefault(); L.openInReader(st.previewSourceId, null, null, false);
          }
        }
      } else if (st.tab === "verify") {
        L.handleVerifyKeydown(ev);
      } else if (st.tab === "spools" && typeof L.handleSpoolsKeydown === "function") {
        L.handleSpoolsKeydown(ev);
      }
    });

    if (typeof window.matchMedia === "function") {
      var mq = window.matchMedia("(max-width: 1420px)");
      var onMq = function (e) {
        if (L.state && !L.state.railManual) {
          L.state.railCollapsed = e.matches;
          if (L.state.tab === "reader" || L.state.tab === "verify") L.renderAll({ preserveScroll: true, skipUrl: true });
        }
      };
      if (mq.addEventListener) mq.addEventListener("change", onMq);
    }

    window.addEventListener("popstate", function () {
      var st = L.state;
      if (!st || st.staticExport || !/^\/library(\/|$)/.test(location.pathname)) return;
      if (!L.confirmDiscardDirty()) {
        L.syncUrl({ replace: true });
        if (typeof window.Autocrank.syncNavUrl === "function") window.Autocrank.syncNavUrl();
        return;
      }
      if (typeof window.Autocrank.syncNavUrl === "function") window.Autocrank.syncNavUrl();
      var sp = new URLSearchParams(location.search || "");
      var tabQ = sp.get("tab");
      var spoolItemM = location.pathname.match(/^\/library\/(@[^/]+\/[^/]+)$/);
      if (location.pathname === "/library/spools") {
        st.tab = "spools";
        st.selectedSpoolRef = null;
        if (st.spoolsUi) st.spoolsUi.selectedRef = "";
      } else if (spoolItemM) {
        st.tab = "spools";
        st.selectedSpoolRef = decodeURIComponent(spoolItemM[1]);
        if (typeof L.openSpoolRefFromPopstate === "function" && document.getElementById("lib-spools-shell")) {
          L.openSpoolRefFromPopstate(st.selectedSpoolRef);
          return;
        }
        if (st.spoolsUi) {
          st.spoolsUi.selectedRef = st.selectedSpoolRef;
          var popIdx = st.spoolsUi.trail.indexOf(st.selectedSpoolRef);
          if (popIdx !== -1) st.spoolsUi.trailIdx = popIdx;
        }
      } else {
        var m = location.pathname.match(/^\/library\/([^/]+)(?:\/e\/([^/]+))?$/);
        if (m) {
          var sid = decodeURIComponent(m[1]), ex = m[2] ? decodeURIComponent(m[2]) : null;
          st.tab = (tabQ === "sources" || tabQ === "verify" || tabQ === "reader") ? tabQ : "reader";
          if (st.openPaperIds.indexOf(sid) === -1) st.openPaperIds.unshift(sid);
          st.activePaperId = sid; st.activeExSlug = ex;
          if (st.tab === "verify") { st.verifyPaperId = sid; st.verifyExSlug = ex; }
        } else {
          st.tab = (tabQ === "reader" || tabQ === "verify" || tabQ === "spools") ? tabQ : "sources";
        }
      }
      L.renderAll({ preserveScroll: false, skipUrl: true });
    });
  }

  function handleNamedAction(el) {
    var st = L.state;
    var a = el.getAttribute("data-act");
    if (a === "toggle-rail") { st.railCollapsed = !st.railCollapsed; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "close-preview") { st.previewSourceId = null; L.patchSourcesPreviewInPlace(); }
    else if (a === "toggle-shelf") { st.shelfExpanded = !st.shelfExpanded; L.savePref("autocrank_lib_shelf_exp", st.shelfExpanded); L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "shelf-more") { st.shelfShowLimit += 40; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "toggle-filter-pop") { st.filterPopOpen = !st.filterPopOpen; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "clear-all-filters") { st.filters = { thread: "", kind: "", doc: "", query: "" }; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); }
    else if (a === "clear-src-query") { st.filters.query = ""; L.renderAll({ preserveScroll: false, skipUrl: true }); }
    else if (a === "clear-sel") { st.selectedSources.clear(); L.syncSelectionDomInPlace(); }
    else if (a === "toggle-vis-sel") {
      var vis = L.getVisibleSourcesForSubtab().visibleIds;
      var all = vis.length > 0 && vis.every(function (id) { return st.selectedSources.has(id); });
      vis.forEach(function (id) { if (all) st.selectedSources.delete(id); else st.selectedSources.add(id); });
      L.syncSelectionDomInPlace();
    } else if (a === "bulk-open-reader") {
      var ids = Array.from(st.selectedSources);
      ids.slice(0, 8).forEach(function (id) { if (st.openPaperIds.indexOf(id) === -1) st.openPaperIds.unshift(id); });
      L.saveOpenPapers(); st.selectedSources.clear();
      if (ids[0]) L.openInReader(ids[0], null, null, false);
    } else if (a === "bulk-copy-bib") {
      var bib = Array.from(st.selectedSources).map(L.findSource).filter(Boolean).map(L.formatBibtexEntry).join("\n\n");
      L.copyText(bib, "Copied BibTeX (" + st.selectedSources.size + ")");
    } else if (a === "bulk-fetch-pdfs") {
      if (typeof L.bulkFetchSelectedSources === "function") L.bulkFetchSelectedSources();
    } else if (a === "bulk-remove-sources") {
      if (typeof L.openBulkRemoveModal === "function") L.openBulkRemoveModal("sources");
    } else if (a === "bulk-discard-excerpts") {
      if (typeof L.openBulkRemoveModal === "function") L.openBulkRemoveModal("excerpts");
    } else if (a === "open-thread-reader") {
      var scoped = L.getScopedSources();
      scoped.slice(0, 8).forEach(function (s) { if (st.openPaperIds.indexOf(s.id) === -1) st.openPaperIds.unshift(s.id); });
      L.saveOpenPapers();
      if (scoped[0]) L.openInReader(scoped[0].id, null, null, false);
    } else if (a === "src-edit-meta") { L.openEditSourceModal(el.getAttribute("data-sid")); }
    else if (a === "src-edit-scope") { L.openSourceScopeModal(el.getAttribute("data-sid")); }
    else if (a === "toggle-notation") {
      var nsid = el.getAttribute("data-sid");
      st.notOpenBySource[nsid] = !st.notOpenBySource[nsid];
      if (!L.patchNotationInPlace || !L.patchNotationInPlace(nsid)) L.renderAll({ preserveScroll: true, skipUrl: true });
    }
    else if (a === "toggle-all-notes") {
      st.notesExpandedAll = !st.notesExpandedAll;
      st.noteOpenOverrides = {};
      if (!L.patchNotesInPlace || !L.patchNotesInPlace(null)) L.renderAll({ preserveScroll: true, skipUrl: true });
    }
    else if (a === "toggle-note-open") {
      var nk = el.getAttribute("data-key");
      var cur = (nk in st.noteOpenOverrides) ? st.noteOpenOverrides[nk] : st.notesExpandedAll;
      st.noteOpenOverrides[nk] = !cur;
      if (!L.patchNotesInPlace || !L.patchNotesInPlace(nk)) L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "edit-full") { st.editingFullKey = el.getAttribute("data-key"); st.editingNoteKey = null; L.renderAll({ preserveScroll: true, skipUrl: true }); var ta = L.byId("lib-he-stmt"); if (ta) ta.focus(); }
    else if (a === "edit-note") { st.editingNoteKey = el.getAttribute("data-key"); st.editingFullKey = null; L.renderAll({ preserveScroll: true, skipUrl: true }); var nta = L.byId("lib-quick-note-ta"); if (nta) nta.focus(); }
    else if (a === "cancel-edit") {
      if (!L.confirmDiscardDirty()) return;
      st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null; window.Autocrank.dirtyScope("library", false); L.renderAll({ preserveScroll: true, skipUrl: true });
    }
    else if (a === "toggle-dark-paper") {
      st.darkPaper = !st.darkPaper;
      L.savePref("autocrank_lib_dark_paper", st.darkPaper);
      var patchedDark = false;
      ["lib-doc-canvas", "lib-verify-doc-canvas"].forEach(function (cid) {
        var c = L.byId(cid);
        if (c) { c.classList.toggle("is-dark-paper", st.darkPaper); patchedDark = true; }
      });
      if (patchedDark) {
        document.querySelectorAll('[data-act="toggle-dark-paper"]').forEach(function (btn) {
          btn.classList.toggle("active", st.darkPaper);
          btn.setAttribute("aria-pressed", String(st.darkPaper));
          var full = btn.querySelector(".lib-full-lbl");
          var sh = btn.querySelector(".lib-short-lbl");
          if (full && sh) {
            full.textContent = st.darkPaper ? "Paper: Dark" : "Paper: Light";
            sh.textContent = st.darkPaper ? "Dark" : "Light";
          } else {
            btn.textContent = st.darkPaper ? "Paper: Dark" : "Paper: Light";
          }
        });
      } else {
        L.renderAll({ preserveScroll: true, skipUrl: true });
      }
    }
    else if (a === "toggle-dark-paper-modal") {
      st.darkPaper = !st.darkPaper; L.savePref("autocrank_lib_dark_paper", st.darkPaper);
      var mc = L.byId("lib-qv-canvas"); if (mc) mc.classList.toggle("is-dark-paper", st.darkPaper);
      el.classList.toggle("active", st.darkPaper); el.setAttribute("aria-pressed", String(st.darkPaper));
      el.textContent = st.darkPaper ? "Paper: Dark" : "Paper: Light";
    } else if (a === "toggle-hires") { st.hires = !st.hires; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "close-full-modal") { L.closeFullSourceModal(); }
    else if (a === "close-issues") { st.issuesOpen = false; L.renderIssuesPopover(); }
    else if (a === "clear-search") { st.searchQuery = ""; var si = L.byId("lib-search-input"); if (si) si.value = ""; st.searchOpen = false; L.renderSearchPopover(); }
    else if (a === "commit-src-filter") { st.filters.query = st.searchQuery.trim(); st.searchOpen = false; st.tab = "sources"; L.renderAll({ preserveScroll: false }); }
    else if (a === "use-back-crumb" && st.backCrumb) { var bc = st.backCrumb; st.backCrumb = null; L.openInReader(bc.sid, bc.slug, bc.page, false); }
    else if (a === "toggle-staged-expand") {
      var sk = el.getAttribute("data-key");
      if (st.expandedStaged.has(sk)) st.expandedStaged.delete(sk); else st.expandedStaged.add(sk);
      L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "stage-paper") {
      var ps = L.findSource(el.getAttribute("data-sid"));
      if (ps) {
        var added = 0;
        L.pendingExs(ps).forEach(function (e) {
          var k = L.exKey(ps.id, e.slug);
          if (L.isCleanStageable(ps, e) && !L.isStagedFresh(ps, e)) {
            st.stagedMap.set(k, { body_hash: e.body_hash, raw_sha256: e.raw_sha256, action: "verify" });
            if (st.selectedVerifyDiscard) st.selectedVerifyDiscard.delete(k);
            added++;
          }
        });
        L.showToast("Queued " + L.plural(added, "ready excerpt", "ready excerpts"));
        L.renderAll({ preserveScroll: true, skipUrl: true });
      }
    } else if (a === "clear-staged") {
      var prevEntries = Array.from(st.stagedMap.entries());
      st.stagedMap.clear(); st.expandedStaged.clear();
      L.showToast("Unstaged " + L.plural(prevEntries.length, "item", "items"), "Undo", function () {
        prevEntries.forEach(function (kv) { st.stagedMap.set(kv[0], kv[1]); });
        L.renderAll({ preserveScroll: true, skipUrl: true });
      });
      L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "open-precommit") { L.openPreCommitModal([]); }
    else if (a === "update-ex-page") { L.updateExcerptPage(el.getAttribute("data-sid"), el.getAttribute("data-slug"), parseInt(el.getAttribute("data-pg"), 10) || 1); }
  }

  /* ---------- Cross-Shell Hooks (Single Global Definitions) ---------- */
  window.Autocrank.isLibTreeEditing = function () {
    var st = L.state;
    if (!st) return false;
    return !!(st.editingFullKey || st.editingNoteKey || st.issuesOpen || st.searchOpen || st.filterPopOpen || L.isAnyDialogOpen());
  };
  window.Autocrank.softRefreshLibrary = function () {
    if (!document.querySelector('[data-lib-root="1"]') || !L.state || L.state.staticExport) return false;
    L.fetchSnapshotState({ fromLiveSync: true });
    return true;
  };
  window.Autocrank.onLibraryThreadChange = function (target) {
    if (!L.state || !target || L.state.activeThread === target) return;
    L.state.activeThread = target;
    L.state.editingFullKey = null;
    L.state.editingNoteKey = null;
    L.state.activeDraft = null;
    if (window.Autocrank.shellConfig) window.Autocrank.shellConfig.activeThread = target;
    L.detailCache.clear();
    L.detailPending.clear();
    L.fetchSnapshotState({ force: true });
    if (L.state.tab === "spools" && typeof L.refreshActiveSpoolItem === "function") {
      L.refreshActiveSpoolItem();
    }
  };

  function rewriteStaticHtmlLinks(html, prefix) {
    if (!html || !prefix) return html;
    return String(html).replace(/\b(href|src)="\/([^"]*)"/g, function (_m, attr, rest) {
      if (rest.indexOf("/") === 0) return _m;
      var hashIdx = rest.indexOf("#");
      var frag = hashIdx >= 0 ? rest.slice(hashIdx) : "";
      var beforeFrag = hashIdx >= 0 ? rest.slice(0, hashIdx) : rest;
      var qIdx = beforeFrag.indexOf("?");
      var rawPath = qIdx >= 0 ? beforeFrag.slice(0, qIdx) : beforeFrag;
      var query = qIdx >= 0 ? beforeFrag.slice(qIdx + 1) : "";
      if (rawPath.indexOf("assets/") === 0 || rawPath === "favicon.svg" || rawPath === "apple-touch-icon.png") {
        return attr + '="' + prefix + rawPath + frag + '"';
      }
      if (/^t\/[^/]+\/(pdf|notes\/asset)\//.test(rawPath)) {
        return attr + '="' + prefix + rawPath + frag + '"';
      }
      function escAttrUrl(u) {
        return String(u)
          .replace(/&amp;/g, "&")
          .replace(/&/g, "&amp;")
          .replace(/"/g, "&quot;")
          .replace(/</g, "&lt;")
          .replace(/>/g, "&gt;")
          .replace(/'/g, "&#39;");
      }
      if (rawPath.indexOf("library/pdf/") === 0) {
        return attr + '="' + escAttrUrl(prefix + rawPath + '.pdf' + frag) + '"';
      }
      var msPdf = rawPath.match(/^manuscript\/([^/]+)\/pdf$/);
      if (msPdf) {
        return attr + '="' + escAttrUrl(prefix + 'manuscript/' + msPdf[1] + '/paper.pdf' + frag) + '"';
      }
      if (/^t\/[^/]+\/notes$/.test(rawPath)) {
        if (query) {
          var params = new URLSearchParams(query.replace(/&amp;/g, "&"));
          var noteFile = params.get("file");
          if (noteFile) {
            var noteSlug = encodeURIComponent(noteFile.replace(/[/\\]/g, "__"));
            return attr + '="' + escAttrUrl(prefix + rawPath + '/' + noteSlug + '/index.html' + frag) + '"';
          }
        }
        return attr + '="' + escAttrUrl(prefix + rawPath + '/index.html' + frag) + '"';
      }
      var path = rawPath.replace(/^\/+|\/+$/g, "");
      if (!path) return attr + '="' + escAttrUrl(prefix + 'index.html' + frag) + '"';
      return attr + '="' + escAttrUrl(prefix + path + '/index.html' + frag) + '"';
    });
  }

  function hydrateExternalStaticSnapshot(rawSnap, prefix) {
    var snap = rawSnap;
    snap.static_prefix = prefix;
    (snap.manuscripts || []).forEach(function (ms) {
      ms.href = prefix + "manuscript/" + ms.slug + "/index.html";
    });
    (snap.conventions || []).forEach(function (cv) {
      cv.symbol_html = rewriteStaticHtmlLinks(cv.symbol_html, prefix);
      cv.definition_html = rewriteStaticHtmlLinks(cv.definition_html, prefix);
      if (cv.source_notation_html) cv.source_notation_html = rewriteStaticHtmlLinks(cv.source_notation_html, prefix);
      cv.ledger_href = prefix + "t/" + snap.active_thread + "/ledger/index.html#shared-conv-" + cv.key;
    });
    (snap.sources || []).forEach(function (src) {
      if (src.standing_assumptions_html) src.standing_assumptions_html = rewriteStaticHtmlLinks(src.standing_assumptions_html, prefix);
      (src.used_by || []).forEach(function (c) { c.href = prefix + "t/" + c.thread + "/c/" + c.card + "/index.html"; });
      (src.excerpts || []).forEach(function (ex) {
        if (ex.standing_assumptions_html) ex.standing_assumptions_html = rewriteStaticHtmlLinks(ex.standing_assumptions_html, prefix);
        (ex.used_by || []).forEach(function (c) { c.href = prefix + "t/" + c.thread + "/c/" + c.card + "/index.html"; });
        (ex.audited_by || []).forEach(function (c) { c.href = prefix + "t/" + c.thread + "/c/" + c.card + "/index.html"; });
      });
    });
    (snap.cited_spools || []).forEach(function (sp) {
      (sp.used_by || []).forEach(function (c) { c.href = prefix + "t/" + c.thread + "/c/" + c.card + "/index.html"; });
    });
    return snap;
  }

  function boot() {
    var root = L.byId("lib-app"), dataEl = L.byId("autocrank-library-data");
    if (!root || !dataEl) return;
    var payload = null;
    try { payload = JSON.parse(dataEl.textContent || "{}"); } catch (_) { return; }
    if (!payload.snapshot && window.__AUTOCRANK_LIB_SNAPSHOT) {
      payload.snapshot = hydrateExternalStaticSnapshot(
        window.__AUTOCRANK_LIB_SNAPSHOT,
        payload.static_prefix || ""
      );
    }
    if (!payload.snapshot) return;
    L.initFromBoot(payload);
    L.bindStaticDialogs();
    bindEvents();
    L.renderAll({ preserveScroll: false, skipUrl: true });
    if (L.state.flashErr) L.showToast(L.state.flashErr);
    else if (L.state.flashMsg) L.showToast(L.state.flashMsg);
  }

  L.boot = function () {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot);
    else boot();
  };
})();
