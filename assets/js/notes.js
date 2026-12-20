(function () {
  "use strict";

  var metaEl = document.getElementById("lab-note-meta");
  if (!metaEl) return;
  var meta;
  try {
    meta = JSON.parse(metaEl.textContent || "{}");
  } catch (_) {
    return;
  }
  var dom = window.Autocrank && window.Autocrank.dom;
  if (!dom) return;

  var thread = meta.thread || "";
  var encThread = encodeURIComponent(thread);
  var activeFile = meta.file || "scratch.md";
  var isReadOnly = !!meta.readonly;
  var isStatic = !!meta.static_export || location.protocol === "file:";
  var editor = document.getElementById("lab-editor");
  var shaInput = document.getElementById("lab-expected-sha");
  var selHint = document.getElementById("lab-sel-hint");
  var shell = document.querySelector(".lab-shell");

  var state = {
    noteSha: meta.note_sha256 || "",
    diskChangedText: null,
    selectedText: "",
    selectedLineEnd: null,
    activeFig: (meta.figures && meta.figures[0]) ? meta.figures[0].rel : "",
    activeScript: (meta.scripts && meta.scripts[0]) ? meta.scripts[0].rel : "",
    activeBenchTab: (function () {
      var act = document.querySelector(".lab-bench-tab.active[data-bench-tab]");
      return (act && act.getAttribute("data-bench-tab")) || "outline";
    })(),
    railLeftWasHidden: null,
    figMtimes: {},
    scriptsByRel: {},
    scriptJob: null,
    activeInlineBar: null,
    pendingNoteReload: false,
    pendingNewFigure: false,
    stagedPlan: null,
    stagedPreview: null,
    statusEtag: null,
    pollTimer: null,
    acIndex: null,
    acPromise: null,
    inlineSec: null,
    mathPending: false,
    lintWarnings: [],
  };
  function figStamp(f) {
    return String(f && f.mtime_ms ? f.mtime_ms : 0) + ":" + String(f && f.size ? f.size : 0);
  }
  (meta.figures || []).forEach(function (f) { state.figMtimes[f.rel] = figStamp(f); });
  (meta.scripts || []).forEach(function (s) { state.scriptsByRel[s.rel] = s; });
  if (meta.staged_plan_json) {
    try { state.stagedPlan = JSON.parse(meta.staged_plan_json); } catch (_) {}
  }
  if (meta.staged_preview_json) {
    try { state.stagedPreview = JSON.parse(meta.staged_preview_json); } catch (_) {}
  }

  try {
    if (thread && !isStatic) localStorage.setItem("autocrank_last_tab_" + thread, "lab");
  } catch (_) {}

  function ackVersion() {
    if (typeof window.Autocrank.ackWorkspaceVersion === "function") {
      window.Autocrank.ackWorkspaceVersion();
    }
  }

  function slugify(s) {
    return String(s || "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 64);
  }

  function encodeAssetRel(rel) {
    return String(rel || "").split("/").map(encodeURIComponent).join("/");
  }

  function staticPrefix() {
    var sel = document.querySelector('header.topbar select[aria-label="Select thread"]');
    return (sel && sel.getAttribute("data-static-prefix")) || "";
  }

  function assetUrl(rel, bust) {
    if (isStatic) {
      return staticPrefix() + "t/" + encThread + "/notes/asset/" + encodeAssetRel(rel);
    }
    var base = "/t/" + encThread + "/notes/asset/" + encodeAssetRel(rel);
    return bust ? (base + "?v=" + encodeURIComponent(String(bust))) : base;
  }

  var previewDebounce = 0;
  var previewSeq = 0;

  function runPreviewFetch() {
    if (!editor) return;
    var url = editor.getAttribute("data-preview-url");
    var pv = document.getElementById("note-preview-body");
    if (!url || !pv) return;
    var seq = ++previewSeq;
    state.mathPending = true;
    dom.postForm(url, { raw_text: editor.value }, { headers: { "X-Autocrank-Csrf": dom.csrf() } })
      .then(function (res) {
        if (seq !== previewSeq || !pv.isConnected) return;
        if (!res.ok) {
          var box = document.createElement("span");
          box.className = "small";
          box.style.color = "var(--error)";
          box.setAttribute("role", "alert");
          box.textContent = (res.data && res.data.error) || res.text || ("Preview failed (HTTP " + res.status + ").");
          pv.replaceChildren(box);
          return;
        }
        var hxTrig = (res.headers && res.headers.get && res.headers.get("HX-Trigger")) || "";
        if (hxTrig) {
          try {
            var trig = JSON.parse(hxTrig);
            if (trig && Object.prototype.hasOwnProperty.call(trig, "lab-math-warn")) {
              state.lintWarnings = Array.isArray(trig["lab-math-warn"]) ? trig["lab-math-warn"] : [];
            }
          } catch (_) {}
        }
        pv.innerHTML = res.text || "";
        if (typeof window.Autocrank.renderMath === "function") {
          window.Autocrank.renderMath(pv);
        }
        attachPreviewAffordances();
      })
      .catch(function () {});
  }

  function schedulePreviewRefresh() {
    clearTimeout(previewDebounce);
    previewDebounce = setTimeout(runPreviewFetch, 250);
  }

  function triggerPreviewRefresh() {
    clearTimeout(previewDebounce);
    runPreviewFetch();
  }

  function isBenchOpen() {
    return !!(shell && shell.getAttribute("data-hide-right") !== "1");
  }

  function syncBenchButtons() {
    var open = isBenchOpen();
    document.querySelectorAll("[data-open-bench]").forEach(function (btn) {
      var tab = btn.getAttribute("data-open-bench");
      var active = open && state.activeBenchTab === tab;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-expanded", active ? "true" : "false");
    });
  }

  function applyLeftRailTempCollapse(shouldCollapse) {
    if (!shell) return;
    var leftHidden = shell.getAttribute("data-hide-left") === "1";
    if (shouldCollapse) {
      if (!leftHidden && state.railLeftWasHidden === null) {
        state.railLeftWasHidden = false;
        if (typeof window.applyRailState === "function") {
          window.applyRailState("left", true, false);
        } else {
          shell.setAttribute("data-hide-left", "1");
        }
      }
    } else if (state.railLeftWasHidden === false) {
      state.railLeftWasHidden = null;
      if (typeof window.applyRailState === "function") {
        window.applyRailState("left", false, false);
      } else {
        shell.removeAttribute("data-hide-left");
      }
    }
  }

  function setRightBenchHidden(hide) {
    if (!shell) return;
    if (typeof window.applyRailState === "function") {
      window.applyRailState("right", !!hide, false);
    } else {
      if (hide) shell.setAttribute("data-hide-right", "1");
      else shell.removeAttribute("data-hide-right");
      var sash = shell.querySelector('.sash[data-sash="right"]');
      if (sash) sash.classList.toggle("is-collapsed", !!hide);
    }
    if (hide) {
      applyLeftRailTempCollapse(false);
    } else {
      var ws = document.getElementById("split-ws");
      if (ws && ws.getAttribute("data-view-mode") === "split") {
        applyLeftRailTempCollapse(true);
      }
    }
    syncBenchButtons();
  }

  function closeBench() {
    setRightBenchHidden(true);
  }

  // ---------- View mode & Calm Lab Read-first defaults ----------
  window.Autocrank.manualMode = false;

  function setViewMode(mode, persist) {
    var el = document.getElementById("split-ws");
    if (!el) return;
    if (state.inlineSec && mode !== "preview") {
      closeInlineSectionEditor(false);
    }
    el.setAttribute("data-view-mode", mode);
    document.querySelectorAll("[data-mode-btn]").forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
    });
    if (mode === "split" && isBenchOpen()) {
      applyLeftRailTempCollapse(true);
    } else if (mode !== "split") {
      applyLeftRailTempCollapse(false);
    }
    if ((mode === "split" || mode === "edit") && editor && editor.__acHlSync) {
      editor.__acHlSync();
    }
    if (persist !== false) {
      window.Autocrank.manualMode = true;
    }
  }

  function applyResponsiveViewMode(force) {
    var ws = document.getElementById("split-ws");
    if (!ws || ws.hasAttribute("data-readonly") || (!force && window.Autocrank.manualMode)) return;
    var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
    if (pref === "split") {
      setViewMode("split", false);
      return;
    }
    setViewMode("preview", false);
  }
  window.Autocrank.applyResponsiveViewMode = applyResponsiveViewMode;

  document.querySelectorAll("[data-mode-btn]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var mode = btn.getAttribute("data-mode-btn");
      if (mode === "split" && window.innerWidth <= 1160) {
        setRightBenchHidden(true);
      }
      if (mode) setViewMode(mode, true);
    });
  });

  function enforceTwoPaneCeiling() {
    if (!shell || window.innerWidth > 1160) return;
    var benchHidden = shell.getAttribute("data-hide-right") === "1";
    var ws = document.getElementById("split-ws");
    if (!benchHidden && ws && ws.getAttribute("data-view-mode") === "split") {
      var targetMode = (document.activeElement === editor) ? "edit" : "preview";
      setViewMode(targetMode, false);
    }
  }

  var benchToggle = document.getElementById("lab-bench-toggle");
  if (benchToggle && shell) {
    benchToggle.addEventListener("click", function () {
      var hidden = shell.getAttribute("data-hide-right") === "1";
      setRightBenchHidden(!hidden);
      enforceTwoPaneCeiling();
    });
  }
  document.addEventListener("DOMContentLoaded", function () {
    applyResponsiveViewMode();
    enforceTwoPaneCeiling();
    syncBenchButtons();
    window.addEventListener("resize", function () {
      applyResponsiveViewMode();
      enforceTwoPaneCeiling();
    });
  });

  // ---------- Side Bench tabs, figures, & scripts ----------
  function activateBenchTab(tab) {
    if (!tab) return;
    state.activeBenchTab = tab;
    if (shell && shell.getAttribute("data-hide-right") === "1") {
      setRightBenchHidden(false);
      enforceTwoPaneCeiling();
    }
    document.querySelectorAll(".lab-bench-tab[data-bench-tab]").forEach(function (b) {
      var act = b.getAttribute("data-bench-tab") === tab;
      b.classList.toggle("active", act);
      b.setAttribute("aria-selected", act ? "true" : "false");
    });
    document.querySelectorAll(".lab-bench-panel[data-bench-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-bench-panel") !== tab;
    });
    syncBenchButtons();
  }

  document.querySelectorAll(".lab-bench-tab[data-bench-tab]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      activateBenchTab(btn.getAttribute("data-bench-tab"));
    });
  });

  document.querySelectorAll("[data-open-bench]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var tab = btn.getAttribute("data-open-bench");
      if (isBenchOpen() && state.activeBenchTab === tab) {
        closeBench();
      } else {
        activateBenchTab(tab);
      }
    });
  });

  document.querySelectorAll("[data-lab-close-bench]").forEach(function (btn) {
    btn.addEventListener("click", closeBench);
  });

  // ---------- Live Left-Rail Filter ----------
  var railFilter = document.getElementById("lab-rail-filter");
  if (railFilter) {
    document.querySelectorAll("details[data-rail-group]").forEach(function (d) {
      d.setAttribute("data-orig-open", d.open ? "1" : "0");
    });
    railFilter.addEventListener("input", function () {
      var q = (railFilter.value || "").trim().toLowerCase();
      document.querySelectorAll(".lab-rail-item").forEach(function (item) {
        var hay = ((item.getAttribute("data-rail-search") || "") + " " + (item.getAttribute("data-rail-label") || "") + " " + (item.textContent || "")).toLowerCase();
        item.hidden = !!(q && hay.indexOf(q) === -1);
      });
      document.querySelectorAll("details[data-rail-group]").forEach(function (grp) {
        var visibleItems = grp.querySelectorAll(".lab-rail-item:not([hidden])").length;
        if (q) {
          grp.hidden = visibleItems === 0;
          if (visibleItems > 0) grp.open = true;
        } else {
          grp.hidden = false;
          grp.open = grp.getAttribute("data-orig-open") === "1";
        }
      });
    });
  }

  function selectScriptInBench(sRel) {
    var info = state.scriptsByRel[sRel];
    if (!info) return false;
    state.activeScript = sRel;
    var nEl = document.getElementById("lab-script-name");
    if (nEl) nEl.textContent = "notes/scripts/" + sRel;
    var cEl = document.getElementById("lab-script-cmd-preview");
    if (cEl) { cEl.textContent = info.run_cmd; cEl.title = info.run_cmd; }
    var cpBtn = document.getElementById("lab-script-copy-cmd");
    if (cpBtn) cpBtn.setAttribute("data-copy-text", info.run_cmd);
    var codeEl = document.getElementById("lab-script-code");
    if (codeEl) codeEl.textContent = info.preview;
    var runEl = document.getElementById("lab-script-run-btn");
    if (runEl && !state.scriptJob) runEl.hidden = !info.runnable;
    document.querySelectorAll("[data-lab-select-script]").forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-lab-select-script") === sRel);
    });
    return true;
  }

  function showFigureInBench(rel, ext, revs, bust) {
    var stage = document.getElementById("lab-fig-stage");
    if (!stage || !rel) return;
    state.activeFig = rel;
    var e = ext || (rel.split(".").pop() || "").toLowerCase();
    var url = assetUrl(rel, bust);
    stage.setAttribute("data-active-fig", rel);
    stage.setAttribute("data-active-ext", e);
    stage.innerHTML = "";
    if (e === "html") {
      stage.appendChild(dom.el("iframe", {
        id: "lab-fig-frame",
        sandbox: "allow-scripts",
        referrerpolicy: "no-referrer",
        class: "lab-bench-frame",
        src: url,
        title: rel,
      }));
    } else {
      stage.appendChild(dom.el("img", {
        id: "lab-fig-img",
        class: "lab-bench-img",
        src: url,
        alt: rel,
      }));
    }
    var nameEl = document.getElementById("lab-fig-name");
    if (nameEl) nameEl.textContent = "notes/figures/" + rel;
    var rawLink = document.getElementById("lab-fig-open-raw");
    if (rawLink) rawLink.setAttribute("href", url);
    var revBtn = document.getElementById("lab-fig-revert-btn");
    if (revBtn) {
      revBtn.setAttribute("data-lab-revert-fig", rel);
      revBtn.hidden = !(revs && revs > 1);
    }
    var staleBar = document.getElementById("lab-fig-stale-bar");
    if (staleBar) staleBar.hidden = true;
    document.querySelectorAll("[data-lab-select-fig]").forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-lab-select-fig") === rel);
    });
  }

  document.addEventListener("click", function (ev) {
    var figBtn = ev.target.closest ? ev.target.closest("[data-lab-select-fig]") : null;
    if (figBtn) {
      showFigureInBench(
        figBtn.getAttribute("data-lab-select-fig"),
        figBtn.getAttribute("data-fig-ext"),
        parseInt(figBtn.getAttribute("data-fig-revs") || "0", 10),
        state.figMtimes[figBtn.getAttribute("data-lab-select-fig")] || 0
      );
      return;
    }
    var popBtn = ev.target.closest ? ev.target.closest("[data-pop-fig]") : null;
    if (popBtn) {
      var popRel = popBtn.getAttribute("data-pop-fig");
      activateBenchTab("figure");
      var match = document.querySelector('[data-lab-select-fig="' + CSS.escape(popRel) + '"]');
      showFigureInBench(
        popRel,
        match ? match.getAttribute("data-fig-ext") : "",
        match ? parseInt(match.getAttribute("data-fig-revs") || "0", 10) : 0,
        state.figMtimes[popRel] || 0
      );
      return;
    }
    var svgBtn = ev.target.closest ? ev.target.closest(".lab-svg-mode-btn[data-svg-mode]") : null;
    if (svgBtn) {
      ev.preventDefault();
      var figBox = svgBtn.closest(".lab-inline-fig[data-fig-rel]");
      var mode = svgBtn.getAttribute("data-svg-mode") || "auto";
      if (figBox) {
        var rel = figBox.getAttribute("data-fig-rel") || "";
        applySvgModeToFigure(figBox, mode);
        try { localStorage.setItem("autocrank_svg_mode_" + thread + "/" + rel, mode); } catch (_) {}
      }
      return;
    }
    var runInlineBtn = ev.target.closest ? ev.target.closest("[data-lab-run-script]") : null;
    if (runInlineBtn && !isReadOnly) {
      ev.preventDefault();
      var runRel = runInlineBtn.getAttribute("data-lab-run-script");
      var barEl = runInlineBtn.closest(".lab-script-bar");
      if (state.scriptJob && state.activeScript === runRel) {
        if (scriptRunBtn) scriptRunBtn.click();
        return;
      }
      if (state.scriptJob) {
        if (barEl) {
          var stBusy = barEl.querySelector(".lab-script-bar-st");
          if (stBusy) stBusy.textContent = "Another script is running";
        }
        activateBenchTab("script");
        return;
      }
      if (selectScriptInBench(runRel)) {
        state.activeInlineBar = barEl || null;
        if (barEl) {
          var trayEl = barEl.querySelector(".lab-script-bar-tray");
          var logEl = barEl.querySelector(".lab-script-bar-log");
          var stEl = barEl.querySelector(".lab-script-bar-st");
          if (trayEl) trayEl.hidden = false;
          if (logEl) logEl.textContent = "";
          if (stEl) stEl.textContent = "Starting...";
        }
        if (scriptRunBtn) scriptRunBtn.click();
      }
      return;
    }
    var scrBtn = ev.target.closest ? ev.target.closest("[data-lab-select-script]") : null;
    if (scrBtn) {
      var sRel = scrBtn.getAttribute("data-lab-select-script");
      if (selectScriptInBench(sRel) && scrBtn.classList.contains("lab-script-inline")) {
        activateBenchTab("script");
      }
      return;
    }
    var closeBtn = ev.target.closest ? ev.target.closest("[data-lab-close-modal]") : null;
    if (closeBtn) {
      var dlg = document.getElementById(closeBtn.getAttribute("data-lab-close-modal"));
      if (dlg && dlg.open) dlg.close();
      return;
    }
  });

  var reloadFigBtn = document.getElementById("lab-fig-reload-btn");
  if (reloadFigBtn) {
    reloadFigBtn.addEventListener("click", function () {
      if (!state.activeFig) return;
      var stage = document.getElementById("lab-fig-stage");
      var ext = stage ? stage.getAttribute("data-active-ext") : "";
      showFigureInBench(state.activeFig, ext, 2, Date.now());
    });
  }

  var revertFigBtn = document.getElementById("lab-fig-revert-btn");
  if (revertFigBtn && !isReadOnly) {
    revertFigBtn.addEventListener("click", function () {
      var rel = revertFigBtn.getAttribute("data-lab-revert-fig") || state.activeFig;
      if (!rel) return;
      revertFigBtn.disabled = true;
      dom.postJson("/t/" + encThread + "/notes/asset/revert", { rel: rel })
        .then(function (res) {
          revertFigBtn.disabled = false;
          if (!res.ok) return;
          var bust = Date.now();
          if (res.body && (res.body.mtime_ms || res.body.size)) {
            state.figMtimes[rel] = figStamp(res.body);
          }
          var stage = document.getElementById("lab-fig-stage");
          var ext = stage ? stage.getAttribute("data-active-ext") : "";
          showFigureInBench(rel, ext, 2, bust);
          refreshInlineFigure(rel, bust, ext === "html", true);
          ackVersion();
        })
        .catch(function () { revertFigBtn.disabled = false; });
    });
  }

  var copyCmdBtn = document.getElementById("lab-script-copy-cmd");
  if (copyCmdBtn) {
    copyCmdBtn.addEventListener("click", function () {
      var cmd = copyCmdBtn.getAttribute("data-copy-text") || "";
      if (cmd && typeof window.Autocrank.copyText === "function") {
        window.Autocrank.copyText(copyCmdBtn, cmd, "Copied cmd", 1500);
      }
    });
  }

  // ---------- Bounded Lab Script Run / Stop via SSE ----------
  var scriptRunBtn = document.getElementById("lab-script-run-btn");
  var scriptOut = document.getElementById("lab-script-out");
  var scriptOutStatus = document.getElementById("lab-script-out-status");
  var scriptOutLog = document.getElementById("lab-script-out-log");
  var scriptOutCue = document.getElementById("lab-script-out-fig-cue");
  var scriptOutClear = document.getElementById("lab-script-out-clear");
  var MAX_SCRIPT_DOM_LINES = 600;

  function setInlineBarStatus(msg, isOk, isErr) {
    var bar = state.activeInlineBar;
    if (!bar) return;
    var stEl = bar.querySelector(".lab-script-bar-st");
    if (stEl) {
      stEl.textContent = msg;
      stEl.classList.toggle("t-ok", !!isOk);
      stEl.classList.toggle("t-err", !!isErr);
    }
  }

  function setScriptButtonRunning(running) {
    if (!scriptRunBtn) return;
    if (running) {
      scriptRunBtn.hidden = false;
      scriptRunBtn.textContent = "\u25A0 Stop";
      scriptRunBtn.classList.remove("primary");
      scriptRunBtn.classList.add("btn-danger");
      scriptRunBtn.disabled = false;
      if (state.activeInlineBar) {
        var bRun = state.activeInlineBar.querySelector("[data-lab-run-script]");
        if (bRun) bRun.textContent = "\u25A0 Stop";
      }
    } else {
      scriptRunBtn.textContent = "\u25B6 Run";
      scriptRunBtn.classList.remove("btn-danger");
      scriptRunBtn.classList.add("primary");
      scriptRunBtn.disabled = false;
      var curInfo = state.scriptsByRel[state.activeScript];
      if (curInfo) scriptRunBtn.hidden = !curInfo.runnable;
      if (state.activeInlineBar) {
        var bRun2 = state.activeInlineBar.querySelector("[data-lab-run-script]");
        if (bRun2) bRun2.textContent = "\u25B6 Run";
      }
    }
  }

  function closeScriptStream() {
    if (!state.scriptJob) return;
    var es = state.scriptJob.es;
    if (es) {
      try { es.close(); } catch (_) {}
      if (window.Autocrank.jobES === es) window.Autocrank.jobES = null;
    }
    state.scriptJob = null;
    setScriptButtonRunning(false);
  }

  function appendScriptLogLine(line) {
    if (scriptOutLog) {
      if (!state.scriptJob) {
        scriptOutLog.textContent += (scriptOutLog.textContent ? "\n" : "") + line;
        scriptOutLog.scrollTop = scriptOutLog.scrollHeight;
      } else {
        var arr = state.scriptJob.lines;
        arr.push(line);
        if (arr.length > MAX_SCRIPT_DOM_LINES) {
          arr.splice(0, arr.length - MAX_SCRIPT_DOM_LINES);
        }
        scriptOutLog.textContent = arr.join("\n");
        scriptOutLog.scrollTop = scriptOutLog.scrollHeight;
      }
    }
    if (state.activeInlineBar) {
      var barLog = state.activeInlineBar.querySelector(".lab-script-bar-log");
      if (barLog) {
        var src = state.scriptJob ? state.scriptJob.lines.slice(-40).join("\n") : line;
        barLog.textContent = src;
        barLog.scrollTop = barLog.scrollHeight;
      }
    }
  }

  function showScriptFigureCue(label, reloadNeeded) {
    if (!scriptOutCue || !scriptOut || scriptOut.hidden) return;
    scriptOutCue.innerHTML = "";
    var btn = dom.el("button", {
      type: "button",
      class: "lab-mini-btn",
      text: label,
      on: {
        click: function () {
          if (reloadNeeded) {
            if (typeof window.reloadPreservingScroll === "function") {
              window.reloadPreservingScroll();
            } else {
              location.reload();
            }
          } else {
            activateBenchTab("figure");
          }
        }
      }
    });
    scriptOutCue.appendChild(btn);
    scriptOutCue.hidden = false;
  }

  if (scriptOutClear && scriptOut) {
    scriptOutClear.addEventListener("click", function () {
      if (state.scriptJob) return;
      scriptOut.hidden = true;
      var needsReload = state.pendingNoteReload || state.pendingNewFigure;
      state.pendingNoteReload = false;
      state.pendingNewFigure = false;
      state.statusEtag = null;
      if (needsReload && !window.Autocrank.dirty && !document.querySelector("dialog[open]")) {
        if (typeof window.reloadPreservingScroll === "function") {
          window.reloadPreservingScroll();
        } else {
          location.reload();
        }
        return;
      }
      pollLabStatus();
    });
  }

  if (scriptRunBtn && !isReadOnly) {
    scriptRunBtn.addEventListener("click", function () {
      if (state.scriptJob) {
        scriptRunBtn.disabled = true;
        if (scriptOutStatus) scriptOutStatus.textContent = "Stopping...";
        dom.postJson(state.scriptJob.cancelUrl, {})
          .then(function (res) {
            if (!res.ok && state.scriptJob) {
              scriptRunBtn.disabled = false;
              if (scriptOutStatus) {
                scriptOutStatus.textContent = (res.body && res.body.error) || ("Stop failed (HTTP " + res.status + ")");
                scriptOutStatus.className = "mono small t-err";
              }
            }
          })
          .catch(function () {
            if (state.scriptJob) scriptRunBtn.disabled = false;
          });
        return;
      }
      if (!state.activeScript) return;
      scriptRunBtn.disabled = true;
      if (scriptOut) scriptOut.hidden = false;
      if (scriptOutLog) scriptOutLog.textContent = "";
      if (scriptOutCue) { scriptOutCue.innerHTML = ""; scriptOutCue.hidden = true; }
      if (scriptOutStatus) {
        scriptOutStatus.textContent = "Starting...";
        scriptOutStatus.className = "mono small";
      }
      dom.postJson("/t/" + encThread + "/notes/scripts/run", { rel: state.activeScript })
        .then(function (res) {
          if (!res.ok || !res.body || !res.body.stream_url) {
            var errMsg = (res.body && res.body.error) || ("Failed to start script (HTTP " + res.status + ")");
            if (scriptOutStatus) {
              scriptOutStatus.textContent = "Failed";
              scriptOutStatus.className = "mono small t-err";
            }
            if (scriptOutLog) scriptOutLog.textContent = errMsg;
            setScriptButtonRunning(false);
            return;
          }
          var es = new EventSource(res.body.stream_url);
          window.Autocrank.jobES = es;
          state.scriptJob = {
            jobId: res.body.job_id,
            cancelUrl: res.body.cancel_url,
            es: es,
            lines: [],
            done: false,
          };
          setScriptButtonRunning(true);
          if (scriptOutStatus) {
            scriptOutStatus.textContent = res.body.sandboxed ? "Running (bwrap)..." : "Running...";
            scriptOutStatus.className = "mono small";
          }
          setInlineBarStatus(res.body.sandboxed ? "Running (bwrap)..." : "Running...", false, false);
          es.onmessage = function (ev) {
            var line = String(ev.data || "");
            appendScriptLogLine(line);
            if (line.indexOf("[done]") === 0 || line.indexOf("[error]") === 0) {
              var ok = line.indexOf("[done]") === 0;
              var summary = line.replace(/^\[(done|error)\]\s*/, "");
              if (state.scriptJob) state.scriptJob.done = true;
              closeScriptStream();
              if (scriptOutStatus) {
                scriptOutStatus.textContent = summary;
                scriptOutStatus.className = ok ? "mono small t-ok" : "mono small t-err";
              }
              setInlineBarStatus(summary, ok, !ok);
              state.activeInlineBar = null;
              ackVersion();
              pollLabStatus();
            }
          };
          es.onerror = function () {
            if (state.scriptJob && !state.scriptJob.done) {
              closeScriptStream();
              if (scriptOutStatus) {
                scriptOutStatus.textContent = "Stream disconnected";
                scriptOutStatus.className = "mono small t-err";
              }
              setInlineBarStatus("Stream disconnected", false, true);
              state.activeInlineBar = null;
            }
          };
        })
        .catch(function (err) {
          if (scriptOutStatus) {
            scriptOutStatus.textContent = "Request failed";
            scriptOutStatus.className = "mono small t-err";
          }
          if (scriptOutLog) scriptOutLog.textContent = String(err || "Network error");
          setScriptButtonRunning(false);
        });
    });
  }
  window.addEventListener("pagehide", closeScriptStream);

  function refreshInlineFigure(rel, bust, isHtml, forceHtmlReload) {
    var figs = document.querySelectorAll('#note-preview-body .lab-inline-fig[data-fig-rel]');
    figs.forEach(function (fig) {
      if (fig.getAttribute("data-fig-rel") !== rel) return;
      if (isHtml) {
        var frame = fig.querySelector("iframe.lab-fig-frame");
        if (!frame) return;
        if (forceHtmlReload) {
          frame.setAttribute("src", assetUrl(rel, bust));
          var existing = fig.querySelector(".lab-inline-reload");
          if (existing) existing.remove();
          return;
        }
        var bar = fig.querySelector(".lab-inline-fig-bar");
        if (bar && !bar.querySelector(".lab-inline-reload")) {
          var btn = dom.el("button", {
            type: "button",
            class: "lab-mini-btn lab-inline-reload",
            text: "Updated \u00B7 Reload",
            on: {
              click: function () {
                frame.setAttribute("src", assetUrl(rel, Date.now()));
                btn.remove();
              }
            }
          });
          bar.appendChild(btn);
        }
        return;
      }
      var img = fig.querySelector("img.lab-inline-img");
      if (img) img.setAttribute("src", assetUrl(rel, bust));
    });
  }

  // ---------- Raw Markdown selection & editor tools ----------
  function captureEditorSelection() {
    if (!editor) return;
    var s = editor.selectionStart;
    var e = editor.selectionEnd;
    if (typeof s === "number" && typeof e === "number" && e > s) {
      var picked = editor.value.slice(s, e).trim();
      if (picked) {
        state.selectedText = picked;
        state.selectedLineEnd = editor.value.slice(0, e).split("\n").length;
        var lines = picked.split(/\r?\n/).length;
        if (selHint) selHint.textContent = lines + (lines === 1 ? " line selected" : " lines selected");
        return;
      }
    }
    state.selectedText = "";
    state.selectedLineEnd = null;
    if (selHint) selHint.textContent = "";
  }

  // ---------- Lab Caret Autocomplete ([[, \, /) ----------
  function ensureAcIndex() {
    if (state.acIndex) return Promise.resolve(state.acIndex);
    if (state.acPromise) return state.acPromise;
    if (isStatic) return Promise.resolve(null);
    state.acPromise = fetch("/t/" + encThread + "/notes/ac-index", { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        state.acPromise = null;
        if (data && typeof data === "object") state.acIndex = data;
        return state.acIndex;
      })
      .catch(function () { state.acPromise = null; return null; });
    return state.acPromise;
  }

  function matchLabAc(_ta, ctx) {
    if (ctx.inCode || ctx.inFrontmatter) return null;
    var before = ctx.before;
    var pos = ctx.pos;

    var wikiM = /\[\[([^\]\n]*)$/.exec(before);
    if (wikiM && !ctx.inMath) {
      if (!state.acIndex) {
        ensureAcIndex().then(function () { if (labAc && _ta === document.activeElement) labAc.refresh(_ta); });
        return null;
      }
      var q = wikiM[1].toLowerCase();
      var items = [];
      (state.acIndex.cards || []).forEach(function (c) {
        var hay = (c.slug + " " + (c.title || "")).toLowerCase();
        if (!q || hay.indexOf(q) !== -1) {
          items.push({ lead: c.slug, sub: c.title || "", key: (c.kind || "card").toUpperCase(), insert: c.slug + "]]", dedupClose: "]]" });
        }
      });
      (state.acIndex.excerpts || []).forEach(function (e) {
        var key = e.slug || e.ref || "";
        var hay = (key + " " + (e.title || "") + " " + (e.locator || "")).toLowerCase();
        if (!q || hay.indexOf(q) !== -1) {
          var isSusp = e.status === "SUSPECT" || !!e.suspect;
          items.push({ lead: key, sub: e.title || e.locator || "", key: isSusp ? "SUSP" : "SRC", insert: key + "]]", dedupClose: "]]" });
        }
      });
      (state.acIndex.dead_ends || []).forEach(function (d) {
        var hay = (d.slug + " " + (d.title || "")).toLowerCase();
        if (!q || hay.indexOf(q) !== -1) {
          items.push({ lead: d.slug, sub: d.title || "", key: "DEAD", insert: d.slug + "]]", dedupClose: "]]" });
        }
      });
      (state.acIndex.cross_cards || []).forEach(function (cc) {
        var key = cc.slug || cc.ref || "";
        var hay = (key + " " + (cc.title || "")).toLowerCase();
        if (!q || hay.indexOf(q) !== -1) {
          items.push({ lead: key, sub: cc.title || "", key: "X-CARD", insert: key + "]]", dedupClose: "]]" });
        }
      });
      if (!items.length) return null;
      return { kind: "wiki", header: "LINKS ([[card]] / [[source#slug]])", start: pos - wikiM[1].length, end: pos, items: items.slice(0, 12) };
    }

    var macM = /(?:^|[^\\])\\([A-Za-z][A-Za-z0-9]*)$/.exec(before);
    if (macM && typeof window.Autocrank.buildMacroAcItems === "function") {
      var mItems = window.Autocrank.buildMacroAcItems(macM[1]);
      if (mItems.length) {
        return {
          kind: "macro",
          header: "MACROS (\\)",
          start: pos - macM[1].length - 1,
          end: pos,
          items: mItems,
          enterAccepts: false
        };
      }
    }

    var slashM = /(?:^|\s)\/([a-z0-9_-]*)$/i.exec(ctx.lineBefore);
    if (slashM && !ctx.inMath) {
      var sq = slashM[1].toLowerCase();
      var startPos = pos - slashM[1].length - 1;
      var slashItems = [
        { lead: "/math", sub: "Display equation $$...$$", key: "BLOCK", insert: "$$\n\n$$", cursorBack: 3 },
        { lead: "/align", sub: "Aligned equation block", key: "BLOCK", insert: "$$\n\\begin{align*}\n  \n\\end{align*}\n$$", cursorBack: 17 },
        { lead: "/question", sub: "Open question - [?]", key: "STEER", insert: "- [?] ", cursorBack: 0 },
        { lead: "/conjecture", sub: "Conjecture heading", key: "SEC", insert: "### Conjecture\n\n", cursorBack: 0 },
      ];
      if (state.acIndex && Array.isArray(state.acIndex.figures)) {
        state.acIndex.figures.forEach(function (f) {
          var rel = typeof f === "string" ? f : (f && f.rel ? f.rel : "");
          if (!rel) return;
          var stem = rel.replace(/\.[^.]+$/, "");
          slashItems.push({ lead: "/fig " + rel, sub: "Embed figures/" + rel, key: "FIG", insert: "![" + stem + "](figures/" + rel + ")", cursorBack: 0 });
        });
      }
      if (state.acIndex && Array.isArray(state.acIndex.scripts)) {
        state.acIndex.scripts.forEach(function (s) {
          var rel = typeof s === "string" ? s : (s && s.rel ? s.rel : "");
          if (!rel) return;
          slashItems.push({ lead: "/script " + rel, sub: "Link scripts/" + rel, key: "SCR", insert: "[" + rel + "](scripts/" + rel + ")", cursorBack: 0 });
        });
      }
      var filtered = slashItems.filter(function (it) {
        return !sq || (it.lead + " " + it.sub).toLowerCase().indexOf(sq) !== -1;
      });
      if (!filtered.length) return null;
      return { kind: "slash", header: "INSERT BLOCK (/)", start: startPos, end: pos, items: filtered.slice(0, 10) };
    }
    return null;
  }

  var labAc = null;
  if (editor && !isReadOnly) {
    if (typeof window.Autocrank.attachMdHighlight === "function") {
      window.Autocrank.attachMdHighlight(editor);
    }
    editor.addEventListener("focus", function () { ensureAcIndex(); }, { once: true });
    if (typeof window.Autocrank.attachAc === "function") {
      labAc = window.Autocrank.attachAc(editor, { match: matchLabAc });
    }
    editor.addEventListener("select", captureEditorSelection);
    editor.addEventListener("mouseup", captureEditorSelection);
    editor.addEventListener("keyup", captureEditorSelection);
    document.querySelectorAll("[data-lab-insert]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var kind = btn.getAttribute("data-lab-insert");
        var ins = window.Autocrank.insertTextareaText;
        var s = editor.selectionStart != null ? editor.selectionStart : editor.value.length;
        var e = editor.selectionEnd != null ? editor.selectionEnd : s;
        if (kind === "link") {
          ensureAcIndex().then(function () {
            if (ins) ins(editor, s, e, "[[");
            if (labAc) labAc.refresh(editor);
          });
          return;
        }
        if (kind === "macro") {
          if (ins) ins(editor, s, e, "\\");
          if (labAc) labAc.refresh(editor);
          return;
        }
        if (kind === "slash") {
          var needNl = s > 0 && editor.value[s - 1] !== "\n" && editor.value[s - 1] !== " ";
          ensureAcIndex().then(function () {
            if (ins) ins(editor, s, e, (needNl ? "\n" : "") + "/");
            if (labAc) labAc.refresh(editor);
          });
          return;
        }
        if (kind === "math") {
          if (ins) ins(editor, s, e, "\n$$\n\n$$\n", 4);
        } else {
          if (ins) ins(editor, s, e, "\n- [?] ");
        }
        window.Autocrank.dirty = true;
        triggerPreviewRefresh();
      });
    });
  }

  var rawTomlBtn = document.getElementById("lab-raw-toml-btn");
  if (rawTomlBtn && editor) {
    rawTomlBtn.addEventListener("click", function () {
      var ws = document.getElementById("split-ws");
      if (ws && ws.getAttribute("data-view-mode") === "preview") {
        setViewMode("split", true);
      }
      var val = editor.value || "";
      var endIdx = 0;
      if (val.indexOf("+++") === 0) {
        var closePos = val.indexOf("\n+++", 3);
        if (closePos >= 0) endIdx = closePos + 4;
      }
      editor.focus();
      editor.setSelectionRange(0, endIdx);
      editor.scrollTop = 0;
    });
  }

  // ---------- Save helper (used by inline section edit, quick-jot, steer, upload) ----------
  function saveNoteBufferAsync(nextRaw) {
    return dom.postForm("/t/" + encThread + "/notes/save", {
      csrf: dom.csrf(),
      file: activeFile,
      expected_sha256: state.noteSha,
      raw_text: nextRaw,
    }, { headers: { Accept: "application/json" } }).then(function (res) {
      if (res.status === 409) {
        if (conflictBar) conflictBar.hidden = false;
        return { ok: false, conflict: true, error: "File changed on disk" };
      }
      if (res.ok && res.data && res.data.sha256) {
        state.noteSha = res.data.sha256;
        if (shaInput) shaInput.value = res.data.sha256;
        if (editor) {
          editor.value = nextRaw;
          if (editor.__acHlSync) editor.__acHlSync();
        }
        window.Autocrank.dirty = false;
        ackVersion();
        triggerPreviewRefresh();
        return { ok: true, sha256: res.data.sha256 };
      }
      return { ok: false, error: res.error || ("HTTP " + res.status) };
    });
  }

  // ---------- Editable Trail Goal (hunch) ----------
  var goalInp = document.getElementById("lab-goal-inp");
  var goalSaved = document.getElementById("lab-goal-saved");
  if (goalInp && !isReadOnly) {
    var goalOrig = goalInp.value.trim();
    var saveGoal = function () {
      var val = goalInp.value.trim();
      if (val === goalOrig) return;
      goalInp.disabled = true;
      var payload = { file: activeFile, hunch: val, expected_sha256: state.noteSha };
      if (editor && window.Autocrank.dirty) payload.raw_trail_buffer = editor.value;
      dom.postJson("/t/" + encThread + "/notes/status", payload).then(function (res) {
        goalInp.disabled = false;
        if (res.status === 409 && conflictBar) { conflictBar.hidden = false; return; }
        if (!res.ok || !res.body) return;
        goalOrig = (res.body.hunch || "").trim();
        goalInp.value = goalOrig;
        if (goalSaved) {
          goalSaved.textContent = "Saved";
          setTimeout(function () { if (goalSaved) goalSaved.textContent = ""; }, 1600);
        }
        if (editor && typeof res.body.raw_text === "string") {
          editor.value = res.body.raw_text;
          if (editor.__acHlSync) editor.__acHlSync();
          window.Autocrank.dirty = false;
        }
        if (res.body.sha256) {
          state.noteSha = res.body.sha256;
          if (shaInput) shaInput.value = res.body.sha256;
        }
        ackVersion();
        triggerPreviewRefresh();
      }).catch(function () { goalInp.disabled = false; });
    };
    goalInp.addEventListener("blur", saveGoal);
    goalInp.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); goalInp.blur(); }
      else if (ev.key === "Escape") {
        goalInp.value = goalOrig;
        goalInp.blur();
      }
    });
  }

  // ---------- Scratchpad Quick-Jot & Trail Open Question Composer ----------
  var jotBtn = document.getElementById("lab-quick-jot-btn");
  var jotInp = document.getElementById("lab-quick-jot-inp");
  if (jotInp && editor && !isReadOnly) {
    var submitJot = function () {
      var txt = jotInp.value.trim();
      if (!txt) return;
      jotInp.disabled = true;
      if (jotBtn) jotBtn.disabled = true;
      var cur = editor.value.replace(/\s+$/, "");
      var line = (txt.indexOf("- ") === 0 || txt.indexOf("* ") === 0) ? txt : ("- " + txt);
      var nextRaw = (cur ? (cur + "\n\n") : "") + line + "\n";
      saveNoteBufferAsync(nextRaw).then(function (r) {
        jotInp.disabled = false;
        if (jotBtn) jotBtn.disabled = false;
        if (r.ok) { jotInp.value = ""; jotInp.focus(); }
      }).catch(function () {
        jotInp.disabled = false;
        if (jotBtn) jotBtn.disabled = false;
      });
    };
    if (jotBtn) jotBtn.addEventListener("click", submitJot);
    jotInp.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); submitJot(); }
    });
  }

  var steerBtn = document.getElementById("lab-steer-btn");
  var steerInp = document.getElementById("lab-steer-inp");
  if (steerInp && editor && !isReadOnly) {
    var submitSteer = function () {
      var txt = steerInp.value.trim();
      if (!txt) return;
      steerInp.disabled = true;
      if (steerBtn) steerBtn.disabled = true;
      var cur = editor.value.replace(/\r\n/g, "\n");
      var lines = cur.split("\n");
      var qHeadingIdx = -1;
      for (var i = 0; i < lines.length; i++) {
        if (/^##\s+open\s+questions?\s*$/i.test(lines[i].trim())) {
          qHeadingIdx = i;
          break;
        }
      }
      var nextRaw;
      if (qHeadingIdx >= 0) {
        var insertAt = lines.length;
        for (var j = qHeadingIdx + 1; j < lines.length; j++) {
          if (/^##\s+/.test(lines[j])) { insertAt = j; break; }
        }
        while (insertAt > qHeadingIdx + 1 && lines[insertAt - 1].trim() === "") insertAt--;
        lines.splice(insertAt, 0, "- [?] " + txt);
        nextRaw = lines.join("\n") + (cur.endsWith("\n") ? "" : "\n");
      } else {
        var trimmed = cur.replace(/\s+$/, "");
        nextRaw = (trimmed ? (trimmed + "\n\n") : "") + "## Open questions\n\n- [?] " + txt + "\n";
      }
      saveNoteBufferAsync(nextRaw).then(function (r) {
        steerInp.disabled = false;
        if (steerBtn) steerBtn.disabled = false;
        if (r.ok) { steerInp.value = ""; }
      }).catch(function () {
        steerInp.disabled = false;
        if (steerBtn) steerBtn.disabled = false;
      });
    };
    if (steerBtn) steerBtn.addEventListener("click", submitSteer);
    steerInp.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter") { ev.preventDefault(); submitSteer(); }
    });
  }

  // ---------- Trail status pill cycling ----------
  var statusBtn = document.getElementById("lab-status-btn");
  if (statusBtn && !isReadOnly) {
    var cycle = { active: "succeeded", succeeded: "pruned", pruned: "active" };
    statusBtn.addEventListener("click", function () {
      var cur = statusBtn.getAttribute("data-trail-status") || "active";
      var next = cycle[cur] || "active";
      statusBtn.disabled = true;
      var payload = {
        file: activeFile,
        status: next,
        expected_sha256: state.noteSha,
      };
      if (editor && window.Autocrank.dirty) {
        payload.raw_trail_buffer = editor.value;
      }
      dom.postJson("/t/" + encThread + "/notes/status", payload).then(function (res) {
        statusBtn.disabled = false;
        if (res.status === 409 && conflictBar) {
          conflictBar.hidden = false;
          return;
        }
        if (!res.ok || !res.body) return;
        statusBtn.setAttribute("data-trail-status", res.body.status);
        statusBtn.textContent = res.body.status;
        if (editor && typeof res.body.raw_text === "string") {
          editor.value = res.body.raw_text;
          if (editor.__acHlSync) editor.__acHlSync();
          window.Autocrank.dirty = false;
        }
        if (res.body.sha256) {
          state.noteSha = res.body.sha256;
          if (shaInput) shaInput.value = res.body.sha256;
        }
        ackVersion();
      }).catch(function () { statusBtn.disabled = false; });
    });
  }

  // ---------- Dirty-safe Copy context / brief ----------
  function runCopyBrief(btn, focusQuestion, mode) {
    if (isStatic) return;
    if (mode === "path") {
      var relPath = "threads/" + thread + "/notes/" + activeFile;
      if (typeof window.Autocrank.copyText === "function") {
        window.Autocrank.copyText(btn, relPath, "Copied path", 1600);
      }
      return;
    }
    var qs = new URLSearchParams({ file: activeFile });
    if (mode && mode !== "brief") qs.set("mode", mode);
    var focus = focusQuestion || state.selectedText || "";
    if (focus) qs.set("q", focus.slice(0, 800));
    if (state.activeFig) qs.set("fig", state.activeFig);
    if (state.activeScript) qs.set("script", state.activeScript);
    var url = "/t/" + encThread + "/notes/brief?" + qs.toString();

    var saveFirst = Promise.resolve("clean");
    if (editor && window.Autocrank.dirty && !isReadOnly) {
      saveFirst = dom.postForm("/t/" + encThread + "/notes/save", {
        csrf: dom.csrf(),
        file: activeFile,
        expected_sha256: state.noteSha,
        raw_text: editor.value,
      }, { headers: { Accept: "application/json" } }).then(function (res) {
        if (res.ok && res.data && res.data.sha256) {
          state.noteSha = res.data.sha256;
          if (shaInput) shaInput.value = res.data.sha256;
          window.Autocrank.dirty = false;
          ackVersion();
          return "saved";
        }
        return "unsaved";
      }).catch(function () { return "unsaved"; });
    }

    saveFirst.then(function (saveState) {
      return fetch(url, { cache: "no-store" })
        .then(function (r) { return r.ok ? r.text() : ""; })
        .then(function (txt) {
          var finalText = txt || ("Trail: threads/" + thread + "/notes/" + activeFile);
          var label = mode === "closure" ? "Copied closure" : (mode === "questions" ? "Copied questions" : "Copied brief");
          if (saveState === "saved") {
            label = "Saved & " + label.toLowerCase();
          } else if (saveState === "unsaved" && editor) {
            finalText += "\n[unsaved in browser]\n" + editor.value.slice(0, 2000) + "\n";
            label = "Copied (unsaved buffer)";
          }
          if (typeof window.Autocrank.copyText === "function") {
            window.Autocrank.copyText(btn, finalText, label, 1800);
          }
        })
        .catch(function () {});
    });
  }

  var copyBriefBtn = document.getElementById("lab-copy-brief-btn");
  var ctxMenuBtn = document.getElementById("lab-ctx-menu-btn");
  var ctxMenu = document.getElementById("lab-ctx-menu");
  if (copyBriefBtn) {
    copyBriefBtn.addEventListener("click", function () {
      if (ctxMenu) ctxMenu.hidden = true;
      if (ctxMenuBtn) ctxMenuBtn.setAttribute("aria-expanded", "false");
      runCopyBrief(copyBriefBtn, "", "closure");
    });
  }
  if (ctxMenuBtn && ctxMenu) {
    ctxMenuBtn.addEventListener("click", function (ev) {
      ev.stopPropagation();
      var nextOpen = ctxMenu.hidden;
      ctxMenu.hidden = !nextOpen;
      ctxMenuBtn.setAttribute("aria-expanded", nextOpen ? "true" : "false");
    });
    ctxMenu.addEventListener("click", function (ev) {
      var opt = ev.target && ev.target.closest ? ev.target.closest("[data-lab-copy-mode]") : null;
      if (!opt) return;
      ev.preventDefault();
      var m = opt.getAttribute("data-lab-copy-mode") || "brief";
      ctxMenu.hidden = true;
      ctxMenuBtn.setAttribute("aria-expanded", "false");
      runCopyBrief(copyBriefBtn || opt, "", m);
    });
    document.addEventListener("click", function (ev) {
      if (!ctxMenu.hidden && !ctxMenu.contains(ev.target) && ev.target !== ctxMenuBtn) {
        ctxMenu.hidden = true;
        ctxMenuBtn.setAttribute("aria-expanded", "false");
      }
    });
    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape" && !ctxMenu.hidden) {
        ctxMenu.hidden = true;
        ctxMenuBtn.setAttribute("aria-expanded", "false");
      }
    });
  }

  // ---------- Non-destructive SVG display toggle (Auto | Invert | Paper) ----------
  function applySvgModeToFigure(figBox, mode) {
    if (!figBox) return;
    var m = (mode === "invert" || mode === "paper") ? mode : "auto";
    figBox.classList.toggle("is-invert", m === "invert");
    figBox.classList.toggle("is-paper", m === "paper");
    figBox.querySelectorAll(".lab-svg-mode-btn[data-svg-mode]").forEach(function (b) {
      var on = b.getAttribute("data-svg-mode") === m;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    });
  }

  // ---------- Outline Drawer rebuild ----------
  function rebuildLabOutline() {
    var list = document.getElementById("lab-outline-list");
    var pv = document.getElementById("note-preview-body");
    if (!list || !pv) return;
    var hs = pv.querySelectorAll("h2[id], h3[id]");
    list.innerHTML = "";
    hs.forEach(function (h) {
      var clone = h.cloneNode(true);
      clone.querySelectorAll("button").forEach(function (b) { b.remove(); });
      var label = (clone.textContent || "").trim();
      if (!label) return;
      var level = h.tagName === "H3" ? "3" : "2";
      var btn = dom.el("button", {
        type: "button",
        class: "lab-outline-item is-h" + level,
        text: label,
        on: {
          click: function () {
            var target = document.getElementById(h.id);
            if (target && target.scrollIntoView) {
              target.scrollIntoView({ behavior: "smooth", block: "start" });
            }
          }
        }
      });
      list.appendChild(btn);
    });
    if (!hs.length) {
      list.appendChild(dom.el("div", { class: "small muted", text: "Add ## headings to build an outline." }));
    }
    var cnt = String(hs.length);
    document.querySelectorAll('[data-bench-tab="outline"] .lab-tab-cnt, [data-open-bench="outline"] .lab-tab-cnt').forEach(function (el) {
      el.textContent = cnt;
    });
  }

  // ---------- Math & Markdown Lint Error Bar ----------
  function refreshMathErrorBar() {
    var bar = document.getElementById("lab-err-bar");
    var pv = document.getElementById("note-preview-body");
    if (!bar || !pv) return;
    var katexErrs = pv.querySelectorAll(".katex-error");
    var lints = state.lintWarnings || [];
    var total = katexErrs.length + lints.length;
    if (total === 0) {
      bar.hidden = true;
      bar.innerHTML = "";
      return;
    }
    bar.innerHTML = "";
    var firstText = "";
    var jumpNeedle = "";
    var jumpLine = null;
    if (katexErrs.length > 0) {
      var ke = katexErrs[0];
      jumpNeedle = (ke.textContent || "").trim();
      firstText = "Math parse error: " + (ke.getAttribute("title") || jumpNeedle || "KaTeX syntax issue").slice(0, 140);
    } else if (lints.length > 0) {
      var lw = lints[0];
      firstText = String(lw);
      var lm = /line\s+(\d+)/i.exec(firstText);
      if (lm) jumpLine = parseInt(lm[1], 10);
    }
    bar.appendChild(dom.el("span", {
      class: "lab-err-msg",
      text: (total > 1 ? ("(" + total + ") ") : "") + firstText
    }));
    if (editor && !isReadOnly) {
      bar.appendChild(dom.el("button", {
        type: "button",
        class: "lab-mini-btn",
        text: "Jump",
        on: {
          click: function () {
            var ws = document.getElementById("split-ws");
            if (ws && ws.getAttribute("data-view-mode") === "preview") setViewMode("split", true);
            editor.focus();
            var idx = -1;
            if (jumpLine && jumpLine > 0) {
              var ls = editor.value.split("\n");
              var pos = 0;
              for (var i = 0; i < Math.min(jumpLine - 1, ls.length); i++) pos += ls[i].length + 1;
              idx = pos;
            } else if (jumpNeedle) {
              idx = editor.value.indexOf(jumpNeedle);
            }
            if (idx >= 0) {
              editor.setSelectionRange(idx, idx + Math.max(0, jumpNeedle.length));
              var lineNo = editor.value.slice(0, idx).split("\n").length;
              editor.scrollTop = Math.max(0, (lineNo - 4) * 20);
            }
          }
        }
      }));
    }
    bar.hidden = false;
  }

  document.body.addEventListener("lab-math-warn", function (ev) {
    var val = ev.detail && ev.detail.value !== undefined ? ev.detail.value : ev.detail;
    state.lintWarnings = Array.isArray(val) ? val : [];
    refreshMathErrorBar();
  });

  // ---------- Section-Level Inline Editing in Read Mode ----------
  function closeInlineSectionEditor(confirmDirty) {
    var sec = state.inlineSec;
    if (!sec) return true;
    if (confirmDirty && sec.ta && sec.ta.value !== sec.origText) {
      if (!window.confirm("Discard unsaved edits in this section?")) return false;
    }
    if (sec.ac && sec.ac.destroy) sec.ac.destroy();
    if (sec.hl && sec.hl.destroy) sec.hl.destroy();
    if (sec.wrapEl && sec.wrapEl.parentNode) sec.wrapEl.parentNode.removeChild(sec.wrapEl);
    (sec.hiddenEls || []).forEach(function (el) { el.hidden = false; });
    state.inlineSec = null;
    return true;
  }

  function autoResizeTextarea(ta) {
    if (!ta) return;
    ta.style.height = "auto";
    ta.style.height = Math.max(120, Math.min(640, ta.scrollHeight + 6)) + "px";
  }

  function saveInlineSectionEditor() {
    var sec = state.inlineSec;
    if (!sec || !editor || sec.saving) return;
    var lines = editor.value.replace(/\r\n/g, "\n").split("\n");
    var sIdx = Math.max(0, Math.min(sec.startLine - 1, lines.length));
    var eIdx = Math.max(sIdx, Math.min(sec.endLine, lines.length));
    var editedLines = sec.ta.value.replace(/\r\n/g, "\n").split("\n");
    var merged = lines.slice(0, sIdx).concat(editedLines, lines.slice(eIdx));
    var nextRaw = merged.join("\n");
    if (editor.value.endsWith("\n") && !nextRaw.endsWith("\n")) nextRaw += "\n";

    sec.saving = true;
    if (sec.saveBtn) { sec.saveBtn.disabled = true; sec.saveBtn.textContent = "Saving..."; }
    if (sec.errEl) { sec.errEl.hidden = true; sec.errEl.textContent = ""; }
    saveNoteBufferAsync(nextRaw).then(function (res) {
      if (!state.inlineSec || state.inlineSec !== sec) return;
      sec.saving = false;
      if (res.ok) {
        closeInlineSectionEditor(false);
        return;
      }
      if (sec.saveBtn) { sec.saveBtn.disabled = false; sec.saveBtn.textContent = "Save section"; }
      if (sec.errEl) {
        sec.errEl.textContent = res.error || "Save failed";
        sec.errEl.hidden = false;
      }
    }).catch(function () {
      if (!state.inlineSec || state.inlineSec !== sec) return;
      sec.saving = false;
      if (sec.saveBtn) { sec.saveBtn.disabled = false; sec.saveBtn.textContent = "Save section"; }
      if (sec.errEl) { sec.errEl.textContent = "Network error saving section."; sec.errEl.hidden = false; }
    });
  }

  function openInlineSectionEditor(startLine, endLine, anchorHeading, sectionEls) {
    if (isReadOnly || !editor || state.mathPending) return;
    if (window.Autocrank.dirty) {
      if (!window.confirm("You have unsaved changes in Split/Raw mode. Switch to Split to save them first?")) return;
      setViewMode("split", true);
      return;
    }
    if (state.inlineSec && !closeInlineSectionEditor(true)) return;
    var pv = document.getElementById("note-preview-body");
    if (!pv) return;
    var lines = editor.value.replace(/\r\n/g, "\n").split("\n");
    var sLine = Math.max(1, Math.min(startLine, lines.length));
    var eLine = Math.max(sLine, Math.min(endLine, lines.length));
    var origText = lines.slice(sLine - 1, eLine).join("\n");

    var errEl = dom.el("div", { class: "small t-err", hidden: true });
    var ta = dom.el("textarea", {
      class: "lab-inline-sec-ta mono",
      spellcheck: "false",
      "aria-label": "Edit section markdown",
    });
    ta.value = origText;
    var saveBtn = dom.el("button", {
      type: "button",
      class: "btn ctrl-sm primary",
      text: "Save section",
      on: { click: saveInlineSectionEditor }
    });
    var cancelBtn = dom.el("button", {
      type: "button",
      class: "btn ctrl-sm ghost",
      text: "Cancel",
      on: { click: function () { closeInlineSectionEditor(true); } }
    });
    var foot = dom.el("div", { class: "lab-inline-sec-foot" }, [
      dom.el("span", { class: "xs subtle", text: "Cmd/Ctrl+S saves · Esc cancels · [[ links · \\ macros · / blocks" }),
      dom.el("div", { class: "lab-inline-sec-acts" }, [cancelBtn, saveBtn])
    ]);
    var wrap = dom.el("div", { class: "lab-inline-sec-editor" }, [ta, errEl, foot]);

    var hiddenEls = [];
    if (sectionEls && sectionEls.length) {
      sectionEls[0].parentNode.insertBefore(wrap, sectionEls[0]);
      sectionEls.forEach(function (el) { el.hidden = true; hiddenEls.push(el); });
    } else if (anchorHeading && anchorHeading.parentNode) {
      anchorHeading.parentNode.insertBefore(wrap, anchorHeading);
      anchorHeading.hidden = true;
      hiddenEls.push(anchorHeading);
    } else {
      pv.prepend(wrap);
    }

    ensureAcIndex();
    var secAc = typeof window.Autocrank.attachAc === "function"
      ? window.Autocrank.attachAc(ta, { match: matchLabAc })
      : null;
    var secHl = typeof window.Autocrank.attachMdHighlight === "function"
      ? window.Autocrank.attachMdHighlight(ta)
      : null;

    state.inlineSec = {
      startLine: sLine,
      endLine: eLine,
      origText: origText,
      wrapEl: wrap,
      ta: ta,
      ac: secAc,
      hl: secHl,
      saveBtn: saveBtn,
      errEl: errEl,
      hiddenEls: hiddenEls,
      saving: false,
    };

    ta.addEventListener("input", function () {
      autoResizeTextarea(ta);
      if (secHl) secHl.syncMetrics();
    });
    ta.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        if (secAc && secAc.isOpen && secAc.isOpen()) return;
        ev.preventDefault();
        closeInlineSectionEditor(true);
      }
    });
    autoResizeTextarea(ta);
    ta.focus();
    if (wrap.scrollIntoView) wrap.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }

  function collectSectionNodesForHeading(headingEl) {
    var nodes = [headingEl];
    var level = headingEl.tagName === "H2" ? 2 : 3;
    var cur = headingEl.nextElementSibling;
    while (cur) {
      if (cur.hasAttribute("data-sec-line-start")) {
        var nextLvl = cur.tagName === "H2" ? 2 : 3;
        if (nextLvl <= level) break;
      }
      nodes.push(cur);
      cur = cur.nextElementSibling;
    }
    return nodes;
  }

  // Capture-phase Cmd/Ctrl+S intercept for inline section editor (runs before core.js form submit!)
  document.addEventListener("keydown", function (ev) {
    if (!state.inlineSec) return;
    if ((ev.metaKey || ev.ctrlKey) && !ev.altKey && (ev.key || "").toLowerCase() === "s") {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      saveInlineSectionEditor();
    }
  }, true);

  // Double-click paragraph in Read mode opens its enclosing section editor
  var previewBodyEl = document.getElementById("note-preview-body");
  if (previewBodyEl && !isReadOnly) {
    previewBodyEl.addEventListener("dblclick", function (ev) {
      var ws = document.getElementById("split-ws");
      if (!ws || ws.getAttribute("data-view-mode") !== "preview") return;
      if (state.inlineSec || state.mathPending) return;
      if (ev.target && ev.target.closest && ev.target.closest("a, button, input, textarea, .lab-inline-fig, .lab-script-bar")) return;
      var block = ev.target && ev.target.closest ? ev.target.closest("p, ul, ol, blockquote, pre") : null;
      if (!block || !previewBodyEl.contains(block)) return;
      // Walk backward among direct children of previewBodyEl to find the nearest section heading
      var topChild = block;
      while (topChild && topChild.parentElement !== previewBodyEl) topChild = topChild.parentElement;
      if (!topChild) return;
      var scan = topChild.previousElementSibling;
      while (scan && !scan.hasAttribute("data-sec-line-start")) scan = scan.previousElementSibling;
      if (scan) {
        var sL = parseInt(scan.getAttribute("data-sec-line-start") || "1", 10);
        var eL = parseInt(scan.getAttribute("data-sec-line-end") || String(sL), 10);
        openInlineSectionEditor(sL, eL, scan, collectSectionNodesForHeading(scan));
      } else {
        // Preamble before first heading (1-based inclusive line numbers)
        var firstH = previewBodyEl.querySelector("[data-sec-line-start]");
        var rawLines = editor ? editor.value.replace(/\r\n/g, "\n").split("\n") : [];
        var preEndLine = firstH ? Math.max(1, parseInt(firstH.getAttribute("data-sec-line-start") || "1", 10) - 1) : rawLines.length;
        var preNodes = [];
        var c = previewBodyEl.firstElementChild;
        while (c && c !== firstH) { preNodes.push(c); c = c.nextElementSibling; }
        // Skip leading +++ frontmatter lines so user only edits body prose
        var bodyStartIdx = 0;
        if (rawLines[0] && rawLines[0].trim() === "+++") {
          for (var k = 1; k < rawLines.length; k++) {
            if (rawLines[k].trim() === "+++") { bodyStartIdx = k + 1; break; }
          }
          while (bodyStartIdx < preEndLine && rawLines[bodyStartIdx].trim() === "") bodyStartIdx++;
        }
        var preStartLine = bodyStartIdx + 1;
        if (preEndLine >= preStartLine) {
          openInlineSectionEditor(preStartLine, preEndLine, null, preNodes);
        }
      }
    });
  }

  // ---------- Preview section, inline edit, SVG mode & [?] actions ----------
  function attachPreviewAffordances() {
    var pv = document.getElementById("note-preview-body");
    if (!pv) return;
    // Apply persisted SVG display modes
    pv.querySelectorAll(".lab-inline-fig[data-fig-rel]").forEach(function (fig) {
      if (!fig.querySelector(".lab-svg-mode-seg")) return;
      var rel = fig.getAttribute("data-fig-rel") || "";
      var saved = "auto";
      try { saved = localStorage.getItem("autocrank_svg_mode_" + thread + "/" + rel) || "auto"; } catch (_) {}
      applySvgModeToFigure(fig, saved);
    });
    if (!isReadOnly) {
      pv.querySelectorAll("h2, h3").forEach(function (h) {
        var hasSpan = h.hasAttribute("data-sec-line-start") && h.hasAttribute("data-sec-line-end");
        if (hasSpan && !h.querySelector(".lab-sec-edit-btn")) {
          var sL = parseInt(h.getAttribute("data-sec-line-start") || "0", 10);
          var eL = parseInt(h.getAttribute("data-sec-line-end") || String(sL + 1), 10);
          var editBtn = dom.el("button", {
            type: "button",
            class: "lab-sec-edit-btn",
            text: "Edit",
            title: "Edit this section in place",
            on: {
              click: function (ev) {
                ev.preventDefault();
                ev.stopPropagation();
                openInlineSectionEditor(sL, eL, h, collectSectionNodesForHeading(h));
              }
            }
          });
          h.appendChild(document.createTextNode(" "));
          h.appendChild(editBtn);
        }
        if (Array.isArray(meta.sections) && !h.querySelector(".lab-pv-act")) {
          var clone = h.cloneNode(true);
          clone.querySelectorAll("button").forEach(function (b) { b.remove(); });
          var hText = (clone.textContent || "").trim();
          var sec = meta.sections.find(function (s) { return s.heading === hText; });
          if (sec) {
            var btn = dom.el("button", {
              type: "button",
              class: "lab-mini-btn lab-pv-act",
              text: "+ Card",
              on: {
                click: function (ev) {
                  ev.preventDefault();
                  ev.stopPropagation();
                  openSingleModal(sec.heading, sec.snippet, sec.line_end);
                }
              }
            });
            h.appendChild(document.createTextNode(" "));
            h.appendChild(btn);
          }
        }
      });
    }
    if (!isStatic) {
      pv.querySelectorAll("li").forEach(function (li) {
        if (li.querySelector(".lab-q-copy")) return;
        var txt = (li.textContent || "").trim();
        if (txt.indexOf("[?]") === 0) {
          var btn = dom.el("button", {
            type: "button",
            class: "lab-mini-btn lab-q-copy",
            text: "Copy brief",
            on: {
              click: function (ev) {
                ev.preventDefault();
                runCopyBrief(btn, txt, "brief");
              }
            }
          });
          li.appendChild(document.createTextNode(" "));
          li.appendChild(btn);
        }
      });
    }
    rebuildLabOutline();
    refreshMathErrorBar();
  }
  attachPreviewAffordances();
  if (editor && editor.getAttribute("data-preview-url")) {
    editor.addEventListener("input", schedulePreviewRefresh);
  }
  document.addEventListener("click", function (ev) {
    var btn = ev.target && ev.target.closest ? ev.target.closest("[data-compile-pdf-url]") : null;
    if (!btn || btn.disabled) return;
    if (btn.getAttribute("data-compile-warn-dirty") === "1" && window.Autocrank.dirty) {
      if (!window.confirm("You have unsaved edits in this file. Compiling uses the last saved version on disk. Continue?")) {
        return;
      }
    }
    var url = btn.getAttribute("data-compile-pdf-url");
    var src = btn.getAttribute("data-compile-pdf-source") || "";
    var msgEl = document.getElementById("note-pdf-msg");
    btn.disabled = true;
    if (msgEl) msgEl.innerHTML = '<span class="muted">Compiling...</span>';
    if (window.Autocrank.busyStart) window.Autocrank.busyStart();
    dom.postForm(url, { source: src }, { headers: { "X-Autocrank-Csrf": dom.csrf() } })
      .then(function (res) {
        btn.disabled = false;
        if (window.Autocrank.busyEnd) window.Autocrank.busyEnd();
        if (!res.ok) {
          if (msgEl) {
            var errText = (res.data && res.data.error) || res.text || ("Compile failed (HTTP " + res.status + ").");
            msgEl.innerHTML = '<span class="small" style="color:var(--error)" role="alert">' + dom.esc(errText) + "</span>";
          }
          return;
        }
        if (msgEl) msgEl.innerHTML = res.text || "";
        var hxTrig = (res.headers && res.headers.get && res.headers.get("HX-Trigger")) || "";
        if (hxTrig) {
          try {
            var trig = JSON.parse(hxTrig);
            if (trig && trig["autocrank:pdf-compiled"]) {
              document.dispatchEvent(new CustomEvent("autocrank:pdf-compiled", { detail: trig["autocrank:pdf-compiled"] }));
            }
          } catch (_) {}
        }
      })
      .catch(function () {
        btn.disabled = false;
        if (window.Autocrank.busyEnd) window.Autocrank.busyEnd();
        if (msgEl) msgEl.innerHTML = '<span class="small" style="color:var(--error)" role="alert">Network error compiling PDF.</span>';
      });
  });
  document.addEventListener("autocrank:math-rendered", function (ev) {
    var t = ev.detail && ev.detail.target;
    var pv = document.getElementById("note-preview-body");
    if (!pv || t === pv || t === document.body || (t && t.contains && t.contains(pv))) {
      state.mathPending = false;
      rebuildLabOutline();
      refreshMathErrorBar();
    }
  });

  // ---------- Drag/drop, Cmd+V, & Drop-Zone Figure Upload ----------
  function uploadFigureFile(file, insertTargetTa) {
    if (!file || isReadOnly || isStatic) return;
    var rawName = file.name || "";
    var ext = (rawName.split(".").pop() || "").toLowerCase();
    if (!ext && file.type) {
      if (file.type === "image/png") ext = "png";
      else if (file.type === "image/svg+xml") ext = "svg";
      else if (file.type === "text/html") ext = "html";
    }
    if (ext !== "svg" && ext !== "png" && ext !== "html") {
      return;
    }
    var cleanName = rawName && rawName !== "image.png" ? rawName : ("paste-" + Date.now() + "." + ext);
    var url = "/t/" + encThread + "/notes/asset/upload?name=" + encodeURIComponent(cleanName);
    fetch(url, {
      method: "POST",
      headers: dom.csrfHeaders(),
      body: file,
    })
      .then(dom.parseJsonResponse)
      .then(function (res) {
        if (!res.ok || !res.body || !res.body.ok) {
          var errBar = document.getElementById("lab-err-bar");
          if (errBar) {
            errBar.textContent = (res.body && res.body.error) || ("Figure upload failed (HTTP " + res.status + ")");
            errBar.hidden = false;
          }
          return;
        }
        var b = res.body;
        // Pre-seed figMtimes so pollLabStatus does not treat our upload as external disk drift!
        state.figMtimes[b.rel] = String(b.mtime_ms || 0) + ":" + String(b.size || 0);
        state.acIndex = null;
        ackVersion();
        var stem = String(b.rel || "figure").replace(/\.[^.]+$/, "");
        var md = "\n![" + stem + "](figures/" + b.rel + ")\n";
        var targetTa = insertTargetTa || (state.inlineSec && state.inlineSec.ta) || null;
        if (targetTa && typeof window.Autocrank.insertTextareaText === "function") {
          window.Autocrank.insertTextareaText(targetTa, targetTa.selectionStart, targetTa.selectionEnd, md);
          if (targetTa === editor) {
            window.Autocrank.dirty = true;
            triggerPreviewRefresh();
          }
        } else if (editor) {
          var nextRaw = editor.value.replace(/\s+$/, "") + "\n" + md;
          saveNoteBufferAsync(nextRaw);
        }
      })
      .catch(function () {});
  }

  var dropZone = document.getElementById("lab-drop-zone");
  var fileInp = document.getElementById("lab-fig-file-inp");
  if (dropZone && fileInp && !isReadOnly) {
    dropZone.addEventListener("click", function () { fileInp.click(); });
    dropZone.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); fileInp.click(); }
    });
    fileInp.addEventListener("change", function () {
      if (fileInp.files && fileInp.files[0]) {
        uploadFigureFile(fileInp.files[0], null);
        fileInp.value = "";
      }
    });
  }
  [dropZone, editor, previewBodyEl].forEach(function (target) {
    if (!target || isReadOnly) return;
    target.addEventListener("dragover", function (ev) {
      if (ev.dataTransfer && ev.dataTransfer.types && Array.prototype.indexOf.call(ev.dataTransfer.types, "Files") !== -1) {
        ev.preventDefault();
        target.classList.add("is-drag-over");
      }
    });
    target.addEventListener("dragleave", function () {
      target.classList.remove("is-drag-over");
    });
    target.addEventListener("drop", function (ev) {
      target.classList.remove("is-drag-over");
      var files = ev.dataTransfer && ev.dataTransfer.files;
      if (!files || !files.length) return;
      var f = files[0];
      var ext = ((f.name || "").split(".").pop() || "").toLowerCase();
      if (ext === "svg" || ext === "png" || ext === "html") {
        ev.preventDefault();
        uploadFigureFile(f, target === editor ? editor : null);
      }
    });
  });
  document.addEventListener("paste", function (ev) {
    if (isReadOnly || isStatic) return;
    var active = document.activeElement;
    if (active !== editor && !(state.inlineSec && active === state.inlineSec.ta)) return;
    var items = ev.clipboardData && ev.clipboardData.files;
    if (!items || !items.length) return;
    var f = items[0];
    if (f && (f.type === "image/png" || f.type === "image/svg+xml")) {
      ev.preventDefault();
      uploadFigureFile(f, active);
    }
  });

  // ---------- Elevated Hover Peeks ([data-peek-url]) ----------
  var peekPop = null;
  var peekCache = Object.create(null);
  var peekOpenTimer = null;
  var peekCloseTimer = null;
  var peekAnchor = null;

  function hidePeek() {
    clearTimeout(peekOpenTimer);
    clearTimeout(peekCloseTimer);
    peekAnchor = null;
    if (peekPop) { peekPop.hidden = true; peekPop.innerHTML = ""; }
  }

  function scheduleHidePeek() {
    clearTimeout(peekOpenTimer);
    clearTimeout(peekCloseTimer);
    peekCloseTimer = setTimeout(hidePeek, 160);
  }

  function positionPeek(anchor) {
    if (!peekPop || !anchor) return;
    var r = anchor.getBoundingClientRect();
    var vw = window.innerWidth || 1280;
    var vh = window.innerHeight || 800;
    var w = Math.min(440, vw - 24);
    peekPop.style.width = w + "px";
    var left = Math.max(12, Math.min(r.left, vw - w - 12));
    peekPop.style.left = Math.round(left) + "px";
    peekPop.style.top = "0px";
    var h = Math.min(340, Math.max(100, peekPop.offsetHeight || 180));
    if (vh - r.bottom - 12 >= h || vh - r.bottom >= r.top) {
      peekPop.style.top = Math.round(Math.min(vh - h - 10, r.bottom + 6)) + "px";
    } else {
      peekPop.style.top = Math.round(Math.max(10, r.top - h - 6)) + "px";
    }
  }

  function showPeekFor(anchor) {
    if (isStatic || !anchor || document.querySelector("dialog[open]")) return;
    var url = anchor.getAttribute("data-peek-url");
    if (!url) return;
    peekAnchor = anchor;
    if (!peekPop) {
      peekPop = document.createElement("div");
      peekPop.id = "lab-peek-pop";
      peekPop.className = "lab-peek-pop";
      peekPop.setAttribute("role", "tooltip");
      peekPop.hidden = true;
      peekPop.addEventListener("mouseenter", function () { clearTimeout(peekCloseTimer); });
      peekPop.addEventListener("mouseleave", scheduleHidePeek);
      document.body.appendChild(peekPop);
    }
    function mountPeek(html) {
      if (peekAnchor !== anchor || document.querySelector("dialog[open]")) return;
      var tmp = document.createElement("div");
      tmp.innerHTML = html;
      var hd = tmp.querySelector(".cb-dr-head");
      if (hd) hd.remove();
      peekPop.innerHTML = tmp.innerHTML;
      peekPop.hidden = false;
      if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(peekPop);
      positionPeek(anchor);
    }
    if (Object.prototype.hasOwnProperty.call(peekCache, url)) {
      mountPeek(peekCache[url]);
      return;
    }
    fetch(url, { cache: "no-store" })
      .then(function (r) { return r.ok ? r.text() : null; })
      .then(function (html) {
        if (!html) return;
        peekCache[url] = html;
        mountPeek(html);
      })
      .catch(function () {});
  }

  if (!isStatic) {
    document.addEventListener("mouseover", function (ev) {
      var trg = ev.target && ev.target.closest ? ev.target.closest("[data-peek-url]") : null;
      if (!trg) return;
      clearTimeout(peekCloseTimer);
      if (peekAnchor === trg && peekPop && !peekPop.hidden) return;
      clearTimeout(peekOpenTimer);
      peekOpenTimer = setTimeout(function () { showPeekFor(trg); }, 200);
    });
    document.addEventListener("mouseout", function (ev) {
      var trg = ev.target && ev.target.closest ? ev.target.closest("[data-peek-url]") : null;
      if (!trg || trg !== peekAnchor) return;
      if (ev.relatedTarget && (trg.contains(ev.relatedTarget) || (peekPop && peekPop.contains(ev.relatedTarget)))) return;
      scheduleHidePeek();
    });
    document.addEventListener("focusin", function (ev) {
      var trg = ev.target && ev.target.closest ? ev.target.closest("[data-peek-url]") : null;
      if (!trg) return;
      clearTimeout(peekCloseTimer);
      clearTimeout(peekOpenTimer);
      peekOpenTimer = setTimeout(function () { showPeekFor(trg); }, 200);
    });
    document.addEventListener("focusout", function (ev) {
      var trg = ev.target && ev.target.closest ? ev.target.closest("[data-peek-url]") : null;
      if (trg && trg === peekAnchor) scheduleHidePeek();
    });
    window.addEventListener("scroll", hidePeek, true);
    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape" && peekPop && !peekPop.hidden) hidePeek();
    });
    document.addEventListener("click", function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest("[data-card-modal], [data-excerpt-modal]")) hidePeek();
    }, true);
  }

  // ---------- Single-card + Card modal ----------
  var singleDlg = document.getElementById("lab-single-modal");
  var singleForm = document.getElementById("lab-single-form");
  var singleKind = document.getElementById("lab-single-kind");
  var singleTitle = document.getElementById("lab-single-title-inp");
  var singleSlug = document.getElementById("lab-single-slug");
  var singleStmt = document.getElementById("lab-single-stmt");
  var singleNotes = document.getElementById("lab-single-notes");
  var singleScript = document.getElementById("lab-single-script");
  var singleLineEnd = document.getElementById("lab-single-line-end");
  var singleSrcHint = document.getElementById("lab-single-src-hint");
  var singleRouteNote = document.getElementById("lab-single-route-note");
  var singleErr = document.getElementById("lab-single-err");
  var slugEditedManually = false;

  function updateSingleRoutingHint() {
    if (!singleStmt || !singleRouteNote) return;
    var v = singleStmt.value || "";
    var hasDead = /\bDEAD:/.test(v);
    var hasNotes = /\bnotes\//.test(v);
    if (hasDead || hasNotes) {
      singleRouteNote.textContent = "Lines referencing DEAD: or notes/ will route into unhashed ## Notes automatically (never into deps).";
      singleRouteNote.hidden = false;
    } else {
      singleRouteNote.hidden = true;
    }
  }

  function openSingleModal(prefillTitle, prefillStmt, lineEnd) {
    if (!singleDlg || isReadOnly) return;
    slugEditedManually = false;
    if (singleErr) singleErr.hidden = true;
    var stmt = prefillStmt || state.selectedText || "";
    var title = prefillTitle || "";
    if (!title && stmt) {
      var firstLine = stmt.split(/\r?\n/)[0].replace(/^#+\s*/, "").trim();
      if (firstLine.length <= 80) title = firstLine;
    }
    if (singleTitle) singleTitle.value = title;
    if (singleSlug) singleSlug.value = slugify(title);
    if (singleStmt) singleStmt.value = stmt;
    if (singleNotes) singleNotes.value = "";
    if (singleLineEnd) singleLineEnd.value = lineEnd ? String(lineEnd) : (state.selectedLineEnd ? String(state.selectedLineEnd) : "");
    if (singleSrcHint && singleKind) singleSrcHint.hidden = singleKind.value !== "claim";
    updateSingleRoutingHint();
    singleDlg.showModal();
    if (singleTitle) singleTitle.focus();
  }

  document.querySelectorAll("[data-lab-open-single]").forEach(function (btn) {
    btn.addEventListener("click", function () { openSingleModal("", "", null); });
  });
  if (singleKind && singleSrcHint) {
    singleKind.addEventListener("change", function () {
      singleSrcHint.hidden = singleKind.value !== "claim";
    });
  }
  if (singleTitle && singleSlug) {
    singleTitle.addEventListener("input", function () {
      if (!slugEditedManually) singleSlug.value = slugify(singleTitle.value);
    });
    singleSlug.addEventListener("input", function () { slugEditedManually = true; });
  }
  if (singleStmt) singleStmt.addEventListener("input", updateSingleRoutingHint);

  function showReceiptBar(receipt) {
    var bar = document.getElementById("lab-receipt-bar");
    if (!bar || !receipt) return;
    bar.innerHTML = "";
    var created = receipt.created_cards || [];
    var checks = receipt.attached_checks || [];
    var primarySlug = created[0] || (checks[0] ? checks[0].card : "");
    var summary = created.length
      ? ("Created " + created.map(function (c) { return "[[" + c + "]]"; }).join(", "))
      : "Updated Board cards";
    bar.appendChild(dom.el("span", { class: "lab-receipt-msg", text: summary }));
    var actions = dom.el("div", { class: "lab-banner-actions" });
    if (checks.length > 0) {
      var chk = checks[0];
      actions.appendChild(dom.el("span", { class: "small muted", text: "Independent snapshot · Needs adversarial falsification check" }));
      var runBtn = dom.el("button", {
        type: "button",
        class: "lab-mini-btn primary",
        text: "Run bound check",
        on: {
          click: function () {
            runBtn.disabled = true;
            dom.postForm("/t/" + encThread + "/c/" + encodeURIComponent(chk.card) + "/run-check", {
              csrf: dom.csrf(),
              check_id: chk.check_id,
            }, { headers: { "X-Autocrank-Async": "1", "Accept": "application/json" } }).then(function (r) {
              runBtn.disabled = false;
              runBtn.textContent = r.ok ? "Check started" : "Check failed";
              ackVersion();
            }).catch(function () { runBtn.disabled = false; });
          }
        }
      });
      actions.appendChild(runBtn);
    }
    if (primarySlug) {
      actions.appendChild(dom.el("a", {
        class: "lab-mini-link",
        href: "/t/" + encThread + "/c/" + encodeURIComponent(primarySlug),
        "data-card-modal": thread + "/" + primarySlug,
        text: "Peek card",
      }));
      var refBtn = dom.el("button", {
        type: "button",
        class: "lab-mini-btn",
        text: "Copy blind referee prompt",
        on: {
          click: function () {
            var cmd = "autocrank prompt referee " + thread + " " + primarySlug;
            if (typeof window.Autocrank.copyText === "function") {
              window.Autocrank.copyText(refBtn, cmd, "Copied cmd", 1500);
            }
          }
        }
      });
      actions.appendChild(refBtn);
      actions.appendChild(dom.el("a", {
        class: "lab-mini-link",
        href: "/t/" + encThread + "/graph?select=" + encodeURIComponent(primarySlug),
        text: "Show on Board",
      }));
    } else {
      actions.appendChild(dom.el("a", {
        class: "lab-mini-link",
        href: "/t/" + encThread + "/graph",
        text: "Board (G)",
      }));
    }
    actions.appendChild(dom.el("button", {
      type: "button",
      class: "lab-mini-btn",
      text: "Dismiss",
      on: { click: function () { bar.hidden = true; } }
    }));
    bar.appendChild(actions);
    bar.hidden = false;
  }

  function syncUpdatedTrailFromReceipt(receipt) {
    if (!receipt || typeof receipt.updated_trail_raw !== "string") return;
    if (editor) {
      editor.value = receipt.updated_trail_raw;
      if (editor.__acHlSync) editor.__acHlSync();
      window.Autocrank.dirty = false;
      triggerPreviewRefresh();
    }
    if (receipt.updated_trail_sha256) {
      state.noteSha = receipt.updated_trail_sha256;
      if (shaInput) shaInput.value = receipt.updated_trail_sha256;
    }
  }

  if (singleForm && !isReadOnly) {
    singleForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (singleErr) singleErr.hidden = true;
      var submitBtn = document.getElementById("lab-single-submit");
      if (submitBtn) submitBtn.disabled = true;
      var payload = {
        trail_file: activeFile,
        slug: (singleSlug && singleSlug.value.trim()) || slugify(singleTitle ? singleTitle.value : ""),
        title: singleTitle ? singleTitle.value.trim() : "",
        kind: singleKind ? singleKind.value : "claim",
        statement: singleStmt ? singleStmt.value : "",
        notes: singleNotes ? singleNotes.value : "",
        attach_script: (singleScript && singleScript.value) ? singleScript.value : null,
        line_end: (singleLineEnd && singleLineEnd.value) ? parseInt(singleLineEnd.value, 10) : null,
      };
      if (editor && window.Autocrank.dirty) {
        payload.expected_trail_sha256 = state.noteSha;
        payload.raw_trail_buffer = editor.value;
      }
      dom.postJson("/t/" + encThread + "/notes/crystallize/single", payload)
        .then(function (res) {
          if (submitBtn) submitBtn.disabled = false;
          if (!res.ok) {
            if (singleErr) {
              singleErr.textContent = (res.body && res.body.error) || ("HTTP " + res.status);
              singleErr.hidden = false;
            }
            return;
          }
          if (singleDlg && singleDlg.open) singleDlg.close();
          syncUpdatedTrailFromReceipt(res.body && res.body.receipt);
          showReceiptBar(res.body && res.body.receipt);
          ackVersion();
        })
        .catch(function () {
          if (submitBtn) submitBtn.disabled = false;
          if (singleErr) { singleErr.textContent = "Network error creating card."; singleErr.hidden = false; }
        });
    });
  }

  // ---------- Spawn trail modal ----------
  var spawnDlg = document.getElementById("lab-spawn-modal");
  var spawnForm = document.getElementById("lab-spawn-form");
  var spawnTitle = document.getElementById("lab-spawn-title-inp");
  var spawnSlug = document.getElementById("lab-spawn-slug-inp");
  var spawnText = document.getElementById("lab-spawn-text");
  var spawnErr = document.getElementById("lab-spawn-err");

  document.querySelectorAll("[data-lab-open-spawn]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      if (!spawnDlg || isReadOnly) return;
      if (spawnErr) spawnErr.hidden = true;
      if (spawnTitle) spawnTitle.value = "";
      if (spawnSlug) spawnSlug.value = "";
      if (spawnText) spawnText.value = state.selectedText || "";
      spawnDlg.showModal();
      if (spawnTitle) spawnTitle.focus();
    });
  });

  if (spawnForm && !isReadOnly) {
    spawnForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      if (spawnErr) spawnErr.hidden = true;
      var btn = document.getElementById("lab-spawn-submit");
      if (btn) btn.disabled = true;
      var spawnPayload = {
        source_note: activeFile,
        title: spawnTitle ? spawnTitle.value.trim() : "",
        slug_hint: (spawnSlug && spawnSlug.value.trim()) || null,
        selected_text: spawnText ? spawnText.value : "",
        expected_sha256: state.noteSha,
      };
      if (editor && window.Autocrank.dirty) {
        spawnPayload.raw_trail_buffer = editor.value;
      }
      dom.postJson("/t/" + encThread + "/notes/spawn-trail", spawnPayload).then(function (res) {
        if (btn) btn.disabled = false;
        if (!res.ok) {
          if (spawnErr) {
            spawnErr.textContent = (res.body && res.body.error) || ("HTTP " + res.status);
            spawnErr.hidden = false;
          }
          return;
        }
        window.Autocrank.dirty = false;
        if (res.body && res.body.url) window.location = res.body.url;
      }).catch(function () {
        if (btn) btn.disabled = false;
        if (spawnErr) { spawnErr.textContent = "Network error spawning trail."; spawnErr.hidden = false; }
      });
    });
  }

  // ---------- Wide batch CrystallizePlan modal ----------
  var batchDlg = document.getElementById("lab-batch-modal");
  var batchForm = document.getElementById("lab-batch-form");
  var batchRowsEl = document.getElementById("lab-batch-rows");
  var batchErr = document.getElementById("lab-batch-err");
  var batchBlockers = document.getElementById("lab-batch-blockers");
  var batchTriageBar = document.getElementById("lab-batch-triage-bar");
  var batchSuspectWrap = document.getElementById("lab-batch-suspect-wrap");
  var batchAllowSuspect = document.getElementById("lab-batch-allow-suspect");

  function renderBatchModalPlan(plan, preview) {
    if (!batchRowsEl || !plan) return;
    batchRowsEl.innerHTML = "";
    if (batchErr) batchErr.hidden = true;
    if (batchBlockers) batchBlockers.hidden = true;
    if (batchSuspectWrap) batchSuspectWrap.hidden = true;
    if (batchAllowSuspect) batchAllowSuspect.checked = false;

    var hasClaim = (plan.rows || []).some(function (r) {
      return r.action === "create_new" && (!r.kind || r.kind === "claim");
    });
    if (batchTriageBar) {
      if (plan.triage_ref) {
        batchTriageBar.textContent = "Triage report attached: " + plan.triage_ref;
        batchTriageBar.hidden = false;
      } else if (hasClaim) {
        batchTriageBar.textContent = "No triage report path attached on this staged plan — review new CLAIM statements carefully before committing.";
        batchTriageBar.hidden = false;
      } else {
        batchTriageBar.hidden = true;
      }
    }

    var prevRows = (preview && Array.isArray(preview.rows)) ? preview.rows : [];
    var allBlockers = [];
    if (preview) {
      allBlockers = allBlockers
        .concat(preview.stale_preconditions || [])
        .concat(preview.blockers || []);
      prevRows.forEach(function (pr) {
        allBlockers = allBlockers.concat(pr.blockers || []);
      });
    }
    if (batchBlockers && allBlockers.length > 0) {
      batchBlockers.textContent = allBlockers.join(" | ");
      batchBlockers.hidden = false;
      if (batchSuspectWrap && allBlockers.some(function (m) { return /suspect/i.test(m); })) {
        batchSuspectWrap.hidden = false;
      }
    }

    (plan.rows || []).forEach(function (row, idx) {
      var pr = prevRows[idx] || null;
      var wrap = dom.el("div", { class: "lab-batch-row", "data-row-idx": String(idx) });
      var head = dom.el("div", { class: "lab-batch-row-head" });
      var chk = dom.el("input", { type: "checkbox", class: "lab-batch-keep", "data-row-idx": String(idx) });
      chk.checked = true;
      var actionLbl = dom.el("span", { class: "mono small muted", text: row.action });
      head.appendChild(chk);
      head.appendChild(actionLbl);
      if (row.action === "create_new") {
        var kindSel = dom.el("select", { class: "lab-batch-kind", "data-row-idx": String(idx) }, [
          dom.el("option", { value: "claim", text: "claim" }),
          dom.el("option", { value: "definition", text: "definition" }),
          dom.el("option", { value: "example", text: "example" }),
          dom.el("option", { value: "dead_end", text: "dead_end" }),
        ]);
        kindSel.value = row.kind || "claim";
        var titleInp = dom.el("input", { type: "text", class: "lab-batch-title", value: row.title || "", "data-row-idx": String(idx) });
        var slugInp = dom.el("input", { type: "text", class: "lab-batch-slug mono", value: row.slug || "", "data-row-idx": String(idx) });
        head.appendChild(kindSel);
        head.appendChild(titleInp);
        head.appendChild(slugInp);
        wrap.appendChild(head);
        wrap.appendChild(dom.el("pre", { class: "lab-batch-preview", text: (pr && pr.diff_preview) || row.statement || "" }));
      } else if (row.action === "attach_check") {
        head.appendChild(dom.el("span", { class: "mono small", text: row.source_script + " -> checks/" + row.dest_name + " (" + (row.kind || "sanity") + ") on " + row.target_slug }));
        wrap.appendChild(head);
        if (pr && pr.diff_preview) wrap.appendChild(dom.el("pre", { class: "lab-batch-preview", text: pr.diff_preview }));
      } else if (row.action === "update_proof") {
        head.appendChild(dom.el("span", { class: "mono small", text: "Update proof on " + row.slug }));
        wrap.appendChild(head);
        wrap.appendChild(dom.el("pre", { class: "lab-batch-preview", text: (pr && pr.diff_preview) || (row.proof || "").slice(0, 600) }));
      } else if (row.action === "link_existing") {
        head.appendChild(dom.el("span", { class: "mono small", text: row.slug + " +" + row.field + " -> " + row.target }));
        wrap.appendChild(head);
        if (pr && pr.diff_preview) wrap.appendChild(dom.el("pre", { class: "lab-batch-preview", text: pr.diff_preview }));
      }
      if (pr && Array.isArray(pr.stale_downstream) && pr.stale_downstream.length > 0) {
        wrap.appendChild(dom.el("div", {
          class: "small",
          style: { color: "var(--warning)" },
          text: "Will stale (" + pr.stale_downstream.length + "): " + pr.stale_downstream.join(", "),
        }));
      }
      if (pr && Array.isArray(pr.warnings) && pr.warnings.length > 0) {
        wrap.appendChild(dom.el("div", {
          class: "small muted",
          text: pr.warnings.join(" · "),
        }));
      }
      if (pr && Array.isArray(pr.blockers) && pr.blockers.length > 0) {
        wrap.appendChild(dom.el("div", {
          class: "small",
          style: { color: "var(--error)" },
          text: "Blocked: " + pr.blockers.join(" | "),
        }));
      }
      batchRowsEl.appendChild(wrap);
    });
  }

  function buildEditedBatchPlan() {
    if (!state.stagedPlan) return null;
    var cloned = JSON.parse(JSON.stringify(state.stagedPlan));
    var kept = [];
    var keptCards = {};
    var keptScripts = {};
    var keptAbsent = {};
    (cloned.rows || []).forEach(function (row, idx) {
      var rowEl = batchRowsEl ? batchRowsEl.querySelector('.lab-batch-row[data-row-idx="' + idx + '"]') : null;
      if (!rowEl) return;
      var chk = rowEl.querySelector(".lab-batch-keep");
      if (chk && !chk.checked) return;
      if (row.action === "create_new") {
        var k = rowEl.querySelector(".lab-batch-kind");
        var t = rowEl.querySelector(".lab-batch-title");
        var s = rowEl.querySelector(".lab-batch-slug");
        if (k) row.kind = k.value;
        if (t) row.title = t.value.trim();
        if (s) row.slug = s.value.trim();
        if (row.slug) keptAbsent["cards/" + row.slug + ".md"] = true;
      } else if (row.action === "update_proof" || row.action === "link_existing") {
        if (row.slug) keptCards[row.slug] = true;
      } else if (row.action === "attach_check") {
        if (row.target_slug) keptCards[row.target_slug] = true;
        if (row.source_script) keptScripts[row.source_script] = true;
        if (row.dest_name) keptAbsent["checks/" + row.dest_name] = true;
      }
      kept.push(row);
    });
    cloned.rows = kept;
    if (cloned.preconditions) {
      var ec = cloned.preconditions.existing_cards || {};
      var nextEc = {};
      Object.keys(ec).forEach(function (k) { if (keptCards[k]) nextEc[k] = ec[k]; });
      cloned.preconditions.existing_cards = nextEc;

      var ss = cloned.preconditions.source_scripts || {};
      var nextSs = {};
      Object.keys(ss).forEach(function (k) { if (keptScripts[k]) nextSs[k] = ss[k]; });
      cloned.preconditions.source_scripts = nextSs;

      var ap = cloned.preconditions.absent_paths || [];
      cloned.preconditions.absent_paths = ap.filter(function (p) { return !!keptAbsent[p]; });
    }
    return cloned;
  }

  var reviewPlanBtn = document.getElementById("lab-review-plan-btn");
  if (reviewPlanBtn && batchDlg && !isReadOnly) {
    reviewPlanBtn.addEventListener("click", function () {
      if (!state.stagedPlan) return;
      renderBatchModalPlan(state.stagedPlan, state.stagedPreview);
      batchDlg.showModal();
    });
  }

  function dismissStagedPlan() {
    dom.postJson("/t/" + encThread + "/notes/crystallize/dismiss", { trail_file: activeFile })
      .then(function (res) {
        if (!res.ok) return;
        state.stagedPlan = null;
        var b = document.getElementById("lab-staged-banner");
        if (b) b.hidden = true;
        syncSoundnessStripVisibility();
        if (batchDlg && batchDlg.open) batchDlg.close();
      });
  }
  var dismissBtn = document.getElementById("lab-dismiss-plan-btn");
  if (dismissBtn && !isReadOnly) dismissBtn.addEventListener("click", dismissStagedPlan);
  var batchDismissBtn = document.getElementById("lab-batch-dismiss-btn");
  if (batchDismissBtn && !isReadOnly) batchDismissBtn.addEventListener("click", dismissStagedPlan);

  if (batchForm && !isReadOnly) {
    batchForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var edited = buildEditedBatchPlan();
      if (!edited || !edited.rows.length) {
        if (batchErr) { batchErr.textContent = "Select at least one row to commit."; batchErr.hidden = false; }
        return;
      }
      var btn = document.getElementById("lab-batch-apply-btn");
      if (btn) btn.disabled = true;
      if (batchErr) batchErr.hidden = true;
      var payload = {
        plan: edited,
        allow_suspect_override: !!(batchAllowSuspect && batchAllowSuspect.checked),
      };
      if (editor && window.Autocrank.dirty) {
        payload.expected_trail_sha256 = state.noteSha;
        payload.raw_trail_buffer = editor.value;
      }
      dom.postJson("/t/" + encThread + "/notes/crystallize/apply", payload)
        .then(function (res) {
          if (btn) btn.disabled = false;
          if (!res.ok) {
            var prev = res.body && res.body.preview;
            if (prev && batchBlockers) {
              var msgs = []
                .concat(prev.stale_preconditions || [])
                .concat(prev.blockers || [])
                .concat((prev.rows || []).reduce(function (a, r) { return a.concat(r.blockers || []); }, []));
              batchBlockers.textContent = msgs.join(" | ") || (res.body && res.body.error) || "Plan blocked";
              batchBlockers.hidden = false;
              if (batchSuspectWrap && msgs.some(function (m) { return /suspect/i.test(m); })) {
                batchSuspectWrap.hidden = false;
              }
            } else if (batchErr) {
              batchErr.textContent = (res.body && res.body.error) || ("HTTP " + res.status);
              batchErr.hidden = false;
            }
            return;
          }
          state.stagedPlan = null;
          var b = document.getElementById("lab-staged-banner");
          if (b) b.hidden = true;
          syncSoundnessStripVisibility();
          if (batchDlg && batchDlg.open) batchDlg.close();
          syncUpdatedTrailFromReceipt(res.body && res.body.receipt);
          showReceiptBar(res.body && res.body.receipt);
          ackVersion();
        })
        .catch(function () {
          if (btn) btn.disabled = false;
          if (batchErr) { batchErr.textContent = "Network error committing plan."; batchErr.hidden = false; }
        });
    });
  }

  // ---------- Conflict bar ----------
  var conflictKeep = document.getElementById("lab-conflict-keep");
  var conflictTake = document.getElementById("lab-conflict-take");
  var conflictDiff = document.getElementById("lab-conflict-diff");
  var conflictBar = document.getElementById("lab-conflict-bar");
  if (conflictKeep && conflictBar) {
    conflictKeep.addEventListener("click", function () { conflictBar.hidden = true; });
  }
  if (conflictTake) {
    conflictTake.addEventListener("click", function () {
      window.Autocrank.dirty = false;
      location.reload();
    });
  }
  if (conflictDiff) {
    conflictDiff.addEventListener("click", function () {
      var txt = editor ? editor.value : "";
      if (typeof window.Autocrank.copyText === "function") {
        window.Autocrank.copyText(conflictDiff, txt, "Copied local buffer", 1500);
      }
    });
  }

  var syncStrip = document.getElementById("lab-sync-strip");
  var syncMsg = document.getElementById("lab-sync-msg");
  var syncReloadBtn = document.getElementById("lab-sync-reload-btn");
  var syncDismissBtn = document.getElementById("lab-sync-dismiss-btn");
  if (syncReloadBtn) {
    syncReloadBtn.addEventListener("click", function () {
      window.Autocrank.dirty = false;
      if (typeof window.reloadPreservingScroll === "function") window.reloadPreservingScroll();
      else location.reload();
    });
  }
  if (syncDismissBtn && syncStrip) {
    syncDismissBtn.addEventListener("click", function () { syncStrip.hidden = true; });
  }

  function showLabSyncStrip(msg) {
    if (!syncStrip) return;
    if (syncMsg && msg) syncMsg.textContent = msg;
    syncStrip.hidden = false;
  }

  function syncSoundnessStripVisibility() {
    var strip = document.getElementById("lab-soundness-strip");
    if (!strip) return;
    var staged = document.getElementById("lab-staged-banner");
    var suspect = document.getElementById("lab-suspect-slot");
    var hasStaged = !!(staged && !staged.hidden);
    var hasSuspect = !!(suspect && suspect.children && suspect.children.length > 0 && !suspect.hidden);
    strip.hidden = !(hasStaged || hasSuspect);
  }

  // ---------- Lightweight ETag lab-status poll & softRefreshLab ----------
  function pollLabStatus() {
    if (isStatic || document.visibilityState === "hidden") return;
    var hdrs = {};
    if (state.statusEtag) hdrs["If-None-Match"] = state.statusEtag;
    var url = "/t/" + encThread + "/notes/lab-status?file=" + encodeURIComponent(activeFile);
    fetch(url, { headers: hdrs, cache: "no-store" })
      .then(function (r) {
        if (r.status === 304) return null;
        var et = r.headers.get("ETag");
        if (et) state.statusEtag = et;
        return r.ok ? r.json() : null;
      })
      .then(function (data) {
        if (!data) return;
        // 1. Staged plan banner (independent of #lab-suspect-slot)
        var banner = document.getElementById("lab-staged-banner");
        var cntEl = document.getElementById("lab-staged-count");
        if (!isReadOnly && data.staged_plan && data.staged_plan.plan) {
          state.stagedPlan = data.staged_plan.plan;
          state.stagedPreview = data.staged_plan.preview || null;
          if (cntEl) cntEl.textContent = String(data.staged_plan.row_count || 0);
          if (banner) banner.hidden = false;
        } else if (banner) {
          state.stagedPlan = null;
          state.stagedPreview = null;
          banner.hidden = true;
        }
        syncSoundnessStripVisibility();
        // 2. Figure updates (auto-reload static .svg/.png; Reload bar for .html; non-destructive while script output is open)
        var newFigAdded = false;
        var figUpdated = false;
        var figsList = data.figures || [];
        var scriptUiBusy = !!(state.scriptJob || (scriptOut && !scriptOut.hidden));
        var userTyping = !!(state.inlineSec || (dom.isTypingInput && dom.isTypingInput(document.activeElement)));
        figsList.forEach(function (f) {
          var stamp = figStamp(f);
          var prev = state.figMtimes[f.rel];
          if (prev !== undefined && stamp !== prev) {
            state.figMtimes[f.rel] = stamp;
            figUpdated = true;
            if (f.ext === "html") {
              refreshInlineFigure(f.rel, f.mtime_ms || Date.now(), true);
              if (state.activeFig === f.rel) {
                var staleBar = document.getElementById("lab-fig-stale-bar");
                if (staleBar) staleBar.hidden = false;
                var revBtn = document.getElementById("lab-fig-revert-btn");
                if (revBtn) revBtn.hidden = false;
              }
            } else {
              refreshInlineFigure(f.rel, f.mtime_ms || Date.now(), false);
              if (state.activeFig === f.rel) {
                var img = document.getElementById("lab-fig-img");
                if (img) img.setAttribute("src", assetUrl(f.rel, f.mtime_ms || Date.now()));
                var revBtn2 = document.getElementById("lab-fig-revert-btn");
                if (revBtn2) revBtn2.hidden = false;
              }
            }
          } else if (prev === undefined) {
            state.figMtimes[f.rel] = stamp;
            newFigAdded = true;
          }
        });
        if (newFigAdded || figUpdated) {
          document.querySelectorAll('[data-bench-tab="figure"] .lab-tab-cnt').forEach(function (el) {
            el.textContent = String(figsList.length);
          });
          var barFigCnt = document.getElementById("lab-bar-fig-cnt");
          if (barFigCnt) barFigCnt.textContent = figsList.length > 0 ? ("(" + figsList.length + ")") : "";
          if (scriptUiBusy) {
            if (newFigAdded) state.pendingNewFigure = true;
            var needReloadCue = state.pendingNewFigure;
            showScriptFigureCue(needReloadCue ? "New figure \u00B7 Reload" : "Figure updated \u00B7 View", needReloadCue);
          }
        }
        // 3. Note SHA conflict check: never reload mid-edit or while typing!
        if (data.note_sha256 && state.noteSha && data.note_sha256 !== state.noteSha) {
          if (window.Autocrank.dirty) {
            if (conflictBar) conflictBar.hidden = false;
          } else if (scriptUiBusy) {
            state.pendingNoteReload = true;
          } else if (userTyping || document.querySelector("dialog[open]")) {
            showLabSyncStrip("Note updated on disk. Reload when ready.");
          } else if (typeof window.reloadPreservingScroll === "function") {
            window.reloadPreservingScroll();
          } else {
            location.reload();
          }
          return;
        }
        if (newFigAdded && !scriptUiBusy && !window.Autocrank.dirty && !userTyping && !document.querySelector("dialog[open]")) {
          if (typeof window.reloadPreservingScroll === "function") {
            window.reloadPreservingScroll();
          } else {
            location.reload();
          }
        }
      })
      .catch(function () {});
  }

  function refreshLabTouchpoints() {
    if (isStatic) return;
    var url = "/t/" + encThread + "/notes/touchpoints?file=" + encodeURIComponent(activeFile);
    fetch(url, { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (!data || !data.ok || typeof data.html !== "string") return;
        var cur = document.querySelector('[data-bench-panel="touchpoints"]');
        if (cur) {
          var wasHidden = cur.hidden;
          var tmp = document.createElement("div");
          tmp.innerHTML = data.html;
          var next = tmp.firstElementChild;
          if (next) {
            next.hidden = wasHidden;
            cur.replaceWith(next);
          }
        }
        if (typeof data.count === "number") {
          document.querySelectorAll('[data-bench-tab="touchpoints"] .lab-tab-cnt, [data-open-bench="touchpoints"] .lab-tab-cnt').forEach(function (el) {
            el.textContent = String(data.count);
          });
        }
      })
      .catch(function () {});
  }

  document.addEventListener("autocrank:card-mutated", function () {
    state.acIndex = null;
    peekCache = Object.create(null);
    refreshLabTouchpoints();
  });

  window.Autocrank.softRefreshLab = function () {
    pollLabStatus();
    refreshLabTouchpoints();
    return true;
  };

  if (!isStatic) {
    state.pollTimer = setInterval(pollLabStatus, 2500);
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible") pollLabStatus();
    });
  }
})();
