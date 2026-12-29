// Shared Markdown + KaTeX rich editor kit unifying Lab, Card Studio, and Library editors.
// Composes `textarea-ac.js` (`attachAc`, `insertTextareaText`, `buildMacroAcItems`) and
// `md-highlight.js` (`attachMdHighlight`) with one matcher, insert toolbar, auto-grow sync,
// KaTeX error inspection, and leak-free unmount cleanup.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  var TOOL_SPECS = {
    link: { label: "[[ Link", title: "Insert [[card]] or [[source#excerpt]]" },
    spool: { label: "@ Spool", title: "Cite mounted spool item (@mount/id) or adopt spool symbol inside $...$" },
    macro: { label: "\\ Macro", title: "Insert convention or KaTeX macro" },
    slash: { label: "/ Block", title: "Insert math or markdown block" },
    math: { label: "$$ Math", title: "Insert display math block" },
    question: { label: "? Question", title: "Insert open question bullet (- [?])" }
  };

  var BASE_SLASH_ITEMS = [
    { lead: "/math", sub: "Display equation $$...$$", key: "BLOCK", insert: "$$\n\n$$", cursorBack: 3 },
    { lead: "/align", sub: "Aligned equation block", key: "BLOCK", insert: "$$\n\\begin{align*}\n  \n\\end{align*}\n$$", cursorBack: 17 },
    { lead: "/question", sub: "Open question - [?]", key: "STEER", insert: "- [?] ", cursorBack: 0 },
    { lead: "/conjecture", sub: "Conjecture heading", key: "SEC", insert: "### Conjecture\n\n", cursorBack: 0 }
  ];

  var escAttr = window.Autocrank.dom.esc;

  function autoGrowTextarea(ta) {
    if (!ta) return;
    ta.style.height = "auto";
    ta.style.height = Math.max(ta.scrollHeight + 2, 52) + "px";
    if (ta.__acHlCtrl && typeof ta.__acHlCtrl.syncMetrics === "function") {
      ta.__acHlCtrl.syncMetrics();
    }
  }

  function createMatcher(opts) {
    var cfg = opts || {};
    var allowSlash = cfg.slash !== false;
    var allowMacros = cfg.macros !== false;
    var allowWiki = typeof cfg.getWikiItems === "function";
    var wikiHeader = cfg.wikiHeader || "LINKS ([[card]] / [[source#slug]])";

    return function matchMdAc(ta, ctx) {
      if (ctx.inCode || ctx.inFrontmatter) return null;
      var before = ctx.before;
      var pos = ctx.pos;

      // 1. [[wikilinks]] outside math
      if (allowWiki && !ctx.inMath) {
        var wikiM = /\[\[([^\]\n]*)$/.exec(before);
        if (wikiM) {
          var q = wikiM[1].toLowerCase();
          var items = cfg.getWikiItems(q, ta);
          if (items === null) {
            if (typeof cfg.ensureIndex === "function") {
              cfg.ensureIndex().then(function () {
                if (typeof cfg.onIndexReady === "function") cfg.onIndexReady(ta);
              });
            }
            return null;
          }
          if (items && items.length) {
            return {
              kind: "wiki",
              header: wikiHeader,
              start: pos - wikiM[1].length,
              end: pos,
              items: items.slice(0, 12)
            };
          }
          return null;
        }
      }

      // 2. \ LaTeX & convention macros (and Typst stems in math or #stem in prose)
      if (allowMacros && typeof window.Autocrank.buildMacroAcItems === "function") {
        var edMode = cfg.mode || "md";
        var effInMath = cfg.forceInMath ? true : ctx.inMath;
        if (edMode === "typst") {
          var typM = effInMath
            ? /(?:^|[\s(\[{,;:="'$^_+\-*/&|])([A-Za-z][A-Za-z0-9_-]*)$/.exec(before)
            : /#([A-Za-z][A-Za-z0-9_-]*)$/.exec(before);
          if (typM) {
            var tItems = window.Autocrank.buildMacroAcItems(typM[1], {
              mode: "typst",
              inMath: effInMath,
              ta: ta
            });
            if (tItems.length) {
              return {
                kind: "macro",
                header: "CONVENTIONS (Typst)",
                start: pos - typM[1].length - (effInMath ? 0 : 1),
                end: pos,
                items: tItems,
                enterAccepts: false
              };
            }
          }
        } else {
          var macM = /(?:^|[^\\])\\([A-Za-z][A-Za-z0-9]*)$/.exec(before);
          if (macM) {
            var mItems = window.Autocrank.buildMacroAcItems(macM[1], {
              mode: edMode,
              inMath: effInMath,
              ta: ta
            });
            if (mItems.length) {
              return {
                kind: "macro",
                header: effInMath ? "MACROS (\\)" : "CONVENTIONS (\\ · wraps $…$)",
                start: pos - macM[1].length - 1,
                end: pos,
                items: mItems,
                enterAccepts: false
              };
            }
          }
        }
      }

      // 3. / slash block inserts outside math
      if (allowSlash && !ctx.inMath) {
        var slashM = /(?:^|\s)\/([a-z0-9_-]*)$/i.exec(ctx.lineBefore);
        if (slashM) {
          var sq = slashM[1].toLowerCase();
          var startPos = pos - slashM[1].length - 1;
          var pool = (cfg.baseSlashItems || BASE_SLASH_ITEMS).slice();
          if (typeof cfg.getExtraSlashItems === "function") {
            var extra = cfg.getExtraSlashItems(ta);
            if (Array.isArray(extra)) {
              for (var i = 0; i < extra.length; i++) pool.push(extra[i]);
            }
          }
          var filtered = pool.filter(function (it) {
            return !sq || (it.lead + " " + it.sub).toLowerCase().indexOf(sq) !== -1;
          });
          if (filtered.length) {
            return {
              kind: "slash",
              header: "INSERT BLOCK (/)",
              start: startPos,
              end: pos,
              items: filtered.slice(0, 10)
            };
          }
        }
      }

      return null;
    };
  }

  function runInsert(ta, kind, opts) {
    var ins = window.Autocrank.insertTextareaText;
    if (!ta || !ins) return;
    var cfg = opts || {};
    var s = ta.selectionStart != null ? ta.selectionStart : ta.value.length;
    var e = ta.selectionEnd != null ? ta.selectionEnd : s;
    var ac = cfg.ac || null;
    var ensure = typeof cfg.ensureIndex === "function" ? cfg.ensureIndex : null;
    var after = typeof cfg.onAfterInsert === "function" ? cfg.onAfterInsert : null;

    function finish(refreshAc) {
      if (refreshAc && ac && typeof ac.refresh === "function") ac.refresh(ta);
      if (ta.__acHlCtrl && typeof ta.__acHlCtrl.sync === "function") ta.__acHlCtrl.sync();
      if (after) after(ta, kind);
    }

    if (kind === "link") {
      if (ensure) {
        ensure().then(function () {
          ins(ta, s, e, "[[");
          finish(true);
        });
      } else {
        ins(ta, s, e, "[[");
        finish(true);
      }
      return;
    }
    if (kind === "spool") {
      ins(ta, s, e, "@");
      finish(true);
      return;
    }
    if (kind === "macro") {
      ins(ta, s, e, "\\");
      finish(true);
      return;
    }
    if (kind === "slash") {
      var needNl = s > 0 && ta.value[s - 1] !== "\n" && ta.value[s - 1] !== " ";
      var doSlash = function () {
        ins(ta, s, e, (needNl ? "\n" : "") + "/");
        finish(true);
      };
      if (ensure) ensure().then(doSlash);
      else doSlash();
      return;
    }
    if (kind === "math") {
      ins(ta, s, e, "\n$$\n\n$$\n", 4);
      finish(false);
      return;
    }
    if (kind === "question") {
      var needLead = s > 0 && ta.value[s - 1] !== "\n";
      ins(ta, s, e, (needLead ? "\n" : "") + "- [?] ");
      finish(false);
    }
  }

  function renderToolbarHtml(opts) {
    var cfg = opts || {};
    var tools = cfg.tools || ["link", "spool", "macro", "slash", "math", "question"];
    var cls = cfg.className || "md-ed-tools";
    var btnCls = cfg.btnClass || "lab-mini-btn";
    var out = '<div class="' + escAttr(cls) + '">';
    for (var i = 0; i < tools.length; i++) {
      var k = tools[i];
      var spec = TOOL_SPECS[k];
      if (!spec) continue;
      out += '<button type="button" class="' + escAttr(btnCls) + '" data-md-insert="' + escAttr(k) + '" title="' + escAttr(spec.title) + '">' + escAttr(spec.label) + "</button>";
    }
    out += "</div>";
    return out;
  }

  function inspectMathErrors(previewEl) {
    if (!previewEl) return { count: 0, firstText: "", needle: "" };
    var errs = previewEl.querySelectorAll(".katex-error");
    if (!errs.length) return { count: 0, firstText: "", needle: "" };
    var first = errs[0];
    var needle = (first.textContent || "").trim();
    var firstText = "Math parse error: " + (first.getAttribute("title") || needle || "KaTeX syntax issue").slice(0, 140);
    return { count: errs.length, firstText: firstText, needle: needle };
  }

  function jumpToText(ta, needle, lineNo) {
    if (!ta) return false;
    var val = ta.value || "";
    var idx = -1;
    if (lineNo && lineNo > 0) {
      var ls = val.split("\n");
      var pos = 0;
      for (var i = 0; i < Math.min(lineNo - 1, ls.length); i++) pos += ls[i].length + 1;
      idx = pos;
    } else if (needle) {
      idx = val.indexOf(needle);
    }
    if (idx < 0) return false;
    ta.focus();
    ta.setSelectionRange(idx, idx + Math.max(0, needle ? needle.length : 0));
    var ln = val.slice(0, idx).split("\n").length;
    ta.scrollTop = Math.max(0, (ln - 4) * 20);
    return true;
  }

  var WRAP_PAIRS = { "$": "$", "{": "}", "(": ")" };

  function handleEditorKeydown(ev, ta, acCtrl) {
    if (!ta || ta.readOnly || ta.disabled || ev.isComposing || ev.keyCode === 229) return;
    var singleLine = (ta.classList && ta.classList.contains("conv-singleline-ta")) || ta.getAttribute("rows") === "1";
    if (singleLine && ev.key === "Enter" && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
      ev.preventDefault();
      return;
    }
    if (acCtrl && acCtrl.isOpen && acCtrl.isOpen()) return;
    var ins = window.Autocrank.insertTextareaText;
    if (!ins) return;

    // Tab / Shift+Tab line indent/dedent (preserve native undo; let single-line inputs tab naturally)
    if (ev.key === "Tab" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !singleLine) {
      ev.preventDefault();
      var val = ta.value;
      var s = ta.selectionStart != null ? ta.selectionStart : 0;
      var e = ta.selectionEnd != null ? ta.selectionEnd : s;
      if (s === e && !ev.shiftKey) {
        ins(ta, s, e, "  ");
        return;
      }
      var lineStart = s === 0 ? 0 : (val.lastIndexOf("\n", s - 1) + 1);
      if (s === e && ev.shiftKey) {
        var lineEnd = val.indexOf("\n", s);
        if (lineEnd < 0) lineEnd = val.length;
        var curLine = val.slice(lineStart, lineEnd);
        var m = curLine.match(/^(?:  |\t)/);
        if (!m) return;
        var removed = m[0].length;
        ins(ta, lineStart, lineStart + removed, "");
        var nextCaret = Math.max(lineStart, s - removed);
        try { ta.setSelectionRange(nextCaret, nextCaret); } catch (_) {}
        return;
      }
      var block = val.slice(lineStart, e);
      var lines = block.split("\n");
      var nextLines = lines.map(function (ln) {
        if (ev.shiftKey) return ln.replace(/^(?:  |\t)/, "");
        return "  " + ln;
      });
      var replaced = nextLines.join("\n");
      if (replaced === block) return;
      ins(ta, lineStart, e, replaced);
      try {
        ta.setSelectionRange(lineStart, lineStart + replaced.length);
      } catch (_) {}
      return;
    }

    // Wrap non-empty selection with $...$, {...}, or (...)
    if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && WRAP_PAIRS[ev.key]) {
      var ws = ta.selectionStart;
      var we = ta.selectionEnd;
      if (typeof ws === "number" && typeof we === "number" && we > ws) {
        ev.preventDefault();
        var openCh = ev.key;
        var closeCh = WRAP_PAIRS[openCh];
        var sel = ta.value.slice(ws, we);
        ins(ta, ws, we, openCh + sel + closeCh);
        try {
          ta.setSelectionRange(ws + 1, ws + 1 + sel.length);
        } catch (_) {}
      }
    }
  }

  function mount(root, opts) {
    if (!root) return null;
    var cfg = opts || {};
    var isSingleTa = root.tagName === "TEXTAREA";
    var selector = cfg.selector || "textarea";
    var highlight = cfg.highlight !== false;
    var mode = cfg.mode || "md";
    var autoHeight = !!cfg.autoHeight;
    var autoGrow = !!cfg.autoGrow;
    var hlCtrls = [];
    var autoGrowCleanups = [];
    var lastFocusedTa = isSingleTa ? root : null;
    var acCtrl = null;

    function resolveTextareas() {
      if (isSingleTa) return [root];
      return Array.prototype.slice.call(root.querySelectorAll(selector));
    }

    function attachHighlightToList(tas) {
      if (!highlight || typeof window.Autocrank.attachMdHighlight !== "function") return;
      for (var i = 0; i < tas.length; i++) {
        var ta = tas[i];
        var ah = typeof cfg.autoHeightFor === "function" ? !!cfg.autoHeightFor(ta) : autoHeight;
        var m = typeof cfg.modeFor === "function" ? (cfg.modeFor(ta) || mode) : mode;
        var ctrl = window.Autocrank.attachMdHighlight(ta, { autoHeight: ah, mode: m });
        if (ctrl) hlCtrls.push(ctrl);
        if (autoGrow && (!cfg.autoGrowSelector || (ta.matches && ta.matches(cfg.autoGrowSelector)))) {
          (function (el) {
            var onInp = function () { autoGrowTextarea(el); };
            el.addEventListener("input", onInp);
            autoGrowCleanups.push(function () { el.removeEventListener("input", onInp); });
            autoGrowTextarea(el);
          })(ta);
        }
      }
    }

    var tas = resolveTextareas();
    attachHighlightToList(tas);

    // Build unified autocomplete controller
    var matchFn = cfg.match || null;
    if (!matchFn && cfg.ac !== false) {
      var acOpts = typeof cfg.ac === "object" && cfg.ac ? Object.assign({}, cfg.ac) : {};
      acOpts.mode = mode;
      if (acOpts.slash === undefined && mode !== "md") acOpts.slash = false;
      acOpts.onIndexReady = function (ta) {
        if (acCtrl && ta === document.activeElement) acCtrl.refresh(ta);
      };
      matchFn = createMatcher(acOpts);
    }
    if (matchFn && typeof window.Autocrank.attachAc === "function") {
      var acAttachOpts = isSingleTa
        ? { match: matchFn, mode: mode }
        : { selector: selector, match: matchFn, mode: mode };
      if (cfg.ac && cfg.ac.forceInMath) acAttachOpts.forceInMath = true;
      if (typeof cfg.onAccept === "function") acAttachOpts.onAccept = cfg.onAccept;
      else if (cfg.ac && typeof cfg.ac.onAccept === "function") acAttachOpts.onAccept = cfg.ac.onAccept;
      acCtrl = window.Autocrank.attachAc(root, acAttachOpts);
    }

    function onKeyDown(ev) {
      var t = ev.target;
      if (!t || t.tagName !== "TEXTAREA") return;
      if (isSingleTa ? t !== root : !(t.matches && t.matches(selector))) return;
      handleEditorKeydown(ev, t, acCtrl);
    }
    if (cfg.keyHelpers !== false) {
      root.addEventListener("keydown", onKeyDown);
    }

    function onFocusIn(ev) {
      var t = ev.target;
      if (!t || t.tagName !== "TEXTAREA") return;
      if (isSingleTa ? t === root : (t.matches && t.matches(selector))) {
        lastFocusedTa = t;
      }
    }

    function getActiveTextarea() {
      if (isSingleTa) return root;
      if (lastFocusedTa && lastFocusedTa.isConnected && root.contains(lastFocusedTa)) return lastFocusedTa;
      var def = cfg.defaultSelector ? root.querySelector(cfg.defaultSelector) : null;
      if (def) return def;
      return root.querySelector(selector);
    }

    var toolbarRoot = cfg.toolbarRoot || (isSingleTa ? null : root);
    function onToolbarMouseDown(ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("[data-md-insert]") : null;
      if (btn && toolbarRoot && toolbarRoot.contains(btn)) {
        ev.preventDefault(); // Keep textarea focus/caret intact
      }
    }
    function onToolbarClick(ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("[data-md-insert]") : null;
      if (!btn || !toolbarRoot || !toolbarRoot.contains(btn)) return;
      ev.preventDefault();
      var kind = btn.getAttribute("data-md-insert");
      var ta = getActiveTextarea();
      if (!ta) return;
      var ensure = cfg.ac && typeof cfg.ac.ensureIndex === "function" ? cfg.ac.ensureIndex : cfg.ensureIndex;
      runInsert(ta, kind, {
        ac: acCtrl,
        ensureIndex: ensure,
        onAfterInsert: cfg.onAfterInsert
      });
    }

    if (!isSingleTa) {
      root.addEventListener("focusin", onFocusIn);
    }
    if (toolbarRoot) {
      toolbarRoot.addEventListener("mousedown", onToolbarMouseDown);
      toolbarRoot.addEventListener("click", onToolbarClick);
    }

    return {
      ac: acCtrl,
      getActiveTextarea: getActiveTextarea,
      syncAll: function () {
        for (var i = 0; i < hlCtrls.length; i++) hlCtrls[i].sync();
      },
      refreshMetrics: function () {
        for (var i = 0; i < hlCtrls.length; i++) hlCtrls[i].syncMetrics();
      },
      destroy: function () {
        if (cfg.keyHelpers !== false) root.removeEventListener("keydown", onKeyDown);
        if (!isSingleTa) root.removeEventListener("focusin", onFocusIn);
        if (toolbarRoot) {
          toolbarRoot.removeEventListener("mousedown", onToolbarMouseDown);
          toolbarRoot.removeEventListener("click", onToolbarClick);
        }
        for (var i = 0; i < autoGrowCleanups.length; i++) autoGrowCleanups[i]();
        autoGrowCleanups = [];
        for (var j = 0; j < hlCtrls.length; j++) {
          try { hlCtrls[j].destroy(); } catch (_) {}
        }
        hlCtrls = [];
        if (acCtrl && typeof acCtrl.destroy === "function") {
          try { acCtrl.destroy(); } catch (_) {}
        }
        acCtrl = null;
      }
    };
  }

  window.Autocrank.mdEditor = {
    BASE_SLASH_ITEMS: BASE_SLASH_ITEMS,
    autoGrowTextarea: autoGrowTextarea,
    createMatcher: createMatcher,
    runInsert: runInsert,
    renderToolbarHtml: renderToolbarHtml,
    inspectMathErrors: inspectMathErrors,
    jumpToText: jumpToText,
    mount: mount
  };
})();
