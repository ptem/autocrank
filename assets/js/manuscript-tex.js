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

    function jumpToSourceLine(lineNo, label) {
      if (!lineNo || lineNo < 1) return;
      ctx.setTexReadView();
      var codePane = document.getElementById("ms-code-pane");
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
      div.className = "ms-flash " + (isErr ? "is-err" : "is-ok");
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
        jBtn.addEventListener("click", function () {
          jumpToSourceLine(o.errorLine, "Compile error");
        });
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
        if (!el.clientWidth) return;
        var over = el.scrollWidth > el.clientWidth + 2;
        el.classList.toggle("is-overfull", over);
        if (over) {
          el.setAttribute("title", "Wider than configured page textwidth — may trigger Overfull \\hbox in PDF");
        } else {
          el.removeAttribute("title");
        }
      });
    }

    function watchLayoutForOverfull(shellEl) {
      var schedule = function () {
        requestAnimationFrame(function () { markOverfullDisplayMath(shellEl); });
      };
      window.addEventListener("load", schedule);
      window.addEventListener("resize", schedule);
      if (document.fonts && document.fonts.ready) {
        document.fonts.ready.then(schedule);
      }
      if (typeof ResizeObserver === "function") {
        var center = document.getElementById("ms-center");
        if (center && !center._msOverfullRO) {
          center._msOverfullRO = new ResizeObserver(schedule);
          center._msOverfullRO.observe(center);
        }
      }
      setTimeout(schedule, 60);
    }

    document.addEventListener("click", function (ev) {
      var id = ev.target && ev.target.id;
      if (id !== "ms-raw-card-cancel" && id !== "ms-raw-card-confirm") return;
      var dlg = document.getElementById("ms-raw-card-dialog");
      if (dlg && dlg.open) dlg.close();
      if (id === "ms-raw-card-confirm") saveRawSource(true);
    });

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
      clearSourceJump: clearSourceJump,
      jumpToSourceBlock: jumpToSourceBlock,
      jumpToSourceLine: jumpToSourceLine,
      renderFlash: renderFlash,
      scrollRawTextareaToLine: scrollRawTextareaToLine,
      consumeJumpLine: consumeJumpLine,
      saveRawSource: saveRawSource,
      markOverfullDisplayMath: markOverfullDisplayMath,
      watchLayoutForOverfull: watchLayoutForOverfull,
      runGerbyExport: runGerbyExport
    };
  };
})();
