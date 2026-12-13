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

    function headingLevelLabel(lvl) {
      if (lvl === 1) return "section";
      if (lvl === 2) return "subsection";
      return "subsubsection";
    }

    function computeSubtreeEnd(nodes, srcIdx) {
      if (srcIdx < 0 || srcIdx >= nodes.length) return srcIdx + 1;
      var lvl = parseInt(nodes[srcIdx].getAttribute("data-ms-sec-level") || "1", 10);
      var end = srcIdx + 1;
      while (end < nodes.length) {
        var nl = parseInt(nodes[end].getAttribute("data-ms-sec-level") || "1", 10);
        if (nl <= lvl) break;
        end += 1;
      }
      return end;
    }

    // Track mousedown so dragging from text inside an input/button never hijacks text selection.
    var lastDownInteractive = false;
    shell.addEventListener("mousedown", function (ev) {
      lastDownInteractive = isInteractiveChild(ev.target);
    }, true);

    shell.addEventListener("dragstart", function (ev) {
      var target = ev.target && ev.target.closest
        ? ev.target.closest("[data-ms-drag-card], [data-ms-drag-item], [data-ms-drag-sec]")
        : null;
      if (!target) return;

      var isNavRow = target.classList.contains("ms-nav-row");
      if (lastDownInteractive && !isNavRow && !ev.target.closest(".ms-drag-grip, .ms-prose-gutter")) {
        ev.preventDefault();
        return;
      }
      if (isNavRow && ev.target.closest(".ms-nav-acts")) {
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

      var secAttr = target.getAttribute("data-ms-drag-sec");
      if (secAttr != null) {
        var srcIdx = parseInt(secAttr, 10);
        var host = isNavRow
          ? document.getElementById("ms-nav-list")
          : document.getElementById("ms-paper-doc");
        var nodes = host
          ? Array.from(host.querySelectorAll(isNavRow ? ":scope > .ms-nav-row" : ":scope > section.ms-sec-block"))
          : [];
        var endIdx = computeSubtreeEnd(nodes, srcIdx);
        var srcNode = nodes[srcIdx] || target.closest(".ms-sec-block") || target;
        var lvl = parseInt(srcNode.getAttribute("data-ms-sec-level") || "1", 10);
        for (var d = srcIdx; d < endIdx && d < nodes.length; d++) {
          nodes[d].classList.add("is-dragging");
        }
        if (!isNavRow && srcNode && ev.dataTransfer && typeof ev.dataTransfer.setDragImage === "function") {
          ev.dataTransfer.setDragImage(srcNode, 20, 18);
        }
        dragState = {
          kind: "sec",
          index: srcIdx,
          endIndex: endIdx,
          level: lvl,
          srcEl: srcNode
        };
        ev.dataTransfer.effectAllowed = "move";
        ev.dataTransfer.setData("text/plain", "sec:" + secAttr);
      }
    });

    shell.addEventListener("dragover", function (ev) {
      if (!dragState) return;
      var canvas = document.getElementById("ms-paper-doc");
      var navList = document.getElementById("ms-nav-list");

      if (dragState.kind === "sec") {
        var inNav = !!(navList && navList.contains(ev.target));
        var inCanvas = !!(canvas && canvas.contains(ev.target));
        if (!inNav && !inCanvas) return;

        ev.preventDefault();
        ev.dataTransfer.dropEffect = "move";

        var container = inNav ? navList : canvas;
        var nodes = Array.from(
          container.querySelectorAll(inNav ? ":scope > .ms-nav-row" : ":scope > section.ms-sec-block")
        );
        if (!nodes.length) return;

        var chosenIdx = nodes.length;
        var refEl = inNav ? container.querySelector(":scope > .ms-nav-foot") : null;
        for (var i = 0; i < nodes.length; i++) {
          if (nodes[i].hidden) continue;
          var r = nodes[i].getBoundingClientRect();
          if (ev.clientY < r.top + r.height / 2) {
            chosenIdx = i;
            refEl = nodes[i];
            break;
          }
        }
        if (chosenIdx > dragState.index && chosenIdx < dragState.endIndex) {
          chosenIdx = dragState.endIndex;
          refEl = chosenIdx < nodes.length
            ? nodes[chosenIdx]
            : (inNav ? container.querySelector(":scope > .ms-nav-foot") : null);
        }
        dropPlan = { op: "drag_move_section", index: dragState.index, target_index: chosenIdx };
        placeIndicator(container, refEl, "Move " + headingLevelLabel(dragState.level) + " here");
        return;
      }

      if (!canvas || !canvas.contains(ev.target)) return;
      ev.preventDefault();
      ev.dataTransfer.dropEffect = dragState.kind === "pool" ? "copy" : "move";

      // Pool card or placed item (card / prose): resolve exact heading container and index.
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

      // Skip no-op drops onto the exact same position or inside own subtree.
      if (plan.op === "drag_move_section" && plan.target_index >= st.index && plan.target_index <= st.endIndex) {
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
