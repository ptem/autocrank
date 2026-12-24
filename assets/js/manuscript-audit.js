(function () {
  function renderPlainTexFallback(raw) {
    var esc = window.Autocrank.dom.esc;
    var trimmed = String(raw || "").replace(/\r\n/g, "\n").trim();
    if (!trimmed) return "";
    return "<p>" + esc(trimmed).replace(/\n\n+/g, "</p><p>").replace(/\n/g, "<br>") + "</p>";
  }

  function fetchServerTexPreview(slug, blocks) {
    var hasAny = blocks.some(function (b) { return b && String(b).trim(); });
    if (!slug || !hasAny) {
      return Promise.resolve({ ok: true, html: blocks.map(function () { return ""; }) });
    }
    return window.Autocrank.dom
      .postJson("/manuscript/" + encodeURIComponent(slug) + "/preview-tex", { blocks: blocks })
      .then(function (res) {
        if (res && res.ok && res.body && res.body.ok && Array.isArray(res.body.html)) {
          return { ok: true, html: res.body.html };
        }
        return { ok: false, html: null };
      })
      .catch(function () {
        return { ok: false, html: null };
      });
  }

  // Manuscript writing assistant: undo-safe textarea insertion, unified Ctrl/Cmd+S saving,
  // \ref{ / \cite{ autocomplete, server-backed LaTeX preview (shared by Split preview & Prose),
  // inline prose Preview + +\ref/+\cite triggers, and keyboard-navigable / Jump palette.
  (function () {
    var shell = document.getElementById("ms-shell");
    if (!shell) return;

    function bridge() { return window.Autocrank.manuscript || null; }
    var esc = window.Autocrank.dom.esc;

    // ---- 1. Undo-safe textarea insertion (shared via textarea-ac.js) ----
    function insertTextareaText(ta, start, end, text) {
      if (typeof window.Autocrank.insertTextareaText === "function") {
        window.Autocrank.insertTextareaText(ta, start, end, text);
      }
    }

    // ---- 2. Unified Ctrl/Cmd+S save across all Manuscript editors ----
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

    // ---- 4. Inline \ref{, \cite{, and \ macro autocomplete via shared textarea-ac.js ----
    var msAc = typeof window.Autocrank.attachAc === "function"
      ? window.Autocrank.attachAc(shell, {
          popId: "ms-ac-pop",
          rowAttr: "data-ms-ac-idx",
          match: function (ta, ctx) {
            if (ctx.inCode) return null;
            var before = ctx.before;
            var pos = ctx.pos;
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
                return { lead: sl.envLabel + " " + sl.num, sub: sl.title, key: sl.labelKey, insert: sl.labelKey, kind: "brace" };
              });
              if (!slots.length) return null;
              return { kind: "ref", header: "THEOREMS & LABELS (\\ref)", start: pos - refM[1].length, end: pos, items: slots };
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
                return { lead: c.key, sub: c.title || c.sourceId, key: c.key, insert: c.key, kind: "brace" };
              });
              if (!cites.length) return null;
              return { kind: "cite", header: "CITATIONS (\\cite)", start: pos - trimmedTok.length, end: pos, items: cites };
            }

            if (typeof window.Autocrank.buildMacroAcItems === "function") {
              var msEng = (shell && shell.getAttribute("data-ms-engine")) || "tex";
              if (msEng === "typst") {
                var typM = ctx.inMath
                  ? /(?:^|[\s(\[{,;:="'$^_+\-*/&|])([A-Za-z][A-Za-z0-9_-]*)$/.exec(before)
                  : /#([A-Za-z][A-Za-z0-9_-]*)$/.exec(before);
                if (typM) {
                  var tItems = window.Autocrank.buildMacroAcItems(typM[1], {
                    mode: "typst",
                    inMath: ctx.inMath,
                    ta: ta
                  });
                  if (tItems.length) {
                    return {
                      kind: "macro",
                      header: "CONVENTIONS (Typst)",
                      start: pos - typM[1].length - (ctx.inMath ? 0 : 1),
                      end: pos,
                      items: tItems,
                      enterAccepts: false
                    };
                  }
                }
              } else {
                var macM = /(?:^|[^\\])\\([A-Za-z][A-Za-z0-9]*)$/.exec(before);
                if (macM && !/^(ref|eqref|autoref|cref|Cref|cite)$/.test(macM[1])) {
                  var mItems = window.Autocrank.buildMacroAcItems(macM[1], {
                    mode: "tex",
                    inMath: ctx.inMath,
                    ta: ta
                  });
                  if (mItems.length) {
                    return {
                      kind: "macro",
                      header: ctx.inMath ? "MACROS (\\)" : "CONVENTIONS (\\ · wraps $…$)",
                      start: pos - macM[1].length - 1,
                      end: pos,
                      items: mItems,
                      enterAccepts: false
                    };
                  }
                }
              }
            }
            return null;
          },
          onAccept: function (ta, it, st, insertFn) {
            if (it.kind === "brace") {
              var afterChar = ta.value.slice(st.end, st.end + 1);
              var text = it.insert + (afterChar === "}" || afterChar === "," ? "" : "}");
              insertFn(ta, st.start, st.end, text);
              return true;
            }
            return false;
          }
        })
      : null;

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
      var pid = ta.getAttribute("data-ms-prose-ta");
      if (pid) scheduleProseLivePreview(pid);
    });

    // ---- 5. Inline Prose Preview toggle + +\ref / +\cite triggers ----
    function updateProseLivePreview(pid) {
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(pid) + '"]');
      if (!blk) return;
      var prev = blk.querySelector('[data-ms-prose-preview="' + CSS.escape(pid) + '"]');
      var ta = blk.querySelector('[data-ms-prose-ta="' + CSS.escape(pid) + '"]');
      if (!prev || prev.hidden || !ta) return;
      var b = bridge();
      var slug = (b && b.cfg && b.cfg.slug) || shell.getAttribute("data-ms-slug") || "";
      var raw = ta.value || "";
      var seq = (prev._msPrevSeq || 0) + 1;
      prev._msPrevSeq = seq;
      if (!raw.trim()) {
        prev.innerHTML = '<span class="small subtle">Empty prose block.</span>';
        if (b && typeof b.redrawBrackets === "function") b.redrawBrackets();
        return;
      }
      if (!prev.innerHTML.trim()) {
        prev.innerHTML = renderPlainTexFallback(raw);
        if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(prev);
      }
      fetchServerTexPreview(slug, [raw]).then(function (res) {
        if (prev._msPrevSeq !== seq || prev.hidden) return;
        var html = (res.ok && res.html && res.html[0]) ? res.html[0] : renderPlainTexFallback(raw);
        prev.innerHTML = html || '<span class="small subtle">Empty prose block.</span>';
        if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(prev);
        var br = bridge();
        if (br && typeof br.redrawBrackets === "function") br.redrawBrackets();
      });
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
          if (msAc) msAc.refresh(ta);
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
              out.push({ kind: "ghost", id: p.card_ref, badge: "UNPLACED", title: p.title, meta: p.card_ref });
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
      if (ta.__acHlCtrl && typeof ta.__acHlCtrl.syncMetrics === "function") {
        ta.__acHlCtrl.syncMetrics();
      }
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

    function assembleSlotPreviewHtml(stmtHtml, proofHtml, mode) {
      var html = "";
      if (mode !== "proof" && stmtHtml) {
        html += '<div class="ms-comp-stmt">' + stmtHtml + "</div>";
      }
      if (mode !== "statement" && proofHtml) {
        var lead = mode === "sketch" ? "Proof sketch." : "Proof.";
        html += '<div class="ms-comp-proof"><div class="ms-proof-lead-ro">' + esc(lead) + "</div>" + proofHtml + "</div>";
      }
      return html || '<div class="small muted">Empty wording.</div>';
    }

    function requestSlotPreviewPane(pane, stmtTex, proofTex, mode, isCanonical) {
      var wantStmt = mode !== "proof" && stmtTex && stmtTex.trim();
      var wantProof = mode !== "statement" && proofTex && proofTex.trim();
      if (!wantStmt && !wantProof) {
        if (pane._msPrevTimer) {
          clearTimeout(pane._msPrevTimer);
          pane._msPrevTimer = null;
        }
        pane._msPrevSeq = (pane._msPrevSeq || 0) + 1;
        pane.innerHTML = '<div class="small muted">Empty wording.</div>';
        if (isCanonical) pane.dataset.msCanonDone = "1";
        markPreviewOverfullMath(pane);
        return;
      }
      if (isCanonical && (pane.dataset.msCanonDone === "1" || pane._msCanonLoading)) {
        markPreviewOverfullMath(pane);
        return;
      }
      var dispatch = function () {
        var seq = (pane._msPrevSeq || 0) + 1;
        pane._msPrevSeq = seq;
        if (isCanonical) pane._msCanonLoading = true;
        if (!pane.innerHTML.trim()) {
          pane.innerHTML = assembleSlotPreviewHtml(
            wantStmt ? renderPlainTexFallback(stmtTex) : "",
            wantProof ? renderPlainTexFallback(proofTex) : "",
            mode
          );
          if (typeof renderAutocrankMath === "function") renderAutocrankMath(pane);
        }
        var blocks = [wantStmt ? stmtTex : "", wantProof ? proofTex : ""];
        fetchServerTexPreview(getSlug(), blocks).then(function (res) {
          if (isCanonical) pane._msCanonLoading = false;
          if (pane._msPrevSeq !== seq) return;
          var stmtHtml = wantStmt
            ? ((res.ok && res.html && res.html[0]) || renderPlainTexFallback(stmtTex))
            : "";
          var proofHtml = wantProof
            ? ((res.ok && res.html && res.html[1]) || renderPlainTexFallback(proofTex))
            : "";
          pane.innerHTML = assembleSlotPreviewHtml(stmtHtml, proofHtml, mode);
          if (typeof renderAutocrankMath === "function") renderAutocrankMath(pane);
          if (isCanonical && res.ok) pane.dataset.msCanonDone = "1";
          markPreviewOverfullMath(pane);
          redrawLoom();
        });
      };

      if (isCanonical) {
        dispatch();
        return;
      }
      var now = Date.now();
      var last = pane._msPrevLastAt || 0;
      if (pane._msPrevTimer) clearTimeout(pane._msPrevTimer);
      if (now - last >= 120) {
        pane._msPrevLastAt = now;
        pane._msPrevTimer = null;
        dispatch();
      } else {
        pane._msPrevTimer = setTimeout(function () {
          pane._msPrevTimer = null;
          pane._msPrevLastAt = Date.now();
          dispatch();
        }, 120);
      }
    }

    function msLang() {
      return shell.getAttribute("data-ms-engine") === "typst" ? "Typst" : "TeX";
    }
    function msLangFull() {
      return shell.getAttribute("data-ms-engine") === "typst" ? "Typst" : "LaTeX";
    }

    function renderSimpleLineDiff(beforeTxt, afterTxt) {
      var diffFn = window.Autocrank && window.Autocrank.dom && window.Autocrank.dom.diffLines;
      var ops = typeof diffFn === "function" ? diffFn(beforeTxt, afterTxt) : [];
      var hasDiff = false;
      var lines = [];
      for (var i = 0; i < ops.length; i++) {
        var op = ops[i];
        if (op.kind === "del") {
          hasDiff = true;
          lines.push('<div class="ms-dline is-del"><span class="ms-dsig">-</span><span class="ms-dtxt">' + esc(op.text) + "</span></div>");
        } else if (op.kind === "add") {
          hasDiff = true;
          lines.push('<div class="ms-dline is-add"><span class="ms-dsig">+</span><span class="ms-dtxt">' + esc(op.text) + "</span></div>");
        } else {
          lines.push('<div class="ms-dline is-ctx"><span class="ms-dsig"> </span><span class="ms-dtxt">' + esc(op.text) + "</span></div>");
        }
      }
      return hasDiff ? lines.join("") : '<div class="small muted">Identical to canonical card.</div>';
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
        requestSlotPreviewPane(prevPane, curStmt, curProof, meta.mode, false);
      }
      if (canonPane && !canonPane.hidden) {
        requestSlotPreviewPane(canonPane, meta.canonicalStmt, meta.canonicalProof, meta.mode, true);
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
        if (oldDrawer) {
          oldDrawer.querySelectorAll("textarea").forEach(function (ta) {
            if (ta.__acHlCtrl && typeof ta.__acHlCtrl.destroy === "function") {
              try { ta.__acHlCtrl.destroy(); } catch (_) {}
            }
          });
          oldDrawer.hidden = true;
        }
        if (body) body.hidden = false;
        window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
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
        window.Autocrank.dirtyScope("manuscript", true);
        if (drawer) {
          observeEditorWidth(drawer);
          growDrawerTextareas(drawer);
          if (typeof window.Autocrank.attachMdHighlight === "function") {
            var msMode = shell.getAttribute("data-ms-engine") === "typst" ? "typst" : "tex";
            drawer.querySelectorAll("textarea.ms-tex-ta").forEach(function (ta) {
              window.Autocrank.attachMdHighlight(ta, { mode: msMode, autoHeight: true });
            });
          }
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
        var lang = msLang();
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section " + lang; }
        if (!res.ok || !res.body || !res.body.ok) {
          notify((res.body && res.body.error) || ("Failed to save section " + lang + "."), true);
          return;
        }
        wrap.hidden = true;
        wrap.classList.remove("is-editing");
        var sec = wrap.closest(".ms-sec-block");
        var body = sec && sec.querySelector(":scope > .ms-sec-body");
        if (body) body.hidden = false;
        window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
        var b = bridge();
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
      }).catch(function (err) {
        var lang = msLang();
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section " + lang; }
        notify("Section " + lang + " save failed: " + ((err && err.message) || "error"), true);
      });
    }

    function insertRefAtCursor(labelKey) {
      if (!labelKey) return;
      var ta = (lastActiveTa && document.contains(lastActiveTa) && !lastActiveTa.closest("[hidden]"))
        ? lastActiveTa
        : shell.querySelector(".is-editing textarea.ms-tex-ta, .ms-prose-block.is-editing textarea, .ms-sec-tex-wrap:not([hidden]) textarea");
      var snip = "\\ref{" + labelKey + "}";
      if (!ta) {
        notify("Open Edit " + msLangFull() + " on a card or prose block to insert " + snip, false);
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
          window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
        }
        return;
      }
      if (target.closest("[data-ms-cancel-meta]")) {
        var hdrC = document.getElementById("ms-paper-header");
        var edC = document.getElementById("ms-meta-editor");
        if (edC) edC.hidden = true;
        if (hdrC) hdrC.classList.remove("is-editing");
        window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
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
              var lang = msLang();
              hdrBtn.textContent = opening ? ("Done \u00a7 " + lang) : ("Section " + lang);
            }
            if (opening) wrap.querySelectorAll("textarea.ms-tex-ta").forEach(autoGrow);
            window.Autocrank.dirtyScope("manuscript", !!shell.querySelector(".is-editing"));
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

      var stream = window.Autocrank.dom.streamJob(logEl, {
        streamUrl: "/api/jobs/" + encodeURIComponent(jobId) + "/stream",
        stickToBottom: false,
        onDone: function () {
          finishJob(true);
        },
        onError: function (line, hadNoMsg) {
          if (hadNoMsg && !logEl.textContent.trim()) {
            logEl.textContent += "[error] Audit stream closed unexpectedly.\n";
          }
          finishJob(false);
        },
      });
      activeEs = stream;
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

    function notify(msg, isErr) {
      var b = bridge();
      if (b && typeof b.toast === "function") b.toast(msg, isErr);
      else if (window.Autocrank && typeof window.Autocrank.toast === "function") {
        window.Autocrank.toast(msg, isErr);
      }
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
            notify((res.data && res.data.error) || "Could not load audit report.", true);
          }
        })
        .catch(function () { notify("Network error loading audit report.", true); });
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
          notify("Could not cancel audit job.", true);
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
