(function () {
  "use strict";

  var L = window.Autocrank.lib;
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
        + "<p>Check this statement against the online source or print edition, then mark it verified on the left.</p>"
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
      var pdfHref = L.pdfUrl(src.id, activePg, true);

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
          + (pdfHref ? '<a class="lib-txt-link" href="' + esc(pdfHref) + '" target="_blank" rel="noopener" title="Open original selectable PDF in new tab"><span class="lib-full-lbl">Open PDF &#8599;</span><span class="lib-short-lbl">PDF &#8599;</span></a>' : "")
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
        + (pdfHref ? '<a class="lib-txt-link" id="lib-reader-open-pdf" href="' + esc(pdfHref) + '" target="_blank" rel="noopener" title="Open original selectable PDF in new tab"><span class="lib-full-lbl">Open PDF &#8599;</span><span class="lib-short-lbl">PDF &#8599;</span></a>' : "")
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

  function formatDefaultsMapText(defs) {
    var d = defs || {};
    return Object.keys(d).sort().map(function (k) { return k + " = " + d[k]; }).join("\n");
  }

  function renderScopeMetaHtml(saHtml, saRaw, defs) {
    var d = defs || {};
    var keys = Object.keys(d).sort();
    var hasSa = !!(saRaw && String(saRaw).trim());
    if (!hasSa && !keys.length) return "";
    var out = "";
    if (hasSa) {
      out += '<div class="lib-scope-sa prose">' + (saHtml || esc(saRaw)) + "</div>";
    }
    if (keys.length) {
      out += '<div class="lib-scope-defs">' + keys.map(function (k) {
        return '<span class="lib-scope-pair mono"><code>' + esc(k) + "</code> = " + esc(d[k]) + "</span>";
      }).join("") + "</div>";
    }
    return out;
  }

  L.renderSourceScopeBlock = function (src) {
    if (!src) return "";
    var inner = renderScopeMetaHtml(src.standing_assumptions_html, src.standing_assumptions, src.defaults);
    if (!inner) return "";
    var st = L.state;
    return '<div class="lib-scope-box">'
      + '<div class="lib-scope-head"><span class="mono small muted">Standing setup</span>'
      + (!st.readOnly ? '<button type="button" class="lib-txt-link" data-act="src-edit-scope" data-sid="' + esc(src.id) + '">Edit</button>' : "")
      + "</div>" + inner + "</div>";
  };

  function renderHashBoundaryEditor(src, ex, mode) {
    var st = L.state;
    var k = L.exKey(src.id, ex.slug);
    var draft = (st.activeDraft && st.activeDraft.exKey === k)
      ? st.activeDraft
      : {
          exKey: k, baseSha: ex.raw_sha256, baseHash: ex.body_hash,
          locator: ex.locator || "", pages: ex.pages || (ex.page_start ? String(ex.page_start) : ""),
          stmt: ex.verbatim_text || "", notes: ex.notes_text || "", convs: (ex.conventions || []).slice(),
          standing_assumptions: ex.standing_assumptions || "",
          defaults_text: formatDefaultsMapText(ex.defaults)
        };
    var drifted = draft.baseSha && draft.baseSha !== ex.raw_sha256;
    var isVerify = mode === "verify";
    var actionUrl = "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/edit";
    var canStage = isVerify && L.canStageExcerpt(src, ex).ok;
    var scopeOpen = !!(draft.standing_assumptions || draft.defaults_text);

    var mdEd = window.Autocrank.mdEditor;
    var toolsHtml = mdEd
      ? mdEd.renderToolbarHtml({ tools: ["macro", "slash", "math", "question"] })
      : "";
    return '<form method="post" action="' + esc(actionUrl) + '" data-save-form="1" data-js-submit="1" data-dirty-scope="library" class="lib-inline-ed lib-hash-editor" data-he-mode="' + esc(mode) + '" data-he-exkey="' + esc(k) + '" data-stop="1">'
      + (drifted ? '<div class="lib-notice-bar err"><span><strong>File changed on disk:</strong> Reload to avoid clobbering.</span><button type="button" class="lib-txt-link err" data-reload-draft="' + esc(k) + '">Reload disk</button></div>' : "")
      + '<div class="lib-ed-row-2">'
      + '<div><div class="lib-ed-lbl"><span>Locator</span></div><input class="ctrl-xs" id="lib-he-loc" name="locator" data-draft-field="locator" data-draft-ex="' + esc(k) + '" value="' + esc(draft.locator) + '" /></div>'
      + '<div><div class="lib-ed-lbl"><span>Pages</span></div><input class="ctrl-xs" id="lib-he-pages" name="pages" data-draft-field="pages" data-draft-ex="' + esc(k) + '" value="' + esc(draft.pages) + '" /></div>'
      + "</div>"
      + '<div class="lib-ed-lbl"><span>Statement <span class="' + (ex.effective_status === "verified" ? "t-warn" : "muted") + '">&middot; ' + (ex.effective_status === "verified" ? "Editing requires re-verification" : "Draft") + "</span></span>" + toolsHtml + "</div>"
      + '<textarea class="lib-ed-ta" id="lib-he-stmt" name="verbatim" data-draft-field="stmt" data-draft-ex="' + esc(k) + '">' + esc(draft.stmt) + "</textarea>"
      + '<div class="lib-ed-preview prose" id="lib-he-preview">' + esc(draft.stmt) + "</div>"
      + ((st.snap.conventions && st.snap.conventions.length) ? '<div class="lib-ed-conv-sec" id="lib-he-conv-row">' + L.renderDraftConvsInner(src, k, draft.convs) + "</div>" : "")
      + '<details class="lib-he-scope-det"' + (scopeOpen ? " open" : "") + '>'
      + '<summary class="lib-ed-lbl"><span>Standing setup &amp; defaults <span class="muted">&middot; Hashed into verification receipt</span></span></summary>'
      + '<div class="lib-he-scope-body">'
      + '<label class="small muted">Standing assumptions (KaTeX Markdown)<textarea class="lib-ed-ta sm" id="lib-he-sa" name="standing_assumptions" data-draft-field="standing_assumptions" data-draft-ex="' + esc(k) + '" placeholder="Local hypotheses assumed throughout this theorem…">' + esc(draft.standing_assumptions || "") + "</textarea></label>"
      + '<label class="small muted">Defaults (<code>key = value</code>, one per line)<textarea class="lib-ed-ta sm mono" id="lib-he-defs" name="defaults_text" data-draft-field="defaults_text" data-draft-ex="' + esc(k) + '" placeholder="ring = commutative_unital">' + esc(draft.defaults_text || "") + "</textarea></label>"
      + "</div></details>"
      + '<div class="lib-ed-lbl"><span>Note (safe to edit anytime)</span><span class="t-ok">Does not reset verification</span></div>'
      + '<textarea class="lib-ed-ta sm" id="lib-he-notes" name="notes" data-draft-field="notes" data-draft-ex="' + esc(k) + '" placeholder="Notes, errata, or [? open questions]…">' + esc(draft.notes) + "</textarea>"
      + '<div class="lib-ed-foot"><span class="subtle" id="lib-ed-status">' + (window.Autocrank.dirty ? "Unsaved changes" : "Cmd/Ctrl+Enter saves · Esc cancels") + "</span>"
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
    var exScopeInner = !isFullEdit ? renderScopeMetaHtml(ex.standing_assumptions_html, ex.standing_assumptions, ex.defaults) : "";
    var exScopeHtml = exScopeInner
      ? '<div class="lib-ex-scope"><span class="mono xs muted">Standing setup:</span>' + exScopeInner + "</div>"
      : "";

    var noteHtml = "";
    if (!isFullEdit) {
      if (isNoteEdit) {
        var noteTools = window.Autocrank.mdEditor
          ? window.Autocrank.mdEditor.renderToolbarHtml({ tools: ["link", "spool", "macro", "math", "question"] })
          : "";
        var draftNoteVal = (st.activeDraft && st.activeDraft.exKey === k && typeof st.activeDraft.notes === "string")
          ? st.activeDraft.notes
          : (ex.notes_text || "");
        noteHtml = '<form method="post" action="/library/' + esc(encodeURIComponent(src.id)) + "/e/" + esc(encodeURIComponent(ex.slug)) + '/edit" data-save-form="1" data-js-submit="1" data-dirty-scope="library" class="lib-note-ed" data-note-form="' + esc(k) + '" data-stop="1">'
          + '<div class="lib-ed-lbl"><span>Note <span class="t-ok">&middot; safe to edit anytime</span></span>' + noteTools + "</div>"
          + '<textarea class="lib-ed-ta sm" id="lib-quick-note-ta" name="notes" data-draft-field="notes" data-draft-ex="' + esc(k) + '" placeholder="Notes, errata, or [? open questions]…">' + esc(draftNoteVal) + "</textarea>"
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
    var discChkHtml = (isVerify && !st.readOnly)
      ? '<input type="checkbox" class="lib-chk" data-verify-discard-chk="' + esc(k) + '"' + (st.selectedVerifyDiscard && st.selectedVerifyDiscard.has(k) ? " checked" : "") + ' aria-label="Select excerpt to discard" data-stop="1" />'
      : "";
    return '<article class="lib-ex-row' + borderCls + (isActive ? " active" : "") + '" id="ex-' + esc(src.id + "__" + ex.slug) + '" data-ex-row="' + esc(ex.slug) + '" data-ex-key="' + esc(k) + '" data-ex-page="' + (ex.page_start || 1) + '" data-ex-mode="' + esc(mode) + '">'
      + '<div class="lib-ex-head" data-ex-head-dbl="' + esc(k) + '" title="' + (st.readOnly ? "" : "Double-click header to edit") + '">'
      + '<div class="lib-ex-head-left">'
      + discChkHtml
      + '<span class="lib-ex-loc">' + esc(L.formatExcerptLoc(ex)) + "</span>"
      + '<span class="lib-ex-title">' + esc(ex.title) + "</span>"
      + statusTxt
      + "</div>"
      + '<div class="lib-ex-acts" data-stop="1">' + actsHtml + "</div></div>"
      + bodyHtml + exScopeHtml + noteHtml + changedHtml + erratumHtml + suspectHtml + texHtml + footHtml + depPeekHtml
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
      + (!st.readOnly ? '<button type="button" class="lib-txt-link" data-act="src-edit-scope" data-sid="' + esc(src.id) + '">Standing setup</button>' : "")
      + "</div></div>"
      + noDocBar
      + (src.scan_flags.length ? '<div class="lib-reader-alert"><div class="lib-notice-bar err"><span><strong>Scan note:</strong> ' + esc(src.scan_flags.map(function (f) { return f.label; }).join(", ")) + "</span>" + (!st.readOnly ? '<button type="button" class="ctrl-xs err-b" data-confirm-clear-flags="' + esc(src.id) + '">Clear scan note</button>' : "") + "</div></div>" : "")
      + L.renderSourceScopeBlock(src)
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
    var openPdf = L.byId("lib-reader-open-pdf");
    if (openPdf && src) {
      var openHref = L.pdfUrl(src.id, pgNum, true);
      if (openHref) openPdf.setAttribute("href", openHref);
    }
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

// ---- Verification split view ----
(function () {
  "use strict";

  var L = window.Autocrank.lib;
  if (!L) return;
  var esc = L.esc;

  function renderDiffSidesHtml(td) {
    var lines = td.lines || [];
    var leftParts = [], rightParts = [];
    var i = 0;
    while (i < lines.length && leftParts.length < 18 && rightParts.length < 18) {
      var cur = lines[i];
      if (cur.kind === "eq") {
        var eTxt = esc(cur.text);
        leftParts.push('<div class="lib-td-ln">' + eTxt + "</div>");
        rightParts.push('<div class="lib-td-ln">' + eTxt + "</div>");
        i++;
      } else if (cur.kind === "del" && lines[i + 1] && lines[i + 1].kind === "add") {
        var pair = L.renderWordDiffPair(cur.text, lines[i + 1].text);
        leftParts.push('<div class="lib-td-ln">' + pair.delHtml + "</div>");
        rightParts.push('<div class="lib-td-ln">' + pair.addHtml + "</div>");
        i += 2;
      } else if (cur.kind === "del") {
        leftParts.push('<div class="lib-td-ln"><span class="tok-del">' + esc(cur.text) + "</span></div>");
        i++;
      } else {
        rightParts.push('<div class="lib-td-ln"><span class="tok-ins">' + esc(cur.text) + "</span></div>");
        i++;
      }
    }
    var more = lines.length > 18 ? '<div class="subtle" style="margin-top:4px">+ ' + (lines.length - 18) + " more lines</div>" : "";
    return '<div class="lib-tc-grid">'
      + '<div class="lib-tc-side"><div class="lib-tc-side-head">Your excerpt</div>' + (leftParts.join("") || '<span class="subtle">(empty)</span>') + more + "</div>"
      + '<div class="lib-tc-side"><div class="lib-tc-side-head">arXiv .tex</div>' + (rightParts.join("") || '<span class="subtle">(empty)</span>') + more + "</div>"
      + "</div>";
  }

  L.renderVerifyTexDiffHtml = function (src, ex, td, isActive) {
    if (!td) return "";
    var k = L.exKey(src.id, ex.slug);
    var headCtx = td.env_name + (td.label ? (" · " + td.label) : (" #" + td.env_index));
    var ro = L.state.readOnly;
    var sides = renderDiffSidesHtml(td);

    if (ex.suspect) {
      return '<details class="lib-tex-diff lib-tex-compare" data-stop="1">'
        + '<summary><span class="muted">Matches printed arXiv .tex (suspect flag active)</span><span class="subtle" style="font-size:11.5px">Show diff</span></summary>'
        + sides + "</details>";
    }
    if (td.formatting_only) {
      return '<details class="lib-tex-diff lib-tex-compare" data-stop="1">'
        + '<summary><span class="muted">= Matches arXiv .tex (formatting only)</span><span class="subtle" style="font-size:11.5px">Show diff</span></summary>'
        + sides
        + (!ro ? '<div class="lib-tc-acts"><button type="button" class="ctrl-xs ghost" data-keep-ex="' + esc(k) + '">Keep current</button>'
            + '<button type="button" class="ctrl-xs" data-accept-tex="' + esc(k) + '" data-tex-sel="' + esc(String(td.env_index)) + '">Use arXiv .tex &amp; stage</button></div>' : "")
        + "</details>";
    }
    return '<details class="lib-tex-diff lib-tex-compare" data-substantive="1"' + (isActive ? " open" : "") + ' data-stop="1">'
      + '<summary><span><strong class="t-warn">Differs from arXiv .tex</strong> <span class="muted">(' + esc(headCtx) + (td.is_trusted ? "" : " · non-trusted env") + ')</span></span><span class="subtle" style="font-size:11.5px">Word diff</span></summary>'
      + sides
      + (!ro ? '<div class="lib-tc-acts"><button type="button" class="ctrl-xs ghost" data-keep-ex="' + esc(k) + '">Keep current</button>'
          + '<button type="button" class="ctrl-xs' + (isActive ? " primary" : "") + '" data-accept-tex="' + esc(k) + '" data-tex-sel="' + esc(String(td.env_index)) + '">Use arXiv .tex &amp; stage</button></div>' : "")
      + "</details>";
  };

  L.renderVerifyDiscardBtnHtml = function (cnt, readOnly) {
    if (readOnly || !cnt) return "";
    return '<button type="button" class="ctrl-xs err-b" data-act="bulk-discard-excerpts">Discard selected (' + cnt + ")</button>";
  };

  L.renderVerifyTab = function () {
    var st = L.state;
    var qPapers = L.verifyQueuePapers();
    if (!qPapers.length) {
      return '<div class="lib-empty-state" style="padding-top:96px"><strong>All excerpts verified</strong>'
        + '<span>Every excerpt in this workspace has a signed receipt.</span>'
        + '<div class="lib-btn-row" style="margin-top:6px"><button type="button" class="ctrl-xs" data-lib-tab="sources">Back to Sources</button>'
        + '<button type="button" class="ctrl-xs" data-lib-tab="reader">Open Excerpts</button></div></div>';
    }

    var curPaper = qPapers.find(function (s) { return s.id === st.verifyPaperId; }) || qPapers[0];
    st.verifyPaperId = curPaper.id;
    if (!st.staticExport && !L.detailCache.has(curPaper.id)) L.ensureSourceDetail(curPaper.id);

    var curIdx = qPapers.findIndex(function (s) { return s.id === curPaper.id; });
    var pendAll = L.pendingExs(curPaper);
    var missingPdf = L.isMissingPdf(curPaper);

    var readyList = missingPdf ? [] : pendAll.filter(function (e) { return !e.suspect && !e.is_stub; });
    var blockedList = missingPdf ? pendAll : pendAll.filter(function (e) { return e.suspect || e.is_stub; });
    var ordered = readyList.concat(blockedList);

    var curEx = ordered.find(function (e) { return e.slug === st.verifyExSlug; }) || ordered[0];
    st.verifyExSlug = curEx ? curEx.slug : null;

    var nextUnfinished = qPapers.find(function (s) {
      if (s.id === curPaper.id || L.isMissingPdf(s)) return false;
      return L.pendingExs(s).some(function (e) { return !e.suspect && !e.is_stub && !L.isStagedFresh(s, e); });
    });

    var cleanItems = readyList.filter(function (e) { return L.isCleanStageable(curPaper, e) && !L.isStagedFresh(curPaper, e); });
    var stagedInReady = readyList.filter(function (e) { return L.isStagedFresh(curPaper, e); }).length;
    var leftInReady = readyList.length - stagedInReady;
    var allReadyStaged = readyList.length > 0 && leftInReady === 0;
    var totalStaged = L.getActiveStagedList().length;

    var leftRail = st.railCollapsed ? "" : '<nav class="lib-rail" id="lib-rail" aria-label="Verification queue">'
      + '<div class="lib-rail-top"><strong style="font-size:12px">To verify (' + L.totalPending() + ')</strong>'
      + '<button type="button" class="lib-txt-link" data-act="toggle-rail" aria-label="Hide sidebar" title="Hide sidebar ([)">&#171;</button></div>'
      + '<div class="lib-pane-scroll">'
      + qPapers.map(function (s) {
          var p = L.pendingExs(s);
          var r = L.isMissingPdf(s) ? [] : p.filter(function (e) { return !e.suspect && !e.is_stub; });
          var isAct = s.id === curPaper.id;
          var stCnt = r.filter(function (e) { return L.isStagedFresh(s, e); }).length;
          var allQueued = r.length > 0 && stCnt === r.length;
          var blocks = L.uniqueCitedCards(p).length;
          var hasErr = L.isMissingPdf(s) || p.some(function (e) { return e.suspect || L.isReceiptBroken(e.effective_status); });
          var cntLbl = L.isMissingPdf(s) ? "no PDF" : (r.length ? (stCnt + "/" + r.length) : "blocked");
          return '<div class="lib-rail-group' + (isAct ? " active" : "") + '">'
            + '<div class="lib-rail-paper"><button type="button" class="lib-rail-paper-btn" data-vpaper="' + esc(s.id) + '">'
            + '<span class="lib-rail-paper-top"><span class="lib-rail-paper-ref"><span class="lib-dot ' + (allQueued ? "live" : hasErr ? "err" : "warn") + '"></span>' + esc(s._ref || s.id) + "</span>"
            + '<span class="lib-rail-paper-cnt mono ' + (L.isMissingPdf(s) ? "t-err" : allQueued ? "t-live" : "") + '">' + esc(cntLbl) + "</span></span>"
            + '<span class="lib-rail-paper-sub"><span class="lib-rail-paper-title">' + esc(s.title || s.citation) + "</span>"
            + (blocks >= 2 ? '<span class="mono t-warn" style="font-size:10.5px;flex:0 0 auto">blocks ' + blocks + " cards</span>" : "") + "</span>"
            + "</button></div>"
            + (isAct ? '<div class="lib-rail-outline"><div class="lib-rail-outline-inner">'
                + ordered.map(function (e) {
                    var isSt = L.isStagedFresh(s, e);
                    var lbl = L.locHasPage(e.locator, e.page_start) ? e.title : (e.locator || e.title);
                    var dCls = isSt ? "spacer" : (e.suspect || L.isMissingPdf(s)) ? "err" : "warn";
                    return '<button type="button" class="lib-outline-item' + (curEx && e.slug === curEx.slug ? " active" : "") + '" data-ex-click="' + esc(e.slug) + '" data-ex-page="' + (e.page_start || 1) + '" data-ex-mode="verify">'
                      + '<span class="lib-outline-left"><span class="lib-dot ' + dCls + '"></span><span class="truncate">' + esc(lbl) + "</span></span>"
                      + '<span class="mono lib-outline-pg ' + (isSt ? "t-live" : "subtle") + '">' + (isSt ? "queued" : e.page_start ? ("p." + e.page_start) : "") + "</span></button>";
                  }).join("") + "</div></div>" : "")
            + "</div>";
        }).join("")
      + "</div></nav>";

    var blockedHead = missingPdf
      ? ("Blocked: missing PDF (" + blockedList.length + ")")
      : ("Blocked: suspect or stub (" + blockedList.length + ")");
    var blockedHint = missingPdf ? "Fetch PDF before verifying" : "Resolve flag, edit stub, or audit as claim";

    var leftPane = '<div class="lib-center-top">'
      + '<div class="lib-center-top-left">'
      + (st.railCollapsed ? '<button type="button" class="ctrl-xs" data-act="toggle-rail" title="Show queue ([)">&#187; Queue ' + qPapers.length + "</button>" : "")
      + '<strong class="mono">' + esc(curPaper._ref || curPaper.id) + '</strong>'
      + '<span class="muted truncate lib-center-paper-title">' + esc(curPaper.title || curPaper.citation) + "</span></div>"
      + '<div class="lib-center-top-right">'
      + '<button type="button" class="lib-txt-link" data-open-reader="' + esc(curPaper.id) + '" data-slug="' + esc(curEx ? curEx.slug : "") + '" data-pg="' + (st.verifyViewPage || (curEx && curEx.page_start) || "") + '">Excerpts</button>'
      + "</div></div>"
      + '<div class="lib-pane-scroll" id="lib-verify-scroll">'
      + L.renderNotationBlock(curPaper)
      + (curPaper.scan_flags.length ? '<div class="lib-reader-alert"><div class="lib-notice-bar"><span><strong>Scan note:</strong> ' + esc(curPaper.scan_flags.map(function (f) { return f.label; }).join(", ")) + "</span>" + (!st.readOnly ? '<button type="button" class="ctrl-xs warn-b" data-confirm-clear-flags="' + esc(curPaper.id) + '">Clear scan note</button>' : "") + "</div></div>" : "")
      + (allReadyStaged ? '<div class="lib-reader-alert"><div class="lib-notice-bar calm" style="border-left-color:var(--primary)"><span class="t-live">All ready excerpts in ' + esc(curPaper._ref || curPaper.id) + " are queued.</span>"
          + (nextUnfinished ? '<button type="button" class="ctrl-xs primary" data-vpaper="' + esc(nextUnfinished.id) + '">Next source: ' + esc(nextUnfinished._ref || nextUnfinished.id) + " &rarr;</button>"
            : '<button type="button" class="ctrl-xs primary" data-act="open-precommit">Review &amp; sign &rarr;</button>') + "</div></div>" : "")
      + (readyList.length ? '<div class="lib-vq-head"><span>Ready to verify (' + leftInReady + " left" + (stagedInReady ? (" &middot; " + stagedInReady + " queued") : "") + ")</span>"
          + '<span class="lib-btn-row">'
          + (!st.readOnly && cleanItems.length >= 2 ? '<button type="button" class="ctrl-xs" data-act="stage-paper" data-sid="' + esc(curPaper.id) + '">Stage ' + cleanItems.length + " ready</button>" : "")
          + '<span class="subtle" style="font-weight:400">Space: stage &middot; j/k: move &middot; &larr;/&rarr;: page</span></span></div>'
          + readyList.map(function (e) { return L.renderExcerptCard(curPaper, e, "verify"); }).join("") : "")
      + (blockedList.length ? '<div class="lib-vq-head is-blocked"><span class="t-err">' + esc(blockedHead) + '</span><span class="subtle" style="font-weight:400">' + esc(blockedHint) + "</span></div>"
          + blockedList.map(function (e) { return L.renderExcerptCard(curPaper, e, "verify"); }).join("") : "")
      + "</div>";

    var activePg = st.verifyViewPage || (curEx && curEx.page_start) || 1;
    var rightPane = L.renderSourceDocumentPane(curPaper, activePg, { isVerify: true, verifyEx: curEx });

    var discardCnt = st.selectedVerifyDiscard ? st.selectedVerifyDiscard.size : 0;
    var footerHtml = '<div class="lib-verify-foot">'
      + '<div class="lib-verify-foot-left">'
      + "<span>" + totalStaged + " of " + L.totalPending() + " selected &middot; Source " + (curIdx + 1) + " of " + qPapers.length + "</span>"
      + (nextUnfinished ? '<button type="button" class="lib-txt-link live" data-vpaper="' + esc(nextUnfinished.id) + '">Next source: ' + esc(nextUnfinished._ref || nextUnfinished.id) + " &rarr;</button>"
          : (totalStaged > 0 ? '<button type="button" class="lib-txt-link live" data-act="open-precommit">All sources reviewed &middot; Sign selected &rarr;</button>' : ""))
      + "</div>"
      + '<div class="lib-btn-row">'
      + '<span id="lib-verify-discard-slot">' + L.renderVerifyDiscardBtnHtml(discardCnt, st.readOnly) + "</span>"
      + (totalStaged ? '<button type="button" class="ctrl-xs ghost" data-act="clear-staged">Unstage all</button>' : "")
      + (!st.readOnly ? '<button type="button" class="ctrl-sm primary" id="lib-verify-commit-btn"' + (totalStaged ? "" : " disabled") + ' data-act="open-precommit">Sign selected (' + totalStaged + ")</button>" : "")
      + "</div></div>";

    return '<div class="lib-workspace-col"><div class="lib-workspace-inner">' + leftRail
      + '<div class="lib-split-two" id="lib-split-two" style="--lib-split-pct:' + st.splitPct + '%">'
      + '<section class="lib-excerpts-col" id="lib-excerpts-col">' + leftPane + "</section>"
      + '<div class="lib-sash" id="lib-splitter" title="Drag to resize panes"></div>'
      + '<aside class="lib-source-col" id="lib-source-col">' + rightPane + "</aside>"
      + "</div></div>" + footerHtml + "</div>";
  };

  L.mountVerifyWitness = function () {
    var st = L.state;
    if (!st || st.tab !== "verify") return;
    var src = L.findSource(st.verifyPaperId);
    var stage = L.byId("lib-verify-pdf-stage");
    if (!src || !stage || !src.has_pdf) return;
    var ex = src.excerpts.find(function (e) { return e.slug === st.verifyExSlug; });
    var pg = st.verifyViewPage || (ex && ex.page_start) || 1;
    L.swapPdfStage(stage, src, pg, { dpi: st.hires ? 300 : 150 });
  };

  L.stageAndAdvance = function (key) {
    var st = L.state;
    var found = L.findExcerptByKey(key);
    if (!found) return;
    var src = found.src, ex = found.ex;
    var chk = L.canStageExcerpt(src, ex);
    if (!chk.ok) { L.showToast(chk.reason); return; }
    if (!L.isStagedFresh(src, ex) && L.hasSubstantiveTexDiff(src.id, ex.slug)) {
      L.showToast("Resolve the arXiv .tex diff first (Use arXiv .tex or Keep current)");
      return;
    }
    if (L.isStagedFresh(src, ex)) {
      st.stagedMap.delete(key);
      st.expandedStaged.delete(key);
    } else {
      st.stagedMap.set(key, { body_hash: ex.body_hash, raw_sha256: ex.raw_sha256, action: "verify" });
      st.expandedStaged.delete(key);
      if (st.selectedVerifyDiscard) st.selectedVerifyDiscard.delete(key);
      var ready = L.pendingExs(src).filter(function (e) { return !e.suspect && !e.is_stub; });
      var next = ready.find(function (e) { return !L.isStagedFresh(src, e); });
      if (next) { st.verifyExSlug = next.slug; st.verifyViewPage = null; }
    }
    L.renderAll({ preserveScroll: true, skipUrl: true });
    var row = document.querySelector('[data-ex-row="' + CSS.escape(st.verifyExSlug || "") + '"]');
    if (row) row.scrollIntoView({ behavior: "smooth", block: "nearest" });
  };

  L.handleVerifyKeydown = function (ev) {
    var st = L.state;
    var curPaper = L.findSource(st.verifyPaperId);
    if (!curPaper) return;
    var missing = L.isMissingPdf(curPaper);
    var pend = L.pendingExs(curPaper);
    var ordered = (missing ? [] : pend.filter(function (e) { return !e.suspect && !e.is_stub; }))
      .concat(missing ? pend : pend.filter(function (e) { return e.suspect || e.is_stub; }));
    if (!ordered.length) return;
    var idx = Math.max(0, ordered.findIndex(function (e) { return e.slug === st.verifyExSlug; }));
    var curEx = ordered[idx];

    if (ev.key === "j" || ev.key === "k") {
      ev.preventDefault();
      var ni = ev.key === "j" ? Math.min(ordered.length - 1, idx + 1) : Math.max(0, idx - 1);
      var row = document.querySelector('[data-ex-row="' + CSS.escape(ordered[ni].slug) + '"]');
      if (row) { row.click(); row.scrollIntoView({ block: "nearest" }); }
    } else if (ev.key === " " && curEx) {
      var targetTag = (ev.target && ev.target.tagName || "").toUpperCase();
      if (targetTag === "BUTTON" || targetTag === "A" || targetTag === "SUMMARY"
          || (ev.target && ev.target.closest && ev.target.closest("button, a, summary, [role='button']"))) {
        return;
      }
      ev.preventDefault();
      L.stageAndAdvance(L.exKey(curPaper.id, curEx.slug));
    } else if ((ev.key === "ArrowLeft" || ev.key === "ArrowRight") && curPaper.has_pdf) {
      ev.preventDefault();
      var det = L.detailCache.get(curPaper.id);
      var maxPg = (det && det.pdf_page_count) || 5000;
      var curPg = st.verifyViewPage || (curEx && curEx.page_start) || 1;
      var nextPg = Math.max(1, Math.min(maxPg, curPg + (ev.key === "ArrowRight" ? 1 : -1)));
      st.verifyViewPage = nextPg;
      var sc = L.byId("lib-source-col");
      if (sc) {
        sc.innerHTML = L.renderSourceDocumentPane(curPaper, nextPg, { isVerify: true, verifyEx: curEx });
        L.mountVerifyWitness();
      }
    } else if ((ev.key === "u" || ev.key === "U") && curEx && st.verifyViewPage && st.verifyViewPage !== (curEx.page_start || 1)) {
      ev.preventDefault();
      L.updateExcerptPage(curPaper.id, curEx.slug, st.verifyViewPage);
    }
  };
})();

// ---- Library modals & mutation dialogs ----
(function () {
  "use strict";

  var L = window.Autocrank.lib;
  if (!L) return;
  var esc = L.esc;
  var dom = window.Autocrank.dom || {};
  var triggerStack = [];
  var genericModalSeq = 0;
  var batchCommitBusy = false;

  function restoreLastTriggerFocus() {
    while (triggerStack.length) {
      var prev = triggerStack.pop();
      if (prev && document.contains(prev)) { try { prev.focus(); } catch (_) {} return; }
    }
  }

  function bindOneDialog(dlg) {
    if (!dlg || !dom.bindDialog) return;
    dom.bindDialog(dlg, {
      onBackdropClose: function () {
        if (dlg.id === "lib-full-modal") L.closeFullSourceModal();
        else closeDialogEl(dlg);
      },
      onClose: function () {
        if (dlg.id === "lib-full-modal" && L.state) L.state.fullModal = null;
        if (dlg.id === "lib-modal") {
          genericModalSeq += 1;
          destroyModalMdEditor();
        }
        restoreLastTriggerFocus();
      }
    });
  }

  function openDialogEl(dlg) {
    if (!dlg) return;
    bindOneDialog(dlg);
    if (dlg.id === "lib-modal") genericModalSeq += 1;
    if (document.activeElement && document.activeElement !== document.body) triggerStack.push(document.activeElement);
    if (typeof dlg.showModal === "function") { if (!dlg.open) dlg.showModal(); }
    else dlg.setAttribute("open", "");
  }

  function closeDialogEl(dlg) {
    if (!dlg) return;
    if (typeof dlg.close === "function" && dlg.open) {
      dlg.close();
      return;
    }
    dlg.removeAttribute("open");
    restoreLastTriggerFocus();
  }

  L.isAnyDialogOpen = function () { return !!document.querySelector("dialog[open]"); };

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
    var pdfHref = L.pdfUrl(src.id, curPg, true);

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
      + (pdfHref ? '<a class="ctrl-xs ghost lib-link-ctrl" id="lib-qv-newtab" href="' + esc(pdfHref) + '" target="_blank" rel="noopener" title="Open original selectable PDF in new tab">Open PDF &#8599;</a>' : "")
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
      var nt = L.byId("lib-qv-newtab"); if (nt) nt.setAttribute("href", L.pdfUrl(src.id, vis, true) || "#");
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
    destroyModalMdEditor();
    dlg.innerHTML = '<div class="lib-add-dialog-head">'
      + '<div class="lib-dlg-title-row"><h2 id="lib-modal-title">' + esc(title) + "</h2>" + (subHtml || "") + "</div>"
      + '<button type="button" class="ctrl-xs ghost" id="lib-modal-close" aria-label="Close">&times;</button></div>'
      + '<div class="lib-add-dialog-body" id="lib-modal-body">' + bodyHtml + "</div>"
      + (footHtml ? '<div class="lib-modal-foot" id="lib-modal-foot">' + footHtml + "</div>" : "");
    L.renderMath(dlg);
    var cl = L.byId("lib-modal-close");
    if (cl) cl.onclick = L.closeGenericModal;
    dlg.addEventListener("close", destroyModalMdEditor, { once: true });
    if (typeof onBind === "function") onBind(dlg);
    openDialogEl(dlg);
  };
  var inlineMdScope = null;
  var modalMdScope = null;

  function getLibWikiItems(q) {
    var st = L.state;
    if (!st || !st.snap || !Array.isArray(st.snap.sources)) return [];
    var items = [];
    for (var i = 0; i < st.snap.sources.length; i++) {
      var s = st.snap.sources[i];
      var exs = s.excerpts || [];
      for (var j = 0; j < exs.length; j++) {
        var ex = exs[j];
        var ref = s.id + "#" + ex.slug;
        var hay = (ref + " " + (ex.title || "") + " " + (ex.locator || "")).toLowerCase();
        if (!q || hay.indexOf(q) !== -1) {
          items.push({ lead: ref, sub: ex.title || ex.locator || "", key: ex.suspect ? "SUSP" : "SRC", insert: ref + "]]", dedupClose: "]]" });
        }
      }
    }
    return items;
  }

  L.destroyMdEditor = function () {
    if (inlineMdScope) {
      try { inlineMdScope.destroy(); } catch (_) {}
      inlineMdScope = null;
    }
  };

  L.mountMdEditor = function (host) {
    L.destroyMdEditor();
    var mdEd = window.Autocrank.mdEditor;
    if (!host || !mdEd) return;
    var form = host.querySelector("form.lib-hash-editor, form.lib-note-ed");
    if (!form) return;
    inlineMdScope = mdEd.mount(form, {
      selector: "textarea.lib-ed-ta",
      defaultSelector: "#lib-he-stmt, #lib-quick-note-ta",
      autoHeight: true,
      ac: {
        wikiHeader: "EXCERPTS ([[source#slug]])",
        getWikiItems: getLibWikiItems
      }
    });
  };

  function destroyModalMdEditor() {
    if (modalMdScope) {
      try { modalMdScope.destroy(); } catch (_) {}
      modalMdScope = null;
    }
  }

  L.closeGenericModal = function () { destroyModalMdEditor(); closeDialogEl(L.byId("lib-modal")); };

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
    if (batchCommitBusy) return;
    var st = L.state;
    var staged = L.getActiveStagedList();
    if (!staged.length) return;
    batchCommitBusy = true;
    var myModalSeq = genericModalSeq;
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
      batchCommitBusy = false;
      var sameModal = myModalSeq === genericModalSeq;
      if (res.ok && res.body && res.body.ok) {
        staged.forEach(function (it) {
          var k = L.exKey(it.src.id, it.ex.slug);
          st.stagedMap.delete(k);
        });
        if (sameModal) L.closeGenericModal();
        var n = (res.body.verified && res.body.verified.length) || staged.length;
        L.showToast("Signed " + L.plural(n, "receipt", "receipts"));
        L.fetchSnapshotState({ force: true });
      } else if (res.status === 409 && res.body && Array.isArray(res.body.drifted)) {
        var drifted = res.body.drifted;
        L.fetchSnapshotState({ force: true }).then(function () {
          if (myModalSeq === genericModalSeq) L.openPreCommitModal(drifted);
        });
      } else if (sameModal) {
        if (errBox) { errBox.hidden = false; errBox.textContent = (res.body && res.body.error) || "Verification commit failed."; }
        if (btn) { btn.disabled = false; btn.textContent = "Retry sign"; }
      }
    }).catch(function () {
      batchCommitBusy = false;
      if (myModalSeq !== genericModalSeq) return;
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

  function bindAjaxForm(form, opts) {
    if (!form) return;
    var o = opts || {};
    var onSubmit = function (ev) {
      ev.preventDefault();
      var eb = o.errEl || form.querySelector("[data-dlg-err]");
      if (eb) { eb.hidden = true; eb.textContent = ""; }
      var sub = o.submitEl || form.querySelector('button[type="submit"]');
      var origLbl = sub ? sub.textContent : "";
      if (sub) { sub.disabled = true; if (o.busyLabel) sub.textContent = o.busyLabel; }
      var fd = new FormData(form);
      var params = { csrf: dom.csrf(), t: (L.state && L.state.activeThread) || "" };
      fd.forEach(function (v, k) { params[k] = String(v); });
      if (typeof o.beforeSubmit === "function") o.beforeSubmit(params);
      var postUrl = o.url || form.getAttribute("action");
      var showErr = function (msg) {
        if (eb) { eb.hidden = false; eb.textContent = msg; }
        else L.showToast(msg);
      };
      dom.postForm(postUrl, params, { headers: { "Accept": "application/json" } }).then(function (res) {
        var body = res.data || {};
        if (res.ok && body.ok !== false) {
          if (sub && o.restoreOnSuccess !== false) { sub.disabled = false; sub.textContent = origLbl; }
          if (typeof o.closeFn === "function") o.closeFn();
          if (typeof o.onSuccess === "function") {
            o.onSuccess(body);
          } else {
            L.showToast(body.message || o.okMsg || "Saved");
            L.fetchSnapshotState({ force: true });
          }
        } else {
          if (sub) { sub.disabled = false; sub.textContent = origLbl; }
          showErr(res.error || body.error || o.failMsg || "Request failed");
        }
      }).catch(function () {
        if (sub) { sub.disabled = false; sub.textContent = origLbl; }
        showErr(o.netMsg || "Network error");
      });
    };
    if (o.replaceHandler) form.onsubmit = onSubmit;
    else form.addEventListener("submit", onSubmit);
  }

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
      var form = L.byId("lib-new-ex-form");
      destroyModalMdEditor();
      if (form && window.Autocrank.mdEditor) {
        modalMdScope = window.Autocrank.mdEditor.mount(form, {
          selector: "#lib-nex-body, #lib-nex-note",
          defaultSelector: "#lib-nex-body",
          autoHeight: true,
          ac: {
            wikiHeader: "EXCERPTS ([[source#slug]])",
            getWikiItems: getLibWikiItems
          }
        });
      }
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
        if (modalMdScope) modalMdScope.syncAll();
      };
      if (form) bindAjaxForm(form, {
        replaceHandler: true,
        url: "/library/" + encodeURIComponent(sid) + "/excerpts/new",
        submitEl: L.byId("lib-nex-submit"),
        errEl: L.byId("lib-nex-err"),
        closeFn: L.closeGenericModal,
        restoreOnSuccess: false,
        failMsg: "Failed to add excerpt.",
        netMsg: "Network error while adding excerpt.",
        beforeSubmit: function (params) { if (pgVal) params.page_start = pgVal; },
        onSuccess: function (body) {
          if (body.excerpt) st.activeExSlug = body.excerpt;
          L.showToast("Added excerpt");
          L.fetchSnapshotState({ force: true });
        }
      });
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
      if (form) bindAjaxForm(form, {
        replaceHandler: true,
        url: "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/audit",
        submitEl: L.byId("lib-aud-submit"),
        errEl: L.byId("lib-aud-err"),
        closeFn: L.closeGenericModal,
        restoreOnSuccess: false,
        failMsg: "Failed to create audit claim.",
        netMsg: "Network error while creating audit claim.",
        onSuccess: function (body) {
          L.showToast(body.message || ("Created audit claim " + (body.card || "")));
          L.fetchSnapshotState({ force: true });
        }
      });
    });
  };

  /* ---------- Source Standing Setup Modal ---------- */
  L.openSourceScopeModal = function (sid) {
    var src = L.findSource(sid);
    if (!src) return;
    var defsTxt = formatDefaultsMapText(src.defaults);
    var body = '<form id="lib-src-scope-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="small muted">Standing assumptions and defaults on <code>' + esc(src.id) + '</code> enter the hashes of cards citing this source and appear in blind referee prompts.</div>'
      + '<label>Standing assumptions (KaTeX Markdown)<textarea class="lib-ed-ta" id="lib-src-scope-sa" name="standing_assumptions" rows="3" placeholder="e.g. All varieties are over an algebraically closed field of characteristic 0.">' + esc(src.standing_assumptions || "") + "</textarea></label>"
      + '<label>Defaults (<code>key = value</code>, one per line)<textarea class="lib-ed-ta sm mono" id="lib-src-scope-defs" name="defaults_text" rows="3" placeholder="ring = commutative_unital&#10;frobenius = geometric">' + esc(defsTxt) + "</textarea></label>"
      + '<div id="lib-src-scope-err" class="alert error" hidden></div></form>';
    var foot = '<span></span><div class="lib-btn-row"><button type="button" class="ctrl-sm ghost" id="lib-src-scope-cancel">Cancel</button>'
      + '<button type="submit" form="lib-src-scope-form" class="ctrl-sm primary" id="lib-src-scope-submit">Save standing setup</button></div>';

    L.openGenericModal("Source standing setup", '<code class="mono small muted">' + esc(src.id) + "</code>", body, foot, function () {
      var cBtn = L.byId("lib-src-scope-cancel"); if (cBtn) cBtn.onclick = L.closeGenericModal;
      destroyModalMdEditor();
      var saEl = L.byId("lib-src-scope-sa");
      if (saEl && window.Autocrank.mdEditor) {
        modalMdScope = window.Autocrank.mdEditor.mount(saEl, { autoHeight: true, ac: { slash: false, macros: true } });
      }
      var form = L.byId("lib-src-scope-form");
      if (form) form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = L.byId("lib-src-scope-submit"); if (sub) sub.disabled = true;
        var eb = L.byId("lib-src-scope-err"); if (eb) eb.hidden = true;
        dom.postJson("/library/" + encodeURIComponent(src.id) + "/scope", {
          standing_assumptions: (L.byId("lib-src-scope-sa") || {}).value || "",
          defaults_text: (L.byId("lib-src-scope-defs") || {}).value || ""
        }).then(function (res) {
          if (res.ok && res.body && res.body.ok) {
            L.closeGenericModal();
            L.showToast(res.body.msg || "Saved source standing setup");
            L.fetchSnapshotState({ force: true });
          } else {
            if (eb) { eb.hidden = false; eb.textContent = (res.body && res.body.error) || res.error || "Failed to save standing setup."; }
            if (sub) sub.disabled = false;
          }
        }).catch(function () {
          if (eb) { eb.hidden = false; eb.textContent = "Network error while saving standing setup."; }
          if (sub) sub.disabled = false;
        });
      };
    });
  };

  L.syncVerifyDiscardDomInPlace = function () {
    var st = L.state;
    if (!st) return;
    var slot = L.byId("lib-verify-discard-slot");
    if (slot) slot.innerHTML = L.renderVerifyDiscardBtnHtml(st.selectedVerifyDiscard ? st.selectedVerifyDiscard.size : 0, st.readOnly);
  };

  /* ---------- Bulk Sources Fetch & Bulk Remove / Discard Modal ---------- */
  L.bulkFetchSelectedSources = function () {
    var st = L.state;
    if (!st || st.readOnly || st.bulkBusy) return;
    var targets = Array.from(st.selectedSources).map(L.findSource).filter(function (s) {
      return s && L.isMissingPdf(s) && s.can_hydrate_remote;
    });
    if (!targets.length) {
      L.showToast("No selected sources have a remote PDF to fetch");
      return;
    }
    st.bulkBusy = true;
    if (typeof L.syncSelectionDomInPlace === "function") L.syncSelectionDomInPlace();
    var fetched = 0, failed = 0, idx = 0;
    function next() {
      if (idx >= targets.length) {
        st.bulkBusy = false;
        if (typeof L.syncSelectionDomInPlace === "function") L.syncSelectionDomInPlace();
        L.fetchSnapshotState({ force: true });
        var msg = "Fetched " + L.plural(fetched, "PDF", "PDFs") + (failed ? (" (" + failed + " failed)") : "");
        L.showToast(msg);
        return;
      }
      var src = targets[idx++];
      L.showToast("Fetching PDF " + idx + "/" + targets.length + ": " + (src._ref || src.id));
      dom.postJson("/library/" + encodeURIComponent(src.id) + "/hydrate", {}).then(function (res) {
        if (res.ok && res.body && res.body.ok) {
          fetched++;
          st.selectedSources.delete(src.id);
        } else {
          failed++;
        }
        next();
      }).catch(function () {
        failed++;
        next();
      });
    }
    next();
  };

  L.openBulkRemoveModal = function (kind) {
    var st = L.state;
    if (!st || st.readOnly) return;
    var isSources = kind === "sources";
    var targets = isSources ? Array.from(st.selectedSources) : Array.from(st.selectedVerifyDiscard || []);
    if (!targets.length) return;
    var allowVerified = isSources;
    var title = isSources ? "Remove selected sources" : "Discard selected excerpts";
    var unitSing = isSources ? "source" : "excerpt";
    var unitPlur = isSources ? "sources" : "excerpts";

    dom.postJson("/api/library/remove", {
      targets: targets,
      dry_run: true,
      allow_verified: allowVerified
    }).then(function (res) {
      if (!res.ok || !res.body || !res.body.ok) {
        L.showToast((res.body && res.body.error) || res.error || "Failed to inspect selected items");
        return;
      }
      var removable = Array.isArray(res.body.removed) ? res.body.removed : [];
      var blocked = Array.isArray(res.body.blocked) ? res.body.blocked : [];
      var verExCount = res.body.verified_excerpts || 0;

      var fmtTarget = function (t) {
        if (isSources) {
          var s = L.findSource(t);
          return s ? ('<strong class="mono">' + esc(s._ref || s.id) + "</strong> " + esc(s.title || s.citation)) : ('<code class="mono">' + esc(t) + "</code>");
        }
        var found = L.findExcerptByKey(t);
        return found
          ? ('<strong class="mono">' + esc(found.src._ref || found.src.id) + " " + esc(L.formatExcerptLoc(found.ex)) + "</strong> " + esc(found.ex.title))
          : ('<code class="mono">' + esc(t) + "</code>");
      };

      var parts = ['<div class="form-stack">'];
      if (removable.length) {
        parts.push('<div class="small">Ready to ' + (isSources ? "remove " : "discard ") + '<strong>' + L.plural(removable.length, unitSing, unitPlur) + "</strong> from disk:</div>");
        parts.push('<table class="lib-kbd-table"><tbody>' + removable.map(function (t) {
          return "<tr><td>" + fmtTarget(t) + "</td></tr>";
        }).join("") + "</tbody></table>");
        if (isSources && verExCount > 0) {
          parts.push('<div class="alert warn">Includes ' + L.plural(verExCount, "verified excerpt", "verified excerpts") + " inside unreferenced sources.</div>");
        }
      } else {
        parts.push('<div class="alert warn">None of the selected ' + unitPlur + " can be removed safely.</div>");
      }
      if (blocked.length) {
        parts.push('<div class="small muted">Skipped (' + blocked.length + " protected or referenced):</div>");
        parts.push('<table class="lib-kbd-table"><tbody>' + blocked.map(function (b) {
          return "<tr><td>" + fmtTarget(b.target) + '<div class="small muted">' + esc(b.reason) + "</div></td></tr>";
        }).join("") + "</tbody></table>");
      }
      parts.push('<div id="lib-bulk-rm-err" class="alert error" hidden></div></div>');

      var actionLabel = isSources
        ? ("Remove " + L.plural(removable.length, "source", "sources"))
        : ("Discard " + L.plural(removable.length, "excerpt", "excerpts"));
      var foot = '<span></span><div class="lib-btn-row"><button type="button" class="ctrl-sm ghost" id="lib-bulk-rm-cancel">Cancel</button>'
        + '<button type="button" class="ctrl-sm err-b" id="lib-bulk-rm-confirm"' + (removable.length ? "" : " disabled") + ">" + esc(actionLabel) + "</button></div>";

      L.openGenericModal(title, '<span class="mono small muted">' + targets.length + " selected</span>", parts.join(""), foot, function () {
        var cBtn = L.byId("lib-bulk-rm-cancel"); if (cBtn) cBtn.onclick = L.closeGenericModal;
        var okBtn = L.byId("lib-bulk-rm-confirm");
        if (okBtn) okBtn.onclick = function () {
          if (!removable.length) return;
          okBtn.disabled = true;
          var eb = L.byId("lib-bulk-rm-err"); if (eb) eb.hidden = true;
          dom.postJson("/api/library/remove", {
            targets: removable,
            dry_run: false,
            allow_verified: allowVerified
          }).then(function (r2) {
            if (r2.ok && r2.body && r2.body.ok) {
              var done = Array.isArray(r2.body.removed) ? r2.body.removed : [];
              var skipped = Array.isArray(r2.body.blocked) ? r2.body.blocked.length : 0;
              done.forEach(function (t) {
                if (isSources) {
                  st.selectedSources.delete(t);
                  st.openPaperIds = st.openPaperIds.filter(function (id) { return id !== t; });
                  if (st.previewSourceId === t) st.previewSourceId = null;
                  if (st.activePaperId === t) st.activePaperId = null;
                  if (st.verifyPaperId === t) st.verifyPaperId = null;
                  Array.from(st.stagedMap.keys()).forEach(function (k) { if (k.indexOf(t + "#") === 0) st.stagedMap.delete(k); });
                  if (st.selectedVerifyDiscard) {
                    Array.from(st.selectedVerifyDiscard).forEach(function (k) { if (k.indexOf(t + "#") === 0) st.selectedVerifyDiscard.delete(k); });
                  }
                } else {
                  if (st.selectedVerifyDiscard) st.selectedVerifyDiscard.delete(t);
                  st.stagedMap.delete(t);
                }
              });
              if (isSources) L.saveOpenPapers();
              L.closeGenericModal();
              L.fetchSnapshotState({ force: true });
              var msg = (isSources ? "Removed " : "Discarded ") + L.plural(done.length, unitSing, unitPlur) + (skipped ? (" (" + skipped + " skipped)") : "");
              L.showToast(msg);
            } else {
              if (eb) { eb.hidden = false; eb.textContent = (r2.body && r2.body.error) || r2.error || "Failed to remove selected items."; }
              okBtn.disabled = false;
            }
          }).catch(function () {
            if (eb) { eb.hidden = false; eb.textContent = "Network error while removing selected items."; }
            okBtn.disabled = false;
          });
        };
      });
    }).catch(function () {
      L.showToast("Network error while inspecting selected items");
    });
  };

  /* ---------- Keyboard Shortcuts Modal ---------- */
  L.openShortcutsModal = function () {
    var rows = [
      ["1 / 2 / 3 / 4", "Switch between Sources, Excerpts, Verify, and Spools"],
      ["/", "Focus search in current tab"],
      ["[", "Collapse or expand left rail in Excerpts / Verify"],
      ["p", "Focus Jump to source in Excerpts rail"],
      ["j / k", "Move down / up in Sources, Verify, or Spools"],
      ["Alt+← / Alt+→", "Step Back / Forward along Spools reading trail"],
      ["Space", "Stage active excerpt in Verify"],
      ["← / →", "Step PDF page in Verify (or Quick-View PDF)"],
      ["u", "Set excerpt page to currently viewed page in Verify"],
      ["Cmd/Ctrl+Enter", "Save active editor or open Review & sign"],
      ["Esc", "Close dialog, popover, inline peeks, editor, or preview"]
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
    var activeTab = tab || "quick";
    var tabsBar = dlg.querySelector(".lib-dialog-tabs");
    if (tabsBar) tabsBar.hidden = activeTab === "spool";
    dlg.querySelectorAll("[data-lib-add-tab]").forEach(function (b) {
      var on = b.getAttribute("data-lib-add-tab") === activeTab;
      b.classList.toggle("active", on); b.setAttribute("aria-selected", on ? "true" : "false");
    });
    dlg.querySelectorAll("[data-lib-add-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-lib-add-panel") !== activeTab;
    });
    var titleEl = L.byId("lib-add-dialog-title");
    if (titleEl) titleEl.textContent = activeTab === "spool" ? "Add spool" : "Add literature source";
    dlg.querySelectorAll("[data-dlg-err]").forEach(function (eb) { eb.hidden = true; eb.textContent = ""; });
    var footEl = L.byId("lib-add-dialog-foot");
    if (footEl) {
      footEl.innerHTML = activeTab === "spool"
        ? "Cite items in any editor with <code>@&lt;name&gt;/&lt;id&gt;</code>, or pack a settled thread via <code>autocrank spool pack &lt;thread&gt; -o pack.spool</code>."
        : "Local PDFs, slides, or transcripts: run <code>autocrank source add ./file.pdf [--scanned]</code> or <code>autocrank source attach-transcript &lt;id&gt; ./notes.md</code>.";
    }
    openDialogEl(dlg);
    if (activeTab === "spool" && typeof L.loadCachedSpoolsIntoDialog === "function") {
      L.loadCachedSpoolsIntoDialog();
    }
    var inp = activeTab === "spool" ? L.byId("lib-add-spool-target") : L.byId("lib-add-quick-input");
    if (inp && (activeTab === "quick" || activeTab === "spool")) inp.focus();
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
      bindOneDialog(L.byId(id));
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
      addDlg.querySelectorAll("[data-lib-add-cancel]").forEach(function (btn) {
        btn.onclick = function () { closeDialogEl(addDlg); };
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

    var showFormErr = function (form, msg) {
      var eb = form ? form.querySelector("[data-dlg-err]") : null;
      if (eb) { eb.hidden = false; eb.textContent = msg; }
      else L.showToast(msg);
    };

    var bindDialogForm = function (form, dlgId, okMsg, busyLabel) {
      bindAjaxForm(form, {
        closeFn: function () { closeDialogEl(L.byId(dlgId)); },
        okMsg: okMsg,
        busyLabel: busyLabel
      });
    };

    var selectedSpoolFile = null;
    var spoolDrop = L.byId("lib-add-spool-drop");
    var spoolFileInp = L.byId("lib-add-spool-file");
    var spoolDropLbl = L.byId("lib-add-spool-drop-lbl");
    var spoolTargetInp = L.byId("lib-add-spool-target");
    var spoolStoreBox = L.byId("lib-add-spool-store");
    var spoolStoreList = L.byId("lib-add-spool-store-list");
    var spoolStoreCnt = L.byId("lib-add-spool-store-cnt");
    var spoolStoreFilter = L.byId("lib-add-spool-store-filter");
    var cachedStoreEntries = [];
    var syncStoreRowSelection = function () {
      if (!spoolStoreList) return;
      var cur = (spoolTargetInp && spoolTargetInp.value || "").trim().toLowerCase();
      spoolStoreList.querySelectorAll("[data-store-sha]").forEach(function (btn) {
        var sha = (btn.getAttribute("data-store-sha") || "").toLowerCase();
        btn.classList.toggle("is-selected", !selectedSpoolFile && cur === ("sha256:" + sha));
      });
    };
    var setSelectedSpoolFile = function (f) {
      selectedSpoolFile = f || null;
      if (spoolDropLbl) {
        if (f) {
          var mb = (f.size / (1024 * 1024)).toFixed(f.size >= 1024 * 1024 ? 1 : 2);
          spoolDropLbl.textContent = "Selected: " + f.name + " (" + mb + " MB)";
        } else {
          spoolDropLbl.innerHTML = 'Drop a local <code>.spool</code> file here, or click to choose';
        }
      }
      if (spoolDrop) spoolDrop.classList.toggle("has-file", !!f);
      syncStoreRowSelection();
    };
    var formatStoreSize = function (bytes) {
      if (!bytes || bytes < 1024) return (bytes || 0) + " B";
      if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(0) + " KB";
      if (bytes < 1024 * 1024 * 1024) return (bytes / (1024 * 1024)).toFixed(bytes >= 10 * 1024 * 1024 ? 0 : 1) + " MB";
      return (bytes / (1024 * 1024 * 1024)).toFixed(1) + " GB";
    };
    var renderCachedStoreRows = function () {
      if (!spoolStoreList) return;
      var q = spoolStoreFilter ? spoolStoreFilter.value.trim().toLowerCase() : "";
      var filtered = q
        ? cachedStoreEntries.filter(function (e) {
            var hay = ((e.pack_name || "") + " " + (e.version || "") + " " + (e.kind || "") + " " + (e.file_sha256 || "")).toLowerCase();
            return hay.indexOf(q) !== -1;
          })
        : cachedStoreEntries;
      var nameVerCounts = {};
      cachedStoreEntries.forEach(function (e) {
        var k = (e.pack_name || "") + "\0" + (e.version || "");
        nameVerCounts[k] = (nameVerCounts[k] || 0) + 1;
      });
      if (!filtered.length) {
        spoolStoreList.innerHTML = '<div class="small muted" style="padding:10px">No cached packs match "' + esc(q) + '".</div>';
        return;
      }
      spoolStoreList.innerHTML = filtered.map(function (e) {
        var mounted = Array.isArray(e.mounted_as) && e.mounted_as.length > 0;
        var metaParts = [];
        if (e.version) metaParts.push("v" + e.version);
        if (e.kind) metaParts.push(e.kind);
        if (typeof e.item_count === "number") metaParts.push(e.item_count + (e.item_count === 1 ? " item" : " items"));
        metaParts.push(formatStoreSize(e.file_size));
        var dupKey = (e.pack_name || "") + "\0" + (e.version || "");
        if (nameVerCounts[dupKey] > 1 && e.file_sha256) metaParts.push(e.file_sha256.slice(0, 8));
        var badge = mounted
          ? '<span class="mono t-sub">mounted @' + esc(e.mounted_as.join(", @")) + "</span>"
          : '<span class="lib-txt-link live">Select</span>';
        return '<button type="button" class="lib-spool-store-row' + (mounted ? " is-mounted" : "") + '" data-store-sha="' + esc(e.file_sha256) + '"' + (mounted ? " disabled" : "") + ">"
          + '<span class="lib-spool-store-main"><strong class="truncate">' + esc(e.pack_name || e.file_sha256.slice(0, 12)) + "</strong>"
          + '<span class="mono subtle truncate">' + esc(metaParts.join(" · ")) + "</span></span>"
          + badge + "</button>";
      }).join("");
      syncStoreRowSelection();
    };
    if (spoolStoreFilter) {
      spoolStoreFilter.addEventListener("input", renderCachedStoreRows);
    }
    L.loadCachedSpoolsIntoDialog = function () {
      if (!spoolStoreBox || !spoolStoreList) return;
      var st = L.state;
      if (!st || st.readOnly || st.staticExport) {
        spoolStoreBox.hidden = true;
        return;
      }
      fetch("/api/spools/store", { cache: "no-store", headers: { "Accept": "application/json" } })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          var entries = (data && Array.isArray(data.entries)) ? data.entries.filter(function (e) { return e.compatible && !e.error; }) : [];
          cachedStoreEntries = entries;
          if (!entries.length) {
            spoolStoreBox.hidden = true;
            spoolStoreList.innerHTML = "";
            if (spoolStoreFilter) { spoolStoreFilter.value = ""; spoolStoreFilter.hidden = true; }
            return;
          }
          spoolStoreBox.hidden = false;
          if (spoolStoreCnt) spoolStoreCnt.textContent = entries.length + (entries.length === 1 ? " pack" : " packs");
          if (spoolStoreFilter) {
            spoolStoreFilter.value = "";
            spoolStoreFilter.hidden = entries.length <= 5;
          }
          renderCachedStoreRows();
        })
        .catch(function () {
          spoolStoreBox.hidden = true;
        });
    };
    if (spoolStoreList) {
      spoolStoreList.addEventListener("click", function (ev) {
        var btn = ev.target && ev.target.closest ? ev.target.closest("[data-store-sha]") : null;
        if (!btn || btn.disabled) return;
        var sha = btn.getAttribute("data-store-sha") || "";
        if (!sha) return;
        setSelectedSpoolFile(null);
        if (spoolFileInp) spoolFileInp.value = "";
        if (spoolTargetInp) spoolTargetInp.value = "sha256:" + sha;
        var eb = spoolForm ? spoolForm.querySelector("[data-dlg-err]") : null;
        if (eb) { eb.hidden = true; eb.textContent = ""; }
        syncStoreRowSelection();
      });
    }
    if (spoolDrop && spoolFileInp) {
      spoolDrop.onclick = function () { spoolFileInp.click(); };
      spoolDrop.onkeydown = function (ev) {
        if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); spoolFileInp.click(); }
      };
      spoolFileInp.onchange = function () {
        if (spoolFileInp.files && spoolFileInp.files[0]) {
          setSelectedSpoolFile(spoolFileInp.files[0]);
          if (spoolTargetInp) spoolTargetInp.value = "";
        }
      };
      spoolDrop.addEventListener("dragover", function (ev) { ev.preventDefault(); spoolDrop.classList.add("is-dragover"); });
      spoolDrop.addEventListener("dragleave", function () { spoolDrop.classList.remove("is-dragover"); });
      spoolDrop.addEventListener("drop", function (ev) {
        ev.preventDefault();
        spoolDrop.classList.remove("is-dragover");
        var files = ev.dataTransfer && ev.dataTransfer.files;
        if (files && files[0]) {
          setSelectedSpoolFile(files[0]);
          if (spoolTargetInp) spoolTargetInp.value = "";
        }
      });
    }
    if (spoolTargetInp) {
      spoolTargetInp.addEventListener("input", function () {
        if (spoolTargetInp.value.trim()) setSelectedSpoolFile(null);
        syncStoreRowSelection();
      });
    }

    var spoolForm = L.byId("lib-add-spool-form");
    if (spoolForm) {
      spoolForm.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var eb = spoolForm.querySelector("[data-dlg-err]");
        if (eb) { eb.hidden = true; eb.textContent = ""; }
        var targetVal = (spoolTargetInp && spoolTargetInp.value || "").trim();
        var mountVal = (L.byId("lib-add-spool-mount") && L.byId("lib-add-spool-mount").value || "").trim();
        var noteVal = (L.byId("lib-add-spool-note") && L.byId("lib-add-spool-note").value || "").trim();
        if (!selectedSpoolFile && !targetVal) {
          showFormErr(spoolForm, "Choose a local .spool file or paste an HTTPS URL or sha256 digest.");
          return;
        }
        var sub = spoolForm.querySelector('button[type="submit"]');
        var origLbl = sub ? sub.textContent : "Add spool";
        if (sub) { sub.disabled = true; sub.textContent = selectedSpoolFile ? "Uploading & verifying…" : "Adding & verifying…"; }
        var done = function () { if (sub) { sub.disabled = false; sub.textContent = origLbl; } };
        if (selectedSpoolFile) {
          var qs = new URLSearchParams();
          if (mountVal) qs.set("mount_as", mountVal);
          if (noteVal) qs.set("note", noteVal);
          fetch("/library/spools/upload" + (qs.toString() ? ("?" + qs.toString()) : ""), {
            method: "POST",
            headers: {
              "Content-Type": "application/octet-stream",
              "X-Autocrank-Csrf": dom.csrf ? dom.csrf() : (window.Autocrank.csrf || ""),
              "Accept": "application/json"
            },
            body: selectedSpoolFile
          }).then(function (r) {
            return r.json().catch(function () { return {}; }).then(function (data) { return { ok: r.ok, data: data }; });
          }).then(function (res) {
            done();
            if (res.ok && res.data && res.data.ok !== false) {
              setSelectedSpoolFile(null);
              if (spoolFileInp) spoolFileInp.value = "";
              spoolForm.reset();
              closeDialogEl(L.byId("lib-add-dialog"));
              L.showToast(res.data.message || "Added spool");
              L.fetchSnapshotState({ force: true });
            } else {
              showFormErr(spoolForm, (res.data && res.data.error) || "Upload failed");
            }
          }).catch(function () { done(); showFormErr(spoolForm, "Network error during upload"); });
          return;
        }
        var params = {
          csrf: dom.csrf ? dom.csrf() : (window.Autocrank.csrf || ""),
          t: (L.state && L.state.activeThread) || "",
          target: targetVal,
          mount_as: mountVal,
          note: noteVal
        };
        dom.postForm(spoolForm.getAttribute("action"), params, { headers: { "Accept": "application/json" } }).then(function (res) {
          done();
          var body = res.data || {};
          if (res.ok && body.ok !== false) {
            spoolForm.reset();
            closeDialogEl(L.byId("lib-add-dialog"));
            L.showToast(body.message || "Added spool");
            L.fetchSnapshotState({ force: true });
          } else {
            showFormErr(spoolForm, body.error || res.error || "Failed to add spool");
          }
        }).catch(function () { done(); showFormErr(spoolForm, "Network error"); });
      });
    }

    if (addDlg) {
      addDlg.querySelectorAll("form").forEach(function (f) {
        if (f.getAttribute("data-lib-add-panel") === "spool") return;
        bindDialogForm(f, "lib-add-dialog", "Added source", "Adding…");
      });
    }
    bindDialogForm(L.byId("lib-edit-form"), "lib-edit-dialog", "Saved metadata");
    bindDialogForm(L.byId("lib-suspect-form"), "lib-suspect-dialog", "Updated suspect flag");
    bindDialogForm(L.byId("lib-erratum-form"), "lib-erratum-dialog", "Updated erratum");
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
      return h.tier === "tex" || h.tier === "transcript" || h.tier === "pdf-cache" || h.tier === "pdf";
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
            var hitLoc = h.location || (h.page ? ("p. " + h.page) : h.tier);
            return '<button type="button" class="lib-pop-row lib-sp-row' + (hi ? " is-hi" : "") + '" data-open-reader="' + esc(h.source_id) + '" data-pg="' + (h.page || 1) + '">'
              + '<span class="lib-pop-body"><span class="lib-pop-top"><strong class="mono">' + esc(ref) + '</strong><span class="mono muted">' + esc(hitLoc) + "</span></span>"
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
      fetch("/api/library/search?q=" + encodeURIComponent(q) + "&tier=body&limit=24", { cache: "no-store" })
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
    if (!form || form.dataset.libSaving === "1") return;
    var st = L.state;
    var k = form.getAttribute("data-he-exkey");
    var found = L.findExcerptByKey(k);
    if (!found) return;
    form.dataset.libSaving = "1";
    var submitBtns = Array.from(form.querySelectorAll('button[type="submit"]'));
    submitBtns.forEach(function (b) { b.disabled = true; });
    var unlockForm = function () {
      form.dataset.libSaving = "";
      submitBtns.forEach(function (b) { b.disabled = false; });
    };
    var src = found.src, ex = found.ex;
    var loc = (L.byId("lib-he-loc") || {}).value;
    var pages = (L.byId("lib-he-pages") || {}).value;
    var stmt = (L.byId("lib-he-stmt") || {}).value || "";
    var notes = (L.byId("lib-he-notes") || {}).value;
    var saEl = L.byId("lib-he-sa");
    var defsEl = L.byId("lib-he-defs");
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
    if (saEl) payload.standing_assumptions = saEl.value;
    if (defsEl) payload.defaults_text = defsEl.value;
    dom.postJson(form.getAttribute("action"), payload).then(function (res) {
      unlockForm();
      if (res.ok && res.body && res.body.ok) {
        window.Autocrank.dirtyScope("library", false);
        st.editingFullKey = null; st.activeDraft = null;
        if (alsoStage && L.canStageExcerpt(src, ex).ok) {
          st.stagedMap.set(k, { body_hash: res.body.body_hash, raw_sha256: res.body.raw_sha256, action: "verify" });
          L.showToast("Saved & queued " + L.formatExcerptLoc(ex));
        } else L.showToast("Saved excerpt");
        L.fetchSnapshotState({ force: true });
      } else {
        L.showToast((res.body && res.body.error) || "Save failed");
      }
    }).catch(function () {
      unlockForm();
      L.showToast("Network error saving excerpt");
    });
  };

  L.saveQuickNote = function (form) {
    if (!form || form.dataset.libSaving === "1") return;
    var st = L.state;
    var k = form.getAttribute("data-note-form");
    var found = L.findExcerptByKey(k);
    if (!found) return;
    form.dataset.libSaving = "1";
    var submitBtns = Array.from(form.querySelectorAll('button[type="submit"]'));
    submitBtns.forEach(function (b) { b.disabled = true; });
    var unlockForm = function () {
      form.dataset.libSaving = "";
      submitBtns.forEach(function (b) { b.disabled = false; });
    };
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
      unlockForm();
      if (res.ok && res.body && res.body.ok) {
        window.Autocrank.dirtyScope("library", false);
        st.editingNoteKey = null;
        st.activeDraft = null;
        L.showToast("Saved note");
        L.fetchSnapshotState({ force: true });
      } else L.showToast((res.body && res.body.error) || "Failed to save note");
    }).catch(function () {
      unlockForm();
      L.showToast("Network error saving note");
    });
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

(function () {
  "use strict";
  if (window.Autocrank.lib && typeof window.Autocrank.lib.boot === "function") {
    window.Autocrank.lib.boot();
  }
})();
