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
    figMtimes: {},
    scriptsByRel: {},
    scriptJob: null,
    pendingNoteReload: false,
    pendingNewFigure: false,
    stagedPlan: null,
    stagedPreview: null,
    statusEtag: null,
    pollTimer: null,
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

  function triggerPreviewRefresh() {
    if (!editor || !window.htmx) return;
    window.htmx.trigger(editor, "input");
  }

  function setRightBenchHidden(hide) {
    if (!shell) return;
    if (typeof window.applyRailState === "function") {
      window.applyRailState("right", !!hide, false);
      return;
    }
    if (hide) shell.setAttribute("data-hide-right", "1");
    else shell.removeAttribute("data-hide-right");
    var sash = shell.querySelector('.sash[data-sash="right"]');
    if (sash) sash.classList.toggle("is-collapsed", !!hide);
  }

  // ---------- View mode & half-screen 2-pane ceiling ----------
  window.Autocrank.manualMode = false;

  function setViewMode(mode, persist) {
    var el = document.getElementById("split-ws");
    if (!el) return;
    el.setAttribute("data-view-mode", mode);
    document.querySelectorAll("[data-mode-btn]").forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
    });
    if (persist !== false) {
      window.Autocrank.manualMode = true;
    }
  }

  function applyResponsiveViewMode(force) {
    var ws = document.getElementById("split-ws");
    if (!ws || ws.hasAttribute("data-readonly") || (!force && window.Autocrank.manualMode)) return;
    var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
    if (pref === "preview" || pref === "split") {
      setViewMode(pref, false);
      return;
    }
    if (ws.hasAttribute("data-keep-editor")) {
      setViewMode(window.innerWidth >= 1100 ? "split" : "edit", false);
      return;
    }
    setViewMode(window.innerWidth >= 1720 ? "split" : "preview", false);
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
    window.addEventListener("resize", function () {
      applyResponsiveViewMode();
      enforceTwoPaneCeiling();
    });
  });

  // ---------- Side Bench tabs, figures, & scripts ----------
  function activateBenchTab(tab) {
    if (shell && shell.getAttribute("data-hide-right") === "1") {
      shell.removeAttribute("data-hide-right");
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
  }

  document.querySelectorAll(".lab-bench-tab[data-bench-tab]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      activateBenchTab(btn.getAttribute("data-bench-tab"));
    });
  });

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
    var scrBtn = ev.target.closest ? ev.target.closest("[data-lab-select-script]") : null;
    if (scrBtn) {
      var sRel = scrBtn.getAttribute("data-lab-select-script");
      var info = state.scriptsByRel[sRel];
      if (info) {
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

  function setScriptButtonRunning(running) {
    if (!scriptRunBtn) return;
    if (running) {
      scriptRunBtn.hidden = false;
      scriptRunBtn.textContent = "\u25A0 Stop";
      scriptRunBtn.classList.remove("primary");
      scriptRunBtn.classList.add("btn-danger");
      scriptRunBtn.disabled = false;
    } else {
      scriptRunBtn.textContent = "\u25B6 Run";
      scriptRunBtn.classList.remove("btn-danger");
      scriptRunBtn.classList.add("primary");
      scriptRunBtn.disabled = false;
      var curInfo = state.scriptsByRel[state.activeScript];
      if (curInfo) scriptRunBtn.hidden = !curInfo.runnable;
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
    if (!scriptOutLog) return;
    if (!state.scriptJob) {
      scriptOutLog.textContent += (scriptOutLog.textContent ? "\n" : "") + line;
      scriptOutLog.scrollTop = scriptOutLog.scrollHeight;
      return;
    }
    var arr = state.scriptJob.lines;
    arr.push(line);
    if (arr.length > MAX_SCRIPT_DOM_LINES) {
      arr.splice(0, arr.length - MAX_SCRIPT_DOM_LINES);
    }
    scriptOutLog.textContent = arr.join("\n");
    scriptOutLog.scrollTop = scriptOutLog.scrollHeight;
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
          es.onmessage = function (ev) {
            var line = String(ev.data || "");
            appendScriptLogLine(line);
            if (line.indexOf("[done]") === 0 || line.indexOf("[error]") === 0) {
              var ok = line.indexOf("[done]") === 0;
              if (state.scriptJob) state.scriptJob.done = true;
              closeScriptStream();
              if (scriptOutStatus) {
                scriptOutStatus.textContent = line.replace(/^\[(done|error)\]\s*/, "");
                scriptOutStatus.className = ok ? "mono small t-ok" : "mono small t-err";
              }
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

  if (editor) {
    editor.addEventListener("select", captureEditorSelection);
    editor.addEventListener("mouseup", captureEditorSelection);
    editor.addEventListener("keyup", captureEditorSelection);
    document.querySelectorAll("[data-lab-insert]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var kind = btn.getAttribute("data-lab-insert");
        var snippet = kind === "math" ? "\n$$\n\n$$\n" : "\n- [?] ";
        var start = editor.selectionStart || editor.value.length;
        var end = editor.selectionEnd || start;
        editor.value = editor.value.slice(0, start) + snippet + editor.value.slice(end);
        var caret = kind === "math" ? start + 4 : start + snippet.length;
        editor.focus();
        editor.setSelectionRange(caret, caret);
        window.Autocrank.dirty = true;
        triggerPreviewRefresh();
      });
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

  // ---------- Dirty-safe Copy brief ----------
  function runCopyBrief(btn, focusQuestion) {
    if (isStatic) return;
    var qs = new URLSearchParams({ file: activeFile });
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
          var label = "Copied brief";
          if (saveState === "saved") {
            label = "Saved & copied brief";
          } else if (saveState === "unsaved" && editor) {
            finalText += "\n[unsaved in browser]\n" + editor.value.slice(0, 2000) + "\n";
            label = "Copied brief (unsaved buffer)";
          }
          if (typeof window.Autocrank.copyText === "function") {
            window.Autocrank.copyText(btn, finalText, label, 1800);
          }
        })
        .catch(function () {});
    });
  }

  var copyBriefBtn = document.getElementById("lab-copy-brief-btn");
  if (copyBriefBtn) {
    copyBriefBtn.addEventListener("click", function () {
      runCopyBrief(copyBriefBtn, "");
    });
  }

  // ---------- Preview section & [?] raw-source actions ----------
  function attachPreviewAffordances() {
    var pv = document.getElementById("note-preview-body");
    if (!pv) return;
    if (!isReadOnly && Array.isArray(meta.sections)) {
      var headings = pv.querySelectorAll("h2, h3");
      headings.forEach(function (h) {
        if (h.querySelector(".lab-pv-act")) return;
        var hText = (h.textContent || "").trim();
        var sec = meta.sections.find(function (s) { return s.heading === hText; });
        if (!sec) return;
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
                runCopyBrief(btn, txt);
              }
            }
          });
          li.appendChild(document.createTextNode(" "));
          li.appendChild(btn);
        }
      });
    }
  }
  attachPreviewAffordances();
  document.body.addEventListener("htmx:afterSwap", function (ev) {
    if (ev.target && ev.target.id === "note-preview-body") attachPreviewAffordances();
  });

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
        // 1. Staged plan banner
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
        // 2. Figure updates (auto-reload static .svg/.png; Reload bar for .html; non-destructive while script output is open)
        var newFigAdded = false;
        var figUpdated = false;
        var figsList = data.figures || [];
        var scriptUiBusy = !!(state.scriptJob || (scriptOut && !scriptOut.hidden));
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
          var figTab = document.querySelector('[data-bench-tab="figure"]');
          if (figTab && figsList.length > 0) {
            figTab.textContent = "Figure (" + figsList.length + ")";
          }
          if (scriptUiBusy) {
            if (newFigAdded) state.pendingNewFigure = true;
            var needReloadCue = state.pendingNewFigure;
            showScriptFigureCue(needReloadCue ? "New figure \u00B7 Reload" : "Figure updated \u00B7 View", needReloadCue);
          }
        }
        // 3. Note SHA conflict check: never overwrite state.noteSha without reloading editor buffer!
        if (data.note_sha256 && state.noteSha && data.note_sha256 !== state.noteSha) {
          if (window.Autocrank.dirty) {
            if (conflictBar) conflictBar.hidden = false;
          } else if (scriptUiBusy) {
            state.pendingNoteReload = true;
          } else if (typeof window.reloadPreservingScroll === "function") {
            window.reloadPreservingScroll();
          } else {
            location.reload();
          }
          return;
        }
        if (newFigAdded && !scriptUiBusy && !window.Autocrank.dirty && !document.querySelector("dialog[open]")) {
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
        var tabBtn = document.querySelector('[data-bench-tab="touchpoints"] .lab-tab-cnt');
        if (tabBtn && typeof data.count === "number") {
          tabBtn.textContent = String(data.count);
        }
      })
      .catch(function () {});
  }

  document.addEventListener("autocrank:card-mutated", function () {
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
