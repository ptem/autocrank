(function () {
  window.autocrankInitManuscriptDnd = function (shell, opts) {
    if (!shell || !opts || opts.readOnly) return;
    if (shell._msDndDelegated) return;
    shell._msDndDelegated = true;

    var sendStructure = opts.sendStructure;
    var dragState = null;
    var dropPlan = null;
    var indicator = document.createElement("div");
    indicator.className = "ms-drop-indicator";
    indicator.innerHTML = '<span class="ms-drop-indicator-lbl"></span>';

    function clearDragVisuals() {
      if (indicator.parentNode) indicator.parentNode.removeChild(indicator);
      shell.querySelectorAll(".is-dragging").forEach(function (el) {
        el.classList.remove("is-dragging");
      });
      shell.querySelectorAll(".is-drop-zone-active").forEach(function (el) {
        el.classList.remove("is-drop-zone-active");
      });
      dropPlan = null;
    }

    function placeIndicator(parent, refNode, labelText) {
      if (!parent) return;
      var lbl = indicator.querySelector(".ms-drop-indicator-lbl");
      if (lbl) lbl.textContent = labelText;
      if (indicator.parentNode !== parent || indicator.nextSibling !== refNode) {
        parent.insertBefore(indicator, refNode || null);
      }
    }

    function isInteractiveChild(target) {
      return !!(target && target.closest && target.closest("input, textarea, select, button, a"));
    }

    // Track mousedown so dragging from text inside an input/button never hijacks text selection.
    var lastDownInteractive = false;
    shell.addEventListener("mousedown", function (ev) {
      lastDownInteractive = isInteractiveChild(ev.target);
    }, true);

    shell.addEventListener("dragstart", function (ev) {
      var target = ev.target && ev.target.closest
        ? ev.target.closest("[data-ms-drag-card], [data-ms-drag-item], [data-ms-drag-sub], [data-ms-drag-sec]")
        : null;
      if (!target) return;

      if (lastDownInteractive && !ev.target.closest(".ms-drag-grip, .ms-prose-gutter")) {
        ev.preventDefault();
        return;
      }

      var cardRef = target.getAttribute("data-ms-drag-card");
      if (cardRef) {
        dragState = { kind: "pool", cardRef: cardRef, srcEl: target };
        target.classList.add("is-dragging");
        ev.dataTransfer.effectAllowed = "copyMove";
        ev.dataTransfer.setData("text/plain", "pool:" + cardRef);
        return;
      }

      var itemAttr = target.getAttribute("data-ms-drag-item");
      if (itemAttr) {
        if (target.classList.contains("is-editing")) {
          ev.preventDefault();
          return;
        }
        var ip = itemAttr.split("|");
        dragState = {
          kind: "item",
          container: ip[0],
          index: parseInt(ip[1], 10),
          srcEl: target
        };
        target.classList.add("is-dragging");
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", "item:" + itemAttr);
        return;
      }

      var subAttr = target.getAttribute("data-ms-drag-sub");
      if (subAttr) {
        var sp = subAttr.split("|");
        var subWrap = target.closest(".ms-subsec-wrap");
        dragState = {
          kind: "sub",
          secId: sp[0],
          index: parseInt(sp[1], 10),
          srcEl: subWrap || target
        };
        if (subWrap) {
          subWrap.classList.add("is-dragging");
          if (ev.dataTransfer && typeof ev.dataTransfer.setDragImage === "function") {
            ev.dataTransfer.setDragImage(subWrap, 20, 16);
          }
        }
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", "sub:" + subAttr);
        return;
      }

      var secAttr = target.getAttribute("data-ms-drag-sec");
      if (secAttr != null) {
        var secWrap = target.closest(".ms-sec-block");
        dragState = {
          kind: "sec",
          index: parseInt(secAttr, 10),
          srcEl: secWrap || target
        };
        if (secWrap) {
          secWrap.classList.add("is-dragging");
          if (ev.dataTransfer && typeof ev.dataTransfer.setDragImage === "function") {
            ev.dataTransfer.setDragImage(secWrap, 20, 18);
          }
        }
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", "sec:" + secAttr);
      }
    });

    shell.addEventListener("dragover", function (ev) {
      if (!dragState) return;
      var canvas = document.getElementById("ms-paper-doc");
      if (!canvas || !canvas.contains(ev.target)) return;

      ev.preventDefault();
      ev.dataTransfer.dropEffect = dragState.kind === "pool" ? "copy" : "move";

      if (dragState.kind === "sec") {
        var secs = Array.from(canvas.querySelectorAll(":scope > section.ms-sec-block"));
        if (!secs.length) return;
        var chosenIdx = secs.length;
        var refEl = null;
        for (var i = 0; i < secs.length; i++) {
          var r = secs[i].getBoundingClientRect();
          if (ev.clientY < r.top + r.height / 2) {
            chosenIdx = i;
            refEl = secs[i];
            break;
          }
        }
        dropPlan = { op: "drag_move_section", index: dragState.index, target_index: chosenIdx };
        placeIndicator(canvas, refEl, "Move section here");
        return;
      }

      if (dragState.kind === "sub") {
        var hostSec = ev.target.closest("section.ms-sec-block");
        if (!hostSec) return;
        var targetSecId = hostSec.getAttribute("data-ms-sec-id");
        var secBody = hostSec.querySelector(':scope > .ms-sec-body');
        if (!targetSecId || !secBody) return;
        var subs = Array.from(secBody.querySelectorAll(":scope > .ms-subsec-wrap"));
        var subIdx = subs.length;
        var subRef = null;
        for (var j = 0; j < subs.length; j++) {
          var sr = subs[j].getBoundingClientRect();
          if (ev.clientY < sr.top + sr.height / 2) {
            subIdx = j;
            subRef = subs[j];
            break;
          }
        }
        dropPlan = {
          op: "drag_move_subsection",
          sec_id: dragState.secId,
          index: dragState.index,
          target_container: targetSecId,
          target_index: subIdx
        };
        placeIndicator(secBody, subRef, "Move subsection here");
        return;
      }

      // Pool card or placed item (card / prose): resolve exact container and index.
      var listEl = ev.target.closest("[data-ms-item-list]");
      if (!listEl) {
        var grp = ev.target.closest("[data-ms-drop]");
        if (grp) {
          var dropKey = grp.getAttribute("data-ms-drop");
          listEl = grp.querySelector('[data-ms-item-list="' + dropKey + '"]');
        }
      }
      if (!listEl) return;

      var targetContainer = listEl.getAttribute("data-ms-item-list");
      var items = Array.from(listEl.querySelectorAll(":scope > .ms-reorder-item"));
      var insertIdx = items.length;
      var refNode = null;
      for (var k = 0; k < items.length; k++) {
        var ir = items[k].getBoundingClientRect();
        if (ev.clientY < ir.top + ir.height / 2) {
          insertIdx = k;
          refNode = items[k];
          break;
        }
      }
      if (!refNode) {
        // Insert before any trailing subsections inside a section body.
        var firstSub = listEl.querySelector(":scope > .ms-subsec-wrap");
        if (firstSub) refNode = firstSub;
      }

      if (dragState.kind === "pool") {
        dropPlan = {
          op: "place_card",
          container: targetContainer,
          index: insertIdx,
          card_ref: dragState.cardRef
        };
        placeIndicator(listEl, refNode, "Insert card here");
      } else {
        dropPlan = {
          op: "drag_move",
          container: dragState.container,
          index: dragState.index,
          target_container: targetContainer,
          target_index: insertIdx
        };
        placeIndicator(listEl, refNode, "Move here");
      }
    });

    shell.addEventListener("drop", function (ev) {
      if (!dragState || !dropPlan) {
        clearDragVisuals();
        dragState = null;
        return;
      }
      ev.preventDefault();
      ev.stopPropagation();

      var plan = dropPlan;
      var st = dragState;
      clearDragVisuals();
      dragState = null;

      // Skip no-op drops onto the exact same position.
      if (plan.op === "drag_move_section" && (plan.target_index === st.index || plan.target_index === st.index + 1)) {
        return;
      }
      if (plan.op === "drag_move_subsection" && plan.target_container === st.secId
        && (plan.target_index === st.index || plan.target_index === st.index + 1)) {
        return;
      }
      if (plan.op === "drag_move" && plan.target_container === st.container
        && (plan.target_index === st.index || plan.target_index === st.index + 1)) {
        return;
      }
      sendStructure(plan);
    });

    shell.addEventListener("dragend", function () {
      clearDragVisuals();
      dragState = null;
    });
  };
})();
