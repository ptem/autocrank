window.__autocrankBoardOverlays = function (ctx) {
  var DATA = ctx.DATA;
  var inspLegend = ctx.inspLegend;
  var inspDetail = ctx.inspDetail;
  var inspDriver = ctx.inspDriver;
  var inspRefBtn = ctx.inspRefBtn;
  var inspCopyPrompt = ctx.inspCopyPrompt;
  var inspRefLive = ctx.inspRefLive;
  var inspSignoffBtn = ctx.inspSignoffBtn;
  var signoffBtn = ctx.signoffBtn;
  var previewBtn = ctx.previewBtn;
  var previewDrawer = ctx.previewDrawer;
  var drawerSash = ctx.drawerSash;
  var signoffModal = ctx.signoffModal;
  var modalTitle = ctx.modalTitle;
  var modalBody = ctx.modalBody;
  var modalClose = ctx.modalClose;
  var refLogModal = ctx.refLogModal;
  var refLogTitle = ctx.refLogTitle;
  var refLogStatus = ctx.refLogStatus;
  var refLogOpen = ctx.refLogOpen;
  var refLogClose = ctx.refLogClose;
  var refLogPre = ctx.refLogPre;
  var refLogCancel = document.getElementById("cb-ref-log-cancel");
  var inspRefReportsBtn = document.getElementById("cb-insp-ref-reports");
  var inspErrEl = document.getElementById("cb-insp-err");
  var inspErrMsg = document.getElementById("cb-insp-err-msg");
  var inspErrClose = document.getElementById("cb-insp-err-close");
  var inspErrNodeId = null;
  var refReportModal = document.getElementById("cb-ref-report-modal");
  var refReportSeq = 0;

  function setInspError(msg, nodeId) {
    if (!inspErrEl || !inspErrMsg) return;
    inspErrMsg.textContent = String(msg || "Request failed.");
    inspErrNodeId = nodeId || null;
    inspErrEl.hidden = false;
  }
  function clearInspError() {
    if (!inspErrEl || !inspErrMsg) return;
    inspErrMsg.textContent = "";
    inspErrNodeId = null;
    inspErrEl.hidden = true;
  }
  if (inspErrClose) {
    inspErrClose.addEventListener("click", clearInspError);
  }
  function setModalRowError(row, msg) {
    if (!row) return;
    var el = row.querySelector(".cb-modal-row-err");
    if (!msg) {
      if (el) el.remove();
      return;
    }
    if (!el) {
      el = document.createElement("div");
      el.className = "cb-modal-row-err small t-err";
      el.setAttribute("role", "alert");
      row.appendChild(el);
    }
    el.textContent = String(msg);
  }

  var previewOpen = false;
  var previewH = 220;
  try {
    var savedPh = parseInt(localStorage.getItem("autocrank_board_preview_h") || "", 10);
    if (!isNaN(savedPh) && savedPh >= 120 && savedPh <= 460) previewH = savedPh;
  } catch (e) {}
  var previewCache = Object.create(null);
  var previewLoadedId = null;

  var footerTabsEl = document.getElementById("cb-footer-tabs");
  var tabPreviewBtn = document.getElementById("cb-tab-preview");
  var tabLogsBtn = document.getElementById("cb-tab-logs");
  var tabLogsDot = document.getElementById("cb-tab-logs-dot");
  var tabLogsCount = document.getElementById("cb-tab-logs-count");
  var swarmBarMeta = document.getElementById("cb-swarm-bar-meta");
  var bottomTab = "preview";

  var signoffSeq = 0;
  var signoffAbort = null;
  var refLogEs = null;
  var refLogJobId = null;

  // ---- Inline Expandable KaTeX Preview Drawer ----
  function previewUrlForNode(id, info) {
    if (!info) return null;
    var libTq = DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : "";
    if (info.kind === "card" || info.kind === "dead_end") {
      return "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/preview-drawer";
    }
    if (info.kind === "source" && info.sourceId && info.excerptSlug) {
      return "/library/" + encodeURIComponent(info.sourceId) + "/e/" + encodeURIComponent(info.excerptSlug) + "/preview-drawer" + libTq;
    }
    if ((info.kind === "source" || info.kind === "stack") && (info.sourceId || info.slug)) {
      return "/library/" + encodeURIComponent(info.sourceId || info.slug) + "/preview-drawer" + libTq;
    }
    return null;
  }

  function renderEmptyPreview() {
    if (!previewDrawer) return;
    previewLoadedId = null;
    previewDrawer.innerHTML =
      '<div class="cb-preview-math-col small muted">Select a card, paper stack, or excerpt to preview its statement and proof here.</div>' +
      '<div class="cb-preview-ctx-col"><div class="cb-prev-sec-lbl mono">ATTENTION &amp; CONTEXT</div><div class="small muted">No node selected.</div></div>';
  }

  function syncBottomDrawer() {
    var swarmApi = ctx.getSwarmApi();
    var swRun = swarmApi ? swarmApi.getRun() : null;
    var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
    var hasLogs = !!(swRun && swRun.cards && swRun.cards.length);
    if (!hasLogs && bottomTab === "logs") bottomTab = "preview";
    var showLogs = !!(previewOpen && bottomTab === "logs" && hasLogs && swDrawer);
    var showPrev = !!(previewOpen && !showLogs);
    if (previewDrawer) {
      previewDrawer.hidden = !showPrev;
      previewDrawer.classList.toggle("is-open", showPrev);
      if (showPrev) previewDrawer.style.height = previewH + "px";
    }
    if (swDrawer) {
      swDrawer.hidden = !showLogs;
      swDrawer.classList.toggle("is-open", showLogs);
      if (showLogs) swDrawer.style.height = previewH + "px";
    }
    if (swarmBarMeta) swarmBarMeta.hidden = !showLogs;
    if (inspLegend && inspDetail) {
      if (showLogs) {
        inspLegend.hidden = true;
        inspDetail.hidden = true;
      } else {
        var focusId = ctx.getFocusId();
        var hasFocus = !!(focusId && DATA.nodes[focusId]);
        inspLegend.hidden = hasFocus;
        inspDetail.hidden = !hasFocus;
      }
    }
    if (previewBtn) {
      previewBtn.setAttribute("aria-expanded", previewOpen ? "true" : "false");
      previewBtn.classList.toggle("is-on", previewOpen);
    }
    if (footerTabsEl) footerTabsEl.hidden = !hasLogs;
    if (tabLogsCount) tabLogsCount.textContent = hasLogs ? String(swRun.cards.length) : "";
    if (tabLogsDot && hasLogs) {
      var tInfo = typeof window.autocrankClassifySwarm === "function" ? window.autocrankClassifySwarm(swRun) : null;
      tabLogsDot.className = "cb-tab-dot tone-" + (tInfo ? tInfo.tone : "live");
    }
    if (tabPreviewBtn) {
      var pAct = bottomTab !== "logs";
      tabPreviewBtn.classList.toggle("active", pAct);
      tabPreviewBtn.setAttribute("aria-selected", pAct ? "true" : "false");
    }
    if (tabLogsBtn) {
      var lAct = bottomTab === "logs";
      tabLogsBtn.classList.toggle("active", lAct);
      tabLogsBtn.setAttribute("aria-selected", lAct ? "true" : "false");
    }
    if (swarmApi) {
      swarmApi.setLogsOpen(showLogs);
      if (!showLogs) swarmApi.closeStream();
      if (typeof window.autocrankSyncSwarmIndicator === "function") {
        window.autocrankSyncSwarmIndicator(swRun);
      }
    }
  }

  function loadPreviewForNode(id) {
    if (!previewDrawer || !id || !DATA.nodes[id]) return;
    var url = previewUrlForNode(id, DATA.nodes[id]);
    if (!url) return;
    if (previewLoadedId === id && previewCache[id] && !previewDrawer.querySelector(".pm-inline-drawer")) return;
    if (previewCache[id]) {
      previewLoadedId = id;
      previewDrawer.innerHTML = previewCache[id];
      if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      return;
    }
    previewLoadedId = id;
    previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Loading preview&hellip;</div><div class="cb-preview-ctx-col"></div>';
    fetch(url, { cache: "no-store" })
      .then(function (r) { if (!r.ok) throw new Error("HTTP " + r.status); return r.text(); })
      .then(function (html) {
        previewCache[id] = html;
        if (previewLoadedId !== id || !previewOpen) return;
        previewDrawer.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(previewDrawer);
      })
      .catch(function () {
        if (previewLoadedId !== id) return;
        previewDrawer.innerHTML = '<div class="cb-preview-math-col small muted">Preview unavailable.</div><div class="cb-preview-ctx-col"></div>';
      });
  }

  function setPreviewOpen(open) {
    if (!previewDrawer || !previewBtn) return;
    previewOpen = !!open;
    var pinnedId = ctx.getPinnedId();
    if (previewOpen && bottomTab === "preview") {
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
    }
    syncBottomDrawer();
    var swarmApi = ctx.getSwarmApi();
    var swRun = swarmApi ? swarmApi.getRun() : null;
    if (previewOpen && bottomTab === "logs" && swRun && swRun.cards && swRun.cards.length) {
      var pick = swarmApi.pickDefaultCard(swRun);
      if (pick) swarmApi.openLog(pick);
      swarmApi.renderState(swRun);
    }
    if (!previewOpen) ctx.flushPendingBoardReload();
  }

  if (tabPreviewBtn) {
    tabPreviewBtn.addEventListener("click", function () {
      bottomTab = "preview";
      setPreviewOpen(true);
      var pinnedId = ctx.getPinnedId();
      if (pinnedId) loadPreviewForNode(pinnedId);
      else renderEmptyPreview();
      ctx.flushPendingBoardReload();
    });
  }
  if (tabLogsBtn) {
    tabLogsBtn.addEventListener("click", function () {
      var swarmApi = ctx.getSwarmApi();
      if (!swarmApi) return;
      swarmApi.openLogs(true);
      var swRun = swarmApi.getRun();
      if (swRun) swarmApi.renderState(swRun);
    });
  }

  if (previewBtn) {
    previewBtn.addEventListener("click", function () {
      setPreviewOpen(!previewOpen);
    });
  }

  if (previewDrawer) {
    previewDrawer.addEventListener("click", function (ev) {
      var jump = ev.target && ev.target.closest ? ev.target.closest("[data-cb-jump]") : null;
      if (!jump) return;
      ev.preventDefault();
      var targetId = jump.getAttribute("data-cb-jump");
      if (targetId) ctx.focusNode(targetId);
    });
  }

  if (drawerSash && previewDrawer) {
    var dDrag = false, dStartY = 0, dStartH = 0;
    function activeBottomPane() {
      var swarmApi = ctx.getSwarmApi();
      var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
      if (bottomTab === "logs" && swDrawer && !swDrawer.hidden) return swDrawer;
      return previewDrawer;
    }
    var dPointerId = null;
    function finishDrawerDrag() {
      if (!dDrag) return;
      dDrag = false;
      if (dPointerId !== null && typeof drawerSash.releasePointerCapture === "function") {
        try { drawerSash.releasePointerCapture(dPointerId); } catch (_) {}
      }
      dPointerId = null;
      drawerSash.classList.remove("is-active");
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      if (previewH < 90) {
        previewH = 220;
        setPreviewOpen(false);
      } else {
        previewH = Math.max(120, previewH);
        previewDrawer.style.height = previewH + "px";
        var swarmApi = ctx.getSwarmApi();
        var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
        if (swDrawer) swDrawer.style.height = previewH + "px";
        previewOpen = true;
        syncBottomDrawer();
        try { localStorage.setItem("autocrank_board_preview_h", String(previewH)); } catch (e) {}
      }
    }
    drawerSash.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      ev.preventDefault();
      dDrag = true;
      dPointerId = ev.pointerId;
      dStartY = ev.clientY;
      var pane = activeBottomPane();
      dStartH = previewOpen ? pane.getBoundingClientRect().height : 0;
      if (typeof drawerSash.setPointerCapture === "function") {
        try { drawerSash.setPointerCapture(ev.pointerId); } catch (_) {}
      }
      drawerSash.classList.add("is-active");
      document.body.style.cursor = "row-resize";
      document.body.style.userSelect = "none";
      if (!previewOpen) {
        setPreviewOpen(true);
      }
    });
    drawerSash.addEventListener("pointermove", function (ev) {
      if (!dDrag) return;
      var maxH = Math.max(180, Math.min(620, window.innerHeight - 200));
      var nextH = Math.max(60, Math.min(maxH, dStartH + (dStartY - ev.clientY)));
      previewH = Math.round(nextH);
      previewDrawer.style.height = previewH + "px";
      var swarmApi = ctx.getSwarmApi();
      var swDrawer = swarmApi ? swarmApi.getDrawer() : null;
      if (swDrawer) swDrawer.style.height = previewH + "px";
    });
    drawerSash.addEventListener("pointerup", finishDrawerDrag);
    drawerSash.addEventListener("pointercancel", finishDrawerDrag);
    drawerSash.addEventListener("dblclick", function () {
      setPreviewOpen(!previewOpen);
    });
  }

  // ---- Sign-off Queue Modal ----
  function openSignoffModal(url, heading) {
    if (!signoffModal || !modalBody) return;
    var seq = ++signoffSeq;
    if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
    var opts = { cache: "no-store" };
    if (typeof AbortController === "function") {
      signoffAbort = new AbortController();
      opts.signal = signoffAbort.signal;
    }
    if (modalTitle) modalTitle.textContent = heading || "Human sign-off";
    modalBody.innerHTML = '<div class="cb-modal-empty small muted">Loading sign-off items\u2026</div>';
    if (typeof signoffModal.showModal === "function") signoffModal.showModal();
    fetch(url, opts)
      .then(function (r) {
        return r.text().then(function (txt) {
          if (!r.ok) {
            var parsed = null;
            try { parsed = JSON.parse(txt); } catch (_) {}
            var msg = window.autocrankDom && window.autocrankDom.extractHttpError
              ? window.autocrankDom.extractHttpError(r.status, parsed, txt)
              : ((txt || "").trim() || ("HTTP " + r.status));
            throw new Error(msg);
          }
          return txt;
        });
      })
      .then(function (html) {
        if (seq !== signoffSeq || !signoffModal.open) return;
        modalBody.innerHTML = html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(modalBody);
      })
      .catch(function (err) {
        if (seq !== signoffSeq || !signoffModal.open) return;
        var box = document.createElement("div");
        box.className = "cb-modal-empty small t-err";
        box.setAttribute("role", "alert");
        box.textContent = "Failed to load sign-off items: " + ((err && err.message) ? err.message : "network error");
        modalBody.innerHTML = "";
        modalBody.appendChild(box);
      });
  }

  function closeSignoffModal() {
    signoffSeq++;
    if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
    if (signoffModal && signoffModal.open) signoffModal.close();
  }

  if (signoffModal) {
    if (modalClose) modalClose.addEventListener("click", closeSignoffModal);
    signoffModal.addEventListener("click", function (ev) {
      if (ev.target === signoffModal) closeSignoffModal();
    });
    signoffModal.addEventListener("close", function () {
      signoffSeq++;
      if (signoffAbort) { try { signoffAbort.abort(); } catch (_) {} signoffAbort = null; }
      ctx.flushPendingBoardReload();
    });
    if (modalBody) {
      modalBody.addEventListener("click", function (ev) {
        var vBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-verify-url]") : null;
        if (vBtn) {
          ev.preventDefault();
          var vUrl = vBtn.getAttribute("data-cb-verify-url");
          var wasVerified = vBtn.getAttribute("data-cb-verified") === "1";
          var origStatus = vBtn.getAttribute("data-cb-orig-status") || "draft";
          var origLabel = vBtn.getAttribute("data-cb-orig-label") || origStatus;
          var origBcls = vBtn.getAttribute("data-cb-orig-bcls") || "warning";
          var targetStatus = wasVerified ? origStatus : "verified";
          vBtn.disabled = true;
          vBtn.textContent = wasVerified ? "Reverting\u2026" : "Verifying\u2026";
          var row = vBtn.closest(".cb-modal-row");
          setModalRowError(row, null);
          window.autocrankDom.postForm(vUrl, { csrf: DATA.csrf, status: targetStatus }, { headers: { "Accept": "application/json" } })
            .then(function (r) { if (!r.ok) throw new Error(r.error || ("HTTP " + r.status)); return r.data; })
            .then(function () {
              ctx.markBoardReloadPending();
              vBtn.disabled = false;
              if (wasVerified) {
                vBtn.setAttribute("data-cb-verified", "0");
                vBtn.classList.add("primary");
                vBtn.textContent = "Mark verified";
                vBtn.removeAttribute("title");
                if (row) {
                  row.classList.remove("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) { badge.className = "badge " + origBcls + " cb-modal-status"; badge.textContent = origLabel; }
                }
              } else {
                vBtn.setAttribute("data-cb-verified", "1");
                vBtn.classList.remove("primary");
                vBtn.textContent = "Verified \u2713";
                vBtn.setAttribute("title", "Click again to undo verification");
                if (row) {
                  row.classList.add("is-verified");
                  var badge = row.querySelector(".cb-modal-status");
                  if (badge) { badge.className = "badge success cb-modal-status"; badge.textContent = "verified"; }
                }
              }
            })
            .catch(function (err) {
              vBtn.disabled = false;
              vBtn.textContent = wasVerified ? "Retry undo" : "Retry verify";
              setModalRowError(row, (err && err.message) ? err.message : "Verification request failed.");
            });
          return;
        }
        var cBtn = ev.target && ev.target.closest ? ev.target.closest("[data-cb-clear-suspect-url]") : null;
        if (cBtn) {
          ev.preventDefault();
          var cUrl = cBtn.getAttribute("data-cb-clear-suspect-url");
          var cRow = cBtn.closest(".cb-modal-row");
          setModalRowError(cRow, null);
          cBtn.disabled = true;
          cBtn.textContent = "Clearing\u2026";
          window.autocrankDom.postForm(cUrl, { csrf: DATA.csrf, suspect: "0" }, { headers: { "Accept": "application/json" } })
            .then(function (r) { if (!r.ok) throw new Error(r.error || ("HTTP " + r.status)); return r.data; })
            .then(function () {
              ctx.markBoardReloadPending();
              cBtn.textContent = "Cleared \u2713";
              if (cRow) {
                cRow.classList.add("is-verified");
                var badge = cRow.querySelector(".cb-modal-status");
                if (badge) { badge.className = "badge muted cb-modal-status"; badge.textContent = "cleared"; }
              }
            })
            .catch(function (err) {
              cBtn.disabled = false;
              cBtn.textContent = "Retry clear";
              setModalRowError(cRow, (err && err.message) ? err.message : "Clear suspect request failed.");
            });
        }
      });
    }
  }

  // ---- Referee Launch & Live Log Modal ----
  if (inspRefBtn && inspDriver) {
    inspRefBtn.addEventListener("click", function () {
      var activeId = ctx.getFocusId();
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee || !info.cardKey || !DATA.liveRef) return;
      ctx.setPinnedId(activeId);
      ctx.setStartingKey(info.cardKey);
      ctx.syncInspActions(info);
      clearInspError();
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/run-referee";
      window.autocrankDom.postForm(url, { csrf: DATA.csrf, driver: inspDriver.value }, { headers: { "X-Autocrank-Async": "1" } })
        .then(function (r) {
          if (!r.ok) throw new Error(r.error || ("HTTP " + r.status));
          return r.data;
        })
        .then(function (res) {
          ctx.setStartingKey(null);
          if (res && res.key && res.job_id) {
            ctx.getRunningRefs()[res.key] = res.job_id;
          }
          ctx.syncRefLights();
          ctx.scheduleRefPoll();
        })
        .catch(function (err) {
          ctx.setStartingKey(null);
          ctx.syncRefLights();
          setInspError("Run referee failed: " + ((err && err.message) ? err.message : "network error"), activeId);
        });
    });
  }

  function closeRefLogStream() {
    if (refLogEs) {
      try { refLogEs.close(); } catch (_) {}
      refLogEs = null;
    }
  }

  function openRefLogModal(info, jid) {
    if (!refLogModal || !refLogPre || !jid) return;
    var same = refLogModal.open && refLogJobId === jid && refLogEs;
    refLogJobId = jid;
    var det = (info && info.cardKey) ? ctx.getRunningDetails()[info.cardKey] : null;
    if (refLogTitle) refLogTitle.textContent = "Referee log: " + ((info && info.title) || (info && info.cardKey) || jid);
    if (refLogOpen && info && info.thread && info.slug) {
      refLogOpen.setAttribute("href", "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug));
    }
    if (!refLogModal.open) {
      refLogModal.showModal();
    }
    if (!same) {
      closeRefLogStream();
      refLogPre.textContent = "";
      if (refLogCancel) {
        refLogCancel.hidden = false;
        refLogCancel.disabled = false;
        refLogCancel.textContent = "Cancel";
      }
      if (refLogStatus) {
        var prefix = (det && det.label) ? (det.label + " \u00b7 ") : "";
        refLogStatus.textContent = prefix + "Running\u2026";
      }
      refLogEs = new EventSource("/api/jobs/" + encodeURIComponent(jid) + "/stream");
      refLogEs.onmessage = function (ev) {
        var atBottom = (refLogPre.scrollHeight - refLogPre.scrollTop - refLogPre.clientHeight) < 36;
        refLogPre.textContent += ev.data + "\n";
        if (atBottom) refLogPre.scrollTop = refLogPre.scrollHeight;
        if (ev.data.indexOf("[done]") === 0) {
          if (refLogCancel) refLogCancel.hidden = true;
          if (refLogStatus) {
            refLogStatus.textContent = ev.data.indexOf("[done] cancelled") === 0 ? "Cancelled" : "Finished";
          }
          ctx.markBoardReloadPending();
          closeRefLogStream();
        } else if (ev.data.indexOf("[error]") === 0) {
          if (refLogCancel) refLogCancel.hidden = true;
          if (refLogStatus) refLogStatus.textContent = "Failed";
          ctx.markBoardReloadPending();
          closeRefLogStream();
        }
      };
      refLogEs.onerror = function () {
        closeRefLogStream();
        if (refLogCancel) refLogCancel.hidden = true;
        if (refLogStatus && refLogStatus.textContent.indexOf("Running") !== -1) {
          refLogStatus.textContent = "Stream closed";
        }
      };
    }
  }

  if (refLogCancel) {
    refLogCancel.addEventListener("click", function () {
      if (!refLogJobId || refLogCancel.disabled) return;
      var jid = refLogJobId;
      refLogCancel.disabled = true;
      refLogCancel.textContent = "Cancelling\u2026";
      if (refLogStatus) refLogStatus.textContent = "Cancelling\u2026";
      window.autocrankDom.postJson("/api/jobs/" + encodeURIComponent(jid) + "/cancel")
        .then(function (res) {
          if (!res.ok) {
            refLogCancel.disabled = false;
            refLogCancel.textContent = "Cancel";
            if (refLogStatus) {
              refLogStatus.textContent = (res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")");
            }
          }
        })
        .catch(function () {
          refLogCancel.disabled = false;
          refLogCancel.textContent = "Cancel";
          if (refLogStatus) refLogStatus.textContent = "Cancel request failed";
        });
    });
  }

  function closeRefLogModal() {
    if (refLogModal && refLogModal.open) refLogModal.close();
  }

  if (refLogModal) {
    if (refLogClose) refLogClose.addEventListener("click", closeRefLogModal);
    refLogModal.addEventListener("click", function (ev) {
      if (ev.target === refLogModal) closeRefLogModal();
    });
    refLogModal.addEventListener("close", function () {
      closeRefLogStream();
      refLogJobId = null;
      ctx.flushPendingBoardReload();
    });
  }

  if (inspRefLive) {
    inspRefLive.addEventListener("click", function () {
      var activeId = ctx.getFocusId();
      var info = activeId ? DATA.nodes[activeId] : null;
      var swKey = inspRefLive.getAttribute("data-swarm-key");
      var swarmApi = ctx.getSwarmApi();
      var swRun = swarmApi ? swarmApi.getRun() : null;
      if (swKey && swRun && swRun.cards) {
        var swCard = null;
        for (var si = 0; si < swRun.cards.length; si++) {
          if (swRun.cards[si].key === swKey) { swCard = swRun.cards[si]; break; }
        }
        if (swCard) {
          if (activeId) ctx.setPinnedId(activeId);
          swarmApi.openLogs(true, swCard);
          swarmApi.renderState(swRun);
          return;
        }
      }
      var jid = inspRefLive.getAttribute("data-job-id") || (info && info.cardKey ? ctx.getRunningRefs()[info.cardKey] : null);
      if (!jid) return;
      if (activeId) ctx.setPinnedId(activeId);
      openRefLogModal(info, jid);
    });
  }

  if (inspCopyPrompt) {
    inspCopyPrompt.addEventListener("click", function () {
      var activeId = ctx.getFocusId();
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || !info.canReferee) return;
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-prompt";
      if (typeof copyRefereePrompt === "function") {
        copyRefereePrompt(inspCopyPrompt, url);
      } else {
        fetch(url).then(function (r) { return r.text(); }).then(function (txt) {
          if (typeof window.autocrankCopyText === "function") {
            window.autocrankCopyText(inspCopyPrompt, txt, "Copied!", 1800);
          }
        }).catch(function () {});
      }
    });
  }
  if (inspSignoffBtn) {
    inspSignoffBtn.addEventListener("click", function () {
      var activeId = ctx.getFocusId();
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || info.kind !== "card") return;
      ctx.setPinnedId(activeId);
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/signoff-modal";
      openSignoffModal(url, "Human sign-off \u2014 " + info.title);
    });
  }
  if (signoffBtn) {
    signoffBtn.addEventListener("click", function () {
      openSignoffModal(DATA.signoffScopeUrl, "Human sign-off queue");
    });
  }

  function syncRefReportsBtn(info) {
    var curId = ctx.getFocusId();
    if (inspErrEl && !inspErrEl.hidden && inspErrNodeId && curId !== inspErrNodeId) {
      clearInspError();
    }
    if (!inspRefReportsBtn) return;
    var count = (info && info.kind === "card" && !DATA.staticExport) ? (info.refereeReportCount || 0) : 0;
    inspRefReportsBtn.hidden = count <= 0;
    if (count > 0) {
      inspRefReportsBtn.textContent = count === 1 ? "Report" : ("Reports (" + count + ")");
      inspRefReportsBtn.disabled = false;
    }
  }
  if (inspRefReportsBtn) {
    inspRefReportsBtn.addEventListener("click", function () {
      var activeId = ctx.getFocusId();
      var info = activeId ? DATA.nodes[activeId] : null;
      if (!info || info.kind !== "card" || !refReportModal) return;
      clearInspError();
      ctx.setPinnedId(activeId);
      var mySeq = ++refReportSeq;
      var origLabel = inspRefReportsBtn.textContent;
      inspRefReportsBtn.disabled = true;
      inspRefReportsBtn.textContent = "Loading\u2026";
      var url = "/t/" + encodeURIComponent(info.thread) + "/c/" + encodeURIComponent(info.slug) + "/referee-report";
      window.autocrankDom.getJson(url, { cache: "no-store" })
        .then(function (res) {
          if (!res.ok) throw new Error((res.body && res.body.error) || ("HTTP " + res.status));
          return res.body;
        })
        .then(function (data) {
          if (mySeq !== refReportSeq) return;
          inspRefReportsBtn.disabled = false;
          inspRefReportsBtn.textContent = origLabel;
          if (typeof window.autocrankOpenRefereeReportModal === "function") {
            window.autocrankOpenRefereeReportModal(refReportModal, data, null);
          }
        })
        .catch(function (err) {
          if (mySeq !== refReportSeq) return;
          inspRefReportsBtn.disabled = false;
          inspRefReportsBtn.textContent = origLabel;
          setInspError("Could not load referee reports: " + ((err && err.message) ? err.message : "network error"), activeId);
        });
    });
  }

  return {
    getPreviewOpen: function () { return previewOpen; },
    setPreviewOpenRaw: function (v) { previewOpen = !!v; previewLoadedId = null; },
    setPreviewOpen: setPreviewOpen,
    getBottomTab: function () { return bottomTab; },
    setBottomTab: function (v) { bottomTab = v; },
    syncBottomDrawer: syncBottomDrawer,
    syncRefReportsBtn: syncRefReportsBtn,
    loadPreviewForNode: loadPreviewForNode,
    renderEmptyPreview: renderEmptyPreview,
    isAnyModalOpen: function () {
      return !!((signoffModal && signoffModal.open) || (refLogModal && refLogModal.open) || (refReportModal && refReportModal.open));
    }
  };
};
