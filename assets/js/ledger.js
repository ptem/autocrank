(function () {
  var rawEl = document.getElementById("conv-ledger-data");
  if (!rawEl) return;
  var DATA;
  try { DATA = JSON.parse(rawEl.textContent || "{}"); } catch (_) { return; }
  var items = DATA.items || [];
  var ambient = DATA.ambient || {};
  var threadSlug = DATA.thread_slug || "";
  var readOnly = !!DATA.read_only;

  var state = {
    selectedKey: null,
    query: "",
    facet: { kind: "all", value: null },
    groupBy: "scope",
    tab: items.length === 0 && !readOnly ? "new" : "details",
    editTarget: "effective",
    sliceOpen: false,
    armedAction: null,
    formula: ""
  };

  var esc = window.Autocrank.dom.esc;

  function totalUses(it) {
    return (it.cards ? it.cards.length : 0)
      + (it.excerpts ? it.excerpts.length : 0)
      + (it.used_by_conventions ? it.used_by_conventions.length : 0);
  }
  function substituteArgBullets(tex) {
    return String(tex || "").replace(/(\\[#\\]|##)|#[1-9]/g, function (m, keep) { return keep || "{\\bullet}"; });
  }
  function countMacroArity(exp) {
    var s = String(exp || ""), maxArg = 0;
    for (var i = 0; i < s.length; i++) {
      if (s.charAt(i) === "\\" && i + 1 < s.length) { i++; continue; }
      if (s.charAt(i) === "#" && i + 1 < s.length) {
        if (s.charAt(i + 1) === "#") { i++; continue; }
        if (/[1-9]/.test(s.charAt(i + 1))) {
          var n = parseInt(s.charAt(i + 1), 10);
          if (n > maxArg) maxArg = n;
          i++;
        }
      }
    }
    return maxArg;
  }
  function hasFlagged(it) {
    return (it.excerpts || []).some(function (e) { return e.status_tone === "err" || e.status_tone === "warn"; });
  }
  function findItem(key) {
    for (var i = 0; i < items.length; i++) if (items[i].key === key) return items[i];
    return null;
  }
  function curItem() { return findItem(state.selectedKey) || items[0] || null; }

  function parseHashKey() {
    var h = (location.hash || "").replace(/^#/, "");
    if (!h) return null;
    try {
      if (h.indexOf("shared-conv-") === 0) return decodeURIComponent(h.slice(12));
      if (h.indexOf("conv-") === 0) return decodeURIComponent(h.slice(5));
    } catch (_) {
      return null;
    }
    return null;
  }

  function orderedDefaults() {
    var loc = items.filter(function (i) { return i.scope !== "shared"; });
    var sh = items.filter(function (i) { return i.scope === "shared"; });
    return loc.concat(sh);
  }

  function originMount(it) {
    var o = (it && it.origin || "").trim();
    if (o.charAt(0) !== "@") return "";
    var slash = o.indexOf("/");
    return slash > 1 ? o.slice(1, slash) : "";
  }

  function spoolHrefForMount(mount) {
    var found = (DATA.spools || []).find(function (s) { return s.id === mount; });
    if (found && found.href) return found.href;
    return "/library/spools?mount=" + encodeURIComponent(mount) + "&t=" + encodeURIComponent(threadSlug);
  }

  function initSelection() {
    var qs = new URLSearchParams(location.search || "");
    var srcQ = qs.get("source");
    if (srcQ && (DATA.sources || []).some(function (s) { return s.id === srcQ; })) {
      state.facet = { kind: "source", value: srcQ };
    }
    var spQ = qs.get("spool");
    if (spQ && (DATA.spools || []).some(function (s) { return s.id === spQ; })) {
      state.facet = { kind: "spool", value: spQ };
    }
    var pool = state.facet.kind === "all" ? orderedDefaults() : filteredItems();
    var hk = parseHashKey();
    if (hk && findItem(hk)) {
      state.selectedKey = hk;
      state.tab = "details";
    } else {
      state.selectedKey = pool.length ? pool[0].key : null;
    }
    var tabQ = (qs.get("tab") || "").toLowerCase();
    var rawHash = (location.hash || "").replace(/^#/, "").toLowerCase();
    if ((tabQ === "setup" || rawHash === "setup") && !readOnly) {
      state.tab = "setup";
      var scEl = document.getElementById("conv-setup-scope");
      if (scEl) {
        var hasThread = !!((ambient.thread_assumptions || "").trim()) || Object.keys(ambient.thread_defaults || {}).length > 0;
        var hasRoot = !!((ambient.root_assumptions || "").trim()) || Object.keys(ambient.root_defaults || {}).length > 0;
        scEl.value = (!hasThread && hasRoot) ? "shared" : "thread";
      }
    } else if (tabQ === "conflicts" && (ambient.conflicts || []).length) {
      state.tab = "conflicts";
    } else if (tabQ === "macros") {
      state.tab = "macros";
    } else if (tabQ === "new" && !readOnly) {
      state.tab = "new";
    }
  }

  function filteredItems() {
    var q = state.query.trim().toLowerCase();
    var f = state.facet;
    return items.filter(function (it) {
      if (f.kind === "scope") {
        if (f.value === "shared" && it.scope !== "shared") return false;
        if (f.value === "thread" && it.scope === "shared") return false;
      } else if (f.kind === "source") {
        if (f.value === "__freeform__") {
          if (!it.source_notation_tex || (it.excerpts && it.excerpts.length > 0)) return false;
        } else {
          var matched = (it.excerpts || []).some(function (e) { return e.source_id === f.value; });
          if (!matched) return false;
        }
      } else if (f.kind === "spool") {
        if (originMount(it) !== f.value) return false;
      } else if (f.kind === "thread") {
        var inThread = (it.cards || []).some(function (c) { return c.thread === f.value; });
        if (!inThread) return false;
      } else if (f.kind === "hygiene") {
        if (f.value === "override" && it.scope !== "override") return false;
        if (f.value === "unused" && totalUses(it) > 0) return false;
        if (f.value === "macros" && !it.macro_cmd) return false;
        if (f.value === "flagged" && !hasFlagged(it)) return false;
      }
      if (!q) return true;
      var parts = [
        it.key, it.symbol_tex, it.definition_tex, it.source_notation_tex || "",
        it.macro_cmd || "", it.macro_exp || "", it.expanded_tex || "", it.origin || ""
      ];
      (it.excerpts || []).forEach(function (e) { parts.push(e.source_id, e.source_title, e.title); });
      (it.cards || []).forEach(function (c) { parts.push(c.thread, c.id, c.title); });
      return parts.join(" ").toLowerCase().indexOf(q) !== -1;
    });
  }

  function visibleKeys() {
    var root = document.getElementById("conv-index-root");
    if (!root) return [];
    return Array.prototype.map.call(root.querySelectorAll(".conv-entry[data-conv-key]:not([hidden])"), function (el) {
      return el.getAttribute("data-conv-key");
    });
  }

  function renderMath(el, extraMacros) {
    if (!el || typeof window.Autocrank.renderMath !== "function") return;
    window.Autocrank.renderMath(el, extraMacros);
  }

  function sliceLabel() {
    var f = state.facet;
    if (f.kind === "all") return "Filter: All";
    if (f.kind === "scope") return f.value === "shared" ? "Scope: Shared" : "Scope: Thread-local";
    if (f.kind === "source") {
      if (f.value === "__freeform__") return "Source: Unlinked notes";
      var found = (DATA.sources || []).find(function (s) { return s.id === f.value; });
      return "Source: " + (found ? found.title : f.value);
    }
    if (f.kind === "spool") return "Spool: @" + f.value;
    if (f.kind === "thread") return "Thread: " + f.value;
    var map = { override: "Overrides", unused: "Unused", macros: "KaTeX macros", flagged: "Flagged excerpts" };
    return "Filter: " + (map[f.value] || f.value);
  }

  function renderSliceMenu() {
    var menu = document.getElementById("conv-slice-menu");
    if (!menu) return;
    var f = state.facet;
    var srcs = (DATA.sources || []).map(function (s) {
      var n = items.filter(function (it) {
        return (it.excerpts || []).some(function (e) { return e.source_id === s.id; });
      }).length;
      return { id: s.id, title: s.title, count: n };
    });
    var spools = (DATA.spools || []).map(function (s) {
      var n = items.filter(function (it) { return originMount(it) === s.id; }).length;
      return { id: s.id, title: s.title, count: n };
    });
    var freeformN = items.filter(function (it) {
      return it.source_notation_tex && !(it.excerpts && it.excerpts.length);
    }).length;
    var threads = (DATA.threads || []).map(function (t) {
      var n = items.filter(function (it) {
        return (it.cards || []).some(function (c) { return c.thread === t; });
      }).length;
      return { slug: t, count: n };
    });
    var shN = items.filter(function (x) { return x.scope === "shared"; }).length;
    var thN = items.filter(function (x) { return x.scope !== "shared"; }).length;
    var ovN = items.filter(function (x) { return x.scope === "override"; }).length;
    var unN = items.filter(function (x) { return totalUses(x) === 0; }).length;
    var mcN = items.filter(function (x) { return !!x.macro_cmd; }).length;
    var flN = items.filter(hasFlagged).length;

    function row(kind, val, labelHtml, count, tone) {
      var act = f.kind === kind && f.value === val ? " is-active" : "";
      var valAttr = val === null ? "" : esc(val);
      var cntCls = tone ? (" " + tone) : "";
      return '<button type="button" class="conv-facet-row' + act + '" data-fkind="' + kind + '" data-fval="' + valAttr + '">' +
        '<span class="conv-facet-lbl">' + labelHtml + '</span>' +
        '<span class="conv-facet-cnt' + cntCls + '">' + count + '</span></button>';
    }

    var html = '<div class="conv-facet-group"><div class="conv-facet-head">Scope</div>' +
      row("all", null, "All", items.length, "") +
      row("scope", "shared", "Shared (conventions.toml)", shN, "") +
      row("scope", "thread", "Thread-local (" + esc(threadSlug) + ")", thN, "") +
      '</div>';

    if (spools.length) {
      html += '<div class="conv-facet-group"><div class="conv-facet-head">By spool</div>';
      spools.forEach(function (s) { html += row("spool", s.id, '<code>' + esc(s.title) + '</code>', s.count, ""); });
      html += '</div>';
    }

    if (srcs.length || freeformN) {
      html += '<div class="conv-facet-group"><div class="conv-facet-head">By source</div>';
      srcs.forEach(function (s) { html += row("source", s.id, esc(s.title), s.count, ""); });
      if (freeformN) html += row("source", "__freeform__", "Other cited sources (unlinked)", freeformN, "");
      html += '</div>';
    }

    if (threads.length) {
      html += '<div class="conv-facet-group"><div class="conv-facet-head">Used in thread</div>';
      threads.forEach(function (t) { html += row("thread", t.slug, '<code>' + esc(t.slug) + '</code>', t.count, ""); });
      html += '</div>';
    }

    html += '<div class="conv-facet-group"><div class="conv-facet-head">Status</div>' +
      row("hygiene", "override", "Overrides", ovN, ovN ? "warn" : "") +
      row("hygiene", "unused", "Unused", unN, "") +
      row("hygiene", "macros", "KaTeX macros", mcN, mcN ? "link" : "") +
      row("hygiene", "flagged", "Flagged excerpts", flN, flN ? "err" : "") +
      '</div>';

    menu.innerHTML = html;
    menu.querySelectorAll(".conv-facet-row").forEach(function (b) {
      b.addEventListener("click", function () {
        var k = b.getAttribute("data-fkind");
        var v = b.getAttribute("data-fval");
        setFacet(k, k === "all" ? null : v);
      });
    });
  }

  function renderEntryRow(it, rosettaPromoted, emittedIds) {
    var cur = curItem();
    var isSel = cur && it.key === cur.key && state.tab !== "new";
    var cls = "conv-entry" + (isSel ? " is-selected" : "") + (it.scope === "override" ? " is-override" : "");
    var macroHtml = it.macro_cmd ? '<span class="conv-entry-macro">' + esc(it.macro_cmd) + '</span>' : "";
    var showLocalPill = !(state.groupBy === "scope" && state.facet.kind === "all" && !state.query);
    var scopeCue = it.scope === "override"
      ? '<span class="conv-entry-ovr">override</span>'
      : (it.scope === "thread" && showLocalPill)
        ? '<span class="conv-entry-local">local</span>'
        : "";
    var oMount = originMount(it);
    var originCue = oMount ? '<span class="conv-entry-origin">from @' + esc(oMount) + '</span>' : "";

    var flagCode = "", flagTone = "";
    (it.excerpts || []).forEach(function (e) {
      if (e.status_tone === "err" && flagTone !== "err") { flagCode = e.status_code; flagTone = "err"; }
      else if (e.status_tone === "warn" && !flagCode) { flagCode = e.status_code; flagTone = "warn"; }
    });
    var flagHtml = flagCode ? '<span class="conv-flag ' + flagTone + '">' + esc(flagCode) + '</span>' : "";

    var uses = totalUses(it);
    var macroRefs = it.used_by_conventions || [];
    var usageTxt;
    if (state.facet.kind === "thread") {
      var tn = (it.cards || []).filter(function (c) { return c.thread === state.facet.value; }).length;
      usageTxt = tn + " in " + state.facet.value;
    } else if (uses === 0) {
      usageTxt = "unused";
    } else if ((!it.cards || !it.cards.length) && (!it.excerpts || !it.excerpts.length)) {
      usageTxt = macroRefs.length === 1 ? ("via " + macroRefs[0]) : ("in " + macroRefs.length + " macros");
    } else if (!it.excerpts || !it.excerpts.length) {
      usageTxt = it.cards.length + (it.cards.length === 1 ? " card" : " cards");
    } else if (!it.cards || !it.cards.length) {
      usageTxt = it.excerpts.length + (it.excerpts.length === 1 ? " excerpt" : " excerpts");
    } else {
      usageTxt = it.cards.length + (it.cards.length === 1 ? " card" : " cards") + " · " + it.excerpts.length + (it.excerpts.length === 1 ? " excerpt" : " excerpts");
    }
    var usageHtml = '<div class="conv-entry-usage' + (uses === 0 ? " is-unused" : "") + '">' + flagHtml + '<span>' + esc(usageTxt) + '</span></div>';

    var expRowHtml = it.expanded_tex
      ? '<div class="conv-entry-exp subtle">$' + esc(substituteArgBullets(it.expanded_tex)) + '$</div>'
      : "";
    var bodyHtml;
    if (rosettaPromoted && it.source_notation_html) {
      bodyHtml =
        '<div class="conv-entry-top">' +
          '<div class="conv-rosetta-line is-promoted">' + it.source_notation_html + '</div>' +
          usageHtml +
        '</div>' +
        '<div class="conv-entry-def is-secondary">' + it.definition_html + '</div>' + expRowHtml;
    } else {
      bodyHtml =
        '<div class="conv-entry-top">' +
          '<div class="conv-entry-def">' + it.definition_html + '</div>' +
          usageHtml +
        '</div>' + expRowHtml +
        (it.source_notation_html ? '<div class="conv-rosetta-line">' + it.source_notation_html + '</div>' : "");
    }

    var idAttr = "";
    if (!emittedIds || !emittedIds[it.anchor]) {
      if (emittedIds) emittedIds[it.anchor] = true;
      idAttr = ' id="' + esc(it.anchor) + '"';
    }

    return '<div' + idAttr + ' class="' + cls + '" data-conv-key="' + esc(it.key) + '" role="button" tabindex="0">' +
      '<div class="conv-entry-gutter">' +
        '<div class="conv-entry-sym">' + it.symbol_html + '</div>' +
        '<div class="conv-entry-meta"><span class="conv-entry-key">' + esc(it.key) + '</span>' + macroHtml + scopeCue + originCue + '</div>' +
      '</div>' +
      '<div class="conv-entry-body">' + bodyHtml + '</div>' +
    '</div>';
  }

  var renderedBaseKey = null;
  function indexBaseKey() { return state.facet.kind + ":" + String(state.facet.value || "") + "|" + state.groupBy; }

  function syncSelectedRow() {
    var root = document.getElementById("conv-index-root");
    if (!root) return;
    var cur = curItem(), targetKey = (cur && state.tab !== "new") ? cur.key : null;
    root.querySelectorAll(".conv-entry.is-selected").forEach(function (el) {
      if (el.getAttribute("data-conv-key") !== targetKey) el.classList.remove("is-selected");
    });
    if (targetKey) {
      root.querySelectorAll('.conv-entry[data-conv-key="' + CSS.escape(targetKey) + '"]').forEach(function (el) {
        el.classList.add("is-selected");
        if (el.dataset && el.dataset.acMathDone !== "1") { el.dataset.acMathDone = "1"; renderMath(el); }
      });
    }
  }

  function filterIndexInPlace() {
    var root = document.getElementById("conv-index-root");
    if (!root || !items.length || renderedBaseKey !== indexBaseKey()) { renderIndex(); return; }
    var visibleSet = Object.create(null), list = filteredItems(), newlyShown = [];
    for (var i = 0; i < list.length; i++) visibleSet[list[i].key] = true;
    root.querySelectorAll(".conv-entry[data-conv-key]").forEach(function (el) {
      var show = !!visibleSet[el.getAttribute("data-conv-key")];
      el.hidden = !show;
      if (show && el.dataset && el.dataset.acMathDone !== "1") newlyShown.push(el);
    });
    if (newlyShown.length && typeof window.Autocrank.renderMathLazy === "function") {
      var sc = document.getElementById("conv-index-scroll") || root.closest(".conv-index-scroll") || root;
      window.Autocrank.renderMathLazy(sc, newlyShown, { eagerMargin: 400, onTypeset: scheduleGutterSync });
    }
    root.querySelectorAll("section.conv-group").forEach(function (sec) { sec.hidden = !sec.querySelector(".conv-entry[data-conv-key]:not([hidden])"); });
    var emptyEl = root.querySelector(".conv-empty-slice");
    if (!list.length) {
      if (!emptyEl) { emptyEl = document.createElement("div"); emptyEl.className = "conv-empty-slice"; emptyEl.textContent = "No conventions match the current filter."; root.appendChild(emptyEl); }
      emptyEl.hidden = false;
    } else if (emptyEl) emptyEl.hidden = true;
  }

  function renderAmbientBoxHtml() {
    var hasSa = !!(ambient.effective_assumptions_html && ambient.effective_assumptions_html.trim());
    var defs = ambient.effective_defaults || {};
    var defKeys = Object.keys(defs);
    if (!hasSa && !defKeys.length) return "";
    var editBtn = readOnly ? "" : '<button type="button" class="btn ctrl-sm" id="conv-edit-setup-btn">Edit setup</button>';
    var saHtml = hasSa ? '<div class="conv-ambient-sa">' + ambient.effective_assumptions_html + '</div>' : "";
    var defsHtml = defKeys.length
      ? '<div class="conv-ambient-defs">' + defKeys.map(function (k) {
          return '<span class="conv-def-pair"><code>' + esc(k) + '</code> = <span>' + esc(defs[k]) + '</span></span>';
        }).join("") + '</div>'
      : "";
    return '<section class="conv-ambient-box" id="conv-ambient-box">' +
      '<div class="conv-ambient-head"><h2 title="Assumptions and defaults that apply to every card in this thread or workspace, such as all rings are commutative with 1 or which Frobenius convention you use. Included in card hashes and shown to referees.">Standing setup</h2>' + editBtn + '</div>' +
      saHtml + defsHtml + '</section>';
  }

  function wireAmbientButtons(root) {
    if (!root || readOnly) return;
    ["conv-edit-setup-btn", "conv-add-setup-btn", "conv-empty-setup"].forEach(function (id) {
      var b = root.querySelector("#" + id);
      if (b) b.addEventListener("click", openSetup);
    });
  }

  function renderIndex() {
    var root = document.getElementById("conv-index-root");
    if (!root) return;
    var ambHtml = renderAmbientBoxHtml();
    if (!items.length && !ambHtml) {
      renderedBaseKey = null;
      root.innerHTML = '<div class="conv-empty">' +
        '<div class="conv-empty-title">No conventions defined yet</div>' +
        '<p class="small muted">Shared notation lives in <code>conventions.toml</code> and thread-local overrides live in <code>threads/' + esc(threadSlug) + '/conventions.toml</code>.</p>' +
        (readOnly ? "" : '<div class="conv-empty-actions"><button type="button" class="btn primary ctrl-sm" id="conv-empty-add">+ Add first convention</button><button type="button" class="btn ctrl-sm" id="conv-empty-setup" title="Set assumptions and defaults that apply to every card in this thread or workspace. Included in card hashes and shown to referees.">+ Standing setup</button></div>') +
        '</div>';
      var emptyBtn = document.getElementById("conv-empty-add");
      if (emptyBtn) emptyBtn.addEventListener("click", openNew);
      wireAmbientButtons(root);
      return;
    }

    var savedQuery = state.query;
    state.query = "";
    var list = filteredItems();
    state.query = savedQuery;
    renderedBaseKey = indexBaseKey();
    var singlePaper = state.facet.kind === "source";
    var byPaper = singlePaper || state.groupBy === "source";
    var emittedIds = Object.create(null);
    var html = "";

    if (singlePaper) {
      var src = (DATA.sources || []).find(function (s) { return s.id === state.facet.value; });
      var title = src ? src.title : "Other cited papers (unlinked)";
      var sub = src
        ? "Conventions linked via library/excerpts/" + src.id + "/"
        : "Conventions carrying source_notation text without a linked Library excerpt.";
      html += '<div class="conv-index-head"><div><h1>' + esc(title) + '</h1><p class="small muted">' + esc(sub) + '</p></div>' +
        (src ? "<a class='btn btn-nav ctrl-sm' href='" + esc(src.href) + "'>Open in Library &rarr;</a>" : "") + '</div>';
      if (list.length) {
        html += '<div class="conv-group-list">' + list.map(function (it) { return renderEntryRow(it, true, emittedIds); }).join("") + '</div>';
      } else {
        html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
      }
    } else if (byPaper) {
      html += '<div class="conv-index-head"><div><h1>Conventions by source</h1><p class="small muted">Grouped by linked Library sources and spools.</p></div></div>';
      var seen = {};
      var secs = [];
      (DATA.spools || []).forEach(function (sp) {
        var rows = list.filter(function (it) { return originMount(it) === sp.id; });
        if (rows.length) {
          rows.forEach(function (r) { seen[r.key] = true; });
          secs.push({ title: "Spool " + sp.title, sub: rows.length + (rows.length === 1 ? " adopted symbol" : " adopted symbols"), href: sp.href, rows: rows });
        }
      });
      (DATA.sources || []).forEach(function (src) {
        var rows = list.filter(function (it) {
          return (it.excerpts || []).some(function (e) { return e.source_id === src.id; });
        });
        if (rows.length) {
          rows.forEach(function (r) { seen[r.key] = true; });
          secs.push({ title: src.title, sub: rows.length + (rows.length === 1 ? " linked excerpt" : " linked excerpts"), href: src.href, rows: rows });
        }
      });
      var freeform = list.filter(function (it) { return !seen[it.key] && it.source_notation_html; });
      if (freeform.length) secs.push({ title: "Other cited sources (unlinked)", sub: freeform.length + (freeform.length === 1 ? " entry" : " entries"), href: null, rows: freeform });
      var nativeOnly = list.filter(function (it) { return !seen[it.key] && !it.source_notation_html; });
      if (nativeOnly.length) secs.push({ title: "Workspace-native", sub: nativeOnly.length + (nativeOnly.length === 1 ? " entry" : " entries"), href: null, rows: nativeOnly });

      if (!secs.length) {
        html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
      } else {
        secs.forEach(function (sec) {
          html += '<section class="conv-group">' +
            '<div class="conv-group-head"><h2>' + esc(sec.title) + '</h2>' +
            '<div class="conv-group-right"><span class="conv-group-path">' + esc(sec.sub) + '</span>' +
            (sec.href ? "<a class='conv-group-link' href='" + esc(sec.href) + "'>Library &rarr;</a>" : "") + '</div></div>' +
            '<div class="conv-group-list">' + sec.rows.map(function (it) { return renderEntryRow(it, true, emittedIds); }).join("") + '</div>' +
            '</section>';
        });
      }
    } else {
      var hTitle = "Index of notation";
      var hSub = 'Effective vocabulary for <code>' + esc(threadSlug) + '</code>. Thread overrides supersede <code>conventions.toml</code>.';
      if (state.facet.kind === "scope") {
        hTitle = state.facet.value === "shared" ? "Workspace shared" : "Thread-local (" + threadSlug + ")";
        hSub = state.facet.value === "shared" ? "<code>conventions.toml</code>" : "<code>threads/" + esc(threadSlug) + "/conventions.toml</code>";
      } else if (state.facet.kind === "spool") {
        var spInfo = (DATA.spools || []).find(function (s) { return s.id === state.facet.value; });
        hTitle = "Adopted from @" + state.facet.value;
        hSub = list.length + (list.length === 1 ? " symbol" : " symbols") + " adopted from spool <code>@" + esc(state.facet.value) + "</code>." +
          (spInfo ? ' <a href="' + esc(spInfo.href) + '">Open in Spools &rarr;</a>' : "");
      } else if (state.facet.kind === "thread") {
        hTitle = "Used in " + state.facet.value;
        hSub = list.length + (list.length === 1 ? " convention" : " conventions") + " referenced by cards in <code>" + esc(state.facet.value) + "</code>.";
      } else if (state.facet.kind === "hygiene") {
        var m = {
          override: ["Shadowed overrides", "Superseding <code>conventions.toml</code> in <code>" + esc(threadSlug) + "</code>."],
          unused: ["Unused conventions", "Not referenced by any card or Library excerpt."],
          macros: ["Conventions with KaTeX macros", "Active custom commands loaded across cards and manuscripts."],
          flagged: ["Flagged excerpts", "Review upstream excerpt status in Library."]
        }[state.facet.value] || ["Filtered conventions", ""];
        hTitle = m[0];
        hSub = m[1];
      }

      var addSetupBtn = (!readOnly && !ambHtml && state.facet.kind === "all")
        ? '<button type="button" class="btn ctrl-sm" id="conv-add-setup-btn" title="Set assumptions and defaults that apply to every card in this thread or workspace. Included in card hashes and shown to referees.">+ Standing setup</button>'
        : "";
      html += '<div class="conv-index-head"><div><h1>' + esc(hTitle) + '</h1><p class="small muted">' + hSub + '</p></div>' + addSetupBtn + '</div>';
      if (state.facet.kind === "all" && ambHtml) html += ambHtml;
      if (!list.length) {
        if (state.facet.kind !== "all" || !ambHtml) {
          html += '<div class="conv-empty-slice">No conventions match the current filter.</div>';
        }
      } else if (state.facet.kind === "all") {
        var loc = list.filter(function (x) { return x.scope !== "shared"; });
        var sh = list.filter(function (x) { return x.scope === "shared"; });
        if (loc.length) {
          html += '<section class="conv-group"><div class="conv-group-head"><h2>Thread-local &amp; overrides</h2><span class="conv-group-path">threads/' + esc(threadSlug) + '/conventions.toml</span></div>' +
            '<div class="conv-group-list">' + loc.map(function (it) { return renderEntryRow(it, false, emittedIds); }).join("") + '</div></section>';
        }
        if (sh.length) {
          html += '<section class="conv-group"><div class="conv-group-head"><h2>Workspace shared</h2><span class="conv-group-path">conventions.toml</span></div>' +
            '<div class="conv-group-list">' + sh.map(function (it) { return renderEntryRow(it, false, emittedIds); }).join("") + '</div></section>';
        }
      } else {
        html += '<div class="conv-group-list">' + list.map(function (it) { return renderEntryRow(it, false, emittedIds); }).join("") + '</div>';
      }
    }

    root.innerHTML = html;
    root.dataset.gutterW = "0";
    wireAmbientButtons(root);
    var ambBox = root.querySelector("#conv-ambient-box");
    if (ambBox) renderMath(ambBox);
    var entries = root.querySelectorAll(".conv-entry[data-conv-key]");
    if (typeof window.Autocrank.renderMathLazy === "function" && entries.length > 16) {
      var sc = document.getElementById("conv-index-scroll") || root.closest(".conv-index-scroll") || root;
      window.Autocrank.renderMathLazy(sc, entries, { atTop: !parseHashKey(), eagerCount: 14, eagerMargin: 400, rootMargin: "450px 0px", onTypeset: scheduleGutterSync });
    } else {
      entries.forEach(function (el) { el.dataset.acMathDone = "1"; });
      renderMath(root);
    }
    scheduleGutterSync();
    entries.forEach(function (el) {
      el.addEventListener("click", function () { selectConv(el.getAttribute("data-conv-key"), true); });
      el.addEventListener("keydown", function (ev) { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); selectConv(el.getAttribute("data-conv-key"), true); } });
    });
    if (state.query && state.query.trim()) filterIndexInPlace();
  }

  function renderDetails() {
    var panel = document.getElementById("conv-details-panel");
    if (!panel) return;
    var cur = curItem();
    if (!cur) {
      panel.innerHTML = '<div class="conv-empty-slice">Select a convention to inspect details and references.</div>';
      return;
    }

    var scopeText = cur.scope === "shared"
      ? "conventions.toml"
      : cur.scope === "override"
        ? "overrides shared"
        : "threads/" + threadSlug + "/conventions.toml";

    var shadowHtml = "";
    if (cur.scope === "override" && cur.shadowed_shared) {
      var revArmed = state.armedAction === "revert:" + cur.key;
      shadowHtml = '<div class="conv-warn-strip">' +
        '<div class="conv-warn-title">Shadows shared conventions.toml</div>' +
        '<div class="conv-warn-body">' + cur.shadowed_shared.definition_html + '</div>' +
        (readOnly ? "" :
          '<div class="conv-warn-actions">' +
            '<button type="button" class="btn ctrl-sm" id="conv-edit-shared-btn">Edit shared</button>' +
            '<button type="button" class="btn btn-warn ctrl-sm" id="conv-revert-btn">' + (revArmed ? "Confirm revert" : "Revert to shared") + '</button>' +
          '</div>') +
        '</div>';
    }

    var srcHtml = cur.source_notation_html
      ? '<div class="conv-det-sec"><div class="conv-det-label">Source notation</div><div class="conv-det-src">' + cur.source_notation_html + '</div></div>'
      : "";
    var oMount = originMount(cur);
    var originHtml = cur.origin
      ? '<div class="conv-det-origin small muted">Adopted from <code>' + esc(cur.origin) + '</code>' +
        (oMount ? ' &middot; <a href="' + esc(spoolHrefForMount(oMount)) + '">Open @' + esc(oMount) + ' in Spools &rarr;</a>' : '') + '</div>'
      : "";
    var texExp = cur.tex || cur.macro_exp || "";
    var texLineHtml = texExp
      ? '<div class="conv-det-sec"><div class="conv-det-label">TeX expansion</div><div class="small mono"><code>' +
        esc((cur.macro_cmd ? cur.macro_cmd + " -> " : "") + texExp) + '</code></div></div>'
      : "";
    var expandedLineHtml = cur.expanded_tex
      ? '<div class="conv-det-sec"><div class="conv-det-label">Expanded notation</div><div class="conv-det-exp">$' +
        esc(cur.expanded_tex.replace(/(\\[#\\]|##)|#[1-9]/g, function (m, keep) { return keep || "{\\bullet}"; })) + '$</div><div class="xs mono muted"><code>' +
        esc(cur.expanded_tex) + '</code></div></div>'
      : "";
    var typstLineHtml = (cur.typst || cur.expanded_typst)
      ? '<div class="conv-det-sec"><div class="conv-det-label">Typst</div>' +
        (cur.typst ? '<div class="small mono"><code>' + esc(cur.typst) + '</code></div>' : "") +
        (cur.expanded_typst ? '<div class="xs mono muted">Expanded: <code>' + esc(cur.expanded_typst) + '</code></div>' : "") +
        '</div>'
      : "";

    var copyTexPayload = (cur.raw_symbol_tex && cur.raw_symbol_tex.trim()) ? cur.raw_symbol_tex : (texExp || cur.symbol_tex);
    var actionBtns =
      '<button type="button" class="btn ctrl-sm" id="conv-copy-tex">Copy TeX</button>' +
      '<button type="button" class="btn ctrl-sm" id="conv-copy-key">Copy key</button>';
    if (cur.macro_cmd && cur.macro_cmd !== copyTexPayload) {
      actionBtns += '<button type="button" class="btn ctrl-sm conv-mono" id="conv-copy-macro" title="Copy macro command ' + esc(cur.macro_cmd) + '">Copy ' + esc(cur.macro_cmd) + '</button>';
    }
    if (!readOnly && cur.scope === "shared") {
      actionBtns += '<button type="button" class="btn ctrl-sm" id="conv-override-btn">Override locally</button>';
    } else if (!readOnly && cur.scope === "thread") {
      actionBtns += '<button type="button" class="btn ctrl-sm" id="conv-promote-btn">Promote to shared</button>';
    }

    var localCards = (cur.cards || []).filter(function (c) { return c.thread === threadSlug; });
    var crossCards = (cur.cards || []).filter(function (c) { return c.thread !== threadSlug; });
    var excerpts = cur.excerpts || [];

    function cardLink(c, showThread) {
      return "<a class='conv-ref-row' href='" + esc(c.href) + "' data-card-modal='" + esc(c.thread + "/" + c.id) + "' title='Inspect card details (Ctrl/middle-click opens permalink)'>" +
        '<span class="conv-ref-top"><span class="conv-ref-kind">' + esc(c.kind) + (showThread ? " · " + esc(c.thread) : "") + '</span><span class="conv-ref-slug">' + esc(c.id) + '</span></span>' +
        '<span class="conv-ref-title">' + esc(c.title) + '</span></a>';
    }
    function exLink(e) {
      var code = e.status_code
        ? '<span class="conv-flag ' + esc(e.status_tone) + '">' + esc(e.status_code) + '</span>'
        : '<span class="conv-ref-kind">SRC</span>';
      return "<a class='conv-ref-row' href='" + esc(e.href) + "'>" +
        '<span class="conv-ref-top"><span class="conv-ref-kind">' + esc(e.source_id) + '</span>' + code + '</span>' +
        '<span class="conv-ref-title">' + esc(e.title) + '</span></a>';
    }

    var macroUsers = cur.used_by_conventions || [];
    var impactHtml = "";
    if (totalUses(cur) === 0) {
      var delArmed = state.armedAction === "delete:" + cur.key;
      impactHtml = '<div class="conv-unused-row"><span class="small muted">Unused across workspace.</span>' +
        (readOnly ? "" : '<button type="button" class="btn btn-danger ctrl-sm' + (delArmed ? " is-on" : "") + '" id="conv-del-btn">' + (delArmed ? "Confirm delete" : "Delete") + '</button>') +
        '</div>';
    } else {
      if (macroUsers.length) {
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">Referenced in expanded notation (' + macroUsers.length + ')</div>' +
          macroUsers.map(function (mk) {
            return '<button type="button" class="conv-ref-row conv-jump-macro" data-jump-key="' + esc(mk) + '"><span class="conv-ref-top"><span class="conv-ref-kind">MACRO</span><span class="conv-ref-slug">' + esc(mk) + '</span></span></button>';
          }).join("") + '</div>';
      }
      if (localCards.length) {
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">' + esc(threadSlug) + ' cards (' + localCards.length + ')</div>' +
          localCards.map(function (c) { return cardLink(c, false); }).join("") + '</div>';
      }
      if (crossCards.length) {
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">Other threads (' + crossCards.length + ')</div>' +
          crossCards.map(function (c) { return cardLink(c, true); }).join("") + '</div>';
      }
      if (excerpts.length) {
        impactHtml += '<div class="conv-ref-group"><div class="conv-det-label">Library excerpts (' + excerpts.length + ')</div>' +
          excerpts.map(exLink).join("") + '</div>';
      }
    }

    panel.innerHTML =
      '<div class="conv-det-head">' +
        '<div class="conv-det-sym" data-ac-notation-fixed="compact">' + cur.symbol_html + '</div>' +
        '<div class="conv-det-meta"><code>' + esc(cur.key) + '</code> &middot; <span>' + esc(scopeText) + '</span></div>' +
      '</div>' +
      originHtml +
      '<div class="conv-det-def">' + cur.definition_html + '</div>' +
      texLineHtml + expandedLineHtml + typstLineHtml + shadowHtml + srcHtml +
      '<div class="conv-det-actions">' + actionBtns + '</div>' +
      '<div class="conv-det-sec conv-det-impact">' + impactHtml + '</div>';

    renderMath(panel);
    panel.querySelectorAll(".conv-jump-macro[data-jump-key]").forEach(function (b) {
      b.addEventListener("click", function () { selectConv(b.getAttribute("data-jump-key"), true); });
    });

    var cpTex = document.getElementById("conv-copy-tex");
    if (cpTex) cpTex.addEventListener("click", function () { copyAutocrankRef(cpTex, copyTexPayload); });
    var cpKey = document.getElementById("conv-copy-key");
    if (cpKey) cpKey.addEventListener("click", function () { copyAutocrankRef(cpKey, 'conventions = ["' + cur.key + '"]'); });
    var cpMac = document.getElementById("conv-copy-macro");
    if (cpMac && cur.macro_cmd) cpMac.addEventListener("click", function () { copyAutocrankRef(cpMac, cur.macro_cmd); });

    var ovBtn = document.getElementById("conv-override-btn");
    if (ovBtn) ovBtn.addEventListener("click", function () { openEdit("new_override"); });
    var esBtn = document.getElementById("conv-edit-shared-btn");
    if (esBtn) esBtn.addEventListener("click", function () { openEdit("shadowed_shared"); });
    var prBtn = document.getElementById("conv-promote-btn");
    if (prBtn) prBtn.addEventListener("click", function () {
      var f = document.getElementById("conv-promote-form");
      var k = document.getElementById("conv-promote-key");
      if (f && k) { k.value = cur.key; window.Autocrank.clearAllDirtyScopes(); f.submit(); }
    });
    var revBtn = document.getElementById("conv-revert-btn");
    if (revBtn) revBtn.addEventListener("click", function () {
      var tok = "revert:" + cur.key;
      if (state.armedAction !== tok) { state.armedAction = tok; renderDetails(); return; }
      submitDelete("thread", cur.key);
    });
    var delBtn = document.getElementById("conv-del-btn");
    if (delBtn) delBtn.addEventListener("click", function () {
      var tok = "delete:" + cur.key;
      if (state.armedAction !== tok) { state.armedAction = tok; renderDetails(); return; }
      submitDelete(cur.scope === "shared" ? "shared" : "thread", cur.key);
    });
  }

  function submitDelete(scope, key) {
    var f = document.getElementById("conv-delete-form");
    var sc = document.getElementById("conv-del-scope");
    var k = document.getElementById("conv-del-key");
    if (f && sc && k) { sc.value = scope; k.value = key; window.Autocrank.clearAllDirtyScopes(); f.submit(); }
  }

  function parseMacroInput(raw) {
    var s = (raw || "").trim();
    var eq = s.indexOf("=");
    if (eq <= 0 || eq >= s.length - 1) return null;
    var k = s.slice(0, eq).trim();
    var v = s.slice(eq + 1).trim();
    if (!k || !v) return null;
    var out = {};
    out[k] = v;
    return out;
  }

  var pvSeq = 0;
  function updateFormPreview(symEl, defEl, macEl, expEl, outEl) {
    if (!outEl) return;
    var sym = (symEl && symEl.value || "").trim(), def = (defEl && defEl.value || "").trim();
    var expTex = (expEl && expEl.value || "").trim();
    var extra = parseMacroInput(macEl && macEl.value);
    var dispSym = sym;
    if (!dispSym && extra) {
      var mCmd = Object.keys(extra)[0];
      var mExp = extra[mCmd] || "";
      dispSym = "$" + substituteArgBullets(mExp) + "$";
    }
    if (!dispSym && !def && !expTex) { outEl.innerHTML = '<span class="muted">Type a macro, expanded TeX, or definition...</span>'; return; }
    var symHtml = dispSym ? ('<span class="conv-live-sym" data-ac-notation-fixed="compact">' + esc(dispSym).replace(/\r?\n/g, "<br>") + '</span> ') : "";
    var expPreviewHtml = expTex ? ('<div class="conv-live-exp small"><span class="muted">Expanded: </span>$' + esc(substituteArgBullets(expTex)) + '$</div>') : "";
    var fallback = function () { outEl.innerHTML = symHtml + esc(def) + expPreviewHtml; renderMath(outEl, extra); };
    if (readOnly || !def || typeof fetch !== "function" || !window.Autocrank.csrf) { fallback(); return; }
    var seq = ++pvSeq;
    window.Autocrank.dom.postForm("/t/" + encodeURIComponent(threadSlug) + "/api/preview-md", { raw_text: def })
      .then(function (res) {
        if (seq !== pvSeq) return;
        if (!res.ok) { fallback(); return; }
        outEl.innerHTML = symHtml + '<div class="conv-live-def">' + res.text + "</div>" + expPreviewHtml;
        renderMath(outEl, extra);
      }).catch(function () { if (seq === pvSeq) fallback(); });
  }

  function populateEditForm() {
    if (readOnly) return;
    var cur = curItem();
    if (!cur) return;
    var isNewOvr = state.editTarget === "new_override";
    var isSh = state.editTarget === "shadowed_shared" && cur.shadowed_shared;
    var src = isSh ? cur.shadowed_shared : cur;
    var targetScope = isNewOvr ? "thread" : (isSh || cur.scope === "shared" ? "shared" : "thread");
    var fileLbl = targetScope === "shared" ? "conventions.toml" : "threads/" + threadSlug + "/conventions.toml";

    var banner = document.getElementById("conv-edit-banner");
    if (banner) {
      if (isNewOvr) {
        banner.hidden = false;
        banner.innerHTML = '<div class="conv-warn-title">Creating thread override in ' + esc(threadSlug) + '</div><div class="conv-warn-body">Saves to <code>threads/' + esc(threadSlug) + '/conventions.toml</code> and shadows shared definition.</div>';
      } else if (isSh) {
        banner.hidden = false;
        banner.innerHTML = '<div class="conv-warn-title">Editing shared conventions.toml</div><div class="conv-warn-body">Currently shadowed by thread override in <code>' + esc(threadSlug) + '</code>.</div>';
      } else {
        banner.hidden = true;
        banner.innerHTML = "";
      }
    }

    document.getElementById("conv-edit-scope").value = targetScope;
    document.getElementById("conv-edit-key").value = cur.key;
    document.getElementById("conv-edit-key-label").textContent = cur.key;
    document.getElementById("conv-edit-file-label").textContent = fileLbl;
    var texHidden = document.getElementById("conv-edit-tex");
    var typstHidden = document.getElementById("conv-edit-typst");
    var expTypstHidden = document.getElementById("conv-edit-expanded-typst");
    var originHidden = document.getElementById("conv-edit-origin");
    var originRow = document.getElementById("conv-edit-origin-row");
    if (texHidden) texHidden.value = src.tex || "";
    if (typstHidden) typstHidden.value = src.typst || "";
    if (expTypstHidden) expTypstHidden.value = src.expanded_typst || "";
    if (originHidden) originHidden.value = src.origin || "";
    if (originRow) {
      if (src.origin) {
        originRow.hidden = false;
        originRow.innerHTML = 'Adopted from <code>' + esc(src.origin) + '</code> (preserved on save)';
      } else {
        originRow.hidden = true;
        originRow.textContent = "";
      }
    }
    var symEl = document.getElementById("conv-edit-symbol");
    var defEl = document.getElementById("conv-edit-def");
    var srcEl = document.getElementById("conv-edit-src");
    var macEl = document.getElementById("conv-edit-macro");
    var expEl = document.getElementById("conv-edit-expanded-tex");
    symEl.value = (src.raw_symbol_tex !== undefined && src.raw_symbol_tex !== null) ? src.raw_symbol_tex : (src.symbol_tex || "");
    symEl.setAttribute("placeholder", (!symEl.value && src.macro_cmd) ? ("Auto-rendered from " + src.macro_cmd + " (optional override)") : "$G$");
    defEl.value = src.definition_tex || "";
    srcEl.value = src.source_notation_tex || "";
    macEl.value = (src.macro_cmd && src.macro_exp) ? (src.macro_cmd + "=" + src.macro_exp) : "";
    if (expEl) expEl.value = src.expanded_tex || "";

    var subBtn = document.getElementById("conv-edit-submit");
    if (subBtn) subBtn.textContent = isNewOvr ? "Save override" : "Save";

    var leftSlot = document.getElementById("conv-edit-left-slot");
    if (leftSlot) {
      if (!isNewOvr && !isSh && totalUses(cur) === 0) {
        var delArmed = state.armedAction === "delete:" + cur.key;
        leftSlot.innerHTML = '<button type="button" class="btn btn-danger ctrl-sm' + (delArmed ? " is-on" : "") + '" id="conv-edit-del-btn">' + (delArmed ? "Confirm delete" : "Delete") + '</button>';
        var dbtn = document.getElementById("conv-edit-del-btn");
        if (dbtn) dbtn.addEventListener("click", function () {
          var tok = "delete:" + cur.key;
          if (state.armedAction !== tok) {
            state.armedAction = tok;
            dbtn.classList.add("is-on");
            dbtn.textContent = "Confirm delete";
            return;
          }
          submitDelete(cur.scope === "shared" ? "shared" : "thread", cur.key);
        });
      } else if (totalUses(cur) > 0) {
        var nUses = totalUses(cur);
        leftSlot.textContent = nUses + (nUses === 1 ? " active reference" : " active references");
      } else {
        leftSlot.textContent = "";
      }
    }

    if (formEditorScope) formEditorScope.syncAll();
    if (expTexEditorScope) expTexEditorScope.syncAll();
    updateFormPreview(symEl, defEl, macEl, expEl, document.getElementById("conv-edit-preview"));
  }

  var sandboxEditorScope = null;
  var formEditorScope = null;
  var expTexEditorScope = null;

  function renderMacrosPanel() {
    var panel = document.getElementById("conv-macros-panel");
    if (!panel) return;
    if (sandboxEditorScope) {
      sandboxEditorScope.destroy();
      sandboxEditorScope = null;
    }
    var withMac = items.filter(function (x) { return x.macro_cmd && x.macro_exp; });
    var isExpMode = document.documentElement.getAttribute("data-notation-mode") === "expanded";
    var preamble = withMac.map(function (x) {
      var body = (isExpMode && x.expanded_tex) ? x.expanded_tex : x.macro_exp;
      var maxArg = countMacroArity(body);
      var arity = maxArg > 0 ? ("[" + maxArg + "]") : "";
      return "\\newcommand{" + x.macro_cmd + "}" + arity + "{" + body + "} % " + x.key;
    }).join("\n");

    if (!state.formula && withMac.length) {
      state.formula = "$" + withMac.map(function (x) {
        var ar = countMacroArity(x.macro_exp);
        if (ar <= 0) return x.macro_cmd;
        var args = "";
        for (var ai = 0; ai < ar; ai++) args += "{\\bullet}";
        return x.macro_cmd + args;
      }).join(",\\; ") + "$";
    }

    var listHtml = withMac.length
      ? '<div class="conv-macro-list">' + withMac.map(function (it) {
          var activeBody = (isExpMode && it.expanded_tex) ? it.expanded_tex : it.macro_exp;
          var tip = it.macro_cmd + ' -> ' + activeBody;
          var expTag = it.expanded_tex ? ('<span class="xs muted"> · expanded</span>') : "";
          return '<button type="button" class="conv-macro-row" data-jump-key="' + esc(it.key) + '" title="' + esc(tip) + '">' +
            '<span class="conv-macro-left"><span class="conv-macro-sym" data-ac-notation-fixed="compact">' + it.symbol_html + '</span><code>' + esc(it.macro_cmd) + ' &rarr; ' + esc(activeBody) + '</code>' + expTag + '</span>' +
            '<span class="conv-macro-key">' + esc(it.key) + '</span></button>';
        }).join("") + '</div>'
      : '<div class="small muted">No KaTeX macros defined yet.</div>';

    panel.innerHTML =
      '<div class="conv-det-sec" style="border-top:0;padding-top:0">' +
        '<div class="conv-macro-head"><span class="conv-det-label" style="margin:0">Workspace KaTeX macros (' + withMac.length + (isExpMode ? " · expanded" : "") + ')</span>' +
        (withMac.length ? '<button type="button" class="btn ctrl-sm" id="conv-copy-preamble">Copy preamble</button>' : "") + '</div>' +
        listHtml +
        (preamble ? '<pre class="conv-preamble">' + esc(preamble) + '</pre>' : "") +
      '</div>' +
      '<div class="conv-det-sec">' +
        '<div class="conv-det-label">Live macro sandbox</div>' +
        '<textarea id="conv-sandbox-in" class="conv-sandbox-in" rows="2" placeholder="Try $...$ using active macros">' + esc(state.formula) + '</textarea>' +
        '<div id="conv-sandbox-out" class="conv-live-preview conv-sandbox-out"></div>' +
      '</div>';

    renderMath(panel);
    var cp = document.getElementById("conv-copy-preamble");
    if (cp) cp.addEventListener("click", function () { copyAutocrankRef(cp, preamble); });
    panel.querySelectorAll(".conv-macro-row[data-jump-key]").forEach(function (b) {
      b.addEventListener("click", function () {
        selectConv(b.getAttribute("data-jump-key"), true);
        setTab("details");
      });
    });
    var sin = document.getElementById("conv-sandbox-in");
    var sout = document.getElementById("conv-sandbox-out");
    function drawSandbox() {
      if (!sout) return;
      var v = (sin && sin.value || "").trim();
      state.formula = v;
      if (!v) { sout.innerHTML = '<span class="muted small">Rendered formula appears here</span>'; return; }
      sout.textContent = v;
      renderMath(sout);
    }
    drawSandbox();
    if (sin) {
      sin.addEventListener("input", drawSandbox);
      if (window.Autocrank.mdEditor) {
        sandboxEditorScope = window.Autocrank.mdEditor.mount(sin, {
          autoHeight: true,
          ac: { slash: false, macros: true }
        });
      }
    }
  }

  function syncToolbar() {
    var lbl = document.getElementById("conv-slice-label");
    var btn = document.getElementById("conv-slice-btn");
    var rst = document.getElementById("conv-slice-reset");
    var seg = document.getElementById("conv-group-seg");
    var sclear = document.getElementById("conv-search-clear");
    if (lbl) lbl.textContent = sliceLabel();
    if (btn) btn.classList.toggle("is-filtered", state.facet.kind !== "all");
    if (rst) rst.hidden = state.facet.kind === "all";
    if (sclear) sclear.hidden = !state.query;
    if (seg) {
      seg.hidden = state.facet.kind === "source" || items.length === 0;
      seg.querySelectorAll("button[data-group]").forEach(function (b) {
        b.classList.toggle("active", b.getAttribute("data-group") === state.groupBy);
      });
    }
    var ovAttn = document.getElementById("conv-attn-override");
    if (ovAttn) ovAttn.hidden = state.facet.kind !== "all";
    var flAttn = document.getElementById("conv-attn-flagged");
    if (flAttn) flAttn.hidden = state.facet.kind !== "all";
  }

  function syncDefaultAxisPicker() {
    var axisEl = document.getElementById("conv-def-axis");
    var valEl = document.getElementById("conv-def-val");
    var sumEl = document.getElementById("conv-def-summary");
    var axes = ambient.core_axes || [];
    if (!axisEl || !valEl || !axes.length) return;
    if (!axisEl.options.length) {
      axisEl.innerHTML = axes.map(function (a) {
        return '<option value="' + esc(a.key) + '">' + esc(a.key) + "</option>";
      }).join("");
    }
    var picked = axes.find(function (a) { return a.key === axisEl.value; }) || axes[0];
    valEl.innerHTML = (picked.values || []).map(function (v) {
      return '<option value="' + esc(v) + '">' + esc(v) + "</option>";
    }).join("");
    if (sumEl) sumEl.textContent = picked.summary || "";
  }

  function upsertDefaultLine(key, value) {
    var defEl = document.getElementById("conv-setup-defaults");
    if (!defEl || !key || !value) return;
    var lines = defEl.value.split(/\r?\n/);
    var out = [];
    var replaced = false;
    lines.forEach(function (raw) {
      var trimmed = raw.trim();
      if (!trimmed) return;
      var eq = trimmed.indexOf("=");
      if (eq > 0 && trimmed.slice(0, eq).trim() === key) {
        if (!replaced) {
          out.push(key + " = " + value);
          replaced = true;
        }
      } else {
        out.push(raw);
      }
    });
    if (!replaced) out.push(key + " = " + value);
    defEl.value = out.join("\n");
    window.Autocrank.dirtyScope("ledger", true);
  }

  var lastSetupScope = "thread";

  function populateSetupForm() {
    if (readOnly) return;
    var scEl = document.getElementById("conv-setup-scope");
    var inhEl = document.getElementById("conv-setup-inherited");
    var saEl = document.getElementById("conv-setup-sa");
    var repWrap = document.getElementById("conv-setup-replace-wrap");
    var repEl = document.getElementById("conv-setup-replace");
    var defEl = document.getElementById("conv-setup-defaults");
    var impEl = document.getElementById("conv-setup-impact");
    var fileEl = document.getElementById("conv-setup-file-label");
    if (!scEl || !saEl || !defEl) return;
    lastSetupScope = scEl.value;
    var isShared = scEl.value === "shared";
    saEl.value = isShared ? (ambient.root_assumptions || "") : (ambient.thread_assumptions || "");
    if (repWrap) repWrap.hidden = isShared;
    if (repEl) repEl.checked = !isShared && !!ambient.replace_root;
    var defs = isShared ? (ambient.root_defaults || {}) : (ambient.thread_defaults || {});
    defEl.value = Object.keys(defs).map(function (k) { return k + " = " + defs[k]; }).join("\n");
    if (inhEl) {
      var rSa = (ambient.root_assumptions || "").trim();
      var rSaHtml = (ambient.root_assumptions_html || "").trim();
      var rDefs = ambient.root_defaults || {};
      var rKeys = Object.keys(rDefs);
      if (!isShared && (rSa || rKeys.length)) {
        var bits = [];
        if (rSaHtml) bits.push('<div class="small conv-ambient-sa">' + rSaHtml + "</div>");
        else if (rSa) bits.push('<div class="small">' + esc(rSa) + "</div>");
        if (rKeys.length) {
          bits.push('<div class="conv-ambient-defs">' + rKeys.map(function (k) {
            return '<span class="conv-def-pair"><code>' + esc(k) + "</code> = <span>" + esc(rDefs[k]) + "</span></span>";
          }).join("") + "</div>");
        }
        inhEl.innerHTML =
          '<div class="conv-setup-inherited-head">' +
            '<span class="small muted">Inherited from workspace root (<code>conventions.toml</code>):</span>' +
            '<button type="button" class="btn-link small" id="conv-edit-root-setup">Edit shared root</button>' +
          '</div>' + bits.join("");
        inhEl.hidden = false;
        renderMath(inhEl);
        var editRootBtn = document.getElementById("conv-edit-root-setup");
        if (editRootBtn) {
          editRootBtn.addEventListener("click", function () {
            if (!confirmDiscardConvEdits("You have unsaved setup edits. Discard them and switch to shared root?")) return;
            scEl.value = "shared";
            populateSetupForm();
          });
        }
      } else {
        inhEl.hidden = true;
        inhEl.innerHTML = "";
      }
    }
    syncDefaultAxisPicker();
    if (fileEl) fileEl.textContent = isShared ? "conventions.toml" : "threads/" + threadSlug + "/conventions.toml";
    if (impEl) {
      var act = isShared ? (ambient.root_active_cards || 0) : (ambient.thread_active_cards || 0);
      var lck = isShared ? (ambient.root_locked_cards || 0) : (ambient.thread_locked_cards || 0);
      var cardWord = act === 1 ? "active card" : "active cards";
      impEl.textContent = "Scope covers " + act + " " + cardWord + (lck ? " (" + lck + " locked)" : "") + ". Changing standing setup or defaults marks verified proofs in scope stale.";
    }
    if (formEditorScope) formEditorScope.syncAll();
  }

  function renderConflictsPanel() {
    var panel = document.getElementById("conv-conflicts-panel");
    if (!panel) return;
    var list = ambient.conflicts || [];
    if (!list.length) {
      panel.innerHTML = '<div class="conv-empty-slice">No convention conflicts with cited sources.</div>';
      return;
    }
    var defaultItems = list.filter(function (c) { return c.kind !== "symbol"; });
    var symbolItems = list.filter(function (c) { return c.kind === "symbol"; });
    var symGroups = [];
    var symGroupMap = Object.create(null);
    symbolItems.forEach(function (c) {
      var k = c.key || "";
      if (!symGroupMap[k]) {
        symGroupMap[k] = {
          key: k,
          left_label: c.left_label,
          left_value: c.left_value,
          left_anchor: c.left_anchor,
          entries: []
        };
        symGroups.push(symGroupMap[k]);
      }
      symGroupMap[k].entries.push(c);
    });
    var hasDefaults = defaultItems.length > 0;
    var headAction = (!readOnly && hasDefaults)
      ? '<button type="button" class="btn ctrl-sm" id="conv-conflicts-edit-setup">Edit setup</button>'
      : "";
    var defaultHtml = defaultItems.map(function (c) {
      var rLbl = c.right_href
        ? '<a href="' + esc(c.right_href) + '">' + esc(c.right_label) + '</a>'
        : esc(c.right_label);
      var refs = Array.isArray(c.cited_refs) ? c.cited_refs : [];
      var refsHtml = refs.length
        ? '<div class="small muted" style="margin-top:4px">Cited: ' + refs.slice(0, 6).map(function (r) {
          return '<a class="mono" href="' + esc(r.href) + '">' + esc(r.label) + '</a>';
        }).join(", ") + (refs.length > 6 ? (" (+" + (refs.length - 6) + " more)") : "") + '</div>'
        : "";
      return '<div class="conv-warn-strip">' +
        '<div class="conv-warn-title"><code>' + esc(c.key) + '</code><span class="small muted"> · default</span></div>' +
        '<div class="conv-warn-body">' + esc(c.left_label) + ': <code>' + esc(c.left_value) + '</code><br>' +
        rLbl + ': <code>' + esc(c.right_value) + '</code>' + refsHtml + '</div></div>';
    }).join("");
    var symbolHtml = symGroups.map(function (g) {
      var lLbl = g.left_anchor
        ? '<a href="#' + esc(g.left_anchor) + '" data-jump-anchor="' + esc(g.left_anchor) + '">' + esc(g.left_label) + '</a>'
        : esc(g.left_label);
      var rowsHtml = g.entries.map(function (c) {
        var rLbl = c.right_href
          ? '<a href="' + esc(c.right_href) + '">' + esc(c.right_label) + '</a>'
          : esc(c.right_label);
        return '<div>' + rLbl + ': <code>' + esc(c.right_value) + '</code></div>';
      }).join("");
      var actBtns = g.entries.map(function (c) {
        if (readOnly || !c.mount || !c.stem || !c.suggested_alias) return "";
        return '<button type="button" class="btn ctrl-sm" data-conflict-adopt="1" data-mount="' + esc(c.mount) + '" data-stem="' + esc(c.stem) + '" data-alias="' + esc(c.suggested_alias) + '">Adopt @' + esc(c.mount) + ' as \\' + esc(c.suggested_alias) + '</button>';
      }).filter(Boolean).join("");
      return '<div class="conv-warn-strip">' +
        '<div class="conv-warn-title"><code>' + esc(g.key) + '</code><span class="small muted"> · symbol</span></div>' +
        '<div class="conv-warn-body"><div>' + lLbl + ': <code>' + esc(g.left_value) + '</code></div>' + rowsHtml + '</div>' +
        (actBtns ? ('<div class="conv-warn-actions">' + actBtns + '</div>') : "") + '</div>';
    }).join("");
    panel.innerHTML =
      '<div class="conv-macro-head" style="margin-bottom:8px">' +
        '<span class="conv-det-label" style="margin:0">Convention conflicts (' + (defaultItems.length + symGroups.length) + ')</span>' +
        headAction +
      '</div>' + defaultHtml + symbolHtml;
    var esBtn = document.getElementById("conv-conflicts-edit-setup");
    if (esBtn) esBtn.addEventListener("click", openSetup);
    panel.querySelectorAll("button[data-conflict-adopt]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var mount = btn.getAttribute("data-mount") || "";
        var stem = btn.getAttribute("data-stem") || "";
        var alias = btn.getAttribute("data-alias") || "";
        if (!mount || !stem || !alias || !window.Autocrank.csrf) return;
        btn.disabled = true;
        var prevTxt = btn.textContent;
        btn.textContent = "Adopting…";
        fetch("/t/" + encodeURIComponent(threadSlug) + "/conventions/adopt-symbol", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Autocrank-Csrf": window.Autocrank.csrf
          },
          body: JSON.stringify({ mount: mount, stem: stem, alias: alias })
        }).then(function (r) {
          return r.json().catch(function () { return {}; }).then(function (res) {
            if (!r.ok || !res.ok) throw new Error((res && res.error) || "Failed to adopt alias");
            return res;
          });
        }).then(function () {
          window.Autocrank.clearAllDirtyScopes();
          window.location.href = "/t/" + encodeURIComponent(threadSlug) + "/ledger?tab=conflicts&msg=" + encodeURIComponent("Adopted \\" + alias + " from @" + mount + "/" + stem);
        }).catch(function (err) {
          btn.disabled = false;
          btn.textContent = prevTxt;
          window.alert((err && err.message) || "Failed to adopt alias");
        });
      });
    });
    panel.querySelectorAll("a[data-jump-anchor]").forEach(function (a) {
      a.addEventListener("click", function (ev) {
        var anc = a.getAttribute("data-jump-anchor") || "";
        var key = anc.indexOf("shared-conv-") === 0 ? anc.slice(12) : (anc.indexOf("conv-") === 0 ? anc.slice(5) : "");
        if (key && findItem(key)) {
          ev.preventDefault();
          selectConv(key, true);
          setTab("details");
        }
      });
    });
  }

  function openSetup() {
    if (readOnly) return;
    if ((state.tab === "edit" || state.tab === "new" || state.tab === "setup") && state.tab !== "setup") {
      if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and open standing setup?")) return;
    }
    var scEl = document.getElementById("conv-setup-scope");
    if (scEl) {
      var hasThread = !!((ambient.thread_assumptions || "").trim()) || Object.keys(ambient.thread_defaults || {}).length > 0;
      var hasRoot = !!((ambient.root_assumptions || "").trim()) || Object.keys(ambient.root_defaults || {}).length > 0;
      scEl.value = (!hasThread && hasRoot) ? "shared" : "thread";
    }
    state.tab = "setup";
    state.armedAction = null;
    ensureRightRailOpen();
    syncTabs();
    var sa = document.getElementById("conv-setup-sa");
    if (sa) sa.focus();
  }

  function syncTabs() {
    document.querySelectorAll(".rr-tab[data-conv-tab]").forEach(function (b) {
      var t = b.getAttribute("data-conv-tab");
      if (t === "new") b.hidden = state.tab !== "new";
      if (t === "setup") b.hidden = state.tab !== "setup";
      if (t === "edit") b.hidden = readOnly || !curItem();
      var act = t === state.tab;
      b.classList.toggle("active", act);
      b.setAttribute("aria-selected", act ? "true" : "false");
    });
    document.querySelectorAll(".conv-panel[data-conv-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-conv-panel") !== state.tab;
    });
    if (state.tab === "details") renderDetails();
    else if (state.tab === "edit") populateEditForm();
    else if (state.tab === "setup") populateSetupForm();
    else if (state.tab === "macros") renderMacrosPanel();
    else if (state.tab === "conflicts") renderConflictsPanel();
  }

  function confirmDiscardConvEdits(msg) {
    if (!window.Autocrank.dirty) return true;
    if (state.tab !== "edit" && state.tab !== "new" && state.tab !== "setup") return true;
    if (!window.confirm(msg)) return false;
    window.Autocrank.dirtyScope("ledger", false);
    return true;
  }

  function ensureRightRailOpen() {
    var shell = document.getElementById("conv-shell");
    if (shell && shell.hasAttribute("data-hide-right") && typeof applyRailState === "function") applyRailState("right", false, true);
  }

  function setTab(tab) {
    if ((tab === "edit" || tab === "new" || tab === "setup") && readOnly) return;
    if (tab === state.tab) return;
    if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and switch tabs?")) return;
    if (tab !== "edit" && tab !== "new" && tab !== "setup") window.Autocrank.dirtyScope("ledger", false);
    state.tab = tab;
    state.armedAction = null;
    if (tab !== "edit") state.editTarget = "effective";
    ensureRightRailOpen();
    syncTabs();
    syncSelectedRow();
  }

  function selectConv(key, pushHash) {
    if (!findItem(key)) return;
    if (key === state.selectedKey && state.tab !== "new") return;
    if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and switch conventions?")) return;
    state.selectedKey = key;
    state.armedAction = null;
    state.editTarget = "effective";
    if (state.tab === "new") state.tab = "details";
    var cur = curItem();
    if (pushHash && cur && history && history.replaceState) { try { history.replaceState(null, "", "#" + cur.anchor); } catch (_) {} }
    ensureRightRailOpen();
    syncSelectedRow();
    syncTabs();
  }

  function openEdit(target) {
    if (readOnly || !curItem()) return;
    var nextTarget = target || "effective";
    if ((state.tab === "edit" && state.editTarget !== nextTarget) || state.tab === "new" || state.tab === "setup") {
      if (!confirmDiscardConvEdits("You have unsaved convention edits. Discard them and open editor?")) return;
    }
    state.editTarget = nextTarget;
    state.tab = "edit";
    state.armedAction = null;
    ensureRightRailOpen();
    syncTabs();
    if (formEditorScope) formEditorScope.syncAll();
    if (expTexEditorScope) expTexEditorScope.syncAll();
    var sym = document.getElementById("conv-edit-symbol");
    if (sym) sym.focus();
  }

  function openNew() {
    if (readOnly) return;
    if ((state.tab === "edit" || state.tab === "setup") && !confirmDiscardConvEdits("You have unsaved convention edits. Discard them and create a new convention?")) return;
    state.tab = "new";
    state.armedAction = null;
    ensureRightRailOpen();
    syncTabs();
    if (formEditorScope) formEditorScope.syncAll();
    if (expTexEditorScope) expTexEditorScope.syncAll();
    syncSelectedRow();
    var k = document.getElementById("conv-new-key");
    if (k) k.focus();
  }

  function setFacet(kind, val) {
    state.facet = { kind: kind, value: val };
    closeSliceMenu();
    syncToolbar();
    renderIndex();
  }

  function closeSliceMenu() {
    state.sliceOpen = false;
    var menu = document.getElementById("conv-slice-menu");
    var btn = document.getElementById("conv-slice-btn");
    if (menu) menu.hidden = true;
    if (btn) btn.setAttribute("aria-expanded", "false");
  }

  // Wire static controls
  var searchEl = document.getElementById("conv-search");
  if (searchEl) searchEl.addEventListener("input", function () { state.query = searchEl.value; syncToolbar(); filterIndexInPlace(); });
  var searchClear = document.getElementById("conv-search-clear");
  if (searchClear) searchClear.addEventListener("click", function () { state.query = ""; if (searchEl) { searchEl.value = ""; searchEl.focus(); } syncToolbar(); filterIndexInPlace(); });
  var sliceBtn = document.getElementById("conv-slice-btn");
  if (sliceBtn) {
    sliceBtn.addEventListener("click", function (ev) {
      ev.stopPropagation();
      state.sliceOpen = !state.sliceOpen;
      var menu = document.getElementById("conv-slice-menu");
      if (state.sliceOpen) renderSliceMenu();
      if (menu) menu.hidden = !state.sliceOpen;
      sliceBtn.setAttribute("aria-expanded", state.sliceOpen ? "true" : "false");
    });
  }
  var sliceReset = document.getElementById("conv-slice-reset");
  if (sliceReset) sliceReset.addEventListener("click", function () { setFacet("all", null); });

  var groupSeg = document.getElementById("conv-group-seg");
  if (groupSeg) {
    groupSeg.querySelectorAll("button[data-group]").forEach(function (b) {
      b.addEventListener("click", function () {
        state.groupBy = b.getAttribute("data-group");
        syncToolbar();
        renderIndex();
      });
    });
  }
  var ovAttn = document.getElementById("conv-attn-override");
  if (ovAttn) ovAttn.addEventListener("click", function () { setFacet("hygiene", "override"); });
  var confAttn = document.getElementById("conv-attn-conflicts");
  if (confAttn) confAttn.addEventListener("click", function () { setTab("conflicts"); });
  var flAttn = document.getElementById("conv-attn-flagged");
  if (flAttn) flAttn.addEventListener("click", function () { setFacet("hygiene", "flagged"); });
  var newBtn = document.getElementById("conv-new-btn");
  if (newBtn) newBtn.addEventListener("click", openNew);

  document.querySelectorAll(".rr-tab[data-conv-tab]").forEach(function (b) {
    b.addEventListener("click", function () { setTab(b.getAttribute("data-conv-tab")); });
  });

  // Guard SSE auto-reload whenever editing any input/textarea in Edit, New, or Setup forms
  ["conv-edit-form", "conv-new-form", "conv-setup-form"].forEach(function (fid) {
    var f = document.getElementById(fid);
    if (f) f.addEventListener("input", function (ev) {
      if (ev.target && ev.target.getAttribute && ev.target.getAttribute("data-no-dirty") === "1") return;
      if (ev.target && ev.target.id === "conv-setup-scope") return;
      window.Autocrank.dirtyScope("ledger", true);
    });
  });
  var setupScope = document.getElementById("conv-setup-scope");
  if (setupScope) setupScope.addEventListener("change", function () {
    if (window.Autocrank.dirty && state.tab === "setup") {
      if (!confirmDiscardConvEdits("You have unsaved setup edits. Discard them and switch scope?")) {
        setupScope.value = lastSetupScope;
        return;
      }
    }
    populateSetupForm();
  });
  var defAxis = document.getElementById("conv-def-axis");
  if (defAxis) defAxis.addEventListener("change", syncDefaultAxisPicker);
  var defAdd = document.getElementById("conv-def-add");
  if (defAdd) {
    defAdd.addEventListener("click", function () {
      var a = document.getElementById("conv-def-axis");
      var v = document.getElementById("conv-def-val");
      if (a && v) upsertDefaultLine(a.value, v.value);
    });
  }
  var setupCancel = document.getElementById("conv-setup-cancel");
  if (setupCancel) setupCancel.addEventListener("click", function () { setTab("details"); });

  var editCancel = document.getElementById("conv-edit-cancel");
  if (editCancel) editCancel.addEventListener("click", function () { setTab("details"); });
  var newCancel = document.getElementById("conv-new-cancel");
  if (newCancel) newCancel.addEventListener("click", function () { setTab("details"); });

  // Debounced live KaTeX previews
  var pvTimer = null;
  function bindLivePreview(prefix) {
    var s = document.getElementById(prefix + "-symbol");
    var d = document.getElementById(prefix + "-def");
    var m = document.getElementById(prefix + "-macro");
    var x = document.getElementById(prefix + "-expanded-tex");
    var o = document.getElementById(prefix + "-preview");
    if (!s || !d || !o) return;
    function schedule() {
      clearTimeout(pvTimer);
      pvTimer = setTimeout(function () { updateFormPreview(s, d, m, x, o); }, 100);
    }
    s.addEventListener("input", schedule);
    d.addEventListener("input", schedule);
    if (m) m.addEventListener("input", schedule);
    if (x) x.addEventListener("input", schedule);
  }
  bindLivePreview("conv-edit");
  bindLivePreview("conv-new");

  // Click-away closes slice popover
  window.addEventListener("click", function (ev) {
    var wrap = document.getElementById("conv-slice-wrap");
    if (state.sliceOpen && wrap && !wrap.contains(ev.target)) closeSliceMenu();
  });

  // Keyboard loop: / search, j/k or Up/Down navigate, e edit, n new, Esc exit
  document.addEventListener("keydown", function (ev) {
    if (document.querySelector("dialog[open]")) return;
    var t = ev.target;
    var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
    var typing = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable);

    if (ev.key === "Escape") {
      if (state.sliceOpen) { closeSliceMenu(); return; }
      if (typing) { t.blur(); return; }
      if (state.tab === "edit" || state.tab === "new" || state.tab === "setup") { setTab("details"); return; }
      return;
    }
    if (typing || ev.ctrlKey || ev.metaKey || ev.altKey) return;

    if (ev.key === "/") {
      ev.preventDefault();
      if (searchEl) searchEl.focus();
    } else if (ev.key === "j" || ev.key === "ArrowDown" || ev.key === "k" || ev.key === "ArrowUp") {
      var keys = visibleKeys();
      if (!keys.length) return;
      ev.preventDefault();
      var delta = (ev.key === "j" || ev.key === "ArrowDown") ? 1 : -1;
      var targetKey = keys[Math.max(0, Math.min(keys.length - 1, keys.indexOf(state.selectedKey) + delta))];
      selectConv(targetKey, true);
      var el = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(targetKey) + '"]');
      if (el) el.scrollIntoView({ block: "nearest" });
    } else if (ev.key === "e" && !readOnly && curItem()) {
      ev.preventDefault();
      openEdit("effective");
    } else if (ev.key === "n" && !readOnly) {
      ev.preventDefault();
      openNew();
    }
  });

  window.addEventListener("hashchange", function () {
    var hk = parseHashKey();
    if (hk && findItem(hk)) {
      selectConv(hk, false);
      var el = document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(hk) + '"]');
      if (el) el.scrollIntoView({ block: "center" });
    }
  });

  function syncGutterWidth(root) {
    if (!root) return;
    var syms = root.querySelectorAll('.conv-entry[data-ac-math-done="1"]:not([hidden]) .conv-entry-sym');
    if (!syms.length) syms = root.querySelectorAll(".conv-entry:not([hidden]) .conv-entry-sym");
    if (!syms.length) return;
    var prevW = parseInt(root.dataset.gutterW || "0", 10) || 0, minW = 216, maxW = Math.max(minW, Math.min(420, Math.floor((root.clientWidth || 960) * 0.36))), needed = Math.max(224, prevW);
    syms.forEach(function (sym) {
      var lines = sym.querySelectorAll(".conv-sym-line");
      (lines.length ? Array.from(lines) : [sym]).forEach(function (blk) {
        var toks = blk.querySelectorAll(".katex"), sum = 0;
        toks.forEach(function (k, idx) {
          var w = Math.ceil(k.getBoundingClientRect().width);
          if (w + 16 > needed) needed = w + 16;
          sum += w + (idx > 0 ? 6 : 0);
        });
        if (toks.length > 0 && sum + 14 <= maxW && sum + 14 > needed) needed = sum + 14;
      });
    });
    var nextW = Math.min(maxW, Math.max(minW, needed));
    root.dataset.gutterW = String(nextW);
    root.style.setProperty("--conv-gutter-w", nextW + "px");
  }
  var gutterTimer = null, gutterRaf = 0;
  function resyncGutter() { syncGutterWidth(document.getElementById("conv-index-root")); }
  function scheduleGutterSync() { if (!gutterRaf) gutterRaf = requestAnimationFrame(function () { gutterRaf = 0; resyncGutter(); }); }
  window.addEventListener("resize", function () { var r = document.getElementById("conv-index-root"); if (r) r.dataset.gutterW = "0"; clearTimeout(gutterTimer); gutterTimer = setTimeout(resyncGutter, 100); });
  document.addEventListener("autocrank:notation-mode-changed", function () {
    var r = document.getElementById("conv-index-root");
    if (r) r.dataset.gutterW = "0";
    if (state.tab === "macros") renderMacrosPanel();
    scheduleGutterSync();
  });
  if (document.fonts && document.fonts.ready && typeof document.fonts.ready.then === "function") document.fonts.ready.then(resyncGutter);
  function boot() {
    initSelection(); syncToolbar(); renderIndex();
    if (!readOnly && window.Autocrank.mdEditor) {
      var railRoot = document.getElementById("conv-inspector") || document.body;
      formEditorScope = window.Autocrank.mdEditor.mount(railRoot, {
        selector: "#conv-edit-symbol, #conv-edit-def, #conv-new-symbol, #conv-new-def, #conv-setup-sa",
        autoHeight: true,
        ac: { slash: false, macros: true }
      });
      expTexEditorScope = window.Autocrank.mdEditor.mount(railRoot, {
        selector: "#conv-edit-expanded-tex, #conv-new-expanded-tex",
        mode: "tex",
        autoHeight: true,
        ac: { slash: false, macros: true, forceInMath: true }
      });
    }
    syncTabs();
    var hk = parseHashKey(), el = hk ? document.querySelector('.conv-entry[data-conv-key="' + CSS.escape(hk) + '"]') : null;
    if (el) el.scrollIntoView({ block: "center" });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot); else boot();
})();
