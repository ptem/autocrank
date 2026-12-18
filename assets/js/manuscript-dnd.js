// Proof Loom drag-and-drop: handle-initiated pointer drag with floating ghost,
// edge auto-scrolling, magnetic upper/lower-half drop snapping, click-Move labeled slots,
// and section subtree drag.
(function () {
  window.autocrankInitManuscriptDnd = function (shell, opts) {
    if (!shell || !opts || opts.readOnly) return;
    if (shell._msDndBound) return;
    shell._msDndBound = true;

    var sendStructure = opts.sendStructure;
    var onMoveStateChange = opts.onMoveStateChange || function () {};
    var ptrDrag = null;
    var clickMove = null;
    var scrollRaf = 0;

    var esc = window.autocrankDom.esc;

    function clearDropHighlights() {
      shell.querySelectorAll(".is-drag-over, .is-drop-hit").forEach(function (el) {
        el.classList.remove("is-drag-over", "is-drop-hit");
      });
    }

    function describeItemNode(el) {
      if (!el) return "";
      if (el.classList.contains("ms-card-slab")) {
        var env = el.querySelector(".ms-beat-env");
        var txt = env ? env.textContent.trim().replace(/\.$/, "") : "";
        return txt || "card";
      }
      if (el.classList.contains("ms-prose-block")) return "prose";
      return "";
    }

    function describeSecNode(secEl) {
      if (!secEl) return "section";
      var num = secEl.querySelector(".ms-sec-num, .ms-rib-num");
      var inp = secEl.querySelector("input[data-ms-sec-title]");
      var title = (inp && inp.value) || (secEl.querySelector(".ms-rib-title, .ms-sec-title-ro") || {}).textContent || "";
      var n = num ? num.textContent.trim() : "";
      var t = title.trim();
      return (n && t) ? (n + " " + t) : (n || t || "section");
    }

    function clearMoveSlotDecorations() {
      shell.querySelectorAll(".ms-move-slot-lbl, .ms-moving-strip, .ms-rib-drop-tag").forEach(function (n) {
        n.remove();
      });
      shell.querySelectorAll(".is-move-slot, .is-move-noop, .is-moving-collapsed").forEach(function (el) {
        el.classList.remove("is-move-slot", "is-move-noop", "is-moving-collapsed");
      });
    }

    function decorateMoveTargets(spec, label, originEl, isClickMode) {
      clearMoveSlotDecorations();
      if (!spec) return;
      var hint = isClickMode ? "click to place" : "drop here";

      // In click-Move mode, collapse giant moving cards into a compact strip so destinations fit in view.
      if (isClickMode && originEl && originEl.parentNode) {
        originEl.classList.add("is-moving-collapsed");
        var strip = document.createElement("div");
        strip.className = "ms-moving-strip";
        strip.innerHTML = '<span>Moving <strong>' + esc(label) + '</strong></span>'
          + '<button type="button" class="ms-txt-act" data-ms-cancel-move="1">Cancel</button>';
        originEl.parentNode.insertBefore(strip, originEl);
      }

      if (spec.kind === "item") {
        shell.querySelectorAll(".ms-prose-seam[data-ms-drop-seam]").forEach(function (seam) {
          var sp = (seam.getAttribute("data-ms-drop-seam") || "").split("|");
          var tc = sp[0];
          var ti = parseInt(sp[1], 10);
          if (tc === spec.container && (ti === spec.index || ti === spec.index + 1)) {
            seam.classList.add("is-move-noop");
            return;
          }
          var nextSibling = seam.nextElementSibling;
          while (nextSibling && (nextSibling.classList.contains("ms-ghost-beat") || nextSibling.classList.contains("ms-moving-strip"))) {
            nextSibling = nextSibling.nextElementSibling;
          }
          var secEl = seam.closest(".ms-sec-block");
          var nextDesc = nextSibling && nextSibling.classList.contains("ms-reorder-item")
            ? describeItemNode(nextSibling)
            : "";
          var slotText = nextDesc
            ? ("Place <strong>" + esc(label) + "</strong> before " + esc(nextDesc))
            : ("Place <strong>" + esc(label) + "</strong> at end of " + esc(describeSecNode(secEl)));
          seam.classList.add("is-move-slot");
          var lblEl = document.createElement("div");
          lblEl.className = "ms-move-slot-lbl";
          lblEl.innerHTML = '<span>&#8627; ' + slotText + '</span><span class="mono ms-move-slot-hint">' + hint + '</span>';
          seam.appendChild(lblEl);
        });
        shell.querySelectorAll(".ms-rib-row[data-ms-drop-sec]").forEach(function (rib) {
          var right = rib.querySelector(".ms-rib-right");
          if (right) {
            var tag = document.createElement("span");
            tag.className = "mono ms-rib-drop-tag";
            tag.textContent = isClickMode ? "Click to move here" : "Drop into section";
            right.prepend(tag);
          }
        });
      } else if (spec.kind === "sec") {
        shell.querySelectorAll(".ms-prose-seam.is-sec-seam[data-ms-sec-seam]").forEach(function (seam) {
          var ti = parseInt(seam.getAttribute("data-ms-sec-seam") || "0", 10);
          if (ti === spec.index || ti === spec.index + 1) {
            seam.classList.add("is-move-noop");
            return;
          }
          var nextSec = seam.nextElementSibling;
          var slotText = (nextSec && nextSec.classList.contains("ms-sec-block"))
            ? ("Move <strong>" + esc(label) + "</strong> before " + esc(describeSecNode(nextSec)))
            : ("Move <strong>" + esc(label) + "</strong> to end of paper");
          seam.classList.add("is-move-slot");
          var lblEl = document.createElement("div");
          lblEl.className = "ms-move-slot-lbl";
          lblEl.innerHTML = '<span>&#8627; ' + slotText + '</span><span class="mono ms-move-slot-hint">' + hint + '</span>';
          seam.appendChild(lblEl);
        });
      }
    }

    function setMoveVisuals(active, spec, label, originEl, isClickMode) {
      shell.classList.toggle("is-move-mode", !!active);
      shell.classList.toggle("is-click-move", !!(active && isClickMode));
      var banner = document.getElementById("ms-move-banner");
      var lblEl = document.getElementById("ms-move-label");
      if (banner) banner.hidden = !(active && isClickMode);
      if (lblEl && label) lblEl.textContent = label;
      shell.querySelectorAll(".is-moving-origin").forEach(function (el) {
        el.classList.remove("is-moving-origin");
      });
      if (active && originEl) originEl.classList.add("is-moving-origin");
      shell.querySelectorAll(".ms-rib-row[data-ms-drop-sec]").forEach(function (r) {
        r.classList.toggle("is-drop-ready", !!active);
      });
      if (active) decorateMoveTargets(spec, label, originEl, isClickMode);
      else clearMoveSlotDecorations();
      onMoveStateChange(!!active);
    }

    function cancelClickMove() {
      if (!clickMove) return;
      clickMove = null;
      clearDropHighlights();
      setMoveVisuals(false, null, "", null, false);
    }

    function parseSpec(raw) {
      var parts = String(raw || "").split("|");
      if (parts[0] === "item") {
        return { kind: "item", container: parts[1], index: parseInt(parts[2], 10) };
      }
      if (parts[0] === "sec") {
        return { kind: "sec", index: parseInt(parts[1], 10) };
      }
      return null;
    }

    function executeDrop(spec, dz) {
      if (!spec || !dz || dz.classList.contains("is-move-noop")) return false;
      if (spec.kind === "item") {
        var dropSec = dz.getAttribute("data-ms-drop-sec");
        if (dropSec) {
          sendStructure({
            op: "drag_move",
            container: spec.container,
            index: spec.index,
            target_container: "sec:" + dropSec
          });
          return true;
        }
        var dropSeam = dz.getAttribute("data-ms-drop-seam");
        if (dropSeam) {
          var sp = dropSeam.split("|");
          var targetContainer = sp[0];
          var targetIdx = parseInt(sp[1], 10);
          if (targetContainer === spec.container && (targetIdx === spec.index || targetIdx === spec.index + 1)) {
            return false;
          }
          sendStructure({
            op: "drag_move",
            container: spec.container,
            index: spec.index,
            target_container: targetContainer,
            target_index: targetIdx
          });
          return true;
        }
      } else if (spec.kind === "sec") {
        var secEl = dz.closest ? dz.closest(".ms-sec-block[data-ms-sec-idx]") : null;
        var targetSecIdx = null;
        if (dz.hasAttribute && dz.hasAttribute("data-ms-sec-seam")) {
          targetSecIdx = parseInt(dz.getAttribute("data-ms-sec-seam"), 10);
        } else if (secEl) {
          targetSecIdx = parseInt(secEl.getAttribute("data-ms-sec-idx"), 10);
        }
        if (targetSecIdx != null && !isNaN(targetSecIdx) && targetSecIdx !== spec.index) {
          sendStructure({
            op: "drag_move_section",
            index: spec.index,
            target_index: targetSecIdx
          });
          return true;
        }
      }
      return false;
    }

    // Magnetic drop-target hit testing: dragging over the top/bottom half of any card or prose beat
    // automatically snaps to its adjacent insertion seam so you never have to pixel-hunt a thin gap.
    function resolvePointerDropZone(spec, clientX, clientY) {
      var under = document.elementFromPoint(clientX, clientY);
      if (!under || !under.closest) return null;
      if (spec.kind === "sec") {
        var secDirect = under.closest("[data-ms-sec-seam], .ms-rib-row[data-ms-drop-sec], .ms-sec-head");
        if (secDirect && !secDirect.classList.contains("is-move-noop")) return secDirect;
        var secBlk = under.closest(".ms-sec-block[data-ms-sec-idx]");
        if (secBlk) {
          var sr = secBlk.getBoundingClientRect();
          var pick = clientY < sr.top + sr.height / 2 ? secBlk.previousElementSibling : secBlk.nextElementSibling;
          if (pick && pick.hasAttribute("data-ms-sec-seam") && !pick.classList.contains("is-move-noop")) return pick;
        }
        return null;
      }
      var direct = under.closest("[data-ms-drop-sec], [data-ms-drop-seam]");
      if (direct && !direct.classList.contains("is-move-noop")) return direct;
      var beat = under.closest(".ms-reorder-item");
      if (beat) {
        var br = beat.getBoundingClientRect();
        var useBefore = clientY < br.top + br.height / 2;
        var sib = useBefore ? beat.previousElementSibling : beat.nextElementSibling;
        while (sib && sib.classList.contains("ms-ghost-beat")) {
          sib = useBefore ? sib.previousElementSibling : sib.nextElementSibling;
        }
        if (sib && sib.hasAttribute("data-ms-drop-seam") && !sib.classList.contains("is-move-noop")) {
          return sib;
        }
      }
      var body = under.closest(".ms-sec-body[data-ms-item-list]");
      if (body) {
        var seams = body.querySelectorAll(":scope > .ms-prose-seam[data-ms-drop-seam]:not(.is-move-noop)");
        var best = null;
        var bestDist = Infinity;
        for (var i = 0; i < seams.length; i++) {
          var r = seams[i].getBoundingClientRect();
          var d = Math.abs(clientY - (r.top + r.height / 2));
          if (d < bestDist) { bestDist = d; best = seams[i]; }
        }
        return best;
      }
      return null;
    }

    function updatePointerHit(clientX, clientY) {
      if (!ptrDrag || !ptrDrag.active) return;
      var dz = resolvePointerDropZone(ptrDrag.spec, clientX, clientY);
      if (ptrDrag.hitEl && ptrDrag.hitEl !== dz) {
        ptrDrag.hitEl.classList.remove("is-drag-over", "is-drop-hit");
      }
      ptrDrag.hitEl = dz;
      if (dz) {
        dz.classList.add(dz.classList.contains("ms-prose-seam") ? "is-drop-hit" : "is-drag-over");
      }
    }

    // Smooth edge auto-scroll inside #ms-paper-scroll while holding pointer drag near top/bottom edges.
    function stopAutoScroll() {
      if (scrollRaf) {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = 0;
      }
    }

    function stepAutoScroll() {
      scrollRaf = 0;
      if (!ptrDrag || !ptrDrag.active) return;
      var scroller = document.getElementById("ms-paper-scroll");
      if (scroller) {
        var sr = scroller.getBoundingClientRect();
        var zone = Math.min(96, Math.max(48, sr.height * 0.16));
        var y = ptrDrag.lastY;
        var delta = 0;
        if (y < sr.top + zone) {
          var tTop = Math.min(1, Math.max(0, (sr.top + zone - y) / zone));
          delta = -Math.round(4 + 18 * tTop * tTop);
        } else if (y > sr.bottom - zone) {
          var tBot = Math.min(1, Math.max(0, (y - (sr.bottom - zone)) / zone));
          delta = Math.round(4 + 18 * tBot * tBot);
        }
        if (delta !== 0) {
          var prev = scroller.scrollTop;
          scroller.scrollTop = prev + delta;
          if (scroller.scrollTop !== prev) {
            updatePointerHit(ptrDrag.lastX, ptrDrag.lastY);
          }
        }
      }
      scrollRaf = requestAnimationFrame(stepAutoScroll);
    }

    function finishPointerDrag(commit) {
      stopAutoScroll();
      if (!ptrDrag) return;
      var st = ptrDrag;
      ptrDrag = null;
      shell.classList.remove("is-dragging");
      if (st.handle && st.pointerId != null) {
        try { st.handle.releasePointerCapture(st.pointerId); } catch (_) {}
      }
      if (st.ghostEl && st.ghostEl.parentNode) st.ghostEl.parentNode.removeChild(st.ghostEl);
      var hit = st.hitEl;
      clearDropHighlights();
      setMoveVisuals(false, null, "", null, false);
      if (commit && st.active && hit) {
        executeDrop(st.spec, hit);
      }
    }

    shell.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      var handle = ev.target && ev.target.closest ? ev.target.closest("[data-ms-ptr-drag]") : null;
      if (!handle) return;
      var origin = handle.closest(".ms-reorder-item, .ms-sec-block");
      if (origin && origin.classList.contains("is-editing")) return;
      var spec = parseSpec(handle.getAttribute("data-ms-ptr-drag"));
      if (!spec) return;
      ev.preventDefault();
      cancelClickMove();
      var title = handle.getAttribute("data-ms-drag-title") || (spec.kind === "sec" ? "Section" : "Item");
      ptrDrag = {
        handle: handle,
        pointerId: ev.pointerId,
        spec: spec,
        title: title,
        originEl: origin,
        startX: ev.clientX,
        startY: ev.clientY,
        lastX: ev.clientX,
        lastY: ev.clientY,
        active: false,
        ghostEl: null,
        hitEl: null
      };
      try { handle.setPointerCapture(ev.pointerId); } catch (_) {}
    });

    window.addEventListener("pointermove", function (ev) {
      if (!ptrDrag) return;
      ptrDrag.lastX = ev.clientX;
      ptrDrag.lastY = ev.clientY;
      if (!ptrDrag.active) {
        if (Math.hypot(ev.clientX - ptrDrag.startX, ev.clientY - ptrDrag.startY) < 5) return;
        ptrDrag.active = true;
        shell.classList.add("is-dragging");
        setMoveVisuals(true, ptrDrag.spec, ptrDrag.title, ptrDrag.originEl, false);
        var g = document.createElement("div");
        g.className = "ms-drag-ghost";
        g.innerHTML = '<span class="mono ms-drag-ghost-tag">'
          + esc(ptrDrag.spec.kind === "sec" ? "SECTION" : "MOVE")
          + '</span><span class="truncate">' + esc(ptrDrag.title) + "</span>";
        document.body.appendChild(g);
        ptrDrag.ghostEl = g;
        if (!scrollRaf) scrollRaf = requestAnimationFrame(stepAutoScroll);
      }
      if (ptrDrag.ghostEl) {
        ptrDrag.ghostEl.style.left = (ev.clientX + 14) + "px";
        ptrDrag.ghostEl.style.top = (ev.clientY - 14) + "px";
      }
      updatePointerHit(ev.clientX, ev.clientY);
    });

    window.addEventListener("pointerup", function () {
      if (ptrDrag) finishPointerDrag(true);
    });
    window.addEventListener("pointercancel", function () {
      if (ptrDrag) finishPointerDrag(false);
    });

    // Click-Move fallback for keyboard/trackpad users with explicit labeled drop slots.
    shell.addEventListener("click", function (ev) {
      var startBtn = ev.target && ev.target.closest ? ev.target.closest("[data-ms-start-move]") : null;
      if (startBtn) {
        ev.stopPropagation();
        var spec = parseSpec(startBtn.getAttribute("data-ms-start-move"));
        if (!spec) return;
        if (clickMove && clickMove.raw === startBtn.getAttribute("data-ms-start-move")) {
          cancelClickMove();
          return;
        }
        clickMove = {
          raw: startBtn.getAttribute("data-ms-start-move"),
          spec: spec,
          label: startBtn.getAttribute("data-ms-move-label") || "Item"
        };
        setMoveVisuals(true, clickMove.spec, clickMove.label, startBtn.closest(".ms-reorder-item"), true);
        return;
      }
      if (ev.target && ev.target.closest && ev.target.closest("[data-ms-cancel-move]")) {
        cancelClickMove();
        return;
      }
      if (clickMove) {
        var targetZone = ev.target && ev.target.closest
          ? ev.target.closest("[data-ms-drop-sec], [data-ms-drop-seam]")
          : null;
        if (targetZone && !targetZone.classList.contains("is-move-noop")) {
          ev.preventDefault();
          ev.stopPropagation();
          var sp = clickMove.spec;
          cancelClickMove();
          executeDrop(sp, targetZone);
        }
      }
    }, true);

    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        if (ptrDrag) finishPointerDrag(false);
        if (clickMove) cancelClickMove();
      }
    });
  };
})();
