// Manuscript inline prose editor, on-demand card diff drawer, confirm/stash modals,
// and paper formatting form handler.
(function () {
  window.autocrankCreateManuscriptProse = function (ctx) {
    var shell = ctx.shell;
    var proseSaveTimers = Object.create(null);
    var pendingConfirm = null;

    var esc = window.autocrankDom.esc;

    function openProseEditor(proseId) {
      if (ctx.isReadOnly()) return;
      shell.querySelectorAll(".ms-prose-block.is-editing").forEach(function (blk) {
        var oid = blk.getAttribute("data-ms-prose-id");
        if (oid && oid !== proseId) closeProseEditor(oid, true);
      });
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return;
      blk.classList.add("is-editing");
      var row = blk.querySelector(".ms-prose-row");
      var wrap = blk.querySelector(".ms-prose-edit-wrap");
      var ta = blk.querySelector("textarea[data-ms-prose-ta]");
      if (row) row.hidden = true;
      if (wrap) wrap.hidden = false;
      if (ta) {
        ta.style.height = "auto";
        ta.style.height = Math.max(66, ta.scrollHeight + 4) + "px";
        ta.focus();
        ta.setSelectionRange(ta.value.length, ta.value.length);
      }
      ctx.redrawBrackets();
    }

    function saveProseBlock(proseId, closeAfter) {
      if (ctx.isReadOnly()) return Promise.resolve();
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return Promise.resolve();
      var ta = blk.querySelector("textarea[data-ms-prose-ta]");
      if (!ta) return Promise.resolve();
      var stEl = blk.querySelector('[data-ms-prose-status="' + CSS.escape(proseId) + '"]');
      if (stEl) stEl.textContent = "saving...";
      return ctx.postJson("/manuscript/" + encodeURIComponent(ctx.getSlug()) + "/prose/save", {
        prose_id: proseId,
        text: ta.value,
        expected_source_sha256: ctx.getSourceSha()
      }).then(function (res) {
        if (res.ok && res.body) {
          if (res.body.source_sha256) ctx.setSourceSha(res.body.source_sha256);
          if (res.body.history) ctx.syncHistory(res.body.history);
          window.AUTOCRANK_DIRTY = !!shell.querySelector('.is-editing:not([data-ms-prose-id="' + CSS.escape(proseId) + '"])');
          ctx.ackVersion();
          if (stEl) stEl.textContent = "saved";
          var ren = blk.querySelector(".ms-prose-rendered");
          if (ren && typeof res.body.rendered_html === "string") {
            ren.innerHTML = res.body.rendered_html;
            if (typeof renderAutocrankMath === "function") renderAutocrankMath(ren);
          }
          if (closeAfter) {
            blk.classList.remove("is-editing");
            var row = blk.querySelector(".ms-prose-row");
            var wrap = blk.querySelector(".ms-prose-edit-wrap");
            if (row) row.hidden = false;
            if (wrap) wrap.hidden = true;
            window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
            ctx.redrawBrackets();
          }
        } else {
          if (stEl) stEl.textContent = "save failed";
          ctx.showToast((res.body && res.body.error) || "Failed saving prose block", true);
        }
      }).catch(function (e) {
        if (stEl) stEl.textContent = "save error";
        ctx.showToast("Save error: " + (e.message || String(e)), true);
      });
    }

    function closeProseEditor(proseId, saveFirst) {
      if (proseSaveTimers[proseId]) { clearTimeout(proseSaveTimers[proseId]); delete proseSaveTimers[proseId]; }
      if (saveFirst) { saveProseBlock(proseId, true); return; }
      var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + CSS.escape(proseId) + '"]');
      if (!blk) return;
      blk.classList.remove("is-editing");
      var row = blk.querySelector(".ms-prose-row");
      var wrap = blk.querySelector(".ms-prose-edit-wrap");
      if (row) row.hidden = false;
      if (wrap) wrap.hidden = true;
      window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
      var editBtn = blk.querySelector('button[data-ms-open-prose]');
      if (editBtn) editBtn.focus();
      ctx.redrawBrackets();
    }

    function bindProseEditors() {
      shell.querySelectorAll("textarea[data-ms-prose-ta]").forEach(function (ta) {
        if (ta._msBound) return;
        ta._msBound = true;
        var pid = ta.getAttribute("data-ms-prose-ta");
        ta.addEventListener("input", function () {
          window.AUTOCRANK_DIRTY = true;
          ta.style.height = "auto";
          ta.style.height = Math.max(66, ta.scrollHeight + 4) + "px";
          var stEl = shell.querySelector('[data-ms-prose-status="' + CSS.escape(pid) + '"]');
          if (stEl) stEl.textContent = "unsaved...";
          if (proseSaveTimers[pid]) clearTimeout(proseSaveTimers[pid]);
          proseSaveTimers[pid] = setTimeout(function () { saveProseBlock(pid, false); }, 700);
          ctx.redrawBrackets();
        });
        ta.addEventListener("keydown", function (ev) {
          if (ev.key === "Escape" || ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter")) {
            ev.preventDefault();
            closeProseEditor(pid, true);
          }
        });
      });
    }

    function openConfirmModal(opts) {
      var dlg = document.getElementById("ms-confirm-dialog");
      if (!dlg || typeof dlg.showModal !== "function") return;
      var titleEl = document.getElementById("ms-confirm-title");
      var bodyEl = document.getElementById("ms-confirm-body");
      var stashBtn = document.getElementById("ms-confirm-stash");
      var delBtn = document.getElementById("ms-confirm-delete");
      if (titleEl) titleEl.textContent = opts.title || "Remove item?";
      if (bodyEl) bodyEl.textContent = opts.body || "";
      if (stashBtn) {
        stashBtn.hidden = !opts.allowStash;
        if (opts.stashLabel) stashBtn.textContent = opts.stashLabel;
      }
      if (delBtn) {
        delBtn.textContent = opts.deleteLabel || "Delete permanently";
        delBtn.className = opts.softDelete ? "btn primary" : "btn-danger";
      }
      pendingConfirm = opts;
      dlg.showModal();
    }

    function askDeleteProse(el) {
      var dp = (el.getAttribute("data-ms-ask-del-prose") || "").split("|");
      var hasText = el.getAttribute("data-ms-has-text") === "1";
      openConfirmModal({
        title: "Remove prose block?",
        body: hasText
          ? "Stash this prose snippet in Stash so you can restore it later, or delete it permanently from paper.tex."
          : "This prose block is empty. Delete it permanently?",
        allowStash: hasText,
        stashLabel: "Stash prose",
        deleteLabel: "Delete permanently",
        onStash: function () { ctx.sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: true, title: "Prose snippet" }); },
        onDelete: function () { ctx.sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: false }); }
      });
    }

    function askDeleteSection(el) {
      var secId = el.getAttribute("data-ms-ask-del-sec");
      var sTitle = el.getAttribute("data-ms-title") || "this section";
      var lvlNum = parseInt(el.getAttribute("data-ms-level") || "1", 10);
      var kindLbl = lvlNum === 1 ? "section" : (lvlNum === 2 ? "subsection" : "subsubsection");
      var chCt = parseInt(el.getAttribute("data-ms-child-ct") || "0", 10);
      var pCt = parseInt(el.getAttribute("data-ms-prose-ct") || "0", 10);
      var cCt = parseInt(el.getAttribute("data-ms-card-ct") || "0", 10);
      var msg = 'Remove ' + kindLbl + ' "' + sTitle + '"' + (chCt > 0 ? (" (and " + chCt + " nested heading" + (chCt === 1 ? "" : "s") + ")") : "") + "? ";
      if (cCt > 0) msg += cCt + " placed card(s) return to unplaced Ghosts (files under threads/ stay untouched). ";
      if (pCt > 0) msg += pCt + " prose block(s) can be stashed or deleted.";
      openConfirmModal({
        title: "Remove " + kindLbl + "?",
        body: msg,
        allowStash: pCt > 0,
        stashLabel: "Stash prose & remove",
        deleteLabel: pCt > 0 ? ("Delete " + kindLbl + " & prose") : ("Remove " + kindLbl),
        softDelete: pCt === 0,
        onStash: function () { ctx.sendStructure({ op: "delete_section", sec_id: secId, stash_prose: true }); },
        onDelete: function () { ctx.sendStructure({ op: "delete_section", sec_id: secId, stash_prose: false }); }
      });
    }

    function askDeleteCard(el) {
      var dc = (el.getAttribute("data-ms-ask-del-card") || "").split("|");
      var cTitle = el.getAttribute("data-ms-title") || "this card";
      var localEd = el.getAttribute("data-ms-local-edit") === "1";
      openConfirmModal({
        title: "Remove card from manuscript?",
        body: 'Return "' + cTitle + '" to unplaced Ghosts? The underlying card file under threads/ is untouched.'
          + (localEd ? " Local TeX wording override inside this block will be discarded (Undo restores it)." : ""),
        allowStash: false,
        deleteLabel: "Remove from paper",
        softDelete: !localEd,
        onDelete: function () { ctx.sendStructure({ op: "remove_card", container: dc[0], index: parseInt(dc[1], 10) }); }
      });
    }

    function askDeleteStash(el) {
      var stashId = el.getAttribute("data-ms-ask-delete-stash");
      openConfirmModal({
        title: "Delete stashed prose?",
        body: "Permanently remove this stashed prose snippet from stash.toml?",
        allowStash: false,
        deleteLabel: "Delete permanently",
        onDelete: function () { ctx.sendStructure({ op: "delete_stash", stash_id: stashId }); }
      });
    }

    function toggleCardDiff(slotId, cardRef) {
      var slotWrap = shell.querySelector('[data-ms-diff-slot="' + CSS.escape(slotId) + '"]');
      var slab = shell.querySelector('.ms-card-slab[data-ms-slot="' + CSS.escape(slotId) + '"]');
      if (!slotWrap) return;
      if (!slotWrap.hidden) {
        slotWrap.hidden = true;
        if (slab) slab.classList.remove("is-open");
        ctx.redrawBrackets();
        return;
      }
      var parts = (cardRef || "").split("/");
      if (parts.length !== 2) return;
      var url = "/manuscript/" + encodeURIComponent(ctx.getSlug())
        + "/diff/" + encodeURIComponent(parts[0])
        + "/" + encodeURIComponent(parts[1])
        + "?slot=" + encodeURIComponent(slotId);
      slotWrap.innerHTML = '<div class="ms-diff-loading small muted">Loading diff...</div>';
      slotWrap.hidden = false;
      if (slab) slab.classList.add("is-open");
      fetch(url, { headers: { "Accept": "text/html" } })
        .then(function (r) { return r.ok ? r.text() : Promise.reject(new Error("HTTP " + r.status)); })
        .then(function (html) {
          slotWrap.innerHTML = html;
          ctx.redrawBrackets();
        })
        .catch(function (e) {
          slotWrap.innerHTML = '<div class="ms-diff-loading small t-err">Could not load diff: ' + esc(e.message || String(e)) + "</div>";
        });
    }

    document.addEventListener("click", function (ev) {
      var t = ev.target;
      if (!t) return;
      var closeId = t.getAttribute && t.getAttribute("data-ms-close-dialog");
      if (closeId) {
        var d = document.getElementById(closeId);
        if (d && d.open) d.close();
        return;
      }
      if (t.id === "ms-confirm-cancel" || t.id === "ms-confirm-stash" || t.id === "ms-confirm-delete") {
        var cd = document.getElementById("ms-confirm-dialog");
        var pend = pendingConfirm;
        pendingConfirm = null;
        if (cd && cd.open) cd.close();
        var fn = t.id === "ms-confirm-stash" ? (pend && pend.onStash) : (t.id === "ms-confirm-delete" ? (pend && pend.onDelete) : null);
        if (typeof fn === "function") fn();
      }
    });

    var fmtForm = document.getElementById("ms-format-form");
    if (fmtForm) {
      fmtForm.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var fd = new URLSearchParams(new FormData(fmtForm));
        fetch(fmtForm.getAttribute("action"), {
          method: "POST",
          headers: {
            "Content-Type": "application/x-www-form-urlencoded",
            "Accept": "application/json",
            "X-Autocrank-Csrf": ctx.csrf()
          },
          body: fd.toString()
        }).then(function (r) { return r.json().then(function (b) { return { ok: r.ok && b && b.ok, body: b }; }); })
          .then(function (res) {
            var dlg = document.getElementById("ms-format-dialog");
            if (dlg && dlg.open) dlg.close();
            if (res.ok && res.body && res.body.partial) {
              ctx.applyPartial(res.body.partial, null, null);
              ctx.ackVersion();
              ctx.showToast("Paper formatting updated.", false);
            } else {
              ctx.showToast((res.body && res.body.error) || "Failed saving formatting", true);
            }
          }).catch(function (e) {
            ctx.showToast("Format save failed: " + (e.message || String(e)), true);
          });
      });
    }

    function syncFormatForm(fmt) {
      if (!fmt || !fmtForm) return;
      var dlg = document.getElementById("ms-format-dialog");
      if (dlg && dlg.open) return;
      ["preset", "font_size", "margins", "eq_numbering", "thm_numbering", "bib_style", "extra_preamble"].forEach(function (k) {
        if (fmt[k] == null) return;
        var field = fmtForm.querySelector('[name="' + k + '"]');
        if (field) field.value = String(fmt[k]);
      });
    }

    return {
      openProseEditor: openProseEditor,
      closeProseEditor: closeProseEditor,
      saveProseBlock: saveProseBlock,
      bindProseEditors: bindProseEditors,
      askDeleteProse: askDeleteProse,
      askDeleteSection: askDeleteSection,
      askDeleteCard: askDeleteCard,
      askDeleteStash: askDeleteStash,
      toggleCardDiff: toggleCardDiff,
      syncFormatForm: syncFormatForm
    };
  };
})();
