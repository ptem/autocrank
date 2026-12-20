(function () {
  var B = window.Autocrank.board;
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
  window.Autocrank.boardIsLogsOpen = function () { return !!(B.getPreviewOpen() && B.getBottomTab() === "logs"); };
  window.Autocrank.boardToggleLogs = function () {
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
        var D = window.Autocrank.dom;
        var btn = D.el("button", {
          type: "button",
          className: "btn ctrl-sm primary",
          text: "Commit main & retry",
          on: {
            click: function () {
              btn.disabled = true;
              btn.textContent = "Committing\u2026";
              D.postJson("/api/swarm/commit-workspace", undefined, { csrf: DATA.csrf })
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
            }
          }
        });
        var syncLink = D.el("a", {
          className: "btn ctrl-sm",
          href: "/sync" + (DATA.activeThread ? ("?t=" + encodeURIComponent(DATA.activeThread)) : ""),
          text: "Open Sync"
        });
        swarmDrawerErr.appendChild(D.el("span", { className: "cb-swarm-err-inline" }, [btn, syncLink]));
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
      var swarmAppender = window.Autocrank.dom.createLogAppender(swarmLogPre, { stickToBottom: true });
      var url = "/api/swarm/" + encodeURIComponent(swarmRun.id) + "/stream/" + encodeURIComponent(cardObj.thread) + "/" + encodeURIComponent(cardObj.card);
      swarmEs = new EventSource(url);
      swarmEs.onmessage = function (ev) {
        swarmAppender.push(ev.data);
      };
      swarmEs.onerror = function () { swarmAppender.flushNow(); closeSwarmStream(); };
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
      if (typeof window.Autocrank.syncSwarmIndicator === "function") {
        window.Autocrank.syncSwarmIndicator(null);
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
        var D = window.Autocrank.dom;
        swarmChips.appendChild(D.el("button", {
          type: "button",
          className: "cb-swarm-worker" + (c.key === swarmSelectedKey ? " active" : ""),
          title: c.title + (c.summary ? " \u2014 " + c.summary : ""),
          on: {
            click: function () {
              openSwarmLog(c);
              renderSwarmState(swarmRun);
            }
          }
        }, [
          D.el("span", { className: "cb-swarm-worker-left" }, [
            D.el("span", { className: "cb-swarm-worker-dot tone-" + tone }),
            D.el("span", { className: "cb-swarm-worker-slug", text: c.card })
          ]),
          D.el("span", { className: "cb-swarm-worker-code tone-" + tone, text: swarmPhaseCode(c) })
        ]));
      }
    });

    if (swarmBtn) {
      swarmBtn.disabled = !!run.active;
      var idleLbl = swarmBtn.getAttribute("data-idle-label");
      if (idleLbl) {
        swarmBtn.textContent = run.active ? "Cooking\u2026" : idleLbl;
      }
    }
    if (typeof window.Autocrank.syncSwarmIndicator === "function") {
      window.Autocrank.syncSwarmIndicator(run);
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

  window.Autocrank.boardOnSwarmUpdate = function (next) {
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
    window.Autocrank.dom.postJson(url, undefined, { csrf: DATA.csrf })
      .then(function (res) {
        setSwarmLandBusy(false);
        if (res.ok) {
          clearSwarmDrawerError();
          renderSwarmState(res.body);
          B.saveRestoreState();
          if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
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
      window.Autocrank.dom.postJson(url, {}, { csrf: DATA.csrf })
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
    window.Autocrank.dom.postJson(url, undefined, { csrf: DATA.csrf })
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

  // ---- Swarm preflight modal & wave launcher ----
  function createSwarmPreflight(ctx) {
    var D = window.Autocrank.dom;
    var $id = D.byId;
    var B = ctx.B;
    var DATA = ctx.DATA;
    var swarmBtn = ctx.swarmBtn;
    var inspCookBtn = ctx.inspCookBtn;

    var swarmModal = $id("cb-swarm-modal");
    var swarmModalTitle = $id("cb-swarm-modal-title");
    var swarmModalClose = $id("cb-swarm-modal-close");
    var swarmCancelModal = $id("cb-swarm-cancel-modal");
    var swarmForm = $id("cb-swarm-form");
    var swarmLaunchBtn = $id("cb-swarm-launch-btn");
    var swarmNfWrap = $id("cb-swarm-nonfrontier-wrap");
    var swarmNfWarn = $id("cb-swarm-nf-warn");
    var swarmNfLeanNote = $id("cb-swarm-nf-lean-note");
    var swarmDepErr = $id("cb-swarm-dep-err");
    var swarmTimeoutInput = $id("cb-swarm-timeout");
    var swarmErr = $id("cb-swarm-err");
    var swarmPreflightBox = $id("cb-swarm-preflight");
    var swarmPreflightStatus = $id("cb-swarm-preflight-status");
    var swarmPreflightList = $id("cb-swarm-preflight-list");
    var swarmRecheckBtn = $id("cb-swarm-recheck");
    var swarmClearCdBtn = $id("cb-swarm-clear-cd");
    var swarmCommitWsBtn = $id("cb-swarm-commit-ws");
    var swarmAutoLandCb = $id("cb-swarm-autoland");
    var swarmConsentBox = $id("cb-swarm-consent");
    var swarmConsentChk = $id("cb-swarm-consent-chk");
    var swarmConsentDetail = $id("cb-swarm-consent-detail");
    var ROLE_LABELS = { dev: "Dev", so: "Second opinion", ref: "Referee" };
    var ROLE_ELS = {};
    ["dev", "so", "ref"].forEach(function (r) {
      var p = "cb-swarm-" + r;
      ROLE_ELS[r] = {
        label: ROLE_LABELS[r],
        drvSel: $id(p),
        modSel: $id(p + "-model"),
        customEl: $id(p + "-model-custom"),
        metaEl: $id(p + "-meta"),
        effSel: $id(p + "-eff")
      };
    });
    var swarmDevSel = ROLE_ELS.dev.drvSel;
    var swarmRefSel = ROLE_ELS.ref.drvSel;
    var swarmDevModelSel = ROLE_ELS.dev.modSel;
    var swarmRefModelSel = ROLE_ELS.ref.modSel;
    var swarmDevModelCustom = ROLE_ELS.dev.customEl;
    var swarmRefModelCustom = ROLE_ELS.ref.customEl;
    var swarmDevEffSel = ROLE_ELS.dev.effSel;
    var swarmRefEffSel = ROLE_ELS.ref.effSel;
    var swarmSoSel = ROLE_ELS.so.drvSel;
    var swarmSoExtra = $id("cb-swarm-so-extra");
    var swarmSoModelSel = ROLE_ELS.so.modSel;
    var swarmSoModelCustom = ROLE_ELS.so.customEl;
    var swarmSoEffSel = ROLE_ELS.so.effSel;
    var swarmPreflightData = null;
    var swarmPreflightLoading = false;
    var preflightSeq = 0;

    function findSwarmDriver(name) {
      return (swarmPreflightData && swarmPreflightData.drivers || []).find(function (d) { return d.name === name; }) || null;
    }

    function getSelectedModelValue(selEl, customEl) {
      if (!selEl) return null;
      if (selEl.value === "__custom__") return (customEl && customEl.value.trim()) || null;
      return selEl.value || null;
    }

    function findDriverModel(drv, modelId) {
      return (drv && drv.models && modelId && drv.models.find(function (m) { return m.id === modelId; })) || null;
    }

    function getSwarmRoleEls(role) {
      return ROLE_ELS[role] || ROLE_ELS.ref;
    }

    function resolveSelectedModelFamily(role) {
      var els = getSwarmRoleEls(role);
      if (!els.drvSel || !els.drvSel.value) return null;
      var drv = findSwarmDriver(els.drvSel.value);
      if (!drv) return null;
      var selModelId = getSelectedModelValue(els.modSel, els.customEl);
      var modelObj = findDriverModel(drv, selModelId);
      if (modelObj && modelObj.model_family) return modelObj.model_family;
      return drv.model_family || null;
    }

    function populateSwarmModelsForRole(role) {
      var els = getSwarmRoleEls(role);
      var drvSel = els.drvSel;
      var modSel = els.modSel;
      var customEl = els.customEl;
      if (!drvSel || !modSel) return;
      var drvName = drvSel.value;
      if (!drvName) {
        modSel.innerHTML = '<option value="">(driver default)</option>';
        if (customEl) { customEl.value = ""; customEl.hidden = true; }
        return;
      }
      var drv = findSwarmDriver(drvName);
      var prevVal = modSel.value;
      var savedVal = "";
      try {
        savedVal = localStorage.getItem("autocrank_swarm_model:" + role + ":" + drvName) || "";
      } catch (e) {}
      modSel.innerHTML = "";
      var defLbl = drv && drv.default_model ? ("Driver default (" + drv.default_model + ")") : "(driver default)";
      if (drv && drv.default_cooldown) defLbl += " [COOLDOWN]";
      modSel.appendChild(D.el("option", { value: "", text: defLbl }));

      if (drv && drv.models && drv.models.length) {
        drv.models.forEach(function (m) {
          var pieces = [m.label || m.id];
          if (m.label && m.label !== m.id) pieces.push(m.id);
          if (m.ledger_runs > 0 && m.ledger_ok_rate) {
            pieces.push(m.ledger_ok_rate + (m.ledger_avg_wall_s ? ", ~" + m.ledger_avg_wall_s + "s" : ""));
          }
          if (m.cooldown) pieces.push("[" + m.cooldown + "]");
          modSel.appendChild(D.el("option", { value: m.id, text: pieces.join(" \u00b7 ") }));
        });
      }
      modSel.appendChild(D.el("option", { value: "__custom__", text: "Custom model slug\u2026" }));

      var target = prevVal || savedVal;
      if (target && Array.from(modSel.options).some(function (o) { return o.value === target; })) {
        modSel.value = target;
      } else if (target && target !== "__custom__" && customEl) {
        modSel.value = "__custom__";
        customEl.value = target;
      } else {
        modSel.value = "";
      }
      if (customEl) customEl.hidden = (modSel.value !== "__custom__");
    }

    function renderRoleModelMeta(role) {
      var els = getSwarmRoleEls(role);
      var drvSel = els.drvSel;
      var modSel = els.modSel;
      var customEl = els.customEl;
      var metaEl = els.metaEl;
      var effSel = els.effSel;
      var roleLbl = els.label;
      if (!drvSel || !metaEl) return [];

      if (!drvSel.value) {
        metaEl.innerHTML = "";
        return [];
      }
      var drv = findSwarmDriver(drvSel.value);
      var selModelId = getSelectedModelValue(modSel, customEl);
      var modelObj = findDriverModel(drv, selModelId);
      var blockers = [];
      metaEl.innerHTML = "";
      if (!drv) return blockers;

      var lines = [];
      var authTone = (!drv.runnable || !drv.auth_ok) ? "err" : "ok";
      lines.push({ tone: authTone, text: drv.auth_status || (drv.runnable ? "Ready" : "Unavailable") });
      if (!drv.runnable) blockers.push(roleLbl + " driver `" + drv.name + "` is not runnable: " + drv.auth_status);
      else if (!drv.auth_ok) blockers.push(roleLbl + " driver `" + drv.name + "` auth failed: " + drv.auth_status);

      if (drv.billing_note) lines.push({ tone: "warn", text: drv.billing_note });

      if (modelObj) {
        var info = [];
        if (modelObj.model_family) info.push("family: " + modelObj.model_family);
        if (modelObj.source) info.push(modelObj.source);
        if (modelObj.tier_note) info.push(modelObj.tier_note);
        if (info.length) lines.push({ tone: "muted", text: info.join(" \u00b7 ") });
        if (modelObj.ledger_runs > 0) {
          var stats = ["History: " + (modelObj.ledger_ok_rate || (modelObj.ledger_runs + " runs"))];
          if (modelObj.ledger_avg_wall_s != null) stats.push("avg " + modelObj.ledger_avg_wall_s + "s");
          if (modelObj.ledger_avg_tokens) stats.push(modelObj.ledger_avg_tokens);
          lines.push({ tone: "muted", text: stats.join(" \u00b7 ") });
        }
        if (modelObj.cooldown) {
          lines.push({ tone: "err", text: modelObj.cooldown });
          blockers.push(roleLbl + " model `" + modelObj.id + "`: " + modelObj.cooldown);
        }
      } else if (!selModelId && drv.default_cooldown) {
        lines.push({ tone: "err", text: "Default model: " + drv.default_cooldown });
        blockers.push(roleLbl + " driver `" + drv.name + "` default model: " + drv.default_cooldown);
      } else if (selModelId) {
        lines.push({ tone: "muted", text: "Custom slug: " + selModelId });
      }

      if (effSel) {
        var baked = !!(modelObj && modelObj.effort_baked) || (drv.family === "agy" && selModelId && (/-(low|medium|high|xhigh|max|flash)$/i.test(selModelId) || /orchestrator/i.test(selModelId)));
        effSel.disabled = !drv.supports_effort || baked;
        effSel.title = baked ? "Thinking effort is baked into the selected model slug." : (drv.supports_effort ? "" : "Driver does not use --effort.");
      }

      lines.forEach(function (item) {
        metaEl.appendChild(D.el("div", { className: "cb-swarm-meta-line tone-" + item.tone, text: item.text }));
      });
      return blockers;
    }

    function summarizePathsJS(paths, maxShow) {
      if (paths.length <= maxShow) return paths.join(", ");
      return paths.slice(0, maxShow).join(", ") + " (+" + (paths.length - maxShow) + " more)";
    }

    function findAncestorDescendantConflict(selectedList) {
      if (selectedList.length < 2) return null;
      var selectedSet = Object.create(null);
      for (var s = 0; s < selectedList.length; s++) selectedSet[selectedList[s]] = true;
      var depsMap = DATA.cardDeps || null;
      var ancMap = DATA.cardAncestors || {};
      for (var i = 0; i < selectedList.length; i++) {
        var desc = selectedList[i];
        var hitAnc = null;
        if (depsMap) {
          var seen = Object.create(null);
          seen[desc] = true;
          var q = [desc];
          for (var head = 0; head < q.length && !hitAnc; head++) {
            var ds = depsMap[q[head]];
            if (!ds) continue;
            for (var k = 0; k < ds.length; k++) {
              var nxt = ds[k];
              if (seen[nxt]) continue;
              seen[nxt] = true;
              if (selectedSet[nxt]) { hitAnc = nxt; break; }
              q.push(nxt);
            }
          }
        } else {
          var ancs = ancMap[desc] || [];
          for (var j = 0; j < selectedList.length; j++) {
            if (i !== j && ancs.indexOf(selectedList[j]) !== -1) { hitAnc = selectedList[j]; break; }
          }
        }
        if (hitAnc) {
          var dp = desc.split("/");
          var ap = hitAnc.split("/");
          var sameThread = dp[0] === ap[0];
          var descDisp = sameThread ? dp.slice(1).join("/") : desc;
          var ancDisp = sameThread ? ap.slice(1).join("/") : hitAnc;
          return "`" + descDisp + "` depends on `" + ancDisp + "`: cannot run both in one wave (landing `" + ancDisp + "` immediately stales `" + descDisp + "` receipts).";
        }
      }
      return null;
    }

    function updateSwarmSelectionFeedback() {
      var checkedEls = swarmForm ? Array.from(swarmForm.querySelectorAll("input[name='swarm_target']:checked")) : [];
      var selectedList = checkedEls.map(function (cb) { return cb.value; });
      var hasNonFrontier = checkedEls.some(function (cb) { return cb.getAttribute("data-frontier") === "0"; });
      var hasNonFrontierFormal = checkedEls.some(function (cb) {
        return cb.getAttribute("data-frontier") === "0" && cb.getAttribute("data-formal") === "1";
      });
      if (swarmNfWarn) swarmNfWarn.hidden = !hasNonFrontier;
      if (swarmNfLeanNote) swarmNfLeanNote.hidden = !hasNonFrontierFormal;
      var conflictMsg = findAncestorDescendantConflict(selectedList);
      if (swarmDepErr) {
        swarmDepErr.hidden = !conflictMsg;
        swarmDepErr.textContent = conflictMsg || "";
      }
      return { checkedEls: checkedEls, selectedList: selectedList, conflictMsg: conflictMsg };
    }

    function evaluateSwarmPreflightUI() {
      var selInfo = updateSwarmSelectionFeedback();
      if (!swarmPreflightBox || !swarmPreflightStatus || !swarmPreflightList) return;
      if (swarmPreflightLoading) {
        swarmPreflightBox.hidden = false;
        swarmPreflightBox.className = "cb-swarm-preflight tone-muted";
        swarmPreflightStatus.textContent = "Checking environment, check runners & live models\u2026";
        swarmPreflightList.innerHTML = "";
        if (swarmLaunchBtn) swarmLaunchBtn.disabled = true;
        return;
      }
      if (!swarmPreflightData) {
        if (swarmLaunchBtn) swarmLaunchBtn.disabled = !!selInfo.conflictMsg || !selInfo.selectedList.length;
        return;
      }

      var selectedKeys = Object.create(null);
      selInfo.selectedList.forEach(function (k) { selectedKeys[k] = true; });

      var blockers = [];
      var warnings = [];
      if (selInfo.conflictMsg) {
        blockers.push({ message: selInfo.conflictMsg });
      }

      var env = swarmPreflightData.env || {};
      (env.blockers || []).forEach(function (b) {
        if (!b.cards || !b.cards.length) {
          blockers.push(b);
          return;
        }
        var matched = b.cards.filter(function (ck) { return !!selectedKeys[ck]; });
        if (!matched.length) return;
        var msg = b.message;
        if (b.code && b.code.indexOf("missing_runner:") === 0) {
          var bin = b.code.slice("missing_runner:".length);
          msg = "Check runner `" + bin + "` is not on PATH (required by " + matched.join(", ") + ").";
        } else if (b.code && b.code.indexOf("unconfigured_runner:") === 0) {
          var rkey = b.code.slice("unconfigured_runner:".length);
          msg = "No runner configured for `." + rkey + "` in `project.toml` or `thread.toml` (required by " + matched.join(", ") + ").";
        }
        blockers.push({ code: b.code, message: msg, fix_hint: b.fix_hint, cards: matched });
      });
      (env.warnings || []).forEach(function (w) {
        warnings.push(w);
      });

      var git = swarmPreflightData.git || null;
      var autoLandOn = !swarmAutoLandCb || !!swarmAutoLandCb.checked;
      if (git) {
        var hasTargetDirtyBlocker = false;
        var targetDirtyByCard = git.target_dirty_by_card || {};
        var selDirtySet = Object.create(null);
        var selDirtyPaths = [];
        selInfo.selectedList.forEach(function (ck) {
          (targetDirtyByCard[ck] || []).forEach(function (p) {
            if (!selDirtySet[p]) {
              selDirtySet[p] = true;
              selDirtyPaths.push(p);
            }
          });
        });
        selDirtyPaths.sort();
        var serverTargetHint = null;
        (git.blockers || []).forEach(function (b) {
          if (b.code === "git_uncommitted_targets") {
            serverTargetHint = b.fix_hint || null;
            return;
          }
          var applies = !b.cards || !b.cards.length || b.cards.some(function (ck) { return !!selectedKeys[ck]; });
          if (applies) blockers.push(b);
        });
        if (selDirtyPaths.length) {
          hasTargetDirtyBlocker = true;
          var hint = serverTargetHint || (git.can_one_click_commit
            ? ("Click 'Commit workspace changes' to commit " + (git.stageable_paths || []).length + " workspace file(s), or commit manually in Git.")
            : "Commit or stash your uncommitted changes before launching.");
          blockers.push({
            code: "git_uncommitted_targets",
            message: "Uncommitted changes affect selected target(s) (" + summarizePathsJS(selDirtyPaths, 3) + "): isolated worktrees branch from HEAD and would miss them.",
            fix_hint: hint
          });
        }
        if (autoLandOn) {
          (git.auto_land_blockers || []).forEach(function (b) {
            if (hasTargetDirtyBlocker && b.code === "git_uncommitted_autoland") return;
            blockers.push(b);
          });
        } else {
          var otherDirty = (git.stageable_paths || []).filter(function (p) { return !selDirtySet[p]; });
          if (otherDirty.length) {
            warnings.push({
              code: "git_uncommitted_other",
              message: "Working tree has " + otherDirty.length + " unrelated uncommitted workspace file(s) (" + summarizePathsJS(otherDirty, 3) + "); isolated worktrees run from HEAD.",
              fix_hint: "Commit workspace changes if you want worktrees to include them."
            });
          }
          (git.warnings || []).forEach(function (w) {
            if (w.code === "git_uncommitted_other") return;
            warnings.push(w);
          });
        }
      }

      if (swarmCommitWsBtn) {
        var canCommit = !!(git && git.can_one_click_commit);
        swarmCommitWsBtn.hidden = !canCommit;
        if (canCommit && !swarmCommitWsBtn.disabled) {
          var nFiles = (git.stageable_paths || []).length;
          swarmCommitWsBtn.textContent = "Commit workspace (" + nFiles + ")";
        }
      }

      var soActive = !!(swarmSoSel && swarmSoSel.value);
      if (swarmSoExtra) swarmSoExtra.hidden = !soActive;

      var devBlockers = renderRoleModelMeta("dev");
      var refBlockers = renderRoleModelMeta("ref");
      var soBlockers = soActive ? renderRoleModelMeta("so") : [];
      devBlockers.concat(refBlockers, soBlockers).forEach(function (msg) {
        blockers.push({ message: msg, fix_hint: "Pick another model/driver, or click Clear cooldowns after resolving." });
      });
      if (soActive) {
        var refFam = resolveSelectedModelFamily("ref");
        var soFam = resolveSelectedModelFamily("so");
        if (refFam && soFam && refFam === soFam) {
          warnings.push({
            message: "Second opinion resolves to the same model family (" + soFam + ") as the primary referee.",
            fix_hint: "Choose a different model family for independent cross-family retry verification."
          });
        }
      }

      if (swarmClearCdBtn) swarmClearCdBtn.hidden = !swarmPreflightData.has_cooldowns;

      swarmPreflightBox.hidden = false;
      swarmPreflightList.innerHTML = "";
      if (blockers.length) {
        swarmPreflightBox.className = "cb-swarm-preflight tone-error";
        swarmPreflightStatus.textContent = "Launch blocked (" + blockers.length + " issue" + (blockers.length === 1 ? "" : "s") + ")";
      } else if (!Object.keys(selectedKeys).length) {
        swarmPreflightBox.className = "cb-swarm-preflight";
        swarmPreflightStatus.textContent = "Select at least one claim to start cooking (low-priority frontier claims are unchecked by default).";
      } else if (warnings.length) {
        swarmPreflightBox.className = "cb-swarm-preflight tone-warning";
        swarmPreflightStatus.textContent = "Environment ready with " + warnings.length + " warning" + (warnings.length === 1 ? "" : "s");
      } else {
        swarmPreflightBox.className = "cb-swarm-preflight tone-success";
        var okRunners = (env.runners || []).filter(function (r) {
          return r.found && (!r.cards || !r.cards.length || r.cards.some(function (ck) { return !!selectedKeys[ck]; }));
        }).map(function (r) { return r.binary; });
        var uniqueRunners = okRunners.filter(function (v, i, a) { return a.indexOf(v) === i; });
        swarmPreflightStatus.textContent = "Environment & providers ready" + (uniqueRunners.length ? (" \u00b7 runners: " + uniqueRunners.join(", ")) : "");
      }

      function appendPreflightItems(items, cls) {
        items.forEach(function (item) {
          swarmPreflightList.appendChild(D.el("div", { className: "cb-swarm-pf-item " + cls }, [
            D.el("div", { text: item.message }),
            item.fix_hint ? D.el("div", { className: "cb-swarm-pf-hint", text: item.fix_hint }) : null
          ]));
        });
      }
      appendPreflightItems(blockers, "is-blocker");
      appendPreflightItems(warnings, "is-warning");

      var devEntry = swarmDevSel ? findSwarmDriver(swarmDevSel.value) : null;
      var unattendedFlag = (devEntry && devEntry.unattended_flag) ? devEntry.unattended_flag : "";
      var needsConsent = Boolean(unattendedFlag && !swarmPreflightData.allow_unattended_workers);
      if (swarmConsentBox) {
        swarmConsentBox.hidden = !needsConsent;
        if (needsConsent && swarmConsentDetail) {
          swarmConsentDetail.textContent = "Passes `" + unattendedFlag + "`. Saved in your out-of-repo machine config for this repository (never committed); revoke anytime in Settings.";
        }
      }

      if (swarmLaunchBtn) {
        var consentMissing = needsConsent && !(swarmConsentChk && swarmConsentChk.checked);
        swarmLaunchBtn.disabled = blockers.length > 0 || !Object.keys(selectedKeys).length || consentMissing;
      }
    }

    function loadSwarmPreflight(forceRefresh) {
      var seq = ++preflightSeq;
      swarmPreflightLoading = true;
      evaluateSwarmPreflightUI();
      var url = "/api/swarm/preflight" + (forceRefresh ? "?refresh=1" : "");
      fetch(url, { headers: { "Accept": "application/json" }, cache: "no-store" })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          if (seq !== preflightSeq) return;
          swarmPreflightLoading = false;
          if (!data) {
            swarmPreflightData = null;
            if (swarmPreflightStatus) swarmPreflightStatus.textContent = "Preflight check failed to load. Click Re-check to retry.";
            if (swarmLaunchBtn) swarmLaunchBtn.disabled = true;
            return;
          }
          swarmPreflightData = data;
          populateSwarmModelsForRole("dev");
          populateSwarmModelsForRole("ref");
          populateSwarmModelsForRole("so");
          evaluateSwarmPreflightUI();
        })
        .catch(function () {
          if (seq !== preflightSeq) return;
          swarmPreflightLoading = false;
          swarmPreflightData = null;
          if (swarmPreflightStatus) swarmPreflightStatus.textContent = "Preflight check failed to load. Click Re-check to retry.";
          if (swarmLaunchBtn) swarmLaunchBtn.disabled = true;
        });
    }

    function openSwarmModal(opts) {
      if (!swarmModal || !swarmForm) return;
      opts = opts || {};
      var mode = opts.mode || "frontier";
      var cardKey = opts.cardKey || null;
      if (swarmErr) swarmErr.hidden = true;
      if (swarmConsentChk) swarmConsentChk.checked = false;
      if (swarmConsentBox) swarmConsentBox.hidden = true;

      var allBoxes = Array.from(swarmForm.querySelectorAll("input[name='swarm_target']"));
      var singleIsNonFrontier = false;
      allBoxes.forEach(function (cb) {
        if (mode === "single") {
          var hit = cb.value === cardKey;
          cb.checked = hit;
          if (hit && cb.getAttribute("data-frontier") === "0") singleIsNonFrontier = true;
        } else if (mode === "non-frontier") {
          cb.checked = false;
        } else {
          cb.checked = cb.getAttribute("data-frontier") === "1" && cb.getAttribute("data-priority") !== "low";
        }
      });
      if (swarmNfWrap) {
        swarmNfWrap.open = (mode === "non-frontier") || (mode === "single" && singleIsNonFrontier);
      }

      var titleText = "Cook the frontier";
      var submitText = "Start cooking";
      if (mode === "non-frontier") {
        titleText = "Cook non-frontier claims";
      } else if (mode === "single") {
        titleText = "Cook card";
      }
      if (swarmModalTitle) swarmModalTitle.textContent = titleText;
      if (swarmLaunchBtn) {
        swarmLaunchBtn.setAttribute("data-launch-label", submitText);
        swarmLaunchBtn.textContent = submitText;
      }
      updateSwarmSelectionFeedback();
      if (typeof swarmModal.showModal === "function") swarmModal.showModal();
      loadSwarmPreflight(false);
    }

    if (swarmBtn && swarmModal) {
      swarmBtn.addEventListener("click", function () {
        openSwarmModal({ mode: swarmBtn.getAttribute("data-toolbar-mode") || "frontier" });
      });
    }
    if (inspCookBtn && swarmModal) {
      inspCookBtn.addEventListener("click", function () {
        var focusId = B.getFocusId();
        var info = focusId ? DATA.nodes[focusId] : null;
        if (!info || !info.canCook || !info.cardKey) return;
        openSwarmModal({ mode: "single", cardKey: info.cardKey });
      });
    }
    if (swarmModal) {
      if (swarmModalClose) swarmModalClose.addEventListener("click", function () { swarmModal.close(); });
      if (swarmCancelModal) swarmCancelModal.addEventListener("click", function () { swarmModal.close(); });
      swarmModal.addEventListener("click", function (ev) {
        if (ev.target === swarmModal) swarmModal.close();
      });
      swarmModal.addEventListener("close", function () {
        B.flushPendingBoardReload();
      });
      if (swarmRecheckBtn) {
        swarmRecheckBtn.addEventListener("click", function () { loadSwarmPreflight(true); });
      }
      if (swarmClearCdBtn) {
        swarmClearCdBtn.addEventListener("click", function () {
          if (swarmErr) swarmErr.hidden = true;
          D.postJson("/api/swarm/cooldowns/clear", undefined, { csrf: DATA.csrf })
            .then(function (res) {
              if (!res.ok && swarmErr) {
                swarmErr.textContent = (res.body && res.body.error) || ("Failed to clear cooldowns (HTTP " + res.status + ").");
                swarmErr.hidden = false;
              }
              loadSwarmPreflight(true);
            })
            .catch(function (err) {
              if (swarmErr) {
                swarmErr.textContent = "Failed to clear cooldowns: " + err;
                swarmErr.hidden = false;
              }
              loadSwarmPreflight(true);
            });
        });
      }
      if (swarmCommitWsBtn) {
        swarmCommitWsBtn.addEventListener("click", function () {
          if (swarmErr) swarmErr.hidden = true;
          swarmCommitWsBtn.disabled = true;
          swarmCommitWsBtn.textContent = "Committing\u2026";
          D.postJson("/api/swarm/commit-workspace", undefined, { csrf: DATA.csrf })
            .then(function (res) {
              swarmCommitWsBtn.disabled = false;
              if (!res.ok) {
                if (swarmErr) {
                  swarmErr.textContent = (res.body && res.body.error) || "Failed to commit workspace changes.";
                  swarmErr.hidden = false;
                }
              }
              loadSwarmPreflight(false);
            })
            .catch(function (err) {
              swarmCommitWsBtn.disabled = false;
              if (swarmErr) {
                swarmErr.textContent = "Network error committing workspace: " + err;
                swarmErr.hidden = false;
              }
              loadSwarmPreflight(false);
            });
        });
      }
      if (swarmAutoLandCb) swarmAutoLandCb.addEventListener("change", evaluateSwarmPreflightUI);
      if (swarmConsentChk) swarmConsentChk.addEventListener("change", evaluateSwarmPreflightUI);

      ["dev", "ref", "so"].forEach(function (role) {
        var els = getSwarmRoleEls(role);
        if (els.drvSel) {
          els.drvSel.addEventListener("change", function () {
            if (els.modSel) els.modSel.value = "";
            populateSwarmModelsForRole(role);
            evaluateSwarmPreflightUI();
          });
        }
        if (els.modSel) {
          els.modSel.addEventListener("change", function () {
            if (els.customEl) els.customEl.hidden = (els.modSel.value !== "__custom__");
            try {
              if (els.drvSel && els.drvSel.value && els.modSel.value !== "__custom__") {
                localStorage.setItem("autocrank_swarm_model:" + role + ":" + els.drvSel.value, els.modSel.value);
              }
            } catch (e) {}
            evaluateSwarmPreflightUI();
          });
        }
        if (els.customEl) els.customEl.addEventListener("input", evaluateSwarmPreflightUI);
      });

      if (swarmForm) {
        swarmForm.addEventListener("change", function (ev) {
          if (ev.target && ev.target.name === "swarm_target") evaluateSwarmPreflightUI();
        });
      }
    }

    if (swarmForm) {
      swarmForm.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var checked = Array.from(swarmForm.querySelectorAll("input[name='swarm_target']:checked")).map(function (cb) {
          var parts = cb.value.split("/");
          return { thread: parts[0], card: parts.slice(1).join("/") };
        });
        if (!checked.length) {
          if (swarmErr) { swarmErr.textContent = "Select at least one claim."; swarmErr.hidden = false; }
          return;
        }
        var depConflict = findAncestorDescendantConflict(checked.map(function (c) { return c.thread + "/" + c.card; }));
        if (depConflict) {
          if (swarmErr) { swarmErr.textContent = depConflict; swarmErr.hidden = false; }
          return;
        }
        if (swarmErr) swarmErr.hidden = true;
        var idleSubmitLabel = (swarmLaunchBtn && swarmLaunchBtn.getAttribute("data-launch-label")) || "Start cooking";
        if (swarmLaunchBtn) { swarmLaunchBtn.disabled = true; swarmLaunchBtn.textContent = "Cooking\u2026"; }
        var devModelVal = getSelectedModelValue(swarmDevModelSel, swarmDevModelCustom);
        var refModelVal = getSelectedModelValue(swarmRefModelSel, swarmRefModelCustom);
        var soDrvVal = (swarmSoSel && swarmSoSel.value) ? swarmSoSel.value : null;
        var soModelVal = soDrvVal ? getSelectedModelValue(swarmSoModelSel, swarmSoModelCustom) : null;
        var soEffVal = (soDrvVal && swarmSoEffSel) ? swarmSoEffSel.value : null;
        var payload = {
          targets: checked,
          dev_driver: swarmDevSel.value,
          referee_driver: swarmRefSel.value,
          dev_model: devModelVal,
          referee_model: refModelVal,
          dev_effort: swarmDevEffSel.value,
          referee_effort: swarmRefEffSel.value,
          second_opinion_driver: soDrvVal,
          second_opinion_model: soModelVal,
          second_opinion_effort: soEffVal,
          max_steps: parseInt(document.getElementById("cb-swarm-steps").value, 10) || 3,
          step_timeout_mins: parseInt(swarmTimeoutInput ? swarmTimeoutInput.value : "10", 10) || 10,
          concurrency: parseInt(document.getElementById("cb-swarm-conc").value, 10) || 3,
          auto_land: !!document.getElementById("cb-swarm-autoland").checked,
          allow_unattended: !!(swarmConsentChk && swarmConsentBox && !swarmConsentBox.hidden && swarmConsentChk.checked)
        };
        D.postJson("/api/swarm/start", payload, { csrf: DATA.csrf })
          .then(function (res) {
            if (swarmLaunchBtn) { swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = idleSubmitLabel; }
            if (!res.ok) {
              if (swarmErr) { swarmErr.textContent = (res.body && res.body.error) || "Failed to start cook run."; swarmErr.hidden = false; }
              return;
            }
            if (swarmModal && swarmModal.open) swarmModal.close();
            ctx.onWaveStarted(res.body);
          })
          .catch(function (err) {
            if (swarmLaunchBtn) { swarmLaunchBtn.disabled = false; swarmLaunchBtn.textContent = idleSubmitLabel; }
            if (swarmErr) { swarmErr.textContent = "Launch failed: " + err; swarmErr.hidden = false; }
          });
      });
    }

    return {
      isModalOpen: function () { return !!(swarmModal && swarmModal.open); }
    };
  }

  var preflightApi = createSwarmPreflight({
        B: B,
        DATA: DATA,
        swarmBtn: swarmBtn,
        inspCookBtn: inspCookBtn,
        onWaveStarted: function (run) {
          swarmWasActive = true;
          renderSwarmState(run);
          scheduleSwarmPoll();
        }
  });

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
