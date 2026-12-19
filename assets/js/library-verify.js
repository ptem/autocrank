(function () {
  "use strict";

  var L = window.autocrankLib;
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

    var footerHtml = '<div class="lib-verify-foot">'
      + '<div class="lib-verify-foot-left">'
      + "<span>" + totalStaged + " of " + L.totalPending() + " queued &middot; Source " + (curIdx + 1) + " of " + qPapers.length + "</span>"
      + (nextUnfinished ? '<button type="button" class="lib-txt-link live" data-vpaper="' + esc(nextUnfinished.id) + '">Next source: ' + esc(nextUnfinished._ref || nextUnfinished.id) + " &rarr;</button>"
          : (totalStaged > 0 ? '<button type="button" class="lib-txt-link live" data-act="open-precommit">All sources reviewed &middot; Review &amp; sign &rarr;</button>' : ""))
      + "</div>"
      + '<div class="lib-btn-row">'
      + (totalStaged ? '<button type="button" class="ctrl-xs ghost" data-act="clear-staged">Unstage all</button>' : "")
      + (!st.readOnly ? '<button type="button" class="ctrl-sm primary" id="lib-verify-commit-btn"' + (totalStaged ? "" : " disabled") + ' data-act="open-precommit">Review &amp; sign (' + totalStaged + ")</button>" : "")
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
      if (L.isExternalOnly(src)) st.extAttestedMap.set(key, ex.body_hash);
      st.stagedMap.set(key, { body_hash: ex.body_hash, raw_sha256: ex.raw_sha256, action: "verify" });
      st.expandedStaged.delete(key);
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
