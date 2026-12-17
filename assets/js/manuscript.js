(function () {
  var cfgEl = document.getElementById("autocrank-manuscript-config");
  var shell = document.getElementById("ms-shell");
  if (!cfgEl || !shell) return;

  var msCfg = {
    slug: "",
    sourceSha: "",
    manifestSha: "",
    hasPdf: false,
    readOnly: false,
    staticExport: false
  };
  try {
    var parsed = JSON.parse(cfgEl.textContent || "{}");
    if (parsed && typeof parsed === "object") {
      msCfg.slug = String(parsed.slug || "");
      msCfg.sourceSha = String(parsed.sourceSha || "");
      msCfg.manifestSha = String(parsed.manifestSha || "");
      msCfg.hasPdf = !!parsed.hasPdf;
      msCfg.readOnly = !!parsed.readOnly;
      msCfg.staticExport = !!parsed.staticExport;
    }
  } catch (_) {}

  var ui = {
    view: "paper",
    compact: false,
    texSplit: true,
    rawEditing: false,
    leftTab: "pool",
    rightTab: "checks",
    poolSearch: "",
    poolFilter: "all",
    activeNavSec: "",
    foldedSecs: {},
    pendingConfirm: null
  };

  try {
    if (sessionStorage.getItem("autocrank_ms_compact") === "1") ui.compact = true;
  } catch (_) {}

  var csrf = function () { return window.AUTOCRANK_CSRF || ""; };

  function isTypingEl(el) {
    if (!el) return false;
    var tag = el.tagName ? el.tagName.toUpperCase() : "";
    return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
  }

  function ackVersion() {
    if (typeof window.autocrankAckWorkspaceVersion === "function") {
      window.autocrankAckWorkspaceVersion();
    }
  }

  function showToast(msg, isErr, opts) {
    var host = document.getElementById("ms-center");
    if (!host) return;
    if (texCtl && typeof texCtl.renderFlash === "function") {
      texCtl.renderFlash(host, msg, isErr, opts);
      return;
    }
    var existing = host.querySelector(".ms-flash");
    if (existing) existing.remove();
    if (!msg) return;
    var div = document.createElement("div");
    div.className = "ms-flash " + (isErr ? "is-err" : "is-ok");
    div.textContent = msg;
    var head = host.querySelector(".ms-center-head");
    if (head && head.nextSibling) host.insertBefore(div, head.nextSibling);
    else host.prepend(div);
  }

  function applyUiState() {
    // View tabs: paper | tex | pdf
    shell.querySelectorAll("[data-ms-view]").forEach(function (b) {
      var on = b.getAttribute("data-ms-view") === ui.view;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    shell.querySelectorAll("[data-ms-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-ms-panel") !== ui.view;
    });

    // Editor vs Outline view density on Paper doc
    var docEl = document.getElementById("ms-paper-doc");
    if (docEl) docEl.classList.toggle("is-compact", ui.compact);
    shell.querySelectorAll("[data-ms-density]").forEach(function (b) {
      var isOut = b.getAttribute("data-ms-density") === "outline";
      var active = isOut === ui.compact;
      b.classList.toggle("is-active", active);
      b.setAttribute("aria-pressed", active ? "true" : "false");
    });
    var foldAllBtn = document.getElementById("ms-fold-all-btn");
    if (foldAllBtn) {
      var bodies = Array.from(shell.querySelectorAll("[data-ms-sec-body]"));
      var allFolded = bodies.length > 0 && bodies.every(function (el) { return !!ui.foldedSecs[el.getAttribute("data-ms-sec-body")]; });
      foldAllBtn.textContent = allFolded ? "Expand all" : "Fold all";
    }

    // TeX split toggle + raw edit mode
    var splitHost = document.getElementById("ms-tex-split-host");
    var previewCol = document.getElementById("ms-split-preview-col");
    var codePane = document.getElementById("ms-code-pane");
    var rawTa = document.getElementById("ms-raw-source-ta");
    var rawSaveBtn = document.getElementById("ms-raw-save-btn");
    var rawEditBtn = document.getElementById("ms-raw-edit-toggle");
    if (splitHost) splitHost.classList.toggle("is-tex-only", !ui.texSplit);
    if (previewCol) previewCol.hidden = !ui.texSplit;
    if (codePane) codePane.hidden = ui.rawEditing;
    if (rawTa) rawTa.hidden = !ui.rawEditing;
    if (rawSaveBtn) rawSaveBtn.hidden = !ui.rawEditing;
    if (rawEditBtn) rawEditBtn.textContent = ui.rawEditing ? "Cancel edit" : "Edit raw TeX";
    shell.querySelectorAll("[data-ms-texsplit]").forEach(function (b) {
      b.classList.toggle("is-active", (b.getAttribute("data-ms-texsplit") === "1") === ui.texSplit);
    });

    // Left / right rail tabs
    shell.querySelectorAll("[data-ms-ltab]").forEach(function (b) {
      var on = b.getAttribute("data-ms-ltab") === ui.leftTab;
      b.classList.toggle("is-active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    shell.querySelectorAll("[data-ms-lpanel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-ms-lpanel") !== ui.leftTab;
    });

    shell.querySelectorAll("[data-ms-rtab]").forEach(function (b) {
      b.classList.toggle("is-active", b.getAttribute("data-ms-rtab") === ui.rightTab);
    });
    shell.querySelectorAll("[data-ms-rpanel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-ms-rpanel") !== ui.rightTab;
    });

    // Folded sections & active Navigation highlight
    applyFoldState();
    applyActiveNav();

    // Pool filter
    applyPoolFilter();

    if (texCtl) texCtl.syncTexViewState(ui.view === "tex", ui.texSplit, ui.compact);

    // Re-check overfull display math whenever Paper or Split-TeX preview becomes visible.
    if (texCtl && (ui.view === "paper" || (ui.view === "tex" && ui.texSplit))) {
      requestAnimationFrame(function () { texCtl.markOverfullDisplayMath(shell); });
    }
  }

  function applyFoldState() {
    var foldedAtLevel = null;
    shell.querySelectorAll("#ms-paper-doc > section.ms-sec-block").forEach(function (sec) {
      var sid = sec.getAttribute("data-ms-sec-id");
      var lvl = parseInt(sec.getAttribute("data-ms-sec-level") || "1", 10);
      if (foldedAtLevel !== null && lvl > foldedAtLevel) {
        sec.hidden = true;
        return;
      }
      foldedAtLevel = null;
      sec.hidden = false;
      var isFolded = !!(sid && ui.foldedSecs[sid]);
      var body = sec.querySelector(':scope > [data-ms-sec-body]');
      var btn = sec.querySelector('[data-ms-fold-sec="' + sid + '"]');
      if (body) body.hidden = isFolded;
      if (btn) {
        btn.setAttribute("aria-expanded", isFolded ? "false" : "true");
        btn.innerHTML = isFolded ? "&#9656;" : "&#9662;";
      }
      if (isFolded) foldedAtLevel = lvl;
    });
  }

  function applyActiveNav() {
    shell.querySelectorAll(".ms-nav-row[data-ms-nav-sec]").forEach(function (row) {
      row.classList.toggle("is-active", row.getAttribute("data-ms-nav-sec") === ui.activeNavSec);
    });
  }

  function applyPoolFilter() {
    var searchInp = document.getElementById("ms-pool-search");
    if (searchInp && searchInp.value !== ui.poolSearch) searchInp.value = ui.poolSearch;
    shell.querySelectorAll("[data-ms-pfilter]").forEach(function (b) {
      b.classList.toggle("is-active", b.getAttribute("data-ms-pfilter") === ui.poolFilter);
    });
    var q = ui.poolSearch.trim().toLowerCase();
    shell.querySelectorAll("[data-ms-pool-item]").forEach(function (el) {
      var isMiss = el.getAttribute("data-ms-missing") === "1";
      var isClean = el.getAttribute("data-ms-clean") === "1";
      var hay = el.getAttribute("data-ms-hay") || "";
      var show = true;
      if (ui.poolFilter === "missing" && !isMiss) show = false;
      if (ui.poolFilter === "clean" && !isClean) show = false;
      if (q && hay.indexOf(q) < 0) show = false;
      el.hidden = !show;
    });
  }

  function applyPartial(partial, focusProseId, focusSecId) {
    if (!partial) return;
    var leftEl = document.getElementById("ms-left");
    var centerEl = document.getElementById("ms-center");
    var rightEl = document.getElementById("ms-right");
    var prevScroll = centerEl && centerEl.querySelector(".ms-pane-scroll")
      ? centerEl.querySelector(".ms-pane-scroll").scrollTop
      : 0;
    var patchedInPlace = false;

    if (leftEl && typeof partial.left_html === "string") leftEl.innerHTML = partial.left_html;
    if (centerEl && typeof partial.center_html === "string") {
      if (texCtl) {
        patchedInPlace = texCtl.applyCenterPartial(centerEl, partial.center_html);
      } else {
        centerEl.innerHTML = partial.center_html;
        if (typeof renderAutocrankMath === "function") renderAutocrankMath(centerEl);
      }
    }
    if (rightEl && typeof partial.right_html === "string") rightEl.innerHTML = partial.right_html;

    if (partial.source_sha256) msCfg.sourceSha = partial.source_sha256;
    if (partial.manifest_sha256) msCfg.manifestSha = partial.manifest_sha256;
    if (typeof partial.has_pdf === "boolean") msCfg.hasPdf = partial.has_pdf;
    if (partial.title) document.title = partial.title + " — Manuscript — autocrank";

    window.AUTOCRANK_DIRTY = false;
    ui.rawEditing = false;
    if (focusSecId) ui.activeNavSec = focusSecId;
    applyUiState();
    bindManuscriptEvents();

    if (typeof renderAutocrankMath === "function" && rightEl) renderAutocrankMath(rightEl);
    if (texCtl) texCtl.syncTexViewState(ui.view === "tex", ui.texSplit, ui.compact);
    if (texCtl) requestAnimationFrame(function () { texCtl.markOverfullDisplayMath(centerEl); });

    if (!patchedInPlace) {
      var newScroller = centerEl && centerEl.querySelector('[data-ms-panel="paper"] .ms-pane-scroll');
      if (newScroller && !focusProseId && !focusSecId) newScroller.scrollTop = prevScroll;
    }

    if (focusProseId) {
      ui.view = "paper";
      applyUiState();
      openProseEditor(focusProseId);
    } else if (focusSecId) {
      ui.view = "paper";
      applyUiState();
      var secEl = document.getElementById("ms-sec-" + focusSecId);
      if (secEl) secEl.scrollIntoView({ block: "nearest" });
      var inp = shell.querySelector('input[data-ms-sec-title="' + focusSecId + '"]');
      if (inp) {
        inp.focus();
        if (inp.value.indexOf("New ") === 0) inp.select();
      }
    }
  }

  function postJson(url, payload) {
    return fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "Accept": "application/json",
        "X-Autocrank-Csrf": csrf()
      },
      body: JSON.stringify(payload || {})
    }).then(function (r) {
      return r.json().catch(function () { return { ok: false, error: "HTTP " + r.status }; }).then(function (body) {
        return { ok: r.ok && body && body.ok, status: r.status, body: body };
      });
    });
  }

  function sendStructure(payload) {
    if (msCfg.readOnly) return Promise.resolve();
    payload.expected_manifest_sha256 = msCfg.manifestSha;
    return postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/structure", payload).then(function (res) {
      if (res.ok && res.body && res.body.partial) {
        applyPartial(res.body.partial, res.body.focus_prose_id || null, res.body.focus_sec_id || null);
        ackVersion();
      } else {
        showToast((res.body && res.body.error) || "Update failed", true);
      }
    }).catch(function (e) {
      showToast("Update failed: " + (e.message || String(e)), true);
    });
  }

  function sendCardSync(payload) {
    if (msCfg.readOnly) return Promise.resolve();
    return postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/cards/sync", payload).then(function (res) {
      if (res.ok && res.body && res.body.partial) {
        applyPartial(res.body.partial, null);
        ackVersion();
      } else {
        showToast((res.body && res.body.error) || "Card sync failed", true);
      }
    }).catch(function (e) {
      showToast("Card sync failed: " + (e.message || String(e)), true);
    });
  }

  function openProseEditor(proseId) {
    if (msCfg.readOnly) return;
    // Close any other open prose editor cleanly first
    shell.querySelectorAll(".ms-prose-block.is-editing").forEach(function (blk) {
      var oid = blk.getAttribute("data-ms-prose-id");
      if (oid && oid !== proseId) closeProseEditor(oid, true);
    });
    var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + proseId + '"]');
    if (!blk) return;
    blk.classList.add("is-editing");
    blk.setAttribute("draggable", "false");
    var ren = blk.querySelector(".ms-prose-rendered");
    var cmp = blk.querySelector(".ms-prose-compact-row");
    var wrap = blk.querySelector(".ms-prose-edit-wrap");
    var ta = blk.querySelector("textarea[data-ms-prose-ta]");
    if (ren) ren.hidden = true;
    if (cmp) cmp.hidden = true;
    if (wrap) wrap.hidden = false;
    if (ta) {
      ta.focus();
      ta.setSelectionRange(ta.value.length, ta.value.length);
    }
  }

  var proseSaveTimers = {};
  function saveProseBlock(proseId, closeAfter) {
    if (msCfg.readOnly) return Promise.resolve();
    var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + proseId + '"]');
    if (!blk) return Promise.resolve();
    var ta = blk.querySelector("textarea[data-ms-prose-ta]");
    if (!ta) return Promise.resolve();
    var stEl = blk.querySelector('[data-ms-prose-status="' + proseId + '"]');
    if (stEl) stEl.textContent = "saving...";
    var textVal = ta.value;

    return postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/prose/save", {
      prose_id: proseId,
      text: textVal,
      expected_source_sha256: msCfg.sourceSha
    }).then(function (res) {
      if (res.ok && res.body) {
        if (res.body.source_sha256) msCfg.sourceSha = res.body.source_sha256;
        window.AUTOCRANK_DIRTY = false;
        ackVersion();
        if (stEl) stEl.textContent = "saved";
        var ren = blk.querySelector(".ms-prose-rendered");
        if (ren && typeof res.body.rendered_html === "string") {
          ren.innerHTML = res.body.rendered_html;
          if (typeof renderAutocrankMath === "function") renderAutocrankMath(ren);
        }
        var snip = blk.querySelector(".ms-prose-snippet");
        if (snip) {
          var firstLine = textVal.split("\n").find(function (l) { return l.trim().length > 0; }) || "Empty prose block";
          snip.textContent = firstLine;
        }
        if (closeAfter) {
          blk.classList.remove("is-editing");
          blk.setAttribute("draggable", "true");
          if (ren) ren.hidden = false;
          var cmp = blk.querySelector(".ms-prose-compact-row");
          if (cmp) cmp.hidden = false;
          var wrap = blk.querySelector(".ms-prose-edit-wrap");
          if (wrap) wrap.hidden = true;
        }
      } else {
        if (stEl) stEl.textContent = "save failed";
        showToast((res.body && res.body.error) || "Failed saving prose block", true);
      }
    }).catch(function (e) {
      if (stEl) stEl.textContent = "save error";
      showToast("Save error: " + (e.message || String(e)), true);
    });
  }

  function closeProseEditor(proseId, saveFirst) {
    if (proseSaveTimers[proseId]) {
      clearTimeout(proseSaveTimers[proseId]);
      delete proseSaveTimers[proseId];
    }
    if (saveFirst) {
      saveProseBlock(proseId, true);
      return;
    }
    var blk = shell.querySelector('.ms-prose-block[data-ms-prose-id="' + proseId + '"]');
    if (!blk) return;
    blk.classList.remove("is-editing");
    blk.setAttribute("draggable", "true");
    var ren = blk.querySelector(".ms-prose-rendered");
    var cmp = blk.querySelector(".ms-prose-compact-row");
    var wrap = blk.querySelector(".ms-prose-edit-wrap");
    if (ren) ren.hidden = false;
    if (cmp) cmp.hidden = false;
    if (wrap) wrap.hidden = true;
    window.AUTOCRANK_DIRTY = false;
  }

  function openConfirmModal(opts) {
    var dlg = document.getElementById("ms-confirm-dialog");
    if (!dlg || typeof dlg.showModal !== "function") return;
    var titleEl = document.getElementById("ms-confirm-title");
    var bodyEl = document.getElementById("ms-confirm-body");
    var stashBtn = document.getElementById("ms-confirm-stash");
    var delBtn = document.getElementById("ms-confirm-delete");
    if (titleEl) titleEl.textContent = opts.title || "Remove item?";
    if (bodyEl) bodyEl.textContent = opts.body || "";
    if (stashBtn) {
      stashBtn.hidden = !opts.allowStash;
      if (opts.stashLabel) stashBtn.textContent = opts.stashLabel;
    }
    if (delBtn) {
      delBtn.textContent = opts.deleteLabel || "Delete permanently";
      delBtn.className = opts.softDelete ? "btn primary" : "btn-danger";
    }
    ui.pendingConfirm = opts;
    dlg.showModal();
  }

  function toggleCardDiff(slotId, cardRef) {
    var slotWrap = shell.querySelector('[data-ms-diff-slot="' + slotId + '"]');
    var slab = shell.querySelector('.ms-card-slab[data-ms-slot="' + slotId + '"]');
    if (!slotWrap) return;
    if (!slotWrap.hidden) {
      slotWrap.hidden = true;
      if (slab) slab.classList.remove("is-open");
      return;
    }
    var parts = (cardRef || "").split("/");
    if (parts.length !== 2) return;
    var url = "/manuscript/" + encodeURIComponent(msCfg.slug)
      + "/diff/" + encodeURIComponent(parts[0])
      + "/" + encodeURIComponent(parts[1])
      + "?slot=" + encodeURIComponent(slotId);
    slotWrap.innerHTML = '<div class="ms-diff-loading small muted">Loading diff...</div>';
    slotWrap.hidden = false;
    if (slab) slab.classList.add("is-open");
    fetch(url, { headers: { "Accept": "text/html" } })
      .then(function (r) { return r.ok ? r.text() : Promise.reject(new Error("HTTP " + r.status)); })
      .then(function (html) {
        slotWrap.innerHTML = html;
      })
      .catch(function (e) {
        slotWrap.innerHTML = '<div class="ms-diff-loading small t-err">Could not load diff: ' + (e.message || String(e)) + "</div>";
      });
  }

  function runCompile() {
    if (msCfg.readOnly) return;
    var btn = document.getElementById("ms-compile-btn");
    var st = document.getElementById("ms-compile-status");
    if (btn) { btn.disabled = true; btn.textContent = "Compiling..."; }
    if (st) st.textContent = "Compiling manuscript...";
    postJson("/manuscript/" + encodeURIComponent(msCfg.slug) + "/compile", {}).then(function (res) {
      if (btn) { btn.disabled = false; btn.textContent = "Compile"; }
      if (res.ok && res.body) {
        msCfg.hasPdf = true;
        ackVersion();
        if (st) st.textContent = res.body.message || "Compiled paper.pdf.";
        showToast("Compiled paper.pdf.", false);
        var pdfHost = shell.querySelector('[data-ms-panel="pdf"]');
        if (pdfHost && res.body.pdf_url) {
          var bustUrl = res.body.pdf_url + "?v=" + Date.now();
          pdfHost.innerHTML = '<div class="ms-pdf-stage" id="ms-pdf-stage"><iframe class="pdf-frame ms-pdf-frame" id="ms-pdf-frame" src="' + bustUrl + '" title="Compiled manuscript PDF"></iframe></div>';
        }
      } else {
        var msg = (res.body && res.body.error) || "Compilation failed";
        if (st) st.textContent = msg;
        showToast(msg, true, {
          errorLine: res.body && res.body.error_line,
          logExcerpt: res.body && res.body.log_excerpt
        });
      }
    }).catch(function (e) {
      if (btn) { btn.disabled = false; btn.textContent = "Compile"; }
      showToast("Compile error: " + (e.message || String(e)), true);
    });
  }

  var texCtl = typeof window.autocrankCreateManuscriptTex === "function"
    ? window.autocrankCreateManuscriptTex({
        getSlug: function () { return msCfg.slug; },
        getSourceSha: function () { return msCfg.sourceSha; },
        postJson: postJson,
        ackVersion: ackVersion,
        showToast: showToast,
        setTexReadView: function () {
          ui.view = "tex";
          ui.rawEditing = false;
          applyUiState();
        },
        onRawSaved: function (partial, ackCard) {
          ui.rawEditing = false;
          applyPartial(partial, null);
          ackVersion();
          showToast(ackCard ? "Saved TeX with local card wording override." : "Saved manuscript source.", false);
        }
      })
    : null;

  function bindManuscriptEvents() {
    var searchInp = document.getElementById("ms-pool-search");
    if (searchInp && !searchInp._msBound) {
      searchInp._msBound = true;
      searchInp.addEventListener("input", function () {
        ui.poolSearch = searchInp.value;
        applyPoolFilter();
      });
    }

    var paperSel = document.getElementById("ms-paper-select");
    if (paperSel && !paperSel._msBound) {
      paperSel._msBound = true;
      paperSel.addEventListener("change", function () {
        var nextSlug = paperSel.value;
        if (!nextSlug || nextSlug === msCfg.slug) return;
        if (msCfg.staticExport || location.protocol === "file:") {
          var pref = paperSel.getAttribute("data-static-prefix") || "";
          location.href = pref + "manuscript/" + encodeURIComponent(nextSlug) + "/index.html";
        } else {
          var q = new URLSearchParams(location.search || "");
          var t = q.get("t");
          location.href = "/manuscript/" + encodeURIComponent(nextSlug) + (t ? ("?t=" + encodeURIComponent(t)) : "");
        }
      });
    }

    // Inline prose textareas: dirty tracking + debounced live save + Esc/Ctrl+Enter
    shell.querySelectorAll("textarea[data-ms-prose-ta]").forEach(function (ta) {
      if (ta._msBound) return;
      ta._msBound = true;
      var pid = ta.getAttribute("data-ms-prose-ta");
      ta.addEventListener("input", function () {
        window.AUTOCRANK_DIRTY = true;
        var stEl = shell.querySelector('[data-ms-prose-status="' + pid + '"]');
        if (stEl) stEl.textContent = "unsaved...";
        if (proseSaveTimers[pid]) clearTimeout(proseSaveTimers[pid]);
        proseSaveTimers[pid] = setTimeout(function () {
          saveProseBlock(pid, false);
        }, 700);
      });
      ta.addEventListener("keydown", function (ev) {
        if (ev.key === "Escape" || ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter")) {
          ev.preventDefault();
          closeProseEditor(pid, true);
        }
      });
    });

    // Inline heading rename + Tab / Shift+Tab promote/demote + Enter/Esc commit
    shell.querySelectorAll("input[data-ms-sec-title]").forEach(function (inp) {
      if (inp._msBound) return;
      inp._msBound = true;
      var sid = inp.getAttribute("data-ms-sec-title");
      inp.addEventListener("change", function () {
        sendStructure({ op: "rename_section", sec_id: sid, title: inp.value });
      });
      inp.addEventListener("keydown", function (ev) {
        if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
        if (ev.key === "Tab") {
          var canProm = inp.getAttribute("data-ms-can-promote") === "1";
          var canDem = inp.getAttribute("data-ms-can-demote") === "1";
          if (ev.shiftKey && canProm) {
            ev.preventDefault();
            sendStructure({ op: "promote_heading", sec_id: sid });
          } else if (!ev.shiftKey && canDem) {
            ev.preventDefault();
            sendStructure({ op: "demote_heading", sec_id: sid });
          } else if (ui.compact) {
            ev.preventDefault();
          }
        } else if (ev.key === "Enter") {
          ev.preventDefault();
          inp.blur();
        } else if (ev.key === "Escape") {
          inp.value = inp.defaultValue;
          inp.blur();
        }
      });
    });

    // Card mode selector
    shell.querySelectorAll("select[data-ms-card-mode]").forEach(function (sel) {
      if (sel._msBound) return;
      sel._msBound = true;
      sel.addEventListener("change", function () {
        var parts = (sel.getAttribute("data-ms-card-mode") || "").split("|");
        sendStructure({
          op: "set_card_mode",
          container: parts[0],
          index: parseInt(parts[1], 10),
          mode: sel.value
        });
      });
    });

    // Drag and drop (sections, subsections, pool cards, and placed items with live drop indicator)
    if (typeof window.autocrankInitManuscriptDnd === "function") {
      window.autocrankInitManuscriptDnd(shell, {
        readOnly: msCfg.readOnly,
        sendStructure: sendStructure
      });
    }
  }

  // Click delegation on shell
  shell.addEventListener("click", function (ev) {
    var el = ev.target.closest("button, [data-ms-open-prose]");
    if (!el) return;

    var toggleRailSide = el.getAttribute("data-ms-toggle-rail");
    if (toggleRailSide && typeof toggleRail === "function") {
      toggleRail(toggleRailSide);
      return;
    }

    var viewVal = el.getAttribute("data-ms-view");
    if (viewVal) {
      ui.view = viewVal;
      applyUiState();
      return;
    }
    var densityVal = el.getAttribute("data-ms-density");
    if (densityVal) {
      ui.compact = densityVal === "outline";
      try { sessionStorage.setItem("autocrank_ms_compact", ui.compact ? "1" : "0"); } catch (_) {}
      applyUiState();
      return;
    }
    if (el.hasAttribute("data-ms-fold-all")) {
      var bodies = Array.from(shell.querySelectorAll("[data-ms-sec-body]"));
      var nextState = !(bodies.length > 0 && bodies.every(function (b) { return !!ui.foldedSecs[b.getAttribute("data-ms-sec-body")]; }));
      bodies.forEach(function (b) {
        var sid = b.getAttribute("data-ms-sec-body");
        if (sid) ui.foldedSecs[sid] = nextState;
      });
      applyUiState();
      return;
    }
    if (el.id === "ms-jump-clear") { if (texCtl) texCtl.clearSourceJump(); return; }
    var texSp = el.getAttribute("data-ms-texsplit");
    if (texSp != null) { ui.texSplit = texSp === "1"; applyUiState(); return; }
    if (el.id === "ms-raw-edit-toggle") {
      var savedLine = texCtl ? texCtl.consumeJumpLine() : null;
      ui.rawEditing = !ui.rawEditing;
      applyUiState();
      if (ui.rawEditing && savedLine && texCtl) {
        texCtl.scrollRawTextareaToLine(document.getElementById("ms-raw-source-ta"), savedLine);
      }
      return;
    }
    if (el.id === "ms-raw-save-btn") { if (texCtl) texCtl.saveRawSource(false); return; }

    var ltab = el.getAttribute("data-ms-ltab");
    if (ltab) { ui.leftTab = ltab; applyUiState(); return; }
    var rtab = el.getAttribute("data-ms-rtab");
    if (rtab) { ui.rightTab = rtab; applyUiState(); return; }
    var pflt = el.getAttribute("data-ms-pfilter");
    if (pflt) { ui.poolFilter = pflt; applyPoolFilter(); return; }

    var foldSec = el.getAttribute("data-ms-fold-sec");
    if (foldSec) {
      ui.foldedSecs[foldSec] = !ui.foldedSecs[foldSec];
      applyUiState();
      return;
    }

    var jumpSec = el.getAttribute("data-ms-jump-sec");
    if (jumpSec) {
      ui.activeNavSec = jumpSec;
      ui.view = "paper";
      ui.foldedSecs[jumpSec] = false;
      applyUiState();
      var secEl = document.getElementById("ms-sec-" + jumpSec);
      if (secEl) {
        if (texCtl) texCtl.ensureMathFor(secEl);
        secEl.scrollIntoView({ block: "start" });
      }
      return;
    }
    var jumpSlot = el.getAttribute("data-ms-jump-slot");
    if (jumpSlot) {
      ui.view = "paper";
      applyUiState();
      var slabEl = shell.querySelector('.ms-card-slab[data-ms-slot="' + jumpSlot + '"]');
      if (slabEl) {
        if (texCtl) texCtl.ensureMathFor(slabEl);
        slabEl.scrollIntoView({ block: "center" });
      }
      return;
    }
    var jumpProse = el.getAttribute("data-ms-jump-prose");
    if (jumpProse) {
      if (texCtl) texCtl.jumpToSourceBlock("prose:" + jumpProse, el.getAttribute("data-ms-jump-label") || ("Prose · " + jumpProse));
      return;
    }
    var jumpSlotTex = el.getAttribute("data-ms-jump-slot-tex");
    if (jumpSlotTex) {
      if (texCtl) texCtl.jumpToSourceBlock("slot:" + jumpSlotTex, el.getAttribute("data-ms-jump-label") || jumpSlotTex);
      return;
    }

    var openProse = el.getAttribute("data-ms-open-prose");
    if (openProse) { openProseEditor(openProse); return; }
    var doneProse = el.getAttribute("data-ms-prose-done");
    if (doneProse) { closeProseEditor(doneProse, true); return; }

    var insSec = el.getAttribute("data-ms-insert-sec");
    if (insSec != null) { sendStructure({ op: "add_section", index: parseInt(insSec, 10), level: 1 }); return; }
    var splitHd = el.getAttribute("data-ms-split-heading");
    if (splitHd) {
      var sh = splitHd.split("|");
      sendStructure({ op: "split_heading", container: sh[0], index: parseInt(sh[1], 10), level: parseInt(sh[2], 10) });
      return;
    }
    var addChild = el.getAttribute("data-ms-add-child");
    if (addChild) {
      var ac = addChild.split("|");
      sendStructure({ op: "add_child_heading", sec_id: ac[0], level: parseInt(ac[1], 10) });
      return;
    }
    var promSec = el.getAttribute("data-ms-promote-sec");
    if (promSec) { sendStructure({ op: "promote_heading", sec_id: promSec }); return; }
    var demSec = el.getAttribute("data-ms-demote-sec");
    if (demSec) { sendStructure({ op: "demote_heading", sec_id: demSec }); return; }
    var insProse = el.getAttribute("data-ms-insert-prose");
    if (insProse) {
      var pp = insProse.split("|");
      sendStructure({ op: "add_prose", container: pp[0], index: parseInt(pp[1], 10) });
      return;
    }
    var mvSec = el.getAttribute("data-ms-move-sec");
    if (mvSec) {
      var ms = mvSec.split("|");
      sendStructure({ op: "move_section", index: parseInt(ms[0], 10), delta: parseInt(ms[1], 10) });
      return;
    }
    var mvItem = el.getAttribute("data-ms-move-item");
    if (mvItem) {
      var mi = mvItem.split("|");
      sendStructure({ op: "move_item", container: mi[0], index: parseInt(mi[1], 10), delta: parseInt(mi[2], 10) });
      return;
    }
    var placeCard = el.getAttribute("data-ms-place-card");
    if (placeCard) { sendStructure({ op: "place_card", card_ref: placeCard }); return; }
    var placeDep = el.getAttribute("data-ms-place-dep");
    if (placeDep) {
      var pd = placeDep.split("|");
      sendStructure({ op: "place_card", card_ref: pd[0], container: pd[1], index: parseInt(pd[2], 10) });
      return;
    }
    var moveDep = el.getAttribute("data-ms-move-dep");
    if (moveDep) {
      var md = moveDep.split("|");
      sendStructure({ op: "move_dep_before", card_ref: md[0], container: md[1], index: parseInt(md[2], 10) });
      return;
    }
    var restoreStash = el.getAttribute("data-ms-restore-stash");
    if (restoreStash) { sendStructure({ op: "restore_stash", stash_id: restoreStash }); return; }

    // Modal delete/stash guards
    var askDelProse = el.getAttribute("data-ms-ask-del-prose");
    if (askDelProse) {
      var dp = askDelProse.split("|");
      var hasText = el.getAttribute("data-ms-has-text") === "1";
      openConfirmModal({
        title: "Remove prose block?",
        body: hasText
          ? "Stash this prose snippet under Card pool -> Stashed prose so you can restore it later, or delete it permanently from paper.tex."
          : "This prose block is empty. Delete it permanently from paper.tex?",
        allowStash: hasText,
        stashLabel: "Stash prose",
        deleteLabel: "Delete permanently",
        onStash: function () {
          sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: true, title: "Prose snippet" });
        },
        onDelete: function () {
          sendStructure({ op: "delete_prose", container: dp[0], index: parseInt(dp[1], 10), stash_prose: false });
        }
      });
      return;
    }
    var askDelSec = el.getAttribute("data-ms-ask-del-sec");
    if (askDelSec) {
      var sTitle = el.getAttribute("data-ms-title") || "this section";
      var lvlNum = parseInt(el.getAttribute("data-ms-level") || "1", 10);
      var kindLbl = lvlNum === 1 ? "section" : (lvlNum === 2 ? "subsection" : "subsubsection");
      var chCt = parseInt(el.getAttribute("data-ms-child-ct") || "0", 10);
      var pCt = parseInt(el.getAttribute("data-ms-prose-ct") || "0", 10);
      var cCt = parseInt(el.getAttribute("data-ms-card-ct") || "0", 10);
      var msg = 'Remove ' + kindLbl + ' "' + sTitle + '"' + (chCt > 0 ? (" (and " + chCt + " nested heading" + (chCt === 1 ? "" : "s") + ")") : "") + "? ";
      if (cCt > 0) msg += cCt + " placed card(s) will safely return to the Card pool (files under threads/ are never deleted). ";
      if (pCt > 0) msg += pCt + " prose block(s) can be stashed for later or deleted permanently.";
      openConfirmModal({
        title: "Remove " + kindLbl + "?",
        body: msg,
        allowStash: pCt > 0,
        stashLabel: "Stash prose & remove",
        deleteLabel: pCt > 0 ? ("Delete " + kindLbl + " & prose") : ("Remove " + kindLbl),
        softDelete: pCt === 0,
        onStash: function () { sendStructure({ op: "delete_section", sec_id: askDelSec, stash_prose: true }); },
        onDelete: function () { sendStructure({ op: "delete_section", sec_id: askDelSec, stash_prose: false }); }
      });
      return;
    }
    var askDelCard = el.getAttribute("data-ms-ask-del-card");
    if (askDelCard) {
      var dc = askDelCard.split("|");
      var cTitle = el.getAttribute("data-ms-title") || "this card";
      var localEd = el.getAttribute("data-ms-local-edit") === "1";
      openConfirmModal({
        title: "Remove card from manuscript?",
        body: 'Return "' + cTitle + '" to the Card pool? The underlying card file under threads/ is untouched.'
          + (localEd ? " Note: your local TeX wording override inside this fenced block will be discarded." : ""),
        allowStash: false,
        deleteLabel: "Return to Card pool",
        softDelete: !localEd,
        onDelete: function () { sendStructure({ op: "remove_card", container: dc[0], index: parseInt(dc[1], 10) }); }
      });
      return;
    }
    var askDelStash = el.getAttribute("data-ms-ask-delete-stash");
    if (askDelStash) {
      openConfirmModal({
        title: "Delete stashed prose?",
        body: "Permanently remove this stashed prose snippet from stash.toml? This cannot be undone.",
        allowStash: false,
        deleteLabel: "Delete permanently",
        onDelete: function () { sendStructure({ op: "delete_stash", stash_id: askDelStash }); }
      });
      return;
    }

    // Diff triggers & sync actions
    var togDiff = el.getAttribute("data-ms-toggle-diff");
    if (togDiff) { toggleCardDiff(togDiff, el.getAttribute("data-ms-card-ref")); return; }
    var openDiffFromRail = el.getAttribute("data-ms-open-diff");
    if (openDiffFromRail) {
      ui.view = "paper";
      applyUiState();
      var targetBtn = shell.querySelector('[data-ms-toggle-diff="' + openDiffFromRail + '"]');
      if (targetBtn) {
        targetBtn.scrollIntoView({ block: "center" });
        var wrap = shell.querySelector('[data-ms-diff-slot="' + openDiffFromRail + '"]');
        if (wrap && wrap.hidden) toggleCardDiff(openDiffFromRail, targetBtn.getAttribute("data-ms-card-ref"));
      }
      return;
    }
    var closeDiff = el.getAttribute("data-ms-close-diff");
    if (closeDiff) {
      var cw = shell.querySelector('[data-ms-diff-slot="' + closeDiff + '"]');
      var cs = shell.querySelector('.ms-card-slab[data-ms-slot="' + closeDiff + '"]');
      if (cw) cw.hidden = true;
      if (cs) cs.classList.remove("is-open");
      return;
    }
    var dmode = el.getAttribute("data-ms-dmode");
    if (dmode) {
      var drawer = el.closest("[data-ms-diff-body]");
      if (drawer) {
        drawer.querySelectorAll("[data-ms-dmode]").forEach(function (b) {
          b.classList.toggle("is-active", b.getAttribute("data-ms-dmode") === dmode);
        });
        drawer.querySelectorAll("[data-ms-dview]").forEach(function (v) {
          v.hidden = v.getAttribute("data-ms-dview") !== dmode;
        });
      }
      return;
    }
    var accSlot = el.getAttribute("data-ms-accept-slot");
    if (accSlot) { sendCardSync({ action: "accept_slot", slot: accSlot }); return; }
    var keepLoc = el.getAttribute("data-ms-keep-local");
    if (keepLoc) { sendCardSync({ action: "keep_local", slot: keepLoc }); return; }
    if (el.hasAttribute("data-ms-accept-clean")) { sendCardSync({ action: "accept_all_clean" }); return; }
    if (el.hasAttribute("data-ms-strip-llm")) { sendStructure({ op: "strip_llm_blockers" }); return; }
    if (el.hasAttribute("data-ms-compile")) { runCompile(); return; }
    if (el.hasAttribute("data-ms-export-gerby")) { if (texCtl) texCtl.runGerbyExport(); return; }

    if (el.hasAttribute("data-ms-open-new")) {
      var nd = document.getElementById("ms-new-dialog");
      if (nd && typeof nd.showModal === "function") nd.showModal();
      return;
    }
    if (el.hasAttribute("data-ms-open-format")) {
      var fd = document.getElementById("ms-format-dialog");
      if (fd && typeof fd.showModal === "function") fd.showModal();
      return;
    }
  });

  // Modal dialog buttons
  document.addEventListener("click", function (ev) {
    var t = ev.target;
    if (!t) return;
    var closeId = t.getAttribute && t.getAttribute("data-ms-close-dialog");
    if (closeId) {
      var d = document.getElementById(closeId);
      if (d && d.open) d.close();
      return;
    }
    if (t.id === "ms-confirm-cancel" || t.id === "ms-confirm-stash" || t.id === "ms-confirm-delete") {
      var cd = document.getElementById("ms-confirm-dialog");
      var pend = ui.pendingConfirm;
      ui.pendingConfirm = null;
      if (cd && cd.open) cd.close();
      var fn = t.id === "ms-confirm-stash" ? (pend && pend.onStash) : (t.id === "ms-confirm-delete" ? (pend && pend.onDelete) : null);
      if (typeof fn === "function") fn();
    }
  });

  // Format form AJAX submission (updates preamble + partial seamlessly)
  var fmtForm = document.getElementById("ms-format-form");
  if (fmtForm) {
    fmtForm.addEventListener("submit", function (ev) {
      ev.preventDefault();
      var fd = new URLSearchParams(new FormData(fmtForm));
      fetch(fmtForm.getAttribute("action"), {
        method: "POST",
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          "Accept": "application/json",
          "X-Autocrank-Csrf": csrf()
        },
        body: fd.toString()
      }).then(function (r) { return r.json().then(function (b) { return { ok: r.ok && b && b.ok, body: b }; }); })
        .then(function (res) {
          var dlg = document.getElementById("ms-format-dialog");
          if (dlg && dlg.open) dlg.close();
          if (res.ok && res.body && res.body.partial) {
            applyPartial(res.body.partial, null);
            ackVersion();
            showToast("Paper formatting updated.", false);
          } else {
            showToast((res.body && res.body.error) || "Failed saving formatting", true);
          }
        }).catch(function (e) {
          showToast("Format save failed: " + (e.message || String(e)), true);
        });
    });
  }

  // Hotkeys: O toggles Editor / Outline; Escape clears active TeX block jump highlight.
  document.addEventListener("keydown", function (ev) {
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    if (isTypingEl(ev.target) || document.querySelector("dialog[open]")) return;
    if (ev.key === "Escape" && ui.view === "tex") {
      if (texCtl) texCtl.clearSourceJump();
      return;
    }
    if (ev.key === "o" || ev.key === "O") {
      if (ui.view === "paper") {
        ev.preventDefault();
        ui.compact = !ui.compact;
        try { sessionStorage.setItem("autocrank_ms_compact", ui.compact ? "1" : "0"); } catch (_) {}
        applyUiState();
      }
    }
  });

  // Shared bridge for sibling manuscript modules (slots & audits).
  window.autocrankManuscript = {
    cfg: msCfg,
    applyPartial: applyPartial,
    sendStructure: sendStructure,
    ackVersion: ackVersion,
    setRightTab: function (tab) { ui.rightTab = tab; applyUiState(); },
    refreshPartial: function () {
      if (typeof window.autocrankSoftRefreshManuscript === "function") {
        window.autocrankSoftRefreshManuscript();
      }
    }
  };

  // Soft-refresh hook invoked by nav.js when paper.tex / paper.toml / cards change externally on disk.
  window.autocrankSoftRefreshManuscript = function () {
    if (!document.getElementById("ms-shell") || !msCfg.slug || msCfg.staticExport) return false;
    if (window.AUTOCRANK_DIRTY || ui.rawEditing || document.querySelector("#ms-shell .is-editing")) {
      return false;
    }
    fetch("/manuscript/" + encodeURIComponent(msCfg.slug) + "/partial", {
      headers: { "Accept": "application/json" },
      cache: "no-store"
    })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (data && data.ok && data.partial) {
          applyPartial(data.partial, null);
        }
      })
      .catch(function () {});
    return true;
  };

  applyUiState();
  bindManuscriptEvents();
  if (texCtl) texCtl.watchLayoutForOverfull(shell);
})();
