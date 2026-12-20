// Strict-metric, color/background-only Markdown + TOML + KaTeX backdrop highlighter.
// Zero dependencies, zero font-weight/size/spacing shifts, exact clientWidth wrap sync.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  function sp(cls, raw) {
    if (!raw) return "";
    return '<span class="' + cls + '">' + esc(raw) + "</span>";
  }

  function renderFrontmatterLines(lines, closed) {
    var out = "";
    for (var i = 0; i < lines.length; i++) {
      var ln = lines[i];
      var nl = i + 1 < lines.length ? "\n" : "";
      var trimmed = ln.trim();
      if (i === 0) {
        out += sp(closed ? "ac-hl-fm-delim" : "ac-hl-err", ln) + nl;
      } else if (closed && i === lines.length - 1) {
        out += sp("ac-hl-fm-delim", ln) + nl;
      } else if (trimmed.charAt(0) === "#") {
        out += sp("ac-hl-fm-delim", ln) + nl;
      } else if (/^\s*\[+[^\]]+\]+\s*$/.test(ln)) {
        out += sp("ac-hl-fm-key", ln) + nl;
      } else {
        var km = /^(\s*[A-Za-z0-9_.-]+)(\s*=)(.*)$/.exec(ln);
        if (km) {
          out += sp("ac-hl-fm-key", km[1]) + sp("ac-hl-fm-delim", km[2]) + esc(km[3]) + nl;
        } else {
          out += esc(ln) + nl;
        }
      }
    }
    return '<div class="ac-hl-fm-blk">' + out + "</div>";
  }

  // Scan inline prose (headings, paragraphs, bullets) for code, math ($/$$/\(/\[),
  // dropped unmatched $, [[wikilinks]], and figures/scripts markdown links.
  function renderInlineRange(text, start, end) {
    var out = "";
    var i = start;
    while (i < end) {
      var ch = text[i];

      // Inline backtick code span
      if (ch === "`") {
        var ticks = 1;
        while (i + ticks < end && text[i + ticks] === "`") ticks++;
        var closeTick = text.indexOf(text.slice(i, i + ticks), i + ticks);
        if (closeTick !== -1 && closeTick < end) {
          var codeEnd = closeTick + ticks;
          out += sp("ac-hl-code", text.slice(i, codeEnd));
          i = codeEnd;
          continue;
        }
        out += esc(text.slice(i, i + ticks));
        i += ticks;
        continue;
      }

      // Escaped char (keep \$ from triggering inline math)
      if (ch === "\\" && i + 1 < end) {
        var nxt = text[i + 1];
        if (nxt === "(" || nxt === "[") {
          var closeSeq = nxt === "(" ? "\\)" : "\\]";
          var closeM = text.indexOf(closeSeq, i + 2);
          if (closeM !== -1 && closeM + 2 <= end) {
            out += sp("ac-hl-mdelim", text.slice(i, i + 2))
              + sp("ac-hl-math", text.slice(i + 2, closeM))
              + sp("ac-hl-mdelim", closeSeq);
            i = closeM + 2;
            continue;
          }
          out += sp("ac-hl-err", text.slice(i, i + 2));
          i += 2;
          continue;
        }
        out += esc(text.slice(i, i + 2));
        i += 2;
        continue;
      }

      // Display $$...$$ on a single line or within range
      if (ch === "$" && i + 1 < end && text[i + 1] === "$") {
        var closeD = findClosingDoubleDollar(text, i + 2, end);
        if (closeD !== -1) {
          out += sp("ac-hl-mdelim", "$$")
            + sp("ac-hl-math", text.slice(i + 2, closeD))
            + sp("ac-hl-mdelim", "$$");
          i = closeD + 2;
          continue;
        }
        out += sp("ac-hl-err", "$$");
        i += 2;
        continue;
      }

      // Inline $...$ (or raw dropped $)
      if (ch === "$") {
        var closeS = findClosingSingleDollar(text, i + 1, end);
        if (closeS !== -1) {
          out += sp("ac-hl-mdelim", "$")
            + sp("ac-hl-math", text.slice(i + 1, closeS))
            + sp("ac-hl-mdelim", "$");
          i = closeS + 1;
          continue;
        }
        // Raw dropped $ with no closing match in this paragraph
        out += sp("ac-hl-err", "$");
        i += 1;
        continue;
      }

      // Wikilink [[...]]
      if (ch === "[" && i + 1 < end && text[i + 1] === "[") {
        var closeW = text.indexOf("]]", i + 2);
        var nlW = text.indexOf("\n", i + 2);
        if (closeW !== -1 && closeW < end && (nlW === -1 || closeW < nlW)) {
          out += sp("ac-hl-delim", "[[")
            + sp("ac-hl-link", text.slice(i + 2, closeW))
            + sp("ac-hl-delim", "]]");
          i = closeW + 2;
          continue;
        }
      }

      // Markdown figure or script link: ![alt](figures/...) or [label](scripts/...)
      if ((ch === "!" && text[i + 1] === "[") || ch === "[") {
        var isImg = ch === "!";
        var openBr = isImg ? i + 1 : i;
        var closeBr = text.indexOf("]", openBr + 1);
        var nlBr = text.indexOf("\n", openBr + 1);
        if (closeBr !== -1 && closeBr < end && (nlBr === -1 || closeBr < nlBr) && text[closeBr + 1] === "(") {
          var closePar = text.indexOf(")", closeBr + 2);
          var nlPar = text.indexOf("\n", closeBr + 2);
          if (closePar !== -1 && closePar < end && (nlPar === -1 || closePar < nlPar)) {
            var href = text.slice(closeBr + 2, closePar);
            if (/^(figures|scripts)\//.test(href)) {
              var lbl = text.slice(openBr + 1, closeBr);
              out += sp("ac-hl-delim", isImg ? "![" : "[")
                + esc(lbl)
                + sp("ac-hl-delim", "](")
                + sp("ac-hl-link", href)
                + sp("ac-hl-delim", ")");
              i = closePar + 1;
              continue;
            }
          }
        }
      }

      // Legacy bare SRC:id#slug or DEAD:slug nudge -> amber highlight to encourage [[...]]
      if ((ch === "S" || ch === "D") && (i === start || !/[A-Za-z0-9_\[/]/.test(text[i - 1]))) {
        var legM = /^(?:SRC|DEAD):[A-Za-z0-9_./#-]+/.exec(text.slice(i, end));
        if (legM) {
          var rawTok = legM[0].replace(/[.,;:]+$/, "");
          if (rawTok.length > 5) {
            out += sp("ac-hl-legacy", rawTok);
            i += rawTok.length;
            continue;
          }
        }
      }

      out += esc(ch);
      i++;
    }
    return out;
  }

  function findClosingDoubleDollar(text, from, end) {
    var j = from;
    while (j + 1 < end) {
      if (text[j] === "\\" && j + 1 < end) { j += 2; continue; }
      if (text[j] === "$" && text[j + 1] === "$") return j;
      j++;
    }
    return -1;
  }

  function findClosingSingleDollar(text, from, end) {
    // Inline $ cannot cross a blank line (\n\n) or open with whitespace if followed by nothing
    var j = from;
    while (j < end) {
      var c = text[j];
      if (c === "\\" && j + 1 < end) { j += 2; continue; }
      if (c === "\n" && j + 1 < end && text[j + 1] === "\n") return -1;
      if (c === "$") {
        if (j + 1 < end && text[j + 1] === "$") { j += 2; continue; }
        if (j > from) return j;
        return -1;
      }
      j++;
    }
    return -1;
  }

  function highlightMarkdownToml(raw) {
    var text = String(raw || "").replace(/\r\n/g, "\n");
    if (!text) return "\n";
    var out = "";
    var pos = 0;

    // 1. Optional leading +++ TOML frontmatter
    if (text.indexOf("+++") === 0 && (text.length === 3 || text[3] === "\n")) {
      var fmEnd = -1;
      var scan = 4;
      while (scan <= text.length) {
        var nl = text.indexOf("\n", scan);
        var lineEnd = nl === -1 ? text.length : nl;
        if (text.slice(scan, lineEnd).trim() === "+++") {
          fmEnd = lineEnd;
          break;
        }
        if (nl === -1) break;
        scan = nl + 1;
      }
      if (fmEnd !== -1) {
        out += renderFrontmatterLines(text.slice(0, fmEnd).split("\n"), true);
        pos = fmEnd;
        // Consume the single newline after closing +++ because the block <div> already ends that line.
        if (pos < text.length && text[pos] === "\n") {
          pos++;
        }
      } else {
        out += renderFrontmatterLines(text.split("\n"), false);
        return out + (text.endsWith("\n") ? "\u200b" : "");
      }
    }

    // 2. Body: track fenced code blocks & multi-line $$ / \[ display math
    var len = text.length;
    while (pos < len) {
      var lineEnd2 = text.indexOf("\n", pos);
      var hasNl = lineEnd2 !== -1;
      var segEnd = hasNl ? lineEnd2 : len;
      var line = text.slice(pos, segEnd);
      var trimmed = line.trim();

      // Fenced code block ``` or ~~~
      var fenceM = /^(\s*)(`{3,}|~{3,})(.*)$/.exec(line);
      if (fenceM) {
        var mark = fenceM[2].charAt(0);
        var minLen = fenceM[2].length;
        var closeStart = -1;
        var closeEnd = -1;
        var fPos = hasNl ? segEnd + 1 : len;
        while (fPos < len) {
          var fNl = text.indexOf("\n", fPos);
          var fEnd = fNl === -1 ? len : fNl;
          var fLine = text.slice(fPos, fEnd).trim();
          if (fLine.length >= minLen && fLine.charAt(0) === mark && new RegExp("^" + mark + "{" + minLen + ",}\\s*$").test(fLine)) {
            closeStart = fPos;
            closeEnd = fEnd;
            break;
          }
          if (fNl === -1) break;
          fPos = fNl + 1;
        }
        var blkEnd = closeEnd !== -1 ? closeEnd : len;
        out += '<span class="ac-hl-fence">' + esc(text.slice(pos, blkEnd)) + "</span>";
        pos = blkEnd;
        if (pos < len && text[pos] === "\n") { out += "\n"; pos++; }
        continue;
      }

      // Multi-line display math starting on this line ($$ alone or opening $$ without closing $$ on same line)
      if (trimmed.indexOf("$$") === 0) {
        var openIdx = pos + line.indexOf("$$");
        var closeD2 = findClosingDoubleDollar(text, openIdx + 2, len);
        if (closeD2 !== -1) {
          out += esc(text.slice(pos, openIdx))
            + sp("ac-hl-mdelim", "$$")
            + sp("ac-hl-math", text.slice(openIdx + 2, closeD2))
            + sp("ac-hl-mdelim", "$$");
          pos = closeD2 + 2;
          continue;
        }
        // Unclosed $$
        out += esc(text.slice(pos, openIdx)) + sp("ac-hl-err", "$$") + renderInlineRange(text, openIdx + 2, segEnd);
        pos = segEnd;
        if (hasNl) { out += "\n"; pos++; }
        continue;
      }

      // Heading line ^#{1,6}\s
      var headM = /^(\s*#{1,6})(\s+)(.*)$/.exec(line);
      if (headM) {
        var restStart = pos + headM[1].length + headM[2].length;
        out += sp("ac-hl-h-mark", headM[1])
          + esc(headM[2])
          + '<span class="ac-hl-h">' + renderInlineRange(text, restStart, segEnd) + "</span>";
        pos = segEnd;
        if (hasNl) { out += "\n"; pos++; }
        continue;
      }

      // Open question bullet ^\s*[-*]\s+\[\?\]
      var qM = /^(\s*[-*]\s+)(\[\?\])(.*)$/.exec(line);
      if (qM) {
        var qRest = pos + qM[1].length + qM[2].length;
        out += esc(qM[1])
          + sp("ac-hl-q", qM[2])
          + renderInlineRange(text, qRest, segEnd);
        pos = segEnd;
        if (hasNl) { out += "\n"; pos++; }
        continue;
      }

      // Regular paragraph block: scan up to blank line (\n\n) or next structural line so inline $ can span soft-wrapped lines!
      var paraEnd = segEnd;
      var scanP = hasNl ? segEnd + 1 : len;
      while (scanP < len) {
        var pNl = text.indexOf("\n", scanP);
        var pEnd = pNl === -1 ? len : pNl;
        var pLine = text.slice(scanP, pEnd);
        var pTrim = pLine.trim();
        if (!pTrim || /^(#{1,6}\s|`{3,}|~{3,}|\$\$|[-*]\s+\[\?\])/.test(pTrim)) break;
        paraEnd = pEnd;
        if (pNl === -1) break;
        scanP = pNl + 1;
      }
      out += renderInlineRange(text, pos, paraEnd);
      pos = paraEnd;
      if (pos < len && text[pos] === "\n") { out += "\n"; pos++; }
    }

    if (text.endsWith("\n")) out += "\u200b";
    return out;
  }

  function findBalancedBraceClose(text, openIdx, len) {
    var depth = 0;
    for (var k = openIdx; k < len; k++) {
      var c = text[k];
      if (c === "\\" && k + 1 < len) { k++; continue; }
      if (c === "\n") return -1;
      if (c === "{") depth++;
      else if (c === "}") {
        depth--;
        if (depth === 0) return k;
      }
    }
    return -1;
  }

  function highlightTex(raw) {
    var text = String(raw || "").replace(/\r\n/g, "\n");
    var len = text.length;
    var out = "";
    var i = 0;
    while (i < len) {
      var ch = text[i];
      if (ch === "%") {
        var nl = text.indexOf("\n", i);
        var end = nl === -1 ? len : nl;
        out += sp("ac-hl-fm-delim", text.slice(i, end));
        i = end;
        continue;
      }
      if (ch === "$" && i + 1 < len && text[i + 1] === "$") {
        var closeD = findClosingDoubleDollar(text, i + 2, len);
        if (closeD !== -1) {
          out += sp("ac-hl-mdelim", "$$") + sp("ac-hl-math", text.slice(i + 2, closeD)) + sp("ac-hl-mdelim", "$$");
          i = closeD + 2;
          continue;
        }
        out += sp("ac-hl-err", "$$");
        i += 2;
        continue;
      }
      if (ch === "$") {
        var lineEnd = text.indexOf("\n\n", i + 1);
        var lim = lineEnd === -1 ? len : lineEnd;
        var closeS = findClosingSingleDollar(text, i + 1, lim);
        if (closeS !== -1) {
          out += sp("ac-hl-mdelim", "$") + sp("ac-hl-math", text.slice(i + 1, closeS)) + sp("ac-hl-mdelim", "$");
          i = closeS + 1;
          continue;
        }
        out += sp("ac-hl-err", "$");
        i += 1;
        continue;
      }
      if (ch === "\\" && i + 1 < len) {
        var nxt = text[i + 1];
        if (nxt === "(" || nxt === "[") {
          var closeSeq = nxt === "(" ? "\\)" : "\\]";
          var closeM = text.indexOf(closeSeq, i + 2);
          if (closeM !== -1) {
            out += sp("ac-hl-mdelim", text.slice(i, i + 2)) + sp("ac-hl-math", text.slice(i + 2, closeM)) + sp("ac-hl-mdelim", closeSeq);
            i = closeM + 2;
            continue;
          }
          out += sp("ac-hl-err", text.slice(i, i + 2));
          i += 2;
          continue;
        }
        if (/[A-Za-z]/.test(nxt)) {
          var j = i + 2;
          while (j < len && /[A-Za-z*]/.test(text[j])) j++;
          var cmd = text.slice(i, j);
          if ((cmd === "\\begin" || cmd === "\\end" || cmd === "\\section" || cmd === "\\section*" || cmd === "\\subsection" || cmd === "\\subsection*" || cmd === "\\label" || cmd === "\\ref" || cmd === "\\eqref" || cmd === "\\cref" || cmd === "\\cite" || cmd === "\\citep" || cmd === "\\citet") && text[j] === "{") {
            var cb = findBalancedBraceClose(text, j, len);
            if (cb !== -1) {
              var isSec = cmd.indexOf("\\section") === 0 || cmd.indexOf("\\subsection") === 0;
              var isRef = cmd === "\\label" || cmd === "\\ref" || cmd === "\\eqref" || cmd === "\\cref" || cmd.indexOf("\\cite") === 0;
              var innerHtml = isSec
                ? '<span class="ac-hl-h">' + renderInlineRange(text, j + 1, cb) + "</span>"
                : sp(isRef ? "ac-hl-link" : "ac-hl-fm-key", text.slice(j + 1, cb));
              out += sp("ac-hl-fm-key", cmd) + sp("ac-hl-delim", "{") + innerHtml + sp("ac-hl-delim", "}");
              i = cb + 1;
              continue;
            }
          }
          out += sp("ac-hl-fm-key", cmd);
          i = j;
          continue;
        }
        out += esc(text.slice(i, i + 2));
        i += 2;
        continue;
      }
      var nextSpecial = i + 1;
      while (nextSpecial < len && text[nextSpecial] !== "%" && text[nextSpecial] !== "$" && text[nextSpecial] !== "\\") {
        nextSpecial++;
      }
      out += esc(text.slice(i, nextSpecial));
      i = nextSpecial;
    }
    if (text.endsWith("\n")) out += "\u200b";
    return out;
  }

  function highlightTypst(raw) {
    var text = String(raw || "").replace(/\r\n/g, "\n");
    var len = text.length;
    var out = "";
    var i = 0;
    var atLineStart = true;
    while (i < len) {
      var ch = text[i];
      if (ch === "\n") {
        out += "\n";
        i++;
        atLineStart = true;
        continue;
      }
      if (atLineStart && ch === "=") {
        var eqEnd = i;
        while (eqEnd < len && text[eqEnd] === "=") eqEnd++;
        if (eqEnd < len && text[eqEnd] === " ") {
          var hNl = text.indexOf("\n", eqEnd);
          var hEnd = hNl === -1 ? len : hNl;
          out += sp("ac-hl-h-mark", text.slice(i, eqEnd)) + sp("ac-hl-h", text.slice(eqEnd, hEnd));
          i = hEnd;
          atLineStart = false;
          continue;
        }
      }
      atLineStart = false;
      if (ch === "/" && text[i + 1] === "/") {
        var cNl = text.indexOf("\n", i);
        var cEnd = cNl === -1 ? len : cNl;
        out += sp("ac-hl-fm-delim", text.slice(i, cEnd));
        i = cEnd;
        continue;
      }
      if (ch === "/" && text[i + 1] === "*") {
        var bClose = text.indexOf("*/", i + 2);
        var bEnd = bClose === -1 ? len : bClose + 2;
        out += sp("ac-hl-fm-delim", text.slice(i, bEnd));
        i = bEnd;
        continue;
      }
      if (ch === "`") {
        var ticks = 1;
        while (i + ticks < len && text[i + ticks] === "`") ticks++;
        var delim = text.slice(i, i + ticks);
        var rClose = text.indexOf(delim, i + ticks);
        if (rClose !== -1) {
          var rEnd = rClose + ticks;
          out += sp(ticks >= 3 ? "ac-hl-fence" : "ac-hl-code", text.slice(i, rEnd));
          i = rEnd;
          continue;
        }
        out += esc(delim);
        i += ticks;
        continue;
      }
      if (ch === "$") {
        var mEnd = i + 1;
        while (mEnd < len) {
          if (text[mEnd] === "\\" && mEnd + 1 < len) { mEnd += 2; continue; }
          if (text[mEnd] === "$") break;
          mEnd++;
        }
        if (mEnd < len && text[mEnd] === "$") {
          out += sp("ac-hl-mdelim", "$") + sp("ac-hl-math", text.slice(i + 1, mEnd)) + sp("ac-hl-mdelim", "$");
          i = mEnd + 1;
          continue;
        }
        out += sp("ac-hl-err", "$");
        i++;
        continue;
      }
      if (ch === "#" && i + 1 < len && /[A-Za-z_]/.test(text[i + 1])) {
        var idEnd = i + 2;
        while (idEnd < len && /[A-Za-z0-9_-]/.test(text[idEnd])) idEnd++;
        out += sp("ac-hl-fm-key", text.slice(i, idEnd));
        i = idEnd;
        continue;
      }
      if (ch === "@" && i + 1 < len && /[A-Za-z0-9_-]/.test(text[i + 1])) {
        var refEnd = i + 2;
        while (refEnd < len && /[A-Za-z0-9_.:-]/.test(text[refEnd])) refEnd++;
        out += sp("ac-hl-link", text.slice(i, refEnd));
        i = refEnd;
        continue;
      }
      if (ch === "<" && i + 1 < len && /[A-Za-z_]/.test(text[i + 1])) {
        var lblEnd = text.indexOf(">", i + 1);
        if (lblEnd !== -1 && /^[A-Za-z0-9_.:-]+$/.test(text.slice(i + 1, lblEnd))) {
          out += sp("ac-hl-link", text.slice(i, lblEnd + 1));
          i = lblEnd + 1;
          continue;
        }
      }
      out += esc(ch);
      i++;
    }
    if (text.endsWith("\n")) out += "\u200b";
    return out;
  }

  function highlightByMode(raw, mode) {
    if (mode === "tex") return highlightTex(raw);
    if (mode === "typst") return highlightTypst(raw);
    return highlightMarkdownToml(raw);
  }

  // ---- Strict-metric backdrop attachment ----
  var SYNC_PROPS = [
    "fontFamily", "fontSize", "lineHeight", "letterSpacing", "wordSpacing",
    "tabSize", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft",
    "textAlign", "textIndent"
  ];

  function attachMdHighlight(ta, opts) {
    if (!ta || ta.tagName !== "TEXTAREA") return null;
    var autoHeight = !!(opts && opts.autoHeight);
    var mode = (opts && opts.mode) || "md";
    if (ta.__acHlCtrl) {
      if (ta.parentNode && ta.parentNode.classList && ta.parentNode.classList.contains("ac-hl-wrap")) {
        ta.parentNode.classList.toggle("is-auto", autoHeight);
      }
      ta.__acHlCtrl.setMode(mode);
      ta.__acHlCtrl.sync();
      return ta.__acHlCtrl;
    }

    var parent = ta.parentNode;
    if (!parent) return null;
    var wrap = parent;
    var createdWrap = false;
    if (!wrap.classList || !wrap.classList.contains("ac-hl-wrap")) {
      wrap = document.createElement("div");
      wrap.className = autoHeight ? "ac-hl-wrap is-auto" : "ac-hl-wrap";
      parent.insertBefore(wrap, ta);
      wrap.appendChild(ta);
      createdWrap = true;
    } else if (autoHeight) {
      wrap.classList.add("is-auto");
    }

    var back = document.createElement("div");
    back.className = "ac-hl-back";
    back.setAttribute("aria-hidden", "true");
    var inner = document.createElement("div");
    inner.className = "ac-hl-inner";
    back.appendChild(inner);
    wrap.insertBefore(back, ta);
    ta.classList.add("ac-hl-ta");

    var lastRendered = null;
    var curMode = mode;
    function syncMetrics() {
      var cs = window.getComputedStyle(ta);
      for (var i = 0; i < SYNC_PROPS.length; i++) {
        inner.style[SYNC_PROPS[i]] = cs[SYNC_PROPS[i]];
      }
      back.style.top = cs.borderTopWidth || "0px";
      back.style.left = cs.borderLeftWidth || "0px";
      back.style.right = cs.borderRightWidth || "0px";
      back.style.bottom = cs.borderBottomWidth || "0px";
      if (cs.borderRadius) wrap.style.borderRadius = cs.borderRadius;
      if (ta.clientWidth > 0) {
        inner.style.width = ta.clientWidth + "px";
      }
      back.scrollTop = ta.scrollTop;
      back.scrollLeft = ta.scrollLeft;
    }

    function syncContent(force) {
      var val = ta.value;
      if (force || val !== lastRendered) {
        lastRendered = val;
        inner.innerHTML = highlightByMode(val, curMode);
      }
      syncMetrics();
    }

    function onInput() { syncContent(false); }
    function onScroll() {
      back.scrollTop = ta.scrollTop;
      back.scrollLeft = ta.scrollLeft;
    }

    ta.addEventListener("input", onInput);
    ta.addEventListener("scroll", onScroll);

    var ro = null;
    if (typeof window.ResizeObserver === "function") {
      ro = new window.ResizeObserver(syncMetrics);
      ro.observe(ta);
    }
    window.addEventListener("resize", syncMetrics);

    syncContent(true);

    var ctrl = {
      sync: function () { syncContent(true); },
      setMode: function (nextMode) {
        var m = nextMode || "md";
        if (m !== curMode) { curMode = m; lastRendered = null; }
      },
      syncMetrics: syncMetrics,
      destroy: function () {
        ta.removeEventListener("input", onInput);
        ta.removeEventListener("scroll", onScroll);
        window.removeEventListener("resize", syncMetrics);
        if (ro) { try { ro.disconnect(); } catch (_) {} }
        ta.classList.remove("ac-hl-ta");
        if (back.parentNode) back.parentNode.removeChild(back);
        if (createdWrap && wrap.parentNode) {
          wrap.parentNode.insertBefore(ta, wrap);
          wrap.parentNode.removeChild(wrap);
        }
        delete ta.__acHlCtrl;
        delete ta.__acHlSync;
      }
    };
    ta.__acHlCtrl = ctrl;
    ta.__acHlSync = ctrl.sync;
    return ctrl;
  }
  window.Autocrank.attachMdHighlight = attachMdHighlight;
})();
