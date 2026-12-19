window.Autocrank.classifySwarm = function (run) {
  if (!run || !Array.isArray(run.cards) || !run.cards.length) return null;
  var cards = run.cards;
  var activeCt = 0, doneCt = 0, landedCt = 0, passedCt = 0, reviewCt = 0;
  var gapCt = 0, abstainedCt = 0, conflictCt = 0, falsifiedCt = 0, failedCt = 0, cancelledCt = 0;
  for (var i = 0; i < cards.length; i++) {
    var p = cards[i] && cards[i].phase;
    if (p === "queued" || p === "falsifying" || p === "developing" || p === "checking" || p === "refereeing") {
      activeCt++;
    } else {
      doneCt++;
      if (p === "landed") landedCt++;
      else if (p === "passed") passedCt++;
      else if (p === "review_required") reviewCt++;
      else if (p === "gap") gapCt++;
      else if (p === "abstained") abstainedCt++;
      else if (p === "conflict") conflictCt++;
      else if (p === "falsified") falsifiedCt++;
      else if (p === "failed") failedCt++;
      else if (p === "cancelled") cancelledCt++;
    }
  }
  var isSingle = cards.length === 1;
  var singleCard = isSingle ? (cards[0].card || cards[0].key || "card") : "";
  var singleOpenUp = isSingle && Array.isArray(cards[0].open_upstream_deps) && cards[0].open_upstream_deps.length > 0;
  if (run.active) {
    var liveParts = [activeCt + " active", doneCt + "/" + cards.length + " done"];
    if (run.dev_driver) liveParts.push(run.dev_driver);
    return {
      tone: "live",
      churning: true,
      title: isSingle ? ("Cooking " + singleCard) : "Cooking frontier",
      meta: liveParts.join(" \u00b7 ")
    };
  }
  var okCt = landedCt + passedCt;
  if (okCt === cards.length) {
    var okMeta = landedCt === cards.length
      ? (singleOpenUp ? "landed (DEPS)" : (landedCt + "/" + cards.length + " landed"))
      : (passedCt === cards.length
          ? (singleOpenUp ? "passed (DEPS)" : (passedCt + "/" + cards.length + " passed"))
          : (landedCt + " landed \u00b7 " + passedCt + " passed"));
    return {
      tone: "success",
      churning: false,
      title: isSingle ? ("Cook complete \u00b7 " + singleCard) : "Cook complete",
      meta: okMeta
    };
  }
  var summary = [];
  if (landedCt > 0) summary.push(landedCt + " landed");
  if (passedCt > 0) summary.push(passedCt + " passed");
  if (reviewCt > 0) summary.push(reviewCt + " review");
  if (falsifiedCt > 0) summary.push(falsifiedCt + " falsified");
  if (failedCt > 0) summary.push(failedCt + " failed");
  if (gapCt > 0) summary.push(gapCt + " gap");
  if (abstainedCt > 0) summary.push(abstainedCt + " abstained");
  if (conflictCt > 0) summary.push(conflictCt + " conflict");
  if (cancelledCt > 0 && cancelledCt < cards.length) summary.push(cancelledCt + " cancelled");
  if (failedCt > 0 || falsifiedCt > 0) {
    return {
      tone: "error",
      churning: false,
      title: isSingle ? ("Cook failed \u00b7 " + singleCard) : "Cook failed",
      meta: summary.join(" \u00b7 ")
    };
  }
  if (reviewCt > 0 || gapCt > 0 || abstainedCt > 0 || conflictCt > 0) {
    var warnTitle = reviewCt > 0
      ? "Cook finished \u00b7 review required"
      : "Cook finished \u00b7 needs attention";
    return { tone: "warning", churning: false, title: warnTitle, meta: summary.join(" \u00b7 ") };
  }
  return {
    tone: "muted",
    churning: false,
    title: isSingle ? ("Cook cancelled \u00b7 " + singleCard) : "Cook cancelled",
    meta: okCt + "/" + cards.length + " completed"
  };
};

window.Autocrank.syncSwarmIndicator = function (run) {
  window.Autocrank.lastSwarmRun = run || null;
  var strip = document.getElementById("swarm-strip");
  if (!strip) return;
  var info = window.Autocrank.classifySwarm(run);
  if (!info) {
    strip.hidden = true;
    strip.className = "swarm-strip";
    if (typeof window.Autocrank.syncCookingPans === "function") window.Autocrank.syncCookingPans();
    return;
  }
  strip.className = "swarm-strip tone-" + info.tone + (info.churning ? " is-churning" : "");
  var titleEl = document.getElementById("swarm-strip-title");
  var metaEl = document.getElementById("swarm-strip-meta");
  if (titleEl) titleEl.textContent = info.title;
  if (metaEl) metaEl.textContent = info.meta;

  var onBoard = !!document.getElementById("cb-swarm-drawer");
  var cancelBtn = document.getElementById("swarm-strip-cancel");
  var openBtn = document.getElementById("swarm-strip-open");
  var logsBtn = document.getElementById("swarm-strip-logs");
  var refreshBtn = document.getElementById("swarm-strip-refresh");
  var dismissBtn = document.getElementById("swarm-strip-dismiss");
  if (cancelBtn) cancelBtn.hidden = !info.churning;
  if (openBtn) openBtn.hidden = onBoard;
  if (logsBtn) {
    logsBtn.hidden = !onBoard;
    var logsOpen = onBoard && typeof window.Autocrank.boardIsLogsOpen === "function" && window.Autocrank.boardIsLogsOpen();
    logsBtn.textContent = logsOpen ? "Hide logs" : "Open logs";
    logsBtn.setAttribute("aria-expanded", logsOpen ? "true" : "false");
  }
  if (refreshBtn) refreshBtn.hidden = info.churning || !onBoard || info.tone === "muted";
  if (dismissBtn) dismissBtn.hidden = info.churning;
  strip.hidden = false;
  if (typeof window.Autocrank.syncCookingPans === "function") window.Autocrank.syncCookingPans();
};

document.addEventListener("DOMContentLoaded", function () {
  var cfg = window.Autocrank.shellConfig || {};
  if (cfg.swarmPoll && typeof fetch === "function" && location.protocol !== "file:" && !document.getElementById("cb-swarm-drawer")) {
    var stripSwarmTimer = null;
    var swarmPollGen = 0;
    function pollGlobalSwarm() {
      var gen = ++swarmPollGen;
      if (stripSwarmTimer) {
        clearTimeout(stripSwarmTimer);
        stripSwarmTimer = null;
      }
      if (document.visibilityState === "hidden") {
        stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 6000);
        return;
      }
      fetch("/api/swarm/status", { cache: "no-store" })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          if (gen !== swarmPollGen) return;
          var run = data && data.run ? data.run : null;
          window.Autocrank.syncSwarmIndicator(run);
          stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, (run && run.active) ? 3000 : 10000);
        })
        .catch(function () {
          if (gen !== swarmPollGen) return;
          stripSwarmTimer = setTimeout(function () { if (gen === swarmPollGen) pollGlobalSwarm(); }, 10000);
        });
    }
    pollGlobalSwarm();
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") {
        pollGlobalSwarm();
      }
    });
  }

  var stripLogs = document.getElementById("swarm-strip-logs");
  if (stripLogs) {
    stripLogs.addEventListener("click", function () {
      if (typeof window.Autocrank.boardToggleLogs === "function") {
        window.Autocrank.boardToggleLogs();
      }
    });
  }
  function showStripError(msg) {
    var strip = document.getElementById("swarm-strip");
    var metaEl = document.getElementById("swarm-strip-meta");
    if (strip) {
      strip.hidden = false;
      strip.classList.add("tone-error");
    }
    if (metaEl) metaEl.textContent = msg || "Request failed.";
  }
  var stripCancel = document.getElementById("swarm-strip-cancel");
  if (stripCancel) {
    stripCancel.addEventListener("click", function () {
      var run = window.Autocrank.lastSwarmRun;
      if (!run || !run.id) return;
      stripCancel.disabled = true;
      fetch("/api/swarm/" + encodeURIComponent(run.id) + "/cancel", {
        method: "POST",
        headers: { "X-Autocrank-Csrf": window.Autocrank.csrf || "" }
      })
        .then(window.Autocrank.parseJsonResponse)
        .then(function (res) {
          stripCancel.disabled = false;
          if (!res.ok) {
            showStripError((res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")"));
            return;
          }
          if (res.body) {
            if (typeof window.Autocrank.boardOnSwarmUpdate === "function") {
              window.Autocrank.boardOnSwarmUpdate(res.body);
            } else {
              window.Autocrank.syncSwarmIndicator(res.body);
            }
          }
        })
        .catch(function (err) {
          stripCancel.disabled = false;
          showStripError("Cancel failed: " + err);
        });
    });
  }
  var stripRefresh = document.getElementById("swarm-strip-refresh");
  if (stripRefresh) {
    stripRefresh.addEventListener("click", function () {
      if (typeof window.Autocrank.boardSaveRestore === "function") {
        window.Autocrank.boardSaveRestore();
      }
      if (typeof window.Autocrank.busyNav === "function") window.Autocrank.busyNav();
      window.location.reload();
    });
  }
  var stripDismiss = document.getElementById("swarm-strip-dismiss");
  if (stripDismiss) {
    stripDismiss.addEventListener("click", function () {
      stripDismiss.disabled = true;
      fetch("/api/swarm/dismiss", {
        method: "POST",
        headers: { "X-Autocrank-Csrf": window.Autocrank.csrf || "" }
      })
        .then(window.Autocrank.parseJsonResponse)
        .then(function (res) {
          stripDismiss.disabled = false;
          if (!res.ok) {
            showStripError((res.body && res.body.error) || ("Dismiss failed (HTTP " + res.status + ")"));
            return;
          }
          if (typeof window.Autocrank.boardOnSwarmUpdate === "function") {
            window.Autocrank.boardOnSwarmUpdate(null);
          } else {
            window.Autocrank.syncSwarmIndicator(null);
          }
        })
        .catch(function (err) {
          stripDismiss.disabled = false;
          showStripError("Dismiss failed: " + err);
        });
    });
  }
});
