(function () {
  var cfg = { macros: {}, symbolOrigins: {}, acConventions: [], activeThread: "", csrf: "", liveSync: false, swarmPoll: false, settingsJsUrl: "" };
  var cfgEl = document.getElementById("autocrank-shell-config");
  if (cfgEl) {
    try {
      var p = JSON.parse(cfgEl.textContent || "{}");
      if (p && typeof p === "object") {
        cfg.macros = (p.macros && typeof p.macros === "object") ? p.macros : {};
        cfg.symbolOrigins = (p.symbolOrigins && typeof p.symbolOrigins === "object") ? p.symbolOrigins : {};
        cfg.acConventions = Array.isArray(p.acConventions) ? p.acConventions : [];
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

var NOTATION_MODE_KEY = "autocrank_notation_mode";
var notationMode = "compact";
try {
  if (localStorage.getItem(NOTATION_MODE_KEY) === "expanded") notationMode = "expanded";
} catch (_) {}

var symRegistry = Object.create(null);
var symSigToId = Object.create(null);
var symSeq = 0;

function genRenderNonce() {
  try {
    if (window.crypto && typeof window.crypto.getRandomValues === "function") {
      var arr = new Uint8Array(8);
      window.crypto.getRandomValues(arr);
      var hex = "";
      for (var i = 0; i < arr.length; i++) hex += arr[i].toString(16).padStart(2, "0");
      return hex;
    }
  } catch (_) {}
  return Math.random().toString(36).slice(2) + Date.now().toString(36);
}

var UNSAFE_WRAP_BODY_RE = /[&%]|\\\\|\\(limits|nolimits|left|right|big|Big|bigg|Bigg|bigl|bigr|Bigl|Bigr|biggl|biggr|Biggl|Biggr|mathbin|mathrel|mathop|operatorname\*|sum|prod|int|oint|lim|limsup|liminf|sup|inf|max|min|det|Pr|gcd|bigoplus|bigotimes|bigcup|bigcap|bigsqcup|coprod)(?![A-Za-z])/;
var BARE_DELIM_RE = /^(\||\\\||\(|\)|\[|\]|\\\{|\\\}|\\(langle|rangle|lvert|rvert|lVert|rVert|lfloor|rfloor|lceil|rceil))$/;
var BARE_PREFIX_RE = /^\\(mathcal|mathbb|mathfrak|mathrm|mathbf|mathit|mathsf|mathtt|mathscr|operatorname|text|textbf|textit|textrm|hat|tilde|bar|vec|dot|ddot|overline|underline|widehat|widetilde|sqrt|not)$/;

function isSafeToWrapMacro(body) {
  var s = String(body || "").trim();
  if (!s) return false;
  if (UNSAFE_WRAP_BODY_RE.test(s)) return false;
  if (BARE_DELIM_RE.test(s)) return false;
  if (BARE_PREFIX_RE.test(s)) return false;
  return true;
}

function registerSymEntry(cmd, entry) {
  var hasExp = !!(entry && entry.expanded_tex);
  var sig = cmd + "\0" + (entry.key || "") + "\0" + (entry.expanded_tex || "") + "\0" + (entry.scope || "") + "\0" + (entry.definition || "");
  if (Object.prototype.hasOwnProperty.call(symSigToId, sig)) return symSigToId[sig];
  var id = (hasExp ? "e" : "d") + String(symSeq++);
  symSigToId[sig] = id;
  symRegistry[id] = { cmd: cmd, entry: entry };
  return id;
}

function scanTexCommands(rawTex) {
  var found = Object.create(null);
  var lines = String(rawTex || "").split(/\r?\n/);
  for (var li = 0; li < lines.length; li++) {
    var line = lines[li];
    for (var i = 0; i < line.length; i++) {
      var ch = line.charAt(i);
      if (ch === "%") break;
      if (ch === "\\") {
        var next = line.charAt(i + 1);
        if (!next) break;
        if (/[A-Za-z]/.test(next)) {
          var j = i + 1;
          while (j < line.length && /[A-Za-z]/.test(line.charAt(j))) j++;
          found[line.slice(i, j)] = true;
          i = j - 1;
        } else {
          i++;
        }
      }
    }
  }
  return found;
}

function buildKatexConfig(baseMacros, extraOrigins, opts) {
  var wrap = !(opts && opts.wrap === false);
  var mode = (opts && opts.mode) || notationMode;
  var skipCmd = (opts && opts.skipCmd) || "";
  var globalMacros = (window.Autocrank && window.Autocrank.macros) || {};
  var globalOrigins = (window.Autocrank && window.Autocrank.shellConfig && window.Autocrank.shellConfig.symbolOrigins) || {};
  var origins = Object.assign({}, globalOrigins, extraOrigins || {});
  var macros = Object.assign({}, baseMacros || {});
  var nonce = wrap ? genRenderNonce() : "";
  var usedWrap = false;
  var cmdKeys = Object.keys(origins);
  for (var i = 0; i < cmdKeys.length; i++) {
    var cmd = cmdKeys[i];
    var entry = origins[cmd];
    if (!entry || typeof entry !== "object") continue;
    if (cmd === skipCmd) {
      delete macros[cmd];
      continue;
    }
    var fromExtra = !!(extraOrigins && Object.prototype.hasOwnProperty.call(extraOrigins, cmd));
    var hasBase = !!(baseMacros && Object.prototype.hasOwnProperty.call(baseMacros, cmd));
    var baseVal = hasBase ? baseMacros[cmd] : undefined;
    if (!fromExtra && (!hasBase || baseVal !== globalMacros[cmd])) continue;
    var activeBody = (mode === "expanded" && entry.expanded_tex) ? entry.expanded_tex : (baseVal || entry.tex || "");
    if (!activeBody) continue;
    if (wrap && isSafeToWrapMacro(activeBody)) {
      var sid = registerSymEntry(cmd, entry);
      macros[cmd] = "{\\htmlData{ac-sym=" + sid + ",ac-n=" + nonce + "}{" + activeBody + "}}";
      usedWrap = true;
    } else {
      macros[cmd] = activeBody;
    }
  }
  var trustOpt = false;
  var strictOpt = "warn";
  if (usedWrap) {
    trustOpt = function (ctx) {
      if (!ctx || ctx.command !== "\\htmlData" || !ctx.attributes) return false;
      var attrs = ctx.attributes;
      var ks = Object.keys(attrs);
      if (ks.length !== 2) return false;
      if (!Object.prototype.hasOwnProperty.call(attrs, "data-ac-n") || !Object.prototype.hasOwnProperty.call(attrs, "data-ac-sym")) return false;
      return attrs["data-ac-n"] === nonce && Object.prototype.hasOwnProperty.call(symRegistry, attrs["data-ac-sym"]);
    };
    strictOpt = function (code) { return code === "htmlExtension" ? "ignore" : "warn"; };
  }
  return { macros: macros, trust: trustOpt, strict: strictOpt, usedWrap: usedWrap, origins: origins };
}
window.Autocrank.buildKatexConfig = buildKatexConfig;

function readScopeMacros(el) {
  var sc = el && el.querySelector(':scope > script[data-katex-macros="1"]');
  if (!sc) return null;
  try { var p = JSON.parse(sc.textContent || "{}"); return p && typeof p === "object" ? p : null; } catch (_) { return null; }
}

function resolveAncestorMathContext(el) {
  var scopeMacros = null, inheritedMacros = null, inheritedOrigins = null;
  for (var anc = el; anc; anc = anc.parentElement) {
    if (!inheritedMacros && anc._acExtraMacros) inheritedMacros = anc._acExtraMacros;
    if (!inheritedOrigins && anc._acExtraOrigins) inheritedOrigins = anc._acExtraOrigins;
    if (!scopeMacros && anc.classList && anc.classList.contains("katex-macro-scope")) {
      scopeMacros = readScopeMacros(anc);
    }
  }
  return {
    baseMacros: Object.assign({}, scopeMacros || window.Autocrank.macros || {}, inheritedMacros || {}),
    extraOrigins: inheritedOrigins
  };
}

function stampAndRecoverRenderedMath(target, baseMacros, extraOrigins, usedWrap) {
  if (!target || !target.querySelectorAll) return;
  var topNodes = target.querySelectorAll(".katex-display, .katex");
  for (var i = 0; i < topNodes.length; i++) {
    var el = topNodes[i];
    if (el.hasAttribute("data-ac-tex")) continue;
    if (el.closest && el.closest(".ac-cd-wrap")) continue;
    if (el.classList.contains("katex") && el.closest && el.closest(".katex-display")) continue;
    var ann = el.querySelector('annotation[encoding="application/x-tex"]');
    if (!ann) continue;
    el.setAttribute("data-ac-tex", ann.textContent || "");
    el.setAttribute("data-ac-display", el.classList.contains("katex-display") ? "1" : "0");
  }
  var errNodes = target.querySelectorAll(".katex-error");
  for (var j = 0; j < errNodes.length; j++) {
    var errEl = errNodes[j];
    if (errEl.closest && errEl.closest(".ac-cd-wrap")) continue;
    var host = (errEl.parentElement && errEl.parentElement.classList && errEl.parentElement.classList.contains("katex-display"))
      ? errEl.parentElement : errEl;
    var rawTex = host.getAttribute("data-ac-tex") || errEl.textContent || "";
    var isDisp = host.classList.contains("katex-display");
    if (usedWrap && window.katex && typeof window.katex.render === "function") {
      try {
        var plain = buildKatexConfig(baseMacros, extraOrigins, { wrap: false });
        var scratch = document.createElement("span");
        window.katex.render(rawTex, scratch, {
          macros: plain.macros, displayMode: isDisp, trust: false, maxSize: 20, maxExpand: 500, throwOnError: true
        });
        if (scratch.firstElementChild) {
          scratch.firstElementChild.setAttribute("data-ac-tex", rawTex);
          scratch.firstElementChild.setAttribute("data-ac-display", isDisp ? "1" : "0");
          host.replaceWith(scratch.firstElementChild);
          continue;
        }
      } catch (_) {}
    }
    host.setAttribute("data-ac-tex", rawTex);
    host.setAttribute("data-ac-display", isDisp ? "1" : "0");
  }
}

function isInsideClosedDetailsBody(node) {
  var det = node && node.closest && node.closest("details:not([open])");
  if (!det) return false;
  var sum = node.closest && node.closest("summary");
  return !(sum && sum.parentElement === det);
}

function isFixedCompactNode(el) {
  return !!(el && el.closest && el.closest('[data-ac-notation-fixed="compact"]'));
}

function markExpandableFocusable(root) {
  if (!root || !root.querySelectorAll) return;
  var spans = root.querySelectorAll('.katex [data-ac-sym^="e"]');
  for (var i = 0; i < spans.length; i++) {
    if (!spans[i].hasAttribute("tabindex")) spans[i].setAttribute("tabindex", "0");
  }
}

function renderAutocrankMath(root, extraMacros, extraOrigins) {
  if (typeof window.renderMathInElement !== "function") return;
  var target = root || document.body;
  if (!target) return;
  var txt = target.textContent || "";
  var isScope = !!(target.classList && target.classList.contains("katex-macro-scope"));
  var scopeMacros = isScope ? readScopeMacros(target) : null;
  var inheritedMacros = null;
  var inheritedOrigins = null;
  for (var anc = target; anc; anc = anc.parentElement) {
    if (!inheritedMacros && anc._acExtraMacros) inheritedMacros = anc._acExtraMacros;
    if (!inheritedOrigins && anc._acExtraOrigins) inheritedOrigins = anc._acExtraOrigins;
  }
  var baseMacros = Object.assign({}, scopeMacros || window.Autocrank.macros || {}, inheritedMacros || {}, extraMacros || {});
  var mergedOrigins = (inheritedOrigins || extraOrigins) ? Object.assign({}, inheritedOrigins || {}, extraOrigins || {}) : null;
  if (txt.indexOf("$") === -1 && txt.indexOf("\\") === -1) {
    if (typeof window.Autocrank.renderDiagrams === "function") {
      try { window.Autocrank.renderDiagrams(target, baseMacros, mergedOrigins); } catch (_) {}
    }
    if (!isScope) {
      try {
        document.dispatchEvent(new CustomEvent("autocrank:math-rendered", { detail: { target: target } }));
      } catch (_) {}
    }
    return;
  }
  var kCfg = buildKatexConfig(baseMacros, mergedOrigins, { wrap: true });
  var compactCfg = null;
  var plainCfg = null;
  var plainCompactCfg = null;
  var skippedDetails = [];
  if (target.querySelectorAll) {
    target.querySelectorAll("details:not([open])").forEach(function (d) {
      if (d === target) return;
      for (var c = d.firstElementChild; c; c = c.nextElementSibling) {
        if (c.tagName !== "SUMMARY" && !c.classList.contains("ac-math-skip")) { c.classList.add("ac-math-skip"); skippedDetails.push(c); }
      }
    });
  }
  var origKatexRender = window.katex && typeof window.katex.render === "function" ? window.katex.render : null;
  if (origKatexRender) {
    window.katex.render = function (tex, el, opts) {
      var isDisp = !!(opts && opts.displayMode);
      var fixedCompact = isFixedCompactNode(el);
      var activeCfg = kCfg;
      if (fixedCompact) {
        if (!compactCfg) compactCfg = buildKatexConfig(baseMacros, mergedOrigins, { wrap: true, mode: "compact" });
        activeCfg = compactCfg;
      }
      var ok = false;
      if (activeCfg.usedWrap) {
        try {
          origKatexRender.call(window.katex, tex, el, Object.assign({}, opts, {
            macros: activeCfg.macros, trust: activeCfg.trust, strict: activeCfg.strict, throwOnError: true
          }));
          ok = true;
        } catch (_) {}
      }
      if (!ok) {
        if (activeCfg.usedWrap || fixedCompact) {
          var pCfg = fixedCompact
            ? (plainCompactCfg || (plainCompactCfg = buildKatexConfig(baseMacros, mergedOrigins, { wrap: false, mode: "compact" })))
            : (plainCfg || (plainCfg = buildKatexConfig(baseMacros, mergedOrigins, { wrap: false })));
          origKatexRender.call(window.katex, tex, el, Object.assign({}, opts, {
            macros: pCfg.macros, trust: false, strict: "warn", throwOnError: false
          }));
        } else {
          origKatexRender.call(window.katex, tex, el, opts);
        }
      }
      if (el && el.firstElementChild) {
        el.firstElementChild.setAttribute("data-ac-tex", tex);
        el.firstElementChild.setAttribute("data-ac-display", isDisp ? "1" : "0");
      }
    };
  }
  try {
    window.renderMathInElement(target, {
      delimiters: txt.indexOf("\\begin{") === -1 ? KATEX_DELIMS_FAST : KATEX_DELIMS_FULL,
      ignoredClasses: ["diff-view", "sync-diff-code", "lib-tex-diff"].concat(isScope ? ["ac-math-skip", "katex"] : ["ac-math-skip", "katex", "katex-macro-scope"]),
      macros: kCfg.macros, trust: kCfg.trust, strict: kCfg.strict, maxSize: 20, maxExpand: 500, throwOnError: false, errorColor: "var(--error)"
    });
  } catch (_) {} finally {
    if (origKatexRender) window.katex.render = origKatexRender;
  }
  stampAndRecoverRenderedMath(target, baseMacros, mergedOrigins, false);
  markExpandableFocusable(target);
  if (typeof window.Autocrank.renderDiagrams === "function") {
    try { window.Autocrank.renderDiagrams(target, baseMacros, mergedOrigins); } catch (_) {}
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

function rerenderFormulaNode(node) {
  if (!window.katex || typeof window.katex.render !== "function") return;
  if (!node || !node.parentNode) return;
  if (node.closest && (node.closest(".ac-cd-wrap") || node.closest(".ac-sym-pop"))) return;
  if (isFixedCompactNode(node)) return;
  var tex = node.getAttribute("data-ac-tex");
  if (tex === null) return;
  var isDisp = node.getAttribute("data-ac-display") === "1";
  var ctx = resolveAncestorMathContext(node);
  var scratch = document.createElement("span");
  var rendered = false;
  try {
    var cfg = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: true });
    window.katex.render(tex, scratch, {
      macros: cfg.macros, displayMode: isDisp, trust: cfg.trust, strict: cfg.strict, maxSize: 20, maxExpand: 500, throwOnError: true
    });
    rendered = !!scratch.firstElementChild;
  } catch (_) {}
  if (!rendered) {
    try {
      scratch.innerHTML = "";
      var plain = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: false });
      window.katex.render(tex, scratch, {
        macros: plain.macros, displayMode: isDisp, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false, errorColor: "var(--error)"
      });
      rendered = !!scratch.firstElementChild;
    } catch (_) {}
  }
  if (rendered && scratch.firstElementChild) {
    scratch.firstElementChild.setAttribute("data-ac-tex", tex);
    scratch.firstElementChild.setAttribute("data-ac-display", isDisp ? "1" : "0");
    markExpandableFocusable(scratch);
    node.replaceWith(scratch.firstElementChild);
  }
}

function rerenderMathIn(root) {
  var host = root || document.body;
  if (!host || !host.querySelectorAll) return;
  var nodes = Array.from(host.querySelectorAll("[data-ac-tex]"));
  for (var i = 0; i < nodes.length; i++) {
    if (isInsideClosedDetailsBody(nodes[i])) continue;
    rerenderFormulaNode(nodes[i]);
  }
  if (typeof window.Autocrank.relayoutDiagrams === "function") {
    try { window.Autocrank.relayoutDiagrams(host); } catch (_) {}
  }
}
window.Autocrank.rerenderMathIn = rerenderMathIn;

function syncNotationToggles() {
  document.documentElement.setAttribute("data-notation-mode", notationMode);
  var isExp = notationMode === "expanded";
  document.querySelectorAll("[data-ac-notation-toggle]").forEach(function (btn) {
    btn.setAttribute("aria-pressed", isExp ? "true" : "false");
    btn.classList.toggle("is-expanded", isExp);
    var lbl = btn.querySelector(".notation-label");
    if (lbl) lbl.textContent = isExp ? "Expanded" : "Compact";
  });
}
window.Autocrank.syncNotationToggles = syncNotationToggles;

function setNotationMode(nextMode, persist) {
  notationMode = nextMode === "expanded" ? "expanded" : "compact";
  if (persist !== false) {
    try { localStorage.setItem(NOTATION_MODE_KEY, notationMode); } catch (_) {}
  }
  syncNotationToggles();
  var openPop = document.querySelector(".ac-sym-pop");
  if (openPop) openPop.hidden = true;
  document.querySelectorAll("details:not([open])").forEach(function (d) {
    if (d.dataset) d.dataset.acMathStale = "1";
  });
  rerenderMathIn(document.body);
  try {
    document.dispatchEvent(new CustomEvent("autocrank:notation-mode-changed", { detail: { mode: notationMode } }));
    document.dispatchEvent(new CustomEvent("autocrank:math-rendered", { detail: { target: document.body, notationMode: notationMode } }));
  } catch (_) {}
}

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
  if (e.key === "Escape") {
    if (typeof window.Autocrank.dismissSymPop === "function" && window.Autocrank.dismissSymPop()) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
  }
  var isShiftE = e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && (e.code === "KeyE" || (e.key && e.key.toLowerCase() === "e"));
  if (!e.ctrlKey && !e.metaKey && !e.altKey && (e.key === "[" || e.key === "]" || isShiftE)) {
    var t = e.target;
    var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable)) {
      return;
    }
    if (isShiftE) {
      if (document.querySelector("[data-ac-notation-toggle]")) {
        e.preventDefault();
        setNotationMode(notationMode === "expanded" ? "compact" : "expanded", true);
      }
      return;
    }
    var openDlg2 = document.querySelector("dialog[open]");
    if (openDlg2) return;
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
  if (d.dataset && d.dataset.acMathStale === "1") {
    delete d.dataset.acMathStale;
    var staleNodes = Array.from(d.querySelectorAll("[data-ac-tex]"));
    for (var si = 0; si < staleNodes.length; si++) {
      if (!isInsideClosedDetailsBody(staleNodes[si])) rerenderFormulaNode(staleNodes[si]);
    }
    if (typeof window.Autocrank.relayoutDiagrams === "function") {
      try { window.Autocrank.relayoutDiagrams(d); } catch (_) {}
    }
  } else if (d.querySelector && d.querySelector('[data-cd-needs-layout="1"]')) {
    if (typeof window.Autocrank.relayoutDiagrams === "function") {
      try { window.Autocrank.relayoutDiagrams(d); } catch (_) {}
    }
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
  var popStack = [];
  var popFullExpand = false;
  var popPinned = false;
  var popPreferredSide = null;
  var popAnchorEl = null;
  var popLastEv = null;
  var popContext = null;

  function hideSymPop() {
    if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
    popPinned = false;
    popPreferredSide = null;
    popStack = [];
    popAnchorEl = null;
    if (symPop) {
      symPop.classList.remove("is-pinned");
      symPop.hidden = true;
    }
  }

  function scheduleHideSymPop() {
    if (popPinned) return;
    if (symHideTimer) clearTimeout(symHideTimer);
    symHideTimer = setTimeout(function () {
      if (!popPinned) hideSymPop();
    }, 220);
  }

  window.Autocrank.dismissSymPop = function () {
    if (symPop && !symPop.hidden) {
      hideSymPop();
      return true;
    }
    return false;
  };

  function ensureSymPop() {
    if (!symPop) {
      symPop = document.createElement("div");
      symPop.className = "ac-sym-pop";
      symPop.setAttribute("role", "dialog");
      symPop.setAttribute("aria-label", "Symbol definition");
      symPop.hidden = true;
      symPop.addEventListener("mouseenter", function () {
        if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
      });
      symPop.addEventListener("mouseleave", function () {
        scheduleHideSymPop();
      });
      document.body.appendChild(symPop);
    }
    return symPop;
  }

  function fallbackEsc(s) {
    return String(s || "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function pickAnchorRect(el, ev) {
    if (el && typeof el.getClientRects === "function" && ev && typeof ev.clientX === "number" && typeof ev.clientY === "number") {
      var rects = el.getClientRects();
      if (rects && rects.length > 1) {
        for (var i = 0; i < rects.length; i++) {
          var rc = rects[i];
          if (ev.clientY >= rc.top - 4 && ev.clientY <= rc.bottom + 4 && ev.clientX >= rc.left - 8 && ev.clientX <= rc.right + 8) {
            return rc;
          }
        }
        return rects[0];
      }
    }
    return el.getBoundingClientRect();
  }

  function positionSymPop(el, pop, ev, lockSide) {
    var r = pickAnchorRect(el, ev);
    var vw = window.innerWidth || 1280;
    var vh = window.innerHeight || 800;
    pop.style.left = "0px";
    pop.style.top = "0px";
    var pr = pop.getBoundingClientRect();
    var pw = Math.max(180, Math.min(pr.width || 320, vw - 20));
    var ph = Math.max(48, pr.height || 120);
    var anchorX = (r.width > 360 && ev && typeof ev.clientX === "number") ? (ev.clientX - 24) : r.left;
    var aboveTop = r.top - ph - 6;
    var belowTop = r.bottom + 6;
    var side = lockSide && popPreferredSide ? popPreferredSide : null;
    if (!side) {
      if (aboveTop >= 12) side = "above";
      else if (belowTop + ph <= vh - 10) side = "below";
      else side = (r.top > vh - r.bottom) ? "above" : "below";
      popPreferredSide = side;
    }
    var left = Math.max(10, Math.min(anchorX, vw - pw - 10));
    var top = side === "above" ? Math.max(10, aboveTop) : Math.min(vh - ph - 10, belowTop);
    pop.style.left = Math.round(left) + "px";
    pop.style.top = Math.round(Math.max(10, top)) + "px";
  }

  function conventionsHrefForEntry(entry) {
    if (!entry || !entry.key) return "";
    var anchor = (entry.scope === "shared" ? "shared-conv-" : "conv-") + encodeURIComponent(entry.key);
    var thread = entry.thread || (window.Autocrank.shellConfig && window.Autocrank.shellConfig.activeThread) || "";
    if (!thread) return "";
    var isStatic = document.body && document.body.getAttribute("data-static-export") === "1";
    if (isStatic) {
      var sel = document.querySelector('select[data-switch-thread="1"]');
      var pref = (sel && sel.getAttribute("data-static-prefix")) || "";
      return pref + "t/" + encodeURIComponent(thread) + "/ledger/index.html#" + anchor;
    }
    return "/t/" + encodeURIComponent(thread) + "/ledger#" + anchor;
  }

  function substitutePlaceholders(tex) {
    var s = String(tex || ""), out = "";
    for (var i = 0; i < s.length; i++) {
      if (s.charAt(i) === "\\" && i + 1 < s.length) {
        out += s.slice(i, i + 2);
        i++;
      } else if (s.charAt(i) === "#" && i + 1 < s.length && s.charAt(i + 1) === "#") {
        out += "##";
        i++;
      } else if (s.charAt(i) === "#" && i + 1 < s.length && /[1-9]/.test(s.charAt(i + 1))) {
        out += "{\\bullet}";
        i++;
      } else {
        out += s.charAt(i);
      }
    }
    return out;
  }

  function hasNestedExpandable(expandedTex, selfCmd, origins) {
    if (!expandedTex) return false;
    var cmds = scanTexCommands(expandedTex);
    var ks = Object.keys(cmds);
    for (var i = 0; i < ks.length; i++) {
      var c = ks[i];
      if (c === selfCmd) continue;
      if (origins[c] && origins[c].expanded_tex) return true;
    }
    return false;
  }

  function collectEnclosingSymStack(symSpan) {
    var chain = [];
    var seen = Object.create(null);
    for (var cur = symSpan; cur; cur = cur.parentElement && cur.parentElement.closest("[data-ac-sym]")) {
      var sid = cur.getAttribute("data-ac-sym");
      var hit = sid && symRegistry[sid];
      if (hit && !seen[hit.cmd]) {
        seen[hit.cmd] = true;
        chain.unshift(hit);
      }
      if (!cur.parentElement || cur.parentElement.classList.contains("katex")) break;
    }
    return chain;
  }

  function renderCompactGlyphInto(el, entry, ctx) {
    if (!el || !entry || !entry.tex || !window.katex || typeof window.katex.render !== "function") return;
    try {
      var plain = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: false, mode: "compact" });
      window.katex.render(substitutePlaceholders(entry.tex), el, {
        macros: plain.macros, displayMode: false, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false
      });
    } catch (_) {}
  }

  function renderSymPopEntry(pop, item, lockSide) {
    var esc = (window.Autocrank.dom && window.Autocrank.dom.esc) || fallbackEsc;
    var cmd = item.cmd;
    var entry = item.entry;
    var ctx = popContext || { baseMacros: window.Autocrank.macros || {}, extraOrigins: null };
    var origins = Object.assign({}, (window.Autocrank.shellConfig && window.Autocrank.shellConfig.symbolOrigins) || {}, ctx.extraOrigins || {});
    var nested = hasNestedExpandable(entry.expanded_tex, cmd, origins);

    var crumbsHtml = "";
    if (popStack.length > 1) {
      crumbsHtml = '<div class="ac-sym-pop-crumbs">' + popStack.map(function (st, idx) {
        if (idx === popStack.length - 1) return '<span class="mono">' + esc(st.cmd) + "</span>";
        return '<button type="button" class="ac-sym-pop-crumb mono" data-pop-crumb="' + idx + '">' + esc(st.cmd) + "</button> &rsaquo; ";
      }).join("") + "</div>";
    }

    var segHtml = nested
      ? '<span class="ac-sym-pop-seg" role="group" aria-label="Expansion depth">'
        + '<button type="button" class="ac-sym-pop-seg-btn' + (!popFullExpand ? " is-on" : "") + '" data-pop-depth="one">1-step</button>'
        + '<button type="button" class="ac-sym-pop-seg-btn' + (popFullExpand ? " is-on" : "") + '" data-pop-depth="full">Full</button>'
        + "</span>"
      : "";
    var closeHtml = popPinned
      ? '<button type="button" class="ac-sym-pop-close" data-pop-close="1" aria-label="Close popover">&times;</button>'
      : "";
    var showCmdInHead = popStack.length <= 1;
    var headHtml = '<div class="ac-sym-pop-head">'
      + (entry.tex ? '<span class="ac-sym-pop-glyph"></span>' : "")
      + (showCmdInHead ? ('<span class="ac-sym-pop-cmd mono">' + esc(cmd) + "</span>") : "")
      + (entry.origin ? (' <span class="xs muted mono">(' + esc(entry.origin) + ")</span>") : "")
      + segHtml + closeHtml
      + "</div>";

    var expHtml = entry.expanded_tex ? '<div class="ac-sym-pop-exp"></div>' : "";
    var defHtml = entry.definition_html
      ? ('<div class="ac-sym-pop-def">' + entry.definition_html + "</div>")
      : (entry.definition ? ('<div class="ac-sym-pop-def">' + esc(entry.definition) + "</div>") : "");
    var href = conventionsHrefForEntry(entry);
    var footHtml = href
      ? ('<div class="ac-sym-pop-foot small muted"><a href="' + esc(href) + '">Conventions &rarr;</a></div>')
      : "";

    pop.classList.toggle("is-pinned", popPinned);
    pop.innerHTML = crumbsHtml + headHtml + expHtml + defHtml + footHtml;
    renderCompactGlyphInto(pop.querySelector(".ac-sym-pop-glyph"), entry, ctx);

    if (entry.expanded_tex && window.katex && typeof window.katex.render === "function") {
      var expEl = pop.querySelector(".ac-sym-pop-exp");
      if (expEl) {
        var previewTex = substitutePlaceholders(entry.expanded_tex);
        var expMode = popFullExpand ? "expanded" : "compact";
        var ok = false;
        try {
          var cfg = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: !popFullExpand, mode: expMode, skipCmd: cmd });
          window.katex.render(previewTex, expEl, {
            macros: cfg.macros, displayMode: false, trust: cfg.trust, strict: cfg.strict, maxSize: 20, maxExpand: 500, throwOnError: true
          });
          ok = true;
        } catch (_) {}
        if (!ok) {
          try {
            var plain = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: false, mode: expMode, skipCmd: cmd });
            window.katex.render(previewTex, expEl, {
              macros: plain.macros, displayMode: false, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false, errorColor: "var(--error)"
            });
          } catch (_) {
            expEl.textContent = entry.expanded_tex;
          }
        }
      }
    }

    var defEl = pop.querySelector(".ac-sym-pop-def");
    if (defEl && typeof window.renderMathInElement === "function") {
      try {
        var dPlain = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: false, mode: "compact", skipCmd: cmd });
        window.renderMathInElement(defEl, {
          delimiters: KATEX_DELIMS_FAST, macros: dPlain.macros, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false
        });
      } catch (_) {}
    }

    pop.hidden = false;
    if (popAnchorEl) positionSymPop(popAnchorEl, pop, popLastEv, lockSide);
  }

  function openSymPopForSpan(symSpan, ev, pin) {
    var stack = collectEnclosingSymStack(symSpan);
    if (!stack.length) return false;
    if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
    var popSym = ensureSymPop();
    var dlgHost0 = symSpan.closest && symSpan.closest("dialog[open]");
    var wantParent0 = dlgHost0 || document.body;
    if (popSym.parentNode !== wantParent0) wantParent0.appendChild(popSym);
    popStack = stack;
    popFullExpand = false;
    popPinned = !!pin;
    popPreferredSide = null;
    popAnchorEl = symSpan;
    popLastEv = ev;
    popContext = resolveAncestorMathContext(symSpan);
    renderSymPopEntry(popSym, stack[stack.length - 1], false);
    return true;
  }

  syncNotationToggles();

  document.addEventListener("autocrank:notation-mode-changed", function () {
    hideSymPop();
  });

  document.addEventListener("click", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    var notToggle = t.closest("[data-ac-notation-toggle]");
    if (notToggle) {
      ev.preventDefault();
      setNotationMode(notationMode === "expanded" ? "compact" : "expanded", true);
      return;
    }
    if (symPop && !symPop.hidden && t.closest(".ac-sym-pop")) {
      if (t.closest("[data-pop-close]")) {
        ev.preventDefault();
        hideSymPop();
        return;
      }
      var depthBtn = t.closest("[data-pop-depth]");
      if (depthBtn && popStack.length) {
        ev.preventDefault();
        popFullExpand = depthBtn.getAttribute("data-pop-depth") === "full";
        renderSymPopEntry(symPop, popStack[popStack.length - 1], true);
        return;
      }
      var crumbBtn = t.closest("[data-pop-crumb]");
      if (crumbBtn) {
        ev.preventDefault();
        var idx = parseInt(crumbBtn.getAttribute("data-pop-crumb") || "0", 10);
        if (idx >= 0 && idx < popStack.length) {
          popStack = popStack.slice(0, idx + 1);
          popFullExpand = false;
          renderSymPopEntry(symPop, popStack[popStack.length - 1], true);
        }
        return;
      }
      var nestedSym = t.closest("[data-ac-sym]");
      if (nestedSym) {
        var sid = nestedSym.getAttribute("data-ac-sym");
        var hit = sid && symRegistry[sid];
        if (hit && popStack.length < 8) {
          ev.preventDefault();
          popStack.push(hit);
          popFullExpand = false;
          renderSymPopEntry(symPop, hit, true);
        }
      }
      return;
    }
    var clickedSym = t.closest('.katex [data-ac-sym^="e"]');
    if (clickedSym) {
      ev.preventDefault();
      openSymPopForSpan(clickedSym, ev, true);
      return;
    }
    if (symPop && !symPop.hidden) {
      hideSymPop();
    }
  });

  document.addEventListener("focusin", function (ev) {
    var t = ev.target;
    if (!t || !t.matches || !t.matches('.katex [data-ac-sym^="e"]')) return;
    if (popPinned) return;
    openSymPopForSpan(t, null, false);
  });

  document.addEventListener("mouseover", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    if (t.closest(".ac-sym-pop")) return;
    if (popPinned) return;
    var esc = (window.Autocrank.dom && window.Autocrank.dom.esc) || fallbackEsc;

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
        popStack = [];
        popPreferredSide = null;
        popAnchorEl = spoolA;
        popLastEv = ev;
        pop.innerHTML = '<div class="mono small muted">' + esc(d.ref) + " &middot; " + esc(d.kind || "spool") + "</div>"
          + '<div class="ac-sym-pop-title">' + esc(d.title || d.ref) + "</div>"
          + (d.statement_html ? ('<div class="ac-sym-pop-body">' + d.statement_html + "</div>") : "")
          + '<div class="small muted"><a href="/library/' + esc(d.ref) + '">Open in Library &rarr;</a></div>';
        pop.hidden = false;
        positionSymPop(spoolA, pop, ev, false);
        if (typeof window.Autocrank.renderMath === "function") {
          var spoolMacros = {};
          var syms = (d && d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
          syms.forEach(function (s) { if (s && s.stem && s.tex) spoolMacros["\\" + s.stem] = s.tex; });
          window.Autocrank.renderMath(pop, spoolMacros);
          positionSymPop(spoolA, pop, ev, true);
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

    var symSpan = t.closest(".katex [data-ac-sym]");
    if (symSpan) {
      openSymPopForSpan(symSpan, ev, false);
      return;
    }

    var kEl = t.closest(".katex");
    if (kEl) {
      // Do not overwrite an active per-glyph popover when crossing punctuation inside a wrapped formula.
      if (kEl.querySelector && kEl.querySelector("[data-ac-sym]")) return;
      var ctx = resolveAncestorMathContext(kEl);
      var globalMacros = window.Autocrank.macros || {};
      var origins = Object.assign({}, (window.Autocrank.shellConfig && window.Autocrank.shellConfig.symbolOrigins) || {}, ctx.extraOrigins || {});
      var keys = Object.keys(origins);
      if (!keys.length) return;
      var ann = kEl.querySelector('annotation[encoding="application/x-tex"]');
      if (!ann) return;
      var cmds = scanTexCommands(ann.textContent || "");
      var matched = [];
      for (var i = 0; i < keys.length; i++) {
        var cmd = keys[i];
        var entry = origins[cmd];
        if (!entry || typeof entry !== "object") continue;
        var fromExtra = !!(ctx.extraOrigins && Object.prototype.hasOwnProperty.call(ctx.extraOrigins, cmd));
        var hasBase = !!(ctx.baseMacros && Object.prototype.hasOwnProperty.call(ctx.baseMacros, cmd));
        if (!fromExtra && (!hasBase || ctx.baseMacros[cmd] !== globalMacros[cmd])) continue;
        if (cmds[cmd]) matched.push({ cmd: cmd, entry: entry });
      }
      if (!matched.length) return;
      if (symHideTimer) { clearTimeout(symHideTimer); symHideTimer = null; }
      var pop2 = ensureSymPop();
      var dlgHost = kEl.closest && kEl.closest("dialog[open]");
      var wantParent = dlgHost || document.body;
      if (pop2.parentNode !== wantParent) wantParent.appendChild(pop2);
      if (matched.length === 1) {
        popStack = [matched[0]];
        popFullExpand = false;
        popPreferredSide = null;
        popAnchorEl = kEl;
        popLastEv = ev;
        popContext = ctx;
        renderSymPopEntry(pop2, matched[0], false);
        return;
      }
      popStack = [];
      popPreferredSide = null;
      popAnchorEl = kEl;
      popLastEv = ev;
      popContext = ctx;
      pop2.innerHTML = matched.slice(0, 4).map(function (m) {
        var e = m.entry;
        return '<div class="ac-sym-pop-row">'
          + '<span class="mono">' + esc(m.cmd) + "</span> "
          + (e.expanded_tex ? ('<span class="ac-sym-pop-exp" data-row-exp="' + esc(e.expanded_tex) + '"></span> ') : "")
          + (e.definition_html ? ('<span class="ac-sym-pop-def">' + e.definition_html + "</span>") : ('<span>' + esc(e.definition || e.tex) + "</span>"))
          + (e.origin ? (' <span class="mono small muted">(' + esc(e.origin) + ")</span>") : "")
          + "</div>";
      }).join("");
      var plainRow = buildKatexConfig(ctx.baseMacros, ctx.extraOrigins, { wrap: false, mode: "compact" });
      if (window.katex && typeof window.katex.render === "function") {
        pop2.querySelectorAll("[data-row-exp]").forEach(function (el) {
          var rawE = el.getAttribute("data-row-exp") || "";
          try {
            window.katex.render(substitutePlaceholders(rawE), el, {
              macros: plainRow.macros, displayMode: false, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false
            });
          } catch (_) { el.textContent = rawE; }
        });
      }
      if (typeof window.renderMathInElement === "function") {
        pop2.querySelectorAll(".ac-sym-pop-def").forEach(function (defEl) {
          try {
            window.renderMathInElement(defEl, {
              delimiters: KATEX_DELIMS_FAST, macros: plainRow.macros, trust: false, maxSize: 20, maxExpand: 500, throwOnError: false
            });
          } catch (_) {}
        });
      }
      pop2.hidden = false;
      positionSymPop(kEl, pop2, ev, false);
    }
  });

  document.addEventListener("mouseout", function (ev) {
    if (!symPop || symPop.hidden || popPinned) return;
    var rel = ev.relatedTarget;
    if (rel && (rel === symPop || (symPop.contains && symPop.contains(rel)))) return;
    if (ev.target && ev.target.closest && (ev.target.closest(".katex") || ev.target.closest("a.wikilink[data-spool-ref]"))) {
      scheduleHideSymPop();
    }
  });
});
