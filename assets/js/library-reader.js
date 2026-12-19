(function () {
  "use strict";

  var L = window.autocrankLib;
  if (!L) return;
  var esc = L.esc;

  L.renderCardChip = function (cardRef, badgeText) {
    if (!cardRef) return "";
    var tip = cardRef.state_label ? (cardRef.key + " (" + cardRef.state_label + ")") : cardRef.key;
    return '<a class="lib-rel-btn" href="' + esc(cardRef.href) + '" data-card-modal="' + esc(cardRef.key) + '" title="' + esc(tip) + '">'
      + (badgeText ? '<span class="t-live">' + esc(badgeText) + " </span>" : "")
      + esc(cardRef.key) + "</a>";
  };

  /* ---------- Flat Paper -> Workspace Notation Table ---------- */
  L.renderNotationBlock = function (src) {
    if (!src) return "";
    var det = L.detailCache.get(src.id);
    var maps = (det && Array.isArray(det.notation_maps)) ? det.notation_maps : [];
    if (!maps.length) return "";
    var diffs = maps.filter(function (n) { return n.diverges; });
    var sames = maps.filter(function (n) { return !n.diverges; });
    var isOpen = !!L.state.notOpenBySource[src.id];

    var summaryParts = [];
    if (diffs.length) summaryParts.push('<span class="t-warn">' + diffs.length + (diffs.length === 1 ? " differs" : " differ") + "</span>");
    if (sames.length) summaryParts.push('<span class="subtle">' + (diffs.length ? (sames.length + " same") : ("all " + sames.length + " match")) + "</span>");

    var convHref = (det && det.conventions_by_paper_href)
      ? det.conventions_by_paper_href
      : (L.state.staticExport ? ((L.state.staticPrefix || "") + "t/" + encodeURIComponent(L.state.activeThread) + "/ledger/index.html") : ("/t/" + encodeURIComponent(L.state.activeThread) + "/ledger"));

    return '<div class="lib-not-block" data-not-block="' + esc(src.id) + '">'
      + '<div class="lib-not-bar">'
      + '<button type="button" class="lib-not-toggle" data-act="toggle-notation" data-sid="' + esc(src.id) + '" aria-expanded="' + isOpen + '">'
      + '<span class="lib-not-caret">' + (isOpen ? "&#9662;" : "&#9656;") + "</span>"
      + "<strong>Notation</strong>"
      + "<span>" + summaryParts.join(' <span class="subtle">&middot;</span> ') + "</span>"
      + "</button>"
      + '<a class="lib-txt-link" href="' + esc(convHref) + '" title="Open Conventions filtered to ' + esc(src._ref || src.id) + '">View in Conventions &rarr;</a>'
      + "</div>"
      + (isOpen ? '<div class="lib-not-body">'
          + (diffs.length
              ? '<table class="lib-not-table"><thead><tr><th>In ' + esc(src._ref || src.id) + '</th><th style="width:28px"></th><th>Workspace</th><th class="lib-not-where">Where</th></tr></thead><tbody>'
                + diffs.map(function (n) {
                    return '<tr><td class="lib-not-src">' + (n.expr_html || esc(n.expr)) + '</td>'
                      + '<td class="lib-not-arrow">&rarr;</td>'
                      + '<td>' + (n.symbol_html || esc(n.symbol || n.key)) + "</td>"
                      + '<td class="lib-not-where">' + esc(n.where_label || "") + "</td></tr>";
                  }).join("") + "</tbody></table>"
              : "")
          + (sames.length
              ? '<div class="lib-not-same">Same in ' + esc(src._ref || src.id) + " (" + sames.length + "): "
                + sames.map(function (n) { return '<span class="lib-not-same-sym">' + (n.symbol_html || esc(n.symbol || n.key)) + "</span>"; }).join(" &middot; ")
                + "</div>"
              : "")
          + "</div>" : "")
      + "</div>";
  };

  /* ---------- Right Source Document Pane (PNG Stack / Transcript / External / Missing) ---------- */
  L.renderSourceDocumentPane = function (src, page, opts) {
    var o = opts || {};
    var st = L.state;
    var mode = L.docModeFor(src);
    var pdfOk = src.has_pdf && (!st.staticExport || st.includePdfs);
    var hasBoth = pdfOk && src.has_transcript;
    var isDocOnly = !o.isVerify && L.effectiveReaderLayout(src) === "source";
    var det = L.detailCache.get(src.id);
    var maxPg = (det && det.pdf_page_count) ? det.pdf_page_count : null;

    var promotedLeft = isDocOnly
      ? (st.railCollapsed ? '<button type="button" class="ctrl-xs" data-act="toggle-rail" title="Show sidebar ([)">&#187; Papers ' + st.openPaperIds.length + "</button>" : "")
        + (st.backCrumb ? '<button type="button" class="lib-txt-link live" data-act="use-back-crumb">&larr; Back</button>' : "")
        + '<strong class="mono">' + esc(src._ref || src.id) + '</strong><span class="lib-hdr-div"></span>'
      : "";

    if (o.isVerify && L.isExternalOnly(src)) {
      var ex = o.verifyEx;
      var extUrl = (ex && ex.canonical_url) || src.canonical_url || src.url;
      return '<div class="lib-doc-head">'
        + '<div class="lib-doc-head-left"><span class="lib-dot live"></span><span class="muted">External source</span></div>'
        + '<div class="lib-doc-head-right"><span class="mono subtle">hash ' + esc(ex ? (ex.body_hash || "").slice(0, 8) : "") + "</span></div></div>"
        + '<div class="lib-doc-canvas"><div class="lib-nosrc-card ext">'
        + "<h3>External source: " + esc(ex ? L.formatExcerptLoc(ex) : (src._ref || src.id)) + "</h3>"
        + "<p>Check this statement against the online source or print edition, then confirm attestation on the left.</p>"
        + '<div class="lib-nosrc-cite">' + esc(src.citation) + "</div>"
        + '<div class="lib-btn-row">'
        + (extUrl ? '<a class="ctrl-sm primary lib-link-ctrl" href="' + esc(extUrl) + '" target="_blank" rel="noopener">Open online &#8599;</a>' : "")
        + "</div></div></div>";
    }

    if (o.isVerify && L.isMissingPdf(src)) {
      return '<div class="lib-doc-head"><div class="lib-doc-head-left"><span class="lib-dot err"></span><span class="t-err">Missing local PDF</span></div></div>'
        + '<div class="lib-doc-canvas"><div class="lib-nosrc-card err"><h3>Local PDF not downloaded yet</h3>'
        + "<p>Download or attach this PDF before verifying its excerpts against printed pages.</p>"
        + '<div class="lib-nosrc-code">autocrank source fetch ' + esc(src.id) + "</div>"
        + '<div class="lib-btn-row">'
        + (!st.readOnly && src.can_hydrate_remote ? '<button type="button" class="ctrl-sm primary" data-hydrate-src="' + esc(src.id) + '">Fetch PDF</button>' : "")
        + ((src.canonical_url || src.url) ? '<a class="ctrl-sm lib-link-ctrl" href="' + esc(src.canonical_url || src.url) + '" target="_blank" rel="noopener">Open online &#8599;</a>' : "")
        + "</div></div></div>";
    }

    var scanTrSeg = hasBoth
      ? '<div class="ms-seg ms-seg-xs"><button type="button" class="' + (mode === "scan" ? "is-active" : "") + '" data-doc-mode="scan" data-sid="' + esc(src.id) + '">Scan</button>'
        + '<button type="button" class="' + (mode === "transcript" ? "is-active" : "") + '" data-doc-mode="transcript" data-sid="' + esc(src.id) + '"><span class="lib-full-lbl">Transcript</span><span class="lib-short-lbl">Text</span></button></div>'
      : "";

    if (mode === "transcript" && src.has_transcript) {
      var trHtml = (det && det.transcript_html) ? det.transcript_html : '<p class="muted">Loading transcript…</p>';
      return '<div class="lib-doc-head">'
        + '<div class="lib-doc-head-left">' + promotedLeft + scanTrSeg
        + '<span class="mono muted">' + (src.transcript_pages && src.transcript_pages.length ? ("pp. " + esc(src.transcript_pages.join(", "))) : "Transcript") + "</span>"
        + (!o.isVerify && !st.readOnly ? '<button type="button" class="ctrl-xs" id="lib-doc-add-ex-btn" data-add-ex="' + esc(src.id) + '" data-page="' + (page || 1) + '"><span class="lib-full-lbl">+ Excerpt</span><span class="lib-short-lbl">+ Ex</span></button>' : "")
        + '</div><div class="lib-doc-head-right"></div></div>'
        + '<div class="lib-doc-canvas" id="lib-doc-canvas"><div class="lib-transcript-card"><div class="lib-transcript-body prose">' + trHtml + "</div></div></div>";
    }

    if (pdfOk) {
      var activePg = Math.max(1, maxPg ? Math.min(maxPg, page || 1) : (page || 1));
      var canPng = !!(st.snap.pdf_png_available && !st.staticExport);
      var darkToggle = canPng
        ? '<button type="button" class="ctrl-xs' + (st.darkPaper ? " active" : "") + '" aria-pressed="' + st.darkPaper + '" data-act="toggle-dark-paper"><span class="lib-full-lbl">' + (st.darkPaper ? "Paper: Dark" : "Paper: Light") + '</span><span class="lib-short-lbl">' + (st.darkPaper ? "Dark" : "Light") + "</span></button>"
        : "";
      var hiresBtn = (canPng && (src.scan_flags.length || src.has_transcript))
        ? '<button type="button" class="ctrl-xs' + (st.hires ? " active" : "") + '" aria-pressed="' + st.hires + '" data-act="toggle-hires" title="300 DPI scan">Hi-res</button>'
        : "";
      var pdfHref = L.pdfUrl(src.id, activePg);

      if (o.isVerify) {
        var recPg = (o.verifyEx && o.verifyEx.page_start) || 1;
        var pgChanged = !!(o.verifyEx && activePg !== recPg);
        return '<div class="lib-doc-head">'
          + '<div class="lib-doc-head-left">' + scanTrSeg
          + (o.verifyEx ? '<span class="mono muted truncate" style="max-width:130px">' + esc(L.formatExcerptLoc(o.verifyEx)) + "</span>" : "")
          + '<button type="button" class="ctrl-xs" data-verify-pg="' + (activePg - 1) + '"' + (activePg <= 1 ? " disabled" : "") + ' aria-label="Previous page" title="Previous page (&larr;)">&lsaquo;</button>'
          + '<span class="mono muted">p. ' + activePg + (maxPg ? (" / " + maxPg) : "") + "</span>"
          + '<button type="button" class="ctrl-xs" data-verify-pg="' + (activePg + 1) + '"' + (maxPg && activePg >= maxPg ? " disabled" : "") + ' aria-label="Next page" title="Next page (&rarr;)">&rsaquo;</button>'
          + (pgChanged && !st.readOnly ? '<button type="button" class="ctrl-xs active" data-act="update-ex-page" data-sid="' + esc(src.id) + '" data-slug="' + esc(o.verifyEx.slug) + '" data-pg="' + activePg + '" title="Update recorded page (u)"><span class="lib-full-lbl">Set page to p. ' + activePg + '</span><span class="lib-short-lbl">Use p. ' + activePg + "</span></button>" : "")
          + "</div>"
          + '<div class="lib-doc-head-right">' + hiresBtn + darkToggle
          + (pdfHref ? '<a class="lib-txt-link" href="' + esc(pdfHref) + '" target="_blank" rel="noopener">New tab &#8599;</a>' : "")
          + "</div></div>"
          + '<div class="lib-doc-canvas' + (st.darkPaper ? " is-dark-paper" : "") + (st.hires ? " is-hires" : "") + '" id="lib-verify-doc-canvas">'
          + '<div class="lib-pdf-single-stage lib-pdf-stage" id="lib-verify-pdf-stage" data-pdf-ready="0"></div></div>';
      }

      return '<div class="lib-doc-head">'
        + '<div class="lib-doc-head-left">' + promotedLeft + scanTrSeg
        + '<button type="button" class="ctrl-xs" id="lib-reader-prev-pg" data-reader-pg="' + (activePg - 1) + '"' + (activePg <= 1 ? " disabled" : "") + ' aria-label="Previous page">&lsaquo;</button>'
        + '<span class="mono muted">p. <input class="ctrl-xs lib-pg-inp" id="lib-reader-pg-inp" value="' + activePg + '" aria-label="Jump to page" />' + (maxPg ? (" / " + maxPg) : "") + "</span>"
        + '<button type="button" class="ctrl-xs" id="lib-reader-next-pg" data-reader-pg="' + (activePg + 1) + '"' + (maxPg && activePg >= maxPg ? " disabled" : "") + ' aria-label="Next page">&rsaquo;</button>'
        + (!st.readOnly ? '<button type="button" class="ctrl-xs" id="lib-doc-add-ex-btn" data-live-pg-btn="1" data-add-ex="' + esc(src.id) + '" data-page="' + activePg + '"><span class="lib-full-lbl">+ Excerpt from p. ' + activePg + '</span><span class="lib-short-lbl">+ p. ' + activePg + "</span></button>" : "")
        + "</div>"
        + '<div class="lib-doc-head-right">' + hiresBtn + darkToggle
        + (pdfHref ? '<a class="lib-txt-link" href="' + esc(pdfHref) + '" target="_blank" rel="noopener"><span class="lib-full-lbl">New tab &#8599;</span><span class="lib-short-lbl">&#8599;</span></a>' : "")
        + "</div></div>"
        + '<div class="lib-doc-canvas' + (st.darkPaper ? " is-dark-paper" : "") + (st.hires ? " is-hires" : "") + '" id="lib-doc-canvas"></div>';
    }
    return "";
  };

  /* ---------- Inline Hash-Boundary Editor & Quick Note Editor ---------- */
  L.renderDraftConvsInner = function (src, k, draftConvs) {
    var allConvs = (L.state && L.state.snap && L.state.snap.conventions) || [];
    if (!allConvs.length) return "";
    var activeList = draftConvs || [];
    var relKeys = new Set(activeList);
    (src.excerpts || []).forEach(function (e) { (e.conventions || []).forEach(function (c) { relKeys.add(c); }); });
    var rel = allConvs.filter(function (c) { return relKeys.has(c.key); });
    var other = allConvs.filter(function (c) { return !relKeys.has(c.key); });
    var linkedCnt = activeList.length;
    return '<div class="lib-ed-conv-head">'
      + '<span class="lib-ed-lbl"><span>Conventions</span><span class="mono subtle">' + linkedCnt + " linked</span></span>"
      + (other.length ? '<select class="ctrl-xs" data-draft-conv-add="' + esc(k) + '" aria-label="Attach another convention"><option value="">+ Attach other…</option>'
          + other.map(function (c) { return '<option value="' + esc(c.key) + '">' + esc(c.key + ": " + L.texToPlain(c.definition).slice(0, 38)) + "</option>"; }).join("")
          + "</select>" : "")
      + "</div>"
      + (rel.length
          ? '<div class="lib-conv-grid">'
            + rel.map(function (c) {
                var on = activeList.indexOf(c.key) >= 0;
                var plainDef = L.texToPlain(c.definition || "");
                return '<button type="button" class="lib-conv-item' + (on ? " active" : "") + '" data-draft-conv="' + esc(c.key) + '" data-draft-ex="' + esc(k) + '" aria-pressed="' + on + '" title="' + esc(plainDef) + '">'
                  + '<span class="lib-conv-box" aria-hidden="true"></span>'
                  + '<span class="lib-conv-text">'
                  + '<span class="lib-conv-sym">' + (c.symbol_html || esc(c.symbol || c.key)) + "</span>"
                  + ((c.definition_html || plainDef) ? '<span class="lib-conv-def">' + (c.definition_html || esc(plainDef)) + "</span>" : "")
                  + "</span></button>";
              }).join("")
            + "</div>"
          : "");
  };

  function renderHashBoundaryEditor(src, ex, mode) {
    var st = L.state;
    var k = L.exKey(src.id, ex.slug);
    var draft = (st.activeDraft && st.activeDraft.exKey === k)
      ? st.activeDraft
      : {
          exKey: k, baseSha: ex.raw_sha256, baseHash: ex.body_hash,
          locator: ex.locator || "", pages: ex.pages || (ex.page_start ? String(ex.page_start) : ""),
          stmt: ex.verbatim_text || "", notes: ex.notes_text || "", convs: (ex.conventions || []).slice()
        };
    var drifted = draft.baseSha && draft.baseSha !== ex.raw_sha256;
    var isVerify = mode === "verify";
    var actionUrl = "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/edit";
    var canStage = isVerify && L.canStageExcerpt(src, ex).ok;

    return '<form method="post" action="' + esc(actionUrl) + '" data-save-form="1" data-js-submit="1" class="lib-inline-ed lib-hash-editor" data-he-mode="' + esc(mode) + '" data-he-exkey="' + esc(k) + '" data-stop="1">'
      + (drifted ? '<div class="lib-notice-bar err"><span><strong>File changed on disk:</strong> Reload to avoid clobbering.</span><button type="button" class="lib-txt-link err" data-reload-draft="' + esc(k) + '">Reload disk</button></div>' : "")
      + '<div class="lib-ed-row-2">'
      + '<div><div class="lib-ed-lbl"><span>Locator</span></div><input class="ctrl-xs" id="lib-he-loc" name="locator" data-draft-field="locator" data-draft-ex="' + esc(k) + '" value="' + esc(draft.locator) + '" /></div>'
      + '<div><div class="lib-ed-lbl"><span>Pages</span></div><input class="ctrl-xs" id="lib-he-pages" name="pages" data-draft-field="pages" data-draft-ex="' + esc(k) + '" value="' + esc(draft.pages) + '" /></div>'
      + "</div>"
      + '<div class="lib-ed-lbl"><span>Statement</span><span class="' + (ex.effective_status === "verified" ? "t-warn" : "muted") + '">' + (ex.effective_status === "verified" ? "Editing requires re-verification" : "Draft") + "</span></div>"
      + '<textarea class="lib-ed-ta" id="lib-he-stmt" name="verbatim" data-draft-field="stmt" data-draft-ex="' + esc(k) + '">' + esc(draft.stmt) + "</textarea>"
      + '<div class="lib-ed-preview prose" id="lib-he-preview">' + esc(draft.stmt) + "</div>"
      + ((st.snap.conventions && st.snap.conventions.length) ? '<div class="lib-ed-conv-sec" id="lib-he-conv-row">' + L.renderDraftConvsInner(src, k, draft.convs) + "</div>" : "")
      + '<div class="lib-ed-lbl"><span>Note (safe to edit anytime)</span><span class="t-ok">Does not reset verification</span></div>'
      + '<textarea class="lib-ed-ta sm" id="lib-he-notes" name="notes" data-draft-field="notes" data-draft-ex="' + esc(k) + '" placeholder="Notes, errata, or [? open questions]…">' + esc(draft.notes) + "</textarea>"
      + '<div class="lib-ed-foot"><span class="subtle" id="lib-ed-status">' + (window.AUTOCRANK_DIRTY ? "Unsaved changes" : "Cmd/Ctrl+Enter saves · Esc cancels") + "</span>"
      + '<div class="lib-btn-row"><button type="button" class="ctrl-xs ghost" data-act="cancel-edit">Cancel</button>'
      + (canStage
          ? '<button type="submit" class="ctrl-xs" data-he-stage="0">Save draft</button><button type="submit" class="ctrl-xs primary" data-he-stage="1">Save &amp; stage</button>'
          : '<button type="submit" class="ctrl-xs primary" data-he-stage="0">Save changes</button>')
      + "</div></div></form>";
  }

  /* ---------- Excerpt Card (shared by Reader & Verify) ---------- */
  L.renderExcerptCard = function (src, ex, mode) {
    var st = L.state;
    var k = L.exKey(src.id, ex.slug);
    var isVerify = mode === "verify";
    var isActive = isVerify ? (st.verifyExSlug === ex.slug) : (st.activeExSlug === ex.slug);
    var isStaged = L.isStagedFresh(src, ex);

    if (isVerify && isStaged && !st.expandedStaged.has(k)) {
      return '<article class="lib-ex-row queued-collapsed' + (isActive ? " active" : "") + '" id="ex-' + esc(src.id + "__" + ex.slug) + '" data-ex-row="' + esc(ex.slug) + '" data-ex-key="' + esc(k) + '" data-ex-page="' + (ex.page_start || 1) + '" data-ex-mode="verify">'
        + '<div class="lib-queued-left"><span class="lib-dot live"></span><span class="lib-ex-loc">' + esc(L.formatExcerptLoc(ex)) + '</span><span class="lib-ex-title">' + esc(ex.title) + '</span><span class="subtle" style="font-size:11.5px">Queued (not saved yet)</span></div>'
        + '<div class="lib-btn-row" data-stop="1">'
        + '<button type="button" class="lib-txt-link" data-act="toggle-staged-expand" data-key="' + esc(k) + '">Expand</button>'
        + '<button type="button" class="lib-txt-link" data-stage-key="' + esc(k) + '">Unstage</button>'
        + "</div></article>";
    }

    var isFullEdit = st.editingFullKey === k;
    var isNoteEdit = st.editingNoteKey === k;
    var broken = L.isReceiptBroken(ex.effective_status);
    var isExt = L.isExternalOnly(src);
    var missingPdf = L.isMissingPdf(src);
    var td = L.getTexDiff(src.id, ex.slug);
    var substDiff = !!(isVerify && td && !td.formatting_only);
    var hasNotes = L.hasDisplayNotes(src.id, ex);

    var statusTxt = broken
      ? '<span class="lib-ex-status t-warn"><span class="lib-dot warn"></span>' + esc(L.statusBadgeLabel(ex.effective_status)) + "</span>"
      : ex.suspect
        ? '<span class="lib-ex-status t-err"><span class="lib-dot err"></span>Suspect</span>'
        : ex.effective_status !== "verified"
          ? '<span class="lib-ex-status t-warn"><span class="lib-dot warn"></span>' + esc(L.statusBadgeLabel(ex.effective_status)) + "</span>"
          : "";

    var bodyHtml = isFullEdit
      ? renderHashBoundaryEditor(src, ex, mode)
      : '<div class="lib-ex-stmt prose" data-stop-dbl="1">' + L.excerptHtml(src.id, ex) + "</div>";

    var noteHtml = "";
    if (!isFullEdit) {
      if (isNoteEdit) {
        noteHtml = '<form method="post" action="/library/' + esc(encodeURIComponent(src.id)) + "/e/" + esc(encodeURIComponent(ex.slug)) + '/edit" data-save-form="1" data-js-submit="1" class="lib-note-ed" data-note-form="' + esc(k) + '" data-stop="1">'
          + '<div class="lib-ed-lbl"><span>Note (safe to edit anytime)</span><span class="t-ok">Does not reset verification</span></div>'
          + '<textarea class="lib-ed-ta sm" id="lib-quick-note-ta" name="notes" placeholder="Notes, errata, or [? open questions]…">' + esc(ex.notes_text || "") + "</textarea>"
          + '<div class="lib-ed-foot"><span class="subtle">Cmd/Ctrl+Enter saves · Esc cancels</span>'
          + '<div class="lib-btn-row"><button type="button" class="ctrl-xs ghost" data-act="cancel-edit">Cancel</button>'
          + '<button type="submit" class="ctrl-xs primary">Save note</button></div></div></form>';
      } else if (hasNotes) {
        noteHtml = L.renderExcerptNoteBlockHtml(src, ex, isActive);
      }
    }

    var changedHtml = broken
      ? '<div class="lib-changed-box" data-stop="1"><div><strong class="t-warn">' + esc(L.statusBadgeLabel(ex.effective_status)) + ':</strong> Re-check this statement against the source page before signing again.</div>'
        + (!isVerify && !st.readOnly ? '<button type="button" class="lib-txt-link warn" data-goto-verify="' + esc(src.id) + '" data-slug="' + esc(ex.slug) + '">Review in Verify &rarr;</button>' : "")
        + "</div>"
      : "";

    var erratumHtml = ex.erratum
      ? '<div class="lib-changed-box" data-stop="1"><div><strong class="t-warn">Erratum:</strong> ' + esc(ex.erratum)
        + (ex.superseded_by ? (' <span class="mono subtle">(superseded by ' + esc(ex.superseded_by) + ")</span>") : "") + "</div>"
        + (!st.readOnly ? '<button type="button" class="lib-txt-link" data-open-erratum="' + esc(k) + '">Edit</button>' : "") + "</div>"
      : "";

    var suspectHtml = ex.suspect
      ? '<div class="lib-suspect-box" data-stop="1">'
        + '<div><strong class="t-err">Suspect:</strong> ' + esc(ex.suspect_reason || "Flagged as suspect") + "</div>"
        + '<div class="lib-btn-row">'
        + (ex.audited_by && ex.audited_by.length
            ? '<a class="lib-txt-link live" href="' + esc(ex.audited_by[0].href) + '" data-card-modal="' + esc(ex.audited_by[0].key) + '">View audit claim &rarr;</a>'
            : (!st.readOnly ? '<button type="button" class="lib-txt-link err" data-audit-claim="' + esc(k) + '">Audit as claim &rarr;</button>' : ""))
        + (!st.readOnly ? '<button type="button" class="ctrl-xs" data-open-suspect="' + esc(k) + '">Resolve flag&hellip;</button>' : "")
        + "</div></div>"
      : "";

    var texHtml = "";
    if (td) {
      if (isVerify) {
        texHtml = L.renderVerifyTexDiffHtml(src, ex, td, isActive);
      } else if (ex.effective_status !== "verified" && !td.formatting_only && !ex.suspect && !st.readOnly) {
        texHtml = '<div class="lib-tex-hint">Differs from arXiv .tex (' + esc(td.env_name + " #" + td.env_index) + ') &middot; <button type="button" class="lib-txt-link live" data-goto-verify="' + esc(src.id) + '" data-slug="' + esc(ex.slug) + '">Review in Verify &rarr;</button></div>';
      }
    }

    // Inline Prerequisite Peeks rendered BELOW .lib-ex-foot so trigger never jumps.
    var deps = (ex.context || []).map(function (rawRef) {
      var p = L.parseExKey(rawRef);
      var target = p.slug ? L.findExcerpt(p.sid, p.slug) : L.findExcerpt(src.id, p.sid);
      return target ? { ref: rawRef, sid: target.src.id, slug: target.ex.slug, label: (target.src._ref || target.src.id) + " " + L.formatExcerptLoc(target.ex), src: target.src, ex: target.ex } : null;
    }).filter(Boolean);

    var depPeekHtml = deps.map(function (d) {
      var pk = k + "->" + d.sid + "#" + d.slug;
      if (!st.openDepPeeks.has(pk)) return "";
      var samePaper = d.sid === src.id;
      return '<div class="lib-dep-peek" data-stop="1">'
        + '<div class="lib-dep-peek-head"><span><strong class="mono">' + esc(d.src._ref || d.src.id) + '</strong> <span class="mono muted">' + esc(L.formatExcerptLoc(d.ex)) + "</span> " + esc(d.ex.title)
        + (d.ex.suspect ? ' <span class="t-err">&middot; Suspect</span>' : "") + "</span>"
        + '<div class="lib-btn-row">'
        + (samePaper
            ? '<button type="button" class="lib-txt-link live" data-ex-click="' + esc(d.slug) + '" data-ex-page="' + (d.ex.page_start || 1) + '" data-ex-mode="' + esc(mode) + '">Jump &uarr;</button>'
            : '<button type="button" class="lib-txt-link live" data-jump-dep-sid="' + esc(d.sid) + '" data-jump-dep-slug="' + esc(d.slug) + '">Open in Excerpts &rarr;</button>')
        + '<button type="button" class="lib-txt-link" data-toggle-dep="' + esc(pk) + '" data-dep-sid="' + esc(d.sid) + '" aria-label="Close">&times;</button></div></div>'
        + '<div class="prose">' + L.excerptHtml(d.sid, d.ex) + "</div></div>";
    }).join("");

    var relParts = [];
    if (deps.length) {
      relParts.push('<span class="lib-ex-rel"><span class="lib-ex-rel-lbl">Depends on</span>' + deps.map(function (d) {
        var pk = k + "->" + d.sid + "#" + d.slug;
        var open = st.openDepPeeks.has(pk);
        return '<button type="button" class="lib-rel-btn' + (open ? " is-open" : "") + '" data-toggle-dep="' + esc(pk) + '" data-dep-sid="' + esc(d.sid) + '" aria-expanded="' + open + '">' + (open ? "&#9662; " : "&#9656; ") + esc(d.label) + "</button>";
      }).join(", ") + "</span>");
    }
    if (ex.used_by && ex.used_by.length) {
      relParts.push('<span class="lib-ex-rel"><span class="lib-ex-rel-lbl">Cited by</span>' + ex.used_by.map(function (c) { return L.renderCardChip(c); }).join(", ") + "</span>");
    }
    if (!isFullEdit && !isNoteEdit && !hasNotes && !st.readOnly) {
      relParts.push('<button type="button" class="lib-txt-link lib-edit-note-btn" data-act="edit-note" data-key="' + esc(k) + '" data-stop="1">+ Add note</button>');
    }

    var verifyBtn = "";
    if (isVerify && !st.readOnly) {
      if (missingPdf) {
        verifyBtn = src.can_hydrate_remote
          ? '<button type="button" class="ctrl-xs err-b" data-hydrate-src="' + esc(src.id) + '" data-stop="1">Fetch PDF first</button>'
          : '<span class="t-err" style="font-size:11.5px">Attach PDF via CLI</span>';
      } else if (ex.is_stub) {
        verifyBtn = '<button type="button" class="ctrl-xs warn-b" data-act="edit-full" data-key="' + esc(k) + '" data-stop="1">Edit stub first</button>';
      } else if (!ex.suspect) {
        if (isStaged) {
          verifyBtn = '<div class="lib-btn-row"><button type="button" class="lib-txt-link" data-act="toggle-staged-expand" data-key="' + esc(k) + '">Collapse</button>'
            + '<button type="button" class="ctrl-xs" data-stage-key="' + esc(k) + '" data-stop="1">Unstage</button></div>';
        } else if (!substDiff) {
          verifyBtn = '<button type="button" class="ctrl-xs' + (isActive ? " primary" : "") + '" data-stage-key="' + esc(k) + '" data-stop="1">' + (isExt ? "Confirm &amp; stage" : "Stage") + "</button>";
        }
      }
    }

    var footHtml = (relParts.length || verifyBtn)
      ? '<div class="lib-ex-foot"><div class="lib-ex-foot-left">' + relParts.join("") + '</div><div class="lib-ex-foot-right">' + verifyBtn + "</div></div>"
      : "";

    var actsHtml = isVerify
      ? (!st.readOnly ? '<button type="button" class="lib-txt-link" data-act="edit-full" data-key="' + esc(k) + '">Edit</button>'
          + (!ex.suspect ? '<button type="button" class="lib-txt-link" data-open-suspect="' + esc(k) + '">Flag suspect</button>' : "") : "")
      : (!st.readOnly ? '<button type="button" class="lib-txt-link" data-act="edit-full" data-key="' + esc(k) + '">Edit</button>' : "")
        + '<button type="button" class="lib-txt-link" data-copy-ref="' + esc(k) + '" data-st="' + esc(ex.suspect ? "suspect" : ex.effective_status) + '">Copy ref</button>'
        + '<button type="button" class="lib-txt-link" data-copy-cite="' + esc(src.cite_key || src.id) + '" data-loc="' + esc(ex.locator || "") + '">Copy \\cite</button>'
        + (!st.readOnly ? '<button type="button" class="lib-txt-link" data-open-menu="' + esc(k) + '" aria-label="More actions">&hellip;</button>' : "");

    var borderCls = ex.suspect ? " is-suspect" : broken ? " is-changed" : "";
    return '<article class="lib-ex-row' + borderCls + (isActive ? " active" : "") + '" id="ex-' + esc(src.id + "__" + ex.slug) + '" data-ex-row="' + esc(ex.slug) + '" data-ex-key="' + esc(k) + '" data-ex-page="' + (ex.page_start || 1) + '" data-ex-mode="' + esc(mode) + '">'
      + '<div class="lib-ex-head" data-ex-head-dbl="' + esc(k) + '" title="' + (st.readOnly ? "" : "Double-click header to edit") + '">'
      + '<div class="lib-ex-head-left">'
      + '<span class="lib-ex-loc">' + esc(L.formatExcerptLoc(ex)) + "</span>"
      + '<span class="lib-ex-title">' + esc(ex.title) + "</span>"
      + statusTxt
      + "</div>"
      + '<div class="lib-ex-acts" data-stop="1">' + actsHtml + "</div></div>"
      + bodyHtml + noteHtml + changedHtml + erratumHtml + suspectHtml + texHtml + footHtml + depPeekHtml
      + "</article>";
  };

  L.renderExcerptNoteBlockHtml = function (src, ex, isActive) {
    var st = L.state;
    var k = L.exKey(src.id, ex.slug);
    var isOpen = (k in st.noteOpenOverrides) ? st.noteOpenOverrides[k] : (st.notesExpandedAll || (isActive && (ex.erratum || ex.has_doubt)));
    var cues = (ex.erratum ? ' <span class="t-warn">&middot; Erratum</span>' : "") + (ex.has_doubt ? ' <span class="t-warn">&middot; Question</span>' : "");
    var plainNote = L.texToPlain(ex.notes_text || "");
    return '<div class="lib-ex-note">'
      + '<div class="lib-ex-note-bar">'
      + '<button type="button" class="lib-note-toggle" data-act="toggle-note-open" data-key="' + esc(k) + '" aria-expanded="' + isOpen + '">'
      + '<span class="lib-not-caret">' + (isOpen ? "&#9662;" : "&#9656;") + "</span>"
      + '<span class="lib-note-lbl">Note' + cues + "</span>"
      + (!isOpen ? '<span class="lib-note-prev">' + esc(plainNote) + "</span>" : "")
      + "</button>"
      + (!st.readOnly ? '<button type="button" class="lib-txt-link lib-edit-note-btn" data-act="edit-note" data-key="' + esc(k) + '" data-stop="1">Edit note</button>' : "")
      + "</div>"
      + (isOpen ? '<div class="lib-ex-note-body prose" data-note-dbl="' + esc(k) + '" title="' + (st.readOnly ? "" : "Double-click note to edit") + '">' + L.notesHtml(src.id, ex) + "</div>" : "")
      + "</div>";
  };

  L.renderRailPopoverHtml = function () {
    var st = L.state;
    if (!st || !st.snap) return "";
    var q = st.railFilter.trim().toLowerCase();
    if (!q) return "";
    var jumpHits = st.snap.sources.filter(function (s) {
      return (s._ref + " " + s.title + " " + s.authors + " " + s.id).toLowerCase().indexOf(q) >= 0;
    }).slice(0, 7);
    if (st.railSearchIdx >= jumpHits.length) st.railSearchIdx = 0;
    return '<div class="lib-rail-pop" id="lib-rail-pop" data-stop="1">'
      + (jumpHits.length ? jumpHits.map(function (s, idx) {
          return '<button type="button" class="lib-pop-row' + (idx === st.railSearchIdx ? " is-hi" : "") + '" data-open-reader="' + esc(s.id) + '">'
            + '<span class="lib-pop-body"><span class="lib-pop-top"><strong class="mono">' + esc(s._ref || s.id) + '</strong><span class="truncate">' + esc(s.title || s.citation) + "</span></span>"
            + '<span class="lib-pop-snip">' + esc(s.authors || "") + (s.year ? (" &middot; " + s.year) : "") + "</span></span></button>";
        }).join("") : '<div class="lib-pop-empty">No matching source</div>')
      + "</div>";
  };

  L.patchRailPopoverInPlace = function () {
    var inp = L.byId("lib-rail-search");
    if (!inp || !inp.parentNode) return false;
    var existing = L.byId("lib-rail-pop");
    var html = L.renderRailPopoverHtml();
    if (!html) {
      if (existing) existing.remove();
      return true;
    }
    var tmp = document.createElement("div");
    tmp.innerHTML = html;
    var nextPop = tmp.firstElementChild;
    if (existing) existing.replaceWith(nextPop);
    else inp.parentNode.appendChild(nextPop);
    return true;
  };

  L.patchNotationInPlace = function (sid) {
    var src = L.findSource(sid);
    var cur = document.querySelector('[data-not-block="' + CSS.escape(sid) + '"]');
    if (!src || !cur) return false;
    var tmp = document.createElement("div");
    tmp.innerHTML = L.renderNotationBlock(src);
    var nextEl = tmp.firstElementChild;
    if (!nextEl) return false;
    cur.replaceWith(nextEl);
    if (L.state.notOpenBySource[sid]) L.renderMath(nextEl);
    return true;
  };

  L.patchNotesInPlace = function (onlyKey) {
    var st = L.state;
    var src = L.findSource(st.tab === "verify" ? st.verifyPaperId : st.activePaperId);
    if (!src) return false;
    var activeSlug = st.tab === "verify" ? st.verifyExSlug : st.activeExSlug;
    var toggleAllBtn = document.querySelector('[data-act="toggle-all-notes"]');
    if (toggleAllBtn) {
      toggleAllBtn.textContent = st.notesExpandedAll ? "Collapse notes" : "Expand notes";
    }
    var rows = onlyKey
      ? document.querySelectorAll('article.lib-ex-row[data-ex-key="' + CSS.escape(onlyKey) + '"]')
      : document.querySelectorAll("article.lib-ex-row[data-ex-key]");
    if (!rows.length) return false;
    var bySlug = Object.create(null);
    (src.excerpts || []).forEach(function (ex) { bySlug[ex.slug] = ex; });
    rows.forEach(function (row) {
      var slug = row.getAttribute("data-ex-row");
      var ex = slug && bySlug[slug];
      if (!ex || !L.hasDisplayNotes(src.id, ex)) return;
      var oldNote = row.querySelector(".lib-ex-note");
      if (!oldNote) return;
      var tmp = document.createElement("div");
      tmp.innerHTML = L.renderExcerptNoteBlockHtml(src, ex, ex.slug === activeSlug);
      var nextNote = tmp.firstElementChild;
      if (!nextNote) return;
      oldNote.replaceWith(nextNote);
      var body = nextNote.querySelector(".lib-ex-note-body");
      if (body) L.renderMath(body);
    });
    return true;
  };

  /* ---------- Reader Tab (Unified 268px Left Rail + Single-Paper Split Workbench) ---------- */
  L.renderReaderTab = function () {
    var st = L.state;
    var src = L.findSource(st.activePaperId) || st.snap.sources[0];
    if (!src) {
      return '<div class="lib-empty-state"><strong>No sources in library</strong><button type="button" class="ctrl-xs" data-lib-tab="sources">Go to Sources</button></div>';
    }
    st.activePaperId = src.id;
    if (!st.staticExport && !L.detailCache.has(src.id)) L.ensureSourceDetail(src.id);

    var ordered = L.orderedExcerpts(src);
    var pend = L.pendingExs(src).length;
    var verCount = ordered.length - pend;
    var effLay = L.effectiveReaderLayout(src);
    var canDoc = L.hasDoc(src);
    var pdfOk = src.has_pdf && (!st.staticExport || st.includePdfs);

    var leftRail = st.railCollapsed ? "" : '<nav class="lib-rail" id="lib-rail" aria-label="Open sources">'
      + '<div class="lib-rail-top">'
      + '<div class="lib-pop-anchor" style="flex:1 1 auto">'
      + '<input class="ctrl-xs lib-rail-search" id="lib-rail-search" placeholder="Jump to source (' + st.snap.sources.length + ')…" value="' + esc(st.railFilter) + '" />'
      + '<span class="lib-rail-kbd">p</span>'
      + L.renderRailPopoverHtml()
      + "</div>"
      + '<button type="button" class="lib-txt-link" data-act="toggle-rail" aria-label="Hide sidebar" title="Hide sidebar ([)">&#171;</button>'
      + "</div>"
      + '<div class="lib-pane-scroll">'
      + '<div class="lib-rail-sec"><span>Open sources (' + st.openPaperIds.length + ')</span><button type="button" class="lib-txt-link" data-lib-tab="sources">All sources &rarr;</button></div>'
      + st.openPaperIds.map(function (pid) {
          var s = L.findSource(pid);
          if (!s) return "";
          var isAct = s.id === src.id;
          var p = L.pendingExs(s).length, v = s.excerpts.length - p;
          var hasErr = L.isMissingPdf(s) || s.excerpts.some(function (e) { return e.suspect || L.isReceiptBroken(e.effective_status); });
          var dotCls = hasErr ? "err" : (p || s.scan_flags.length) ? "warn" : "mute";
          var cntTxt = L.isMissingPdf(s) ? "no PDF" : (s.excerpts.length ? (v + "/" + s.excerpts.length) : "0");
          var exs = isAct ? L.orderedExcerpts(s) : [];
          return '<div class="lib-rail-group' + (isAct ? " active" : "") + '">'
            + '<div class="lib-rail-paper">'
            + '<button type="button" class="lib-rail-paper-btn" data-switch-paper="' + esc(s.id) + '">'
            + '<span class="lib-rail-paper-top"><span class="lib-rail-paper-ref"><span class="lib-dot ' + dotCls + '"></span>' + esc(s._ref || s.id) + "</span>"
            + '<span class="lib-rail-paper-cnt mono">' + esc(cntTxt) + "</span></span>"
            + '<span class="lib-rail-paper-title">' + esc(s.title || s.citation) + "</span></button>"
            + (st.openPaperIds.length > 1 ? '<button type="button" class="lib-rail-close" data-close-paper="' + esc(s.id) + '" aria-label="Close ' + esc(s._ref || s.id) + '">&times;</button>' : "")
            + "</div>"
            + (isAct && exs.length ? '<div class="lib-rail-outline"><div class="lib-rail-outline-inner">'
                + exs.map(function (e) {
                    var dCls = e.suspect ? "err" : e.effective_status !== "verified" ? "warn" : "spacer";
                    var lbl = L.locHasPage(e.locator, e.page_start) ? e.title : (e.locator || e.title);
                    return '<button type="button" class="lib-outline-item' + (e.slug === st.activeExSlug ? " active" : "") + '" data-ex-click="' + esc(e.slug) + '" data-ex-page="' + (e.page_start || 1) + '" data-ex-mode="reader">'
                      + '<span class="lib-outline-left"><span class="lib-dot ' + dCls + '"></span><span class="truncate">' + esc(lbl) + "</span></span>"
                      + '<span class="mono lib-outline-pg">' + (e.page_start ? ("p." + e.page_start) : "") + "</span></button>";
                  }).join("") + "</div></div>" : "")
            + "</div>";
        }).join("")
      + "</div></nav>";

    var noDocBar = !canDoc
      ? '<div class="lib-nosrc-bar' + (L.isMissingPdf(src) ? " err" : "") + '">'
        + '<span>' + (L.isMissingPdf(src) ? '<strong class="t-err">Local PDF missing.</strong> Download to read side by side.' : 'Citation only (no local PDF or transcript attached).') + "</span>"
        + '<div class="lib-btn-row">'
        + (L.isMissingPdf(src) && !st.readOnly && src.can_hydrate_remote ? '<button type="button" class="ctrl-xs primary" data-hydrate-src="' + esc(src.id) + '">Fetch PDF</button>' : "")
        + ((src.canonical_url || src.url) ? '<a class="ctrl-xs lib-link-ctrl" href="' + esc(src.canonical_url || src.url) + '" target="_blank" rel="noopener">Open online &#8599;</a>' : "")
        + "</div></div>"
      : "";

    var centerHtml = '<div class="lib-center-top">'
      + '<div class="lib-center-top-left">'
      + (st.railCollapsed ? '<button type="button" class="ctrl-xs" data-act="toggle-rail" title="Show sidebar ([)">&#187; Papers ' + st.openPaperIds.length + "</button>" : "")
      + (st.backCrumb ? '<button type="button" class="lib-txt-link live" data-act="use-back-crumb">&larr; Back to ' + esc(st.backCrumb.ref) + "</button>" : "")
      + '<strong class="mono">' + esc(src._ref || src.id) + '</strong>'
      + '<span class="muted">' + verCount + "/" + ordered.length + " verified</span>"
      + "</div>"
      + '<div class="lib-center-top-right">'
      + (ordered.some(function (e) { return L.hasDisplayNotes(src.id, e); }) ? '<button type="button" class="lib-txt-link" data-act="toggle-all-notes">' + (st.notesExpandedAll ? "Collapse notes" : "Expand notes") + "</button>" : "")
      + (!st.readOnly && pend ? '<button type="button" class="lib-txt-link warn" data-open-verify-src="' + esc(src.id) + '">Verify ' + pend + "</button>" : "")
      + (!st.readOnly && effLay === "excerpts" ? '<button type="button" class="ctrl-xs" data-add-ex="' + esc(src.id) + '" data-page="' + (st.activePage || 1) + '">+ Excerpt' + (pdfOk ? (" from p. " + (st.activePage || 1)) : "") + "</button>" : "")
      + "</div></div>"
      + '<div class="lib-pane-scroll" id="lib-reader-scroll">'
      + '<div class="lib-paper-intro" id="vol-' + esc(src.id) + '">'
      + '<h1 class="lib-paper-title">' + esc(src.title || src.citation) + "</h1>"
      + '<div class="lib-paper-meta">'
      + (src.authors ? '<span>' + esc(src.authors) + (src.year ? (" &middot; " + esc(src.year)) : "") + "</span>" : "")
      + '<button type="button" class="lib-rel-btn" data-copy-cite="' + esc(src.cite_key || src.id) + '">\\cite{' + esc(src.cite_key || src.id) + "}</button>"
      + (src.manuscripts && src.manuscripts.length ? '<span>&middot; Manuscript: ' + esc(src.manuscripts.join(", ")) + "</span>" : "")
      + (!st.readOnly ? '<button type="button" class="lib-txt-link" data-act="src-edit-meta" data-sid="' + esc(src.id) + '">Edit metadata</button>' : "")
      + "</div></div>"
      + noDocBar
      + (src.scan_flags.length ? '<div class="lib-reader-alert"><div class="lib-notice-bar err"><span><strong>Scan note:</strong> ' + esc(src.scan_flags.map(function (f) { return f.label; }).join(", ")) + "</span>" + (!st.readOnly ? '<button type="button" class="ctrl-xs err-b" data-confirm-clear-flags="' + esc(src.id) + '">Clear scan note</button>' : "") + "</div></div>" : "")
      + L.renderNotationBlock(src)
      + (ordered.length
          ? ordered.map(function (e) { return L.renderExcerptCard(src, e, "reader"); }).join("")
          : '<div class="lib-empty-state"><strong>No excerpts yet for ' + esc(src._ref || src.id) + '</strong><span>' + (pdfOk ? "Scroll the PDF on the right and click + Excerpt from p. N." : "Pin load-bearing theorems so cards can cite this source.") + "</span>"
            + (!st.readOnly ? '<button type="button" class="ctrl-xs primary" data-add-ex="' + esc(src.id) + '" data-page="' + (st.activePage || 1) + '">+ Add first excerpt</button>' : "") + "</div>")
      + "</div>";

    var rightHtml = canDoc ? L.renderSourceDocumentPane(src, st.activePage, { isVerify: false }) : "";

    return '<div class="lib-workspace-inner">' + leftRail
      + '<div class="lib-split-two" id="lib-split-two" style="--lib-split-pct:' + st.splitPct + '%">'
      + (effLay !== "source" ? '<section class="lib-excerpts-col' + (effLay === "excerpts" ? " full-width" : "") + '" id="lib-excerpts-col">' + centerHtml + "</section>" : "")
      + (effLay === "split" ? '<div class="lib-sash" id="lib-splitter" title="Drag to resize panes"></div>' : "")
      + (effLay !== "excerpts" ? '<aside class="lib-source-col' + (effLay === "source" ? " full-width" : "") + '" id="lib-source-col">' + rightHtml + "</aside>" : "")
      + "</div></div>";
  };

  L.mountReaderDocument = function () {
    var st = L.state;
    if (!st || st.tab !== "reader") return;
    var src = L.findSource(st.activePaperId);
    if (!src || L.effectiveReaderLayout(src) === "excerpts") return;
    if (L.docModeFor(src) !== "scan") return;
    var canvas = L.byId("lib-doc-canvas");
    if (!canvas) return;
    L.mountPdfPageStack(canvas, src, {
      page: st.activePage,
      idPrefix: "pdf-p-",
      stageId: "lib-reader-pdf-stage",
      onVisiblePage: function (vis) {
        if (vis !== st.activePage) {
          st.activePage = vis;
          L.updateReaderLivePageChrome(vis);
        }
      }
    });
  };

  L.updateReaderLivePageChrome = function (pgNum) {
    var st = L.state;
    var src = L.findSource(st.activePaperId);
    var det = src && L.detailCache.get(src.id);
    var maxPg = (det && det.pdf_page_count) || null;
    var pi = L.byId("lib-reader-pg-inp");
    if (pi && document.activeElement !== pi) pi.value = String(pgNum);
    var prev = L.byId("lib-reader-prev-pg");
    if (prev) { prev.setAttribute("data-reader-pg", String(pgNum - 1)); prev.disabled = pgNum <= 1; }
    var next = L.byId("lib-reader-next-pg");
    if (next) { next.setAttribute("data-reader-pg", String(pgNum + 1)); next.disabled = !!(maxPg && pgNum >= maxPg); }
    document.querySelectorAll("[data-live-pg-btn]").forEach(function (btn) {
      btn.setAttribute("data-page", String(pgNum));
      var full = btn.querySelector(".lib-full-lbl"), sh = btn.querySelector(".lib-short-lbl");
      if (full && sh) { full.textContent = "+ Excerpt from p. " + pgNum; sh.textContent = "+ p. " + pgNum; }
    });
  };

  L.scrollReaderDocToPage = function (pgNum) {
    if (!pgNum) return;
    var st = L.state;
    var src = L.findSource(st.activePaperId);
    var canvas = L.byId("lib-doc-canvas");
    if (!canvas || !src) return;
    var target = L.byId("pdf-p-" + pgNum);
    if (target) {
      canvas.querySelectorAll(".is-target").forEach(function (el) { el.classList.remove("is-target"); });
      target.classList.add("is-target");
      canvas._ignoreScrollUntil = Date.now() + 200;
      canvas.scrollTop = Math.max(0, target.offsetTop - 14);
      L.updateReaderLivePageChrome(pgNum);
      return;
    }
    var single = L.byId("lib-reader-pdf-stage");
    if (single) {
      L.swapPdfStage(single, src, pgNum, { dpi: st.hires ? 300 : 150 });
      L.updateReaderLivePageChrome(pgNum);
    }
  };
})();
