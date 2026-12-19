window.Autocrank.manualMode = false;

function setViewMode(mode, persist) {
  document.documentElement.removeAttribute("data-boot-wb-mode");
  var el = document.getElementById("split-ws");
  if (!el) return;
  if (mode === "lean" && !el.querySelector(".ws-lean-col")) {
    mode = el.hasAttribute("data-readonly") ? "preview" : (window.innerWidth >= 1720 ? "split" : "preview");
  }
  el.setAttribute("data-view-mode", mode);
  document.querySelectorAll("[data-mode-btn]").forEach(function (b) {
    b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
  });
  if (persist !== false) {
    window.Autocrank.manualMode = true;
  }
}

function selectLeanFile(idx) {
  var targetIdx = String(idx);
  var sel = document.getElementById("wb-lean-file-sel");
  if (sel && sel.value !== targetIdx) sel.value = targetIdx;
  document.querySelectorAll(".lean-file-panel").forEach(function (p) {
    if (p.getAttribute("data-lean-file-idx") === targetIdx) p.removeAttribute("hidden");
    else p.setAttribute("hidden", "");
  });
}

function jumpToLeanLine(idx, line) {
  selectLeanFile(idx);
  if (!line || line <= 0) return;
  var panel = document.querySelector('.lean-file-panel[data-lean-file-idx="' + String(idx) + '"]');
  if (!panel) return;
  var row = panel.querySelector('.lean-line[data-lean-line="' + String(line) + '"]');
  if (!row) return;
  row.scrollIntoView({ block: "center", behavior: "smooth" });
  row.classList.add("is-flash");
  setTimeout(function () { row.classList.remove("is-flash"); }, 1100);
}

function jumpToLeanTarget() {
  var panel = document.querySelector(".lean-file-panel:not([hidden])");
  if (!panel) return;
  var idx = panel.getAttribute("data-lean-file-idx") || "0";
  var line = parseInt(panel.getAttribute("data-target-line") || "0", 10);
  if (line > 0) jumpToLeanLine(idx, line);
}

function inspectLeanCheck(idx, line) {
  setViewMode("lean", true);
  selectLeanFile(idx);
  if (line && line > 0) {
    requestAnimationFrame(function () { jumpToLeanLine(idx, line); });
  }
}

function applyResponsiveViewMode(force) {
  var ws = document.getElementById("split-ws");
  if (!ws || ws.hasAttribute("data-readonly") || (!force && window.Autocrank.manualMode)) return;
  if (ws.hasAttribute("data-keep-editor")) {
    setViewMode(window.innerWidth >= 1100 ? "split" : "edit", false);
    return;
  }
  var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
  if (pref === "preview" || pref === "split") {
    setViewMode(pref, false);
    return;
  }
  setViewMode(window.innerWidth >= 1720 ? "split" : "preview", false);
}
window.Autocrank.applyResponsiveViewMode = applyResponsiveViewMode;

function setRightRailTab(tab, persist) {
  var bar = document.querySelector(".rr-tabs");
  if (!bar) return;
  var target = document.querySelector(".rr-panel[data-rr-panel='" + tab + "']");
  if (!target) return;
  document.querySelectorAll(".rr-tab[data-rr-tab]").forEach(function (b) {
    var active = b.getAttribute("data-rr-tab") === tab;
    b.classList.toggle("active", active);
    b.setAttribute("aria-selected", active ? "true" : "false");
  });
  document.querySelectorAll(".rr-panel[data-rr-panel]").forEach(function (p) {
    p.classList.toggle("active", p.getAttribute("data-rr-panel") === tab);
  });
  if (target.dataset && target.dataset.acMathDone !== "1" && typeof window.Autocrank.renderMath === "function") {
    target.dataset.acMathDone = "1";
    window.Autocrank.renderMath(target);
  }
  if (persist !== false) {
    try { sessionStorage.setItem("autocrank_rr_tab", tab); } catch (_) {}
  }
  syncRefereeReportClamps();
}

function jumpToRefereeReport() {
  setRightRailTab("audit", true);
  var sec = document.getElementById("rr-referee-section");
  if (sec) sec.scrollIntoView({ behavior: "smooth", block: "start" });
}

function initRightRailTabs() {
  var bar = document.querySelector(".rr-tabs");
  if (!bar) return;
  var defTab = bar.getAttribute("data-default-tab") || "audit";
  var cardKind = bar.getAttribute("data-card-kind") || "claim";
  var chosen = defTab;
  try {
    var saved = sessionStorage.getItem("autocrank_rr_tab");
    if (saved && document.querySelector(".rr-panel[data-rr-panel='" + saved + "']")) {
      if (!(cardKind === "definition" && saved === "audit" && defTab !== "audit")) {
        chosen = saved;
      }
    }
  } catch (_) {}
  setRightRailTab(chosen, false);
}

function readRefereeReportData() {
  var el = document.getElementById("wb-ref-report-data");
  if (!el) return null;
  try { return JSON.parse(el.textContent || "null"); } catch (_) { return null; }
}

function syncRefereeReportClamps() {
  document.querySelectorAll(".rr-verdict-notes[data-ref-notes-clamp='1']").forEach(function (el) {
    var clamped = el.clientHeight > 0 && el.scrollHeight > el.clientHeight + 4;
    el.classList.toggle("is-clamped", clamped);
    if (clamped) el.title = "Click to open full referee report";
    else el.removeAttribute("title");
  });
}

document.addEventListener("click", function (ev) {
  var t = ev.target;
  if (!t || !t.closest) return;
  var openBtn = t.closest("[data-ref-report-open]");
  if (openBtn) {
    ev.preventDefault();
    var dlg = document.getElementById("wb-ref-report-modal");
    var data = readRefereeReportData();
    if (dlg && data && typeof window.Autocrank.openRefereeReportModal === "function") {
      window.Autocrank.openRefereeReportModal(dlg, data, openBtn.getAttribute("data-ref-report-open") || "0");
    }
    return;
  }
  var copyBtn = t.closest("[data-ref-report-copy]");
  if (copyBtn) {
    ev.preventDefault();
    var cData = readRefereeReportData();
    if (cData && typeof window.Autocrank.formatRefereeReportMarkdown === "function" && typeof window.Autocrank.copyWithFeedback === "function") {
      window.Autocrank.copyWithFeedback(copyBtn, window.Autocrank.formatRefereeReportMarkdown(cData, copyBtn.getAttribute("data-ref-report-copy") || "0"), "Copied");
    }
    return;
  }
  var clampedNotes = t.closest(".rr-verdict-notes.is-clamped");
  if (clampedNotes && !t.closest("a")) {
    var cDlg = document.getElementById("wb-ref-report-modal");
    var rData = readRefereeReportData();
    if (cDlg && rData && typeof window.Autocrank.openRefereeReportModal === "function") {
      window.Autocrank.openRefereeReportModal(cDlg, rData, clampedNotes.getAttribute("data-ref-report-idx") || "0");
    }
  }
});

function syncWorkbenchFidelityForm() {
  var modeEl = document.getElementById("wb-fid-mode");
  if (!modeEl) return;
  var refEl = document.getElementById("wb-fid-ref");
  var runBtn = document.getElementById("wb-fid-run");
  var copyBtn = document.getElementById("wb-fid-copy");
  var hintEl = document.getElementById("wb-fid-hint");
  var errEl = document.getElementById("wb-fid-copy-err");
  var mode = modeEl.value || "auto";
  var hasAuto = modeEl.getAttribute("data-has-auto") === "1";
  var canGit = modeEl.getAttribute("data-can-git") === "1";
  if (refEl) refEl.hidden = (mode !== "git");
  var refVal = refEl ? refEl.value.trim() : "";
  var usable = mode === "auto" ? hasAuto : (mode === "git" ? refVal.length > 0 : true);
  if (runBtn) runBtn.disabled = !usable;
  if (copyBtn) copyBtn.disabled = !usable;
  if (hintEl) {
    if (!usable && mode === "auto") {
      hintEl.textContent = canGit
        ? "No prior statement edit or audited excerpt to compare yet. Edit the statement or select Specific git ref."
        : "No prior statement edit or audited excerpt to compare yet.";
      hintEl.hidden = false;
    } else if (!usable && mode === "git") {
      hintEl.textContent = "Enter a git revision (e.g. HEAD~1) to compare against.";
      hintEl.hidden = false;
    } else {
      hintEl.textContent = "";
      hintEl.hidden = true;
    }
  }
  if (errEl) {
    errEl.textContent = "";
    errEl.hidden = true;
  }
}

document.addEventListener("change", function (ev) {
  if (ev.target && ev.target.id === "wb-fid-mode") syncWorkbenchFidelityForm();
});
document.addEventListener("input", function (ev) {
  if (ev.target && ev.target.id === "wb-fid-ref") syncWorkbenchFidelityForm();
});

function initJobLiveStream() {
  var pre = document.getElementById("job-live-log") || document.getElementById("note-job-log");
  if (!pre || typeof EventSource !== "function") return;
  var streamUrl = pre.getAttribute("data-job-stream-url");
  if (!streamUrl) return;
  var isNote = pre.id === "note-job-log";
  var st = document.getElementById(isNote ? "note-job-status" : "job-live-status");
  var refBtn = document.getElementById(isNote ? "note-job-refresh" : "job-live-refresh");
  var cancelBtn = isNote ? null : document.getElementById("job-live-cancel");
  var autoRefresh = pre.getAttribute("data-job-auto-refresh") === "1";
  var redirectUrl = pre.getAttribute("data-job-redirect-url") || "";
  var clearPlaceholder = pre.getAttribute("data-job-clear-placeholder") === "1";
  if (cancelBtn) {
    cancelBtn.addEventListener("click", function () {
      var cancelUrl = cancelBtn.getAttribute("data-job-cancel-url");
      if (!cancelUrl || cancelBtn.disabled) return;
      cancelBtn.disabled = true;
      cancelBtn.textContent = "Cancelling...";
      if (st) st.textContent = "Cancelling...";
      fetch(cancelUrl, {
        method: "POST",
        headers: { "X-Autocrank-Csrf": window.Autocrank.csrf || "" }
      })
        .then(function (r) {
          return r.json().catch(function () { return {}; }).then(function (body) {
            return { ok: r.ok, status: r.status, body: body };
          });
        })
        .then(function (res) {
          if (!res.ok) {
            cancelBtn.disabled = false;
            cancelBtn.textContent = "Cancel";
            if (st) st.textContent = (res.body && res.body.error) || ("Cancel failed (HTTP " + res.status + ")");
          }
        })
        .catch(function () {
          cancelBtn.disabled = false;
          cancelBtn.textContent = "Cancel";
          if (st) st.textContent = "Cancel request failed";
        });
    });
  }
  var firstMsg = true;
  var appender = window.Autocrank.dom.createLogAppender(pre, { clearOnFirst: clearPlaceholder });
  var es = new EventSource(streamUrl);
  window.Autocrank.jobES = es;
  es.onmessage = function (e) {
    firstMsg = false;
    appender.push(e.data);
    if (e.data.indexOf("[done]") === 0) {
      appender.flushNow();
      es.close();
      if (cancelBtn) cancelBtn.hidden = true;
      if (refBtn) refBtn.hidden = false;
      var wasCancelled = e.data.indexOf("[done] cancelled") === 0;
      var doneLabel = wasCancelled ? "Cancelled" : "Finished";
      if (autoRefresh && redirectUrl) {
        if (window.Autocrank.dirty) {
          if (st) st.textContent = doneLabel + " (unsaved edits \u2014 refresh when ready)";
        } else {
          if (st) st.textContent = doneLabel + " \u2014 refreshing...";
          window.Autocrank.jobRedirectTimer = setTimeout(function () {
            window.Autocrank.jobRedirectTimer = null;
            if (window.Autocrank.dirty) {
              if (st) st.textContent = doneLabel + " (unsaved edits \u2014 refresh when ready)";
              return;
            }
            var nextUrl = redirectUrl;
            try {
              var curParams = new URLSearchParams(window.location.search);
              var u = new URL(redirectUrl, window.location.origin);
              var f = curParams.get("filter");
              if (f && f !== "all" && !u.searchParams.has("filter")) u.searchParams.set("filter", f);
              if (curParams.has("inactive") && curParams.get("inactive") !== "0" && !u.searchParams.has("inactive")) {
                u.searchParams.set("inactive", "1");
              }
              nextUrl = u.pathname + u.search + u.hash;
            } catch (_) {}
            window.location = nextUrl;
          }, 800);
        }
      } else {
        if (st) st.textContent = doneLabel;
      }
    } else if (e.data.indexOf("[error]") === 0) {
      appender.flushNow();
      if (cancelBtn) cancelBtn.hidden = true;
      if (st) st.textContent = "Failed";
      if (refBtn) refBtn.hidden = false;
      es.close();
    }
  };
  es.onerror = function () {
    appender.flushNow();
    es.close();
    if (cancelBtn) cancelBtn.hidden = true;
    if (firstMsg && clearPlaceholder) pre.textContent = "Stream unavailable or expired.\n";
    if (st && (st.textContent === "Running..." || st.textContent === "Running\u2026")) {
      st.textContent = "Stream closed";
    }
    if (refBtn) refBtn.hidden = false;
  };
}

function initLeftRail() {
  var activeCard = document.querySelector(".left-rail a.scard.active");
  if (activeCard && activeCard.scrollIntoView) {
    requestAnimationFrame(function () {
      try { activeCard.scrollIntoView({ block: "nearest" }); } catch (_) {}
    });
  }
  var liveRail = document.querySelector('.left-rail[data-live-rail="1"]');
  if (!liveRail || typeof fetch !== "function") return;
  var cards = Array.from(liveRail.querySelectorAll("a.scard[data-card-key]"));
  if (!cards.length) return;
  var origStatus = Object.create(null);
  cards.forEach(function (el) {
    var sw = el.querySelector(".slot-status-wrap");
    origStatus[el.getAttribute("data-card-key")] = sw ? sw.innerHTML : "";
  });
  var activeDetails = Object.create(null);
  function paintLive() {
    cards.forEach(function (el) {
      var ck = el.getAttribute("data-card-key");
      var info = activeDetails[ck];
      var sw = el.querySelector(".slot-status-wrap");
      var fl = el.querySelector(".slot-foot-left");
      var fr = el.querySelector(".slot-foot-right");
      var stTone = el.getAttribute("data-static-tone") || "st-mute";
      if (info) {
        el.classList.remove("st-ok", "st-warn", "st-err", "st-mute");
        el.classList.add("st-live", "is-ref-running");
        window.Autocrank.ensureLiveChip(sw, info.stage_code || "REF");
        if (fl) {
          fl.textContent = info.label || "referee";
          fl.title = info.full_label || info.label || "";
          fl.className = "slot-foot-left mono t-sub";
        }
        if (fr) {
          fr.textContent = info.started_ms ? window.Autocrank.fmtElapsed(info.started_ms) : "live";
          fr.className = "slot-foot-right mono t-live";
        }
      } else if (el.classList.contains("st-live") || (sw && sw.hasAttribute("data-live-stage"))) {
        el.classList.remove("st-live", "is-ref-running");
        el.classList.add(stTone);
        if (sw) {
          sw.removeAttribute("data-live-stage");
          sw.innerHTML = origStatus[ck] || "";
        }
        if (fl) {
          fl.textContent = el.getAttribute("data-foot-left") || "";
          fl.className = "slot-foot-left mono " + (el.getAttribute("data-foot-left-err") === "1" ? "t-err" : "t-sub");
          fl.removeAttribute("title");
        }
        if (fr) {
          fr.textContent = el.getAttribute("data-foot-right") || "";
          fr.className = "slot-foot-right mono " + (el.getAttribute("data-foot-right-tone") || "t-sub");
        }
      }
    });
  }
  function tickRailElapsed() {
    if (!Object.keys(activeDetails).length) return;
    cards.forEach(function (el) {
      var info = activeDetails[el.getAttribute("data-card-key")];
      if (!info || !info.started_ms) return;
      var fr = el.querySelector(".slot-foot-right");
      if (fr) fr.textContent = window.Autocrank.fmtElapsed(info.started_ms);
    });
  }
  function poll() {
    if (document.hidden) return;
    fetch("/api/referee-status", { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (j) {
        if (!j) return;
        activeDetails = Object.create(null);
        var det = j.details || {};
        var run = j.running || {};
        Object.keys(run).forEach(function (k) {
          activeDetails[k] = det[k] || { job_id: run[k], stage_code: "REF", label: "referee", started_ms: Date.now() };
        });
        paintLive();
      })
      .catch(function () {});
  }
  poll();
  setInterval(poll, 3500);
  setInterval(tickRailElapsed, 1000);
}

document.addEventListener("DOMContentLoaded", function () {
  document.documentElement.removeAttribute("data-boot-wb-mode");
  initRightRailTabs();
  applyResponsiveViewMode();
  window.addEventListener("resize", function () { applyResponsiveViewMode(); });
  initJobLiveStream();
  initLeftRail();
});
