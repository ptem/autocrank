(function () {
  "use strict";

  var L = window.autocrankLib;
  if (!L) return;
  var esc = L.esc;

  function statusSummary(s, h) {
    var parts = [];
    if (h.missingPdf) parts.push('<span class="t-err">Missing PDF</span>');
    if (s.scan_flags.length) parts.push('<span class="t-warn">Scan note</span>');
    if (h.broken) parts.push('<span class="t-warn">' + h.broken + " changed</span>");
    if (h.suspect) parts.push('<span class="t-err">' + h.suspect + " suspect</span>");
    if (h.activeErrata) parts.push('<span class="t-warn">' + h.activeErrata + " erratum</span>");
    if (h.unverified) parts.push('<span class="t-warn">' + h.unverified + " to verify</span>");
    if (h.citedPreprint) parts.push('<span class="t-warn">Preprint</span>');
    if (h.citedUnbacked) parts.push('<span class="t-warn">Unbacked</span>');
    if (h.total) parts.push('<span class="mono subtle">' + h.verified + "/" + h.total + " verified</span>");
    else parts.push('<span class="subtle">0 excerpts' + (L.isExternalOnly(s) ? " · Citation only" : "") + "</span>");
    if (s.threads.length && !L.state.filters.thread) {
      parts.push('<span class="mono subtle">thread: ' + esc(s.threads[0]) + "</span>");
    }
    return parts.join(' <span class="subtle">&middot;</span> ');
  }

  function renderFixedSourceSlots(s) {
    var st = L.state;
    var docSlot = "";
    var pdfOk = s.has_pdf && (!st.staticExport || st.includePdfs);
    if (pdfOk) {
      docSlot = '<button type="button" class="lib-txt-link" data-open-full-modal="' + esc(s.id) + '" title="Preview PDF">PDF</button>';
    } else if (s.has_transcript) {
      docSlot = '<button type="button" class="lib-txt-link" data-open-reader="' + esc(s.id) + '">Text</button>';
    } else if (L.isMissingPdf(s) && !st.readOnly && s.can_hydrate_remote) {
      docSlot = '<button type="button" class="lib-txt-link err" data-hydrate-src="' + esc(s.id) + '">Fetch</button>';
    } else if (s.canonical_url || s.url) {
      docSlot = '<a class="lib-txt-link" href="' + esc(s.canonical_url || s.url) + '" target="_blank" rel="noopener" title="Open online source">Web &#8599;</a>';
    }
    var readCtrl = st.staticExport
      ? '<a class="lib-txt-link live" href="' + esc(L.sourceUrl(s.id, null, "reader")) + '">Read</a>'
      : '<button type="button" class="lib-txt-link live" data-open-reader="' + esc(s.id) + '">Read</button>';
    return '<div class="lib-src-slots" data-stop="1">'
      + '<div class="lib-src-slot-read">' + readCtrl + "</div>"
      + '<div class="lib-src-slot-doc">' + docSlot + "</div>"
      + "</div>";
  }

  L.getVisibleSourcesForSubtab = function () {
    var st = L.state;
    var scoped = L.getScopedSources();
    var groups = { attention: [], active: [], shelf: [] };
    for (var i = 0; i < scoped.length; i++) {
      var h = L.sourceHealth(scoped[i]);
      groups[h.bucket].push({ src: scoped[i], h: h });
    }
    var dir = st.sortDir === "desc" ? -1 : 1;
    var cmp = function (a, b) {
      switch (st.sortKey) {
        case "ref": return dir * (a.src._ref || a.src.id).localeCompare(b.src._ref || b.src.id);
        case "title": return dir * (a.src.title || a.src.citation).localeCompare(b.src.title || b.src.citation);
        case "year": return dir * ((parseInt(b.src.year, 10) || 0) - (parseInt(a.src.year, 10) || 0));
        case "cites": return dir * (b.h.total - a.h.total);
        default:
          return ((b.h.attention * 100 + b.h.unverified) - (a.h.attention * 100 + a.h.unverified))
            || (a.src._ref || a.src.id).localeCompare(b.src._ref || b.src.id);
      }
    };
    groups.attention.sort(cmp);
    groups.active.sort(cmp);
    groups.shelf.sort(cmp);

    var forceOpenShelf = L.hasActiveFilters() || st.srcBucket === "shelf" || st.snap.sources.length <= 15;
    var visibleGroups = st.srcBucket === "all"
      ? [
          { key: "attention", label: "Needs attention", items: groups.attention, dot: "err", collapsible: false, paginated: false },
          { key: "active", label: "Active threads", items: groups.active, dot: "live", collapsible: false, paginated: false },
          { key: "shelf", label: "Reference shelf", items: groups.shelf, dot: "ok", collapsible: !forceOpenShelf, paginated: true }
        ]
      : [{
          key: st.srcBucket,
          label: st.srcBucket === "attention" ? "Needs attention" : st.srcBucket === "active" ? "Active threads" : "Reference shelf",
          items: groups[st.srcBucket] || [],
          dot: st.srcBucket === "attention" ? "err" : st.srcBucket === "active" ? "live" : "ok",
          collapsible: false,
          paginated: st.srcBucket === "shelf"
        }];

    var visibleIds = [];
    visibleGroups.forEach(function (g) {
      if (g.collapsible && !st.shelfExpanded) return;
      var slice = g.paginated ? g.items.slice(0, st.shelfShowLimit) : g.items;
      slice.forEach(function (x) { visibleIds.push(x.src.id); });
    });
    return { scoped: scoped, groups: groups, visibleGroups: visibleGroups, visibleIds: visibleIds };
  };

  L.renderPreviewRailHtml = function () {
    var st = L.state;
    if (!st.previewSourceId) return "";
    var sel = L.findSource(st.previewSourceId);
    if (!sel) return "";
    if (!st.staticExport && !L.detailCache.has(sel.id)) L.ensureSourceDetail(sel.id);

    var exs = L.orderedExcerpts(sel);
    var h = L.sourceHealth(sel);
    var missing = L.isMissingPdf(sel);
    var pdfOk = sel.has_pdf && (!st.staticExport || st.includePdfs);
    var docLbl = pdfOk ? (sel.has_transcript ? "Scan + transcript" : "Local PDF") : missing ? "Missing PDF" : (sel.canonical_url || sel.url) ? "Online source" : "Citation only";
    var thTxt = sel.threads.length ? ("Thread: " + sel.threads.join(", ")) : "";
    var msTxt = (sel.manuscripts || []).map(function (slug) {
      var m = (st.snap.manuscripts || []).find(function (x) { return x.slug === slug; });
      return "Manuscript: " + (m ? m.title : slug);
    }).join(", ");

    var openBtn = st.staticExport
      ? '<a class="ctrl-xs primary lib-link-ctrl" href="' + esc(L.sourceUrl(sel.id, null, "reader")) + '">Open excerpts</a>'
      : '<button type="button" class="ctrl-xs primary" data-open-reader="' + esc(sel.id) + '">Open excerpts</button>';

    return '<aside class="lib-preview-rail" id="lib-preview-rail" aria-label="Source preview">'
      + '<div class="lib-rail-head">'
      + '<span class="truncate"><strong class="mono">' + esc(sel._ref || sel.id) + "</strong> &middot; " + esc(docLbl) + "</span>"
      + '<button type="button" class="ctrl-xs ghost" data-act="close-preview" aria-label="Close preview" title="Close preview (Esc)">&times;</button>'
      + "</div>"
      + '<div class="lib-pane-scroll lib-preview-body" id="lib-preview-body">'
      + '<div><div class="lib-prev-title">' + esc(sel.title || sel.citation) + "</div>"
      + '<div class="muted lib-prev-meta">'
      + (sel.authors ? esc(sel.authors) : "") + (sel.year ? (" (" + esc(sel.year) + ")") : "")
      + ((sel.authors || sel.year) ? " &middot; " : "")
      + '<button type="button" class="lib-rel-btn" data-copy-cite="' + esc(sel.cite_key || sel.id) + '">\\cite{' + esc(sel.cite_key || sel.id) + "}</button></div>"
      + (thTxt || msTxt ? '<div class="subtle lib-prev-ctx">' + esc([thTxt, msTxt].filter(Boolean).join(" · ")) + "</div>" : "")
      + '<div class="lib-prev-actions">'
      + (missing && !st.readOnly && sel.can_hydrate_remote
          ? '<button type="button" class="ctrl-xs primary" data-hydrate-src="' + esc(sel.id) + '">Fetch PDF</button><button type="button" class="ctrl-xs" data-open-reader="' + esc(sel.id) + '">Open excerpts</button>'
          : openBtn)
      + (pdfOk ? '<button type="button" class="ctrl-xs" data-open-full-modal="' + esc(sel.id) + '">Preview PDF</button>' : "")
      + (!pdfOk && (sel.canonical_url || sel.url) ? '<a class="ctrl-xs lib-link-ctrl" href="' + esc(sel.canonical_url || sel.url) + '" target="_blank" rel="noopener">Open online &#8599;</a>' : "")
      + (!st.readOnly && h.unverified ? '<button type="button" class="ctrl-xs ' + ((h.suspect || h.broken) ? "err-b" : "warn-b") + '" data-open-verify-src="' + esc(sel.id) + '">Verify ' + h.unverified + "</button>" : "")
      + (!st.readOnly ? '<button type="button" class="ctrl-xs ghost" data-act="src-edit-meta" data-sid="' + esc(sel.id) + '">Edit</button>' : "")
      + "</div></div>"
      + (h.suspect ? '<div class="lib-notice-bar err"><span>' + L.plural(h.suspect, "excerpt", "excerpts") + ' flagged suspect</span><button type="button" class="lib-txt-link err" data-open-verify-src="' + esc(sel.id) + '">Review &rarr;</button></div>' : "")
      + (sel.scan_flags.length ? '<div class="lib-notice-bar"><span>Scan note: ' + esc(sel.scan_flags.map(function (f) { return f.label; }).join(", ")) + '</span><button type="button" class="lib-txt-link warn" data-open-full-modal="' + esc(sel.id) + '">Inspect</button></div>' : "")
      + (sel.is_caveat ? '<div class="lib-notice-bar calm"><span>Unrefereed preprint' + (sel.threads.length ? " &middot; cited in active thread" : "") + "</span></div>" : "")
      + (exs.length
          ? exs.map(function (e) {
              var k = L.exKey(sel.id, e.slug);
              var stLbl = e.suspect ? '<span class="t-err">Suspect</span>'
                : L.isReceiptBroken(e.effective_status) ? '<span class="t-warn">Changed</span>'
                : e.effective_status !== "verified" ? '<span class="t-warn">Needs check</span>'
                : '<span class="subtle">Verified</span>';
              var readBtn = st.staticExport
                ? '<a class="lib-txt-link live" href="' + esc(L.sourceUrl(sel.id, e.slug, "reader")) + '">Read &rarr;</a>'
                : '<button type="button" class="lib-txt-link live" data-open-reader="' + esc(sel.id) + '" data-slug="' + esc(e.slug) + '">Read &rarr;</button>';
              var plainStmt = L.texToPlain(e.verbatim_text || "");
              return '<div class="lib-prev-ex' + ((e.suspect || L.isReceiptBroken(e.effective_status)) ? " err" : e.effective_status !== "verified" ? " warn" : "") + '">'
                + '<div class="lib-prev-ex-head">'
                + '<span><span class="mono">' + esc(L.formatExcerptLoc(e)) + "</span> &middot; " + stLbl + "</span>"
                + readBtn + "</div>"
                + '<div class="lib-prev-ex-title">' + esc(e.title) + "</div>"
                + (e.suspect && e.suspect_reason ? '<div class="t-err lib-prev-ex-susp">' + esc(e.suspect_reason) + "</div>" : "")
                + (e.erratum ? '<div class="t-warn lib-prev-ex-susp">Erratum: ' + esc(e.erratum) + "</div>" : "")
                + '<div class="lib-prev-ex-stmt">' + esc(plainStmt.slice(0, 140)) + (plainStmt.length > 140 ? "…" : "") + "</div></div>";
            }).join("")
          : '<div class="lib-prev-empty">No excerpts yet.' + (sel.ref_note ? (" " + esc(sel.ref_note)) : pdfOk ? " Open Excerpts to add excerpts from the PDF." : " No local PDF attached.")
            + (!st.readOnly ? '<div style="margin-top:8px"><button type="button" class="ctrl-xs" data-add-ex="' + esc(sel.id) + '">+ Add first excerpt</button></div>' : "")
            + "</div>")
      + "</div></aside>";
  };

  L.patchSourcesPreviewInPlace = function () {
    var st = L.state;
    var lay = L.byId("lib-sources-layout");
    if (!lay) return;
    lay.querySelectorAll(".lib-src-row.is-selected, .lib-src-table tr.is-selected").forEach(function (el) {
      el.classList.remove("is-selected");
    });
    if (st.previewSourceId) {
      var row = lay.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]');
      if (row) row.classList.add("is-selected");
    }
    var oldRail = L.byId("lib-preview-rail");
    if (!st.previewSourceId) {
      if (oldRail) oldRail.remove();
      return;
    }
    var html = L.renderPreviewRailHtml();
    var tmp = document.createElement("div");
    tmp.innerHTML = html;
    var nextRail = tmp.firstElementChild;
    if (oldRail && nextRail) oldRail.replaceWith(nextRail);
    else if (nextRail) lay.appendChild(nextRail);
    if (nextRail) L.renderMath(nextRail);
  };

  L.syncSelectionDomInPlace = function () {
    var st = L.state;
    var lay = L.byId("lib-sources-layout");
    if (!lay) return;
    lay.querySelectorAll("[data-bulk-chk]").forEach(function (cb) {
      var sid = cb.getAttribute("data-bulk-chk");
      var on = st.selectedSources.has(sid);
      cb.checked = on;
      var row = cb.closest(".lib-src-row, tr.data-row");
      if (row) row.classList.toggle("is-checked", on);
    });
    var toolsHost = L.byId("lib-sub-tools-host");
    if (toolsHost) toolsHost.innerHTML = renderSourcesSubTools(L.getVisibleSourcesForSubtab().scoped.length);
  };

  function renderFilterPopoverHtml() {
    var st = L.state;
    if (!st.filterPopOpen) return "";
    var threads = (st.snap.threads || []).map(function (t) { return t.slug; });
    var kinds = [];
    (st.snap.sources || []).forEach(function (s) {
      if (s.kind && kinds.indexOf(s.kind) === -1) kinds.push(s.kind);
    });
    kinds.sort();
    var activeCount = (st.filters.thread ? 1 : 0) + (st.filters.kind ? 1 : 0) + (st.filters.doc ? 1 : 0);

    return '<div class="lib-filter-pop" id="lib-filter-popover" data-stop="1">'
      + (threads.length ? '<div><div class="lib-filter-sec">Thread</div><div class="lib-filter-list">'
          + '<button type="button" class="lib-filter-opt' + (!st.filters.thread ? " is-active" : "") + '" data-set-thread=""><span>All threads</span></button>'
          + threads.map(function (th) {
              var cnt = (st.snap.sources || []).filter(function (s) { return s.threads.indexOf(th) >= 0; }).length;
              return '<button type="button" class="lib-filter-opt' + (st.filters.thread === th ? " is-active" : "") + '" data-set-thread="' + esc(th) + '"><span class="mono">' + esc(th) + '</span><span class="mono subtle">' + cnt + "</span></button>";
            }).join("")
          + "</div></div>" : "")
      + '<div><div class="lib-filter-sec">Document</div><div class="lib-filter-list">'
      + [["", "Any document"], ["pdf", "Has local PDF"], ["missing", "Missing PDF"], ["citation", "Citation only"]].map(function (d) {
          return '<button type="button" class="lib-filter-opt' + (st.filters.doc === d[0] ? " is-active" : "") + '" data-set-doc="' + d[0] + '"><span>' + d[1] + "</span></button>";
        }).join("")
      + "</div></div>"
      + (kinds.length ? '<div><div class="lib-filter-sec">Kind</div><div class="lib-filter-list">'
          + '<button type="button" class="lib-filter-opt' + (!st.filters.kind ? " is-active" : "") + '" data-set-kind=""><span>All kinds</span></button>'
          + kinds.map(function (k) {
              return '<button type="button" class="lib-filter-opt' + (st.filters.kind === k ? " is-active" : "") + '" data-set-kind="' + esc(k) + '"><span>' + esc(k) + "</span></button>";
            }).join("")
          + "</div></div>" : "")
      + (activeCount ? '<div class="lib-filter-foot"><button type="button" class="lib-txt-link live" data-act="clear-all-filters">Clear filters</button></div>' : "")
      + "</div>";
  }

  function renderSourcesSubTools(scopedCount) {
    var st = L.state;
    var bulkCount = st.selectedSources.size;
    if (bulkCount > 0) {
      return '<div class="lib-sub-controls">'
        + '<strong class="mono">' + bulkCount + " selected</strong>"
        + (!st.staticExport ? '<button type="button" class="ctrl-xs primary" data-act="bulk-open-reader">Open in Excerpts</button>' : "")
        + '<button type="button" class="ctrl-xs" data-act="bulk-copy-bib">Copy BibTeX</button>'
        + '<button type="button" class="ctrl-xs ghost" data-act="clear-sel">Clear selection</button>'
        + "</div>";
    }
    var activeCount = (st.filters.thread ? 1 : 0) + (st.filters.kind ? 1 : 0) + (st.filters.doc ? 1 : 0);
    var chips = []
      .concat(st.filters.thread ? ['<button type="button" class="lib-filter-chip" data-set-thread="">' + esc(st.filters.thread) + " &times;</button>"] : [])
      .concat(st.filters.doc ? ['<button type="button" class="lib-filter-chip" data-set-doc="">' + esc(st.filters.doc) + " &times;</button>"] : [])
      .concat(st.filters.kind ? ['<button type="button" class="lib-filter-chip" data-set-kind="">' + esc(st.filters.kind) + " &times;</button>"] : [])
      .concat(st.filters.query ? ['<button type="button" class="lib-filter-chip" data-act="clear-src-query">"' + esc(st.filters.query.slice(0, 18)) + '" &times;</button>'] : [])
      .join("");

    return '<div class="lib-sub-controls">'
      + chips
      + (st.filters.thread && scopedCount && !st.staticExport ? '<button type="button" class="ctrl-xs" data-act="open-thread-reader">Open ' + scopedCount + " in Excerpts</button>" : "")
      + '<div class="lib-pop-anchor">'
      + '<button type="button" class="ctrl-xs' + (activeCount || st.filterPopOpen ? " active" : "") + '" id="lib-filter-btn" data-act="toggle-filter-pop" aria-expanded="' + st.filterPopOpen + '">Filter' + (activeCount ? (" (" + activeCount + ")") : "") + ' &#9662;</button>'
      + renderFilterPopoverHtml() + "</div>"
      + '<select class="ctrl-xs lib-sort-sel" id="lib-src-sort" aria-label="Sort sources">'
      + '<option value="attention"' + (st.sortKey === "attention" ? " selected" : "") + '>Sort: Priority</option>'
      + '<option value="ref"' + (st.sortKey === "ref" ? " selected" : "") + '>Sort: Ref</option>'
      + '<option value="year"' + (st.sortKey === "year" ? " selected" : "") + '>Sort: Year</option>'
      + '<option value="cites"' + (st.sortKey === "cites" ? " selected" : "") + '>Sort: Excerpts</option>'
      + '<option value="title"' + (st.sortKey === "title" ? " selected" : "") + '>Sort: Title</option></select>'
      + '<div class="ms-seg ms-seg-xs" role="group" aria-label="Sources layout">'
      + '<button type="button" class="' + (st.sourcesView === "cards" ? "is-active" : "") + '" data-src-view="cards">Cards</button>'
      + '<button type="button" class="' + (st.sourcesView === "table" ? "is-active" : "") + '" data-src-view="table">Table</button>'
      + "</div></div>";
  }

  L.renderSourcesView = function () {
    var st = L.state;
    if (!st.snap.sources.length) {
      return '<div class="lib-sources-layout" id="lib-sources-layout"><div class="lib-sources-main"><div class="lib-pane-scroll">'
        + '<div class="lib-onboard-wrap">'
        + "<h1>Reference library</h1>"
        + '<p>Register papers, books, scanned lecture notes, Stacks/Kerodon tags, or Mathlib declarations once, pin verbatim theorem excerpts with verification receipts, and cite them as <code class="mono">source#excerpt</code>.</p>'
        + (!st.readOnly ? '<div class="lib-onboard-cta"><button type="button" class="ctrl-sm primary" id="lib-empty-add-btn" data-lib-add-open="1">+ Add your first source</button></div>' : "")
        + '<div class="lib-onboard-grid">'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="arxiv"' + (st.readOnly ? " disabled" : "") + '><strong>arXiv &amp; DOIs</strong><code>1812.11256 · 10.1007/...</code><span>Downloads PDF and unpacked .tex for theorem extraction.</span></button>'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="scan"' + (st.readOnly ? " disabled" : "") + '><strong>Scanned lecture notes</strong><code>autocrank source add ./lec.pdf --scanned</code><span>Renders pages for visual reading and supports tracked transcripts.</span></button>'
        + '<button type="button" class="lib-onboard-tile" data-onboard-preset="grouped"' + (st.readOnly ? " disabled" : "") + '><strong>Grouped &amp; formal refs</strong><code>stacks:01W6 · mathlib:Decl</code><span>Tracks online tags and Lean declarations cleanly.</span></button>'
        + "</div></div></div></div></div>";
    }

    var allSrcs = st.snap.sources;
    var allAtt = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "attention"; }).length;
    var allAct = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "active"; }).length;
    var allShf = allSrcs.filter(function (s) { return L.sourceHealth(s).bucket === "shelf"; }).length;

    var vis = L.getVisibleSourcesForSubtab();
    var scoped = vis.scoped;
    var visibleGroups = vis.visibleGroups;
    var bodyHtml = "";

    if (!scoped.length) {
      bodyHtml = '<div class="lib-empty-state"><strong>No sources match these filters</strong>'
        + '<button type="button" class="ctrl-xs" data-act="clear-all-filters">Clear filters</button></div>';
    } else if (st.sourcesView === "table") {
      var allChecked = vis.visibleIds.length > 0 && vis.visibleIds.every(function (id) { return st.selectedSources.has(id); });
      var flat = [];
      visibleGroups.forEach(function (g) { g.items.forEach(function (x) { flat.push(x); }); });
      bodyHtml = '<table class="lib-src-table"><thead><tr>'
        + '<th style="width:32px"><input type="checkbox" class="lib-chk" id="lib-select-all-vis" data-act="toggle-vis-sel"' + (allChecked ? " checked" : "") + ' aria-label="Select all visible" /></th>'
        + '<th style="width:76px">Ref</th><th>Title &amp; Authors</th><th style="width:60px">Year</th>'
        + '<th style="width:220px">Status</th><th style="width:128px;text-align:right">Open</th>'
        + "</tr></thead><tbody>"
        + flat.map(function (entry) {
            var s = entry.src, h = entry.h;
            var isSel = st.previewSourceId === s.id;
            var isChk = st.selectedSources.has(s.id);
            return '<tr class="data-row' + (isSel ? " is-selected" : "") + (isChk ? " is-checked" : "") + '" data-src-row="' + esc(s.id) + '">'
              + '<td data-stop="1"><input type="checkbox" class="lib-chk" data-bulk-chk="' + esc(s.id) + '"' + (isChk ? " checked" : "") + ' aria-label="Select ' + esc(s._ref || s.id) + '" /></td>'
              + '<td class="mono" style="font-weight:600">' + esc(s._ref || s.id) + "</td>"
              + '<td><div class="lib-tbl-title">' + esc(s.title || s.citation) + '</div><div class="lib-tbl-sub">' + esc([s.authors, s.kind].filter(Boolean).join(" · ")) + "</div></td>"
              + '<td class="mono muted">' + esc(s.year || "") + "</td>"
              + '<td style="font-size:11.5px">' + statusSummary(s, h) + "</td>"
              + '<td style="text-align:right" data-stop="1">' + renderFixedSourceSlots(s) + "</td></tr>";
          }).join("") + "</tbody></table>";
    } else {
      bodyHtml = visibleGroups.map(function (grp) {
        if (!grp.items.length) return "";
        var collapsed = grp.collapsible && !st.shelfExpanded;
        var slice = grp.paginated ? grp.items.slice(0, st.shelfShowLimit) : grp.items;
        var head = '<div class="lib-grp-head' + (grp.collapsible ? " is-click" : "") + '"'
          + (grp.collapsible ? ' data-act="toggle-shelf" role="button" tabindex="0"' : "") + ">"
          + (grp.collapsible ? '<span class="mono">' + (collapsed ? "&#9656;" : "&#9662;") + "</span>" : '<span class="lib-dot ' + grp.dot + '"></span>')
          + "<span>" + esc(grp.label) + '</span><span class="mono subtle">' + grp.items.length + "</span>"
          + (grp.collapsible && collapsed ? '<span class="subtle" style="margin-left:auto;font-weight:400">Click to expand</span>' : "")
          + "</div>";
        if (collapsed) return head;
        return head + '<div class="lib-src-grid">' + slice.map(function (entry) {
          var s = entry.src, h = entry.h;
          var isSel = st.previewSourceId === s.id;
          var isChk = st.selectedSources.has(s.id);
          return '<div class="lib-src-row' + (isSel ? " is-selected" : "") + (isChk ? " is-checked" : "") + '" data-src-row="' + esc(s.id) + '">'
            + '<div class="lib-src-chk-col" data-stop="1"><input type="checkbox" class="lib-chk" data-bulk-chk="' + esc(s.id) + '"' + (isChk ? " checked" : "") + ' aria-label="Select ' + esc(s._ref || s.id) + '" /></div>'
            + '<div class="lib-src-ref">' + esc(s._ref || s.id) + "</div>"
            + '<div class="lib-src-body">'
            + '<div class="lib-src-title-row"><div class="lib-src-title" title="' + esc(L.texToPlain(s.title || s.citation)) + '">' + esc(s.title || s.citation) + "</div>" + renderFixedSourceSlots(s) + "</div>"
            + '<div class="lib-src-meta">' + esc([s.authors, s.year, s.kind, s.has_transcript ? "Scan + transcript" : ""].filter(Boolean).join(" · ")) + "</div>"
            + '<div class="lib-src-status">' + statusSummary(s, h) + "</div>"
            + "</div></div>";
        }).join("") + "</div>"
          + (grp.paginated && grp.items.length > slice.length
              ? '<div class="lib-shelf-more"><button type="button" class="ctrl-xs" data-act="shelf-more">Show ' + Math.min(40, grp.items.length - slice.length) + " more (" + (grp.items.length - slice.length) + " left)</button></div>"
              : "");
      }).join("");
    }

    var tabsHtml = '<div class="lib-sub-tabs">'
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "all" ? " is-active" : "") + '" data-src-bucket="all">All <span class="mono subtle">' + allSrcs.length + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "attention" ? " is-active" : "") + '" data-src-bucket="attention">' + (allAtt ? '<span class="lib-dot warn"></span>' : "") + 'Needs attention <span class="mono subtle">' + allAtt + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "active" ? " is-active" : "") + '" data-src-bucket="active">Active threads <span class="mono subtle">' + allAct + "</span></button>"
      + '<button type="button" class="lib-sub-tab' + (st.srcBucket === "shelf" ? " is-active" : "") + '" data-src-bucket="shelf">Shelf <span class="mono subtle">' + allShf + "</span></button>"
      + "</div>";

    return '<div class="lib-sources-layout" id="lib-sources-layout">'
      + '<div class="lib-sources-main">'
      + '<div class="lib-subbar">' + tabsHtml + '<div id="lib-sub-tools-host">' + renderSourcesSubTools(scoped.length) + "</div></div>"
      + '<div class="lib-pane-scroll" id="lib-sources-scroll" data-sources-ws="1">' + bodyHtml + "</div>"
      + "</div>"
      + L.renderPreviewRailHtml()
      + "</div>";
  };
})();
