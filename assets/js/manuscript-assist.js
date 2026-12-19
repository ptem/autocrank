// Manuscript writing assistant: undo-safe textarea insertion, unified Ctrl/Cmd+S saving,
// \ref{ / \cite{ autocomplete, rich XSS-safe LaTeX preview (shared by Split preview & Prose),
// inline prose Preview + +\ref/+\cite triggers, and keyboard-navigable / Jump palette.
(function () {
  var shell = document.getElementById("ms-shell");
  if (!shell) return;

  function bridge() { return window.autocrankManuscript || null; }
  var esc = window.autocrankDom.esc;

  // ---- 1. Undo-safe textarea insertion (preserves native browser Ctrl/Cmd+Z stack) ----
  function insertTextareaText(ta, start, end, text) {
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
    ta.scrollTop = prevScroll;
  }
  window.autocrankInsertTextareaText = insertTextareaText;

  // ---- 2. Rich XSS-safe LaTeX preview (nested enumerate/itemize, balanced braces, math-safe) ----
  function findBalancedBrace(s, openIdx) {
    var depth = 1;
    var i = openIdx + 1;
    while (i < s.length) {
      if (s[i] === "\\" && i + 1 < s.length) { i += 2; continue; }
      if (s[i] === "{") depth++;
      else if (s[i] === "}") { depth--; if (depth === 0) return i; }
      i++;
    }
    return -1;
  }

  function stripOptBracket(s, pos) {
    var i = pos;
    while (i < s.length && (s[i] === " " || s[i] === "\t")) i++;
    if (s[i] !== "[") return { opt: null, next: pos };
    var depth = 1;
    var j = i + 1;
    while (j < s.length) {
      if (s[j] === "\\" && j + 1 < s.length) { j += 2; continue; }
      if (s[j] === "[") depth++;
      else if (s[j] === "]") { depth--; if (depth === 0) return { opt: s.slice(i + 1, j), next: j + 1 }; }
      j++;
    }
    return { opt: null, next: pos };
  }

  function buildLabelLookup(graph) {
    var map = Object.create(null);
    var slots = (graph && graph.slots) || [];
    for (var i = 0; i < slots.length; i++) {
      var sl = slots[i];
      if (sl.mode !== "proof" && sl.labelKey && !map[sl.labelKey]) {
        map[sl.labelKey] = sl;
      }
    }
    return map;
  }

  function endsWithEnvWord(txt, envLabel) {
    var m = txt.replace(/[\s\u00A0]+$/, "").match(/([A-Za-z]+)$/);
    if (!m) return false;
    var w = m[1].toLowerCase();
    if (envLabel && w === envLabel.toLowerCase()) return true;
    return /^(theorems?|thm|lemmas?|lem|propositions?|prop|corollaries|corollary|cor|definitions?|def|example|remark|conjecture|section|appendix)$/.test(w);
  }

  function renderLatexInline(raw, labelMap) {
    var out = "";
    var i = 0;
    while (i < raw.length) {
      // Protect math spans verbatim (HTML-escaped so KaTeX renders safely).
      if (raw[i] === "$" && raw[i + 1] === "$") {
        var endD = raw.indexOf("$$", i + 2);
        var stopD = endD >= 0 ? endD + 2 : raw.length;
        out += esc(raw.slice(i, stopD));
        i = stopD;
        continue;
      }
      if (raw[i] === "$" && (i === 0 || raw[i - 1] !== "\\")) {
        var j = i + 1;
        while (j < raw.length) {
          if (raw[j] === "\\" && j + 1 < raw.length) { j += 2; continue; }
          if (raw[j] === "$") { j++; break; }
          j++;
        }
        out += esc(raw.slice(i, j));
        i = j;
        continue;
      }
      if (raw[i] === "\\" && (raw[i + 1] === "(" || raw[i + 1] === "[")) {
        var closeSeq = raw[i + 1] === "(" ? "\\)" : "\\]";
        var endM = raw.indexOf(closeSeq, i + 2);
        var stopM = endM >= 0 ? endM + 2 : raw.length;
        out += esc(raw.slice(i, stopM));
        i = stopM;
        continue;
      }
      if (raw[i] === "\\") {
        var rest = raw.slice(i);
        var fmtMatch = /^\\(textbf|emph|textit|texttt)\{/.exec(rest);
        if (fmtMatch) {
          var endB = findBalancedBrace(raw, i + fmtMatch[0].length - 1);
          if (endB >= 0) {
            var inner = raw.slice(i + fmtMatch[0].length, endB);
            var cmd = fmtMatch[1];
            if (cmd === "textbf") out += "<strong>" + renderLatexInline(inner, labelMap) + "</strong>";
            else if (cmd === "emph" || cmd === "textit") out += "<em>" + renderLatexInline(inner, labelMap) + "</em>";
            else out += "<code>" + esc(inner.replace(/\\([_%#&])/g, "$1")) + "</code>";
            i = endB + 1;
            continue;
          }
        }
        var refMatch = /^\\(ref|eqref|autoref|cref|Cref)\{/.exec(rest);
        if (refMatch) {
          var endR = findBalancedBrace(raw, i + refMatch[0].length - 1);
          if (endR >= 0) {
            var rKey = raw.slice(i + refMatch[0].length, endR).trim();
            var rCmd = refMatch[1];
            var tgt = labelMap[rKey];
            if (tgt) {
              var fullLbl = (rCmd !== "ref" && rCmd !== "eqref") || !endsWithEnvWord(out.replace(/<[^>]*>/g, ""), tgt.envLabel);
              var disp = fullLbl ? (tgt.envLabel + " " + tgt.num) : String(tgt.num);
              if (rCmd === "eqref") disp = "(" + disp + ")";
              out += '<span class="ms-inline-ref">' + esc(disp) + "</span>";
            } else {
              out += "<code>" + esc(rCmd === "eqref" ? ("(" + rKey + ")") : rKey) + "</code>";
            }
            i = endR + 1;
            continue;
          }
        }
        if (rest.indexOf("\\cite") === 0 && (rest[5] === "{" || rest[5] === "[")) {
          var optC = stripOptBracket(raw, i + 5);
          if (raw[optC.next] === "{") {
            var endC = findBalancedBrace(raw, optC.next);
            if (endC >= 0) {
              var cKey = raw.slice(optC.next + 1, endC).trim();
              var note = optC.opt && optC.opt.trim() ? (", " + optC.opt.trim()) : "";
              out += '<span class="ms-inline-cite">[' + esc(cKey + note) + "]</span>";
              i = endC + 1;
              continue;
            }
          }
        }
        var escMatch = /^\\([_&%#])/.exec(rest);
        if (escMatch) { out += esc(escMatch[1]); i += 2; continue; }
      }
      if (raw[i] === "~") { out += "&nbsp;"; i++; continue; }
      if (raw[i] === "\n") {
        if (raw[i + 1] === "\n") {
          while (i < raw.length && raw[i] === "\n") i++;
          out += "</p><p>";
          continue;
        }
        out += " ";
        i++;
        continue;
      }
      out += esc(raw[i]);
      i++;
    }
    return out;
  }

  function renderLatexBlock(rawTex, graph) {
    var s = String(rawTex || "").replace(/\r\n/g, "\n").trim();
    if (!s) return "";
    var labelMap = buildLabelLookup(graph);
    var out = "";
    var listStack = [];
    var buf = "";

    function flushBuf() {
      var trimmed = buf.trim();
      buf = "";
      if (!trimmed) return;
      out += "<p>" + renderLatexInline(trimmed, labelMap) + "</p>";
    }

    var i = 0;
    while (i < s.length) {
      if (s[i] === "$" && s[i + 1] === "$") {
        var endD = s.indexOf("$$", i + 2);
        var stopD = endD >= 0 ? endD + 2 : s.length;
        buf += s.slice(i, stopD);
        i = stopD;
        continue;
      }
      if (s[i] === "$" && (i === 0 || s[i - 1] !== "\\")) {
        var j = i + 1;
        while (j < s.length) {
          if (s[j] === "\\" && j + 1 < s.length) { j += 2; continue; }
          if (s[j] === "$") { j++; break; }
          j++;
        }
        buf += s.slice(i, j);
        i = j;
        continue;
      }
      var rest = s.slice(i);
      if (rest.indexOf("\\begin{enumerate}") === 0 || rest.indexOf("\\begin{itemize}") === 0) {
        flushBuf();
        var isEnum = rest.indexOf("\\begin{enumerate}") === 0;
        var tag = isEnum ? "ol" : "ul";
        var afterBeg = i + (isEnum ? 17 : 15);
        var optB = stripOptBracket(s, afterBeg);
        listStack.push({ tag: tag, hasLi: false });
        out += "<" + tag + ">";
        i = optB.next;
        continue;
      }
      if (rest.indexOf("\\end{enumerate}") === 0 || rest.indexOf("\\end{itemize}") === 0) {
        flushBuf();
        var isEndEnum = rest.indexOf("\\end{enumerate}") === 0;
        var popped = listStack.pop();
        if (popped) {
          if (popped.hasLi) out += "</li>";
          out += "</" + popped.tag + ">";
        }
        i += isEndEnum ? 15 : 13;
        continue;
      }
      if (rest.indexOf("\\item") === 0 && !/[A-Za-z]/.test(rest[5] || "")) {
        flushBuf();
        var optI = stripOptBracket(s, i + 5);
        var top = listStack[listStack.length - 1];
        if (top) {
          if (top.hasLi) out += "</li>";
          top.hasLi = true;
          out += "<li>";
        }
        if (optI.opt && optI.opt.trim()) {
          buf += "\\textbf{" + optI.opt.trim() + "} ";
        }
        i = optI.next;
        continue;
      }
      buf += s[i];
      i++;
    }
    flushBuf();
    while (listStack.length) {
      var rem = listStack.pop();
      if (rem.hasLi) out += "</li>";
      out += "</" + rem.tag + ">";
    }
    return out;
  }
  window.autocrankRenderLatexPreview = renderLatexBlock;

  // ---- 3. Unified Ctrl/Cmd+S save across all Manuscript editors ----
  document.addEventListener("keydown", function (ev) {
    if (!(ev.ctrlKey || ev.metaKey) || ev.altKey) return;
    if ((ev.key || "").toLowerCase() !== "s") return;
    if (document.querySelector("dialog[open]")) return;
    var active = document.activeElement;
    var inShell = active && shell.contains(active);
    var anyEditor = shell.querySelector(".ms-slab-editor:not([hidden]), .ms-prose-block.is-editing, .ms-sec-tex-wrap:not([hidden]), #ms-meta-editor:not([hidden])")
      || document.querySelector("#ms-raw-save-btn:not([hidden])");
    if (!inShell && !anyEditor) return;
    ev.preventDefault();

    var slabEd = active && active.closest ? active.closest(".ms-slab-editor") : null;
    if (slabEd) {
      var sBtn = slabEd.querySelector("[data-ms-slot-save]");
      if (sBtn && !sBtn.disabled) sBtn.click();
      return;
    }
    var proseBlk = active && active.closest ? active.closest(".ms-prose-block.is-editing") : null;
    if (proseBlk) {
      var pid = proseBlk.getAttribute("data-ms-prose-id");
      var b = bridge();
      if (pid && b && typeof b.saveProse === "function") b.saveProse(pid, false);
      return;
    }
    var secTex = active && active.closest ? active.closest(".ms-sec-tex-wrap") : null;
    if (secTex && !secTex.hidden) {
      var stBtn = secTex.querySelector("[data-ms-sec-tex-save]");
      if (stBtn && !stBtn.disabled) stBtn.click();
      return;
    }
    var rawSave = document.getElementById("ms-raw-save-btn");
    if (rawSave && !rawSave.hidden && !rawSave.disabled) { rawSave.click(); return; }
    var metaEd = document.getElementById("ms-meta-editor");
    if (metaEd && !metaEd.hidden) {
      var mBtn = metaEd.querySelector("[data-ms-save-meta]");
      if (mBtn && !mBtn.disabled) mBtn.click();
      return;
    }
    var fallbackBtn = shell.querySelector(".ms-slab-editor:not([hidden]) [data-ms-slot-save], .ms-sec-tex-wrap:not([hidden]) [data-ms-sec-tex-save]");
    if (fallbackBtn && !fallbackBtn.disabled) { fallbackBtn.click(); return; }
    var openProse = shell.querySelector(".ms-prose-block.is-editing");
    if (openProse) {
      var b2 = bridge();
      if (b2 && typeof b2.saveProse === "function") b2.saveProse(openProse.getAttribute("data-ms-prose-id"), false);
    }
  });

  // ---- 4. Inline \ref{ and \cite{ autocomplete across all manuscript textareas ----
  var acPop = document.createElement("div");
  acPop.id = "ms-ac-pop";
  acPop.className = "ms-ac-pop";
  acPop.setAttribute("role", "listbox");
  acPop.hidden = true;
  document.body.appendChild(acPop);

  var acState = { ta: null, kind: "", start: 0, end: 0, items: [], idx: 0 };

  function closeAc() {
    acPop.hidden = true;
    acPop.innerHTML = "";
    acState.ta = null;
    acState.items = [];
    acState.idx = 0;
  }

  function positionAc(ta) {
    var r = ta.getBoundingClientRect();
    var vw = window.innerWidth || 1280;
    var vh = window.innerHeight || 800;
    var w = Math.min(420, Math.max(280, Math.round(r.width * 0.72)));
    var left = Math.max(10, Math.min(r.left, vw - w - 12));
    var belowSpace = vh - r.bottom - 12;
    acPop.style.width = w + "px";
    acPop.style.left = Math.round(left) + "px";
    if (belowSpace >= 170) {
      acPop.style.top = Math.round(r.bottom + 4) + "px";
      acPop.style.bottom = "auto";
    } else {
      acPop.style.top = "auto";
      acPop.style.bottom = Math.round(vh - r.top + 4) + "px";
    }
  }

  function renderAcList() {
    if (!acState.items.length) { closeAc(); return; }
    var hdr = acState.kind === "cite" ? "CITATIONS (\\cite)" : "THEOREMS & LABELS (\\ref)";
    var rows = acState.items.map(function (it, idx) {
      var act = idx === acState.idx ? " is-active" : "";
      return '<button type="button" class="ms-ac-row' + act + '" data-ms-ac-idx="' + idx + '" role="option">'
        + '<span class="ms-ac-lead">' + esc(it.lead) + "</span>"
        + '<span class="ms-ac-title truncate">' + esc(it.sub) + "</span>"
        + '<span class="ms-ac-key mono">' + esc(it.insert) + "</span></button>";
    }).join("");
    acPop.innerHTML = '<div class="ms-pop-head mono">' + hdr + ' <span class="subtle">&middot; Tab/Enter</span></div>' + rows;
    acPop.hidden = false;
    if (acState.ta) positionAc(acState.ta);
    var activeRow = acPop.querySelector(".ms-ac-row.is-active");
    if (activeRow && activeRow.scrollIntoView) activeRow.scrollIntoView({ block: "nearest" });
  }

  function acceptAc(index) {
    var it = acState.items[index];
    var ta = acState.ta;
    if (!it || !ta) { closeAc(); return; }
    var afterChar = ta.value.slice(acState.end, acState.end + 1);
    var text = it.insert + (afterChar === "}" || afterChar === "," ? "" : "}");
    insertTextareaText(ta, acState.start, acState.end, text);
    closeAc();
  }

  function refreshAcForTextarea(ta) {
    if (!ta || !shell.contains(ta) || ta.tagName !== "TEXTAREA") { closeAc(); return; }
    var pos = ta.selectionStart;
    if (pos == null || pos !== ta.selectionEnd) { closeAc(); return; }
    var before = ta.value.slice(Math.max(0, pos - 120), pos);
    var b = bridge();
    var graph = (b && b.cfg && b.cfg.loomGraph) || {};

    var refM = /(?:\\(?:ref|eqref|autoref|cref|Cref))\{([^{}\s]*)$/.exec(before);
    if (refM) {
      var q = refM[1].toLowerCase();
      var seen = Object.create(null);
      var slots = (graph.slots || []).filter(function (sl) {
        if (!sl.labelKey || sl.mode === "proof" || seen[sl.labelKey]) return false;
        seen[sl.labelKey] = true;
        if (!q) return true;
        return (sl.labelKey + " " + sl.envLabel + " " + sl.num + " " + sl.title + " " + sl.cardRef).toLowerCase().indexOf(q) >= 0;
      }).slice(0, 10).map(function (sl) {
        return { lead: sl.envLabel + " " + sl.num, sub: sl.title, insert: sl.labelKey };
      });
      if (!slots.length) { closeAc(); return; }
      acState = { ta: ta, kind: "ref", start: pos - refM[1].length, end: pos, items: slots, idx: 0 };
      renderAcList();
      return;
    }

    var citeM = /\\cite(?:\[[^\]]*\])?\{([^}]*)$/.exec(before);
    if (citeM) {
      var rawInside = citeM[1];
      var lastComma = rawInside.lastIndexOf(",");
      var tok = lastComma >= 0 ? rawInside.slice(lastComma + 1) : rawInside;
      var trimmedTok = tok.replace(/^\s+/, "");
      var cq = trimmedTok.toLowerCase();
      var cites = (graph.citeKeys || []).filter(function (c) {
        if (!cq) return true;
        return (c.key + " " + c.sourceId + " " + c.title).toLowerCase().indexOf(cq) >= 0;
      }).slice(0, 10).map(function (c) {
        return { lead: c.key, sub: c.title || c.sourceId, insert: c.key };
      });
      if (!cites.length) { closeAc(); return; }
      acState = { ta: ta, kind: "cite", start: pos - trimmedTok.length, end: pos, items: cites, idx: 0 };
      renderAcList();
      return;
    }

    closeAc();
  }

  var prosePreviewTimers = Object.create(null);
  var proseLastRunAt = Object.create(null);

  function scheduleProseLivePreview(pid) {
    var now = Date.now();
    var last = proseLastRunAt[pid] || 0;
    if (prosePreviewTimers[pid]) clearTimeout(prosePreviewTimers[pid]);
    if (now - last >= 150) {
      proseLastRunAt[pid] = now;
      delete prosePreviewTimers[pid];
      updateProseLivePreview(pid);
      return;
    }
    prosePreviewTimers[pid] = setTimeout(function () {
      delete prosePreviewTimers[pid];
      proseLastRunAt[pid] = Date.now();
      updateProseLivePreview(pid);
    }, 150);
  }

  shell.addEventListener("input", function (ev) {
    var ta = ev.target && ev.target.tagName === "TEXTAREA" ? ev.target : null;
    if (!ta) return;
    refreshAcForTextarea(ta);
    var pid = ta.getAttribute("data-ms-prose-ta");
    if (pid) scheduleProseLivePreview(pid);
  });

  shell.addEventListener("keydown", function (ev) {
    if (acPop.hidden || !acState.ta || ev.target !== acState.ta) return;
    if (ev.key === "ArrowDown") {
      ev.preventDefault(); ev.stopPropagation();
      acState.idx = (acState.idx + 1) % acState.items.length;
      renderAcList();
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault(); ev.stopPropagation();
      acState.idx = (acState.idx - 1 + acState.items.length) % acState.items.length;
      renderAcList();
    } else if (ev.key === "Enter" || ev.key === "Tab") {
      ev.preventDefault(); ev.stopPropagation();
      acceptAc(acState.idx);
    } else if (ev.key === "Escape") {
      ev.preventDefault(); ev.stopPropagation();
      closeAc();
    }
  }, true);

  acPop.addEventListener("mousedown", function (ev) {
    var row = ev.target && ev.target.closest ? ev.target.closest("[data-ms-ac-idx]") : null;
    if (!row) return;
    ev.preventDefault();
    acceptAc(parseInt(row.getAttribute("data-ms-ac-idx") || "0", 10));
  });

  document.addEventListener("click", function (ev) {
    if (!acPop.hidden && !acPop.contains(ev.target) && ev.target !== acState.ta) closeAc();
  });

  // ---- 5. Inline Prose Preview toggle + +\ref / +\cite triggers ----
  function updateProseLivePreview(pid) {
    var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(pid) + '"]');
    if (!blk) return;
    var prev = blk.querySelector('[data-ms-prose-preview="' + CSS.escape(pid) + '"]');
    var ta = blk.querySelector('[data-ms-prose-ta="' + CSS.escape(pid) + '"]');
    if (!prev || prev.hidden || !ta) return;
    var b = bridge();
    var graph = (b && b.cfg && b.cfg.loomGraph) || {};
    var html = renderLatexBlock(ta.value, graph);
    prev.innerHTML = html || '<span class="small subtle">Empty prose block.</span>';
    if (typeof window.renderAutocrankMath === "function") window.renderAutocrankMath(prev);
  }

  shell.addEventListener("click", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    var trig = t.closest("[data-ms-prose-trig]");
    if (trig) {
      ev.preventDefault();
      ev.stopPropagation();
      var parts = (trig.getAttribute("data-ms-prose-trig") || "").split("|");
      var pid = parts[0];
      var kind = parts[1];
      var ta = shell.querySelector('textarea[data-ms-prose-ta="' + CSS.escape(pid) + '"]');
      if (ta) {
        var prefix = kind === "cite" ? "\\cite{" : "\\ref{";
        insertTextareaText(ta, ta.selectionStart, ta.selectionEnd, prefix);
        refreshAcForTextarea(ta);
      }
      return;
    }
    var prevBtn = t.closest("[data-ms-prose-prev-toggle]");
    if (prevBtn) {
      ev.preventDefault();
      ev.stopPropagation();
      var pid2 = prevBtn.getAttribute("data-ms-prose-prev-toggle");
      var prevEl = shell.querySelector('[data-ms-prose-preview="' + CSS.escape(pid2) + '"]');
      if (prevEl) {
        var nextOpen = prevEl.hidden;
        prevEl.hidden = !nextOpen;
        prevBtn.classList.toggle("is-on", nextOpen);
        prevBtn.setAttribute("aria-pressed", nextOpen ? "true" : "false");
        if (nextOpen) updateProseLivePreview(pid2);
        var b = bridge();
        if (b && typeof b.redrawBrackets === "function") b.redrawBrackets();
      }
    }
  });

  // ---- 6. Keyboard-navigable / Jump dropdown palette ----
  var jumpItems = [];
  var jumpIdx = 0;

  function closeJumpPop() {
    var pop = document.getElementById("ms-jump-pop");
    if (pop) { pop.hidden = true; pop.innerHTML = ""; }
    jumpItems = [];
    jumpIdx = 0;
  }

  function buildJumpMatches(query) {
    var b = bridge();
    var graph = (b && b.cfg && b.cfg.loomGraph) || {};
    var q = String(query || "").trim().toLowerCase();
    var secOnly = q.charAt(0) === "§";
    var qNorm = secOnly ? q.slice(1).trim() : q;
    var out = [];

    (graph.sections || []).forEach(function (sec) {
      var hay = ("§" + sec.num + " " + sec.num + " " + sec.title).toLowerCase();
      if (!qNorm || hay.indexOf(qNorm) >= 0) {
        out.push({ kind: "section", id: sec.id, badge: "§" + sec.num, title: sec.title, meta: "section" });
      }
    });
    if (!secOnly) {
      (graph.slots || []).forEach(function (sl) {
        var lbl = sl.mode === "proof" ? ("Proof of " + sl.envLabel + " " + sl.num) : (sl.envLabel + " " + sl.num);
        var hay = (lbl + " " + sl.title + " " + sl.labelKey + " " + sl.cardRef).toLowerCase();
        if (!qNorm || hay.indexOf(qNorm) >= 0) {
          out.push({ kind: "slot", id: sl.slot, badge: lbl, title: sl.title, meta: sl.labelKey || sl.cardRef });
        }
      });
      if (qNorm) {
        (graph.unplacedPool || []).forEach(function (p) {
          var hay = (p.title + " " + p.card_ref + " " + p.thread).toLowerCase();
          if (hay.indexOf(qNorm) >= 0) {
            out.push({ kind: "ghost", id: p.card_ref, badge: "GHOST", title: p.title, meta: p.card_ref });
          }
        });
      }
    }
    return out.slice(0, 14);
  }

  function renderJumpPop(query) {
    var pop = document.getElementById("ms-jump-pop");
    if (!pop) return;
    jumpItems = buildJumpMatches(query);
    if (jumpIdx >= jumpItems.length) jumpIdx = 0;
    if (!jumpItems.length) {
      pop.innerHTML = '<div class="ms-jump-empty small muted">No matching sections or cards.</div>';
      pop.hidden = false;
      return;
    }
    pop.innerHTML = jumpItems.map(function (it, i) {
      var act = i === jumpIdx ? " is-active" : "";
      var bCls = it.kind === "ghost" ? " is-ghost" : (it.kind === "section" ? " is-sec" : "");
      return '<button type="button" class="ms-jump-row' + act + '" data-ms-jump-idx="' + i + '" role="option">'
        + '<span class="ms-jump-badge mono' + bCls + '">' + esc(it.badge) + "</span>"
        + '<span class="ms-jump-title truncate">' + esc(it.title) + "</span>"
        + '<span class="ms-jump-meta mono subtle truncate">' + esc(it.meta) + "</span></button>";
    }).join("");
    pop.hidden = false;
    var active = pop.querySelector(".ms-jump-row.is-active");
    if (active && active.scrollIntoView) active.scrollIntoView({ block: "nearest" });
  }

  function executeJump(index) {
    var it = jumpItems[index];
    if (!it) return;
    var b = bridge();
    closeJumpPop();
    var inp = document.getElementById("ms-quick-jump");
    if (inp) { inp.value = ""; inp.blur(); }
    if (it.kind === "section" && b && typeof b.jumpToSection === "function") {
      b.jumpToSection(it.id);
    } else if (it.kind === "slot" && b && typeof b.jumpToSlot === "function") {
      b.jumpToSlot(it.id);
    } else if (it.kind === "ghost" && typeof window.autocrankOpenCardModal === "function") {
      var sp = it.id.split("/");
      if (sp.length === 2) window.autocrankOpenCardModal(sp[0], sp[1]);
    }
  }

  shell.addEventListener("focusin", function (ev) {
    if (ev.target && ev.target.id === "ms-quick-jump") {
      jumpIdx = 0;
      renderJumpPop(ev.target.value);
    }
  });
  shell.addEventListener("input", function (ev) {
    if (ev.target && ev.target.id === "ms-quick-jump") {
      jumpIdx = 0;
      renderJumpPop(ev.target.value);
    }
  });
  shell.addEventListener("keydown", function (ev) {
    if (!ev.target || ev.target.id !== "ms-quick-jump") return;
    if (ev.key === "ArrowDown" && jumpItems.length) {
      ev.preventDefault();
      jumpIdx = (jumpIdx + 1) % jumpItems.length;
      renderJumpPop(ev.target.value);
    } else if (ev.key === "ArrowUp" && jumpItems.length) {
      ev.preventDefault();
      jumpIdx = (jumpIdx - 1 + jumpItems.length) % jumpItems.length;
      renderJumpPop(ev.target.value);
    } else if (ev.key === "Enter" && jumpItems.length) {
      ev.preventDefault();
      executeJump(jumpIdx);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      closeJumpPop();
      ev.target.value = "";
      ev.target.blur();
    }
  });
  shell.addEventListener("mousedown", function (ev) {
    var row = ev.target && ev.target.closest ? ev.target.closest("[data-ms-jump-idx]") : null;
    if (!row) return;
    ev.preventDefault();
    executeJump(parseInt(row.getAttribute("data-ms-jump-idx") || "0", 10));
  });
  document.addEventListener("click", function (ev) {
    var anc = shell.querySelector(".ms-jump-anchor");
    if (anc && !anc.contains(ev.target)) closeJumpPop();
  });

  // Keyboard support for Fisheye ribs (Enter/Space) and Gates drawer focus management (Tab/open/close)
  window.autocrankSyncManuscriptGatesFocus = function (isOpen, wasOpen) {
    var rightEl = document.getElementById("ms-right");
    var gatesBtn = document.getElementById("ms-gates-btn");
    if (isOpen && !wasOpen && rightEl) {
      var firstFoc = rightEl.querySelector("button:not([disabled]), [href], input:not([disabled]), select:not([disabled])");
      if (firstFoc) firstFoc.focus(); else rightEl.focus();
    } else if (!isOpen && wasOpen && gatesBtn && !shell.dataset.msSkipGatesFocusRestore) {
      gatesBtn.focus();
    }
    delete shell.dataset.msSkipGatesFocusRestore;
  };
  shell.addEventListener("keydown", function (ev) {
    var rib = ev.target && ev.target.closest ? ev.target.closest(".ms-rib-row[data-ms-rib]") : null;
    if (rib && (ev.key === "Enter" || ev.key === " ")) {
      ev.preventDefault();
      var sid = rib.getAttribute("data-ms-rib");
      rib.click();
      if (sid) {
        var colBtn = shell.querySelector('[data-ms-collapse-sec="' + CSS.escape(sid) + '"]');
        if (colBtn && !colBtn.closest("[hidden]")) colBtn.focus();
      }
      return;
    }
    var col = ev.target && ev.target.closest ? ev.target.closest("[data-ms-collapse-sec]") : null;
    if (col && (ev.key === "Enter" || ev.key === " ")) {
      var cSid = col.getAttribute("data-ms-collapse-sec");
      setTimeout(function () {
        var nextRib = cSid ? shell.querySelector('.ms-rib-row[data-ms-rib="' + CSS.escape(cSid) + '"]') : null;
        if (nextRib && !nextRib.hidden) nextRib.focus();
      }, 0);
      return;
    }
    if (ev.key === "Tab") {
      var rightEl = document.getElementById("ms-right");
      if (!rightEl || rightEl.hidden) return;
      var foc = Array.from(rightEl.querySelectorAll('button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'))
        .filter(function (el) { return !el.hidden && !el.closest("[hidden]"); });
      if (!foc.length) return;
      var first = foc[0];
      var last = foc[foc.length - 1];
      if (ev.shiftKey && (document.activeElement === first || document.activeElement === rightEl)) {
        ev.preventDefault();
        last.focus();
      } else if (!ev.shiftKey && document.activeElement === last) {
        ev.preventDefault();
        first.focus();
      }
    }
  });
})();
