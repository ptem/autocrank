(function () {
  "use strict";

  var L = window.autocrankLib;
  if (!L) return;
  var esc = L.esc;
  var dom = window.autocrankDom || {};
  var triggerStack = [];

  function openDialogEl(dlg) {
    if (!dlg) return;
    if (document.activeElement && document.activeElement !== document.body) triggerStack.push(document.activeElement);
    if (typeof dlg.showModal === "function") { if (!dlg.open) dlg.showModal(); }
    else dlg.setAttribute("open", "");
  }

  function closeDialogEl(dlg) {
    if (!dlg) return;
    if (typeof dlg.close === "function" && dlg.open) dlg.close();
    else dlg.removeAttribute("open");
    while (triggerStack.length) {
      var prev = triggerStack.pop();
      if (prev && document.contains(prev)) { try { prev.focus(); } catch (_) {} return; }
    }
  }

  L.isAnyDialogOpen = function () { return !!document.querySelector("dialog[open]"); };
  L.closeAllDialogs = function () {
    document.querySelectorAll("dialog[open]").forEach(function (d) {
      if (d.id === "lib-full-modal") L.closeFullSourceModal();
      else closeDialogEl(d);
    });
  };

  /* ---------- Quick-View PDF Modal (#lib-full-modal, 960px centered) ---------- */
  L.openFullSourceModal = function (sid, page, exSlug) {
    var st = L.state;
    var src = L.findSource(sid);
    if (!src) return;
    if (!st.staticExport && !L.detailCache.has(sid)) L.ensureSourceDetail(sid);
    var ordered = L.orderedExcerpts(src);
    var pg = page || (ordered[0] && ordered[0].page_start) || 1;
    st.fullModal = { sourceId: sid, page: pg, slug: exSlug || null };
    L.renderFullSourceModal();
    openDialogEl(L.byId("lib-full-modal"));
  };

  L.closeFullSourceModal = function () {
    if (L.state) L.state.fullModal = null;
    closeDialogEl(L.byId("lib-full-modal"));
  };

  L.renderFullSourceModal = function () {
    var st = L.state;
    var dlg = L.byId("lib-full-modal");
    if (!dlg || !st || !st.fullModal) return;
    var fm = st.fullModal;
    var src = L.findSource(fm.sourceId);
    if (!src) { L.closeFullSourceModal(); return; }
    var det = L.detailCache.get(src.id);
    var maxPg = (det && det.pdf_page_count) || null;
    var curPg = Math.max(1, maxPg ? Math.min(maxPg, fm.page || 1) : (fm.page || 1));
    fm.page = curPg;
    var exs = L.orderedExcerpts(src);
    var canPng = !!(st.snap.pdf_png_available && !st.staticExport);
    var pdfHref = L.pdfUrl(src.id, curPg);

    dlg.innerHTML = '<div class="lib-qv-shell">'
      + '<div class="lib-qv-head">'
      + '<div class="lib-qv-title"><strong class="mono">' + esc(src._ref || src.id) + '</strong><span class="t" id="lib-fm-title" title="' + esc(L.texToPlain(src.title || src.citation)) + '">' + esc(src.title || src.citation) + "</span></div>"
      + '<div class="lib-qv-mid">'
      + '<button type="button" class="ctrl-xs" id="lib-qv-prev" data-modal-pg="' + (curPg - 1) + '"' + (curPg <= 1 ? " disabled" : "") + ' aria-label="Previous page">&lsaquo;</button>'
      + '<span class="mono muted">p. <input class="ctrl-xs lib-pg-inp" id="lib-qv-pg-inp" value="' + curPg + '" aria-label="Page number" />' + (maxPg ? (" / " + maxPg) : "") + "</span>"
      + '<button type="button" class="ctrl-xs" id="lib-qv-next" data-modal-pg="' + (curPg + 1) + '"' + (maxPg && curPg >= maxPg ? " disabled" : "") + ' aria-label="Next page">&rsaquo;</button>'
      + (exs.length ? '<select class="ctrl-xs lib-qv-jump" id="lib-qv-ex-jump" aria-label="Jump to excerpt"><option value="">Jump to excerpt (' + exs.length + ')</option>'
          + exs.map(function (e) {
              return '<option value="' + esc(e.slug) + '"' + (e.page_start === curPg ? " selected" : "") + ">" + esc(L.formatExcerptLoc(e) + " · " + L.texToPlain(e.title).slice(0, 26)) + "</option>";
            }).join("") + "</select>" : "")
      + "</div>"
      + '<span class="lib-hdr-div"></span>'
      + '<div class="lib-qv-right">'
      + (!st.readOnly && src.scan_flags.length ? '<button type="button" class="ctrl-xs warn-b" data-confirm-clear-flags="' + esc(src.id) + '">Clear scan note</button>' : "")
      + (canPng ? '<button type="button" class="ctrl-xs' + (st.darkPaper ? " active" : "") + '" id="lib-qv-dark-btn" aria-pressed="' + st.darkPaper + '" data-act="toggle-dark-paper-modal">' + (st.darkPaper ? "Paper: Dark" : "Paper: Light") + "</button>" : "")
      + (pdfHref ? '<a class="ctrl-xs ghost lib-link-ctrl" id="lib-qv-newtab" href="' + esc(pdfHref) + '" target="_blank" rel="noopener">New tab &#8599;</a>' : "")
      + (st.staticExport
          ? '<a class="ctrl-xs primary lib-link-ctrl" href="' + esc(L.sourceUrl(src.id, fm.slug, "reader")) + '">Open in Excerpts</a>'
          : '<button type="button" class="ctrl-xs primary" id="lib-qv-reader-btn" data-open-reader="' + esc(src.id) + '" data-pg="' + curPg + '"' + (fm.slug ? (' data-slug="' + esc(fm.slug) + '"') : "") + '>Open in Excerpts</button>')
      + '<button type="button" class="ctrl-xs ghost" data-act="close-full-modal" aria-label="Close" title="Close (Esc)">&times;</button>'
      + "</div></div>"
      + '<div class="lib-doc-canvas' + (st.darkPaper ? " is-dark-paper" : "") + '" id="lib-qv-canvas"></div>'
      + "</div>";

    var updateChrome = function (vis) {
      fm.page = vis;
      var inp = L.byId("lib-qv-pg-inp"); if (inp && document.activeElement !== inp) inp.value = String(vis);
      var prev = L.byId("lib-qv-prev"); if (prev) { prev.setAttribute("data-modal-pg", String(vis - 1)); prev.disabled = vis <= 1; }
      var next = L.byId("lib-qv-next"); if (next) { next.setAttribute("data-modal-pg", String(vis + 1)); next.disabled = !!(maxPg && vis >= maxPg); }
      var rb = L.byId("lib-qv-reader-btn"); if (rb) rb.setAttribute("data-pg", String(vis));
      var nt = L.byId("lib-qv-newtab"); if (nt) nt.setAttribute("href", L.pdfUrl(src.id, vis) || "#");
    };

    var canvas = L.byId("lib-qv-canvas");
    L.mountPdfPageStack(canvas, src, {
      page: curPg, idPrefix: "qv-pdf-p-", stageId: "lib-qv-single-stage",
      onVisiblePage: function (vis) { if (vis !== fm.page) updateChrome(vis); }
    });

    var scrollModalTo = function (pg) {
      var clamped = Math.max(1, maxPg ? Math.min(maxPg, pg) : pg);
      updateChrome(clamped);
      var tp = L.byId("qv-pdf-p-" + clamped);
      if (canvas && tp) {
        canvas.querySelectorAll(".is-target").forEach(function (el) { el.classList.remove("is-target"); });
        tp.classList.add("is-target");
        canvas._ignoreScrollUntil = Date.now() + 200;
        canvas.scrollTop = Math.max(0, tp.offsetTop - 14);
      } else {
        var single = L.byId("lib-qv-single-stage");
        if (single) L.swapPdfStage(single, src, clamped, { dpi: st.hires ? 300 : 150 });
      }
    };
    dlg._scrollModalTo = scrollModalTo;

    var pi = L.byId("lib-qv-pg-inp");
    if (pi) pi.onchange = function (ev) { scrollModalTo(parseInt(ev.target.value, 10) || 1); };
    var ej = L.byId("lib-qv-ex-jump");
    if (ej) ej.onchange = function (ev) {
      var ex = exs.find(function (e) { return e.slug === ev.target.value; });
      if (ex) {
        fm.slug = ex.slug;
        var rb = L.byId("lib-qv-reader-btn"); if (rb) rb.setAttribute("data-slug", ex.slug);
        if (ex.page_start) scrollModalTo(ex.page_start);
      }
    };
  };

  /* ---------- Generic Modal (#lib-modal) ---------- */
  L.openGenericModal = function (title, subHtml, bodyHtml, footHtml, onBind) {
    var dlg = L.byId("lib-modal");
    if (!dlg) return;
    dlg.innerHTML = '<div class="lib-add-dialog-head">'
      + '<div class="lib-dlg-title-row"><h2 id="lib-modal-title">' + esc(title) + "</h2>" + (subHtml || "") + "</div>"
      + '<button type="button" class="ctrl-xs ghost" id="lib-modal-close" aria-label="Close">&times;</button></div>'
      + '<div class="lib-add-dialog-body" id="lib-modal-body">' + bodyHtml + "</div>"
      + (footHtml ? '<div class="lib-modal-foot" id="lib-modal-foot">' + footHtml + "</div>" : "");
    L.renderMath(dlg);
    var cl = L.byId("lib-modal-close");
    if (cl) cl.onclick = function () { closeDialogEl(dlg); };
    if (typeof onBind === "function") onBind(dlg);
    openDialogEl(dlg);
  };
  L.closeGenericModal = function () { closeDialogEl(L.byId("lib-modal")); };

  /* ---------- Paper-Grouped Pre-Commit Review Modal ---------- */
  L.openPreCommitModal = function (driftedKeys) {
    var st = L.state;
    var staged = L.getActiveStagedList();
    if (!staged.length) { L.showToast("No queued excerpts to sign"); return; }
    var driftedSet = new Set(driftedKeys || []);
    var hasScan = staged.filter(function (x) { return x.src.scan_flags.length > 0; });
    var hasBroken = staged.filter(function (x) { return L.isReceiptBroken(x.ex.effective_status); });
    var hasTex = staged.filter(function (x) { return L.hasSubstantiveTexDiff(x.src.id, x.ex.slug); });
    var hasDoubt = staged.filter(function (x) { return !!x.ex.has_doubt; });
    var isRisky = function (x) {
      return !!(x.src.scan_flags.length || L.isReceiptBroken(x.ex.effective_status) || L.hasSubstantiveTexDiff(x.src.id, x.ex.slug) || x.ex.has_doubt);
    };
    var risky = staged.filter(isRisky);

    var byPaper = new Map();
    staged.forEach(function (it) {
      if (!byPaper.has(it.src.id)) byPaper.set(it.src.id, { src: it.src, list: [] });
      byPaper.get(it.src.id).list.push(it);
    });
    var unblocked = L.uniqueCitedCards(staged.map(function (x) { return x.ex; }));

    var ackChecks = [];
    if (hasScan.length) ackChecks.push({ id: "ackScan", label: "I inspected the scan note (" + L.plural(hasScan.length, "item", "items") + ")." });
    if (hasBroken.length) ackChecks.push({ id: "ackBroken", label: "I re-verified changed receipts (" + L.plural(hasBroken.length, "item", "items") + ")." });
    if (hasTex.length) ackChecks.push({ id: "ackTex", label: "I intentionally keep the excerpt text despite .tex diffs (" + L.plural(hasTex.length, "item", "items") + ")." });
    if (hasDoubt.length) ackChecks.push({ id: "ackDoubt", label: "I reviewed open [? ...] questions in notes (" + L.plural(hasDoubt.length, "item", "items") + ")." });

    var groupsHtml = "";
    byPaper.forEach(function (g) {
      groupsHtml += '<div class="lib-pc-grp"><div class="lib-pc-grp-head"><strong class="mono">' + esc(g.src._ref || g.src.id) + "</strong>"
        + "<span>(" + g.list.length + (L.isExternalOnly(g.src) ? " &middot; external source" : "") + ")</span>"
        + '<span class="lib-pc-grp-title">' + esc(g.src.title || g.src.citation) + "</span></div>"
        + g.list.map(function (it) {
            var k = L.exKey(it.src.id, it.ex.slug);
            var isD = driftedSet.has(k);
            return '<div class="lib-pc-row' + (isD ? " is-drifted" : "") + '">'
              + '<span class="mono muted lib-pc-loc">' + esc(L.formatExcerptLoc(it.ex)) + "</span>"
              + '<span class="lib-pc-title">' + esc(it.ex.title) + "</span>"
              + '<span class="mono subtle" style="text-align:right">' + esc((it.ex.body_hash || "").slice(0, 8)) + "</span>"
              + '<button type="button" class="lib-txt-link" data-drop-staged="' + esc(k) + '">Remove</button></div>';
          }).join("") + "</div>";
    });

    var body = '<div class="small muted">Signing marks these excerpts verified and writes cryptographic receipts to <code>.evidence/_excerpts/</code> atomically.</div>'
      + (driftedSet.size ? '<div class="lib-notice-bar err"><span><strong>Changed on disk:</strong> Remove changed item(s) before signing.</span></div>' : "")
      + '<div class="lib-pc-list">' + groupsHtml + "</div>"
      + (ackChecks.length ? '<div class="lib-pc-acks">' + ackChecks.map(function (c) {
          return '<label class="lib-check-row"><input type="checkbox" class="lib-chk" data-risk-ack="' + esc(c.id) + '" /><span>' + esc(c.label) + "</span></label>";
        }).join("") + "</div>" : "")
      + '<div id="lib-pc-err" class="alert error" hidden></div>';

    var subHtml = '<span class="small muted">' + (unblocked.length ? ("Updates " + L.plural(unblocked.length, "citing card", "citing cards")) : "Ready to save") + "</span>";
    var foot = '<div class="lib-btn-row">'
      + (risky.length ? '<button type="button" class="ctrl-xs" id="lib-pc-drop-risky">Remove flagged (' + risky.length + ")</button>" : '<span class="small muted">Cmd/Ctrl+Enter confirms</span>')
      + '</div><div class="lib-btn-row"><button type="button" class="ctrl-sm ghost" id="lib-pc-cancel">Cancel</button>'
      + '<button type="button" class="ctrl-sm primary" id="lib-pc-commit"' + ((ackChecks.length || driftedSet.size) ? " disabled" : "") + '>Sign ' + L.plural(staged.length, "receipt", "receipts") + "</button></div>";

    L.openGenericModal("Review & sign (" + staged.length + ")", subHtml, body, foot, function (dlg) {
      var commitBtn = L.byId("lib-pc-commit");
      var syncBtn = function () {
        if (!commitBtn) return;
        var allAck = Array.prototype.every.call(dlg.querySelectorAll("[data-risk-ack]"), function (c) { return c.checked; });
        commitBtn.disabled = !allAck || driftedSet.size > 0;
      };
      dlg.querySelectorAll("[data-risk-ack]").forEach(function (c) { c.onchange = syncBtn; });
      dlg.querySelectorAll("[data-drop-staged]").forEach(function (b) {
        b.onclick = function () {
          var k = b.getAttribute("data-drop-staged");
          st.stagedMap.delete(k);
          driftedSet.delete(k);
          if (L.getActiveStagedList().length === 0) { L.closeGenericModal(); L.renderAll({ preserveScroll: true, skipUrl: true }); }
          else L.openPreCommitModal(Array.from(driftedSet));
        };
      });
      var dropRisky = L.byId("lib-pc-drop-risky");
      if (dropRisky) dropRisky.onclick = function () {
        risky.forEach(function (x) { st.stagedMap.delete(L.exKey(x.src.id, x.ex.slug)); });
        if (L.getActiveStagedList().length === 0) { L.closeGenericModal(); L.renderAll({ preserveScroll: true, skipUrl: true }); }
        else L.openPreCommitModal([]);
      };
      var cancelBtn = L.byId("lib-pc-cancel");
      if (cancelBtn) cancelBtn.onclick = function () { L.closeGenericModal(); };
      if (commitBtn) commitBtn.onclick = function () { L.executeBatchVerifyCommit(commitBtn); };
    });
  };

  L.executeBatchVerifyCommit = function (btn) {
    var st = L.state;
    var staged = L.getActiveStagedList();
    if (!staged.length) return;
    var errBox = L.byId("lib-pc-err");
    if (errBox) { errBox.hidden = true; errBox.textContent = ""; }
    if (btn) { btn.disabled = true; btn.textContent = "Signing…"; }
    var payload = {
      items: staged.map(function (it) {
        var entry = st.stagedMap.get(L.exKey(it.src.id, it.ex.slug));
        return {
          source: it.src.id, excerpt: it.ex.slug,
          expected_body_hash: entry ? entry.body_hash : it.ex.body_hash,
          expected_raw_sha256: entry ? entry.raw_sha256 : it.ex.raw_sha256,
          action: "verify"
        };
      })
    };
    dom.postJson("/api/library/verify/commit", payload).then(function (res) {
      if (res.ok && res.body && res.body.ok) {
        staged.forEach(function (it) {
          var k = L.exKey(it.src.id, it.ex.slug);
          st.stagedMap.delete(k);
          st.extAttestedMap.delete(k);
        });
        L.closeGenericModal();
        var n = (res.body.verified && res.body.verified.length) || staged.length;
        L.showToast("Signed " + L.plural(n, "receipt", "receipts"));
        L.fetchSnapshotState({ force: true });
      } else if (res.status === 409 && res.body && Array.isArray(res.body.drifted)) {
        L.openPreCommitModal(res.body.drifted);
        L.fetchSnapshotState({ force: true });
      } else {
        if (errBox) { errBox.hidden = false; errBox.textContent = (res.body && res.body.error) || "Verification commit failed."; }
        if (btn) { btn.disabled = false; btn.textContent = "Retry sign"; }
      }
    }).catch(function () {
      if (errBox) { errBox.hidden = false; errBox.textContent = "Network error during verification commit."; }
      if (btn) { btn.disabled = false; btn.textContent = "Retry sign"; }
    });
  };

  /* ---------- Clear Scan Note Confirmation (1-click, matching backend) ---------- */
  L.openClearScanFlagsModal = function (sid) {
    var src = L.findSource(sid);
    if (!src || !src.scan_flags.length) return;
    var body = '<div class="lib-notice-bar"><span><strong>Scan note:</strong> ' + esc(src.scan_flags.map(function (f) { return f.label + (f.detail ? (" (" + f.detail + ")") : ""); }).join("; ")) + "</span></div>"
      + '<div class="small muted">Confirm you visually inspected the rendered pages and want to clear this scan note on <code>' + esc(src.id) + "</code>.</div>"
      + '<div id="lib-cf-err" class="alert error" hidden></div>';
    var foot = '<span></span><div class="lib-btn-row"><button type="button" class="ctrl-sm ghost" id="lib-cf-cancel">Cancel</button>'
      + '<button type="button" class="ctrl-sm primary" id="lib-cf-confirm">Clear scan note</button></div>';
    L.openGenericModal("Clear scan note", '<code class="mono small muted">' + esc(src._ref || src.id) + "</code>", body, foot, function () {
      var cBtn = L.byId("lib-cf-cancel"); if (cBtn) cBtn.onclick = L.closeGenericModal;
      var okBtn = L.byId("lib-cf-confirm");
      if (okBtn) okBtn.onclick = function () {
        okBtn.disabled = true;
        dom.postJson("/library/" + encodeURIComponent(sid) + "/clear-flags", {}).then(function (res) {
          if (res.ok && res.body && res.body.ok) {
            L.closeGenericModal();
            L.showToast("Cleared scan note on " + (src._ref || src.id));
            L.fetchSnapshotState({ force: true });
          } else {
            var eb = L.byId("lib-cf-err"); if (eb) { eb.hidden = false; eb.textContent = (res.body && res.body.error) || "Failed to clear scan note."; }
            okBtn.disabled = false;
          }
        }).catch(function () {
          var eb = L.byId("lib-cf-err"); if (eb) { eb.hidden = false; eb.textContent = "Network error while clearing scan note."; }
          okBtn.disabled = false;
        });
      };
    });
  };

  /* ---------- Add Excerpt Modal ---------- */
  L.openAddExcerptModal = function (sid, defaultPage) {
    var st = L.state;
    var src = L.findSource(sid);
    if (!src) return;
    var det = L.detailCache.get(sid);
    var envs = (det && det.tex_envs) || [];
    var pgVal = defaultPage ? String(defaultPage) : "";
    var body = '<form id="lib-new-ex-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="lib-dlg-grid-2">'
      + '<label>Title<input type="text" name="title" id="lib-nex-title" placeholder="e.g. L2 flattening lemma" required /></label>'
      + '<label>Locator / pages<input type="text" name="locator" id="lib-nex-loc" placeholder="e.g. Theorem 3.4, p. 10" value="' + esc(pgVal ? ("p. " + pgVal) : "") + '" /></label>'
      + "</div>"
      + (envs.length ? '<label>Fill from unpacked arXiv .tex (optional)<select id="lib-nex-tex"><option value="">Manual entry…</option>'
          + envs.slice(0, 60).map(function (e) {
              return '<option value="' + esc(String(e.index)) + '">' + esc(e.env_name + " #" + e.index + (e.label ? (" (" + e.label + ")") : "") + ": " + e.preview.slice(0, 52)) + "</option>";
            }).join("") + "</select></label>" : "")
      + '<label>Verbatim statement<textarea name="body" id="lib-nex-body" rows="5" class="code-ed" placeholder="Exact theorem statement (supports $...$ / $$...$$)" required></textarea></label>'
      + '<label>Note (optional, unhashed)<textarea name="note" id="lib-nex-note" rows="2" placeholder="Reading note or [? open question]…"></textarea></label>'
      + '<div id="lib-nex-err" class="alert error" hidden></div></form>';
    var foot = '<span class="small muted">Saved as Draft</span><div class="lib-btn-row">'
      + '<button type="button" class="ctrl-sm ghost" id="lib-nex-cancel">Cancel</button>'
      + '<button type="submit" form="lib-new-ex-form" class="ctrl-sm primary" id="lib-nex-submit">Save excerpt</button></div>';

    L.openGenericModal("New excerpt", '<code class="mono small muted">' + esc(src._ref || src.id) + "</code>", body, foot, function () {
      var cBtn = L.byId("lib-nex-cancel"); if (cBtn) cBtn.onclick = L.closeGenericModal;
      var texSel = L.byId("lib-nex-tex");
      if (texSel) texSel.onchange = function () {
        var idx = parseInt(texSel.value, 10);
        if (isNaN(idx)) return;
        var picked = envs.find(function (e) { return e.index === idx; });
        if (!picked) return;
        var tIn = L.byId("lib-nex-title"), lIn = L.byId("lib-nex-loc"), bIn = L.byId("lib-nex-body");
        if (tIn && !tIn.value.trim()) tIn.value = picked.label || (picked.env_name + " #" + picked.index);
        if (lIn && !lIn.value.trim()) lIn.value = picked.label || (picked.env_name + " #" + picked.index);
        if (bIn) bIn.value = picked.body || picked.preview || "";
      };
      var form = L.byId("lib-new-ex-form");
      if (form) form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = L.byId("lib-nex-submit"); if (sub) sub.disabled = true;
        var fd = new FormData(form);
        var params = { csrf: dom.csrf ? dom.csrf() : (window.AUTOCRANK_CSRF || ""), t: st.activeThread || "" };
        fd.forEach(function (v, k) { params[k] = String(v); });
        if (pgVal) params.page_start = pgVal;
        dom.postForm("/library/" + encodeURIComponent(sid) + "/excerpts/new", params, { headers: { "Accept": "application/json" } }).then(function (res) {
          var body = res.data || {};
          if (res.ok && body.ok !== false) {
            L.closeGenericModal();
            if (body.excerpt) st.activeExSlug = body.excerpt;
            L.showToast("Added excerpt");
            L.fetchSnapshotState({ force: true });
          } else {
            var eb = L.byId("lib-nex-err"); if (eb) { eb.hidden = false; eb.textContent = body.error || res.error || "Failed to add excerpt."; }
            if (sub) sub.disabled = false;
          }
        }).catch(function () {
          var eb = L.byId("lib-nex-err"); if (eb) { eb.hidden = false; eb.textContent = "Network error while adding excerpt."; }
          if (sub) sub.disabled = false;
        });
      };
    });
  };

  /* ---------- Audit as Claim Modal ---------- */
  L.openAuditAsClaimModal = function (exKey) {
    var st = L.state;
    var found = L.findExcerptByKey(exKey);
    if (!found) return;
    var src = found.src, ex = found.ex;
    var threads = st.snap.threads || [];
    var body = '<form id="lib-audit-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="small muted">Escalate <code>' + esc(exKey) + "</code> into an audited claim card for independent proof verification.</div>"
      + '<label>Target thread<select name="thread">'
      + threads.map(function (t) { return '<option value="' + esc(t.slug) + '"' + (t.slug === st.activeThread ? " selected" : "") + ">" + esc(t.slug + " (" + t.title + ")") + "</option>"; }).join("")
      + "</select></label>"
      + '<label class="lib-check-row"><input type="checkbox" class="lib-chk" name="rewire" value="1" /><span>Rewire citing cards from this excerpt to the new claim</span></label>'
      + '<div id="lib-aud-err" class="alert error" hidden></div></form>';
    var foot = '<span></span><div class="lib-btn-row"><button type="button" class="ctrl-sm ghost" id="lib-aud-cancel">Cancel</button>'
      + '<button type="submit" form="lib-audit-form" class="ctrl-sm primary" id="lib-aud-submit">Create audit claim</button></div>';

    L.openGenericModal("Audit excerpt as claim", '<code class="mono small muted">' + esc(exKey) + "</code>", body, foot, function () {
      var cBtn = L.byId("lib-aud-cancel"); if (cBtn) cBtn.onclick = L.closeGenericModal;
      var form = L.byId("lib-audit-form");
      if (form) form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = L.byId("lib-aud-submit"); if (sub) sub.disabled = true;
        var fd = new FormData(form);
        var params = { csrf: dom.csrf ? dom.csrf() : (window.AUTOCRANK_CSRF || ""), t: st.activeThread || "" };
        fd.forEach(function (v, k) { params[k] = String(v); });
        dom.postForm("/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/audit", params, { headers: { "Accept": "application/json" } }).then(function (res) {
          var body = res.data || {};
          if (res.ok && body.ok !== false) {
            L.closeGenericModal();
            L.showToast(body.message || ("Created audit claim " + (body.card || "")));
            L.fetchSnapshotState({ force: true });
          } else {
            var eb = L.byId("lib-aud-err"); if (eb) { eb.hidden = false; eb.textContent = body.error || res.error || "Failed to create audit claim."; }
            if (sub) sub.disabled = false;
          }
        }).catch(function () {
          var eb = L.byId("lib-aud-err"); if (eb) { eb.hidden = false; eb.textContent = "Network error while creating audit claim."; }
          if (sub) sub.disabled = false;
        });
      };
    });
  };

  /* ---------- Keyboard Shortcuts Modal ---------- */
  L.openShortcutsModal = function () {
    var rows = [
      ["1 / 2 / 3", "Switch between Sources, Excerpts, and Verify"],
      ["/", "Focus library search (↑/↓ move, Enter opens)"],
      ["[", "Collapse or expand left rail in Excerpts / Verify"],
      ["p", "Focus Jump to source in Excerpts rail"],
      ["j / k", "Move down / up in Sources or Verify"],
      ["Space", "Stage active excerpt in Verify"],
      ["← / →", "Step witness page in Verify (or Quick-View PDF)"],
      ["u", "Set excerpt page to currently viewed page in Verify"],
      ["Cmd/Ctrl+Enter", "Save active editor or open Review & sign"],
      ["Esc", "Close dialog, popover, editor, or preview"]
    ];
    var body = '<table class="lib-kbd-table"><tbody>' + rows.map(function (r) {
      return '<tr><td class="mono" style="width:140px;font-weight:600">' + esc(r[0]) + "</td><td>" + esc(r[1]) + "</td></tr>";
    }).join("") + "</tbody></table>";
    L.openGenericModal("Library keyboard shortcuts", "", body, "");
  };

  /* ---------- Bind Existing SSR Dialogs (#lib-add, #lib-edit, #lib-suspect, #lib-erratum) ---------- */
  L.openAddSourceDialog = function (tab) {
    var dlg = L.byId("lib-add-dialog");
    if (!dlg) return;
    if (tab) {
      dlg.querySelectorAll("[data-lib-add-tab]").forEach(function (b) {
        var on = b.getAttribute("data-lib-add-tab") === tab;
        b.classList.toggle("active", on); b.setAttribute("aria-selected", on ? "true" : "false");
      });
      dlg.querySelectorAll("[data-lib-add-panel]").forEach(function (p) {
        p.hidden = p.getAttribute("data-lib-add-panel") !== tab;
      });
    }
    openDialogEl(dlg);
    var inp = L.byId("lib-add-quick-input");
    if (inp && (!tab || tab === "quick")) inp.focus();
  };

  L.openEditSourceModal = function (sid) {
    var src = L.findSource(sid);
    var dlg = L.byId("lib-edit-dialog");
    if (!src || !dlg) return;
    var form = L.byId("lib-edit-form");
    if (form) form.setAttribute("action", "/library/" + encodeURIComponent(sid) + "/edit");
    if (L.byId("lib-edit-src-id")) L.byId("lib-edit-src-id").textContent = src.id;
    if (L.byId("lib-edit-citation")) L.byId("lib-edit-citation").value = src.citation || "";
    if (L.byId("lib-edit-kind")) L.byId("lib-edit-kind").value = src.kind || "paper";
    if (L.byId("lib-edit-doi")) L.byId("lib-edit-doi").value = src.doi || "";
    if (L.byId("lib-edit-url")) L.byId("lib-edit-url").value = src.url || "";
    if (L.byId("lib-edit-identifier")) L.byId("lib-edit-identifier").value = src.identifier || "";
    if (L.byId("lib-edit-note")) L.byId("lib-edit-note").value = src.ref_note || "";
    openDialogEl(dlg);
  };

  L.openSuspectModal = function (exKey) {
    var found = L.findExcerptByKey(exKey);
    var dlg = L.byId("lib-suspect-dialog");
    if (!found || !dlg) return;
    var src = found.src, ex = found.ex;
    L.byId("lib-suspect-form").setAttribute("action", "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/suspect");
    L.byId("lib-suspect-ex-ref").textContent = exKey;
    L.byId("lib-suspect-val").value = ex.suspect ? "0" : "1";
    L.byId("lib-suspect-dialog-title").textContent = ex.suspect ? "Resolve suspect flag" : "Flag excerpt as suspect";
    L.byId("lib-suspect-submit").textContent = ex.suspect ? "Clear suspect flag" : "Flag as suspect";
    L.byId("lib-suspect-reason").value = "";
    openDialogEl(dlg);
  };

  L.openErratumModal = function (exKey) {
    var found = L.findExcerptByKey(exKey);
    var dlg = L.byId("lib-erratum-dialog");
    if (!found || !dlg) return;
    var src = found.src, ex = found.ex;
    L.byId("lib-erratum-form").setAttribute("action", "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/erratum");
    L.byId("lib-erratum-ex-ref").textContent = exKey;
    L.byId("lib-erratum-action").value = "set";
    L.byId("lib-erratum-note").value = ex.erratum || "";
    L.byId("lib-erratum-sup").value = ex.superseded_by || "";
    var clr = L.byId("lib-erratum-clear");
    if (clr) clr.hidden = !ex.erratum;
    openDialogEl(dlg);
  };

  L.bindStaticDialogs = function () {
    ["lib-add-dialog", "lib-edit-dialog", "lib-suspect-dialog", "lib-erratum-dialog", "lib-full-modal", "lib-modal"].forEach(function (id) {
      var d = L.byId(id);
      if (!d) return;
      d.addEventListener("click", function (ev) {
        if (ev.target === d) {
          if (id === "lib-full-modal") L.closeFullSourceModal();
          else closeDialogEl(d);
        }
      });
    });

    var bindClose = function (btnId, dlgId) {
      var b = L.byId(btnId), d = L.byId(dlgId);
      if (b && d) b.onclick = function () { closeDialogEl(d); };
    };
    bindClose("lib-add-close", "lib-add-dialog");
    bindClose("lib-edit-close", "lib-edit-dialog");
    bindClose("lib-edit-cancel", "lib-edit-dialog");
    bindClose("lib-suspect-close", "lib-suspect-dialog");
    bindClose("lib-suspect-cancel", "lib-suspect-dialog");
    bindClose("lib-erratum-close", "lib-erratum-dialog");
    bindClose("lib-erratum-cancel", "lib-erratum-dialog");

    var addDlg = L.byId("lib-add-dialog");
    if (addDlg) {
      addDlg.querySelectorAll("[data-lib-add-tab]").forEach(function (btn) {
        btn.onclick = function () { L.openAddSourceDialog(btn.getAttribute("data-lib-add-tab")); };
      });
    }

    var errClr = L.byId("lib-erratum-clear");
    if (errClr) errClr.onclick = function () {
      var f = L.byId("lib-erratum-form");
      if (!f) return;
      L.byId("lib-erratum-action").value = "clear";
      L.byId("lib-erratum-note").removeAttribute("required");
      f.requestSubmit();
    };

    var bindAjaxForm = function (form, dlgId, okMsg) {
      if (!form) return;
      form.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var sub = form.querySelector('button[type="submit"]');
        if (sub) sub.disabled = true;
        var fd = new FormData(form);
        var params = { csrf: dom.csrf ? dom.csrf() : (window.AUTOCRANK_CSRF || ""), t: (L.state && L.state.activeThread) || "" };
        fd.forEach(function (v, k) { params[k] = String(v); });
        dom.postForm(form.getAttribute("action"), params, { headers: { "Accept": "application/json" } }).then(function (res) {
          if (sub) sub.disabled = false;
          var body = res.data || {};
          if (res.ok && body.ok !== false) {
            closeDialogEl(L.byId(dlgId));
            L.showToast(body.message || okMsg);
            L.fetchSnapshotState({ force: true });
          } else {
            L.showToast(body.error || res.error || "Request failed");
          }
        }).catch(function () { if (sub) sub.disabled = false; L.showToast("Network error"); });
      });
    };

    if (addDlg) addDlg.querySelectorAll("form").forEach(function (f) { bindAjaxForm(f, "lib-add-dialog", "Added source"); });
    bindAjaxForm(L.byId("lib-edit-form"), "lib-edit-dialog", "Saved metadata");
    bindAjaxForm(L.byId("lib-suspect-form"), "lib-suspect-dialog", "Updated suspect flag");
    bindAjaxForm(L.byId("lib-erratum-form"), "lib-erratum-dialog", "Updated erratum");
  };

  /* ---------- Popovers & Excerpt Mutations ---------- */
  var remoteSearchTimer = null;

  L.renderIssuesPopover = function () {
    var st = L.state;
    var btn = L.byId("lib-issues-btn");
    var pop = L.byId("lib-issues-popover");
    if (!btn || !pop) return;
    var issues = L.computeSourceIssues();
    if (!issues.length) {
      st.issuesOpen = false;
      btn.hidden = true;
      pop.hidden = true;
      return;
    }
    btn.hidden = false;
    btn.classList.toggle("active", !!st.issuesOpen);
    btn.setAttribute("aria-expanded", st.issuesOpen ? "true" : "false");
    var hasErr = issues.some(function (i) { return i.sev === "err"; });
    btn.innerHTML = '<span class="lib-dot ' + (hasErr ? "err" : "warn") + '"></span>File issues ' + issues.length;

    if (!st.issuesOpen) { pop.hidden = true; pop.innerHTML = ""; return; }
    pop.hidden = false;

    var grouped = [], seen = {};
    issues.forEach(function (it) {
      if (!seen[it.sid]) { seen[it.sid] = { sid: it.sid, ref: it.ref, sev: it.sev, list: [] }; grouped.push(seen[it.sid]); }
      seen[it.sid].list.push(it);
    });
    var pend = L.totalPending();
    pop.innerHTML = '<div class="lib-pop-sec"><span>File &amp; note issues (' + issues.length + ")</span></div>"
      + '<div class="lib-pop-scroll">'
      + grouped.map(function (g) {
          return g.list.map(function (it, idx) {
            return '<button type="button" class="lib-pop-row" data-issue-act="' + esc(it.kind) + '" data-sid="' + esc(it.sid) + '" data-slug="' + esc(it.slug || "") + '" data-pg="' + (it.page || 1) + '">'
              + '<span class="lib-pop-body">'
              + (idx === 0 ? '<span class="lib-pop-top"><span class="lib-dot ' + (g.sev === "err" ? "err" : "warn") + '"></span><strong class="mono">' + esc(g.ref) + "</strong></span>" : "")
              + '<span class="lib-pop-snip">' + esc(it.text) + "</span></span>"
              + '<span class="lib-txt-link live">' + esc(it.action) + "</span></button>";
          }).join("");
        }).join("") + "</div>"
      + '<div class="lib-pop-foot">'
      + (pend ? '<span>' + L.plural(pend, "excerpt", "excerpts") + ' waiting for sign-off</span><button type="button" class="lib-txt-link live" data-lib-tab="verify">Open Verify &rarr;</button>'
          : '<span>All excerpts verified</span><button type="button" class="lib-txt-link" data-act="close-issues">Close</button>')
      + "</div>";
  };

  L.renderSearchPopover = function () {
    var st = L.state;
    var pop = L.byId("lib-search-popover");
    var clr = L.byId("lib-search-clear");
    var tail = L.byId("lib-search-tail");
    if (clr) clr.hidden = !st.searchQuery;
    if (tail) tail.hidden = !!st.searchQuery;
    if (!pop) return;
    var q = st.searchQuery.trim();
    if (!st.searchOpen || !q) { pop.hidden = true; pop.innerHTML = ""; return; }
    pop.hidden = false;

    var nq = L.normalizeSearch(q);
    var srcHits = st.snap.sources.filter(function (s) { return L.matchesTokens(s._searchNorm || "", nq); });
    var exHits = [];
    st.snap.sources.forEach(function (s) {
      s.excerpts.forEach(function (e) {
        if (L.matchesTokens(e._searchNorm || "", nq)) exHits.push({ s: s, e: e });
      });
    });
    var docHits = (st.remoteSearch.query === q ? st.remoteSearch.hits : []).filter(function (h) {
      return h.tier === "tex" || h.tier === "transcript" || h.tier === "pdf";
    });
    var totalRows = Math.min(4, srcHits.length) + Math.min(4, exHits.length) + Math.min(4, docHits.length);
    if (st.searchActiveIdx >= totalRows) st.searchActiveIdx = 0;

    var idx = 0;
    var capLbl = function (shown, total) { return total > shown ? (shown + " of " + total) : String(total); };
    var html = "";
    if (!totalRows) {
      html = '<div class="lib-pop-empty">' + (st.remoteSearch.loading ? "Searching source text…" : "No matching sources, excerpts, or text.") + "</div>";
    }
    if (srcHits.length) {
      html += '<div class="lib-pop-sec"><span>Sources (' + capLbl(Math.min(4, srcHits.length), srcHits.length) + ")</span></div>"
        + srcHits.slice(0, 4).map(function (s) {
            var hi = (idx++) === st.searchActiveIdx;
            return '<button type="button" class="lib-pop-row lib-sp-row' + (hi ? " is-hi" : "") + '" data-open-reader="' + esc(s.id) + '">'
              + '<span class="lib-pop-body"><span class="lib-pop-top"><strong class="mono">' + esc(s._ref || s.id) + '</strong><span class="truncate">' + esc(s.title || s.citation) + "</span></span>"
              + '<span class="lib-pop-snip">' + esc(s.authors || "") + (s.year ? (" · " + esc(s.year)) : "") + "</span></span>"
              + '<span class="lib-txt-link live">Open &rarr;</span></button>';
          }).join("");
    }
    if (exHits.length) {
      html += '<div class="lib-pop-sec"><span>Excerpts &amp; notes (' + capLbl(Math.min(4, exHits.length), exHits.length) + ")</span></div>"
        + exHits.slice(0, 4).map(function (h) {
            var hi = (idx++) === st.searchActiveIdx;
            return '<button type="button" class="lib-pop-row lib-sp-row' + (hi ? " is-hi" : "") + '" data-open-reader="' + esc(h.s.id) + '" data-slug="' + esc(h.e.slug) + '">'
              + '<span class="lib-pop-body"><span class="lib-pop-top"><strong class="mono">' + esc(h.s._ref || h.s.id) + '</strong><span class="mono muted">' + esc(L.formatExcerptLoc(h.e)) + '</span><span class="truncate">' + esc(h.e.title) + "</span></span>"
              + '<span class="lib-pop-snip">' + esc(L.texToPlain(h.e.notes_text || h.e.verbatim_text || "").slice(0, 104)) + "</span></span>"
              + '<span class="lib-txt-link live">Open &rarr;</span></button>';
          }).join("");
    }
    if (docHits.length) {
      html += '<div class="lib-pop-sec"><span>In source text (' + capLbl(Math.min(4, docHits.length), docHits.length) + ")</span></div>"
        + docHits.slice(0, 4).map(function (h) {
            var hi = (idx++) === st.searchActiveIdx;
            var s = L.findSource(h.source_id);
            var ref = s ? (s._ref || s.id) : h.source_id;
            return '<button type="button" class="lib-pop-row lib-sp-row' + (hi ? " is-hi" : "") + '" data-open-reader="' + esc(h.source_id) + '" data-pg="' + (h.page || 1) + '">'
              + '<span class="lib-pop-body"><span class="lib-pop-top"><strong class="mono">' + esc(ref) + '</strong><span class="mono muted">' + esc(h.locator || (h.page ? ("p. " + h.page) : h.tier)) + "</span></span>"
              + '<span class="lib-pop-snip">' + esc((h.snippet || "").slice(0, 108)) + "</span></span>"
              + '<span class="lib-txt-link live">Open &rarr;</span></button>';
          }).join("");
    }
    html += '<div class="lib-pop-foot"><span>&uarr;/&darr; move &middot; Enter opens &middot; Esc closes</span>'
      + (totalRows ? '<button type="button" class="lib-txt-link live" data-act="commit-src-filter">Show in Sources &rarr;</button>'
          : '<button type="button" class="lib-txt-link" data-act="clear-search">Clear</button>') + "</div>";
    pop.innerHTML = html;
  };

  L.triggerRemoteSearch = function (q) {
    var st = L.state;
    if (!st || st.staticExport) return;
    if (remoteSearchTimer) clearTimeout(remoteSearchTimer);
    st.remoteSearch.loading = true;
    remoteSearchTimer = setTimeout(function () {
      remoteSearchTimer = null;
      fetch("/api/library/search?q=" + encodeURIComponent(q) + "&limit=24", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          st.remoteSearch.loading = false;
          if (st.searchQuery.trim() !== q) return;
          st.remoteSearch.query = q;
          st.remoteSearch.error = "";
          st.remoteSearch.hits = (data && Array.isArray(data.hits)) ? data.hits : [];
          L.renderSearchPopover();
        })
        .catch(function () {
          st.remoteSearch.loading = false;
          if (st.searchQuery.trim() !== q) return;
          st.remoteSearch.error = "Search unavailable";
          st.remoteSearch.hits = [];
          L.renderSearchPopover();
        });
    }, 150);
  };

  L.saveHashEditor = function (form, alsoStage) {
    var st = L.state;
    var k = form.getAttribute("data-he-exkey");
    var found = L.findExcerptByKey(k);
    if (!found) return;
    var src = found.src, ex = found.ex;
    var loc = (L.byId("lib-he-loc") || {}).value;
    var pages = (L.byId("lib-he-pages") || {}).value;
    var stmt = (L.byId("lib-he-stmt") || {}).value || "";
    var notes = (L.byId("lib-he-notes") || {}).value;
    var convs = (st.activeDraft && st.activeDraft.exKey === k && st.activeDraft.convs) ? st.activeDraft.convs : ex.conventions;
    var payload = {
      expected_sha256: ex.raw_sha256,
      locator: loc != null ? loc : ex.locator,
      pages: pages != null ? pages : ex.pages,
      verbatim: stmt,
      notes: notes != null ? notes : ex.notes_text,
      conventions: convs,
      verify: false
    };
    dom.postJson(form.getAttribute("action"), payload).then(function (res) {
      if (res.ok && res.body && res.body.ok) {
        window.AUTOCRANK_DIRTY = false;
        st.editingFullKey = null; st.activeDraft = null;
        if (alsoStage && L.canStageExcerpt(src, ex).ok) {
          st.stagedMap.set(k, { body_hash: res.body.body_hash, raw_sha256: res.body.raw_sha256, action: "verify" });
          L.showToast("Saved & queued " + L.formatExcerptLoc(ex));
        } else L.showToast("Saved excerpt");
        L.fetchSnapshotState({ force: true });
      } else {
        L.showToast((res.body && res.body.error) || "Save failed");
      }
    }).catch(function () { L.showToast("Network error saving excerpt"); });
  };

  L.saveQuickNote = function (form) {
    var st = L.state;
    var k = form.getAttribute("data-note-form");
    var found = L.findExcerptByKey(k);
    if (!found) return;
    var ex = found.ex;
    var notesVal = (L.byId("lib-quick-note-ta") || {}).value || "";
    if (ex.suspect && ex.suspect_reason && notesVal.indexOf(ex.suspect_reason) === -1 && (ex.notes_text || "").indexOf("Suspect") >= 0) {
      var suspLine = (ex.notes_text || "").split("\n").find(function (l) { return /Suspect/i.test(l); });
      if (suspLine && notesVal.indexOf(suspLine) === -1) notesVal = (notesVal ? (notesVal + "\n\n") : "") + suspLine;
    }
    dom.postJson(form.getAttribute("action"), {
      expected_sha256: ex.raw_sha256,
      verbatim: ex.verbatim_text,
      notes: notesVal,
      verify: false
    }).then(function (res) {
      if (res.ok && res.body && res.body.ok) {
        window.AUTOCRANK_DIRTY = false;
        st.editingNoteKey = null;
        L.showToast("Saved note");
        L.fetchSnapshotState({ force: true });
      } else L.showToast((res.body && res.body.error) || "Failed to save note");
    }).catch(function () { L.showToast("Network error saving note"); });
  };

  L.updateExcerptPage = function (sid, slug, newPg) {
    var st = L.state;
    var found = L.findExcerpt(sid, slug);
    if (!found) return;
    var ex = found.ex;
    var k = L.exKey(sid, slug);
    dom.postJson("/library/" + encodeURIComponent(sid) + "/e/" + encodeURIComponent(slug) + "/edit", {
      expected_sha256: ex.raw_sha256,
      pages: String(newPg),
      page_start: newPg,
      verbatim: ex.verbatim_text,
      verify: false
    }).then(function (res) {
      if (res.ok && res.body && res.body.ok) {
        if (st.stagedMap.has(k)) {
          var prev = st.stagedMap.get(k);
          prev.raw_sha256 = res.body.raw_sha256;
          prev.body_hash = res.body.body_hash;
        }
        st.verifyViewPage = null;
        L.showToast("Updated page to p. " + newPg);
        L.fetchSnapshotState({ force: true });
      } else L.showToast((res.body && res.body.error) || "Could not update page");
    }).catch(function () { L.showToast("Network error"); });
  };

  L.hydrateSource = function (sid) {
    L.showToast("Fetching PDF for " + sid + "…");
    dom.postJson("/library/" + encodeURIComponent(sid) + "/hydrate", {}).then(function (res) {
      if (res.ok && res.body && res.body.ok) { L.showToast("Downloaded PDF for " + sid); L.fetchSnapshotState({ force: true }); }
      else L.showToast((res.body && res.body.error) || "Download failed");
    }).catch(function () { L.showToast("Network error fetching PDF"); });
  };
})();
