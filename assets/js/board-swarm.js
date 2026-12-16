(function () {
  var B = window.__autocrankBoard;
  if (!B) return;
  var DATA = B.DATA;
  var inspCookBtn = B.inspCookBtn;

  // ---- Single-wave Swarm live drawer, SSE log stream & review actions ----
  var swarmBtn = document.getElementById("cb-swarm-btn");
  var swarmDrawer = document.getElementById("cb-swarm-drawer");
  var swarmDrawerErr = document.getElementById("cb-swarm-drawer-err");
  var swarmChips = document.getElementById("cb-swarm-chips");
  var swarmLogPane = document.getElementById("cb-swarm-log-pane");
  var swarmLogCard = document.getElementById("cb-swarm-log-card");
  var swarmLogSummary = document.getElementById("cb-swarm-log-summary");
  var swarmLandBtn = document.getElementById("cb-swarm-land-btn");
  var swarmDiscardBtn = document.getElementById("cb-swarm-discard-btn");
  var swarmLogPre = document.getElementById("cb-swarm-log");
  var swarmReviewBox = document.getElementById("cb-swarm-review");
  var swarmReviewReasons = document.getElementById("cb-swarm-review-reasons");
  var swarmDiffToggleBtn = document.getElementById("cb-swarm-diff-toggle");
  var swarmFidelityBtn = document.getElementById("cb-swarm-fidelity-btn");
  var swarmRevDiscardBtn = document.getElementById("cb-swarm-rev-discard");
  var swarmRevLandBtn = document.getElementById("cb-swarm-rev-land");
  var swarmFidelityOut = document.getElementById("cb-swarm-fidelity-out");
  var swarmReviewDiff = document.getElementById("cb-swarm-review-diff");
  var swarmDiffOpen = false;

  var swarmRun = DATA.swarmRun || null;
  var swarmPollTimer = null;
  var swarmSelectedKey = null;
  var swarmEs = null;
  var swarmWasActive = !!(swarmRun && swarmRun.active);
  var swarmLogsOpen = false;

  function isSwarmPhaseActive(phase) {
    return phase === "queued" || phase === "falsifying" || phase === "developing" || phase === "checking" || phase === "refereeing";
  }

  function pickDefaultSwarmCard(run) {
    if (!run || !run.cards || !run.cards.length) return null;
    if (swarmSelectedKey) {
      for (var i = 0; i < run.cards.length; i++) {
        if (run.cards[i].key === swarmSelectedKey) return run.cards[i];
      }
    }
    for (var r = 0; r < run.cards.length; r++) {
      if (run.cards[r].phase === "review_required") return run.cards[r];
    }
    for (var a = 0; a < run.cards.length; a++) {
      if (isSwarmPhaseActive(run.cards[a].phase)) return run.cards[a];
    }
    return run.cards[0];
  }

  function setSwarmLogsOpen(open, targetCardObj) {
    if (!swarmDrawer) return;
    if (open && swarmRun && swarmRun.cards && swarmRun.cards.length) {
      B.setBottomTab("logs");
      B.setPreviewOpenRaw(true);
      var pick = targetCardObj || pickDefaultSwarmCard(swarmRun);
      B.syncBottomDrawer();
      if (pick) openSwarmLog(pick);
    } else {
      B.setBottomTab("preview");
      B.setPreviewOpenRaw(false);
      B.syncBottomDrawer();
      B.flushPendingBoardReload();
    }
  }
  window.autocrankBoardIsLogsOpen = function () { return !!(B.getPreviewOpen() && B.getBottomTab() === "logs"); };
  window.autocrankBoardToggleLogs = function () {
    if (!swarmRun || !swarmRun.cards || !swarmRun.cards.length) return;
    var currentlyOpen = !!(B.getPreviewOpen() && B.getBottomTab() === "logs");
    setSwarmLogsOpen(!currentlyOpen);
    renderSwarmState(swarmRun);
  };

  var SWARM_PHASE_CODE = {
    queued: "QUEUE",
    falsifying: "FALS",
    developing: "COOK",
    checking: "CHK",
    refereeing: "REF",
    passed: "PASS",
    review_required: "REV",
    landed: "LAND",
    gap: "GAP",
    abstained: "ABST",
    falsified: "FAIL",
    conflict: "CONF",
    failed: "FAIL",
    cancelled: "STOP"
  };
  function swarmPhaseCode(c) {
    if (c.phase === "developing" && c.step > 0 && c.max_steps > 0) {
      return "COOK " + c.step + "/" + c.max_steps;
    }
    return SWARM_PHASE_CODE[c.phase] || String(c.phase || "").toUpperCase();
  }
  function swarmPhaseTone(phase) {
    if (phase === "landed" || phase === "passed") return "success";
    if (phase === "review_required" || phase === "gap" || phase === "abstained" || phase === "conflict") return "warning";
    if (phase === "falsified" || phase === "failed") return "error";
    if (phase === "cancelled" || phase === "queued") return "muted";
    return "primary";
  }
  function formatSwarmBarSub(cardObj) {
    var parts = [];
    if (cardObj && cardObj.key) parts.push(cardObj.key);
    if (swarmRun && swarmRun.dev_driver) parts.push(swarmRun.dev_driver);
    return parts.join(" \u00b7 ");
  }

  function clearSwarmDrawerError() {
    if (swarmDrawerErr) {
      swarmDrawerErr.hidden = true;
      swarmDrawerErr.textContent = "";
    }
  }
  function reportSwarmDrawerError(msg, opts) {
    var text = "Error: " + (msg || "Request failed.");
    if (swarmDrawerErr) {
      swarmDrawerErr.hidden = false;
      swarmDrawerErr.textContent = text;
      if (opts && opts.offerCommitMain) {
        var wrap = document.createElement("span");
        wrap.className = "cb-swarm-err-inline";
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "btn ctrl-sm primary";
        btn.textContent = "Commit main & retry";
        btn.addEventListener("click", function () {
          btn.disabled = true;
          btn.textContent = "Committing\u2026";
          fetch("/api/swarm/commit-workspace", {
            method: "POST",
            headers: { "X-Autocrank-Csrf": DATA.csrf }
          })
            .then(window.autocrankParseJsonResponse)
            .then(function (r) {
              if (!r.ok) {
                reportSwarmDrawerError((r.body && r.body.error) || ("Commit failed (HTTP " + r.status + ")."));
                return;
              }
              runSwarmLand();
            })
            .catch(function (err) {
              reportSwarmDrawerError("Commit failed: " + err);
            });
        });
        var syncLink = document.createElement("a");
        syncLink.className = "btn ctrl-sm";
        syncLink.href = "/sync" + (DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : "");
        syncLink.textContent = "Open Sync";
        wrap.appendChild(btn);
        wrap.appendChild(syncLink);
        swarmDrawerErr.appendChild(wrap);
      }
      return;
    }
    var metaEl = document.getElementById("swarm-strip-meta");
    if (metaEl) metaEl.textContent = text;
  }

  function syncSwarmReviewBox(cardObj) {
    if (!swarmReviewBox || !swarmReviewReasons) return;
    var reasons = (cardObj && Array.isArray(cardObj.review_reasons)) ? cardObj.review_reasons : [];
    var hasReview = reasons.length > 0;
    if (swarmLandBtn) swarmLandBtn.hidden = hasReview || !(cardObj && cardObj.can_land);
    if (swarmDiscardBtn) swarmDiscardBtn.hidden = hasReview || !(cardObj && cardObj.can_discard);
    if (!hasReview) {
      swarmReviewBox.hidden = true;
      swarmReviewReasons.textContent = "";
      swarmDiffOpen = false;
      if (swarmReviewDiff) { swarmReviewDiff.hidden = true; swarmReviewDiff.textContent = ""; }
      return;
    }
    swarmReviewBox.hidden = false;
    var joined = reasons.join(" \u00b7 ");
    swarmReviewReasons.textContent = joined;
    swarmReviewReasons.setAttribute("title", joined);
    var d = cardObj.review_diff || "";
    if (swarmDiffToggleBtn) {
      swarmDiffToggleBtn.hidden = !d;
      swarmDiffToggleBtn.textContent = swarmDiffOpen ? "Hide diff" : "Inspect diff";
    }
    if (swarmReviewDiff) {
      swarmReviewDiff.textContent = d;
      swarmReviewDiff.hidden = !(d && swarmDiffOpen);
    }
    if (swarmFidelityBtn) {
      swarmFidelityBtn.hidden = !(cardObj.can_fidelity_check || cardObj.fidelity_running);
      swarmFidelityBtn.disabled = !!cardObj.fidelity_running;
      swarmFidelityBtn.textContent = cardObj.fidelity_running ? "Checking\u2026" : "Check fidelity";
    }
    if (swarmRevDiscardBtn) swarmRevDiscardBtn.hidden = !cardObj.can_discard;
    if (swarmRevLandBtn) swarmRevLandBtn.hidden = !cardObj.can_land;
    if (swarmFidelityOut) {
      if (cardObj.fidelity_verdict) {
        swarmFidelityOut.hidden = false;
        swarmFidelityOut.textContent = "Fidelity: " + String(cardObj.fidelity_verdict).toUpperCase() + (cardObj.fidelity_summary ? " \u2014 " + cardObj.fidelity_summary : "");
      } else {
        swarmFidelityOut.hidden = true;
        swarmFidelityOut.textContent = "";
      }
    }
  }

  function closeSwarmStream() {
    if (swarmEs) {
      try { swarmEs.close(); } catch (_) {}
      swarmEs = null;
    }
  }

  function openSwarmLog(cardObj) {
    if (!swarmRun || !cardObj || !swarmLogPane || !swarmLogPre) return;
    var same = swarmSelectedKey === cardObj.key && swarmLogsOpen && swarmEs;
    if (swarmSelectedKey !== cardObj.key) {
      swarmDiffOpen = false;
      clearSwarmDrawerError();
    }
    swarmSelectedKey = cardObj.key;
    if (swarmLogCard) swarmLogCard.textContent = cardObj.title || cardObj.card || cardObj.key;
    if (swarmLogSummary) swarmLogSummary.textContent = formatSwarmBarSub(cardObj);
    syncSwarmReviewBox(cardObj);
    if (!same) {
      closeSwarmStream();
      swarmLogPre.textContent = "";
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/stream/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      swarmEs = new EventSource(url);
      swarmEs.onmessage = function (ev) {
        var atBottom = (swarmLogPre.scrollHeight - swarmLogPre.scrollTop - swarmLogPre.clientHeight) < 36;
        swarmLogPre.textContent += ev.data + "\n";
        if (atBottom) swarmLogPre.scrollTop = swarmLogPre.scrollHeight;
      };
      swarmEs.onerror = function () { closeSwarmStream(); };
    }
  }

  function renderSwarmState(run) {
    swarmRun = run;
    var cardElByKey = B.getCardElByKey();
    Object.keys(cardElByKey).forEach(function (ck) {
      cardElByKey[ck].classList.remove("is-swarm-active");
    });

    if (!swarmDrawer) return;
    if (!run || !run.cards || !run.cards.length) {
      B.setBottomTab("preview");
      swarmLogsOpen = false;
      if (swarmBtn) {
        swarmBtn.disabled = false;
        var idleLblEmpty = swarmBtn.getAttribute("data-idle-label");
        if (idleLblEmpty) swarmBtn.textContent = idleLblEmpty;
      }
      B.syncBottomDrawer();
      if (typeof window.autocrankSyncSwarmIndicator === "function") {
        window.autocrankSyncSwarmIndicator(null);
      }
      closeSwarmStream();
      var focusEmpty = B.getFocusId();
      if (focusEmpty && DATA.nodes[focusEmpty]) B.syncInspActions(DATA.nodes[focusEmpty]);
      return;
    }
    B.syncBottomDrawer();

    var selectedCardObj = null;
    if (swarmChips) swarmChips.innerHTML = "";
    run.cards.forEach(function (c) {
      var active = isSwarmPhaseActive(c.phase);
      if (c.key === swarmSelectedKey) selectedCardObj = c;

      var tone = swarmPhaseTone(c.phase);
      var el = cardElByKey[c.key];
      if (el) {
        el.classList.toggle("is-swarm-active", active);
      }
      if (swarmChips) {
        var btn = document.createElement("button");
        btn.type = "button";
        btn.className = "cb-swarm-worker" + (c.key === swarmSelectedKey ? " active" : "");
        btn.setAttribute("title", c.title + (c.summary ? " \u2014 " + c.summary : ""));
        var left = document.createElement("span");
        left.className = "cb-swarm-worker-left";
        var dot = document.createElement("span");
        dot.className = "cb-swarm-worker-dot tone-" + tone;
        var slug = document.createElement("span");
        slug.className = "cb-swarm-worker-slug";
        slug.textContent = c.card;
        left.appendChild(dot);
        left.appendChild(slug);
        var code = document.createElement("span");
        code.className = "cb-swarm-worker-code tone-" + tone;
        code.textContent = swarmPhaseCode(c);
        btn.appendChild(left);
        btn.appendChild(code);
        btn.addEventListener("click", function () {
          openSwarmLog(c);
          renderSwarmState(swarmRun);
        });
        swarmChips.appendChild(btn);
      }
    });

    if (swarmBtn) {
      swarmBtn.disabled = !!run.active;
      var idleLbl = swarmBtn.getAttribute("data-idle-label");
      if (idleLbl) {
        swarmBtn.textContent = run.active ? "Cooking\u2026" : idleLbl;
      }
    }
    if (typeof window.autocrankSyncSwarmIndicator === "function") {
      window.autocrankSyncSwarmIndicator(run);
    }

    if (selectedCardObj && swarmLogsOpen) {
      if (swarmLogCard) swarmLogCard.textContent = selectedCardObj.title || selectedCardObj.card || selectedCardObj.key;
      if (swarmLogSummary) swarmLogSummary.textContent = formatSwarmBarSub(selectedCardObj);
      syncSwarmReviewBox(selectedCardObj);
    }
    B.syncRefLights();
    var focusCur = B.getFocusId();
    if (focusCur && DATA.nodes[focusCur]) B.syncInspActions(DATA.nodes[focusCur]);
  }

  function scheduleSwarmPoll() {
    if (!DATA.liveRef) return;
    if (swarmPollTimer) { clearTimeout(swarmPollTimer); swarmPollTimer = null; }
    if (swarmRun && swarmRun.active) {
      swarmPollTimer = setTimeout(pollSwarmStatus, 2000);
    }
  }

  function pollSwarmStatus() {
    if (!DATA.liveRef) return;
    if (document.hidden) { scheduleSwarmPoll(); return; }
    fetch("/api/swarm/status", { headers: { "Accept": "application/json" }, cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (!data) return;
        var next = data.run || null;
        var justFinished = swarmWasActive && next && !next.active;
        swarmWasActive = !!(next && next.active);
        renderSwarmState(next);
        if (justFinished && next.cards && next.cards.some(function (c) { return c.phase === "landed"; })) {
          if (B.scheduleOrRunBoardReload()) return;
        }
      })
      .catch(function () {})
      .finally(scheduleSwarmPoll);
  }

  window.autocrankBoardOnSwarmUpdate = function (next) {
    if (!next) {
      swarmSelectedKey = null;
      B.setBottomTab("preview");
      swarmLogsOpen = false;
    }
    renderSwarmState(next);
    if (!next) B.flushPendingBoardReload();
  };

  if (swarmDiffToggleBtn) {
    swarmDiffToggleBtn.addEventListener("click", function () {
      swarmDiffOpen = !swarmDiffOpen;
      if (swarmReviewDiff) swarmReviewDiff.hidden = !swarmDiffOpen;
      swarmDiffToggleBtn.textContent = swarmDiffOpen ? "Hide diff" : "Inspect diff";
    });
  }

  function setSwarmLandBusy(busy) {
    [swarmLandBtn, swarmRevLandBtn].forEach(function (b) {
      if (!b) return;
      b.disabled = busy;
      b.textContent = busy ? "Landing\u2026" : "Land branch";
    });
  }
  function runSwarmLand() {
    if (!swarmRun || !swarmSelectedKey) return;
    var cardObj = swarmRun.cards.find(function (c) { return c.key === swarmSelectedKey; });
    if (!cardObj) return;
    clearSwarmDrawerError();
    setSwarmLandBusy(true);
    var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/land/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
    fetch(url, { method: "POST", headers: { "X-Autocrank-Csrf": DATA.csrf } })
      .then(window.autocrankParseJsonResponse)
      .then(function (res) {
        setSwarmLandBusy(false);
        if (res.ok) {
          clearSwarmDrawerError();
          renderSwarmState(res.body);
          B.saveRestoreState();
          if (typeof window.autocrankBusyNav === "function") window.autocrankBusyNav();
          window.location.reload();
        } else {
          if (res.body && res.body.run) renderSwarmState(res.body.run);
          var errMsg = (res.body && res.body.error) || ("Land failed (HTTP " + res.status + ").");
          var dirtyMain = /uncommitted changes/i.test(errMsg);
          reportSwarmDrawerError(errMsg, dirtyMain ? { offerCommitMain: true } : null);
        }
      })
      .catch(function (err) {
        setSwarmLandBusy(false);
        reportSwarmDrawerError("Land failed: " + err);
      });
  }
  if (swarmLandBtn) swarmLandBtn.addEventListener("click", runSwarmLand);
  if (swarmRevLandBtn) swarmRevLandBtn.addEventListener("click", runSwarmLand);

  if (swarmFidelityBtn) {
    swarmFidelityBtn.addEventListener("click", function () {
      if (!swarmRun || !swarmSelectedKey) return;
      var cardObj = swarmRun.cards.find(function (c) { return c.key === swarmSelectedKey; });
      if (!cardObj) return;
      var clickedKey = cardObj.key;
      clearSwarmDrawerError();
      swarmFidelityBtn.disabled = true;
      swarmFidelityBtn.textContent = "Checking\u2026";
      var fidStreamTimer = null;
      if (swarmLogsOpen && !swarmEs) {
        fidStreamTimer = setTimeout(function () {
          fidStreamTimer = null;
          if (!swarmEs && swarmLogsOpen && swarmSelectedKey === clickedKey) {
            openSwarmLog(cardObj);
          }
        }, 120);
      }
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/fidelity/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      fetch(url, {
        method: "POST",
        headers: {
          "X-Autocrank-Csrf": DATA.csrf,
          "Content-Type": "application/json"
        },
        body: "{}"
      })
        .then(window.autocrankParseJsonResponse)
        .then(function (res) {
          if (fidStreamTimer) { clearTimeout(fidStreamTimer); fidStreamTimer = null; }
          if (res.ok && res.body) {
            clearSwarmDrawerError();
            renderSwarmState(res.body);
            if (swarmLogsOpen && !swarmEs && swarmSelectedKey === clickedKey) {
              var updated = (res.body.cards || []).find(function (c) { return c.key === clickedKey; });
              if (updated) openSwarmLog(updated);
            }
          } else {
            if (res.body && res.body.run) renderSwarmState(res.body.run);
            else {
              swarmFidelityBtn.disabled = false;
              swarmFidelityBtn.textContent = "Check fidelity";
            }
            reportSwarmDrawerError((res.body && res.body.error) || ("Fidelity check failed (HTTP " + res.status + ")."));
          }
        })
        .catch(function (err) {
          if (fidStreamTimer) { clearTimeout(fidStreamTimer); fidStreamTimer = null; }
          swarmFidelityBtn.disabled = false;
          swarmFidelityBtn.textContent = "Check fidelity";
          reportSwarmDrawerError("Fidelity check failed: " + err);
        });
    });
  }

  function setSwarmDiscardBusy(busy) {
    [swarmDiscardBtn, swarmRevDiscardBtn].forEach(function (b) {
      if (b) b.disabled = busy;
    });
  }
  function runSwarmDiscard() {
    if (!swarmRun || !swarmSelectedKey) return;
    var cardObj = swarmRun.cards.find(function (c) { return c.key === swarmSelectedKey; });
    if (!cardObj) return;
    if (!window.confirm("Discard cooked branch for " + cardObj.key + "? Unlanded proof work on this branch will be deleted.")) {
      return;
    }
    clearSwarmDrawerError();
    setSwarmDiscardBusy(true);
    var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/discard/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
    fetch(url, { method: "POST", headers: { "X-Autocrank-Csrf": DATA.csrf } })
      .then(window.autocrankParseJsonResponse)
      .then(function (res) {
        setSwarmDiscardBusy(false);
        if (res.ok && res.body) {
          clearSwarmDrawerError();
          renderSwarmState(res.body);
        } else {
          reportSwarmDrawerError((res.body && res.body.error) || ("Discard failed (HTTP " + res.status + ")."));
        }
      })
      .catch(function (err) {
        setSwarmDiscardBusy(false);
        reportSwarmDrawerError("Discard failed: " + err);
      });
  }
  if (swarmDiscardBtn) swarmDiscardBtn.addEventListener("click", runSwarmDiscard);
  if (swarmRevDiscardBtn) swarmRevDiscardBtn.addEventListener("click", runSwarmDiscard);

  var preflightApi = typeof window.__autocrankSwarmPreflight === "function"
    ? window.__autocrankSwarmPreflight({
        B: B,
        DATA: DATA,
        swarmBtn: swarmBtn,
        inspCookBtn: inspCookBtn,
        onWaveStarted: function (run) {
          swarmWasActive = true;
          renderSwarmState(run);
          scheduleSwarmPoll();
        }
      })
    : null;

  B.registerSwarm({
    getRun: function () { return swarmRun; },
    getDrawer: function () { return swarmDrawer; },
    isModalOpen: function () { return !!(preflightApi && preflightApi.isModalOpen()); },
    isLogsOpen: function () { return !!swarmLogsOpen; },
    setLogsOpen: function (v) { swarmLogsOpen = !!v; },
    isPhaseActive: isSwarmPhaseActive,
    renderState: renderSwarmState,
    openLogs: setSwarmLogsOpen,
    openLog: openSwarmLog,
    pickDefaultCard: pickDefaultSwarmCard,
    closeStream: closeSwarmStream
  });

  B.syncRefLights();
  if (swarmRun) {
    renderSwarmState(swarmRun);
    scheduleSwarmPoll();
  }
})();
