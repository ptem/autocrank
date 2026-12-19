(function () {
  "use strict";

  var L = window.autocrankLib;
  if (!L) return;
  var esc = L.esc;
  var dom = window.autocrankDom || {};
  var detailLoadedPending = new Set();
  var detailLoadedRaf = 0;
  var hePreviewDebounce = null;

  L.confirmDiscardDirty = function () {
    if (!window.AUTOCRANK_DIRTY) return true;
    if (!window.confirm("You have unsaved excerpt edits. Discard them?")) return false;
    window.AUTOCRANK_DIRTY = false;
    if (L.state) { L.state.editingFullKey = null; L.state.editingNoteKey = null; L.state.activeDraft = null; }
    return true;
  };

  /* ---------- Header Chrome, Popovers & Agent Deltas ---------- */
  L.renderChrome = function () {
    var st = L.state;
    if (!st) return;

    var tabBtns = document.querySelectorAll("#lib-mode-tabs [data-lib-tab]");
    tabBtns.forEach(function (b) {
      var k = b.getAttribute("data-lib-tab");
      var on = st.tab === k;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });

    var cntS = L.byId("lib-cnt-sources");
    if (cntS) cntS.textContent = String(st.snap.sources.length);

    var pend = L.totalPending();
    var stagedN = L.getActiveStagedList().length;
    var cntV = L.byId("lib-cnt-verify");
    if (cntV) cntV.textContent = pend + (stagedN ? (" · " + stagedN + " queued") : "");
    var dotV = L.byId("lib-verify-dot");
    if (dotV) dotV.innerHTML = pend ? '<span class="lib-dot warn"></span>' : "";

    var fromHost = L.byId("lib-from-crumb");
    if (fromHost) {
      if (st.fromCard && !st.staticExport) {
        var parts = st.fromCard.split("/");
        var href = "/t/" + encodeURIComponent(parts[0]) + "/c/" + encodeURIComponent(parts[1] || "");
        fromHost.innerHTML = '<a class="lib-from-crumb" href="' + esc(href) + '">&larr; Back to ' + esc(st.fromCard) + "</a>";
      } else fromHost.innerHTML = "";
    }

    var deltaHost = L.byId("lib-delta-host");
    if (deltaHost) {
      if (st.agentDeltas.length) {
        var last = st.agentDeltas[st.agentDeltas.length - 1];
        deltaHost.innerHTML = '<button type="button" class="ctrl-xs lib-delta-btn" data-open-reader="' + esc(last.sourceId) + '" data-slug="' + esc(L.parseExKey(last.exKey).slug) + '">'
          + '<span class="lib-dot live"></span>' + esc(last.msg) + (st.agentDeltas.length > 1 ? (" (+" + (st.agentDeltas.length - 1) + ")") : "") + "</button>";
      } else deltaHost.innerHTML = "";
    }

    // Permanent Reader-only layout switcher in .lib-header-right -> ZERO Excerpts trap!
    var layHost = L.byId("lib-reader-layout-host");
    if (layHost) {
      if (st.tab === "reader") {
        var src = L.findSource(st.activePaperId) || st.snap.sources[0];
        var canDoc = L.hasDoc(src);
        var eff = L.effectiveReaderLayout(src);
        layHost.innerHTML = '<div class="ms-seg" role="group" aria-label="Excerpts pane layout">'
          + '<button type="button" class="' + (eff === "excerpts" ? "is-active" : "") + '" data-layout="excerpts">Excerpts</button>'
          + '<button type="button" class="' + (eff === "split" ? "is-active" : "") + '" data-layout="split"' + (canDoc ? "" : ' disabled title="No local PDF or transcript attached"') + ">Split</button>"
          + '<button type="button" class="' + (eff === "source" ? "is-active" : "") + '" data-layout="source"' + (canDoc ? "" : ' disabled title="No local PDF or transcript attached"') + ">Document</button>"
          + '</div><span class="lib-hdr-div"></span>';
      } else layHost.innerHTML = "";
    }

    var addBtn = L.byId("lib-add-source-btn");
    if (addBtn) addBtn.classList.toggle("primary", st.tab === "sources");

    L.renderIssuesPopover();
  };

  /* ---------- Navigation & URL Sync ---------- */
  L.openInReader = function (sid, slug, page, saveBackCrumb) {
    var st = L.state;
    if (st.staticExport) { window.location = L.sourceUrl(sid, slug || null, "reader"); return; }
    if (!L.confirmDiscardDirty()) return;
    var src = L.findSource(sid);
    if (!src) return;
    if (saveBackCrumb && st.tab === "reader" && st.activePaperId && st.activePaperId !== sid) {
      var prevS = L.findSource(st.activePaperId);
      if (prevS) st.backCrumb = { sid: prevS.id, ref: prevS._ref || prevS.id, slug: st.activeExSlug, page: st.activePage };
    } else if (!saveBackCrumb) st.backCrumb = null;

    if (st.fullModal) L.closeFullSourceModal();
    st.tab = "reader";
    if (st.openPaperIds.indexOf(sid) === -1) st.openPaperIds.unshift(sid);
    if (st.openPaperIds.length > 12) st.openPaperIds = st.openPaperIds.slice(0, 12);
    L.saveOpenPapers();
    st.activePaperId = sid;
    st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null;
    st.searchOpen = false; st.issuesOpen = false; st.railFilter = "";

    var ordered = L.orderedExcerpts(src);
    var ex = slug ? ordered.find(function (e) { return e.slug === slug; }) : null;
    if (!ex && page) ex = ordered.find(function (e) { return e.page_start === page; }) || null;
    if (!ex && !page) ex = ordered[0] || null;
    st.activeExSlug = ex ? ex.slug : null;
    st.activePage = page || (ex && ex.page_start) || 1;
    L.renderAll({ preserveScroll: false });
    if (st.activeExSlug) {
      requestAnimationFrame(function () {
        var row = L.byId("ex-" + src.id + "__" + st.activeExSlug);
        if (row) row.scrollIntoView({ behavior: "smooth", block: "nearest" });
      });
    }
  };

  L.syncUrl = function (opts) {
    var st = L.state;
    if (!st || st.staticExport || (opts && opts.skipUrl) || !window.history || typeof window.history.pushState !== "function") return;
    var sid = null, slug = null;
    if (st.tab === "reader") { sid = st.activePaperId; slug = st.activeExSlug; }
    else if (st.tab === "verify") { sid = st.verifyPaperId; slug = st.verifyExSlug; }
    var nextUrl = L.sourceUrl(sid, slug, st.tab);
    if (nextUrl !== location.pathname + location.search) {
      try {
        if (opts && opts.replace) history.replaceState({ lib: 1 }, "", nextUrl);
        else history.pushState({ lib: 1 }, "", nextUrl);
        if (typeof window.autocrankSyncNavUrl === "function") window.autocrankSyncNavUrl();
      } catch (_) {}
    }
  };

  /* ---------- Main Render Coordinator ---------- */
  L.renderAll = function (opts) {
    var st = L.state;
    if (!st) return;
    var o = opts || {};
    var prevScroll = 0;
    if (o.preserveScroll) {
      var curSc = L.byId(st.tab === "sources" ? "lib-sources-scroll" : st.tab === "reader" ? "lib-reader-scroll" : "lib-verify-scroll");
      if (curSc) prevScroll = curSc.scrollTop;
    }

    L.renderChrome();
    L.renderSearchPopover();

    var host = L.byId("lib-workspace");
    if (!host) return;
    if (st.tab === "sources") {
      host.innerHTML = L.renderSourcesView();
      L.renderMath(host);
      var sortSel = L.byId("lib-src-sort");
      if (sortSel) sortSel.onchange = function (ev) { st.sortKey = ev.target.value; L.savePref("autocrank_lib_sort_key", st.sortKey); L.renderAll({ preserveScroll: false, skipUrl: true }); };
      if (o.preserveScroll) { var sc = L.byId("lib-sources-scroll"); if (sc) sc.scrollTop = prevScroll; }
    } else if (st.tab === "reader") {
      host.innerHTML = L.renderReaderTab();
      if (o.preserveScroll) { var rsc = L.byId("lib-reader-scroll"); if (rsc) rsc.scrollTop = prevScroll; }
      L.renderPaneMathLazy(host, !!o.preserveScroll);
      L.mountReaderDocument();
      bindReaderInputs();
    } else {
      host.innerHTML = L.renderVerifyTab();
      if (o.preserveScroll) { var vsc = L.byId("lib-verify-scroll"); if (vsc) vsc.scrollTop = prevScroll; }
      L.renderPaneMathLazy(host, !!o.preserveScroll);
      L.mountVerifyWitness();
    }
    L.syncUrl(o);
  };

  function bindReaderInputs() {
    var st = L.state;
    var rs = L.byId("lib-rail-search");
    if (rs) {
      rs.oninput = function (ev) {
        st.railFilter = ev.target.value;
        st.railSearchIdx = 0;
        if (!L.patchRailPopoverInPlace || !L.patchRailPopoverInPlace()) {
          var pos = ev.target.selectionStart;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var rs2 = L.byId("lib-rail-search");
          if (rs2) { rs2.focus(); try { rs2.setSelectionRange(pos, pos); } catch (_) {} }
        }
      };
      rs.onkeydown = function (ev) {
        var rows = document.querySelectorAll("#lib-rail-pop .lib-pop-row");
        if (ev.key === "ArrowDown" && rows.length) { ev.preventDefault(); st.railSearchIdx = Math.min(rows.length - 1, st.railSearchIdx + 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.railSearchIdx); }); }
        else if (ev.key === "ArrowUp" && rows.length) { ev.preventDefault(); st.railSearchIdx = Math.max(0, st.railSearchIdx - 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.railSearchIdx); }); }
        else if (ev.key === "Enter" && rows[st.railSearchIdx]) { ev.preventDefault(); rows[st.railSearchIdx].click(); }
      };
    }
    var pi = L.byId("lib-reader-pg-inp");
    if (pi) pi.onchange = function (ev) {
      var pg = parseInt(ev.target.value, 10) || 1;
      st.activePage = pg;
      L.scrollReaderDocToPage(pg);
    };
  }

  /* ---------- Incremental Detail Patching (never clobbers live editors or PDF scroll!) ---------- */
  L.onDetailLoaded = function (sid) {
    if (!L.state || !sid) return;
    detailLoadedPending.add(sid);
    if (!detailLoadedRaf) detailLoadedRaf = requestAnimationFrame(flushDetailLoaded);
  };

  function flushDetailLoaded() {
    detailLoadedRaf = 0;
    var sids = Array.from(detailLoadedPending);
    detailLoadedPending.clear();
    var st = L.state;
    if (!st || !sids.length) return;
    if (st.fullModal && sids.indexOf(st.fullModal.sourceId) >= 0) L.renderFullSourceModal();
    if (st.tab === "sources" && st.previewSourceId && sids.indexOf(st.previewSourceId) >= 0) {
      L.patchSourcesPreviewInPlace();
      return;
    }
    if (st.editingFullKey || st.editingNoteKey) return;
    if (st.tab === "reader" && sids.indexOf(st.activePaperId) >= 0) {
      var src = L.findSource(st.activePaperId);
      var det = L.detailCache.get(st.activePaperId);
      // Patch left column in place; mount full PNG stack if pdf_page_count just arrived!
      var prevTop = (L.byId("lib-reader-scroll") || {}).scrollTop || 0;
      var tmp = document.createElement("div");
      tmp.innerHTML = L.renderReaderTab();
      var oldLeft = L.byId("lib-excerpts-col"), newLeft = tmp.querySelector("#lib-excerpts-col");
      if (oldLeft && newLeft) {
        oldLeft.replaceWith(newLeft);
        var sc2 = L.byId("lib-reader-scroll"); if (sc2) sc2.scrollTop = prevTop;
        L.renderPaneMathLazy(newLeft, prevTop > 0);
      }
      var curCanvas = L.byId("lib-doc-canvas");
      var needStack = det && det.pdf_page_count && curCanvas && curCanvas.getAttribute("data-stack-src") !== src.id;
      var isTr = src && L.docModeFor(src) === "transcript";
      if (needStack || isTr) {
        var oldRight = L.byId("lib-source-col"), newRight = tmp.querySelector("#lib-source-col");
        if (oldRight && newRight) {
          oldRight.replaceWith(newRight);
          L.renderPaneMathLazy(newRight, false);
          L.mountReaderDocument();
          bindReaderInputs();
        }
      }
      return;
    }
    if (st.tab === "verify" && sids.indexOf(st.verifyPaperId) >= 0) {
      L.renderAll({ preserveScroll: true, skipUrl: true });
    }
  }

  function openActionMenu(exKey, btn) {
    var menu = L.byId("lib-action-menu");
    var found = L.findExcerptByKey(exKey);
    if (!menu || !found) return;
    var src = found.src, ex = found.ex;
    var promptUrl = "/library/" + encodeURIComponent(src.id) + "/e/" + encodeURIComponent(ex.slug) + "/context-prompt";
    menu.innerHTML = '<button type="button" role="menuitem" data-audit-claim="' + esc(exKey) + '">Audit as claim&hellip;</button>'
      + '<button type="button" role="menuitem" data-open-suspect="' + esc(exKey) + '">' + (ex.suspect ? "Resolve suspect flag…" : "Flag as suspect…") + "</button>"
      + '<button type="button" role="menuitem" data-open-erratum="' + esc(exKey) + '">' + (ex.erratum ? "Edit erratum…" : "Record erratum…") + "</button>"
      + '<button type="button" role="menuitem" data-copy-prompt="' + esc(promptUrl) + '">Copy agent context</button>';
    var r = btn.getBoundingClientRect();
    menu.hidden = false;
    menu.style.top = Math.min(window.innerHeight - 160, r.bottom + 4) + "px";
    menu.style.left = Math.max(8, r.right - 176) + "px";
  }

  /* ---------- Event Delegation & Global Listeners ---------- */
  function bindEvents() {
    var dragging = false;
    document.addEventListener("mousedown", function (ev) {
      if (ev.target && ev.target.id === "lib-splitter") {
        dragging = true; ev.target.classList.add("dragging"); ev.preventDefault();
      }
    });
    document.addEventListener("mousemove", function (ev) {
      if (!dragging) return;
      var sp = L.byId("lib-split-two"); if (!sp) return;
      var r = sp.getBoundingClientRect();
      L.state.splitPct = Math.round(Math.max(28, Math.min(72, ((ev.clientX - r.left) / r.width) * 100)) * 10) / 10;
      sp.style.setProperty("--lib-split-pct", L.state.splitPct + "%");
    });
    document.addEventListener("mouseup", function () {
      if (!dragging) return;
      dragging = false;
      var s = L.byId("lib-splitter"); if (s) s.classList.remove("dragging");
      L.savePref("autocrank_lib_split_pct", L.state.splitPct);
    });

    document.addEventListener("submit", function (ev) {
      var form = ev.target;
      if (!form || !form.matches) return;
      if (form.matches("form.lib-hash-editor")) {
        ev.preventDefault();
        var sub = ev.submitter;
        L.saveHashEditor(form, !!(sub && sub.getAttribute("data-he-stage") === "1"));
      } else if (form.matches("form.lib-note-ed")) {
        ev.preventDefault();
        L.saveQuickNote(form);
      }
    });

    document.addEventListener("input", function (ev) {
      var st = L.state;
      var t = ev.target;
      if (!st || !t || !t.getAttribute) return;
      if (t.matches("form.lib-note-ed textarea")) { window.AUTOCRANK_DIRTY = true; return; }
      var df = t.getAttribute("data-draft-field");
      if (!df) return;
      var ek = t.getAttribute("data-draft-ex"), found = L.findExcerptByKey(ek);
      if (!found) return;
      if (!st.activeDraft || st.activeDraft.exKey !== ek) {
        st.activeDraft = {
          exKey: ek, baseSha: found.ex.raw_sha256, baseHash: found.ex.body_hash,
          locator: found.ex.locator || "", pages: found.ex.pages || "",
          stmt: found.ex.verbatim_text || "", notes: found.ex.notes_text || "",
          convs: (found.ex.conventions || []).slice()
        };
      }
      st.activeDraft[df] = t.value;
      window.AUTOCRANK_DIRTY = true;
      var lbl = L.byId("lib-ed-status"); if (lbl) lbl.textContent = "Unsaved changes";
      if (df === "stmt") {
        var val = t.value;
        if (hePreviewDebounce) clearTimeout(hePreviewDebounce);
        hePreviewDebounce = setTimeout(function () {
          hePreviewDebounce = null;
          var prev = L.byId("lib-he-preview");
          if (prev) { prev.textContent = val; L.renderMath(prev); }
        }, 120);
      }
    });

    document.addEventListener("change", function (ev) {
      var st = L.state, t = ev.target;
      if (!st || !t || !t.getAttribute) return;
      var addConvEx = t.getAttribute("data-draft-conv-add");
      if (addConvEx && t.value) {
        var found = L.findExcerptByKey(addConvEx);
        if (found) {
          if (!st.activeDraft || st.activeDraft.exKey !== addConvEx) {
            st.activeDraft = { exKey: addConvEx, baseSha: found.ex.raw_sha256, baseHash: found.ex.body_hash, locator: found.ex.locator || "", pages: found.ex.pages || "", stmt: found.ex.verbatim_text || "", notes: found.ex.notes_text || "", convs: (found.ex.conventions || []).slice() };
          }
          if (st.activeDraft.convs.indexOf(t.value) === -1) st.activeDraft.convs.push(t.value);
          window.AUTOCRANK_DIRTY = true;
          var row = L.byId("lib-he-conv-row");
          if (row) { row.innerHTML = L.renderDraftConvsInner(found.src, addConvEx, st.activeDraft.convs); L.renderMath(row); }
        }
        return;
      }
      var bulkSid = t.getAttribute("data-bulk-chk");
      if (bulkSid) {
        if (t.checked) st.selectedSources.add(bulkSid);
        else st.selectedSources.delete(bulkSid);
        L.syncSelectionDomInPlace();
      }
    });

    document.addEventListener("click", function (ev) {
      var st = L.state;
      var t = ev.target;
      if (!st || !t || !t.closest) return;

      var menu = L.byId("lib-action-menu");
      if (menu && !menu.hidden && !t.closest("#lib-action-menu") && !t.closest("[data-open-menu]")) menu.hidden = true;
      if (st.issuesOpen && !t.closest("#lib-issues-anchor")) { st.issuesOpen = false; L.renderIssuesPopover(); }
      if (st.searchOpen && !t.closest("#lib-search-wrap")) { st.searchOpen = false; L.renderSearchPopover(); }
      if (st.filterPopOpen && !t.closest("#lib-sub-tools-host")) { st.filterPopOpen = false; L.renderAll({ preserveScroll: true, skipUrl: true }); }

      var tabBtn = t.closest("[data-lib-tab]");
      if (tabBtn) {
        var nextTab = tabBtn.getAttribute("data-lib-tab");
        if (nextTab && nextTab !== st.tab && L.confirmDiscardDirty()) {
          if (st.tab === "reader" && nextTab === "verify" && st.activePaperId) {
            var curS = L.findSource(st.activePaperId);
            if (curS && L.pendingExs(curS).length) st.verifyPaperId = curS.id;
          }
          st.tab = nextTab; st.issuesOpen = false; st.searchOpen = false; st.filterPopOpen = false;
          L.renderAll({ preserveScroll: false });
        }
        return;
      }

      if (t.closest("[data-lib-add-open]")) { L.openAddSourceDialog("quick"); return; }
      var preset = t.closest("[data-onboard-preset]");
      if (preset) { L.openAddSourceDialog(preset.getAttribute("data-onboard-preset") === "arxiv" ? "quick" : "manual"); return; }

      if (t.closest("#lib-issues-btn")) { st.issuesOpen = !st.issuesOpen; st.searchOpen = false; L.renderIssuesPopover(); return; }
      if (t.closest("#lib-shortcuts-btn")) { L.openShortcutsModal(); return; }

      var layBtn = t.closest("[data-layout]");
      if (layBtn && !layBtn.disabled) {
        st.readerLayout = layBtn.getAttribute("data-layout");
        L.savePref("autocrank_lib_reader_layout", st.readerLayout);
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var openModalBtn = t.closest("[data-open-full-modal]");
      if (openModalBtn) {
        L.openFullSourceModal(openModalBtn.getAttribute("data-open-full-modal"), parseInt(openModalBtn.getAttribute("data-page"), 10) || null, null);
        return;
      }

      var mPg = t.closest("[data-modal-pg]");
      if (mPg && st.fullModal) {
        var dlg = L.byId("lib-full-modal");
        if (dlg && typeof dlg._scrollModalTo === "function") dlg._scrollModalTo(parseInt(mPg.getAttribute("data-modal-pg"), 10) || 1);
        return;
      }

      var rPg = t.closest("[data-reader-pg]");
      if (rPg && !rPg.disabled) {
        var np = Math.max(1, parseInt(rPg.getAttribute("data-reader-pg"), 10) || 1);
        st.activePage = np;
        L.scrollReaderDocToPage(np);
        return;
      }

      var vPg = t.closest("[data-verify-pg]");
      if (vPg && !vPg.disabled) {
        var curP = L.findSource(st.verifyPaperId);
        if (curP) {
          var vp = Math.max(1, parseInt(vPg.getAttribute("data-verify-pg"), 10) || 1);
          st.verifyViewPage = vp;
          var curEx = curP.excerpts.find(function (e) { return e.slug === st.verifyExSlug; });
          var sc = L.byId("lib-source-col");
          if (sc) { sc.innerHTML = L.renderSourceDocumentPane(curP, vp, { isVerify: true, verifyEx: curEx }); L.mountVerifyWitness(); }
        }
        return;
      }

      var openR = t.closest("[data-open-reader]");
      if (openR) {
        L.openInReader(openR.getAttribute("data-open-reader"), openR.getAttribute("data-slug") || null, parseInt(openR.getAttribute("data-pg"), 10) || null, false);
        return;
      }

      var openV = t.closest("[data-open-verify-src], [data-goto-verify]");
      if (openV) {
        if (!L.confirmDiscardDirty()) return;
        var vsid = openV.getAttribute("data-open-verify-src") || openV.getAttribute("data-goto-verify");
        var vslug = openV.getAttribute("data-slug") || null;
        st.tab = "verify"; st.verifyPaperId = vsid; st.verifyExSlug = vslug; st.verifyViewPage = null; st.issuesOpen = false;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var swP = t.closest("[data-switch-paper]");
      if (swP) { L.openInReader(swP.getAttribute("data-switch-paper"), null, null, false); return; }

      var clP = t.closest("[data-close-paper]");
      if (clP) {
        var cid = clP.getAttribute("data-close-paper");
        st.openPaperIds = st.openPaperIds.filter(function (id) { return id !== cid; });
        L.saveOpenPapers();
        if (st.activePaperId === cid) st.activePaperId = st.openPaperIds[0] || null;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var vpBtn = t.closest("[data-vpaper]");
      if (vpBtn) {
        if (!L.confirmDiscardDirty()) return;
        st.verifyPaperId = vpBtn.getAttribute("data-vpaper"); st.verifyExSlug = null; st.verifyViewPage = null;
        L.renderAll({ preserveScroll: false });
        return;
      }

      var dmBtn = t.closest("[data-doc-mode]");
      if (dmBtn) {
        st.docModeBySource[dmBtn.getAttribute("data-sid")] = dmBtn.getAttribute("data-doc-mode");
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var bucketBtn = t.closest("[data-src-bucket]");
      if (bucketBtn) { st.srcBucket = bucketBtn.getAttribute("data-src-bucket"); L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var viewBtn = t.closest("[data-src-view]");
      if (viewBtn) { st.sourcesView = viewBtn.getAttribute("data-src-view"); L.savePref("autocrank_lib_sources_view", st.sourcesView); L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var thF = t.closest("[data-set-thread]");
      if (thF) { st.filters.thread = thF.getAttribute("data-set-thread") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }
      var docF = t.closest("[data-set-doc]");
      if (docF) { st.filters.doc = docF.getAttribute("data-set-doc") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }
      var kindF = t.closest("[data-set-kind]");
      if (kindF) { st.filters.kind = kindF.getAttribute("data-set-kind") || ""; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); return; }

      var issueBtn = t.closest("[data-issue-act]");
      if (issueBtn) {
        var ik = issueBtn.getAttribute("data-issue-act"), isid = issueBtn.getAttribute("data-sid");
        var islug = issueBtn.getAttribute("data-slug") || null, ipg = parseInt(issueBtn.getAttribute("data-pg"), 10) || 1;
        st.issuesOpen = false; L.renderIssuesPopover();
        if (ik === "scan-flag") L.openFullSourceModal(isid, ipg, null);
        else if (ik === "missing-pdf") {
          var ms = L.findSource(isid);
          if (ms && ms.can_hydrate_remote && !st.readOnly) L.hydrateSource(isid);
          else L.openInReader(isid, null, null, false);
        } else L.openInReader(isid, islug, ipg, false);
        return;
      }

      var depBtn = t.closest("[data-toggle-dep]");
      if (depBtn) {
        var pk = depBtn.getAttribute("data-toggle-dep");
        var dsid = depBtn.getAttribute("data-dep-sid");
        if (st.openDepPeeks.has(pk)) st.openDepPeeks.delete(pk);
        else { st.openDepPeeks.add(pk); if (dsid) L.ensureSourceDetail(dsid); }
        L.renderAll({ preserveScroll: true, skipUrl: true });
        return;
      }

      var jumpDep = t.closest("[data-jump-dep-sid]");
      if (jumpDep) { L.openInReader(jumpDep.getAttribute("data-jump-dep-sid"), jumpDep.getAttribute("data-jump-dep-slug"), null, true); return; }

      var stageBtn = t.closest("[data-stage-key]");
      if (stageBtn) { L.stageAndAdvance(stageBtn.getAttribute("data-stage-key")); return; }

      var acceptTex = t.closest("[data-accept-tex]");
      if (acceptTex) {
        var ak = acceptTex.getAttribute("data-accept-tex"), sel = acceptTex.getAttribute("data-tex-sel");
        var af = L.findExcerptByKey(ak);
        if (af && !af.ex.suspect) {
          dom.postJson("/library/" + encodeURIComponent(af.src.id) + "/e/" + encodeURIComponent(af.ex.slug) + "/accept-tex", {
            expected_sha256: af.ex.raw_sha256, selector: sel
          }).then(function (res) {
            if (res.ok && res.body && res.body.ok) {
              L.showToast("Updated from arXiv .tex");
              L.fetchSnapshotState({ force: true });
            } else L.showToast((res.body && res.body.error) || "Accept TeX failed");
          });
        }
        return;
      }

      var keepEx = t.closest("[data-keep-ex]");
      if (keepEx) { L.dismissedTexDiffs.add(keepEx.getAttribute("data-keep-ex")); L.renderAll({ preserveScroll: true, skipUrl: true }); return; }

      var hydrateBtn = t.closest("[data-hydrate-src]");
      if (hydrateBtn) { L.hydrateSource(hydrateBtn.getAttribute("data-hydrate-src")); return; }

      var addExBtn = t.closest("[data-add-ex]");
      if (addExBtn) { L.openAddExcerptModal(addExBtn.getAttribute("data-add-ex"), parseInt(addExBtn.getAttribute("data-page"), 10) || null); return; }

      var clearFlagsBtn = t.closest("[data-confirm-clear-flags]");
      if (clearFlagsBtn) { L.openClearScanFlagsModal(clearFlagsBtn.getAttribute("data-confirm-clear-flags")); return; }

      var auditBtn = t.closest("[data-audit-claim]");
      if (auditBtn) { if (menu) menu.hidden = true; L.openAuditAsClaimModal(auditBtn.getAttribute("data-audit-claim")); return; }

      var suspBtn = t.closest("[data-open-suspect]");
      if (suspBtn) { if (menu) menu.hidden = true; L.openSuspectModal(suspBtn.getAttribute("data-open-suspect")); return; }

      var errBtn = t.closest("[data-open-erratum]");
      if (errBtn) { if (menu) menu.hidden = true; L.openErratumModal(errBtn.getAttribute("data-open-erratum")); return; }

      var menuBtn = t.closest("[data-open-menu]");
      if (menuBtn) { openActionMenu(menuBtn.getAttribute("data-open-menu"), menuBtn); return; }

      var copyRef = t.closest("[data-copy-ref]");
      if (copyRef) {
        var r = copyRef.getAttribute("data-copy-ref"), cst = copyRef.getAttribute("data-st");
        L.copyText(r, cst === "verified" ? ("Copied " + r) : ("Copied " + r + " (" + cst + ")"));
        return;
      }
      var copyCite = t.closest("[data-copy-cite]");
      if (copyCite) {
        var ck = copyCite.getAttribute("data-copy-cite"), cl = copyCite.getAttribute("data-loc");
        L.copyText(cl ? ("\\cite[" + cl + "]{" + ck + "}") : ("\\cite{" + ck + "}"), "Copied \\cite{" + ck + "}");
        return;
      }
      var copyPrompt = t.closest("[data-copy-prompt]");
      if (copyPrompt) {
        if (menu) menu.hidden = true;
        fetch(copyPrompt.getAttribute("data-copy-prompt")).then(function (r) { return r.ok ? r.text() : ""; }).then(function (txt) {
          if (txt) L.copyText(txt, "Copied agent context");
        });
        return;
      }

      var draftConv = t.closest("[data-draft-conv]");
      if (draftConv) {
        var dk = draftConv.getAttribute("data-draft-conv"), dex = draftConv.getAttribute("data-draft-ex");
        var dfound = L.findExcerptByKey(dex);
        if (dfound) {
          if (!st.activeDraft || st.activeDraft.exKey !== dex) {
            st.activeDraft = { exKey: dex, baseSha: dfound.ex.raw_sha256, baseHash: dfound.ex.body_hash, locator: dfound.ex.locator || "", pages: dfound.ex.pages || "", stmt: dfound.ex.verbatim_text || "", notes: dfound.ex.notes_text || "", convs: (dfound.ex.conventions || []).slice() };
          }
          var ci = st.activeDraft.convs.indexOf(dk);
          if (ci >= 0) st.activeDraft.convs.splice(ci, 1); else st.activeDraft.convs.push(dk);
          window.AUTOCRANK_DIRTY = true;
          var crow = L.byId("lib-he-conv-row");
          if (crow) { crow.innerHTML = L.renderDraftConvsInner(dfound.src, dex, st.activeDraft.convs); L.renderMath(crow); }
        }
        return;
      }

      var reloadDr = t.closest("[data-reload-draft]");
      if (reloadDr) { st.activeDraft = null; window.AUTOCRANK_DIRTY = false; L.renderAll({ preserveScroll: true, skipUrl: true }); return; }

      var actEl = t.closest("[data-act]");
      if (actEl) { handleNamedAction(actEl); return; }

      // Sources click #1 -> in-place preview patch (preserves native dblclick!)
      var srcRow = t.closest("[data-src-row]");
      if (srcRow && !t.closest("[data-stop]")) {
        var sid = srcRow.getAttribute("data-src-row");
        st.previewSourceId = sid;
        L.patchSourcesPreviewInPlace();
        return;
      }
      if (t.matches("[data-sources-ws]") && st.previewSourceId) {
        st.previewSourceId = null;
        L.patchSourcesPreviewInPlace();
        return;
      }

      // Reader & Verify excerpt row / outline click (in-place patching!)
      var exClick = t.closest("[data-ex-click], [data-ex-row]");
      if (exClick && !t.closest("[data-stop]")) {
        var slug = exClick.getAttribute("data-ex-click") || exClick.getAttribute("data-ex-row");
        var pg = parseInt(exClick.getAttribute("data-ex-page"), 10) || 1;
        var mode = exClick.getAttribute("data-ex-mode");
        if (mode === "verify") {
          if (exClick.classList.contains("queued-collapsed")) {
            st.expandedStaged.add(L.exKey(st.verifyPaperId, slug));
            st.verifyExSlug = slug; st.verifyViewPage = null;
            L.renderAll({ preserveScroll: true, skipUrl: true });
            return;
          }
          st.verifyExSlug = slug; st.verifyViewPage = null;
          var curP2 = L.findSource(st.verifyPaperId);
          var curE2 = curP2 && curP2.excerpts.find(function (e) { return e.slug === slug; });
          var sc2 = L.byId("lib-source-col");
          if (sc2 && curP2) {
            sc2.innerHTML = L.renderSourceDocumentPane(curP2, pg, { isVerify: true, verifyEx: curE2 });
            L.renderPaneMathLazy(sc2, false);
            L.mountVerifyWitness();
          }
          document.querySelectorAll("details.lib-tex-compare[data-substantive]").forEach(function (d) { d.open = false; });
          var ad = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] details.lib-tex-compare[data-substantive]');
          if (ad) ad.open = true;
          document.querySelectorAll("#lib-excerpts-col .lib-ex-row .ctrl-xs.primary").forEach(function (b) { b.classList.remove("primary"); });
          var npBtn = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] details[data-substantive] [data-accept-tex]')
            || document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"] .lib-ex-foot [data-stage-key]');
          if (npBtn && npBtn.classList.contains("ctrl-xs")) npBtn.classList.add("primary");
        } else {
          st.activeExSlug = slug; st.activePage = pg;
          L.scrollReaderDocToPage(pg);
        }
        document.querySelectorAll(".lib-ex-row.active, .lib-outline-item.active").forEach(function (el) { el.classList.remove("active"); });
        document.querySelectorAll('[data-ex-row="' + CSS.escape(slug) + '"], [data-ex-click="' + CSS.escape(slug) + '"]').forEach(function (el) { el.classList.add("active"); });
        if (exClick.hasAttribute("data-ex-click")) {
          var rowEl = document.querySelector('[data-ex-row="' + CSS.escape(slug) + '"]');
          if (rowEl) rowEl.scrollIntoView({ behavior: "smooth", block: "nearest" });
        }
      }
    });

    // Split double-click: Source row -> Reader; Excerpt header -> full edit; Note body -> lightweight note; Prose -> normal text select!
    document.addEventListener("dblclick", function (ev) {
      var st = L.state, t = ev.target;
      if (!st || !t || !t.closest || t.closest("[data-stop-dbl]")) return;
      if (!st.readOnly) {
        var noteDbl = t.closest("[data-note-dbl]");
        if (noteDbl) {
          ev.preventDefault();
          st.editingNoteKey = noteDbl.getAttribute("data-note-dbl"); st.editingFullKey = null;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var ta = L.byId("lib-quick-note-ta"); if (ta) ta.focus();
          return;
        }
        var headDbl = t.closest("[data-ex-head-dbl]");
        if (headDbl && !t.closest("[data-stop]")) {
          ev.preventDefault();
          st.editingFullKey = headDbl.getAttribute("data-ex-head-dbl"); st.editingNoteKey = null;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          var stTa = L.byId("lib-he-stmt"); if (stTa) stTa.focus();
          return;
        }
      }
      if (t.closest("[data-stop]")) return;
      var srcRow = t.closest("[data-src-row]");
      if (srcRow) L.openInReader(srcRow.getAttribute("data-src-row"), null, null, false);
    });

    var si = L.byId("lib-search-input");
    if (si) {
      si.addEventListener("input", function (ev) {
        var st = L.state;
        st.searchQuery = ev.target.value; st.searchActiveIdx = 0;
        st.searchOpen = !!st.searchQuery.trim();
        st.issuesOpen = false;
        L.renderSearchPopover();
        if (st.searchQuery.trim().length >= 2) L.triggerRemoteSearch(st.searchQuery.trim());
      });
      si.addEventListener("focus", function () {
        if (L.state.searchQuery.trim()) { L.state.searchOpen = true; L.renderSearchPopover(); }
      });
      si.addEventListener("keydown", function (ev) {
        var st = L.state;
        if (ev.key === "Escape") {
          ev.stopPropagation();
          if (st.searchOpen) { st.searchOpen = false; L.renderSearchPopover(); }
          else if (st.searchQuery) { st.searchQuery = ""; si.value = ""; L.renderSearchPopover(); }
          else si.blur();
          return;
        }
        var rows = document.querySelectorAll("#lib-search-popover .lib-sp-row");
        if (!st.searchOpen || !rows.length) return;
        if (ev.key === "ArrowDown") { ev.preventDefault(); st.searchActiveIdx = Math.min(rows.length - 1, st.searchActiveIdx + 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.searchActiveIdx); }); }
        else if (ev.key === "ArrowUp") { ev.preventDefault(); st.searchActiveIdx = Math.max(0, st.searchActiveIdx - 1); rows.forEach(function (r, i) { r.classList.toggle("is-hi", i === st.searchActiveIdx); }); }
        else if (ev.key === "Enter" && rows[st.searchActiveIdx]) { ev.preventDefault(); rows[st.searchActiveIdx].click(); }
      });
    }
    var sClr = L.byId("lib-search-clear");
    if (sClr) sClr.onclick = function () { L.state.searchQuery = ""; if (si) si.value = ""; L.state.searchOpen = false; L.renderSearchPopover(); };

    document.addEventListener("keydown", function (ev) {
      var st = L.state;
      if (!st) return;
      var tag = (ev.target && ev.target.tagName || "").toLowerCase();
      var inInput = tag === "input" || tag === "textarea" || tag === "select" || !!(ev.target && ev.target.isContentEditable);

      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        var f1 = document.querySelector("form.lib-hash-editor");
        if (f1) { ev.preventDefault(); L.saveHashEditor(f1, st.tab === "verify"); return; }
        var f2 = document.querySelector("form.lib-note-ed");
        if (f2) { ev.preventDefault(); L.saveQuickNote(f2); return; }
        var pcBtn = L.byId("lib-pc-commit");
        if (pcBtn && !pcBtn.disabled && L.isAnyDialogOpen()) { ev.preventDefault(); pcBtn.click(); return; }
        if (st.tab === "verify" && L.getActiveStagedList().length && !L.isAnyDialogOpen()) { ev.preventDefault(); L.openPreCommitModal([]); return; }
      }

      if (ev.key === "Escape") {
        var menu = L.byId("lib-action-menu"); if (menu && !menu.hidden) { menu.hidden = true; return; }
        if (st.searchOpen) { st.searchOpen = false; L.renderSearchPopover(); return; }
        if (st.issuesOpen) { st.issuesOpen = false; L.renderIssuesPopover(); return; }
        if (st.filterPopOpen) { st.filterPopOpen = false; L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
        if (st.openDepPeeks.size) { st.openDepPeeks.clear(); L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
        if ((st.editingFullKey || st.editingNoteKey) && !L.isAnyDialogOpen()) {
          if (inInput) { ev.target.blur(); L.showToast("Press Esc again to cancel edit"); return; }
          st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null; window.AUTOCRANK_DIRTY = false;
          L.renderAll({ preserveScroll: true, skipUrl: true });
          return;
        }
        if (st.tab === "sources" && st.selectedSources.size && !L.isAnyDialogOpen()) { st.selectedSources.clear(); L.syncSelectionDomInPlace(); return; }
        if (st.tab === "sources" && st.previewSourceId && !L.isAnyDialogOpen()) { st.previewSourceId = null; L.patchSourcesPreviewInPlace(); return; }
        return;
      }

      if (inInput || L.isAnyDialogOpen() || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if (ev.key === "/") { ev.preventDefault(); if (si) { si.focus(); si.select(); } return; }
      if (ev.key === "?") { ev.preventDefault(); L.openShortcutsModal(); return; }
      if (ev.key === "[" && (st.tab === "reader" || st.tab === "verify")) { ev.preventDefault(); st.railCollapsed = !st.railCollapsed; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); return; }
      if (ev.key === "p" && st.tab === "reader") { ev.preventDefault(); if (st.railCollapsed) { st.railCollapsed = false; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); } var rs = L.byId("lib-rail-search"); if (rs) rs.focus(); return; }
      if (ev.key === "1" || ev.key === "2" || ev.key === "3") {
        var map = { "1": "sources", "2": "reader", "3": "verify" };
        if (st.tab !== map[ev.key] && L.confirmDiscardDirty()) { st.tab = map[ev.key]; L.renderAll({ preserveScroll: false }); }
        return;
      }
      if (st.tab === "sources") {
        var vis = L.getVisibleSourcesForSubtab().visibleIds;
        if (!vis.length) return;
        var idx = vis.indexOf(st.previewSourceId);
        if (ev.key === "j") {
          ev.preventDefault();
          st.previewSourceId = vis[idx < 0 ? 0 : Math.min(vis.length - 1, idx + 1)];
          L.patchSourcesPreviewInPlace();
          var r = document.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]'); if (r) r.scrollIntoView({ block: "nearest" });
        } else if (ev.key === "k") {
          ev.preventDefault();
          st.previewSourceId = vis[idx < 0 ? 0 : Math.max(0, idx - 1)];
          L.patchSourcesPreviewInPlace();
          var r2 = document.querySelector('[data-src-row="' + CSS.escape(st.previewSourceId) + '"]'); if (r2) r2.scrollIntoView({ block: "nearest" });
        } else if (ev.key === "Enter" && st.previewSourceId && tag !== "button" && tag !== "a") {
          ev.preventDefault(); L.openInReader(st.previewSourceId, null, null, false);
        }
      } else if (st.tab === "verify") {
        L.handleVerifyKeydown(ev);
      }
    });

    if (typeof window.matchMedia === "function") {
      var mq = window.matchMedia("(max-width: 1420px)");
      var onMq = function (e) {
        if (L.state && !L.state.railManual) {
          L.state.railCollapsed = e.matches;
          if (L.state.tab === "reader" || L.state.tab === "verify") L.renderAll({ preserveScroll: true, skipUrl: true });
        }
      };
      if (mq.addEventListener) mq.addEventListener("change", onMq);
    }

    window.addEventListener("popstate", function () {
      var st = L.state;
      if (!st || st.staticExport || !/^\/library(\/|$)/.test(location.pathname)) return;
      if (!L.confirmDiscardDirty()) { L.syncUrl({ replace: true }); return; }
      var sp = new URLSearchParams(location.search || "");
      var tabQ = sp.get("tab");
      var m = location.pathname.match(/^\/library\/([^/]+)(?:\/e\/([^/]+))?$/);
      if (m) {
        var sid = decodeURIComponent(m[1]), ex = m[2] ? decodeURIComponent(m[2]) : null;
        st.tab = (tabQ === "sources" || tabQ === "verify" || tabQ === "reader") ? tabQ : "reader";
        if (st.openPaperIds.indexOf(sid) === -1) st.openPaperIds.unshift(sid);
        st.activePaperId = sid; st.activeExSlug = ex;
        if (st.tab === "verify") { st.verifyPaperId = sid; st.verifyExSlug = ex; }
      } else {
        st.tab = (tabQ === "reader" || tabQ === "verify") ? tabQ : "sources";
      }
      L.renderAll({ preserveScroll: false, skipUrl: true });
    });
  }

  function handleNamedAction(el) {
    var st = L.state;
    var a = el.getAttribute("data-act");
    if (a === "toggle-rail") { st.railCollapsed = !st.railCollapsed; st.railManual = true; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "close-preview") { st.previewSourceId = null; L.patchSourcesPreviewInPlace(); }
    else if (a === "toggle-shelf") { st.shelfExpanded = !st.shelfExpanded; L.savePref("autocrank_lib_shelf_exp", st.shelfExpanded); L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "shelf-more") { st.shelfShowLimit += 40; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "toggle-filter-pop") { st.filterPopOpen = !st.filterPopOpen; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "clear-all-filters") { st.filters = { thread: "", kind: "", doc: "", query: "" }; st.filterPopOpen = false; L.renderAll({ preserveScroll: false, skipUrl: true }); }
    else if (a === "clear-src-query") { st.filters.query = ""; L.renderAll({ preserveScroll: false, skipUrl: true }); }
    else if (a === "clear-sel") { st.selectedSources.clear(); L.syncSelectionDomInPlace(); }
    else if (a === "toggle-vis-sel") {
      var vis = L.getVisibleSourcesForSubtab().visibleIds;
      var all = vis.length > 0 && vis.every(function (id) { return st.selectedSources.has(id); });
      vis.forEach(function (id) { if (all) st.selectedSources.delete(id); else st.selectedSources.add(id); });
      L.syncSelectionDomInPlace();
    } else if (a === "bulk-open-reader") {
      var ids = Array.from(st.selectedSources);
      ids.slice(0, 8).forEach(function (id) { if (st.openPaperIds.indexOf(id) === -1) st.openPaperIds.unshift(id); });
      L.saveOpenPapers(); st.selectedSources.clear();
      if (ids[0]) L.openInReader(ids[0], null, null, false);
    } else if (a === "bulk-copy-bib") {
      var bib = Array.from(st.selectedSources).map(L.findSource).filter(Boolean).map(L.formatBibtexEntry).join("\n\n");
      L.copyText(bib, "Copied BibTeX (" + st.selectedSources.size + ")");
    } else if (a === "open-thread-reader") {
      var scoped = L.getScopedSources();
      scoped.slice(0, 8).forEach(function (s) { if (st.openPaperIds.indexOf(s.id) === -1) st.openPaperIds.unshift(s.id); });
      L.saveOpenPapers();
      if (scoped[0]) L.openInReader(scoped[0].id, null, null, false);
    } else if (a === "src-edit-meta") { L.openEditSourceModal(el.getAttribute("data-sid")); }
    else if (a === "toggle-notation") {
      var nsid = el.getAttribute("data-sid");
      st.notOpenBySource[nsid] = !st.notOpenBySource[nsid];
      if (!L.patchNotationInPlace || !L.patchNotationInPlace(nsid)) L.renderAll({ preserveScroll: true, skipUrl: true });
    }
    else if (a === "toggle-all-notes") {
      st.notesExpandedAll = !st.notesExpandedAll;
      st.noteOpenOverrides = {};
      if (!L.patchNotesInPlace || !L.patchNotesInPlace(null)) L.renderAll({ preserveScroll: true, skipUrl: true });
    }
    else if (a === "toggle-note-open") {
      var nk = el.getAttribute("data-key");
      var cur = (nk in st.noteOpenOverrides) ? st.noteOpenOverrides[nk] : st.notesExpandedAll;
      st.noteOpenOverrides[nk] = !cur;
      if (!L.patchNotesInPlace || !L.patchNotesInPlace(nk)) L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "edit-full") { st.editingFullKey = el.getAttribute("data-key"); st.editingNoteKey = null; L.renderAll({ preserveScroll: true, skipUrl: true }); var ta = L.byId("lib-he-stmt"); if (ta) ta.focus(); }
    else if (a === "edit-note") { st.editingNoteKey = el.getAttribute("data-key"); st.editingFullKey = null; L.renderAll({ preserveScroll: true, skipUrl: true }); var nta = L.byId("lib-quick-note-ta"); if (nta) nta.focus(); }
    else if (a === "cancel-edit") { st.editingFullKey = null; st.editingNoteKey = null; st.activeDraft = null; window.AUTOCRANK_DIRTY = false; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "toggle-dark-paper") {
      st.darkPaper = !st.darkPaper;
      L.savePref("autocrank_lib_dark_paper", st.darkPaper);
      var patchedDark = false;
      ["lib-doc-canvas", "lib-verify-pdf-stage"].forEach(function (cid) {
        var c = L.byId(cid);
        if (c) { c.classList.toggle("is-dark-paper", st.darkPaper); patchedDark = true; }
      });
      if (patchedDark) {
        document.querySelectorAll('[data-act="toggle-dark-paper"]').forEach(function (btn) {
          btn.classList.toggle("active", st.darkPaper);
          btn.setAttribute("aria-pressed", String(st.darkPaper));
          btn.textContent = st.darkPaper ? "Paper: Dark" : "Paper: Light";
        });
      } else {
        L.renderAll({ preserveScroll: true, skipUrl: true });
      }
    }
    else if (a === "toggle-dark-paper-modal") {
      st.darkPaper = !st.darkPaper; L.savePref("autocrank_lib_dark_paper", st.darkPaper);
      var mc = L.byId("lib-qv-canvas"); if (mc) mc.classList.toggle("is-dark-paper", st.darkPaper);
      el.classList.toggle("active", st.darkPaper); el.setAttribute("aria-pressed", String(st.darkPaper));
      el.textContent = st.darkPaper ? "Paper: Dark" : "Paper: Light";
    } else if (a === "toggle-hires") { st.hires = !st.hires; L.renderAll({ preserveScroll: true, skipUrl: true }); }
    else if (a === "close-full-modal") { L.closeFullSourceModal(); }
    else if (a === "close-issues") { st.issuesOpen = false; L.renderIssuesPopover(); }
    else if (a === "clear-search") { st.searchQuery = ""; var si = L.byId("lib-search-input"); if (si) si.value = ""; st.searchOpen = false; L.renderSearchPopover(); }
    else if (a === "commit-src-filter") { st.filters.query = st.searchQuery.trim(); st.searchOpen = false; st.tab = "sources"; L.renderAll({ preserveScroll: false }); }
    else if (a === "use-back-crumb" && st.backCrumb) { var bc = st.backCrumb; st.backCrumb = null; L.openInReader(bc.sid, bc.slug, bc.page, false); }
    else if (a === "toggle-staged-expand") {
      var sk = el.getAttribute("data-key");
      if (st.expandedStaged.has(sk)) st.expandedStaged.delete(sk); else st.expandedStaged.add(sk);
      L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "stage-paper") {
      var ps = L.findSource(el.getAttribute("data-sid"));
      if (ps) {
        var added = 0;
        L.pendingExs(ps).forEach(function (e) {
          var k = L.exKey(ps.id, e.slug);
          if (L.isCleanStageable(ps, e) && !L.isStagedFresh(ps, e)) {
            st.stagedMap.set(k, { body_hash: e.body_hash, raw_sha256: e.raw_sha256, action: "verify" });
            added++;
          }
        });
        L.showToast("Queued " + L.plural(added, "ready excerpt", "ready excerpts"));
        L.renderAll({ preserveScroll: true, skipUrl: true });
      }
    } else if (a === "clear-staged") {
      var prevEntries = Array.from(st.stagedMap.entries());
      st.stagedMap.clear(); st.expandedStaged.clear();
      L.showToast("Unstaged " + L.plural(prevEntries.length, "item", "items"), "Undo", function () {
        prevEntries.forEach(function (kv) { st.stagedMap.set(kv[0], kv[1]); });
        L.renderAll({ preserveScroll: true, skipUrl: true });
      });
      L.renderAll({ preserveScroll: true, skipUrl: true });
    } else if (a === "open-precommit") { L.openPreCommitModal([]); }
    else if (a === "update-ex-page") { L.updateExcerptPage(el.getAttribute("data-sid"), el.getAttribute("data-slug"), parseInt(el.getAttribute("data-pg"), 10) || 1); }
  }

  /* ---------- Cross-Shell Hooks (Single Global Definitions) ---------- */
  window.__autocrankIsLibTreeEditing = function () {
    var st = L.state;
    if (!st) return false;
    return !!(st.editingFullKey || st.editingNoteKey || st.issuesOpen || st.searchOpen || st.filterPopOpen || L.isAnyDialogOpen());
  };
  window.autocrankSoftRefreshLibrary = function () {
    if (!document.querySelector('[data-lib-root="1"]') || !L.state || L.state.staticExport) return false;
    L.fetchSnapshotState({ fromLiveSync: true });
    return true;
  };
  window.autocrankOnLibraryThreadChange = function (target) {
    if (!L.state || !target || L.state.activeThread === target) return;
    L.state.activeThread = target;
    L.detailCache.clear();
    L.detailPending.clear();
    L.fetchSnapshotState({ force: true });
  };

  function boot() {
    var root = L.byId("lib-app"), dataEl = L.byId("autocrank-library-data");
    if (!root || !dataEl) return;
    var payload = null;
    try { payload = JSON.parse(dataEl.textContent || "{}"); } catch (_) { return; }
    L.initFromBoot(payload);
    L.bindStaticDialogs();
    bindEvents();
    L.renderAll({ preserveScroll: false, skipUrl: true });
    if (L.state.flashErr) L.showToast(L.state.flashErr);
    else if (L.state.flashMsg) L.showToast(L.state.flashMsg);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot);
  else boot();
})();
