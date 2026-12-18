(function () {
  var addDlg = document.getElementById("lib-add-dialog");
  var addClose = document.getElementById("lib-add-close");
  var editDlg = document.getElementById("lib-edit-dialog");
  var editClose = document.getElementById("lib-edit-close");
  var editCancel = document.getElementById("lib-edit-cancel");
  var editForm = document.getElementById("lib-edit-form");
  var editCit = document.getElementById("lib-edit-citation");
  var editWarn = document.getElementById("lib-edit-blast-warn");
  var editEx = document.getElementById("lib-edit-excerpt");
  var suspDlg = document.getElementById("lib-suspect-dialog");
  var suspClose = document.getElementById("lib-suspect-close");
  var suspCancel = document.getElementById("lib-suspect-cancel");
  var suspForm = document.getElementById("lib-suspect-form");
  var suspRef = document.getElementById("lib-suspect-ex-ref");
  var suspReason = document.getElementById("lib-suspect-reason");
  var errDlg = document.getElementById("lib-erratum-dialog");
  var errTitle = document.getElementById("lib-erratum-dialog-title");
  var errClose = document.getElementById("lib-erratum-close");
  var errCancel = document.getElementById("lib-erratum-cancel");
  var errForm = document.getElementById("lib-erratum-form");
  var errRef = document.getElementById("lib-erratum-ex-ref");
  var errAction = document.getElementById("lib-erratum-action");
  var errNote = document.getElementById("lib-erratum-note");
  var errSup = document.getElementById("lib-erratum-sup");
  var errClear = document.getElementById("lib-erratum-clear");
  var editOrigCit = "";
  var editDirect = 0;
  var editTotal = 0;

  function looksLikeBibtex(raw) {
    if (!raw) return false;
    var lines = String(raw).replace(/^\uFEFF/, "").split(/\r?\n/);
    for (var i = 0; i < lines.length; i++) {
      var t = lines[i].trim();
      if (!t || t.charAt(0) === "%") continue;
      return /^@\s*[A-Za-z]+\s*[{(]/.test(t);
    }
    return false;
  }

  function activateAddTab(name) {
    if (!addDlg) return;
    addDlg.querySelectorAll("[data-lib-add-tab]").forEach(function (b) {
      var on = b.getAttribute("data-lib-add-tab") === name;
      b.classList.toggle("active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    addDlg.querySelectorAll("[data-lib-add-panel]").forEach(function (p) {
      var on = p.getAttribute("data-lib-add-panel") === name;
      p.hidden = !on;
      if (on) {
        var first = p.querySelector("input[type='text'], textarea");
        if (first) setTimeout(function () { try { first.focus(); } catch (_) {} }, 0);
      }
    });
  }

  function updateEditBlastWarn() {
    if (!editWarn || !editCit) return;
    var changed = editCit.value.trim() !== editOrigCit.trim();
    if (changed && editTotal > 0) {
      editWarn.textContent = "Changing citation recomputes Merkle hashes and can stale receipts on "
        + editTotal + " active card(s) (" + editDirect + " direct).";
      editWarn.hidden = false;
    } else {
      editWarn.textContent = "";
      editWarn.hidden = true;
    }
  }

  if (addDlg) {
    if (addClose) addClose.addEventListener("click", function () { addDlg.close(); });
    addDlg.addEventListener("click", function (ev) { if (ev.target === addDlg) addDlg.close(); });
    addDlg.querySelectorAll("[data-lib-add-tab]").forEach(function (t) {
      t.addEventListener("click", function () {
        activateAddTab(t.getAttribute("data-lib-add-tab") || "quick");
      });
    });
    var quickInput = document.getElementById("lib-add-quick-input");
    var bibArea = addDlg.querySelector('form[data-lib-add-panel="bibtex"] textarea[name="bibtex"]');
    if (quickInput && bibArea) {
      quickInput.addEventListener("paste", function (ev) {
        var cd = ev.clipboardData || window.clipboardData;
        var text = cd ? cd.getData("text/plain") : "";
        if (looksLikeBibtex(text)) {
          ev.preventDefault();
          bibArea.value = text.replace(/^\uFEFF/, "").trim();
          activateAddTab("bibtex");
        }
      });
    }
  }

  if (editDlg) {
    if (editClose) editClose.addEventListener("click", function () { editDlg.close(); });
    if (editCancel) editCancel.addEventListener("click", function () { editDlg.close(); });
    editDlg.addEventListener("click", function (ev) { if (ev.target === editDlg) editDlg.close(); });
    if (editCit) editCit.addEventListener("input", updateEditBlastWarn);
  }

  if (suspDlg) {
    if (suspClose) suspClose.addEventListener("click", function () { suspDlg.close(); });
    if (suspCancel) suspCancel.addEventListener("click", function () { suspDlg.close(); });
    suspDlg.addEventListener("click", function (ev) { if (ev.target === suspDlg) suspDlg.close(); });
  }

  if (errDlg) {
    if (errClose) errClose.addEventListener("click", function () { errDlg.close(); });
    if (errCancel) errCancel.addEventListener("click", function () { errDlg.close(); });
    errDlg.addEventListener("click", function (ev) { if (ev.target === errDlg) errDlg.close(); });
    if (errClear && errForm && errAction) {
      errClear.addEventListener("click", function () {
        var prevAction = errAction.value;
        var prevReq = errNote ? errNote.required : false;
        errAction.value = "clear";
        if (errNote) errNote.required = false;
        var cancelled = false;
        function onSub(ev) {
          if (ev.target === errForm && ev.defaultPrevented) cancelled = true;
        }
        document.addEventListener("submit", onSub);
        try {
          if (typeof errForm.requestSubmit === "function") errForm.requestSubmit();
          else errForm.submit();
        } finally {
          document.removeEventListener("submit", onSub);
          if (cancelled) {
            errAction.value = prevAction;
            if (errNote) errNote.required = prevReq;
          }
        }
      });
    }
  }

  document.addEventListener("click", function (ev) {
    var addBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-add-open]") : null;
    if (addBtn && addDlg) {
      activateAddTab("quick");
      if (typeof addDlg.showModal === "function") addDlg.showModal();
      var qi = document.getElementById("lib-add-quick-input");
      if (qi) setTimeout(function () { try { qi.focus(); } catch (_) {} }, 0);
      return;
    }
    var suspBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-suspect-open]") : null;
    if (suspBtn && suspDlg && suspForm) {
      var ssid = suspBtn.getAttribute("data-src-id") || "";
      var sex = suspBtn.getAttribute("data-ex-slug") || "";
      suspForm.action = "/library/" + encodeURIComponent(ssid) + "/e/" + encodeURIComponent(sex) + "/suspect";
      if (suspRef) suspRef.textContent = ssid + "#" + sex;
      if (suspReason) suspReason.value = "";
      if (typeof window.autocrankSyncLibraryThread === "function") {
        window.autocrankSyncLibraryThread();
      }
      if (typeof suspDlg.showModal === "function") suspDlg.showModal();
      if (suspReason) setTimeout(function () { try { suspReason.focus(); } catch (_) {} }, 0);
      return;
    }
    var errBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-erratum-open]") : null;
    if (errBtn && errDlg && errForm) {
      var esid = errBtn.getAttribute("data-src-id") || "";
      var eex = errBtn.getAttribute("data-ex-slug") || "";
      var hasErr = errBtn.getAttribute("data-erratum-has") === "1";
      errForm.action = "/library/" + encodeURIComponent(esid) + "/e/" + encodeURIComponent(eex) + "/erratum";
      if (errTitle) errTitle.textContent = hasErr ? "Edit confirmed erratum" : "Record confirmed erratum";
      if (errRef) errRef.textContent = esid + "#" + eex;
      if (errAction) errAction.value = "set";
      if (errNote) {
        errNote.required = true;
        errNote.value = errBtn.getAttribute("data-erratum-note") || "";
      }
      if (errSup) errSup.value = errBtn.getAttribute("data-erratum-sup") || "";
      if (errClear) errClear.hidden = !hasErr;
      if (typeof window.autocrankSyncLibraryThread === "function") {
        window.autocrankSyncLibraryThread();
      }
      if (typeof errDlg.showModal === "function") errDlg.showModal();
      if (errNote) setTimeout(function () { try { errNote.focus(); } catch (_) {} }, 0);
      return;
    }
    var editBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-edit-open]") : null;
    if (editBtn && editDlg && editForm) {
      var sid = editBtn.getAttribute("data-src-id") || "";
      editForm.action = "/library/" + encodeURIComponent(sid) + "/edit";
      var idEl = document.getElementById("lib-edit-src-id");
      if (idEl) idEl.textContent = sid;
      if (editEx) editEx.value = editBtn.getAttribute("data-src-excerpt") || "";
      editOrigCit = editBtn.getAttribute("data-src-citation") || "";
      editDirect = parseInt(editBtn.getAttribute("data-src-direct") || "0", 10) || 0;
      editTotal = parseInt(editBtn.getAttribute("data-src-total") || "0", 10) || 0;
      if (editCit) editCit.value = editOrigCit;
      var kEl = document.getElementById("lib-edit-kind");
      if (kEl) kEl.value = editBtn.getAttribute("data-src-kind") || "reference";
      var dEl = document.getElementById("lib-edit-doi");
      if (dEl) dEl.value = editBtn.getAttribute("data-src-doi") || "";
      var uEl = document.getElementById("lib-edit-url");
      if (uEl) uEl.value = editBtn.getAttribute("data-src-url") || "";
      var iEl = document.getElementById("lib-edit-identifier");
      if (iEl) iEl.value = editBtn.getAttribute("data-src-identifier") || "";
      var nEl = document.getElementById("lib-edit-note");
      if (nEl) nEl.value = editBtn.getAttribute("data-src-note") || "";
      updateEditBlastWarn();
      if (typeof window.autocrankSyncLibraryThread === "function") {
        window.autocrankSyncLibraryThread();
      }
      if (typeof editDlg.showModal === "function") editDlg.showModal();
      if (editCit) setTimeout(function () { try { editCit.focus(); } catch (_) {} }, 0);
    }
  });

  if (editForm) {
    editForm.addEventListener("submit", function (ev) {
      if (ev.defaultPrevented) return;
      if (editCit && editTotal > 0 && editCit.value.trim() !== editOrigCit.trim()) {
        if (!confirm("Changing citation recomputes Merkle hashes and can stale receipts on "
          + editTotal + " active card(s) (" + editDirect + " direct). Continue?")) {
          ev.preventDefault();
          ev.stopImmediatePropagation();
        }
      }
    });
  }
})();

(function () {
  var tree = document.getElementById("lib-tree");
  var groupsWrap = document.getElementById("lib-tree-groups");
  var filterBtns = Array.from(document.querySelectorAll("[data-lib-filter]"));
  var curFilter = "all";
  var OPEN_KEY = "autocrank_lib_open";
  var FILTER_KEY = "autocrank_lib_filter";
  var SCROLL_KEY = "autocrank_lib_scroll";
  function saveTreeScroll() {
    if (!tree) return;
    try { sessionStorage.setItem(SCROLL_KEY, String(Math.round(tree.scrollTop))); } catch (_) {}
  }
  function restoreTreeScroll() {
    if (!tree) return;
    var raw = null;
    try { raw = sessionStorage.getItem(SCROLL_KEY); } catch (_) {}
    var saved = raw !== null ? parseInt(raw, 10) : NaN;
    if (!isNaN(saved) && saved >= 0) {
      tree.scrollTop = saved;
    }
    var act = tree.querySelector(".lib-ex-card.active, .lib-src-card.active");
    if (act) {
      var grp = act.closest("[data-lib-group]");
      var hidden = act.hidden || (grp && grp.hidden);
      if (!hidden) {
        var tRect = tree.getBoundingClientRect();
        var aRect = act.getBoundingClientRect();
        if (tRect.height > 0 && (aRect.top < tRect.top || aRect.bottom > tRect.bottom)) {
          try { act.scrollIntoView({ block: "nearest" }); } catch (_) {}
        }
      }
    }
    saveTreeScroll();
  }
  function readOpenMap() {
    try { return JSON.parse(sessionStorage.getItem(OPEN_KEY) || "{}") || {}; } catch (_) { return {}; }
  }
  function saveOpenMap(m) {
    try { sessionStorage.setItem(OPEN_KEY, JSON.stringify(m)); } catch (_) {}
  }
  function captureDomOpenMap() {
    var m = readOpenMap();
    if (!tree) return m;
    tree.querySelectorAll("[data-lib-toggle]").forEach(function (btn) {
      var sid = btn.getAttribute("data-lib-toggle");
      if (sid) m[sid] = btn.classList.contains("is-open");
    });
    return m;
  }
  function setGroupOpen(sid, open, persist) {
    if (!tree) return;
    var escSid = (window.CSS && typeof CSS.escape === "function")
      ? CSS.escape(sid)
      : String(sid).replace(/["\\]/g, "\\$&");
    var ch = tree.querySelector('[data-lib-children="' + escSid + '"]');
    var btn = tree.querySelector('[data-lib-toggle="' + escSid + '"]');
    if (ch) ch.classList.toggle("is-closed", !open);
    if (btn) {
      btn.classList.toggle("is-open", open);
      btn.setAttribute("aria-expanded", open ? "true" : "false");
    }
    if (persist) {
      var m = readOpenMap();
      m[sid] = open;
      saveOpenMap(m);
    }
  }
  function restoreGroupStates(openMap, forceOpenActive) {
    if (!tree) return;
    tree.querySelectorAll("[data-lib-group]").forEach(function (g) {
      var sid = g.getAttribute("data-lib-group");
      var hasAct = !!g.querySelector(".active");
      if (typeof openMap[sid] === "boolean") {
        if (!forceOpenActive || !hasAct) {
          setGroupOpen(sid, openMap[sid], false);
        }
      }
    });
  }
  restoreGroupStates(readOpenMap(), true);
  if (tree) {
    tree.addEventListener("click", function (ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-toggle]") : null;
      if (!btn || !tree.contains(btn)) return;
      ev.preventDefault();
      ev.stopPropagation();
      var sid = btn.getAttribute("data-lib-toggle");
      var isOpen = btn.classList.contains("is-open");
      setGroupOpen(sid, !isOpen, true);
    });
  }
  function applyLibFilter(f, persist) {
    document.documentElement.removeAttribute("data-boot-lib-filter");
    document.documentElement.removeAttribute("data-boot-lib-msg");
    curFilter = f;
    if (persist !== false) {
      try { sessionStorage.setItem(FILTER_KEY, f); } catch (_) {}
    }
    filterBtns.forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-lib-filter") === f);
    });
    if (!tree) return;
    var visibleGroups = 0;
    tree.querySelectorAll("[data-lib-group]").forEach(function (g) {
      var sid = g.getAttribute("data-lib-group");
      var exs = Array.from(g.querySelectorAll("[data-lib-ex]"));
      if (f === "all") {
        g.hidden = false;
        exs.forEach(function (e) { e.hidden = false; });
        visibleGroups++;
        return;
      }
      var matched = 0;
      exs.forEach(function (e) {
        var ok = e.getAttribute("data-bucket") === f;
        e.hidden = !ok;
        if (ok) matched++;
      });
      g.hidden = matched === 0;
      if (matched > 0) {
        visibleGroups++;
        setGroupOpen(sid, true, false);
      }
    });
    var emptyMsg = document.getElementById("lib-filter-empty");
    if (emptyMsg) emptyMsg.hidden = visibleGroups > 0;
  }
  filterBtns.forEach(function (b) {
    b.addEventListener("click", function () {
      applyLibFilter(b.getAttribute("data-lib-filter") || "all", true);
    });
  });
  try {
    var savedFilter = sessionStorage.getItem(FILTER_KEY);
    if (savedFilter && savedFilter !== "all" && filterBtns.some(function (b) { return b.getAttribute("data-lib-filter") === savedFilter; })) {
      applyLibFilter(savedFilter, false);
      var activeCard = tree ? tree.querySelector(".lib-ex-card.active, .lib-src-card.active") : null;
      var activeGroup = activeCard ? activeCard.closest("[data-lib-group]") : null;
      var activeHidden = !!(activeCard && (activeCard.hidden || (activeGroup && activeGroup.hidden)));
      var anyVisible = tree ? !!tree.querySelector("[data-lib-group]:not([hidden])") : true;
      var justActed = /[?&]msg=/.test(location.search);
      if (!anyVisible || (activeHidden && !justActed)) {
        applyLibFilter("all", true);
      }
    }
  } catch (_) {}
  document.documentElement.removeAttribute("data-boot-lib-filter");
  document.documentElement.removeAttribute("data-boot-lib-msg");
  restoreTreeScroll();
  if (tree) {
    var scrollSaveRaf = 0;
    tree.addEventListener("scroll", function () {
      if (scrollSaveRaf) return;
      scrollSaveRaf = requestAnimationFrame(function () {
        scrollSaveRaf = 0;
        saveTreeScroll();
      });
    }, { passive: true });
    document.addEventListener("submit", function () {
      saveTreeScroll();
    });
    window.addEventListener("pagehide", saveTreeScroll);
  }
  window.autocrankSetLibActive = function (sid, ex, opts) {
    if (!tree) return;
    var preserve = !!(opts && opts.preserveScroll);
    tree.querySelectorAll(".lib-src-card.active, .lib-ex-card.active").forEach(function (el) {
      el.classList.remove("active");
    });
    if (!sid) return;
    if (!preserve) {
      setGroupOpen(sid, true, false);
    }
    var target = null;
    if (ex) {
      tree.querySelectorAll(".lib-ex-card[data-lib-source]").forEach(function (el) {
        if (el.getAttribute("data-lib-source") === sid && el.getAttribute("data-lib-excerpt") === ex) {
          target = el;
        }
      });
    } else {
      tree.querySelectorAll(".lib-src-card[data-lib-source]").forEach(function (el) {
        if (el.getAttribute("data-lib-source") === sid) target = el;
      });
    }
    if (target) {
      if (!preserve) {
        var targetGroup = target.closest("[data-lib-group]");
        if (target.hidden || (targetGroup && targetGroup.hidden)) {
          applyLibFilter("all", true);
          setGroupOpen(sid, true, false);
        }
      }
      target.classList.add("active");
      if (!preserve) {
        try { target.scrollIntoView({ block: "nearest" }); } catch (_) {}
      }
    }
  };
  window.autocrankRefreshLibTree = function (treeHtml, srcCount, exCount, activeSrc, activeEx, opts) {
    if (!tree || !groupsWrap || typeof treeHtml !== "string") return;
    var preserve = !!(opts && opts.preserveScroll);
    var prevScroll = tree.scrollTop;
    var domOpenMap = captureDomOpenMap();
    groupsWrap.innerHTML = treeHtml;
    var titleEl = document.querySelector(".lib-rail-title");
    if (titleEl && typeof srcCount === "number" && typeof exCount === "number") {
      titleEl.textContent = "Library (" + srcCount + " \u00b7 " + exCount + " ex)";
      titleEl.title = "Library (" + srcCount + " sources \u00b7 " + exCount + " excerpts)";
    }
    restoreGroupStates(domOpenMap, !preserve);
    if (curFilter && curFilter !== "all") {
      applyLibFilter(curFilter, false);
    }
    window.autocrankSetLibActive(activeSrc, activeEx, opts);
    tree.scrollTop = prevScroll;
    saveTreeScroll();
  };
})();

(function () {
  var stage = document.getElementById("lib-pdf-stage");
  if (!stage || stage.getAttribute("data-pdf-ready") !== "0") return;
  var frame = stage.querySelector("iframe.pdf-frame.is-active");
  if (!frame) {
    stage.removeAttribute("data-pdf-ready");
    return;
  }
  var gen = (stage.__pdfRevealGen || 0) + 1;
  stage.__pdfRevealGen = gen;
  var revealed = false;
  function reveal() {
    if (revealed) return;
    revealed = true;
    if (stage.__pdfRevealGen !== gen) return;
    if (stage.getAttribute("data-pdf-ready") === "0") {
      stage.setAttribute("data-pdf-ready", "1");
    }
  }
  if (typeof frame.__autocrankPdfLoadedAt === "number") {
    var rem = Math.max(0, 70 - (Date.now() - frame.__autocrankPdfLoadedAt));
    if (rem === 0) reveal();
    else setTimeout(reveal, rem);
  } else {
    frame.addEventListener("load", function () {
      setTimeout(reveal, 70);
    }, { once: true });
    setTimeout(reveal, 1200);
  }
})();

(function () {
  var seg = document.getElementById("lib-right-seg");
  var stage = document.getElementById("lib-pdf-stage");
  var trPane = document.getElementById("lib-transcript-pane");
  var curMode = "pdf";

  function applyRightMode(mode) {
    if (!stage || !trPane) return;
    var hasTr = !!(seg && !seg.hidden && trPane.innerHTML.trim());
    var next = (mode === "transcript" && hasTr) ? "transcript" : "pdf";
    curMode = next;
    stage.hidden = (next === "transcript");
    trPane.hidden = (next !== "transcript");
    if (seg) {
      seg.querySelectorAll("[data-lib-right-mode]").forEach(function (b) {
        b.classList.toggle("active", b.getAttribute("data-lib-right-mode") === next);
      });
    }
    if (next === "transcript" && typeof window.renderAutocrankMath === "function") {
      window.renderAutocrankMath(trPane);
    }
  }

  if (seg) {
    seg.addEventListener("click", function (ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-right-mode]") : null;
      if (!btn || !seg.contains(btn)) return;
      applyRightMode(btn.getAttribute("data-lib-right-mode") || "pdf");
    });
  }

  window.autocrankSyncLibRightMode = function (hasTranscript, preserveMode) {
    if (seg) seg.hidden = !hasTranscript;
    if (!hasTranscript) {
      applyRightMode("pdf");
      return;
    }
    applyRightMode(preserveMode ? curMode : "pdf");
  };
})();
