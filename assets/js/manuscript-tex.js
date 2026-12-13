(function () {
  window.autocrankCreateManuscriptTex = function (ctx) {
    var lastJumpLine = null;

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

    function jumpToSourceBlock(blockKey, label) {
      ctx.setTexReadView();
      var codePane = document.getElementById("ms-code-pane");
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

    function scrollRawTextareaToLine(ta, lineNo) {
      if (!ta || !lineNo || lineNo < 1) return;
      var lines = (ta.value || "").split("\n");
      var pos = 0;
      for (var i = 0; i < Math.min(lineNo - 1, lines.length); i++) {
        pos += lines[i].length + 1;
      }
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
          : "Card files under threads/ and downstream Merkle hashes stay untouched. Modified block(s) will be marked as local paper wording so bulk card sync does not overwrite your wording, and you can diff or revert to the canonical card anytime.";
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
      var host = root || document.getElementById("ms-paper-doc");
      if (!host) return;
      host.querySelectorAll(".katex-display").forEach(function (el) {
        var over = el.scrollWidth > el.clientWidth + 2;
        el.classList.toggle("is-overfull", over);
        if (over) {
          el.setAttribute("title", "Wider than configured page textwidth — may trigger Overfull \\hbox in PDF");
        } else {
          el.removeAttribute("title");
        }
      });
    }

    document.addEventListener("click", function (ev) {
      var id = ev.target && ev.target.id;
      if (id !== "ms-raw-card-cancel" && id !== "ms-raw-card-confirm") return;
      var dlg = document.getElementById("ms-raw-card-dialog");
      if (dlg && dlg.open) dlg.close();
      if (id === "ms-raw-card-confirm") saveRawSource(true);
    });

    return {
      clearSourceJump: clearSourceJump,
      jumpToSourceBlock: jumpToSourceBlock,
      scrollRawTextareaToLine: scrollRawTextareaToLine,
      consumeJumpLine: consumeJumpLine,
      saveRawSource: saveRawSource,
      markOverfullDisplayMath: markOverfullDisplayMath
    };
  };
})();
