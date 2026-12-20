// Shared caret-anchored textarea autocomplete engine and undo-safe text insertion.
// Used by Lab (#lab-editor + inline section editors), Manuscript Loom (#ms-shell),
// and Card Studio (#card-modal).
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  function escHtml(s) {
    if (window.Autocrank.dom && window.Autocrank.dom.esc) return window.Autocrank.dom.esc(s);
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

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
  function scanTextareaContext(val, pos) {
    var text = String(val || "");
    var limit = Math.max(0, Math.min(pos, text.length));
    var inFrontmatter = false;
    var inFence = false;
    var inInlineCode = false;
    var mathKind = null; // "$", "$$", "\\(", "\\[", "env"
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
    while (i < limit) {
      var ch = text[i];
      if (ch === "\n") {
        atLineStart = true;
        inInlineCode = false;
        i++;
        continue;
      }
      if (atLineStart && !mathKind && !inInlineCode && text.slice(i, i + 3) === "```") {
        inFence = !inFence;
        var eol = text.indexOf("\n", i);
        i = eol >= 0 ? eol + 1 : limit;
        atLineStart = true;
        continue;
      }
      atLineStart = false;
      if (inFence) { i++; continue; }
      if (!mathKind && ch === "`") {
        inInlineCode = !inInlineCode;
        i++;
        continue;
      }
      if (inInlineCode) { i++; continue; }

      if (mathKind) {
        if (ch === "\\" && i + 1 < limit) {
          var nextC = text[i + 1];
          if (mathKind === "\\(" && nextC === ")") { mathKind = null; i += 2; continue; }
          if (mathKind === "\\[" && nextC === "]") { mathKind = null; i += 2; continue; }
          if (mathKind === "env" && text.slice(i, i + 5) === "\\end{") {
            var cb = text.indexOf("}", i + 5);
            if (cb > i && cb < limit) { mathKind = null; i = cb + 1; continue; }
          }
          i += 2;
          continue;
        }
        if (mathKind === "$$" && ch === "$" && text[i + 1] === "$") {
          mathKind = null; i += 2; continue;
        }
        if (mathKind === "$" && ch === "$") {
          mathKind = null; i++; continue;
        }
        i++;
        continue;
      }

      if (ch === "$" && text[i + 1] === "$") {
        mathKind = "$$"; i += 2; continue;
      }
      if (ch === "$" && (i === 0 || text[i - 1] !== "\\")) {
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
              mathKind = "env"; i = bEnd + 1; continue;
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
  window.Autocrank.scanTextareaContext = scanTextareaContext;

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

  function buildMacroAcItems(query, extraMacros) {
    var q = String(query || "").toLowerCase();
    var macros = Object.assign({}, window.Autocrank.macros || {}, extraMacros || {});
    var seen = Object.create(null);
    var out = [];
    Object.keys(macros).sort().forEach(function (k) {
      if (!k || k.charAt(0) !== "\\") return;
      var bare = k.slice(1).toLowerCase();
      if (q && bare.indexOf(q) !== 0 && bare.indexOf(q) === -1) return;
      seen[k] = true;
      var def = String(macros[k] || "");
      var needsBraces = /#1/.test(def);
      out.push({
        lead: k,
        sub: def.length > 42 ? def.slice(0, 41) + "…" : def,
        key: "CONV",
        insert: needsBraces ? (k + "{}") : k,
        cursorBack: needsBraces ? 1 : 0,
        _rank: bare.indexOf(q) === 0 ? 0 : 1
      });
    });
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
        _rank: bare.indexOf(q) === 0 ? 2 : 3
      });
    });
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
      enterAccepts: true
    };

    function matchesTa(el) {
      if (!el || el.tagName !== "TEXTAREA") return false;
      if (isSingleTa) return el === rootOrTa;
      if (!rootOrTa.contains(el)) return false;
      return !selector || selector === "textarea" || (el.matches && el.matches(selector));
    }

    function close() {
      pop.hidden = true;
      pop.innerHTML = "";
      state.ta = null;
      state.items = [];
      state.idx = 0;
    }

    function position(ta) {
      var caret = getCaretViewportRect(ta, state.end);
      var vw = window.innerWidth || 1280;
      var vh = window.innerHeight || 800;
      var w = Math.min(440, Math.max(290, Math.round(caret.taRect.width * 0.72)));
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

    function accept(index) {
      var it = state.items[index];
      var ta = state.ta;
      if (!it || !ta) { close(); return; }
      // Trigger re-validation: verify caret/slice hasn't drifted before inserting.
      var curPos = ta.selectionStart;
      if (curPos == null || curPos < state.start || ta.value.slice(state.start, state.end) !== state.triggerText) {
        close();
        return;
      }
      if (typeof opts.onAccept === "function") {
        var handled = opts.onAccept(ta, it, state, insertTextareaText);
        if (handled !== false) { close(); return; }
      }
      var text = String(it.insert || "");
      var dedup = it.dedupClose || "";
      if (dedup && text.slice(-dedup.length) === dedup) {
        var after = ta.value.slice(state.end, state.end + dedup.length);
        if (after === dedup) {
          text = text.slice(0, text.length - dedup.length);
        }
      }
      insertTextareaText(ta, state.start, state.end, text, it.cursorBack || 0);
      close();
    }

    function refresh(ta) {
      if (!matchesTa(ta) || ta.readOnly || ta.disabled) { close(); return; }
      var pos = ta.selectionStart;
      if (pos == null || pos !== ta.selectionEnd) { close(); return; }
      var ctx = scanTextareaContext(ta.value, pos);
      var res = opts.match(ta, ctx);
      if (!res || !res.items || !res.items.length) { close(); return; }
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
        accept(state.idx);
      } else if (ev.key === "Escape") {
        ev.preventDefault(); ev.stopPropagation();
        close();
      }
    }

    function onKeyup(ev) {
      if (pop.hidden || !state.ta || ev.target !== state.ta) return;
      if (ev.key === "ArrowLeft" || ev.key === "ArrowRight" || ev.key === "Home" || ev.key === "End") {
        refresh(state.ta);
      }
    }

    function onBlur(ev) {
      if (state.ta && ev.target === state.ta) close();
    }

    function onPopMousedown(ev) {
      var row = ev.target && ev.target.closest ? ev.target.closest("[" + rowAttr + "]") : null;
      if (!row) return;
      ev.preventDefault();
      accept(parseInt(row.getAttribute(rowAttr) || "0", 10));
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
