(function () {
  var renderLatexPreview = null;

  // Manuscript writing assistant: undo-safe textarea insertion, unified Ctrl/Cmd+S saving,
  // \ref{ / \cite{ autocomplete, rich XSS-safe LaTeX preview (shared by Split preview & Prose),
  // inline prose Preview + +\ref/+\cite triggers, and keyboard-navigable / Jump palette.
  (function () {
    var shell = document.getElementById("ms-shell");
    if (!shell) return;

    function bridge() { return window.Autocrank.manuscript || null; }
    var esc = window.Autocrank.dom.esc;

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
    window.Autocrank.insertTextareaText = insertTextareaText;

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
    renderLatexPreview = renderLatexBlock;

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
      if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(prev);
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
      } else if (it.kind === "ghost" && typeof window.Autocrank.openCardModal === "function") {
        var sp = it.id.split("/");
        if (sp.length === 2) window.Autocrank.openCardModal(sp[0], sp[1]);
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
    window.Autocrank.syncManuscriptGatesFocus = function (isOpen, wasOpen) {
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

  // Manuscript slot interactions: Edit LaTeX with auto-grow, REFS insert,
  // live symbol check, XSS-safe Split preview, PROOF 4-way mode bar, and Section TeX save.
  (function () {
    var shell = document.getElementById("ms-shell");
    if (!shell) return;
    var lastActiveTa = null;

    function bridge() { return window.Autocrank.manuscript || null; }
    var esc = window.Autocrank.dom.esc;
    function getSlug() {
      var b = bridge();
      return (b && b.cfg && b.cfg.slug) || shell.getAttribute("data-ms-slug") || "";
    }
    function getSourceSha() {
      var b = bridge();
      return (b && b.cfg && b.cfg.sourceSha) || "";
    }
    function getManifestSha() {
      var b = bridge();
      return (b && b.cfg && b.cfg.manifestSha) || "";
    }
    function ackVersion() {
      var b = bridge();
      if (b && typeof b.ackVersion === "function") b.ackVersion();
      else if (typeof window.Autocrank.ackWorkspaceVersion === "function") window.Autocrank.ackWorkspaceVersion();
    }
    function notify(msg, isErr) {
      var b = bridge();
      if (b && typeof b.showToast === "function") b.showToast(msg, !!isErr);
    }
    function redrawLoom() {
      var b = bridge();
      if (b && typeof b.redrawBrackets === "function") b.redrawBrackets();
    }

    function postJson(url, payload) {
      return window.Autocrank.dom.postJson(url, payload || {}, {
        headers: { "Accept": "application/json" }
      });
    }

    function autoGrow(ta) {
      if (!ta) return;
      var prevFlex = ta.style.flex;
      ta.style.flex = "0 0 auto";
      ta.style.minHeight = "0px";
      ta.style.height = "auto";
      var h = Math.max(58, ta.scrollHeight + 4);
      ta.style.minHeight = h + "px";
      ta.style.height = h + "px";
      ta.style.flex = prevFlex;
    }

    function growDrawerTextareas(drawer) {
      if (!drawer || drawer.hidden) return;
      drawer.querySelectorAll("textarea.ms-tex-ta").forEach(autoGrow);
    }

    function markPreviewOverfullMath(pane) {
      if (!pane || pane.hidden) return;
      var nodes = pane.querySelectorAll(".katex-display");
      var flags = [];
      for (var i = 0; i < nodes.length; i++) {
        var el = nodes[i];
        var cw = el.clientWidth;
        flags.push(cw ? (el.scrollWidth > cw + 2) : null);
      }
      for (var j = 0; j < nodes.length; j++) {
        var over = flags[j];
        if (over === null) continue;
        var node = nodes[j];
        node.classList.toggle("is-overfull", over);
        if (over) node.setAttribute("title", "Scroll horizontally to view full equation");
        else node.removeAttribute("title");
      }
    }

    function observeEditorWidth(drawer) {
      if (!drawer || drawer._msWidthObs || typeof ResizeObserver !== "function") return;
      var edCol = drawer.querySelector(".ms-inbeat-editor");
      if (!edCol) return;
      var lastW = Math.round(edCol.clientWidth || 0);
      var obs = new ResizeObserver(function () {
        if (drawer.hidden) return;
        var w = Math.round(edCol.clientWidth || 0);
        if (w > 0 && Math.abs(w - lastW) > 1) {
          lastW = w;
          growDrawerTextareas(drawer);
          var comp = drawer.querySelector("[data-ms-inbeat-companion]");
          if (comp && !comp.hidden) {
            comp.querySelectorAll("[data-ms-split-pane]").forEach(markPreviewOverfullMath);
          }
          redrawLoom();
        }
      });
      obs.observe(edCol);
      drawer._msWidthObs = obs;
    }

    function readSlotMeta(drawer) {
      if (!drawer) return { canonicalStmt: "", canonicalProof: "", mode: "full" };
      if (drawer._msMeta) return drawer._msMeta;
      var el = drawer.querySelector("[data-ms-slot-meta]");
      var parsed = {};
      if (el) {
        try { parsed = JSON.parse(el.textContent || "{}") || {}; } catch (_) {}
      }
      drawer._msMeta = {
        canonicalStmt: String(parsed.canonicalStmt || ""),
        canonicalProof: String(parsed.canonicalProof || ""),
        mode: String(parsed.mode || "full")
      };
      return drawer._msMeta;
    }

    // Extract distinct LaTeX math symbols/commands from canonical statement for preservation check.
    function extractKeySymbols(tex) {
      if (!tex) return [];
      var seen = Object.create(null);
      var out = [];
      var re = /\\(?:mathcal|mathbb|mathrm|mathfrak|operatorname)\{[A-Za-z0-9_]+\}(?:_[A-Za-z0-9_{}]+)?|\\[a-zA-Z]{3,}(?:_[A-Za-z0-9]+)?/g;
      var ignore = {
        "\\begin": 1, "\\end": 1, "\\ref": 1, "\\eqref": 1, "\\cite": 1, "\\label": 1,
        "\\textbf": 1, "\\emph": 1, "\\textit": 1, "\\texttt": 1, "\\text": 1, "\\quad": 1,
        "\\qquad": 1, "\\left": 1, "\\right": 1, "\\frac": 1, "\\sum": 1, "\\prod": 1, "\\cdot": 1, "\\dots": 1
      };
      var m;
      while ((m = re.exec(tex)) !== null) {
        var tok = m[0];
        if (ignore[tok] || seen[tok]) continue;
        seen[tok] = true;
        out.push(tok);
        if (out.length >= 16) break;
      }
      return out;
    }

    // Strictly XSS-safe preview formatter: shares the rich list + balanced-brace LaTeX renderer
    // shared with the writing assistant section above (fallback escapes raw input safely), then delegates math to KaTeX.
    function renderSafeLatexPreview(stmtTex, proofTex, mode) {
      var b = bridge();
      var graph = (b && b.cfg && b.cfg.loomGraph) || {};
      function blockHtml(raw, cls, lead) {
        if (!raw || !raw.trim()) return "";
        var body = typeof renderLatexPreview === "function"
          ? renderLatexPreview(raw, graph)
          : ("<p>" + esc(raw.trim()).replace(/\n\n+/g, "</p><p>").replace(/\n/g, "<br>") + "</p>");
        var leadHtml = lead ? ('<div class="ms-proof-lead-ro">' + esc(lead) + "</div>") : "";
        return '<div class="' + cls + '">' + leadHtml + body + "</div>";
      }
      var html = "";
      if (mode !== "proof") html += blockHtml(stmtTex, "ms-comp-stmt", "");
      if (mode !== "statement") {
        html += blockHtml(proofTex, "ms-comp-proof", mode === "sketch" ? "Proof sketch." : "Proof.");
      }
      return html || '<div class="small muted">Empty wording.</div>';
    }

    function renderSimpleLineDiff(beforeTxt, afterTxt) {
      var a = String(beforeTxt || "").replace(/\r\n/g, "\n").split("\n");
      var b = String(afterTxt || "").replace(/\r\n/g, "\n").split("\n");
      var setA = Object.create(null);
      var setB = Object.create(null);
      a.forEach(function (l) { setA[l] = true; });
      b.forEach(function (l) { setB[l] = true; });
      var lines = [];
      a.forEach(function (l) {
        if (!setB[l]) lines.push('<div class="ms-dline is-del"><span class="ms-dsig">-</span><span class="ms-dtxt">' + esc(l) + "</span></div>");
      });
      b.forEach(function (l) {
        if (!setA[l]) lines.push('<div class="ms-dline is-add"><span class="ms-dsig">+</span><span class="ms-dtxt">' + esc(l) + "</span></div>");
        else lines.push('<div class="ms-dline is-ctx"><span class="ms-dsig"> </span><span class="ms-dtxt">' + esc(l) + "</span></div>");
      });
      return lines.join("") || '<div class="small muted">Identical to canonical card.</div>';
    }

    function refreshEditorFeedback(drawer) {
      if (!drawer) return;
      var slotId = drawer.getAttribute("data-ms-slab-editor") || "";
      var meta = readSlotMeta(drawer);
      var stmtTa = drawer.querySelector("[data-ms-slot-stmt]");
      var proofTa = drawer.querySelector("[data-ms-slot-proof]");
      var curStmt = stmtTa ? stmtTa.value : "";
      var curProof = proofTa ? proofTa.value : "";

      // 1. Live symbol preservation check
      var stEl = drawer.querySelector("[data-ms-sym-status]");
      var drEl = drawer.querySelector("[data-ms-sym-dropped]");
      var syms = extractKeySymbols(meta.canonicalStmt);
      if (stEl && drEl && stmtTa && syms.length) {
        var dropped = syms.filter(function (sym) { return curStmt.indexOf(sym) < 0; });
        stEl.className = "mono ms-sym-status " + (dropped.length ? "t-err" : "subtle");
        stEl.title = dropped.length
          ? ("Local wording is missing " + dropped.length + " key symbol(s) from the canonical statement")
          : ("All " + syms.length + " tracked mathematical symbols from the canonical statement appear in your local wording");
        stEl.textContent = dropped.length
          ? (dropped.length + " symbol" + (dropped.length === 1 ? "" : "s") + " dropped")
          : (syms.length + "/" + syms.length + " sym");
        if (dropped.length) {
          drEl.hidden = false;
          drEl.innerHTML = '<span class="mono t-err">Dropped from statement:</span>'
            + dropped.map(function (d) { return '<span class="ms-sym-miss mono">' + esc(d) + "</span>"; }).join("");
        } else {
          drEl.hidden = true;
          drEl.innerHTML = "";
        }
      }

      // 2. Opt-in Split preview companion panes
      var comp = drawer.querySelector("[data-ms-inbeat-companion]");
      if (!comp || comp.hidden) return;
      var prevPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|preview") + '"]');
      var canonPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|canonical") + '"]');
      var diffPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|diff") + '"]');

      if (prevPane && !prevPane.hidden) {
        prevPane.innerHTML = renderSafeLatexPreview(curStmt, curProof, meta.mode);
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(prevPane);
        markPreviewOverfullMath(prevPane);
      }
      if (canonPane && !canonPane.hidden && canonPane.dataset.msCanonDone !== "1") {
        canonPane.innerHTML = renderSafeLatexPreview(meta.canonicalStmt, meta.canonicalProof, meta.mode);
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(canonPane);
        canonPane.dataset.msCanonDone = "1";
        markPreviewOverfullMath(canonPane);
      } else if (canonPane && !canonPane.hidden) {
        markPreviewOverfullMath(canonPane);
      }
      if (diffPane && !diffPane.hidden) {
        var beforeAll = [meta.canonicalStmt, meta.canonicalProof].filter(Boolean).join("\n\n");
        var afterAll = [curStmt, curProof].filter(Boolean).join("\n\n");
        diffPane.innerHTML = renderSimpleLineDiff(beforeAll, afterAll);
      }
    }

    function setSlotEditing(slab, editing) {
      if (!slab) return;
      var host = slab.querySelector(".ms-slab-editor-host");
      var body = slab.querySelector(".ms-card-slab-body");
      if (!editing) {
        slab.classList.remove("is-editing");
        if (host) host.hidden = true;
        var oldDrawer = slab.querySelector(".ms-slab-editor");
        if (oldDrawer) oldDrawer.hidden = true;
        if (body) body.hidden = false;
        window.Autocrank.dirty = !!shell.querySelector(".is-editing");
        redrawLoom();
        return;
      }

      var openLoadedDrawer = function (drawer) {
        var b = bridge();
        var sid = slab.getAttribute("data-ms-slot");
        if (b && typeof b.unfoldBeat === "function") b.unfoldBeat(sid);
        if (b && typeof b.focusBeat === "function") {
          b.focusBeat(sid, { skipPdf: true });
        }
        slab.classList.add("is-editing");
        if (host) host.hidden = false;
        if (drawer) drawer.hidden = false;
        if (body) body.hidden = true;
        window.Autocrank.dirty = true;
        if (drawer) {
          observeEditorWidth(drawer);
          growDrawerTextareas(drawer);
          refreshEditorFeedback(drawer);
          var firstTa = drawer.querySelector("textarea");
          if (firstTa) {
            lastActiveTa = firstTa;
            firstTa.focus();
          }
        }
        redrawLoom();
      };

      var existingDrawer = slab.querySelector(".ms-slab-editor");
      if (existingDrawer) {
        openLoadedDrawer(existingDrawer);
        return;
      }
      if (!host || host.dataset.msLoading === "1") return;
      host.dataset.msLoading = "1";
      var slotId = host.getAttribute("data-ms-slab-editor-host") || slab.getAttribute("data-ms-slot") || "";
      var ckey = host.getAttribute("data-ms-container") || "";
      var idx = host.getAttribute("data-ms-idx") || "0";
      var url = "/manuscript/" + encodeURIComponent(getSlug())
        + "/slot/editor?slot=" + encodeURIComponent(slotId)
        + "&container=" + encodeURIComponent(ckey)
        + "&index=" + encodeURIComponent(idx);
      fetch(url, { headers: { "Accept": "text/html" }, cache: "no-store" })
        .then(function (r) {
          if (!r.ok) throw new Error("HTTP " + r.status);
          return r.text();
        })
        .then(function (html) {
          host.dataset.msLoading = "";
          host.innerHTML = html;
          openLoadedDrawer(host.querySelector(".ms-slab-editor"));
        })
        .catch(function (err) {
          host.dataset.msLoading = "";
          notify("Failed to load slot editor: " + ((err && err.message) || "error"), true);
        });
    }

    function saveSlotEditor(slotId) {
      var b = bridge();
      var drawer = shell.querySelector('.ms-slab-editor[data-ms-slab-editor="' + CSS.escape(slotId) + '"]');
      if (!drawer) return;
      var slab = drawer.closest(".ms-card-slab");

      var rawTa = drawer.querySelector("[data-ms-slot-raw]");
      var stmtTa = drawer.querySelector("[data-ms-slot-stmt]");
      var proofTa = drawer.querySelector("[data-ms-slot-proof]");
      var envSel = drawer.querySelector("[data-ms-slot-env]");
      var titleInp = drawer.querySelector("[data-ms-slot-title]");
      var hideTitleChk = drawer.querySelector("[data-ms-slot-hide-title]");
      var backingInp = drawer.querySelector("[data-ms-slot-backing]");
      var saveBtn = drawer.querySelector("[data-ms-slot-save]");
      if (saveBtn) { saveBtn.disabled = true; saveBtn.textContent = "Saving..."; }

      var editPayload = {
        slot: slotId,
        expected_source_sha256: getSourceSha(),
        expected_manifest_sha256: getManifestSha()
      };
      if (rawTa) {
        editPayload.raw_body = rawTa.value;
      } else {
        if (stmtTa) editPayload.statement = stmtTa.value;
        if (proofTa) editPayload.proof = proofTa.value;
      }
      if (envSel) editPayload.env = envSel.value;
      if (titleInp || hideTitleChk) {
        var hide = !!(hideTitleChk && hideTitleChk.checked);
        var val = titleInp ? titleInp.value.trim() : "";
        if (hide) editPayload.display_title = "";
        else if (val) editPayload.display_title = val;
        else editPayload.clear_display_title = true;
      }
      if (backingInp) {
        editPayload.backing = backingInp.value.split(",").map(function (s) { return s.trim(); }).filter(Boolean);
      }

      postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/slot/edit", editPayload).then(function (res) {
        if (!res.ok || !res.body || !res.body.ok) {
          if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
          notify((res.body && res.body.error) || "Failed to save slot wording.", true);
          return;
        }
        if (b && b.cfg && res.body.source_sha256) b.cfg.sourceSha = res.body.source_sha256;
        if (slab) setSlotEditing(slab, false);
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
      }).catch(function (err) {
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
        notify("Failed to save slot wording: " + ((err && err.message) || "error"), true);
      });
    }

    function saveSectionTex(secId) {
      var wrap = shell.querySelector('.ms-sec-tex-wrap[data-ms-sec-tex="' + CSS.escape(secId) + '"]');
      if (!wrap) return;
      var saveBtn = wrap.querySelector("[data-ms-sec-tex-save]");
      if (saveBtn) { saveBtn.disabled = true; saveBtn.textContent = "Saving..."; }
      var blocks = [];
      wrap.querySelectorAll(".ms-sec-tex-blk").forEach(function (blk) {
        var kind = blk.getAttribute("data-ms-stex-kind");
        var id = blk.getAttribute("data-ms-stex-id");
        if (!kind || !id) return;
        var entry = { kind: kind, id: id };
        blk.querySelectorAll("textarea[data-ms-stex-field]").forEach(function (ta) {
          entry[ta.getAttribute("data-ms-stex-field")] = ta.value;
        });
        blocks.push(entry);
      });
      postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/section/save", {
        sec_id: secId,
        blocks: blocks,
        expected_source_sha256: getSourceSha()
      }).then(function (res) {
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section TeX"; }
        if (!res.ok || !res.body || !res.body.ok) {
          notify((res.body && res.body.error) || "Failed to save section TeX.", true);
          return;
        }
        wrap.hidden = true;
        wrap.classList.remove("is-editing");
        var sec = wrap.closest(".ms-sec-block");
        var body = sec && sec.querySelector(":scope > .ms-sec-body");
        if (body) body.hidden = false;
        window.Autocrank.dirty = !!shell.querySelector(".is-editing");
        var b = bridge();
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
      }).catch(function (err) {
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section TeX"; }
        notify("Section TeX save failed: " + ((err && err.message) || "error"), true);
      });
    }

    function insertRefAtCursor(labelKey) {
      if (!labelKey) return;
      var ta = (lastActiveTa && document.contains(lastActiveTa) && !lastActiveTa.closest("[hidden]"))
        ? lastActiveTa
        : shell.querySelector(".is-editing textarea.ms-tex-ta, .ms-prose-block.is-editing textarea, .ms-sec-tex-wrap:not([hidden]) textarea");
      var snip = "\\ref{" + labelKey + "}";
      if (!ta) {
        notify("Open Edit LaTeX on a card or prose block to insert " + snip, false);
        return;
      }
      var pos = ta.selectionStart != null ? ta.selectionStart : ta.value.length;
      var end = ta.selectionEnd != null ? ta.selectionEnd : pos;
      if (typeof window.Autocrank.insertTextareaText === "function") {
        window.Autocrank.insertTextareaText(ta, pos, end, snip);
      } else {
        ta.value = ta.value.slice(0, pos) + snip + ta.value.slice(end);
        ta.dispatchEvent(new Event("input", { bubbles: true }));
        ta.focus();
        ta.setSelectionRange(pos + snip.length, pos + snip.length);
      }
    }

    shell.addEventListener("focusin", function (ev) {
      var ta = ev.target && ev.target.closest ? ev.target.closest("textarea") : null;
      if (ta) lastActiveTa = ta;
    });

    var previewDebounceTimers = new WeakMap();
    var previewLastRunAt = new WeakMap();

    function scheduleEditorFeedback(drawer) {
      if (!drawer) return;
      var now = Date.now();
      var last = previewLastRunAt.get(drawer) || 0;
      var prev = previewDebounceTimers.get(drawer);
      if (prev) clearTimeout(prev);
      if (now - last >= 150) {
        previewLastRunAt.set(drawer, now);
        previewDebounceTimers.delete(drawer);
        refreshEditorFeedback(drawer);
        return;
      }
      previewDebounceTimers.set(drawer, setTimeout(function () {
        previewDebounceTimers.delete(drawer);
        previewLastRunAt.set(drawer, Date.now());
        refreshEditorFeedback(drawer);
      }, 150));
    }

    shell.addEventListener("input", function (ev) {
      var ta = ev.target && ev.target.closest ? ev.target.closest("textarea.ms-tex-ta") : null;
      if (!ta) return;
      autoGrow(ta);
      var drawer = ta.closest(".ms-slab-editor");
      if (drawer) scheduleEditorFeedback(drawer);
      redrawLoom();
    });

    document.addEventListener("click", function (ev) {
      var target = ev.target && ev.target.closest ? ev.target : null;
      if (!target || !shell.contains(target)) return;

      // 1. Paper header meta edit
      if (target.closest("[data-ms-open-meta]")) {
        var hdr = document.getElementById("ms-paper-header");
        var ed = document.getElementById("ms-meta-editor");
        if (ed && hdr) {
          var nextOpen = ed.hidden;
          ed.hidden = !nextOpen;
          hdr.classList.toggle("is-editing", nextOpen);
          window.Autocrank.dirty = !!shell.querySelector(".is-editing");
        }
        return;
      }
      if (target.closest("[data-ms-cancel-meta]")) {
        var hdrC = document.getElementById("ms-paper-header");
        var edC = document.getElementById("ms-meta-editor");
        if (edC) edC.hidden = true;
        if (hdrC) hdrC.classList.remove("is-editing");
        window.Autocrank.dirty = !!shell.querySelector(".is-editing");
        return;
      }
      var saveMeta = target.closest("[data-ms-save-meta]");
      if (saveMeta) {
        var tInp = document.getElementById("ms-meta-title");
        var aInp = document.getElementById("ms-meta-authors");
        var absChk = document.getElementById("ms-meta-abs-en");
        saveMeta.disabled = true;
        postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/meta", {
          title: tInp ? tInp.value : undefined,
          authors: aInp ? aInp.value : undefined,
          abstract_enabled: absChk ? !!absChk.checked : undefined
        }).then(function (res) {
          saveMeta.disabled = false;
          if (!res.ok || !res.body || !res.body.ok) {
            notify((res.body && res.body.error) || "Failed to update paper header.", true);
            return;
          }
          var hdrM = document.getElementById("ms-paper-header");
          var edM = document.getElementById("ms-meta-editor");
          if (edM) edM.hidden = true;
          if (hdrM) hdrM.classList.remove("is-editing");
          var b = bridge();
          if (b && typeof b.applyPartial === "function" && res.body.partial) {
            b.applyPartial(res.body.partial, null, null);
          }
          ackVersion();
        }).catch(function (err) {
          saveMeta.disabled = false;
          notify("Failed to update paper header: " + ((err && err.message) || "network error"), true);
        });
        return;
      }

      // 2. PROOF 4-way segmented bar (Included | Sketch | Defer to §A | Omit)
      var pmBtn = target.closest("[data-ms-proof-mode]");
      if (pmBtn) {
        ev.stopPropagation();
        var pp = (pmBtn.getAttribute("data-ms-proof-mode") || "").split("|");
        var b = bridge();
        if (pp[0] && pp[1] && b && typeof b.sendStructure === "function") {
          b.sendStructure({ op: "set_proof_mode", slot: pp[0], placement: pp[1] });
        }
        return;
      }

      // 3. REFS quick-insert chip
      var refBtn = target.closest("[data-ms-ins-ref]");
      if (refBtn) {
        ev.stopPropagation();
        insertRefAtCursor(refBtn.getAttribute("data-ms-ins-ref"));
        return;
      }

      // 4. Stage-3 Edit LaTeX open / cancel / save / split preview / tabs / splice backing
      var editBtn = target.closest("[data-ms-edit-slot]");
      if (editBtn) {
        ev.stopPropagation();
        var slab = editBtn.closest(".ms-card-slab");
        if (slab) setSlotEditing(slab, !slab.classList.contains("is-editing"));
        return;
      }
      var cancelBtn = target.closest("[data-ms-slot-cancel]");
      if (cancelBtn) {
        ev.stopPropagation();
        var slabC = cancelBtn.closest(".ms-card-slab");
        if (slabC) setSlotEditing(slabC, false);
        return;
      }
      var saveBtn = target.closest("[data-ms-slot-save]");
      if (saveBtn) {
        ev.stopPropagation();
        var sId = saveBtn.getAttribute("data-ms-slot-save");
        if (sId) saveSlotEditor(sId);
        return;
      }
      var splitTog = target.closest("[data-ms-toggle-split-edit]");
      if (splitTog) {
        ev.stopPropagation();
        var drawer = splitTog.closest(".ms-slab-editor");
        if (drawer) {
          var grid = drawer.querySelector("[data-ms-inbeat-grid]");
          var comp = drawer.querySelector("[data-ms-inbeat-companion]");
          if (grid && comp) {
            var nextOn = comp.hidden;
            comp.hidden = !nextOn;
            grid.classList.toggle("is-split", nextOn);
            splitTog.classList.toggle("is-on", nextOn);
            splitTog.setAttribute("aria-pressed", nextOn ? "true" : "false");
            growDrawerTextareas(drawer);
            if (nextOn) refreshEditorFeedback(drawer);
            redrawLoom();
          }
        }
        return;
      }
      var splitTab = target.closest("[data-ms-split-tab]");
      if (splitTab) {
        ev.stopPropagation();
        var stp = (splitTab.getAttribute("data-ms-split-tab") || "").split("|");
        var drw = splitTab.closest(".ms-slab-editor");
        if (drw && stp[1]) {
          drw.querySelectorAll("[data-ms-split-tab]").forEach(function (btn) {
            btn.classList.toggle("is-active", btn === splitTab);
          });
          drw.querySelectorAll("[data-ms-split-pane]").forEach(function (pane) {
            pane.hidden = pane.getAttribute("data-ms-split-pane") !== (stp[0] + "|" + stp[1]);
          });
          refreshEditorFeedback(drw);
        }
        return;
      }
      var spliceBtn = target.closest("[data-ms-splice-backing]");
      if (spliceBtn) {
        ev.stopPropagation();
        var spId = spliceBtn.getAttribute("data-ms-splice-backing");
        if (!spId) return;
        if (!window.confirm("Append the formatted proofs of attached backing helper cards into this slot's local proof wording?")) return;
        spliceBtn.disabled = true;
        postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/slot/splice-backing", {
          slot: spId,
          expected_source_sha256: getSourceSha()
        }).then(function (res) {
          spliceBtn.disabled = false;
          if (!res.ok || !res.body || !res.body.ok) {
            notify((res.body && res.body.error) || "Failed to splice backing helper proofs.", true);
            return;
          }
          var b = bridge();
          if (b && b.cfg && res.body.source_sha256) b.cfg.sourceSha = res.body.source_sha256;
          var drawer = spliceBtn.closest(".ms-slab-editor");
          var pfTa = drawer ? drawer.querySelector("[data-ms-slot-proof]") : null;
          if (pfTa && typeof res.body.spliced_proof_tex === "string" && res.body.spliced_proof_tex.trim()) {
            var cur = (pfTa.value || "").trim();
            pfTa.value = cur ? (cur + "\n\n" + res.body.spliced_proof_tex) : res.body.spliced_proof_tex;
            autoGrow(pfTa);
            if (drawer) refreshEditorFeedback(drawer);
            redrawLoom();
          }
          if (b && typeof b.applyPartial === "function" && res.body.partial) {
            b.applyPartial(res.body.partial, null, null);
          }
          ackVersion();
        }).catch(function (err) {
          spliceBtn.disabled = false;
          notify("Failed to splice backing helper proofs: " + ((err && err.message) || "network error"), true);
        });
        return;
      }

      // 5. Structured Section TeX unfurl & atomic save
      var unfBtn = target.closest("[data-ms-sec-unfurl]");
      if (unfBtn) {
        ev.stopPropagation();
        var suId = unfBtn.getAttribute("data-ms-sec-unfurl");
        var sec = suId && document.getElementById("ms-sec-" + suId);
        if (sec) {
          var wrap = sec.querySelector(':scope > .ms-sec-tex-wrap[data-ms-sec-tex="' + CSS.escape(suId) + '"]');
          var body = sec.querySelector(":scope > .ms-sec-body");
          if (wrap && body) {
            var opening = wrap.hidden;
            wrap.hidden = !opening;
            wrap.classList.toggle("is-editing", opening);
            body.hidden = opening;
            var hdrBtn = sec.querySelector('.ms-sec-head [data-ms-sec-unfurl="' + CSS.escape(suId) + '"]');
            if (hdrBtn) {
              hdrBtn.classList.toggle("is-on", opening);
              hdrBtn.textContent = opening ? "Done § TeX" : "Section TeX";
            }
            if (opening) wrap.querySelectorAll("textarea.ms-tex-ta").forEach(autoGrow);
            window.Autocrank.dirty = !!shell.querySelector(".is-editing");
            redrawLoom();
          }
        }
        return;
      }
      var secSave = target.closest("[data-ms-sec-tex-save]");
      if (secSave) {
        ev.stopPropagation();
        var ssId = secSave.getAttribute("data-ms-sec-tex-save");
        if (ssId) saveSectionTex(ssId);
      }
    });

    // Standing setup checkbox on prose blocks
    document.addEventListener("change", function (ev) {
      var chk = ev.target && ev.target.closest ? ev.target.closest("[data-ms-prose-setup]") : null;
      if (!chk || !shell.contains(chk)) return;
      var pid = chk.getAttribute("data-ms-prose-setup");
      var b = bridge();
      if (pid && b && typeof b.sendStructure === "function") {
        b.sendStructure({ op: "set_prose_setup", prose_id: pid, setup: !!chk.checked });
      }
    });

    // Expose Stage-3 opener for double-click shortcut in manuscript.js
    window.Autocrank.openManuscriptSlotEditor = function (slab) {
      setSlotEditing(slab, true);
    };
  })();

  // Manuscript audit module: per-slot Statement Fidelity & Proof Audit launches,
  // whole-draft Seam Audit async launch + live streaming + cancellation, and report modal.
  (function () {
    var shell = document.getElementById("ms-shell");
    if (!shell) return;

    var activeEs = null;
    var activeJobId = null;
    var refreshTimer = 0;

    function bridge() {
      return window.Autocrank.manuscript || null;
    }

    function getSlug() {
      var b = bridge();
      if (b && b.cfg && b.cfg.slug) return b.cfg.slug;
      return shell.getAttribute("data-ms-slug") || "";
    }

    function getCsrf() {
      return window.Autocrank.dom ? window.Autocrank.dom.csrf() : "";
    }

    function readAuditOptions() {
      var form = document.querySelector("[data-ms-seam-form]");
      var driver = "";
      var model = "";
      var effort = "";
      if (form) {
        var dEl = form.querySelector('select[name="driver"]');
        var mEl = form.querySelector('input[name="model"]');
        var eEl = form.querySelector('select[name="effort"]');
        if (dEl) driver = dEl.value || "";
        if (mEl) model = (mEl.value || "").trim();
        if (eEl) effort = eEl.value || "";
      }
      return { driver: driver, model: model, effort: effort };
    }

    function ensureLiveJobBox(label, jobId) {
      var b = bridge();
      if (b && typeof b.setRightTab === "function") {
        b.setRightTab("seam");
      }
      var box = document.getElementById("ms-live-job-box");
      if (!box) {
        var seamPanel = document.querySelector('[data-ms-rpanel="seam"] .ms-rr-sec');
        if (!seamPanel) return null;
        box = document.createElement("div");
        box.className = "ms-job-box";
        box.id = "ms-live-job-box";
        seamPanel.appendChild(box);
      }
      var esc = window.Autocrank.dom ? window.Autocrank.dom.esc : function (s) { return String(s || ""); };
      box.hidden = false;
      box.innerHTML =
        '<div class="ms-job-head">' +
          '<span class="small muted">' + esc(label || "Live audit output") + "</span>" +
          '<button type="button" class="btn ms-xs err-quiet" id="ms-job-cancel-btn" data-ms-cancel-job="' + esc(jobId) + '">Cancel</button>' +
        "</div>" +
        '<pre id="job-live-log" data-job-id="' + esc(jobId) + '" class="mono small" role="log" aria-live="polite" aria-atomic="false"></pre>';
      return box.querySelector("#job-live-log");
    }

    function closeStream() {
      if (refreshTimer) {
        clearTimeout(refreshTimer);
        refreshTimer = 0;
      }
      if (activeEs) {
        try { activeEs.close(); } catch (_) {}
        activeEs = null;
      }
      if (window.Autocrank.jobES) {
        try { window.Autocrank.jobES.close(); } catch (_) {}
        window.Autocrank.jobES = null;
      }
    }

    function streamJob(jobId, label) {
      if (!jobId || typeof EventSource !== "function") return;
      closeStream();
      activeJobId = jobId;
      var logEl = document.getElementById("job-live-log");
      if (!logEl || logEl.getAttribute("data-job-id") !== jobId) {
        logEl = ensureLiveJobBox(label, jobId);
      }
      if (!logEl) return;
      logEl._msStreamed = true;
      var es = new EventSource("/api/jobs/" + encodeURIComponent(jobId) + "/stream");
      activeEs = es;
      window.Autocrank.jobES = es;

      function finishJob(refresh) {
        closeStream();
        var cancelBtn = document.getElementById("ms-job-cancel-btn");
        if (cancelBtn) {
          cancelBtn.disabled = true;
          cancelBtn.hidden = true;
        }
        if (refresh) {
          var b = bridge();
          if (b && typeof b.refreshPartial === "function") {
            refreshTimer = setTimeout(function () {
              refreshTimer = 0;
              if (activeJobId === jobId) b.refreshPartial();
            }, 180);
          }
        }
      }

      var auditAppender = window.Autocrank.dom.createLogAppender(logEl);
      es.onmessage = function (ev) {
        var line = ev.data || "";
        auditAppender.push(line);
        if (line.indexOf("[done]") === 0) {
          auditAppender.flushNow();
          finishJob(true);
        } else if (line.indexOf("[error]") === 0) {
          auditAppender.flushNow();
          finishJob(false);
        }
      };
      es.onerror = function () {
        auditAppender.flushNow();
        if (!logEl.textContent.trim()) {
          logEl.textContent += "[error] Audit stream closed unexpectedly.\n";
        }
        finishJob(false);
      };
    }

    function launchAsyncPost(url, params, label) {
      var body = new URLSearchParams();
      body.set("csrf", getCsrf());
      Object.keys(params).forEach(function (k) {
        if (params[k] !== undefined && params[k] !== null) {
          body.set(k, String(params[k]));
        }
      });
      return fetch(url, {
        method: "POST",
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          "X-Autocrank-CSRF": getCsrf(),
          "x-autocrank-async": "1"
        },
        body: body.toString()
      })
        .then(function (r) {
          return r.json().catch(function () { return { ok: false, error: "HTTP " + r.status }; });
        })
        .then(function (data) {
          if (!data || !data.ok || !data.job_id) {
            var logEl = ensureLiveJobBox(label, "");
            if (logEl) {
              logEl.textContent = "[error] " + ((data && data.error) || "Failed to start audit");
            }
            var cancelBtn = document.getElementById("ms-job-cancel-btn");
            if (cancelBtn) cancelBtn.hidden = true;
            return;
          }
          streamJob(data.job_id, label);
        })
        .catch(function (err) {
          var logEl = ensureLiveJobBox(label, "");
          if (logEl) logEl.textContent = "[error] " + (err && err.message ? err.message : "Network error");
          var cancelBtn = document.getElementById("ms-job-cancel-btn");
          if (cancelBtn) cancelBtn.hidden = true;
        });
    }

    function openAuditReport(kind, slot) {
      var slug = getSlug();
      var dlg = document.getElementById("ms-ref-report-modal");
      if (!slug || !dlg || typeof window.Autocrank.openRefereeReportModal !== "function") return;
      var url = "/manuscript/" + encodeURIComponent(slug) + "/audit-report?kind=" + encodeURIComponent(kind || "seam");
      if (slot) url += "&slot=" + encodeURIComponent(slot);
      fetch(url, { headers: { "Accept": "application/json" }, cache: "no-store" })
        .then(function (r) {
          return r.json().catch(function () { return null; }).then(function (data) {
            return { ok: r.ok, data: data };
          });
        })
        .then(function (res) {
          if (res.ok && res.data && !res.data.error) {
            window.Autocrank.openRefereeReportModal(dlg, res.data);
          } else {
            toast((res.data && res.data.error) || "Could not load audit report.", true);
          }
        })
        .catch(function () { toast("Network error loading audit report.", true); });
    }

    // Intercept Seam Audit form submission for live streaming + cancellation.
    shell.addEventListener("submit", function (ev) {
      var form = ev.target && ev.target.closest ? ev.target.closest("[data-ms-seam-form]") : null;
      if (!form) return;
      ev.preventDefault();
      var slug = getSlug();
      if (!slug) return;
      var opts = readAuditOptions();
      launchAsyncPost(
        "/manuscript/" + encodeURIComponent(slug) + "/verify",
        opts,
        "Live seam audit output"
      );
    });

    // Click delegation for per-slot Statement Fidelity, Proof Audit, Cancel, and View Report.
    shell.addEventListener("click", function (ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("button") : null;
      if (!btn) return;

      var fidSlot = btn.getAttribute("data-ms-slot-fidelity");
      if (fidSlot) {
        ev.preventDefault();
        var slug = getSlug();
        if (!slug) return;
        var opts = readAuditOptions();
        opts.slot = fidSlot;
        launchAsyncPost(
          "/manuscript/" + encodeURIComponent(slug) + "/slot/fidelity",
          opts,
          "Statement fidelity · " + fidSlot
        );
        return;
      }

      var proofSlot = btn.getAttribute("data-ms-slot-proof");
      if (proofSlot) {
        ev.preventDefault();
        var slug2 = getSlug();
        if (!slug2) return;
        var opts2 = readAuditOptions();
        opts2.slot = proofSlot;
        launchAsyncPost(
          "/manuscript/" + encodeURIComponent(slug2) + "/slot/audit-proof",
          opts2,
          "Proof audit · " + proofSlot
        );
        return;
      }

      var cancelJid = btn.getAttribute("data-ms-cancel-job");
      if (cancelJid) {
        ev.preventDefault();
        var prevCancelLbl = btn.textContent;
        btn.disabled = true;
        btn.textContent = "Cancelling...";
        fetch("/api/jobs/" + encodeURIComponent(cancelJid) + "/cancel", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Autocrank-CSRF": getCsrf()
          },
          body: "{}"
        }).then(function (r) {
          if (!r.ok) throw new Error("HTTP " + r.status);
        }).catch(function () {
          btn.disabled = false;
          btn.textContent = prevCancelLbl;
          toast("Could not cancel audit job.", true);
        });
        return;
      }

      var reportKind = btn.getAttribute("data-ms-open-report");
      if (reportKind) {
        ev.preventDefault();
        openAuditReport(reportKind, btn.getAttribute("data-ms-report-slot") || "");
      }
    });

    // Boot live streaming if server rendered an active ?job=... box on page load.
    var initialLog = document.getElementById("job-live-log");
    if (initialLog && !initialLog._msStreamed) {
      var initJid = initialLog.getAttribute("data-job-id");
      if (initJid) streamJob(initJid, "Live audit output");
    }
  })();
})();
