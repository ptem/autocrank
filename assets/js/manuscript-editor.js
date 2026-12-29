// Manuscript math/partial patching, Raw TeX view, compile flash, and Gerby export.
(function () {
  window.Autocrank.createManuscriptTex = function (ctx) {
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
            cleanupSubtreeObservers(lEl);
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
            cleanupSubtreeObservers(lEl);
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

    function cleanupSubtreeObservers(root, preserveSet) {
      if (!root) return;
      var skip = preserveSet || null;
      function isSkipped(node) {
        if (!skip || !node) return false;
        for (var i = 0; i < skip.length; i++) {
          if (skip[i] === node || (skip[i].contains && skip[i].contains(node))) return true;
        }
        return false;
      }
      if (root._msWidthObs && !isSkipped(root)) {
        try { root._msWidthObs.disconnect(); } catch (_) {}
        root._msWidthObs = null;
      }
      if (root.querySelectorAll) {
        root.querySelectorAll("[data-ms-slot-drawer], .ms-inbeat-drawer").forEach(function (el) {
          if (el._msWidthObs && !isSkipped(el)) {
            try { el._msWidthObs.disconnect(); } catch (_) {}
            el._msWidthObs = null;
          }
        });
        root.querySelectorAll("textarea").forEach(function (ta) {
          if (ta.__acHlCtrl && !isSkipped(ta)) {
            try { ta.__acHlCtrl.destroy(); } catch (_) {}
          }
        });
      }
    }

    function applyCenterPartial(centerEl, centerHtml) {
      if (!centerEl || typeof centerHtml !== "string") return false;
      if (tryPatchCenterInPlace(centerEl, centerHtml)) return true;

      // Full structural swap: preserve Split PDF live iframe stage and active editors if present!
      var prevBodies = captureRenderedBodies(document.getElementById("ms-paper-doc"));
      var prevEditors = Object.create(null);
      var preservedHosts = [];
      centerEl.querySelectorAll(".ms-card-slab.is-editing[data-ms-slot]").forEach(function (sl) {
        var host = sl.querySelector(".ms-slab-editor-host");
        if (host) {
          prevEditors[sl.getAttribute("data-ms-slot")] = host;
          preservedHosts.push(host);
        }
      });
      var oldPdfStage = document.getElementById("ms-pdf-stage");
      var oldPdfHasFrame = !!(oldPdfStage && oldPdfStage.querySelector("iframe.pdf-frame"));
      if (oldPdfHasFrame && oldPdfStage.parentNode) {
        oldPdfStage.parentNode.removeChild(oldPdfStage);
      }
      disconnectLayoutResizeObserver();
      cleanupSubtreeObservers(centerEl, preservedHosts);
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
      var esc = (window.Autocrank.dom && window.Autocrank.dom.esc)
        ? window.Autocrank.dom.esc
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
      var shLang = (function () {
        var sh = document.getElementById("ms-shell");
        return (sh && sh.getAttribute("data-ms-engine") === "typst") ? "Typst" : "TeX";
      })();
      if (o.errorLine) {
        var jBtn = document.createElement("button");
        jBtn.type = "button";
        jBtn.className = "btn ms-xs ghost";
        jBtn.textContent = "View L" + o.errorLine + " in " + shLang;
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
      var shEl = document.getElementById("ms-shell");
      var isTypst = !!(shEl && shEl.getAttribute("data-ms-engine") === "typst");
      var lang = isTypst ? "Typst" : "TeX";
      var pfx = isTypst ? "//" : "%";
      if (lead) {
        lead.textContent = "Your raw " + lang + " edit changes content inside " + cards.length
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
          ? "Removing " + pfx + " autocrank:begin/end fence comments detaches sync tracking for that card. Card files under threads/ and Merkle hashes stay untouched."
          : "Card files under threads/ and downstream Merkle hashes stay untouched. Modified block(s) will be marked as local paper wording.";
      }
      if (dlg && typeof dlg.showModal === "function") dlg.showModal();
    }

    var rawSaving = false;

    function saveRawSource(acknowledgeCardEdits) {
      var rawTa = document.getElementById("ms-raw-source-ta");
      if (!rawTa || rawSaving) return;
      rawSaving = true;
      var saveBtn = document.getElementById("ms-raw-save-btn");
      if (saveBtn) saveBtn.disabled = true;
      var done = function () {
        rawSaving = false;
        var sb = document.getElementById("ms-raw-save-btn");
        if (sb) sb.disabled = false;
      };
      ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/source/save", {
        raw_text: rawTa.value,
        expected_source_sha256: ctx.getSourceSha(),
        acknowledge_card_edits: !!acknowledgeCardEdits
      }).then(function (res) {
        done();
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
        done();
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

    document.addEventListener("autocrank:notation-mode-changed", function () {
      markOverfullDisplayMath();
      if (ctx && typeof ctx.onMathTypeset === "function") ctx.onMathTypeset();
    });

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
      var shEl = document.getElementById("ms-shell");
      var lang = (shEl && shEl.getAttribute("data-ms-engine") === "typst") ? "Typst" : "TeX";
      if (!window.confirm("Discard unsaved Raw " + lang + " edits?")) return false;
      ta.value = ta.defaultValue;
      ta.classList.remove("is-editing");
      var sh = document.getElementById("ms-shell");
      window.Autocrank.dirtyScope("manuscript", !!(sh && sh.querySelector(".is-editing")));
      return true;
    }

    document.addEventListener("input", function (ev) {
      var ta = ev.target;
      if (!ta || ta.id !== "ms-raw-source-ta") return;
      var dirty = ta.value !== ta.defaultValue;
      ta.classList.toggle("is-editing", dirty);
      var sh = document.getElementById("ms-shell");
      window.Autocrank.dirtyScope("manuscript", dirty || !!(sh && sh.querySelector(".is-editing")));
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

// Manuscript overlay engine: viewport-windowed orthogonal SVG brackets,
// Ghosts popover + inline Ghost Beat projection, Floating Pin Stack, and Focus dim.
(function () {
  window.Autocrank.createManuscriptLoom = function (ctx) {
    var shell = ctx.shell;
    var graph = { sections: [], slots: [], unplacedPool: [], pdfAnchors: {} };
    var slotById = Object.create(null);
    var slotByCard = Object.create(null);
    var drawRaf = 0;

    // View-only per-beat and per-proof folds (persisted per manuscript in sessionStorage).
    var foldKey = "autocrank_ms_folds:" + (shell.getAttribute("data-ms-slug") || "");
    var foldedBeats = Object.create(null);
    var foldedProofs = Object.create(null);
    try {
      var savedFolds = JSON.parse(sessionStorage.getItem(foldKey) || "null");
      if (savedFolds && typeof savedFolds === "object") {
        (savedFolds.beats || []).forEach(function (k) { foldedBeats[k] = true; });
        (savedFolds.proofs || []).forEach(function (k) { foldedProofs[k] = true; });
      }
    } catch (_) {}

    function persistFolds() {
      try {
        sessionStorage.setItem(foldKey, JSON.stringify({
          beats: Object.keys(foldedBeats),
          proofs: Object.keys(foldedProofs)
        }));
      } catch (_) {}
    }

    function applyFolds() {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      doc.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
        var sid = slab.getAttribute("data-ms-slot") || "";
        var bf = !!foldedBeats[sid];
        var pf = !!foldedProofs[sid];
        slab.classList.toggle("is-beat-folded", bf);
        slab.classList.toggle("is-proof-folded", pf);
        slab.querySelectorAll("[data-ms-fold-beat]").forEach(function (b) {
          b.setAttribute("aria-expanded", bf ? "false" : "true");
        });
        slab.querySelectorAll("[data-ms-fold-proof]").forEach(function (b) {
          b.setAttribute("aria-expanded", pf ? "false" : "true");
        });
      });
    }

    function toggleFoldAnchored(kind, slotId) {
      if (!slotId) return;
      var scroller = document.getElementById("ms-paper-scroll");
      var slab = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]');
      var beforeTop = (slab && scroller && slab.offsetParent !== null) ? slab.getBoundingClientRect().top : null;
      var map = kind === "proof" ? foldedProofs : foldedBeats;
      if (map[slotId]) delete map[slotId];
      else map[slotId] = true;
      persistFolds();
      applyFolds();
      if (slab && scroller && beforeTop !== null) {
        var delta = slab.getBoundingClientRect().top - beforeTop;
        if (Math.abs(delta) > 0.5) scroller.scrollTop += delta;
      }
      scheduleBrackets();
    }

    function unfoldBeat(slotId) {
      if (!slotId || !foldedBeats[slotId]) return;
      delete foldedBeats[slotId];
      persistFolds();
      applyFolds();
      scheduleBrackets();
    }

    shell.addEventListener("click", function (ev) {
      var t = ev.target;
      if (!t || !t.closest) return;
      var bBtn = t.closest("[data-ms-fold-beat]");
      if (bBtn) {
        ev.preventDefault();
        ev.stopPropagation();
        toggleFoldAnchored("beat", bBtn.getAttribute("data-ms-fold-beat"));
        return;
      }
      var pBtn = t.closest("[data-ms-fold-proof]");
      if (pBtn) {
        ev.preventDefault();
        ev.stopPropagation();
        toggleFoldAnchored("proof", pBtn.getAttribute("data-ms-fold-proof"));
      }
    });

    // Resizable panes state (Editor width, Floating Pin width, Split PDF ratio)
    var ED_W_KEY = "autocrank_ms_editor_w";
    var PIN_W_KEY = "autocrank_ms_pin_w";
    var SPLIT_KEY = "autocrank_ms_pdf_split";
    var DEFAULT_PIN_W = 356;
    var WIDE_PRESET_W = 1160;
    var editorWidthPref = "page"; // "page" | "full" | "<px>"
    var pinWidthPx = DEFAULT_PIN_W;
    var splitPct = 50;

    try {
      var svEd = localStorage.getItem(ED_W_KEY);
      if (svEd === "full" || svEd === "page" || (/^\d+$/.test(svEd || "") && parseInt(svEd, 10) >= 480)) {
        editorWidthPref = svEd;
      }
      var svPin = parseInt(localStorage.getItem(PIN_W_KEY) || "", 10);
      if (svPin >= 260 && svPin <= 2400) pinWidthPx = svPin;
      var svSp = parseFloat(localStorage.getItem(SPLIT_KEY) || "");
      if (svSp >= 20 && svSp <= 80) splitPct = svSp;
    } catch (_) {}

    function persistLayout() {
      try {
        localStorage.setItem(ED_W_KEY, String(editorWidthPref));
        localStorage.setItem(PIN_W_KEY, String(Math.round(pinWidthPx)));
        localStorage.setItem(SPLIT_KEY, String(Math.round(splitPct * 10) / 10));
      } catch (_) {}
    }

    function baseCanvasMeasurePx(canvas) {
      if (!canvas) return 804;
      var raw = parseFloat(canvas.style.getPropertyValue("--ms-text-w") || "680");
      return (isNaN(raw) ? 680 : raw) + 124;
    }

    function syncPaneWidths() {
      var stage = document.getElementById("ms-paper-stage");
      var pane = shell.querySelector(".ms-loom-pane");
      var scroller = document.getElementById("ms-paper-scroll");
      var canvas = document.getElementById("ms-loom-canvas");
      var dock = document.getElementById("ms-float-dock");
      var widthBtn = document.getElementById("ms-width-btn");
      var splitOpen = !!(stage && stage.classList.contains("is-split-pdf"));

      if (stage) {
        stage.style.setProperty("--ms-split-left", splitPct + "%");
      }

      var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
      var maxPin = Math.max(360, Math.floor(paneW * 0.82));
      var effPinW = Math.min(maxPin, Math.max(260, Math.round(pinWidthPx)));
      if (dock) {
        dock.style.setProperty("--ms-pin-w", effPinW + "px");
      }

      if (canvas) {
        canvas.classList.remove("is-custom-width", "is-full-width");
        canvas.style.removeProperty("--ms-editor-w");
        if (!splitOpen) {
          if (editorWidthPref === "full") {
            canvas.classList.add("is-full-width");
          } else if (editorWidthPref !== "page") {
            var px = parseInt(editorWidthPref, 10);
            if (!isNaN(px) && px >= 480) {
              canvas.classList.add("is-custom-width");
              canvas.style.setProperty("--ms-editor-w", px + "px");
            }
          }
        }
      }

      if (widthBtn) {
        if (editorWidthPref === "full") widthBtn.textContent = "Width: Full";
        else if (editorWidthPref === "page") widthBtn.textContent = "Width: Page";
        else if (parseInt(editorWidthPref, 10) === WIDE_PRESET_W) widthBtn.textContent = "Width: Wide";
        else widthBtn.textContent = "Width: " + editorWidthPref + "px";
        widthBtn.classList.toggle("is-toggled", editorWidthPref !== "page");
      }

      if (scroller && pane) {
        var dockOpen = !!(dock && !dock.hidden && !dock.classList.contains("is-minimized") && !splitOpen);
        if (!dockOpen) {
          scroller.style.paddingRight = "";
        } else {
          var D = effPinW + 28;
          var desiredEdW = editorWidthPref === "full"
            ? Math.max(480, paneW - D)
            : (editorWidthPref === "page" ? baseCanvasMeasurePx(canvas) : Math.max(480, parseInt(editorWidthPref, 10) || 804));
          // Continuous zero-shift / zero-overlap margin formula: 0px shift when free right margin
          // accommodates the dock, smoothly widening padding-right only as panes approach contact.
          var padRight = Math.min(D, Math.max(0, Math.ceil(desiredEdW + 2 * D - paneW)));
          scroller.style.paddingRight = padRight > 0 ? (padRight + "px") : "";
        }
      }
      scheduleBrackets();
    }

    function cycleEditorWidth() {
      if (editorWidthPref === "page") editorWidthPref = String(WIDE_PRESET_W);
      else if (editorWidthPref === String(WIDE_PRESET_W)) editorWidthPref = "full";
      else if (editorWidthPref === "full") editorWidthPref = "page";
      else editorWidthPref = "full";
      persistLayout();
      syncPaneWidths();
    }

    var activeResize = null;
    window.Autocrank.dom.bindDragHandle(shell, {
      selector: "[data-ms-resize-editor], [data-ms-resize-pin], [data-ms-resize-split]",
      draggingClass: "is-active",
      canStart: function (ev) { return ev.button === 0; },
      onStart: function (ev, handle) {
        ev.stopPropagation();
        shell.classList.add("is-dragging", "is-resizing-pane");
        if (handle.hasAttribute("data-ms-resize-editor")) {
          var canvas = document.getElementById("ms-loom-canvas");
          var scroller = document.getElementById("ms-paper-scroll");
          var pane = shell.querySelector(".ms-loom-pane");
          var curW = canvas ? canvas.getBoundingClientRect().width : 804;
          var padR = scroller ? (parseFloat(scroller.style.paddingRight) || 0) : 0;
          var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
          activeResize = {
            kind: "editor",
            side: handle.getAttribute("data-ms-resize-editor"),
            startX: ev.clientX,
            startW: curW,
            centered: padR === 0 && curW < paneW - 16
          };
        } else if (handle.hasAttribute("data-ms-resize-pin")) {
          var dock = document.getElementById("ms-float-dock");
          activeResize = {
            kind: "pin",
            startX: ev.clientX,
            startW: dock ? dock.getBoundingClientRect().width : pinWidthPx
          };
        } else {
          var stage = document.getElementById("ms-paper-stage");
          activeResize = {
            kind: "split",
            stageRect: stage ? stage.getBoundingClientRect() : { left: 0, width: window.innerWidth || 1280 }
          };
        }
      },
      onMove: function (ev) {
        if (!activeResize) return;
        var pane = shell.querySelector(".ms-loom-pane");
        var paneW = (pane && pane.clientWidth) || window.innerWidth || 1280;
        if (activeResize.kind === "editor") {
          var dx = ev.clientX - activeResize.startX;
          var sign = activeResize.side === "left" ? -1 : 1;
          var mult = activeResize.centered ? 2 : 1;
          var maxEd = Math.max(540, paneW - 12);
          var nextW = Math.round(Math.min(maxEd, Math.max(480, activeResize.startW + dx * sign * mult)));
          editorWidthPref = nextW >= maxEd - 18 ? "full" : String(nextW);
          syncPaneWidths();
        } else if (activeResize.kind === "pin") {
          var dxPin = activeResize.startX - ev.clientX;
          var maxPin = Math.max(360, Math.floor(paneW * 0.82));
          pinWidthPx = Math.round(Math.min(maxPin, Math.max(260, activeResize.startW + dxPin)));
          syncPaneWidths();
        } else if (activeResize.kind === "split") {
          var r = activeResize.stageRect;
          if (r.width > 0) {
            var pct = ((ev.clientX - r.left) / r.width) * 100;
            splitPct = Math.min(80, Math.max(20, pct));
            syncPaneWidths();
          }
        }
      },
      onEnd: function () {
        if (!activeResize) return;
        activeResize = null;
        shell.classList.remove("is-dragging", "is-resizing-pane");
        persistLayout();
        syncPaneWidths();
      },
      onReset: function (_ev, handle) {
        if (handle.hasAttribute("data-ms-resize-editor")) {
          editorWidthPref = "page";
        } else if (handle.hasAttribute("data-ms-resize-pin")) {
          pinWidthPx = DEFAULT_PIN_W;
        } else if (handle.hasAttribute("data-ms-resize-split")) {
          splitPct = 50;
        } else {
          return;
        }
        persistLayout();
        syncPaneWidths();
      }
    });

    function cardHrefFor(cardRef) {
      if (!cardRef || cardRef.indexOf("/") <= 0) return "";
      var parts = cardRef.split("/");
      var t = encodeURIComponent(parts[0]);
      var c = encodeURIComponent(parts[1]);
      if (document.body && document.body.hasAttribute("data-static-export")) {
        var pref = shell.getAttribute("data-static-prefix") || "";
        return pref + "t/" + t + "/c/" + c + "/index.html";
      }
      return "/t/" + t + "/c/" + c;
    }

    function cardInspectLink(cardRef) {
      var href = cardHrefFor(cardRef);
      if (!href) return "";
      var isStatic = !!(document.body && document.body.hasAttribute("data-static-export"));
      var modalAttr = isStatic ? "" : (' data-card-modal="' + esc(cardRef) + '"');
      return '<a class="ms-txt-act" href="' + esc(href) + '"' + modalAttr + ' title="Inspect full card details before placing">Card</a>';
    }

    var esc = window.Autocrank.dom.esc;

    function setGraph(nextGraph) {
      graph = (nextGraph && typeof nextGraph === "object")
        ? nextGraph
        : { sections: [], slots: [], unplacedPool: [], pdfAnchors: {} };
      if (!Array.isArray(graph.sections)) graph.sections = [];
      if (!Array.isArray(graph.slots)) graph.slots = [];
      if (!Array.isArray(graph.unplacedPool)) graph.unplacedPool = [];
      slotById = Object.create(null);
      slotByCard = Object.create(null);
      for (var i = 0; i < graph.slots.length; i++) {
        var s = graph.slots[i];
        slotById[s.slot] = s;
        if (s.mode !== "proof" && !slotByCard[s.cardRef]) {
          slotByCard[s.cardRef] = s;
        }
      }
    }

    function getSlot(slotId) {
      return slotById[slotId] || null;
    }

    // ---- Dependency-Chain Dynamic Fading (3-tier: focused, direct uses/used-by neighbors, everything else dimmed) ----
    function computeRelationMaps(activeSlotId) {
      var up = Object.create(null);
      var down = Object.create(null);
      var relSecs = Object.create(null);
      if (!activeSlotId) return { up: up, down: down, relSecs: relSecs };
      var s = slotById[activeSlotId];
      if (!s) return { up: up, down: down, relSecs: relSecs };
      if (s.secId) relSecs[s.secId] = "active";
      (s.depSlots || []).forEach(function (d) {
        up[d] = true;
        var ds = slotById[d];
        if (ds && ds.secId && !relSecs[ds.secId]) relSecs[ds.secId] = "up";
      });
      for (var i = 0; i < graph.slots.length; i++) {
        var cand = graph.slots[i];
        if (cand.slot === activeSlotId) continue;
        if ((cand.depSlots || []).indexOf(activeSlotId) >= 0 || cand.cardRef === s.cardRef) {
          down[cand.slot] = true;
          if (cand.secId && !relSecs[cand.secId]) relSecs[cand.secId] = "down";
        }
      }
      return { up: up, down: down, relSecs: relSecs };
    }

    function applyFocusDim(activeSlotId, focusFade) {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      var doFade = !!(focusFade && activeSlotId && slotById[activeSlotId]);
      var maps = doFade ? computeRelationMaps(activeSlotId) : null;

      // 1. Paper header fades softly while a card is focused (unless editing header/abstract).
      var hdr = doc.querySelector("#ms-paper-header");
      if (hdr) {
        hdr.classList.toggle("is-faded", !!(doFade && !hdr.querySelector(".is-editing") && !hdr.querySelector("#ms-meta-editor:not([hidden])")));
      }

      // 2. Cards: focused = 100%, direct USES = blue edge, direct USED BY = green edge, unrelated = dimmed.
      doc.querySelectorAll(".ms-paper-beat[data-ms-slot]").forEach(function (el) {
        var sid = el.getAttribute("data-ms-slot");
        var isSel = doFade && sid === activeSlotId;
        var isUp = !!(doFade && !isSel && sid && maps.up[sid]);
        var isDown = !!(doFade && !isSel && !isUp && sid && maps.down[sid]);
        el.classList.toggle("is-rel-up", isUp);
        el.classList.toggle("is-rel-down", isDown);
        el.classList.toggle("is-faded", !!(doFade && !isSel && !isUp && !isDown));
      });

      // 3. Prose blocks fade consistently with unrelated content (unless actively being edited).
      doc.querySelectorAll(".ms-prose-block").forEach(function (el) {
        if (el.closest("#ms-paper-header")) return;
        el.classList.toggle("is-faded", !!(doFade && !el.classList.contains("is-editing")));
      });

      // 4. Section headers & folded ribs: keep active/neighbor sections legible, fade unrelated sections.
      doc.querySelectorAll("section.ms-sec-block[data-ms-sec-id]").forEach(function (sec) {
        var secId = sec.getAttribute("data-ms-sec-id");
        var relKind = doFade && secId ? (maps.relSecs[secId] || "") : "";
        var head = sec.querySelector(":scope > .ms-sec-head");
        var rib = sec.querySelector(":scope > .ms-rib-row");
        if (head) head.classList.toggle("is-faded", !!(doFade && !relKind));
        if (rib) {
          rib.classList.toggle("is-faded", !!(doFade && !relKind));
          rib.classList.toggle("is-rel-up", relKind === "up");
          rib.classList.toggle("is-rel-down", relKind === "down");
        }
      });

      // 5. Inline Ghost Beats fade unless attached to the focused card.
      doc.querySelectorAll(".ms-ghost-beat[data-loom-ghost]").forEach(function (gEl) {
        var parts = (gEl.getAttribute("data-loom-ghost") || "").split("|");
        var tid = parts[1] || "";
        gEl.classList.toggle("is-faded", !!(doFade && tid && tid !== activeSlotId));
      });
    }

    // ---- Ghosts Popover + Inline Ghost Beat Projection ----
    function ghostStrandsMeta() {
      var pool = graph.unplacedPool || [];
      var missingCt = 0;
      var threadUnplaced = Object.create(null);
      var threadPlaced = Object.create(null);
      for (var i = 0; i < pool.length; i++) {
        var p = pool[i];
        if (p.needed_by_slots && p.needed_by_slots.length) missingCt++;
        threadUnplaced[p.thread] = (threadUnplaced[p.thread] || 0) + 1;
      }
      for (var j = 0; j < graph.slots.length; j++) {
        var th = (graph.slots[j].cardRef || "").split("/")[0];
        if (th) threadPlaced[th] = (threadPlaced[th] || 0) + 1;
      }
      var opts = [{ id: "missing", label: "Missing prereqs (" + missingCt + ")" }];
      Object.keys(threadUnplaced).sort().forEach(function (t) {
        var pl = threadPlaced[t] || 0;
        var un = threadUnplaced[t] || 0;
        opts.push({ id: "thread:" + t, label: t + "  " + pl + "/" + (pl + un) });
      });
      opts.push({ id: "all", label: "All unplaced (" + pool.length + ")" });
      opts.push({ id: "none", label: "Hide unplaced" });
      return opts;
    }

    function renderGhostPopover(activeStrand, searchQuery, readOnly) {
      var pop = document.getElementById("ms-ghost-pop");
      var btn = document.getElementById("ms-ghosts-btn");
      var opts = ghostStrandsMeta();
      var chosen = opts[0];
      for (var i = 0; i < opts.length; i++) {
        if (opts[i].id === activeStrand) { chosen = opts[i]; break; }
      }
      if (btn) {
        var isOn = activeStrand !== "none";
        btn.classList.toggle("warn-quiet", isOn && (graph.unplacedPool || []).length > 0);
        btn.classList.toggle("ghost", !isOn || !(graph.unplacedPool || []).length);
        btn.innerHTML = (isOn ? esc(chosen.label) : "Missing cards") + " &#9662;";
      }
      if (!pop || pop.hidden) return;

      var q = (searchQuery || "").trim().toLowerCase();
      var html = '<div class="ms-pop-head mono">UNPLACED CARDS</div>';
      opts.forEach(function (o) {
        var act = o.id === activeStrand ? " is-active" : "";
        html += '<button type="button" class="ms-ghost-pop-row mono' + act + '" data-ms-ghost-strand="' + esc(o.id) + '">'
          + '<span>' + esc(o.label) + '</span><span>' + (act ? "&#10003;" : "") + '</span></button>';
      });

      var pool = graph.unplacedPool || [];
      if (pool.length > 0 && !readOnly) {
        html += '<div class="ms-pop-sep"></div>'
          + '<input type="text" class="ms-inp ms-ghost-search" id="ms-ghost-search" value="' + esc(searchQuery || "") + '" placeholder="Quick place card..." aria-label="Filter unplaced cards" />';
        var matches = pool.filter(function (p) {
          if (!q) return p.needed_by_slots && p.needed_by_slots.length > 0;
          var hay = (p.title + " " + p.card_ref + " " + p.thread).toLowerCase();
          return hay.indexOf(q) >= 0;
        });
        if (!q && !matches.length) matches = pool.slice(0, 6);
        else matches = matches.slice(0, 8);
        if (matches.length) {
          html += '<div class="ms-ghost-quick-list">';
          matches.forEach(function (p) {
            var prereqBtn = p.missing_prereqs_count > 1
              ? '<button type="button" class="ms-txt-act" data-ms-place-prereqs="' + esc(p.card_ref) + '|" title="Place card with its ' + (p.missing_prereqs_count - 1) + ' missing prerequisite(s)">+Prereqs (' + p.missing_prereqs_count + ')</button>'
              : "";
            var inspectBtn = cardInspectLink(p.card_ref);
            html += '<div class="ms-ghost-quick-row">'
              + '<div class="ms-ghost-quick-meta"><span class="mono subtle">' + esc(p.kind_code) + '</span> <span class="truncate" title="' + esc(p.title) + '">' + esc(p.title) + '</span></div>'
              + '<div class="ms-ghost-quick-acts">' + inspectBtn + prereqBtn
              + '<button type="button" class="ms-txt-act" data-ms-place-card="' + esc(p.card_ref) + '" title="Place this card into the active section">+ Place</button></div></div>';
          });
          html += '</div>';
        }
      }
      pop.innerHTML = html;
    }

    function renderGhostBeats(activeStrand, readOnly) {
      var doc = document.getElementById("ms-paper-doc");
      if (!doc) return;
      doc.querySelectorAll(".ms-ghost-beat").forEach(function (el) { el.remove(); });
      if (activeStrand === "none") return;

      var pool = graph.unplacedPool || [];
      if (!pool.length) return;
      var selected = pool.filter(function (p) {
        if (activeStrand === "missing") return p.needed_by_slots && p.needed_by_slots.length > 0;
        if (activeStrand === "all") return true;
        if (activeStrand.indexOf("thread:") === 0) return p.thread === activeStrand.slice(7);
        return false;
      });
      if (!selected.length) return;

      var fallbackBody = doc.querySelector(".ms-sec-block:not(.is-rib-folded) > .ms-sec-body")
        || doc.querySelector(".ms-sec-body");
      if (!fallbackBody) return;

      // Cap projected inline ghosts to keep huge workspaces snappy (rest remain in popover search).
      selected.slice(0, 18).forEach(function (card) {
        var isNeed = !!(card.needed_by_slots && card.needed_by_slots.length);
        var targetSlotId = isNeed
          ? card.needed_by_slots[0]
          : (card.extends_slots && card.extends_slots[0]) || "";
        var targetEl = targetSlotId
          ? doc.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(targetSlotId) + '"]')
          : null;

        var hostBody = (targetEl && targetEl.closest(".ms-sec-body")) || fallbackBody;
        var hostCkey = hostBody.getAttribute("data-ms-item-list") || "";
        var targetIdx = targetEl ? parseInt(targetEl.getAttribute("data-ms-idx") || "0", 10) : 0;
        var insertIdx = targetEl ? (isNeed ? targetIdx : targetIdx + 1) : hostBody.querySelectorAll(":scope > .ms-reorder-item").length;

        var reason = isNeed
          ? "Missing prereq for " + (slotById[targetSlotId] ? (slotById[targetSlotId].envLabel + " " + slotById[targetSlotId].num) : targetSlotId)
          : (targetSlotId && slotById[targetSlotId]
              ? "Extends " + slotById[targetSlotId].envLabel + " " + slotById[targetSlotId].num
              : "Unplaced in " + card.thread);

        var ghostInspect = cardInspectLink(card.card_ref);
        var acts = '<div class="ms-ghost-acts">' + ghostInspect
          + (readOnly ? "" : (
              (card.missing_prereqs_count > 1
                ? '<button type="button" class="ms-txt-act" data-ms-place-prereqs="' + esc(card.card_ref) + '|' + esc(hostCkey) + '|' + insertIdx + '" title="Place this card together with its ' + (card.missing_prereqs_count - 1) + ' missing prerequisite(s)">Place + prereqs (+' + (card.missing_prereqs_count - 1) + ')</button>'
                : "")
              + '<button type="button" class="ms-txt-act warn" data-ms-place-dep="' + esc(card.card_ref) + '|' + esc(hostCkey) + '|' + insertIdx + '" title="Insert this card directly at this position in the paper">+ Place here</button>'
            ))
          + '</div>';

        var g = document.createElement("div");
        g.className = "ms-ghost-beat" + (isNeed ? "" : " is-soft");
        g.setAttribute("data-loom-ghost", card.card_ref + "|" + targetSlotId);
        g.innerHTML = '<div class="ms-ghost-head">'
          + '<div class="ms-ghost-title-wrap"><span class="mono subtle">' + esc(card.kind_code) + '</span> '
          + '<strong class="ms-ghost-title">' + esc(card.title) + '</strong> '
          + '<span class="mono ms-ghost-reason">' + esc(reason) + '</span></div>'
          + acts + '</div>'
          + (card.gist ? '<div class="ms-ghost-gist small muted">' + esc(card.gist) + '</div>' : "");

        if (targetEl && targetEl.parentNode === hostBody) {
          if (isNeed) hostBody.insertBefore(g, targetEl);
          else hostBody.insertBefore(g, targetEl.nextSibling);
        } else {
          hostBody.appendChild(g);
        }
        if (typeof renderAutocrankMath === "function") {
          renderAutocrankMath(g);
        }
      });
    }

    // ---- Zero-Shift Floating Pin Stack ----
    function renderFloatPins(pins, pinCollapsed, dockMinimized, splitPdfOpen) {
      var dock = document.getElementById("ms-float-dock");
      // Sync highlight-only USES pin chips and beat Pin buttons regardless of dock visibility.
      shell.querySelectorAll("[data-ms-pin-slot]").forEach(function (btn) {
        var sid = btn.getAttribute("data-ms-pin-slot");
        var on = pins.indexOf(sid) >= 0;
        btn.classList.toggle("is-pinned", on);
        if (btn.classList.contains("ms-txt-act")) {
          btn.classList.toggle("is-on", on);
          btn.textContent = on ? "Pinned" : "Pin";
          btn.title = on
            ? "Unpin this card from the floating reference dock"
            : "Pin card statement in floating reference dock";
        }
      });

      if (!dock) return;
      var validPins = pins.filter(function (pid) { return !!slotById[pid]; });
      if (splitPdfOpen || !validPins.length) {
        dock.hidden = true;
        dock.innerHTML = "";
        syncPaneWidths();
        return;
      }
      dock.hidden = false;
      dock.classList.toggle("is-minimized", !!dockMinimized);

      if (dockMinimized) {
        dock.innerHTML = '<div class="ms-float-dock-box">'
          + '<div class="ms-float-dock-head is-min">'
          + '<button type="button" class="ms-txt-act is-on mono" data-ms-dock-min="1" title="Expand floating pinned references">Pinned references (' + validPins.length + ') &#9662;</button>'
          + '<button type="button" class="ms-txt-act" data-ms-clear-pins="1" title="Remove all pinned references">Clear</button>'
          + '</div></div>';
        syncPaneWidths();
        return;
      }

      var rows = validPins.map(function (pid) {
        var tr = slotById[pid];
        var col = !!pinCollapsed[pid];
        var titleTxt = tr.envLabel + " " + tr.num + " · " + tr.title;
        var insBtn = tr.labelKey
          ? '<button type="button" class="ms-txt-act mono" data-ms-ins-ref="' + esc(tr.labelKey) + '" title="Insert \\ref{' + esc(tr.labelKey) + '}">+\\ref</button>'
          : "";
        var bodyHtml = "";
        if (!col) {
          var liveStmt = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(pid) + '"] .ms-slab-stmt');
          if (liveStmt) {
            bodyHtml = '<div class="ms-pin-stmt' + (liveStmt.classList.contains("is-upright") ? " is-upright" : "") + '">' + liveStmt.innerHTML + '</div>';
          } else {
            bodyHtml = '<div class="ms-pin-stmt">' + esc(tr.stmtTex || "").replace(/\n\n+/g, "<br><br>").replace(/\n/g, " ") + '</div>';
          }
        }
        return '<div class="ms-pin-item">'
          + '<div class="ms-pin-head">'
          + '<button type="button" class="ms-pin-title-btn mono" data-ms-colpin="' + esc(pid) + '" title="' + esc(titleTxt) + '">'
          + (col ? "&#9656; " : "&#9662; ") + esc(titleTxt) + '</button>'
          + '<div class="ms-pin-acts">' + insBtn
          + '<button type="button" class="ms-txt-act" data-ms-pin-slot="' + esc(pid) + '" aria-label="Unpin ' + esc(titleTxt) + '" title="Unpin">&times;</button></div>'
          + '</div>' + bodyHtml + '</div>';
      }).join("");

      dock.innerHTML = '<div class="ms-float-dock-box">'
        + '<div class="ms-pin-sash" data-ms-resize-pin="1" title="Drag to resize pinned references · double-click to reset" aria-hidden="true"></div>'
        + '<div class="ms-float-dock-head">'
        + '<span class="mono subtle ms-pin-hdr-lbl">PINNED REFERENCES (' + validPins.length + ')</span>'
        + '<div class="ms-pin-acts"><button type="button" class="ms-txt-act" data-ms-dock-min="1" title="Collapse pinned references dock to a compact bar">Minimize</button>'
        + '<button type="button" class="ms-txt-act" data-ms-clear-pins="1" title="Remove all pinned references">Clear</button></div>'
        + '</div><div class="ms-pane-scroll ms-pin-scroll">' + rows + '</div></div>';

      if (typeof renderAutocrankMath === "function") {
        renderAutocrankMath(dock);
      }
      syncPaneWidths();
    }

    // ---- Viewport-Windowed Orthogonal Left-Gutter SVG Bracket Router ----
    var cachedLoomLayout = null;
    var loomLayoutDirty = true;
    var lastSvgWindow = null;

    function scheduleBrackets() {
      loomLayoutDirty = true;
      if (drawRaf) return;
      drawRaf = requestAnimationFrame(function () {
        drawRaf = 0;
        drawBracketsNow(false);
      });
    }

    function scheduleScrollBrackets() {
      if (drawRaf) return;
      drawRaf = requestAnimationFrame(function () {
        drawRaf = 0;
        drawBracketsNow(true);
      });
    }

    function measureLoomLayout(canvas, cr) {
      var anchors = Object.create(null);
      canvas.querySelectorAll(".ms-card-slab[data-loom-node]").forEach(function (el) {
        if (el.offsetParent === null) return;
        var r = el.getBoundingClientRect();
        if (r.height <= 0) return;
        anchors[el.getAttribute("data-loom-node")] = {
          y: Math.round((r.top - cr.top) + Math.min(20, r.height / 2)),
          x: Math.round(r.left - cr.left)
        };
      });
      var secAnchors = Object.create(null);
      canvas.querySelectorAll("[data-loom-sec-folded]").forEach(function (el) {
        if (el.hidden || el.offsetParent === null) return;
        var r = el.getBoundingClientRect();
        if (r.height <= 0) return;
        secAnchors[el.getAttribute("data-loom-sec-folded")] = {
          y: Math.round((r.top - cr.top) + r.height / 2),
          x: Math.round(r.left - cr.left)
        };
      });
      return {
        anchors: anchors,
        secAnchors: secAnchors,
        canvasH: Math.max(canvas.scrollHeight, 240),
        w: Math.max(Math.round(cr.width), 260)
      };
    }

    function drawBracketsNow(scrollOnly) {
      var canvas = document.getElementById("ms-loom-canvas");
      var svg = document.getElementById("ms-loom-svg");
      var scroller = document.getElementById("ms-paper-scroll");
      if (!canvas || !svg || !scroller) return;

      var paperPanel = shell.querySelector('[data-ms-panel="paper"]');
      if (paperPanel && paperPanel.hidden) return;

      var activeId = ctx.getFocusedSlot();
      var hasGhosts = !!canvas.querySelector(".ms-ghost-beat");
      var hasKnots = !!(graph && Array.isArray(graph.slots) && graph.slots.some(function (s) {
        return s && Array.isArray(s.outOfOrderSlots) && s.outOfOrderSlots.length > 0;
      }));
      if (scrollOnly && !loomLayoutDirty && !activeId && !hasGhosts && !hasKnots && svg.childNodes.length === 0) {
        return;
      }

      var cr = canvas.getBoundingClientRect();
      var sr = scroller.getBoundingClientRect();
      if (cr.width <= 0 || sr.height <= 0) return;

      // Batch all DOM reads BEFORE mutating svg attributes/styles (zero read-after-write reflow).
      if (loomLayoutDirty || !cachedLoomLayout) {
        cachedLoomLayout = measureLoomLayout(canvas, cr);
        loomLayoutDirty = false;
        lastSvgWindow = null;
      }

      var overscan = 280;
      var visTop = Math.max(0, Math.floor(sr.top - cr.top));
      var visBot = Math.min(cachedLoomLayout.canvasH, Math.ceil(sr.bottom - cr.top));
      if (
        scrollOnly
        && lastSvgWindow
        && lastSvgWindow.activeId === activeId
        && visTop >= lastSvgWindow.winTop + 60
        && visBot <= lastSvgWindow.winBot - 60
      ) {
        return;
      }

      var winTop = Math.max(0, visTop - overscan);
      var winBot = Math.min(cachedLoomLayout.canvasH, visBot + overscan);
      var winH = Math.max(240, winBot - winTop);
      var w = cachedLoomLayout.w;
      lastSvgWindow = { winTop: winTop, winBot: winBot, activeId: activeId };

      var anchors = cachedLoomLayout.anchors;
      var secAnchors = cachedLoomLayout.secAnchors;

      function anchorOf(slotId) {
        if (anchors[slotId]) return anchors[slotId];
        var s = slotById[slotId];
        return (s && secAnchors[s.secId]) || null;
      }

      function intersectsWindow(y1, y2) {
        var lo = Math.min(y1, y2);
        var hi = Math.max(y1, y2);
        return hi >= winTop && lo <= winBot;
      }

      var parts = [];
      var selA = activeId ? anchorOf(activeId) : null;
      var selSlot = activeId ? slotById[activeId] : null;
      var R = 6;

      // 1. Blue Upstream Bracket (Lane x = 50)
      if (selA && selSlot) {
        var upNodes = [];
        (selSlot.depSlots || []).forEach(function (depSid) {
          var a = anchorOf(depSid);
          if (a && a.y < selA.y - 4) upNodes.push({ id: depSid, y: a.y, x: a.x });
        });
        if (upNodes.length) {
          upNodes.sort(function (a, b) { return a.y - b.y; });
          var topN = upNodes[0];
          var botY = selA.y - 5;
          if (intersectsWindow(topN.y, botY)) {
            var xB = 50;
            var rEff = Math.min(R, Math.max(2, Math.floor((botY - topN.y) / 2)));
            var mainPath = "M " + topN.x + " " + topN.y + " H " + (xB + rEff)
              + " Q " + xB + " " + topN.y + " " + xB + " " + (topN.y + rEff)
              + " V " + (botY - rEff) + " Q " + xB + " " + botY + " " + (xB + rEff) + " " + botY
              + " H " + (selA.x - 3);
            var grp = ['<g class="ms-bracket-group">'];
            grp.push('<path d="' + mainPath + '" fill="none" stroke="var(--primary)" stroke-width="1.65" opacity="0.92" />');
            grp.push('<polygon points="' + selA.x + ',' + botY + ' ' + (selA.x - 6) + ',' + (botY - 3.5) + ' ' + (selA.x - 6) + ',' + (botY + 3.5) + '" fill="var(--primary)" />');
            var seenY = Object.create(null);
            upNodes.forEach(function (n, idx) {
              if (idx > 0 && !seenY[n.y]) {
                grp.push('<path d="M ' + xB + ' ' + n.y + ' H ' + n.x + '" fill="none" stroke="var(--primary)" stroke-width="1.5" opacity="0.86" />');
              }
              seenY[n.y] = true;
              var ds = slotById[n.id];
              var lbl = ds ? (ds.envLabel + " " + ds.num) : n.id;
              grp.push('<g class="ms-bracket-hit" data-ms-pin-slot="' + esc(n.id) + '"><title>Click to pin ' + esc(lbl) + '</title>'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="8" fill="transparent" />'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="2.8" fill="var(--primary)" /></g>');
            });
            grp.push("</g>");
            parts.push(grp.join(""));
          }
        }

        // 2. Green Downstream Bracket (Lane x = 64)
        var downNodes = [];
        for (var i = 0; i < graph.slots.length; i++) {
          var cand = graph.slots[i];
          if ((cand.depSlots || []).indexOf(activeId) >= 0) {
            var b = anchorOf(cand.slot);
            if (b && b.y > selA.y + 4) downNodes.push({ id: cand.slot, y: b.y, x: b.x });
          }
        }
        if (downNodes.length) {
          downNodes.sort(function (a, b) { return a.y - b.y; });
          var dTop = selA.y + 5;
          var lastD = downNodes[downNodes.length - 1];
          if (intersectsWindow(dTop, lastD.y)) {
            var xG = 64;
            var rG = Math.min(R, Math.max(2, Math.floor((lastD.y - dTop) / 2)));
            var dPath = "M " + selA.x + " " + dTop + " H " + (xG + rG)
              + " Q " + xG + " " + dTop + " " + xG + " " + (dTop + rG)
              + " V " + (lastD.y - rG) + " Q " + xG + " " + lastD.y + " " + (xG + rG) + " " + lastD.y
              + " H " + lastD.x;
            var dgrp = ['<g class="ms-bracket-group" opacity="0.72">'];
            dgrp.push('<path d="' + dPath + '" fill="none" stroke="var(--success)" stroke-width="1.55" />');
            var seenDY = Object.create(null);
            downNodes.forEach(function (n, idx) {
              if (idx < downNodes.length - 1 && !seenDY[n.y]) {
                dgrp.push('<path d="M ' + xG + ' ' + n.y + ' H ' + n.x + '" fill="none" stroke="var(--success)" stroke-width="1.45" />');
              }
              seenDY[n.y] = true;
              var ds = slotById[n.id];
              var lbl = ds ? (ds.envLabel + " " + ds.num) : n.id;
              dgrp.push('<g class="ms-bracket-hit" data-ms-pin-slot="' + esc(n.id) + '"><title>Click to pin ' + esc(lbl) + '</title>'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="8" fill="transparent" />'
                + '<circle cx="' + n.x + '" cy="' + n.y + '" r="2.6" fill="var(--success)" /></g>');
            });
            dgrp.push("</g>");
            parts.push(dgrp.join(""));
          }
        }
      }

      // 3. Amber Ghost Staples
      canvas.querySelectorAll(".ms-ghost-beat[data-loom-ghost]").forEach(function (gEl) {
        var sp = (gEl.getAttribute("data-loom-ghost") || "").split("|");
        var tid = sp[1];
        var tgt = tid ? anchorOf(tid) : null;
        if (!tgt) return;
        var gr = gEl.getBoundingClientRect();
        if (gr.height <= 0) return;
        var gx = Math.round(gr.left - cr.left);
        var gy = Math.round((gr.top - cr.top) + Math.min(20, gr.height / 2));
        if (Math.abs(gy - tgt.y) < 6 || !intersectsWindow(gy, tgt.y)) return;
        var isRel = !activeId || tid === activeId;
        var xA = Math.min(gx, tgt.x) - 10;
        var rA = Math.min(4, Math.floor(Math.abs(tgt.y - gy) / 2));
        var gPath = "M " + gx + " " + gy + " H " + (xA + rA)
          + " Q " + xA + " " + gy + " " + xA + " " + (gy < tgt.y ? gy + rA : gy - rA)
          + " V " + (gy < tgt.y ? tgt.y - rA : tgt.y + rA)
          + " Q " + xA + " " + tgt.y + " " + (xA + rA) + " " + tgt.y + " H " + tgt.x;
        parts.push('<g class="ms-bracket-group' + (isRel ? "" : " is-dim") + '">'
          + '<path d="' + gPath + '" fill="none" stroke="var(--warning)" stroke-width="1.4" stroke-dasharray="3 3" />'
          + '<circle cx="' + gx + '" cy="' + gy + '" r="2.4" fill="var(--warning)" /></g>');
      });

      // 4. Red Outer Order-Knot Brackets (Lane x = 24) with clickable ↑ Fix button
      var readOnly = ctx.isReadOnly();
      for (var k = 0; k < graph.slots.length; k++) {
        var consumer = graph.slots[k];
        var oooSlots = consumer.outOfOrderSlots || [];
        var oooRefs = consumer.outOfOrderRefs || [];
        for (var m = 0; m < oooSlots.length; m++) {
          var depSid = oooSlots[m];
          var depRef = oooRefs[m] || (slotById[depSid] && slotById[depSid].cardRef) || "";
          var aNode = anchorOf(depSid);
          var bNode = anchorOf(consumer.slot);
          if (!aNode || !bNode || !intersectsWindow(aNode.y, bNode.y)) continue;
          var isRelKnot = !activeId || consumer.slot === activeId || depSid === activeId;
          var topY = Math.min(aNode.y, bNode.y);
          var botY2 = Math.max(aNode.y, bNode.y);
          var topX = aNode.y < bNode.y ? aNode.x : bNode.x;
          var botX = aNode.y < bNode.y ? bNode.x : aNode.x;
          var xR = 24;
          var rR = Math.min(R, Math.max(2, Math.floor((botY2 - topY) / 2)));
          var midY = Math.round((topY + botY2) / 2);
          var rPath = "M " + botX + " " + botY2 + " H " + (xR + rR)
            + " Q " + xR + " " + botY2 + " " + xR + " " + (botY2 - rR)
            + " V " + (topY + rR) + " Q " + xR + " " + topY + " " + (xR + rR) + " " + topY
            + " H " + (topX - 3);
          var fixAttr = !readOnly && depRef
            ? ' class="ms-clickable-arc" data-ms-move-dep="' + esc(depRef + "|" + consumer.container + "|" + consumer.index) + '"'
            : "";
          var pill = !readOnly && depRef
            ? '<g' + fixAttr + '><title>Move dependency before ' + esc(consumer.envLabel + " " + consumer.num) + '</title>'
              + '<rect x="3" y="' + (midY - 9) + '" width="42" height="17" rx="2" fill="var(--bg)" stroke="var(--error)" stroke-width="1" />'
              + '<text x="24" y="' + (midY + 3) + '" text-anchor="middle" fill="var(--error)" font-size="10" font-family="ui-monospace,monospace" font-weight="600">&uarr; Fix</text></g>'
            : "";
          parts.push('<g class="ms-bracket-group' + (isRelKnot ? "" : " is-dim") + '">'
            + (fixAttr ? '<path' + fixAttr + ' d="' + rPath + '" fill="none" stroke="transparent" stroke-width="14" />' : "")
            + '<path d="' + rPath + '" fill="none" stroke="var(--error)" stroke-width="1.6" stroke-dasharray="4 3" />'
            + '<polygon points="' + topX + ',' + topY + ' ' + (topX - 6) + ',' + (topY - 3.5) + ' ' + (topX - 6) + ',' + (topY + 3.5) + '" fill="var(--error)" />'
            + pill + "</g>");
        }
      }

      svg.style.top = winTop + "px";
      svg.setAttribute("width", String(w));
      svg.setAttribute("height", String(winH));
      svg.setAttribute("viewBox", "0 " + winTop + " " + w + " " + winH);
      svg.innerHTML = parts.join("");
    }

    function bindScrollRedraw() {
      var scroller = document.getElementById("ms-paper-scroll");
      if (scroller && !scroller._msLoomScroll) {
        scroller._msLoomScroll = true;
        scroller.addEventListener("scroll", scheduleScrollBrackets, { passive: true });
      }
    }

    window.addEventListener("resize", function () {
      syncPaneWidths();
    });

    return {
      setGraph: setGraph,
      getSlot: getSlot,
      applyFocusDim: applyFocusDim,
      applyFolds: applyFolds,
      unfoldBeat: unfoldBeat,
      renderGhostPopover: renderGhostPopover,
      renderGhostBeats: renderGhostBeats,
      renderFloatPins: renderFloatPins,
      syncPaneWidths: syncPaneWidths,
      cycleEditorWidth: cycleEditorWidth,
      scheduleBrackets: scheduleBrackets,
      bindScrollRedraw: bindScrollRedraw
    };
  };
})();
