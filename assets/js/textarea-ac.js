// Shared caret-anchored textarea autocomplete engine and undo-safe text insertion.
// Used by Lab (#lab-editor + inline section editors), Manuscript Loom (#ms-shell),
// and Card Studio (#card-modal).
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  var escHtml = window.Autocrank.dom.esc;

  // ---- 1. Undo-safe textarea insertion (preserves native browser Ctrl/Cmd+Z stack) ----
  function insertTextareaText(ta, start, end, text, cursorBack) {
    if (!ta) return;
    var s = start == null ? (ta.selectionStart != null ? ta.selectionStart : ta.value.length) : start;
    var e = end == null ? (ta.selectionEnd != null ? ta.selectionEnd : s) : end;
    var prevScroll = ta.scrollTop;
    ta.focus({ preventScroll: true });
    ta.setSelectionRange(s, e);
    var usedExec = false;
    try {
      if (typeof document.execCommand === "function") {
        usedExec = !!document.execCommand("insertText", false, text);
      }
    } catch (_) {
      usedExec = false;
    }
    if (!usedExec) {
      if (typeof ta.setRangeText === "function") {
        ta.setRangeText(text, s, e, "end");
      } else {
        ta.value = ta.value.slice(0, s) + text + ta.value.slice(e);
        ta.setSelectionRange(s + text.length, s + text.length);
      }
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    }
    if (cursorBack && cursorBack > 0) {
      var targetPos = Math.max(0, s + text.length - cursorBack);
      try { ta.setSelectionRange(targetPos, targetPos); } catch (_) {}
    }
    ta.scrollTop = prevScroll;
  }
  window.Autocrank.insertTextareaText = insertTextareaText;

  // ---- 2. Single-pass math / code / frontmatter context scanner ----
  function scanTextareaContext(val, pos, mode) {
    var text = String(val || "");
    var limit = Math.max(0, Math.min(pos, text.length));
    var isTypst = mode === "typst";
    var isTex = mode === "tex";
    var inFrontmatter = false;
    var inFence = false;
    var inInlineCode = false;
    var mathKind = null; // "$", "$$", "\\(", "\\[", "env"
    var mathEnvName = "";
    var i = 0;

    // Leading +++ TOML frontmatter
    if (text.indexOf("+++") === 0 && (text[3] === "\n" || text[3] === "\r")) {
      var nl0 = text.indexOf("\n");
      if (nl0 >= 0 && nl0 < limit) {
        inFrontmatter = true;
        i = nl0 + 1;
        while (i < limit) {
          var nextNl = text.indexOf("\n", i);
          var lineEnd = nextNl >= 0 ? nextNl : text.length;
          var line = text.slice(i, lineEnd).replace(/\r$/, "").trim();
          if (line === "+++") {
            inFrontmatter = false;
            i = nextNl >= 0 ? nextNl + 1 : text.length;
            break;
          }
          i = nextNl >= 0 ? nextNl + 1 : text.length;
        }
      } else {
        inFrontmatter = true;
        i = limit;
      }
    }

    var atLineStart = (i === 0 || text[i - 1] === "\n");
    var onlyWsSinceLineStart = atLineStart;
    while (i < limit) {
      var ch = text[i];
      if (ch === "\n") {
        atLineStart = true;
        onlyWsSinceLineStart = true;
        inInlineCode = false;
        i++;
        continue;
      }
      if (atLineStart && !mathKind && !inInlineCode && text.slice(i, i + 3) === "```") {
        inFence = !inFence;
        var eol = text.indexOf("\n", i);
        i = eol >= 0 ? eol + 1 : limit;
        atLineStart = true;
        onlyWsSinceLineStart = true;
        continue;
      }
      atLineStart = false;
      if (inFence) { i++; continue; }
      if (!mathKind && ch === "`") {
        inInlineCode = !inInlineCode;
        onlyWsSinceLineStart = false;
        i++;
        continue;
      }
      if (inInlineCode) { i++; continue; }

      // Comment skipping: Typst `//` / `/* ... */` or TeX `%` line comments (so `% cost $5` never flips math).
      if (isTypst) {
        if (ch === "/" && i + 1 < limit && text[i + 1] === "/") {
          var tEol = text.indexOf("\n", i);
          i = tEol >= 0 ? tEol + 1 : limit;
          atLineStart = true;
          onlyWsSinceLineStart = true;
          continue;
        }
        if (ch === "/" && i + 1 < limit && text[i + 1] === "*") {
          var depth = 1;
          i += 2;
          while (i < limit && depth > 0) {
            if (text[i] === "/" && i + 1 < limit && text[i + 1] === "*") { depth++; i += 2; }
            else if (text[i] === "*" && i + 1 < limit && text[i + 1] === "/") { depth--; i += 2; }
            else { i++; }
          }
          continue;
        }
      } else if (ch === "%" && (isTex || onlyWsSinceLineStart || mathKind)) {
        var bs = 0;
        for (var k = i - 1; k >= 0 && text[k] === "\\"; k--) bs++;
        if (bs % 2 === 0) {
          var cEol = text.indexOf("\n", i);
          i = cEol >= 0 ? cEol + 1 : limit;
          atLineStart = true;
          onlyWsSinceLineStart = true;
          continue;
        }
      }
      if (ch !== " " && ch !== "\t") onlyWsSinceLineStart = false;

      if (mathKind) {
        if (ch === "\\" && i + 1 < limit) {
          var nextC = text[i + 1];
          if (mathKind === "\\(" && nextC === ")") { mathKind = null; i += 2; continue; }
          if (mathKind === "\\[" && nextC === "]") { mathKind = null; i += 2; continue; }
          if (mathKind === "env" && text.slice(i, i + 5) === "\\end{") {
            var cb = text.indexOf("}", i + 5);
            if (cb > i && cb < limit) {
              var endEnv = text.slice(i + 5, cb);
              if (endEnv === mathEnvName) {
                mathKind = null;
                mathEnvName = "";
              }
              i = cb + 1;
              continue;
            }
          }
          i += 2;
          continue;
        }
        if (mathKind === "$$" && ch === "$" && i + 1 < limit && text[i + 1] === "$") {
          mathKind = null; i += 2; continue;
        }
        if (mathKind === "$" && ch === "$") {
          mathKind = null; i++; continue;
        }
        i++;
        continue;
      }

      if (ch === "$" && i + 1 < limit && text[i + 1] === "$") {
        if (isTypst) { i += 2; continue; }
        mathKind = "$$"; i += 2; continue;
      }
      if (ch === "$") {
        mathKind = "$"; i++; continue;
      }
      if (ch === "\\" && i + 1 < limit) {
        if (text[i + 1] === "(") { mathKind = "\\("; i += 2; continue; }
        if (text[i + 1] === "[") { mathKind = "\\["; i += 2; continue; }
        if (text.slice(i, i + 7) === "\\begin{") {
          var bEnd = text.indexOf("}", i + 7);
          if (bEnd > i && bEnd < limit) {
            var env = text.slice(i + 7, bEnd);
            if (/^(equation|align|alignat|gather|multline|CD)\*?$/.test(env)) {
              mathKind = "env"; mathEnvName = env; i = bEnd + 1; continue;
            }
          }
        }
        i += 2;
        continue;
      }
      i++;
    }

    var lineStart = text.lastIndexOf("\n", Math.max(0, limit - 1)) + 1;
    return {
      pos: limit,
      text: text,
      before: text.slice(Math.max(0, limit - 140), limit),
      lineBefore: text.slice(lineStart, limit),
      inFrontmatter: inFrontmatter,
      inCode: inFence || inInlineCode,
      inMath: !!mathKind
    };
  }

  // ---- 3. Built-in + workspace KaTeX macro list ----
  var COMMON_LATEX_CMDS = [
    { cmd: "\\frac", insert: "\\frac{}{}", cursorBack: 3, sub: "Fraction a/b" },
    { cmd: "\\sum", insert: "\\sum_{}^{}", cursorBack: 4, sub: "Summation" },
    { cmd: "\\prod", insert: "\\prod_{}^{}", cursorBack: 4, sub: "Product" },
    { cmd: "\\int", insert: "\\int_{}^{}", cursorBack: 4, sub: "Integral" },
    { cmd: "\\lim", insert: "\\lim_{}", cursorBack: 1, sub: "Limit" },
    { cmd: "\\mathbb", insert: "\\mathbb{}", cursorBack: 1, sub: "Blackboard bold" },
    { cmd: "\\mathcal", insert: "\\mathcal{}", cursorBack: 1, sub: "Calligraphic" },
    { cmd: "\\mathrm", insert: "\\mathrm{}", cursorBack: 1, sub: "Roman math" },
    { cmd: "\\operatorname", insert: "\\operatorname{}", cursorBack: 1, sub: "Math operator" },
    { cmd: "\\langle", insert: "\\langle  \\rangle", cursorBack: 8, sub: "Angle brackets" },
    { cmd: "\\subseteq", insert: "\\subseteq ", cursorBack: 0, sub: "Subset or equal" },
    { cmd: "\\implies", insert: "\\implies ", cursorBack: 0, sub: "Implies =>" },
    { cmd: "\\iff", insert: "\\iff ", cursorBack: 0, sub: "If and only if <=>" },
    { cmd: "\\mapsto", insert: "\\mapsto ", cursorBack: 0, sub: "Maps to |->" },
    { cmd: "\\lambda", insert: "\\lambda", cursorBack: 0, sub: "Greek lambda" },
    { cmd: "\\varepsilon", insert: "\\varepsilon", cursorBack: 0, sub: "Greek varepsilon" },
    { cmd: "\\varphi", insert: "\\varphi", cursorBack: 0, sub: "Greek varphi" },
    { cmd: "\\infty", insert: "\\infty", cursorBack: 0, sub: "Infinity" },
    { cmd: "\\partial", insert: "\\partial", cursorBack: 0, sub: "Partial derivative" },
    { cmd: "\\nabla", insert: "\\nabla", cursorBack: 0, sub: "Nabla / gradient" },
    { cmd: "\\otimes", insert: "\\otimes ", cursorBack: 0, sub: "Tensor product" },
    { cmd: "\\oplus", insert: "\\oplus ", cursorBack: 0, sub: "Direct sum" },
    { cmd: "\\begin{align*}", insert: "\\begin{align*}\n  \n\\end{align*}", cursorBack: 13, sub: "Aligned equations" },
    { cmd: "\\begin{cases}", insert: "\\begin{cases}\n  \n\\end{cases}", cursorBack: 12, sub: "Piecewise cases" }
  ];

  function detectTexArity(def) {
    var s = String(def || "");
    var maxArg = 0;
    for (var i = 0; i < s.length - 1; i++) {
      var ch = s.charAt(i);
      if (ch === "\\") { i++; continue; }
      if (ch === "#") {
        var next = s.charAt(i + 1);
        if (next === "#") { i++; continue; }
        if (next >= "1" && next <= "9") {
          var n = parseInt(next, 10);
          if (n > maxArg) maxArg = n;
        }
      }
    }
    return maxArg;
  }

  function readAcConventionsFor(ta) {
    var dlg = ta && ta.closest && ta.closest("#card-modal");
    if (dlg) {
      var sc = dlg.querySelector('script[data-cm-ac-conventions="1"]');
      if (sc && sc.textContent) {
        try {
          var parsed = JSON.parse(sc.textContent);
          if (Array.isArray(parsed)) return parsed;
        } catch (_) {}
      }
    }
    var cfg = window.Autocrank.shellConfig || {};
    return Array.isArray(cfg.acConventions) ? cfg.acConventions : [];
  }

  function formatMacroInsert(cmd, arity, wrapMath) {
    var n = Math.max(0, Math.min(9, arity || 0));
    var braces = "";
    for (var i = 0; i < n; i++) braces += "{}";
    var raw = cmd + braces;
    if (wrapMath) {
      return {
        insert: "$" + raw + "$",
        cursorBack: n > 0 ? (2 * n) : 0
      };
    }
    return {
      insert: raw,
      cursorBack: n > 0 ? (2 * n - 1) : 0
    };
  }

  function buildMacroAcItems(query, extraOrOpts) {
    var q = String(query || "").toLowerCase();
    var opts = (extraOrOpts && typeof extraOrOpts === "object"
      && ("mode" in extraOrOpts || "inMath" in extraOrOpts || "ta" in extraOrOpts || "macros" in extraOrOpts || "acConventions" in extraOrOpts))
      ? extraOrOpts
      : { macros: extraOrOpts || null };
    var mode = opts.mode || "tex";
    var inMath = opts.inMath !== undefined ? !!opts.inMath : true;
    var ta = opts.ta || null;
    var acConvs = Array.isArray(opts.acConventions) ? opts.acConventions : readAcConventionsFor(ta);
    var out = [];

    if (mode === "typst") {
      var seenTyp = Object.create(null);
      acConvs.forEach(function (c) {
        var name = String((c && c.typst_name) || "").trim();
        if (!name || seenTyp[name]) return;
        var nameLow = name.toLowerCase();
        var keyLow = String((c && c.key) || "").toLowerCase();
        var expTexLow = String((c && c.expanded_tex) || "").toLowerCase();
        var expTyp = String((c && c.expanded_typst) || "").trim();
        var expTypLow = expTyp.toLowerCase();
        var defLow = String((c && c.definition) || "").toLowerCase();
        var rank = 99;
        if (!q || nameLow.indexOf(q) === 0 || keyLow.indexOf(q) === 0) rank = 0;
        else if (nameLow.indexOf(q) !== -1 || keyLow.indexOf(q) !== -1) rank = 1;
        else if (expTypLow.indexOf(q) !== -1 || expTexLow.indexOf(q) !== -1 || defLow.indexOf(q) !== -1) rank = 2;
        else return;
        seenTyp[name] = true;
        var defTxt = String((c && c.definition) || "").trim();
        var subRaw = expTyp ? (defTxt ? (expTyp + " · " + defTxt) : expTyp) : (defTxt || String(c.typst || "").trim());
        var ins = inMath ? name : ("#" + name);
        out.push({
          lead: ins,
          sub: subRaw.length > 48 ? (subRaw.slice(0, 47) + "…") : subRaw,
          key: "CONV",
          insert: ins,
          cursorBack: 0,
          _rank: rank
        });
      });
      out.sort(function (a, b) {
        if (a._rank !== b._rank) return a._rank - b._rank;
        return a.lead.localeCompare(b.lead);
      });
      return out.slice(0, 12);
    }

    var seen = Object.create(null);
    var wrapMath = !inMath;
    acConvs.forEach(function (c) {
      var cmd = String((c && c.tex_cmd) || "").trim();
      if (!cmd || cmd.charAt(0) !== "\\" || seen[cmd]) return;
      var bare = cmd.slice(1).toLowerCase();
      var keyLow = String((c && c.key) || "").toLowerCase();
      var expTex = String((c && c.expanded_tex) || "").trim();
      var defTxt = String((c && c.definition) || "").trim();
      var expLow = expTex.toLowerCase();
      var defLow = defTxt.toLowerCase();
      var rank = 99;
      if (!q || bare.indexOf(q) === 0 || keyLow.indexOf(q) === 0) rank = 0;
      else if (bare.indexOf(q) !== -1 || keyLow.indexOf(q) !== -1) rank = 1;
      else if (expLow.indexOf(q) !== -1 || defLow.indexOf(q) !== -1) rank = 2;
      else return;
      seen[cmd] = true;
      var arity = typeof c.arity === "number" ? c.arity : detectTexArity(c.tex || "");
      var insObj = formatMacroInsert(cmd, arity, wrapMath);
      var subRaw = expTex ? (defTxt ? (expTex + " · " + defTxt) : expTex) : (defTxt || String(c.tex || ""));
      out.push({
        lead: cmd,
        sub: subRaw.length > 52 ? (subRaw.slice(0, 51) + "…") : subRaw,
        key: "CONV",
        insert: insObj.insert,
        cursorBack: insObj.cursorBack,
        _rank: rank
      });
    });

    var macros = Object.assign({}, window.Autocrank.macros || {}, opts.macros || {});
    Object.keys(macros).sort().forEach(function (k) {
      if (!k || k.charAt(0) !== "\\" || seen[k]) return;
      var bare = k.slice(1).toLowerCase();
      if (q && bare.indexOf(q) === -1) return;
      seen[k] = true;
      var def = String(macros[k] || "");
      var arity = detectTexArity(def);
      var insObj = formatMacroInsert(k, arity, wrapMath);
      out.push({
        lead: k,
        sub: def.length > 42 ? def.slice(0, 41) + "…" : def,
        key: "CONV",
        insert: insObj.insert,
        cursorBack: insObj.cursorBack,
        _rank: bare.indexOf(q) === 0 ? 0 : 1
      });
    });

    if (inMath) {
      COMMON_LATEX_CMDS.forEach(function (c) {
        if (seen[c.cmd]) return;
        var bare = c.cmd.slice(1).toLowerCase();
        if (q && bare.indexOf(q) === -1) return;
        out.push({
          lead: c.cmd,
          sub: c.sub,
          key: "TEX",
          insert: c.insert,
          cursorBack: c.cursorBack || 0,
          _rank: bare.indexOf(q) === 0 ? 3 : 4
        });
      });
    }
    out.sort(function (a, b) {
      if (a._rank !== b._rank) return a._rank - b._rank;
      return a.lead.localeCompare(b.lead);
    });
    return out.slice(0, 12);
  }
  window.Autocrank.buildMacroAcItems = buildMacroAcItems;

  // ---- 4. Exact mirror-div caret coordinates ----
  var mirrorEl = null;
  var MIRROR_PROPS = [
    "direction", "boxSizing", "overflowX", "overflowY",
    "borderTopWidth", "borderRightWidth", "borderBottomWidth", "borderLeftWidth",
    "paddingTop", "paddingRight", "paddingBottom", "paddingLeft",
    "fontStyle", "fontVariant", "fontWeight", "fontStretch", "fontSize",
    "fontSizeAdjust", "lineHeight", "fontFamily", "textAlign", "textTransform",
    "textIndent", "textDecoration", "letterSpacing", "wordSpacing", "tabSize"
  ];

  function getCaretViewportRect(ta, pos) {
    var rect = ta.getBoundingClientRect();
    if (!mirrorEl) {
      mirrorEl = document.createElement("div");
      mirrorEl.style.position = "fixed";
      mirrorEl.style.top = "-9999px";
      mirrorEl.style.left = "-9999px";
      mirrorEl.style.visibility = "hidden";
      mirrorEl.style.pointerEvents = "none";
      mirrorEl.style.whiteSpace = "pre-wrap";
      mirrorEl.style.wordWrap = "break-word";
      mirrorEl.style.overflowWrap = "break-word";
      document.body.appendChild(mirrorEl);
    }
    var cs = window.getComputedStyle(ta);
    for (var i = 0; i < MIRROR_PROPS.length; i++) {
      var p = MIRROR_PROPS[i];
      mirrorEl.style[p] = cs[p];
    }
    mirrorEl.style.width = ta.clientWidth + "px";
    var before = ta.value.slice(0, pos);
    mirrorEl.textContent = before;
    var span = document.createElement("span");
    span.textContent = "\u200b";
    mirrorEl.appendChild(span);

    var lh = parseFloat(cs.lineHeight);
    if (!lh || isNaN(lh)) {
      var fs = parseFloat(cs.fontSize) || 14;
      lh = Math.round(fs * 1.45);
    }
    var relLeft = span.offsetLeft - ta.scrollLeft;
    var relTop = span.offsetTop - ta.scrollTop;
    var left = rect.left + Math.max(0, Math.min(relLeft, Math.max(0, rect.width - 16)));
    var top = rect.top + Math.max(0, Math.min(relTop, Math.max(0, rect.height - lh)));
    return { left: left, top: top, lineHeight: lh, taRect: rect };
  }

  // ---- 5. Shared attachAc controller ----
  function attachAc(rootOrTa, opts) {
    if (!rootOrTa || !opts || typeof opts.match !== "function") return null;
    var isSingleTa = rootOrTa.tagName === "TEXTAREA";
    var selector = opts.selector || "textarea";
    var rowAttr = opts.rowAttr || "data-ac-idx";
    var popClass = opts.popClass || "ms-ac-pop";
    var pop = document.createElement("div");
    if (opts.popId) pop.id = opts.popId;
    pop.className = popClass;
    pop.setAttribute("role", "listbox");
    pop.hidden = true;

    function ensureMounted(ta) {
      var host = (ta && ta.closest && ta.closest("dialog")) || document.body;
      if (pop.parentNode !== host) host.appendChild(pop);
    }
    ensureMounted(isSingleTa ? rootOrTa : rootOrTa);

    var state = {
      ta: null,
      kind: "",
      header: "",
      start: 0,
      end: 0,
      triggerText: "",
      items: [],
      idx: 0,
      enterAccepts: true,
      conflictMode: false
    };
    var atTimer = null;
    var atAbort = null;

    function detectEditorMode(ta) {
      var explicit = (ta && ta.getAttribute && (ta.getAttribute("data-ac-mode") || ta.getAttribute("data-editor-mode")))
        || opts.mode
        || "";
      if (explicit) return explicit;
      var msShell = ta && ta.closest && ta.closest("#ms-shell");
      if (msShell) {
        var eng = msShell.getAttribute("data-ms-engine") || "tex";
        return eng === "typst" ? "typst" : "tex";
      }
      return "md";
    }

    function activeThreadFor(ta) {
      var cmShell = ta && ta.closest && ta.closest("[data-cm-card]");
      if (cmShell) {
        var ref = cmShell.getAttribute("data-cm-card") || "";
        var slash = ref.indexOf("/");
        if (slash > 0) return ref.slice(0, slash);
      }
      var cfg = window.Autocrank.shellConfig || {};
      return cfg.activeThread || "";
    }

    function showAcToast(ta, msg, actionFn, actionLabel) {
      var host = (ta && ta.closest && ta.closest("dialog[open]")) || document.body;
      var el = document.getElementById("ac-spool-toast");
      if (!el) {
        el = document.createElement("div");
        el.id = "ac-spool-toast";
        el.className = "ac-spool-toast";
        el.setAttribute("role", "status");
      }
      if (el.parentNode !== host) host.appendChild(el);
      var btnLbl = actionLabel || "Undo";
      el.innerHTML = '<span>' + escHtml(msg) + "</span>"
        + (typeof actionFn === "function" ? (' <button type="button" class="ctrl-xs" data-ac-toast-undo="1">' + escHtml(btnLbl) + "</button>") : "");
      el.hidden = false;
      if (el._timer) clearTimeout(el._timer);
      var btn = el.querySelector("[data-ac-toast-undo]");
      if (btn && typeof actionFn === "function") {
        btn.onclick = function () { el.hidden = true; actionFn(); };
      }
      el._timer = setTimeout(function () { el.hidden = true; }, 6000);
    }

    function postAdoptSymbol(th, payload, opts) {
      var o = opts || {};
      return window.Autocrank.dom.postJson(
        "/t/" + encodeURIComponent(th) + "/conventions/adopt-symbol",
        payload
      ).then(function (r) {
        var data = r.body || {};
        if (o.allowConflict && r.status === 409 && data.conflict) {
          return { _conflict: true, data: data };
        }
        if (!r.ok || !data.ok) {
          throw new Error(data.error || o.fallbackErr || "Could not adopt symbol");
        }
        if (data.tex) {
          window.Autocrank.macros = window.Autocrank.macros || {};
          window.Autocrank.macros["\\" + data.key] = data.tex;
          var cfg = window.Autocrank.shellConfig || {};
          if (cfg.symbolOrigins) {
            cfg.symbolOrigins["\\" + data.key] = {
              key: data.key,
              tex: data.tex,
              definition: data.definition || o.fallbackDef || "",
              origin: data.origin || ""
            };
          }
          if (o.dispatchInput && o.ta && o.ta.isConnected) {
            try { o.ta.dispatchEvent(new Event("input", { bubbles: true })); } catch (_) {}
          }
        }
        return data;
      });
    }

    function adoptSymbolInBackground(ta, it, startPos, insertedText, aliasOverride) {
      var mode = detectEditorMode(ta);
      var th = activeThreadFor(ta);
      if (!th || !it.mount || !it.stem || !window.Autocrank.csrf) return;
      var payload = { mount: it.mount, stem: it.stem };
      if (aliasOverride) payload.alias = aliasOverride;
      postAdoptSymbol(th, payload, {
        allowConflict: true,
        dispatchInput: true,
        ta: ta,
        fallbackDef: it.spoolDef || it.sub || "",
        fallbackErr: "Could not adopt \\" + it.stem
      }).then(function (data) {
        if (data && data._conflict) {
          var cd = data.data || {};
          var alias = cd.suggested_alias || "";
          var conflictKey = cd.key || it.stem;
          showAcToast(
            ta,
            "\\" + conflictKey + " already exists locally with a different definition.",
            function () {
              var arity = typeof it.arity === "number" ? it.arity : detectTexArity(it.tex || "");
              var insObj = mode === "typst"
                ? { insert: alias, cursorBack: 0 }
                : formatMacroInsert("\\" + alias, arity, false);
              if (ta && ta.value.slice(startPos, startPos + insertedText.length) === insertedText) {
                insertTextareaText(ta, startPos, startPos + insertedText.length, insObj.insert, insObj.cursorBack);
              }
              adoptSymbolInBackground(ta, it, startPos, insObj.insert, alias);
            },
            "Adopt as \\" + alias
          );
          return;
        }
        showAcToast(ta, "Added \\" + data.key + " from @" + it.mount + " to threads/" + th + "/conventions.toml", function () {
          var undoRaw = mode === "typst" ? it.typst : it.tex;
          if (ta && undoRaw && ta.value.slice(startPos, startPos + insertedText.length) === insertedText) {
            insertTextareaText(ta, startPos, startPos + insertedText.length, undoRaw, 0);
          }
          if (th && data.key && window.Autocrank.csrf) {
            var body = new URLSearchParams({ csrf: window.Autocrank.csrf, scope: "thread", key: data.key });
            fetch("/t/" + encodeURIComponent(th) + "/conventions/delete", {
              method: "POST",
              headers: { "Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json" },
              body: body.toString()
            }).then(function (r) {
              var redirectedSync = r.redirected && /\/sync(?:$|[?#])/.test(r.url);
              if (redirectedSync) {
                throw new Error("Could not remove \\" + data.key + " while a Git merge conflict is active.");
              }
              return window.Autocrank.dom.parseJsonResponse(r).then(function (res) {
                if (!res.ok) {
                  throw new Error(
                    (res.body && res.body.error) || ("Could not remove \\" + data.key + " from conventions.toml")
                  );
                }
                if (window.Autocrank.macros) delete window.Autocrank.macros["\\" + data.key];
                var cfg = window.Autocrank.shellConfig || {};
                if (cfg.symbolOrigins) delete cfg.symbolOrigins["\\" + data.key];
                if (ta && ta.isConnected) {
                  try { ta.dispatchEvent(new Event("input", { bubbles: true })); } catch (_) {}
                }
              });
            }).catch(function (err) {
              showAcToast(ta, (err && err.message) || ("Could not remove \\" + data.key + " from conventions.toml"));
            });
          }
        });
      }).catch(function (err) {
        showAcToast(ta, (err && err.message) || ("Could not adopt \\" + it.stem));
      });
    }

    function matchAtTrigger(ta, ctx) {
      if (ctx.inCode || ctx.inFrontmatter) return null;
      var effInMath = opts.forceInMath ? true : !!ctx.inMath;
      var m = effInMath
        ? /(?:^|[\s(\[{,;:="'$^_+\-*/&|\\])@([A-Za-z0-9_.:/-]*)$/.exec(ctx.before)
        : /(?:^|[\s(\[{,;:="'$^_+\-*/&|\\])@([A-Za-z0-9_.:/-][A-Za-z0-9_.:/\- ]{0,42}|)$/.exec(ctx.before);
      if (!m) return null;
      var q = m[1] || "";
      if (!effInMath && (q.indexOf("  ") !== -1 || q.trim().split(/\s+/).length > 5)) return null;
      var start = ctx.pos - q.length - 1;
      if (start < 0) return null;
      return { q: q.trim(), start: start, end: ctx.pos, inMath: effInMath };
    }

    function buildAtItems(data, mode, inMath) {
      var out = [];
      if (inMath) {
        ((data && data.symbols) || []).forEach(function (s) {
          if (s.source === "local") {
            if (mode === "typst" && !s.typst_name && !s.typst) return;
            if (mode !== "typst" && !s.tex) return;
          }
          var effectiveKey = (s.adoption_status === "aliased" && s.adopted_key) ? s.adopted_key : s.stem;
          var typName = (s.typst_name || effectiveKey);
          var leadTxt = mode === "typst" ? typName : ("\\" + effectiveKey);
          var arity = typeof s.arity === "number" ? s.arity : detectTexArity(s.tex || "");
          var insObj = mode === "typst"
            ? { insert: typName, cursorBack: 0 }
            : formatMacroInsert("\\" + effectiveKey, arity, false);
          var expPreferred = mode === "typst"
            ? String(s.expanded_typst || s.expanded_tex || "").trim()
            : String(s.expanded_tex || "").trim();
          var subTxt = expPreferred
            ? (s.definition ? (expPreferred + " · " + s.definition) : expPreferred)
            : (s.definition
              ? (s.tex ? (s.definition + " (" + s.tex + ")") : s.definition)
              : (s.tex || s.typst || ""));
          var keyTxt = s.source === "spool"
            ? ("@" + s.mount + (s.adoption_status === "conflict" ? " · conflict" : (s.adoption_status === "aliased" ? (" · as \\" + effectiveKey) : (s.already_adopted ? " · local" : ""))))
            : "CONV";
          var shiftIns = mode === "typst" ? (s.typst || typName) : (s.tex || leadTxt);
          out.push({
            lead: leadTxt,
            sub: subTxt.length > 56 ? (subTxt.slice(0, 55) + "…") : subTxt,
            key: keyTxt,
            insert: insObj.insert,
            shiftInsert: shiftIns,
            kind: "at-symbol",
            source: s.source,
            mount: s.mount || "",
            stem: s.stem,
            tex: s.tex || "",
            typst: s.typst || "",
            arity: arity,
            spoolDef: s.definition || "",
            alreadyAdopted: !!s.already_adopted,
            adoptionStatus: s.adoption_status || (s.already_adopted ? "matched" : "none"),
            localTex: s.local_tex || "",
            localDef: s.local_definition || "",
            suggestedAlias: s.suggested_alias || "",
            cursorBack: insObj.cursorBack
          });
        });
        return out;
      }
      ((data && data.items) || []).forEach(function (it) {
        var ins = "";
        if (it.source === "spool") {
          var loc = (it.locator || "").trim();
          var shortLoc = loc ? loc.split("·")[0].trim() : "";
          var ck = (it.cite_key || ("spool-" + (it.mount || ""))).trim();
          var mountLow = String(it.mount || "").toLowerCase();
          var ckLow = ck.toLowerCase();
          var fullLbl = it.label ? (it.label.length > 48 ? it.label.slice(0, 47) + "…" : it.label) : it.id;
          var isGenericLoc = !shortLoc
            || shortLoc.toLowerCase() === mountLow
            || shortLoc.toLowerCase() === ckLow
            || (!/\d/.test(shortLoc) && /^(entry|wiki|article|concept|page)$/i.test(String(it.kind || "")));
          var citeSup = isGenericLoc ? fullLbl : shortLoc;
          var shiftIns = "";
          if (mode === "tex") {
            ins = citeSup ? ("\\cite[" + citeSup + "]{" + ck + "}") : ("\\cite{" + ck + "}");
            shiftIns = ins;
          } else if (mode === "typst") {
            ins = citeSup ? ("#cite(<" + ck + ">, supplement: [" + citeSup + "])") : ("#cite(<" + ck + ">)");
            shiftIns = ins;
          } else {
            var conciseLbl = isGenericLoc ? fullLbl : shortLoc;
            ins = "[[" + it.ref + "|" + conciseLbl + "]]";
            shiftIns = "[[" + it.ref + "|" + fullLbl + "]]";
          }
          var shortChapter = String(it.chapter || "").trim();
          if (!shortChapter && loc) {
            var stripped = loc.replace(new RegExp("^Tag\\s+" + String(it.id || "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "\\s*·\\s*", "i"), "");
            var parts = stripped.split(/\s*[›·]\s*/).filter(Boolean);
            if (parts.length && parts[0].toLowerCase() !== mountLow && parts[0].toLowerCase() !== ckLow) {
              shortChapter = parts[0];
            }
          }
          var rowSub = it.label || "";
          if (shortChapter && rowSub.toLowerCase().indexOf(shortChapter.toLowerCase()) === -1) {
            rowSub = rowSub ? (rowSub + " · " + shortChapter) : shortChapter;
          }
          out.push({
            lead: it.ref,
            sub: rowSub,
            key: it.kind || "spool",
            insert: ins,
            shiftInsert: shiftIns,
            kind: "at-item",
            source: "spool",
            ref: it.ref,
            mount: it.mount || "",
            itemKind: it.kind || "",
            spoolKind: it.spool_kind || "",
            cursorBack: 0
          });
        }
      });
      return out;
    }

    function scheduleAtSuggest(ta, trig) {
      if (atTimer) { clearTimeout(atTimer); atTimer = null; }
      if (atAbort) { try { atAbort.abort(); } catch (_) {} atAbort = null; }
      if (state.kind !== "at-item" && state.kind !== "at-symbol") close();
      var mode = detectEditorMode(ta);
      var triggerSnap = ta.value.slice(trig.start, trig.end);
      atTimer = setTimeout(function () {
        atTimer = null;
        atAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
        var params = new URLSearchParams({
          q: trig.q,
          limit: "12",
          thread: activeThreadFor(ta),
          in_math: trig.inMath ? "1" : "0"
        });
        fetch("/api/spools/suggest?" + params.toString(), {
          signal: atAbort ? atAbort.signal : undefined
        }).then(function (r) {
          if (!r.ok) return null;
          return r.json();
        }).then(function (data) {
          if (!data || document.activeElement !== ta) return;
          if (ta.selectionStart !== trig.end || ta.value.slice(trig.start, trig.end) !== triggerSnap) return;
          var items = buildAtItems(data, mode, trig.inMath);
          if (!items.length) {
            if (!trig.q) { close(); return; }
            state.conflictMode = false;
            state.ta = ta;
            state.kind = trig.inMath ? "at-symbol" : "at-item";
            state.header = trig.inMath ? "SYMBOLS (@)" : "SPOOL REFS (@)";
            state.start = trig.start;
            state.end = trig.end;
            state.triggerText = triggerSnap;
            state.items = [];
            state.idx = 0;
            ensureMounted(ta);
            pop.innerHTML = '<div class="ms-pop-head mono">' + escHtml(state.header) + '</div><div class="small muted" style="padding:8px 10px">No ' + (trig.inMath ? "symbol" : "spool") + ' matches for "' + escHtml(trig.q) + '".</div>';
            pop.hidden = false;
            position(ta);
            return;
          }
          var hasSpoolSym = items.some(function (x) { return x.source === "spool"; });
          var rawKind = mode === "typst" ? "raw Typst" : "raw TeX";
          state.ta = ta;
          state.kind = trig.inMath ? "at-symbol" : "at-item";
          state.header = trig.inMath
            ? ((hasSpoolSym ? "SYMBOLS" : "CONVENTIONS") + " (@ · Shift+Enter " + rawKind + ")")
            : "SPOOL REFS (@ · Shift+Enter full title)";
          state.start = trig.start;
          state.end = trig.end;
          state.triggerText = triggerSnap;
          state.items = items;
          state.idx = 0;
          state.enterAccepts = true;
          render();
        }).catch(function () {});
      }, 120);
    }

    function matchesTa(el) {
      if (!el || el.tagName !== "TEXTAREA") return false;
      if (isSingleTa) return el === rootOrTa;
      if (!rootOrTa.contains(el)) return false;
      return !selector || selector === "textarea" || (el.matches && el.matches(selector));
    }

    function close() {
      if (atTimer) { clearTimeout(atTimer); atTimer = null; }
      if (atAbort) { try { atAbort.abort(); } catch (_) {} atAbort = null; }
      pop.hidden = true;
      pop.innerHTML = "";
      state.ta = null;
      state.items = [];
      state.idx = 0;
      state.conflictMode = false;
    }

    function openSymbolConflictChooser(ta, it, startPos, endPos) {
      ensureMounted(ta);
      state.conflictMode = true;
      var mode = detectEditorMode(ta);
      var th = activeThreadFor(ta);
      var defAlias = it.suggestedAlias || "";
      var localDesc = it.localTex || it.localDef || "(custom local definition)";
      var spoolDesc = it.tex || it.spoolDef || ("\\" + it.stem);
      var destNote = th ? ("Saves to <code>threads/" + escHtml(th) + "/conventions.toml</code>") : "";
      var rawInsertVal = mode === "typst" ? it.typst : it.tex;
      var rawBtnLabel = mode === "typst" ? "Insert raw Typst" : "Insert raw TeX";
      var arity = typeof it.arity === "number" ? it.arity : detectTexArity(it.tex || "");
      pop.innerHTML = '<div class="ms-pop-head mono">CONFLICT ON \\' + escHtml(it.stem) + ' (@' + escHtml(it.mount) + ')</div>'
        + '<div class="ac-conflict-card">'
        + '<div class="ac-conflict-row"><span class="mono small muted">Local</span><code class="mono small truncate">' + escHtml(localDesc) + '</code></div>'
        + '<div class="ac-conflict-row"><span class="mono small muted">@' + escHtml(it.mount) + '</span><code class="mono small truncate">' + escHtml(spoolDesc) + '</code></div>'
        + '<label class="ac-conflict-alias"><span class="small muted">Alias name (inserts <code data-ac-conflict-preview="1">' + escHtml(mode === "typst" ? defAlias : ("\\" + defAlias)) + '</code>)</span>'
        + '<input type="text" class="ctrl-xs mono" data-ac-conflict-alias="1" value="' + escHtml(defAlias) + '" autocomplete="off" /></label>'
        + (destNote ? ('<div class="small muted">' + destNote + '</div>') : '')
        + '<div class="small t-err" data-ac-conflict-err="1" hidden></div>'
        + '<div class="ac-conflict-acts">'
        + '<button type="button" class="ctrl-xs primary" data-ac-conflict-act="alias">Adopt alias</button>'
        + (rawInsertVal ? ('<button type="button" class="ctrl-xs" data-ac-conflict-act="raw">' + rawBtnLabel + '</button>') : '')
        + '<button type="button" class="ctrl-xs ghost" data-ac-conflict-act="cancel">Cancel</button>'
        + '</div></div>';
      pop.hidden = false;
      position(ta);
      var aliasInp = pop.querySelector("[data-ac-conflict-alias]");
      var previewEl = pop.querySelector("[data-ac-conflict-preview]");
      var errEl = pop.querySelector("[data-ac-conflict-err]");
      var bAlias = pop.querySelector('[data-ac-conflict-act="alias"]');
      var runCancel = function () {
        close();
        ta.focus({ preventScroll: true });
      };
      var runAlias = function () {
        var raw = ((aliasInp && aliasInp.value) || defAlias).trim().replace(/^\\+/, "");
        if (!raw) return;
        if (it.tex && !/^[A-Za-z]+$/.test(raw)) {
          if (errEl) { errEl.hidden = false; errEl.textContent = "TeX macro names must use ASCII letters only, e.g. " + defAlias + "."; }
          return;
        }
        var insObj = mode === "typst"
          ? { insert: raw, cursorBack: 0 }
          : formatMacroInsert("\\" + raw, arity, false);
        if (!th || !window.Autocrank.csrf) {
          close();
          insertTextareaText(ta, startPos, endPos, insObj.insert, insObj.cursorBack);
          return;
        }
        if (errEl) { errEl.hidden = true; errEl.textContent = ""; }
        if (bAlias) { bAlias.disabled = true; bAlias.textContent = "Adopting…"; }
        postAdoptSymbol(th, { mount: it.mount, stem: it.stem, alias: raw }, {
          allowConflict: false,
          dispatchInput: false,
          fallbackDef: it.spoolDef || it.sub || "",
          fallbackErr: "Could not adopt \\" + raw
        }).then(function (data) {
          close();
          insertTextareaText(ta, startPos, endPos, insObj.insert, insObj.cursorBack);
          showAcToast(ta, "Added \\" + data.key + " from @" + it.mount + " to threads/" + th + "/conventions.toml");
        }).catch(function (err) {
          if (bAlias) { bAlias.disabled = false; bAlias.textContent = "Adopt alias"; }
          if (errEl) { errEl.hidden = false; errEl.textContent = (err && err.message) || "Failed to adopt alias."; }
        });
      };
      var runRaw = function () {
        var rawTxt = rawInsertVal || (mode === "typst" ? it.stem : ("\\" + it.stem));
        close();
        insertTextareaText(ta, startPos, endPos, rawTxt, 0);
      };
      var bRaw = pop.querySelector('[data-ac-conflict-act="raw"]');
      var bCancel = pop.querySelector('[data-ac-conflict-act="cancel"]');
      if (bAlias) bAlias.onclick = runAlias;
      if (bRaw) bRaw.onclick = runRaw;
      if (bCancel) bCancel.onclick = runCancel;
      pop.onkeydown = function (ev) {
        if (state.conflictMode && ev.key === "Escape") {
          ev.preventDefault();
          ev.stopPropagation();
          runCancel();
        }
      };
      if (aliasInp) {
        aliasInp.focus();
        aliasInp.select();
        aliasInp.addEventListener("input", function () {
          var v = aliasInp.value.trim().replace(/^\\+/, "") || defAlias;
          if (previewEl) previewEl.textContent = mode === "typst" ? v : ("\\" + v);
        });
        aliasInp.addEventListener("keydown", function (ev) {
          if (ev.key === "Enter") { ev.preventDefault(); ev.stopPropagation(); runAlias(); }
          else if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); runCancel(); }
        });
      }
    }

    function position(ta) {
      var caret = getCaretViewportRect(ta, state.end);
      var vw = window.innerWidth || 1280;
      var vh = window.innerHeight || 800;
      var w = Math.min(500, Math.max(300, Math.round(caret.taRect.width * 0.78)));
      var left = Math.max(10, Math.min(caret.left, vw - w - 12));
      pop.style.width = w + "px";
      pop.style.left = Math.round(left) + "px";
      pop.style.top = "0px";
      pop.style.bottom = "auto";
      var popH = Math.max(80, Math.min(300, pop.offsetHeight || 220));
      var spaceBelow = vh - (caret.top + caret.lineHeight) - 10;
      var spaceAbove = caret.top - 10;
      if (spaceBelow >= popH || spaceBelow >= spaceAbove) {
        pop.style.top = Math.round(Math.min(vh - popH - 8, caret.top + caret.lineHeight + 4)) + "px";
        pop.style.bottom = "auto";
      } else {
        pop.style.top = Math.round(Math.max(8, caret.top - popH - 4)) + "px";
        pop.style.bottom = "auto";
      }
    }

    function render() {
      if (!state.items.length || !state.ta) { close(); return; }
      state.conflictMode = false;
      ensureMounted(state.ta);
      var hint = state.enterAccepts ? "Tab / Enter" : "Tab";
      var hdr = escHtml(state.header || "SUGGESTIONS");
      var rows = state.items.map(function (it, idx) {
        var act = idx === state.idx ? " is-active" : "";
        var cls = it.cls ? (" " + escHtml(it.cls)) : "";
        var keyHtml = it.key ? ('<span class="ms-ac-key mono">' + escHtml(it.key) + "</span>") : "";
        var subHtml = it.sub ? ('<span class="ms-ac-title truncate">' + escHtml(it.sub) + "</span>") : "";
        return '<button type="button" class="ms-ac-row' + act + cls + '" ' + rowAttr + '="' + idx + '" role="option">'
          + '<span class="ms-ac-lead">' + escHtml(it.lead) + "</span>"
          + subHtml + keyHtml + "</button>";
      }).join("");
      pop.innerHTML = '<div class="ms-pop-head mono">' + hdr + ' <span class="subtle">&middot; ' + hint + "</span></div>" + rows;
      pop.hidden = false;
      position(state.ta);
      var activeRow = pop.querySelector(".ms-ac-row.is-active");
      if (activeRow && activeRow.scrollIntoView) activeRow.scrollIntoView({ block: "nearest" });
    }

    function accept(index, shiftKey) {
      var it = state.items[index];
      var ta = state.ta;
      if (!it || !ta) { close(); return; }
      // Trigger re-validation: verify caret/slice hasn't drifted before inserting.
      var curPos = ta.selectionStart;
      if (curPos == null || curPos !== state.end || ta.value.slice(state.start, state.end) !== state.triggerText) {
        close();
        return;
      }
      if (typeof opts.onAccept === "function" && it.kind !== "at-symbol") {
        var handled = opts.onAccept(ta, it, state, insertTextareaText);
        if (handled !== false) { close(); return; }
      }
      var text = String((shiftKey && it.shiftInsert) ? it.shiftInsert : (it.insert || ""));
      var dedup = it.dedupClose || "";
      if (dedup && text.slice(-dedup.length) === dedup) {
        var after = ta.value.slice(state.end, state.end + dedup.length);
        if (after === dedup) {
          text = text.slice(0, text.length - dedup.length);
        }
      }
      if (it.kind === "at-symbol" && it.source === "spool" && !shiftKey && it.adoptionStatus === "conflict") {
        openSymbolConflictChooser(ta, it, state.start, state.end);
        return;
      }
      var startPos = state.start;
      var back = (shiftKey && it.shiftInsert) ? 0 : (it.cursorBack || 0);
      insertTextareaText(ta, state.start, state.end, text, back);
      if (it.kind === "at-symbol" && it.source === "spool" && !shiftKey && !it.alreadyAdopted) {
        adoptSymbolInBackground(ta, it, startPos, text);
      }
      close();
    }

    function refresh(ta) {
      if (state.conflictMode) state.conflictMode = false;
      if (!matchesTa(ta) || ta.readOnly || ta.disabled) { close(); return; }
      var pos = ta.selectionStart;
      if (pos == null || pos !== ta.selectionEnd) { close(); return; }
      var ctx = scanTextareaContext(ta.value, pos, detectEditorMode(ta));
      var res = opts.match(ta, ctx);
      if (!res || !res.items || !res.items.length) {
        var trig = matchAtTrigger(ta, ctx);
        if (trig) {
          scheduleAtSuggest(ta, trig);
          return;
        }
        close();
        return;
      }
      if (atTimer) { clearTimeout(atTimer); atTimer = null; }
      if (atAbort) { try { atAbort.abort(); } catch (_) {} atAbort = null; }
      state.ta = ta;
      state.kind = res.kind || "";
      state.header = res.header || "";
      state.start = res.start;
      state.end = res.end;
      state.triggerText = ta.value.slice(res.start, res.end);
      state.items = res.items;
      state.idx = 0;
      state.enterAccepts = res.enterAccepts !== false;
      render();
    }

    function onInput(ev) {
      if (matchesTa(ev.target)) refresh(ev.target);
    }

    function onKeydown(ev) {
      if (pop.hidden || !state.ta || ev.target !== state.ta) return;
      if (ev.isComposing || ev.keyCode === 229) return;
      if (ev.key === "Escape") {
        ev.preventDefault(); ev.stopPropagation();
        close();
        return;
      }
      if (!state.items.length) return;
      if (ev.key === "ArrowDown") {
        ev.preventDefault(); ev.stopPropagation();
        state.idx = (state.idx + 1) % state.items.length;
        render();
      } else if (ev.key === "ArrowUp") {
        ev.preventDefault(); ev.stopPropagation();
        state.idx = (state.idx - 1 + state.items.length) % state.items.length;
        render();
      } else if (ev.key === "Tab" || (ev.key === "Enter" && state.enterAccepts)) {
        ev.preventDefault(); ev.stopPropagation();
        accept(state.idx, !!ev.shiftKey);
      }
    }

    function onKeyup(ev) {
      if (pop.hidden || !state.ta || ev.target !== state.ta) return;
      if (ev.key === "ArrowLeft" || ev.key === "ArrowRight" || ev.key === "Home" || ev.key === "End") {
        refresh(state.ta);
      }
    }

    function onBlur(ev) {
      if (state.conflictMode) return;
      if (state.ta && ev.target === state.ta) close();
    }

    function onPopMousedown(ev) {
      ev.preventDefault();
      var row = ev.target && ev.target.closest ? ev.target.closest("[" + rowAttr + "]") : null;
      if (!row) return;
      accept(parseInt(row.getAttribute(rowAttr) || "0", 10), !!ev.shiftKey);
    }

    function onDocClick(ev) {
      if (!pop.hidden && !pop.contains(ev.target) && ev.target !== state.ta) close();
    }

    function onScroll(ev) {
      if (pop.hidden || !state.ta) return;
      if (ev.target === pop || (pop.contains && pop.contains(ev.target))) return;
      close();
    }

    rootOrTa.addEventListener("input", onInput);
    rootOrTa.addEventListener("keydown", onKeydown, true);
    rootOrTa.addEventListener("keyup", onKeyup);
    rootOrTa.addEventListener("blur", onBlur, true);
    pop.addEventListener("mousedown", onPopMousedown);
    document.addEventListener("click", onDocClick);
    window.addEventListener("scroll", onScroll, true);

    return {
      refresh: refresh,
      close: close,
      isOpen: function () { return !pop.hidden; },
      destroy: function () {
        close();
        rootOrTa.removeEventListener("input", onInput);
        rootOrTa.removeEventListener("keydown", onKeydown, true);
        rootOrTa.removeEventListener("keyup", onKeyup);
        rootOrTa.removeEventListener("blur", onBlur, true);
        pop.removeEventListener("mousedown", onPopMousedown);
        document.removeEventListener("click", onDocClick);
        window.removeEventListener("scroll", onScroll, true);
        if (pop.parentNode) pop.parentNode.removeChild(pop);
      }
    };
  }
  window.Autocrank.attachAc = attachAc;
})();
