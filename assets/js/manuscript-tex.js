// Manuscript math/partial patching, Raw TeX view, compile flash, and Gerby export.
(function () {
  window.autocrankCreateManuscriptTex = function (ctx) {
    var lastJumpLine = null;
    var lazyMathObserver = null;
    var layoutResizeObserver = null;
    var layoutSchedule = null;
    var layoutWatchBound = false;
    var resizeTimer = 0;

    function typesetSlabTitles(slab) {
      if (!slab || typeof renderAutocrankMath !== "function") return;
      slab.querySelectorAll(".ms-slab-title").forEach(function (title) {
        if (title.dataset.msMathDone === "1") return;
        var txt = title.textContent || "";
        if (txt.indexOf("$") >= 0 || txt.indexOf("\\(") >= 0 || txt.indexOf("\\[") >= 0) {
          renderAutocrankMath(title);
        }
        title.dataset.msMathDone = "1";
      });
    }

    function typesetBlockMath(el) {
      if (!el || el.dataset.msMathDone === "1" || typeof renderAutocrankMath !== "function") return;
      var sec = el.closest(".ms-sec-block");
      if (sec && sec.classList.contains("is-rib-folded")) return;
      if (el.classList.contains("ms-card-slab")) {
        typesetSlabTitles(el);
        var body = el.querySelector(".ms-card-slab-body");
        if (body) renderAutocrankMath(body);
        el.dataset.msMathDone = "1";
        markOverfullDisplayMath(el);
        if (ctx.onMathTypeset) ctx.onMathTypeset();
        return;
      }
      if (el.classList.contains("ms-prose-block")) {
        var ren = el.querySelector(".ms-prose-rendered");
        if (ren) renderAutocrankMath(ren);
        el.dataset.msMathDone = "1";
        markOverfullDisplayMath(el);
        if (ctx.onMathTypeset) ctx.onMathTypeset();
      }
    }

    function ensureMathFor(el) {
      if (!el) return;
      if (el.classList && (el.classList.contains("ms-card-slab") || el.classList.contains("ms-prose-block"))) {
        typesetBlockMath(el);
        return;
      }
      if (el.querySelectorAll) {
        el.querySelectorAll(".ms-card-slab, .ms-prose-block").forEach(typesetBlockMath);
      }
    }

    function observeLazyMath(paperDoc) {
      if (lazyMathObserver) {
        lazyMathObserver.disconnect();
        lazyMathObserver = null;
      }
      if (!paperDoc || typeof renderAutocrankMath !== "function") return;

      var hdr = paperDoc.querySelector("#ms-paper-header");
      if (hdr && hdr.dataset.msMathDone !== "1") {
        renderAutocrankMath(hdr);
        hdr.dataset.msMathDone = "1";
      }
      paperDoc.querySelectorAll(".ms-sec-title-ro, .ms-rib-title").forEach(function (el) {
        if (el.dataset.msMathDone !== "1"
            && (el.textContent.indexOf("$") >= 0 || el.textContent.indexOf("\\(") >= 0)) {
          renderAutocrankMath(el);
          el.dataset.msMathDone = "1";
        }
      });

      var blocks = paperDoc.querySelectorAll(".ms-sec-block:not(.is-rib-folded) .ms-card-slab, .ms-sec-block:not(.is-rib-folded) .ms-prose-block");
      if (!blocks.length) return;

      var scroller = document.getElementById("ms-paper-scroll");
      var scRect = (scroller && scroller.clientHeight > 0) ? scroller.getBoundingClientRect() : null;
      var eagerTop = scRect ? (scRect.top - 400) : -400;
      var eagerBottom = scRect ? (scRect.bottom + 700) : ((window.innerHeight || 1080) + 700);
      var pending = [];
      var pastViewport = false;

      for (var i = 0; i < blocks.length; i++) {
        var blk = blocks[i];
        if (blk.dataset.msMathDone === "1") continue;
        if (!pastViewport && scRect) {
          var br = blk.getBoundingClientRect();
          if (br.height > 0 && br.bottom >= eagerTop && br.top <= eagerBottom) {
            typesetBlockMath(blk);
            continue;
          }
          if (br.top > eagerBottom) pastViewport = true;
        } else if (!scRect && i < 6) {
          typesetBlockMath(blk);
          continue;
        }
        pending.push(blk);
      }

      if (!pending.length) return;
      if (typeof IntersectionObserver !== "function") {
        pending.forEach(typesetBlockMath);
        return;
      }
      lazyMathObserver = new IntersectionObserver(function (entries) {
        for (var e = 0; e < entries.length; e++) {
          if (!entries[e].isIntersecting) continue;
          var target = entries[e].target;
          lazyMathObserver.unobserve(target);
          typesetBlockMath(target);
        }
      }, { root: scroller || null, rootMargin: "900px 0px" });

      for (var p = 0; p < pending.length; p++) {
        lazyMathObserver.observe(pending[p]);
      }
    }

    function sameOrderedKeys(a, b, attr) {
      if (a.length !== b.length) return false;
      for (var i = 0; i < a.length; i++) {
        if (a[i].getAttribute(attr) !== b[i].getAttribute(attr)) return false;
      }
      return true;
    }

    function tryPatchCenterInPlace(centerEl, centerHtml) {
      if (!centerEl) return false;
      var livePaper = centerEl.querySelector("#ms-paper-doc");
      if (!livePaper) return false;
      var tpl = document.createElement("template");
      tpl.innerHTML = centerHtml;
      var freshRoot = tpl.content;
      var freshPaper = freshRoot.querySelector("#ms-paper-doc");
      if (!freshPaper) return false;
      if (livePaper.getAttribute("data-slug") !== freshPaper.getAttribute("data-slug")) return false;

      var liveSecs = livePaper.querySelectorAll(":scope > section.ms-sec-block");
      var freshSecs = freshPaper.querySelectorAll(":scope > section.ms-sec-block");
      if (!sameOrderedKeys(liveSecs, freshSecs, "data-ms-sec-id")) return false;

      // Ignore dynamically projected .ms-ghost-beat nodes when comparing section items!
      var itemSel = ":scope > .ms-sec-body > .ms-card-slab, :scope > .ms-sec-body > .ms-prose-block";
      for (var s = 0; s < liveSecs.length; s++) {
        var li = liveSecs[s].querySelectorAll(itemSel);
        var fi = freshSecs[s].querySelectorAll(itemSel);
        if (li.length !== fi.length) return false;
        for (var k = 0; k < li.length; k++) {
          var lKey = li[k].getAttribute("data-ms-item-key");
          var fKey = fi[k].getAttribute("data-ms-item-key");
          if (lKey !== fKey) return false;
        }
      }

      var liveHead = centerEl.querySelector(".ms-center-head");
      var freshHead = freshRoot.querySelector(".ms-center-head");
      if (liveHead && freshHead) liveHead.replaceWith(freshHead);

      var liveFlash = centerEl.querySelector(".ms-flash");
      var freshFlash = freshRoot.querySelector(".ms-flash");
      if (liveFlash && freshFlash) liveFlash.replaceWith(freshFlash);
      else if (liveFlash) liveFlash.remove();
      else if (freshFlash) {
        var curHead = centerEl.querySelector(".ms-center-head");
        if (curHead && curHead.nextSibling) centerEl.insertBefore(freshFlash, curHead.nextSibling);
      }

      var liveCanvas = centerEl.querySelector("#ms-loom-canvas");
      var freshCanvas = freshRoot.querySelector("#ms-loom-canvas");
      if (liveCanvas && freshCanvas) {
        var freshStyle = freshCanvas.getAttribute("style");
        if (freshStyle != null && liveCanvas.getAttribute("style") !== freshStyle) {
          liveCanvas.setAttribute("style", freshStyle);
        }
      }
      var liveMeas = centerEl.querySelector(".ms-paper-measure");
      var freshMeas = freshRoot.querySelector(".ms-paper-measure");
      if (liveMeas && freshMeas) liveMeas.replaceWith(freshMeas);

      var liveHdr = livePaper.querySelector("#ms-paper-header");
      var freshHdr = freshPaper.querySelector("#ms-paper-header");
      if (liveHdr && freshHdr && !liveHdr.classList.contains("is-editing") && !liveHdr.querySelector(".is-editing")) {
        liveHdr.replaceWith(freshHdr);
        if (typeof renderAutocrankMath === "function") {
          renderAutocrankMath(freshHdr);
          freshHdr.dataset.msMathDone = "1";
        }
      }

      var needReobserve = false;
      for (var si = 0; si < liveSecs.length; si++) {
        var ls = liveSecs[si];
        var fs = freshSecs[si];
        var wasFolded = ls.classList.contains("is-rib-folded");
        ls.className = fs.className + (wasFolded ? " is-rib-folded" : "");
        var lRib = ls.querySelector(":scope > .ms-rib-row");
        var fRib = fs.querySelector(":scope > .ms-rib-row");
        if (lRib && fRib && lRib.innerHTML !== fRib.innerHTML) {
          fRib.hidden = lRib.hidden;
          lRib.replaceWith(fRib);
        }
        var lsh = ls.querySelector(":scope > .ms-sec-head");
        var fsh = fs.querySelector(":scope > .ms-sec-head");
        if (lsh && fsh && lsh.innerHTML !== fsh.innerHTML) {
          fsh.hidden = lsh.hidden;
          lsh.replaceWith(fsh);
        }
        var lTex = ls.querySelector(":scope > .ms-sec-tex-wrap");
        var fTex = fs.querySelector(":scope > .ms-sec-tex-wrap");
        if (lTex && fTex && lTex.hidden) {
          lTex.replaceWith(fTex);
        }

        var lItems = ls.querySelectorAll(itemSel);
        var fItems = fs.querySelectorAll(itemSel);
        for (var j = 0; j < lItems.length; j++) {
          var lEl = lItems[j];
          var fEl = fItems[j];
          var wasTypeset = lEl.dataset.msMathDone === "1";
          var wasFocused = lEl.classList.contains("is-focused");
          if (lEl.hasAttribute("data-ms-slot")) {
            if (lEl.classList.contains("is-editing")) continue;
            var sameSlab = lEl.getAttribute("data-ms-slab-sig") === fEl.getAttribute("data-ms-slab-sig");
            if (sameSlab) continue;
            var prevBody = lEl.querySelector(".ms-card-slab-body[data-ms-body-sig]");
            var nextBody = fEl.querySelector(".ms-card-slab-body[data-ms-body-sig]");
            var reuseBody = wasTypeset && prevBody && nextBody
              && prevBody.getAttribute("data-ms-body-sig") === nextBody.getAttribute("data-ms-body-sig");
            if (wasFocused) fEl.classList.add("is-focused");
            lEl.replaceWith(fEl);
            if (reuseBody) {
              prevBody.hidden = false;
              nextBody.replaceWith(prevBody);
              typesetSlabTitles(fEl);
              fEl.dataset.msMathDone = "1";
            } else if (wasTypeset) {
              typesetBlockMath(fEl);
            } else {
              needReobserve = true;
            }
          } else {
            if (lEl.classList.contains("is-editing")) continue;
            var sameProse = lEl.getAttribute("data-ms-block-sig") === fEl.getAttribute("data-ms-block-sig");
            if (sameProse) continue;
            lEl.replaceWith(fEl);
            if (wasTypeset) typesetBlockMath(fEl);
            else needReobserve = true;
          }
        }
      }
      if (needReobserve) observeLazyMath(livePaper);

      // Update Stash popover in ws-bar if it changed, without touching Split PDF iframe stage!
      var liveStash = centerEl.querySelector(".ms-stash-anchor");
      var freshStash = freshRoot.querySelector(".ms-stash-anchor");
      if (liveStash && freshStash) liveStash.replaceWith(freshStash);
      else if (liveStash && !freshStash) liveStash.remove();
      else if (!liveStash && freshStash) {
        var wsLeft = centerEl.querySelector(".ms-ws-left");
        if (wsLeft) wsLeft.appendChild(freshStash);
      }

      // Refresh Raw TeX backing fields without disturbing the active Paper/Split PDF pane.
      var liveTa = centerEl.querySelector("#ms-raw-source-ta");
      var freshTa = freshRoot.querySelector("#ms-raw-source-ta");
      var rawChanged = false;
      if (liveTa && freshTa) {
        if (liveTa.defaultValue !== freshTa.value) rawChanged = true;
        liveTa.defaultValue = freshTa.value;
        if (!liveTa.classList.contains("is-editing")) {
          if (liveTa.value !== freshTa.value) rawChanged = true;
          liveTa.value = freshTa.value;
        }
      }
      var liveMeta = centerEl.querySelector("#ms-tex-meta");
      var freshMeta = freshRoot.querySelector("#ms-tex-meta");
      if (liveMeta && freshMeta && liveMeta.textContent !== freshMeta.textContent) {
        liveMeta.textContent = freshMeta.textContent;
        rawChanged = true;
      }
      var codePane = centerEl.querySelector("#ms-code-pane");
      if (codePane && rawChanged) {
        codePane.dataset.msRendered = "";
        codePane.textContent = "";
      }
      return true;
    }

    function captureRenderedBodies(paperDoc) {
      var map = Object.create(null);
      if (!paperDoc) return map;
      paperDoc.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
        if (slab.dataset.msMathDone !== "1") return;
        var body = slab.querySelector(".ms-card-slab-body[data-ms-body-sig]");
        if (body) map["slot:" + slab.getAttribute("data-ms-slot")] = { sig: body.getAttribute("data-ms-body-sig"), el: body };
      });
      paperDoc.querySelectorAll(".ms-prose-block[data-ms-prose-id]").forEach(function (blk) {
        if (blk.dataset.msMathDone !== "1") return;
        var ren = blk.querySelector(".ms-prose-rendered[data-ms-body-sig]");
        if (ren) map["prose:" + blk.getAttribute("data-ms-prose-id")] = { sig: ren.getAttribute("data-ms-body-sig"), el: ren };
      });
      return map;
    }

    function applyCenterPartial(centerEl, centerHtml) {
      if (!centerEl || typeof centerHtml !== "string") return false;
      if (tryPatchCenterInPlace(centerEl, centerHtml)) return true;

      // Full structural swap: preserve Split PDF live iframe stage and active editors if present!
      var prevBodies = captureRenderedBodies(document.getElementById("ms-paper-doc"));
      var prevEditors = Object.create(null);
      centerEl.querySelectorAll(".ms-card-slab.is-editing[data-ms-slot]").forEach(function (sl) {
        var host = sl.querySelector(".ms-slab-editor-host");
        if (host) prevEditors[sl.getAttribute("data-ms-slot")] = host;
      });
      var oldPdfStage = document.getElementById("ms-pdf-stage");
      var oldPdfHasFrame = !!(oldPdfStage && oldPdfStage.querySelector("iframe.pdf-frame"));
      if (oldPdfHasFrame && oldPdfStage.parentNode) {
        oldPdfStage.parentNode.removeChild(oldPdfStage);
      }
      disconnectLayoutResizeObserver();
      centerEl.innerHTML = centerHtml;
      observeLayoutResize();
      if (oldPdfHasFrame) {
        var newPdfStage = document.getElementById("ms-pdf-stage");
        if (newPdfStage && newPdfStage.parentNode) {
          var freshSrc = newPdfStage.getAttribute("data-pdf-src");
          if (freshSrc) oldPdfStage.setAttribute("data-pdf-src", freshSrc);
          newPdfStage.replaceWith(oldPdfStage);
        }
      }

      var paperDoc = document.getElementById("ms-paper-doc");
      if (paperDoc && typeof renderAutocrankMath === "function") {
        paperDoc.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
          var slotKey = slab.getAttribute("data-ms-slot");
          var body = slab.querySelector(".ms-card-slab-body");
          if (body) {
            var prev = prevBodies["slot:" + slotKey];
            if (prev && prev.sig && prev.sig === body.getAttribute("data-ms-body-sig")) {
              prev.el.hidden = false;
              body.replaceWith(prev.el);
              typesetSlabTitles(slab);
              slab.dataset.msMathDone = "1";
            }
          }
          var savedHost = prevEditors[slotKey];
          if (savedHost) {
            var freshHost = slab.querySelector(".ms-slab-editor-host");
            if (freshHost) freshHost.replaceWith(savedHost);
            slab.classList.add("is-editing");
            var bEl = slab.querySelector(".ms-card-slab-body");
            if (bEl) bEl.hidden = true;
          }
        });
        paperDoc.querySelectorAll(".ms-prose-block[data-ms-prose-id]").forEach(function (blk) {
          var ren = blk.querySelector(".ms-prose-rendered");
          if (!ren) return;
          var prev = prevBodies["prose:" + blk.getAttribute("data-ms-prose-id")];
          if (prev && prev.sig && prev.sig === ren.getAttribute("data-ms-body-sig")) {
            prev.el.hidden = false;
            ren.replaceWith(prev.el);
            blk.dataset.msMathDone = "1";
          }
        });
      }
      return false;
    }

    function clearSourceJump() {
      var codePane = document.getElementById("ms-code-pane");
      if (codePane) {
        codePane.classList.remove("has-jump-target");
        codePane.querySelectorAll(".ms-code-line.is-jump-target").forEach(function (l) {
          l.classList.remove("is-jump-target", "is-jump-start", "is-jump-end");
        });
      }
      var chip = document.getElementById("ms-jump-chip");
      if (chip) chip.hidden = true;
      lastJumpLine = null;
    }

    function ensureCodePane() {
      var codePane = document.getElementById("ms-code-pane");
      if (!codePane || codePane.dataset.msRendered === "1") return codePane;
      var metaEl = document.getElementById("ms-tex-meta");
      var meta = {};
      if (metaEl) {
        try { meta = JSON.parse(metaEl.textContent || "{}") || {}; } catch (_) {}
      }
      var rawTa = document.getElementById("ms-raw-source-ta");
      var rawText = rawTa ? (rawTa.value || "") : (typeof meta.raw === "string" ? meta.raw : "");
      var pfx = typeof meta.prefix === "string" ? meta.prefix : "%";
      var marker = pfx + " autocrank:";
      var slotStates = (meta.slotStates && typeof meta.slotStates === "object") ? meta.slotStates : {};
      var esc = (window.autocrankDom && window.autocrankDom.esc)
        ? window.autocrankDom.esc
        : function (s) { return String(s || ""); };

      var lines = rawText.replace(/\r\n/g, "\n").split("\n");
      if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
      var parts = new Array(lines.length);
      var inCardKey = null;
      var inCardState = "";
      var inProseKey = null;

      for (var i = 0; i < lines.length; i++) {
        var line = lines[i];
        var lno = i + 1;
        var trimmed = line.trim();
        var cls = "is-plain-code";
        var blockKey = null;

        if (trimmed.indexOf(marker) === 0) {
          var rest = trimmed.slice(marker.length).trim();
          if (rest.indexOf("begin ") === 0) {
            var toks = rest.slice(6).trim().split(/\s+/);
            var slotKey = toks[0] || "";
            for (var t = 0; t < toks.length; t++) {
              if (toks[t].indexOf("slot=") === 0) { slotKey = toks[t].slice(5); break; }
            }
            blockKey = "slot:" + slotKey;
            inCardKey = blockKey;
            inCardState = slotStates[slotKey] || "";
            cls = "is-fence-card";
          } else if (rest.indexOf("end ") === 0 || rest === "end") {
            blockKey = inCardKey; inCardKey = null; inCardState = ""; cls = "is-fence-card";
          } else if (rest.indexOf("prose ") === 0) {
            var pid = rest.slice(6).trim().split(/\s+/)[0] || "";
            blockKey = "prose:" + pid; inProseKey = blockKey; cls = "is-fence-prose";
          } else if (rest.indexOf("end-prose") === 0) {
            blockKey = inProseKey; inProseKey = null; cls = "is-fence-prose";
          } else {
            cls = "is-fence-prose";
          }
        } else if (inCardKey) {
          blockKey = inCardKey;
          cls = inCardState === "conflict" ? "is-conflict-code"
            : inCardState === "stale" ? "is-stale-code"
            : inCardState === "override" ? "is-override-code" : "is-synced";
        } else if (inProseKey) {
          blockKey = inProseKey; cls = "is-prose-code";
        }

        var blockAttr = blockKey ? (' data-ms-block="' + esc(blockKey) + '"') : "";
        parts[i] = '<div class="ms-code-line ' + cls + '" data-ms-ln="' + lno + '"' + blockAttr
          + '><span class="ms-code-ln tabular">' + lno + '</span><span class="ms-code-txt">'
          + esc(line) + "</span></div>";
      }

      var chunkSize = 80;
      var chunks = [];
      for (var c0 = 0; c0 < parts.length; c0 += chunkSize) {
        chunks.push('<div class="ms-code-chunk">' + parts.slice(c0, c0 + chunkSize).join("") + "</div>");
      }
      codePane.innerHTML = chunks.join("");
      codePane.dataset.msRendered = "1";
      return codePane;
    }

    function jumpToSourceBlock(blockKey, label) {
      ctx.setTexReadView();
      var codePane = ensureCodePane();
      if (!codePane || !blockKey) return;
      clearSourceJump();
      var matched = [];
      codePane.querySelectorAll(".ms-code-line[data-ms-block]").forEach(function (ln) {
        if (ln.getAttribute("data-ms-block") === blockKey) matched.push(ln);
      });
      if (!matched.length) return;
      codePane.classList.add("has-jump-target");
      matched.forEach(function (ln) { ln.classList.add("is-jump-target"); });
      matched[0].classList.add("is-jump-start");
      matched[matched.length - 1].classList.add("is-jump-end");
      matched[0].scrollIntoView({ block: "center" });

      var startLn = matched[0].getAttribute("data-ms-ln") || "";
      var endLn = matched[matched.length - 1].getAttribute("data-ms-ln") || "";
      lastJumpLine = parseInt(startLn, 10) || null;
      var chip = document.getElementById("ms-jump-chip");
      var chipLbl = document.getElementById("ms-jump-chip-lbl");
      if (chip && chipLbl) {
        var spanTxt = startLn && endLn ? ("L" + startLn + "-" + endLn) : "";
        chipLbl.textContent = (label ? (label + " · ") : "") + spanTxt;
        chip.hidden = false;
      }
    }

    function jumpToSourceLine(lineNo, label) {
      if (!lineNo || lineNo < 1) return;
      ctx.setTexReadView();
      var codePane = ensureCodePane();
      if (!codePane) return;
      clearSourceJump();
      var ln = codePane.querySelector('.ms-code-line[data-ms-ln="' + lineNo + '"]');
      if (!ln) return;
      codePane.classList.add("has-jump-target");
      ln.classList.add("is-jump-target", "is-jump-start", "is-jump-end");
      ln.scrollIntoView({ block: "center" });
      lastJumpLine = lineNo;
      var chip = document.getElementById("ms-jump-chip");
      var chipLbl = document.getElementById("ms-jump-chip-lbl");
      if (chip && chipLbl) {
        chipLbl.textContent = (label ? (label + " · ") : "") + "L" + lineNo;
        chip.hidden = false;
      }
    }

    function renderFlash(host, msg, isErr, opts) {
      if (!host) return;
      var existing = host.querySelector(".ms-flash");
      if (existing) existing.remove();
      if (!msg) return;
      var o = opts || {};
      var div = document.createElement("div");
      div.className = "ms-flash " + (isErr ? "is-err" : "is-ok is-toast");
      div.setAttribute("role", isErr ? "alert" : "status");

      var row = document.createElement("div");
      row.className = "ms-flash-row";
      var txt = document.createElement("span");
      txt.className = "ms-flash-msg";
      txt.textContent = msg;
      row.appendChild(txt);

      var acts = document.createElement("div");
      acts.className = "ms-flash-acts";
      if (o.errorLine) {
        var jBtn = document.createElement("button");
        jBtn.type = "button";
        jBtn.className = "btn ms-xs ghost";
        jBtn.textContent = "View L" + o.errorLine + " in TeX";
        jBtn.addEventListener("click", function () { jumpToSourceLine(o.errorLine, "Compile error"); });
        acts.appendChild(jBtn);
      }
      var pre = null;
      if (o.logExcerpt) {
        var lBtn = document.createElement("button");
        lBtn.type = "button";
        lBtn.className = "btn ms-xs ghost";
        lBtn.textContent = "Show log";
        pre = document.createElement("pre");
        pre.className = "ms-flash-log mono";
        pre.textContent = o.logExcerpt;
        pre.hidden = true;
        lBtn.addEventListener("click", function () {
          pre.hidden = !pre.hidden;
          lBtn.textContent = pre.hidden ? "Show log" : "Hide log";
        });
        acts.appendChild(lBtn);
      }
      if (isErr) {
        var xBtn = document.createElement("button");
        xBtn.type = "button";
        xBtn.className = "ms-flash-x";
        xBtn.setAttribute("aria-label", "Dismiss message");
        xBtn.innerHTML = "&times;";
        xBtn.addEventListener("click", function () { div.remove(); });
        acts.appendChild(xBtn);
      }
      if (acts.childNodes.length) row.appendChild(acts);
      div.appendChild(row);
      if (pre) div.appendChild(pre);

      var head = host.querySelector(".ms-center-head");
      if (head && head.nextSibling) host.insertBefore(div, head.nextSibling);
      else host.prepend(div);
      if (!isErr) {
        setTimeout(function () { if (div.parentNode) div.remove(); }, 3200);
      }
    }

    function scrollRawTextareaToLine(ta, lineNo) {
      if (!ta || !lineNo || lineNo < 1) return;
      var lines = (ta.value || "").split("\n");
      var pos = 0;
      for (var i = 0; i < Math.min(lineNo - 1, lines.length); i++) pos += lines[i].length + 1;
      ta.focus();
      try { ta.setSelectionRange(pos, pos); } catch (_) {}
      var approxLineH = parseFloat(getComputedStyle(ta).lineHeight) || 19;
      ta.scrollTop = Math.max(0, (lineNo - 4) * approxLineH);
    }

    function consumeJumpLine() {
      var ln = lastJumpLine;
      clearSourceJump();
      return ln;
    }

    function openRawCardWarning(cards) {
      var dlg = document.getElementById("ms-raw-card-dialog");
      var lead = document.getElementById("ms-raw-card-lead");
      var list = document.getElementById("ms-raw-card-list");
      var note = document.getElementById("ms-raw-card-note");
      var hasRemoved = cards.some(function (c) { return c.kind === "fence_removed"; });
      if (lead) {
        lead.textContent = "Your raw TeX edit changes content inside " + cards.length
          + " synced card block" + (cards.length === 1 ? "" : "s") + ":";
      }
      if (list) {
        list.innerHTML = "";
        cards.forEach(function (c) {
          var li = document.createElement("li");
          var titleSpan = document.createElement("strong");
          titleSpan.textContent = c.title || c.card_ref;
          var metaSpan = document.createElement("span");
          metaSpan.className = "mono subtle small";
          metaSpan.textContent = " (" + c.card_ref + (c.kind === "fence_removed" ? " · sync fence removed" : "") + ")";
          li.appendChild(titleSpan);
          li.appendChild(metaSpan);
          list.appendChild(li);
        });
      }
      if (note) {
        note.textContent = hasRemoved
          ? "Removing % autocrank:begin/end fence comments detaches sync tracking for that card. Card files under threads/ and Merkle hashes stay untouched."
          : "Card files under threads/ and downstream Merkle hashes stay untouched. Modified block(s) will be marked as local paper wording.";
      }
      if (dlg && typeof dlg.showModal === "function") dlg.showModal();
    }

    function saveRawSource(acknowledgeCardEdits) {
      var rawTa = document.getElementById("ms-raw-source-ta");
      if (!rawTa) return;
      ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/source/save", {
        raw_text: rawTa.value,
        expected_source_sha256: ctx.getSourceSha(),
        acknowledge_card_edits: !!acknowledgeCardEdits
      }).then(function (res) {
        if (res.body && res.body.needs_confirmation && Array.isArray(res.body.modified_cards)) {
          openRawCardWarning(res.body.modified_cards);
          return;
        }
        if (res.ok && res.body && res.body.partial) {
          ctx.onRawSaved(res.body.partial, !!acknowledgeCardEdits);
        } else {
          ctx.showToast((res.body && res.body.error) || "Save failed", true);
        }
      }).catch(function (e) {
        ctx.showToast("Save error: " + (e.message || String(e)), true);
      });
    }

    function markOverfullDisplayMath(root) {
      var host = null;
      if (root && root.classList && (root.classList.contains("ms-card-slab") || root.classList.contains("ms-prose-block"))) {
        host = root;
      } else {
        var paperPanel = document.querySelector('[data-ms-panel="paper"]');
        if (paperPanel && paperPanel.hidden) return;
        host = document.getElementById("ms-paper-doc");
      }
      if (!host) return;
      var nodes = host.querySelectorAll(".katex-display");
      if (!nodes.length) return;
      var checks = [];
      for (var i = 0; i < nodes.length; i++) {
        var el = nodes[i];
        var cw = el.clientWidth;
        if (!cw) continue;
        checks.push([el, el.scrollWidth > cw + 2]);
      }
      for (var j = 0; j < checks.length; j++) {
        var target = checks[j][0];
        var over = checks[j][1];
        if (target.classList.contains("is-overfull") !== over) {
          target.classList.toggle("is-overfull", over);
          if (over) target.setAttribute("title", "Wider than configured page textwidth");
          else target.removeAttribute("title");
        }
      }
    }

    function disconnectLayoutResizeObserver() {
      if (layoutResizeObserver) {
        try { layoutResizeObserver.disconnect(); } catch (_) {}
        layoutResizeObserver = null;
      }
    }

    function observeLayoutResize() {
      if (!layoutSchedule || typeof ResizeObserver !== "function") return;
      disconnectLayoutResizeObserver();
      var sc = document.getElementById("ms-paper-scroll");
      if (sc) {
        layoutResizeObserver = new ResizeObserver(layoutSchedule);
        layoutResizeObserver.observe(sc);
      }
    }

    function watchLayoutForOverfull(shellEl) {
      layoutSchedule = function () {
        clearTimeout(resizeTimer);
        resizeTimer = setTimeout(function () {
          requestAnimationFrame(function () {
            markOverfullDisplayMath(shellEl);
            if (ctx.onMathTypeset) ctx.onMathTypeset();
          });
        }, 80);
      };
      if (!layoutWatchBound) {
        layoutWatchBound = true;
        window.addEventListener("load", layoutSchedule);
        window.addEventListener("resize", layoutSchedule);
        if (document.fonts && document.fonts.ready) document.fonts.ready.then(layoutSchedule);
      }
      observeLayoutResize();
    }

    function confirmDiscardRawEdit() {
      var ta = document.getElementById("ms-raw-source-ta");
      if (!ta || !ta.classList.contains("is-editing")) return true;
      if (!window.confirm("Discard unsaved Raw TeX edits?")) return false;
      ta.value = ta.defaultValue;
      ta.classList.remove("is-editing");
      var sh = document.getElementById("ms-shell");
      window.AUTOCRANK_DIRTY = !!(sh && sh.querySelector(".is-editing"));
      return true;
    }

    document.addEventListener("input", function (ev) {
      var ta = ev.target;
      if (!ta || ta.id !== "ms-raw-source-ta") return;
      var dirty = ta.value !== ta.defaultValue;
      ta.classList.toggle("is-editing", dirty);
      var sh = document.getElementById("ms-shell");
      window.AUTOCRANK_DIRTY = dirty || !!(sh && sh.querySelector(".is-editing"));
    });

    document.addEventListener("click", function (ev) {
      var id = ev.target && ev.target.id;
      if (id !== "ms-raw-card-cancel" && id !== "ms-raw-card-confirm") return;
      var dlg = document.getElementById("ms-raw-card-dialog");
      if (dlg && dlg.open) dlg.close();
      if (id === "ms-raw-card-confirm") saveRawSource(true);
    });

    function runCompile() {
      var btn = document.getElementById("ms-compile-btn");
      var st = document.getElementById("ms-compile-status");
      if (btn) { btn.disabled = true; btn.textContent = "Compiling..."; }
      if (st) st.textContent = "Compiling manuscript...";
      ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/compile", {}).then(function (res) {
        if (btn) { btn.disabled = false; btn.textContent = "Compile"; }
        if (res.ok && res.body) {
          if (ctx.ackVersion) ctx.ackVersion();
          if (st) st.textContent = res.body.message || "Compiled paper.pdf.";
          ctx.showToast("Compiled paper.pdf.", false);
          if (ctx.onCompiled) ctx.onCompiled(res.body);
        } else {
          var msg = (res.body && res.body.error) || "Compilation failed";
          if (st) st.textContent = msg;
          ctx.showToast(msg, true, {
            errorLine: res.body && res.body.error_line,
            logExcerpt: res.body && res.body.log_excerpt
          });
        }
      }).catch(function (e) {
        if (btn) { btn.disabled = false; btn.textContent = "Compile"; }
        ctx.showToast("Compile error: " + (e.message || String(e)), true);
      });
    }

    function runGerbyExport() {
      var btn0 = document.getElementById("ms-gerby-btn");
      var st0 = document.getElementById("ms-gerby-status");
      var chk = document.getElementById("ms-gerby-verified");
      var bchk = document.getElementById("ms-gerby-backing");
      if (btn0) { btn0.disabled = true; btn0.textContent = "Exporting..."; }
      if (st0) st0.textContent = "Generating Gerby fileset...";
      ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/export-gerby", {
        verified_only: !!(chk && chk.checked),
        include_backing: !!(bchk && bchk.checked)
      }).then(function (res) {
        var btn = document.getElementById("ms-gerby-btn");
        var st = document.getElementById("ms-gerby-status");
        if (btn) { btn.disabled = false; btn.textContent = "Export Gerby fileset"; }
        if (res.ok && res.body) {
          if (ctx.ackVersion) ctx.ackVersion();
          var msg = res.body.message || "Exported Gerby fileset.";
          if (st) st.textContent = msg;
          ctx.showToast(msg, false);
        } else {
          var err = (res.body && res.body.error) || "Gerby export failed";
          if (st) st.textContent = err;
          ctx.showToast(err, true);
        }
      }).catch(function (e) {
        var btn = document.getElementById("ms-gerby-btn");
        if (btn) { btn.disabled = false; btn.textContent = "Export Gerby fileset"; }
        ctx.showToast("Gerby export error: " + (e.message || String(e)), true);
      });
    }

    return {
      applyCenterPartial: applyCenterPartial,
      observeLazyMath: observeLazyMath,
      ensureMathFor: ensureMathFor,
      ensureCodePane: ensureCodePane,
      clearSourceJump: clearSourceJump,
      jumpToSourceBlock: jumpToSourceBlock,
      jumpToSourceLine: jumpToSourceLine,
      renderFlash: renderFlash,
      scrollRawTextareaToLine: scrollRawTextareaToLine,
      consumeJumpLine: consumeJumpLine,
      saveRawSource: saveRawSource,
      confirmDiscardRawEdit: confirmDiscardRawEdit,
      markOverfullDisplayMath: markOverfullDisplayMath,
      watchLayoutForOverfull: watchLayoutForOverfull,
      runCompile: runCompile,
      runGerbyExport: runGerbyExport
    };
  };
})();
