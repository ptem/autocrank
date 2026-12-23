// Library Spools segment: mounted spools rail, paginated/faceted search, hypertextual item
// reader (in-pane links, Shift+click inline peek, reading trail + Back/Forward, graph sections),
// mount lifecycle, tri-state symbol adoption, trust/suspect/fork controls, and hydration actions.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};
  var L = window.Autocrank.lib = window.Autocrank.lib || {};

  function esc(s) {
    if (window.Autocrank.dom && window.Autocrank.dom.esc) return window.Autocrank.dom.esc(s);
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  var searchAbort = null;
  var itemAbort = null;
  var facetsAbort = null;
  var searchTimer = null;

  function currentSpoolSig(st) {
    return ((st.snap && st.snap.spools) || []).map(function (m) {
      return m.mount + ":" + (m.hydrated ? "1" : "0") + ":" + m.trust + ":" + m.file_sha256;
    }).join("|");
  }

  function ensureSpoolState(st) {
    var sig = currentSpoolSig(st);
    if (!st.spoolsUi) {
      var initRef = st.selectedSpoolRef || "";
      st.spoolsUi = {
        activeMount: "",
        query: "",
        kindFilter: "",
        chapterFilter: "",
        facets: { mountKey: "__init__", kinds: [], chapters: [] },
        hits: [],
        total: 0,
        hasMore: false,
        offset: 0,
        loadingSearch: false,
        searchLoaded: false,
        spoolSig: sig,
        selectedRef: initRef,
        trail: initRef ? [initRef] : [],
        trailIdx: initRef ? 0 : -1,
        itemDetail: null,
        loadingItem: false,
        itemError: ""
      };
    } else if (st.spoolsUi.spoolSig !== sig) {
      st.spoolsUi.spoolSig = sig;
      st.spoolsUi.searchLoaded = false;
      st.spoolsUi.facets.mountKey = "__init__";
      var spools = (st.snap && st.snap.spools) || [];
      if (st.spoolsUi.activeMount && st.spoolsUi.activeMount !== "__cited__"
        && !spools.some(function (m) { return m.mount === st.spoolsUi.activeMount; })) {
        st.spoolsUi.activeMount = "";
        st.spoolsUi.kindFilter = "";
        st.spoolsUi.chapterFilter = "";
      }
    }
    return st.spoolsUi;
  }

  function postFormJson(url, fields) {
    var body = new URLSearchParams();
    body.set("csrf", window.Autocrank.csrf || "");
    Object.keys(fields || {}).forEach(function (k) {
      if (fields[k] != null) body.set(k, String(fields[k]));
    });
    return fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        "Accept": "application/json"
      },
      body: body.toString()
    }).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (data) {
        if (!r.ok) throw new Error((data && data.error) || ("Request failed (" + r.status + ")"));
        return data;
      });
    });
  }

  function fetchSpoolFacets(st) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var mountKey = ui.activeMount === "__cited__" ? "__cited__" : (ui.activeMount || "__all__");
    if (!spools.length || mountKey === "__cited__") {
      ui.facets = { mountKey: mountKey, kinds: [], chapters: [] };
      patchFiltersBar(st);
      return;
    }
    if (ui.facets.mountKey === mountKey) return;
    if (facetsAbort) { try { facetsAbort.abort(); } catch (_) {} }
    facetsAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    var params = new URLSearchParams();
    if (ui.activeMount) params.set("spool", ui.activeMount);
    fetch("/api/spools/facets?" + params.toString(), {
      signal: facetsAbort ? facetsAbort.signal : undefined
    }).then(function (r) {
      if (!r.ok) throw new Error("Facets failed");
      return r.json();
    }).then(function (data) {
      ui.facets = {
        mountKey: mountKey,
        kinds: (data && Array.isArray(data.kinds)) ? data.kinds : [],
        chapters: (data && Array.isArray(data.chapters)) ? data.chapters : []
      };
      if (ui.kindFilter && !ui.facets.kinds.some(function (k) { return k[0] === ui.kindFilter; })) {
        ui.kindFilter = "";
      }
      if (ui.chapterFilter && !ui.facets.chapters.some(function (ch) { return ch[0] === ui.chapterFilter; })) {
        ui.chapterFilter = "";
      }
      patchFiltersBar(st);
    }).catch(function () {});
  }

  function fetchSpoolSearch(st, force, append) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    if (!spools.length) {
      ui.hits = [];
      ui.total = 0;
      ui.hasMore = false;
      ui.offset = 0;
      ui.searchLoaded = true;
      ui.loadingSearch = false;
      return;
    }
    if (!force && ui.loadingSearch) return;
    if (searchAbort) { try { searchAbort.abort(); } catch (_) {} }
    searchAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    ui.loadingSearch = true;
    var reqOffset = append ? ui.hits.length : 0;
    var params = new URLSearchParams();
    if (ui.activeMount && ui.activeMount !== "__cited__") params.set("spool", ui.activeMount);
    if (ui.query) params.set("q", ui.query);
    if (ui.kindFilter) params.set("kind", ui.kindFilter);
    if (ui.chapterFilter) params.set("chapter", ui.chapterFilter);
    params.set("limit", "50");
    params.set("offset", String(reqOffset));
    fetch("/api/spools/search?" + params.toString(), {
      signal: searchAbort ? searchAbort.signal : undefined
    }).then(function (r) {
      if (!r.ok) throw new Error("Search failed");
      return r.json();
    }).then(function (data) {
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      var newHits = (data && Array.isArray(data.hits)) ? data.hits : [];
      ui.hits = append ? ui.hits.concat(newHits) : newHits;
      ui.total = (data && typeof data.total === "number") ? data.total : ui.hits.length;
      ui.hasMore = !!(data && data.has_more);
      ui.offset = ui.hits.length;
      patchResultsColumn(st);
    }).catch(function (err) {
      if (err && err.name === "AbortError") return;
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      patchResultsColumn(st);
    });
  }

  function pushTrail(ui, refStr, opts) {
    if (!refStr) return;
    if (opts && opts.fromTrail) return;
    if (ui.trail[ui.trailIdx] === refStr) return;
    var head = ui.trail.slice(0, Math.max(0, ui.trailIdx + 1));
    head.push(refStr);
    if (head.length > 16) head = head.slice(head.length - 16);
    ui.trail = head;
    ui.trailIdx = head.length - 1;
  }

  function fetchSpoolItem(st, refStr, opts) {
    var ui = ensureSpoolState(st);
    var pushHist = !(opts && opts.replaceHistory);
    ui.selectedRef = refStr || "";
    st.selectedSpoolRef = ui.selectedRef || null;
    if (!refStr) {
      ui.itemDetail = null;
      ui.itemError = "";
      ui.loadingItem = false;
      patchDetailColumn(st);
      if (typeof L.syncUrl === "function") L.syncUrl({ replace: true });
      return;
    }
    pushTrail(ui, refStr, opts);
    if (itemAbort) { try { itemAbort.abort(); } catch (_) {} }
    itemAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    ui.loadingItem = true;
    ui.itemError = "";
    patchDetailColumn(st);
    if (typeof L.syncUrl === "function") L.syncUrl({ replace: !pushHist });
    var params = new URLSearchParams({ ref: refStr, t: st.activeThread || "" });
    fetch("/api/spools/item?" + params.toString(), {
      signal: itemAbort ? itemAbort.signal : undefined
    }).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (data) {
        if (!r.ok) throw new Error((data && data.error) || ("Failed (" + r.status + ")"));
        return data;
      });
    }).then(function (data) {
      ui.loadingItem = false;
      ui.itemDetail = data;
      ui.itemError = "";
      if (data && data.ref && data.ref !== ui.selectedRef) {
        ui.selectedRef = data.ref;
        st.selectedSpoolRef = data.ref;
        if (ui.trailIdx >= 0 && ui.trail[ui.trailIdx]) ui.trail[ui.trailIdx] = data.ref;
      }
      patchDetailColumn(st);
    }).catch(function (err) {
      if (err && err.name === "AbortError") return;
      ui.loadingItem = false;
      ui.itemError = String((err && err.message) || err || "Failed to load spool item");
      patchDetailColumn(st);
    });
  }

  function cleanSnippetText(raw) {
    return String(raw || "")
      .replace(/\[\[@[^|\]]+\|([^\]]+)\]\]/g, "$1")
      .replace(/\[\[@([^\]]+)\]\]/g, "$1")
      .replace(/```[\s\S]*?(?:```|$)/g, "[diagram]")
      .replace(/\s+/g, " ")
      .trim();
  }

  function renderEmptySpoolsHtml(st) {
    var addCta = !st.readOnly
      ? '<div class="lib-spools-empty-actions"><button type="button" class="ctrl-sm primary" data-lib-add-open="1">+ Add spool</button></div>'
      : "";
    return '<div class="lib-spools-empty-bed">'
      + '<div class="lib-spools-empty-inner">'
      + '<div class="lib-spools-empty-title">No spools mounted in this workspace</div>'
      + '<div class="small muted">Spools are read-only reference packs built from settled threads or external math corpora. Point to a local <code>.spool</code> file or an HTTPS URL.</div>'
      + addCta
      + '<div class="lib-spools-empty-cli">'
      + '<div class="small muted">Pack one of your settled threads to share across workspaces:</div>'
      + '<code class="mono small">autocrank spool pack &lt;thread&gt; -o pack.spool</code>'
      + '<code class="mono small">autocrank spool add ./pack.spool</code>'
      + "</div>"
      + "</div></div>";
  }

  function renderMountBarHtml(st) {
    var ui = ensureSpoolState(st);
    if (!ui.activeMount || ui.activeMount === "__cited__") return "";
    var spools = (st.snap && st.snap.spools) || [];
    var m = spools.find(function (x) { return x.mount === ui.activeMount; });
    if (!m) return "";
    var statusTxt = m.hydrated ? "local" : "not downloaded";
    var btns = "";
    if (!st.readOnly) {
      if (!m.hydrated && m.has_remote_url) {
        btns += '<button type="button" class="ctrl-xs primary" data-spool-fetch-all="1">Download</button>';
      }
      if (m.kind === "cards") {
        btns += '<button type="button" class="ctrl-xs" data-spool-trust="' + (m.trust === "trusted" ? "adopted" : "trusted") + '" data-mount="' + esc(m.mount) + '">'
          + (m.trust === "trusted" ? "Revert trust" : "Mark trusted") + "</button>";
      }
      btns += '<button type="button" class="ctrl-xs err-b" data-spool-remove="' + esc(m.mount) + '" data-cited-count="' + esc(m.cited_count || 0) + '">Remove</button>';
    }
    return '<div class="lib-spool-mount-bar" id="lib-spool-mount-bar">'
      + '<div class="lib-spool-mount-meta">'
      + '<strong class="mono">@' + esc(m.mount) + "</strong>"
      + '<span class="mono small muted">' + esc(m.pack_name) + " v" + esc(m.version) + " &middot; " + esc(m.kind) + " &middot; " + esc(m.trust) + " &middot; " + esc(statusTxt) + "</span>"
      + "</div>"
      + (btns ? ('<div class="lib-spool-mount-btns">' + btns + "</div>") : "")
      + "</div>";
  }

  function renderFiltersBarHtml(st) {
    var ui = ensureSpoolState(st);
    if (ui.activeMount === "__cited__") return "";
    var kinds = ui.facets.kinds || [];
    var chapters = ui.facets.chapters || [];
    if (kinds.length <= 1 && !chapters.length) return "";
    var out = '<div class="lib-spool-filters">';
    if (kinds.length > 1) {
      out += '<select class="ctrl-xs" id="lib-spool-kind-filter" aria-label="Filter by kind">'
        + '<option value="">All kinds</option>'
        + kinds.map(function (k) {
          var sel = ui.kindFilter === k[0] ? " selected" : "";
          return '<option value="' + esc(k[0]) + '"' + sel + ">" + esc(k[0]) + " (" + k[1] + ")</option>";
        }).join("")
        + "</select>";
    }
    if (chapters.length > 0) {
      out += '<select class="ctrl-xs" id="lib-spool-chapter-filter" aria-label="Filter by chapter">'
        + '<option value="">All chapters</option>'
        + chapters.map(function (ch) {
          var sel = ui.chapterFilter === ch[0] ? " selected" : "";
          return '<option value="' + esc(ch[0]) + '"' + sel + ">" + esc(ch[0]) + " (" + ch[1] + ")</option>";
        }).join("")
        + "</select>";
    }
    out += "</div>";
    return out;
  }

  function renderResultsHtml(st) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var cited = (st.snap && st.snap.cited_spools) || [];
    if (!spools.length) return renderEmptySpoolsHtml(st);
    if (ui.activeMount === "__cited__") {
      if (!cited.length) {
        return '<div class="lib-spools-empty small muted">No workspace cards cite a spool item yet. Type <code>@</code> in any editor to cite one.</div>';
      }
      return cited.map(function (it) {
        var on = ui.selectedRef === it.ref_str ? " is-selected" : "";
        var susp = it.suspect ? '<span class="mono t-err">SUSPECT</span>' : "";
        var showLoc = it.locator && it.locator !== it.title;
        var metaBits = [];
        if (showLoc) metaBits.push(esc(it.locator));
        if (it.used_by && it.used_by.length) metaBits.push("used by " + it.used_by.length);
        return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(it.ref_str) + '">'
          + '<div class="lib-spool-row-top">'
          + '<span class="mono lib-spool-ref">' + esc(it.ref_str) + "</span>"
          + '<span class="mono small muted">' + esc(it.kind) + " &middot; " + esc(it.state) + "</span>"
          + susp
          + "</div>"
          + '<div class="lib-spool-row-title">' + esc(it.title) + "</div>"
          + (metaBits.length ? ('<div class="small muted">' + metaBits.join(" &middot; ") + "</div>") : "")
          + "</button>";
      }).join("");
    }
    if (ui.loadingSearch && !ui.hits.length) {
      return '<div class="lib-spools-empty small muted">Searching mounted spools…</div>';
    }
    if (!ui.hits.length) {
      return '<div class="lib-spools-empty small muted">'
        + (ui.query || ui.kindFilter || ui.chapterFilter
          ? "No matching items for the current search and filters."
          : "Download a mounted spool or enter a search term to browse items.")
        + "</div>";
    }
    var rowsHtml = ui.hits.map(function (h) {
      var on = ui.selectedRef === h.ref ? " is-selected" : "";
      var susp = h.suspect ? '<span class="mono t-err">SUSPECT</span>' : "";
      var degTxt = h.in_degree ? (" &middot; cited " + h.in_degree + "&times;") : "";
      var locLine = (h.locator && h.locator !== h.title)
        ? '<div class="small muted truncate">' + esc(h.locator) + degTxt + "</div>"
        : (degTxt ? '<div class="small muted">' + degTxt.slice(10) + "</div>" : "");
      var snip = cleanSnippetText(h.snippet);
      var snipLine = snip ? ('<div class="lib-spool-row-snip small muted truncate">' + esc(snip) + "</div>") : "";
      return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(h.ref) + '">'
        + '<div class="lib-spool-row-top">'
        + '<span class="mono lib-spool-ref">' + esc(h.ref) + "</span>"
        + '<span class="mono small muted">' + esc(h.kind) + " &middot; " + esc(h.state) + "</span>"
        + susp
        + "</div>"
        + '<div class="lib-spool-row-title">' + esc(h.title) + "</div>"
        + locLine
        + snipLine
        + "</button>";
    }).join("");
    var pager = "";
    if (ui.total > ui.hits.length || ui.hasMore) {
      pager = '<div class="lib-spool-pager">'
        + '<span class="small muted mono">Showing ' + ui.hits.length + " of " + ui.total + "</span>"
        + (ui.hasMore ? '<button type="button" class="ctrl-xs" data-spool-load-more="1"' + (ui.loadingSearch ? " disabled" : "") + '>' + (ui.loadingSearch ? "Loading…" : "Load more") + "</button>" : "")
        + "</div>";
    }
    return rowsHtml + pager;
  }

  function renderTrailBarHtml(ui) {
    if (!ui.trail || !ui.trail.length) return "";
    var canBack = ui.trailIdx > 0;
    var canFwd = ui.trailIdx >= 0 && ui.trailIdx < ui.trail.length - 1;
    var crumbs = ui.trail.map(function (refStr, idx) {
      var shortId = refStr.indexOf("/") !== -1 ? refStr.split("/").slice(1).join("/") : refStr;
      var cur = idx === ui.trailIdx ? " is-current" : "";
      return (idx > 0 ? '<span class="small muted">&rsaquo;</span>' : "")
        + '<button type="button" class="lib-spool-crumb mono' + cur + '" data-spool-trail-idx="' + idx + '" title="' + esc(refStr) + '">' + esc(shortId) + "</button>";
    }).join("");
    return '<div class="lib-spool-trail">'
      + '<button type="button" class="ctrl-xs" data-spool-nav="back"' + (canBack ? "" : " disabled") + ' title="Previous item">&larr;</button>'
      + '<button type="button" class="ctrl-xs" data-spool-nav="fwd"' + (canFwd ? "" : " disabled") + ' title="Next item">&rarr;</button>'
      + '<div class="lib-spool-trail-crumbs">' + crumbs + "</div>"
      + "</div>";
  }

  function renderEdgeListSection(heading, edges, extraHint) {
    if (!edges || !edges.length) return "";
    var rows = edges.map(function (e) {
      var r = typeof e === "string" ? e : e.ref;
      var k = typeof e === "string" ? "" : (e.kind || "");
      var t = typeof e === "string" ? "" : (e.title || "");
      return '<a class="lib-spool-edge-row" href="/library/' + esc(r) + '" data-spool-ref="' + esc(r) + '" title="Click to open · Shift+click to peek inline">'
        + '<span class="mono lib-spool-ref">' + esc(r) + "</span>"
        + (k ? ('<span class="mono small muted">' + esc(k) + "</span>") : "")
        + '<span class="truncate">' + esc(t || r) + "</span>"
        + "</a>";
    }).join("");
    return '<div class="lib-spool-sec">'
      + '<div class="lib-spool-sec-h">' + esc(heading) + (extraHint ? (' <span class="muted">(' + esc(extraHint) + ")</span>") : "") + "</div>"
      + '<div class="lib-spool-links">' + rows + "</div>"
      + "</div>";
  }

  function renderDetailHtml(st) {
    var ui = ensureSpoolState(st);
    var trailBar = renderTrailBarHtml(ui);
    if (!ui.selectedRef) {
      return '<div class="lib-spools-empty small muted">Select a spool item to inspect its statement, dependencies, standing setup, and workspace usage.</div>';
    }
    if (ui.loadingItem) {
      return trailBar + '<div class="lib-spools-empty small muted">Loading ' + esc(ui.selectedRef) + "…</div>";
    }
    if (ui.itemError) {
      return trailBar + '<div class="lib-spools-empty small t-err">' + esc(ui.itemError) + "</div>";
    }
    var d = ui.itemDetail;
    if (!d) return trailBar;

    var actions = '<div class="lib-spool-actions">'
      + '<button type="button" class="ctrl-xs primary" data-spool-copy-ref="' + esc(d.ref) + '">Copy ' + esc(d.ref) + "</button>";
    if (!st.readOnly) {
      actions += '<button type="button" class="ctrl-xs" data-spool-adopt="1" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '"'
        + (d.hydrated ? ' title="Copy into active thread as a local card with used macros and direct links"' : ' disabled title="Download the spool first"')
        + ">Fork into thread</button>"
        + '<button type="button" class="ctrl-xs ' + (d.suspect ? "ok-b" : "warn-b") + '" data-spool-suspect="' + (d.suspect ? "0" : "1") + '" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '">'
        + (d.suspect ? "Clear suspect" : "Flag suspect") + "</button>";
    }
    actions += "</div>";

    var conflictHtml = "";
    if (d.conflicts && d.conflicts.length) {
      conflictHtml = d.conflicts.map(function (c) {
        return '<div class="lib-notice-bar warn"><span>Convention conflict on <code>' + esc(c.key) + "</code>: "
          + esc(c.thread_label) + " uses <code>" + esc(c.thread_value) + "</code>, this spool uses <code>" + esc(c.spool_value) + "</code>.</span></div>";
      }).join("");
    }

    var scopeHtml = "";
    if (d.scope || conflictHtml) {
      var parts = [];
      if (conflictHtml) parts.push(conflictHtml);
      if (d.scope && d.scope.standing_assumptions_html) {
        parts.push('<div class="small"><strong>Assumptions:</strong> ' + d.scope.standing_assumptions_html + "</div>");
      } else if (d.scope && d.scope.standing_assumptions && d.scope.standing_assumptions.trim()) {
        parts.push('<div class="small"><strong>Assumptions:</strong> ' + esc(d.scope.standing_assumptions) + "</div>");
      }
      var defs = (d.scope && d.scope.defaults) || {};
      var dKeys = Object.keys(defs);
      if (dKeys.length) {
        parts.push('<div class="small mono muted">Defaults: ' + dKeys.map(function (k) { return esc(k + "=" + defs[k]); }).join(", ") + "</div>");
      }
      var syms = (d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
      var stmtSrc = String(d.statement || "");
      var usedSyms = syms.filter(function (s) {
        var escStem = String(s.stem || "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        return escStem && new RegExp("\\\\" + escStem + "(?![A-Za-z])").test(stmtSrc);
      });
      if (syms.length) {
        var renderSymRow = function (s) {
          var stKind = s.adoption_status || (s.already_adopted ? "matched" : "none");
          var symBtn = "";
          if (!st.readOnly) {
            if (stKind === "matched") {
              symBtn = '<span class="mono small muted">In conventions</span>';
            } else if (stKind === "conflict") {
              var alias = s.suggested_alias || (d.mount + "_" + s.stem);
              symBtn = '<button type="button" class="ctrl-xs warn-b" data-spool-adopt-sym="1" data-mount="' + esc(d.mount)
                + '" data-stem="' + esc(s.stem) + '" data-conflict="1" data-suggested-alias="' + esc(alias)
                + '" title="Local \\' + esc(s.stem) + " differs (" + esc(s.local_tex || s.local_definition || "custom") + ')">Conflict &middot; Adopt as \\' + esc(alias) + "</button>";
            } else {
              symBtn = '<button type="button" class="ctrl-xs" data-spool-adopt-sym="1" data-mount="' + esc(d.mount) + '" data-stem="' + esc(s.stem) + '">Adopt</button>';
            }
          }
          var texPreview = s.tex ? ('<span class="lib-spool-sym-preview">$' + esc(s.tex) + "$</span>") : "";
          return '<div class="lib-spool-sym-row">'
            + '<span class="mono">\\' + esc(s.stem) + "</span>"
            + texPreview
            + '<span class="small muted truncate">' + esc(s.definition || s.tex) + "</span>"
            + symBtn
            + "</div>";
        };
        if (syms.length <= 4) {
          parts.push('<div class="lib-spool-sym-list"><div class="small muted">Symbols in scope:</div>' + syms.map(renderSymRow).join("") + "</div>");
        } else {
          if (usedSyms.length) {
            parts.push('<div class="lib-spool-sym-list"><div class="small muted">Symbols used in this statement:</div>' + usedSyms.map(renderSymRow).join("") + "</div>");
          }
          parts.push('<details class="lib-spool-proof"><summary>All symbols in scope (' + syms.length + ')</summary><div class="lib-spool-sym-list">' + syms.map(renderSymRow).join("") + "</div></details>");
        }
      }
      if (parts.length) {
        var quietClean = !conflictHtml && !usedSyms.length;
        if (quietClean) {
          var metaSummary = (dKeys.length ? (dKeys.length + " defaults") : "")
            + (dKeys.length && syms.length ? " · " : "")
            + (syms.length ? (syms.length + " symbols") : "");
          scopeHtml = '<div class="lib-spool-sec"><details class="lib-spool-setup-fold"><summary class="lib-spool-sec-h">Standing setup'
            + (metaSummary ? (' <span class="muted">(' + esc(metaSummary) + ")</span>") : "")
            + "</summary>" + parts.join("") + "</details></div>";
        } else {
          scopeHtml = '<div class="lib-spool-sec"><div class="lib-spool-sec-h">Standing setup</div>' + parts.join("") + "</div>";
        }
      }
    }

    var prereqHtml = renderEdgeListSection("Prerequisites", d.deps, d.deps && d.deps.length ? String(d.deps.length) : "");
    var linksHtml = renderEdgeListSection("Cited in proof", d.links, d.links && d.links.length ? String(d.links.length) : "");
    var revHint = d.reverse_total > (d.reverse_edges || []).length
      ? ("showing " + (d.reverse_edges || []).length + " of " + d.reverse_total)
      : (d.reverse_total ? String(d.reverse_total) : "");
    var revHtml = renderEdgeListSection("Used by in @" + d.mount, d.reverse_edges, revHint);

    var usedHtml = "";
    if (d.used_by && d.used_by.length) {
      usedHtml = '<div class="lib-spool-sec"><div class="lib-spool-sec-h">Used by workspace cards</div><div class="lib-spool-links">'
        + d.used_by.map(function (u) {
          return '<a class="lib-txt-link" href="' + esc(u.href) + '" data-card-modal="' + esc(u.key) + '">' + esc(u.key) + " (" + esc(u.title) + ")</a>";
        }).join("")
        + "</div></div>";
    }

    var suspBanner = d.suspect
      ? '<div class="lib-notice-bar err"><span>Flagged suspect' + (d.suspect_reason ? (": " + esc(d.suspect_reason)) : "") + "</span></div>"
      : "";

    var missingAction = d.has_remote_url
      ? (!st.readOnly
        ? '<button type="button" class="ctrl-xs primary" data-spool-fetch-all="1">Download missing spools</button>'
        : '<code class="mono small">autocrank spool fetch</code>')
      : '<div class="small muted">Local pack without a remote URL. Run <code>autocrank spool fetch --from &lt;folder&gt;</code> pointing at a folder containing the <code>.spool</code> file.</div>';
    var stmtBody = d.hydrated
      ? '<div class="lib-spool-stmt prose-body">' + (d.statement_html || esc(d.statement || "")) + "</div>"
      : '<div class="lib-spool-missing-box"><div class="small">Pack file is not downloaded on this machine yet.</div>' + missingAction + "</div>";

    var proofHtml = d.proof_html
      ? '<details class="lib-spool-proof"><summary>Proof / prose</summary><div class="prose-body">' + d.proof_html + "</div></details>"
      : "";

    var extLink = d.url
      ? '<a class="lib-txt-link" href="' + esc(d.url) + '" target="_blank" rel="noopener noreferrer">Open upstream &rarr;</a>'
      : "";

    var showLoc = d.locator && d.locator !== d.title;
    return trailBar
      + '<div class="lib-spool-detail-head">'
      + '<div class="lib-spool-detail-meta mono small muted">' + esc(d.ref) + " &middot; " + esc(d.kind) + " &middot; " + esc(d.state) + " &middot; trust: " + esc(d.trust) + " &middot; sha256:" + esc(String(d.file_sha256 || "").slice(0, 12)) + "</div>"
      + '<h2 class="lib-spool-detail-title">' + esc(d.title) + "</h2>"
      + (showLoc ? '<div class="small muted">' + esc(d.locator) + " " + extLink + "</div>" : extLink)
      + actions
      + "</div>"
      + suspBanner
      + stmtBody
      + proofHtml
      + prereqHtml
      + linksHtml
      + revHtml
      + scopeHtml
      + usedHtml;
  }

  function patchMountBar(st) {
    var slot = document.getElementById("lib-spool-mount-bar-host");
    if (!slot) return;
    slot.innerHTML = renderMountBarHtml(st);
  }

  function patchFiltersBar(st) {
    var slot = document.getElementById("lib-spool-filters-host");
    if (!slot) return;
    slot.innerHTML = renderFiltersBarHtml(st);
    var ui = ensureSpoolState(st);
    var kSel = document.getElementById("lib-spool-kind-filter");
    if (kSel) {
      kSel.onchange = function () {
        ui.kindFilter = kSel.value || "";
        fetchSpoolSearch(st, true, false);
      };
    }
    var cSel = document.getElementById("lib-spool-chapter-filter");
    if (cSel) {
      cSel.onchange = function () {
        ui.chapterFilter = cSel.value || "";
        fetchSpoolSearch(st, true, false);
      };
    }
  }

  function patchResultsColumn(st) {
    var list = document.getElementById("lib-spools-results");
    if (!list) return;
    list.innerHTML = renderResultsHtml(st);
  }

  function spoolMacrosFromDetail(d) {
    var out = {};
    var syms = (d && d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
    syms.forEach(function (s) {
      if (s && s.stem && s.tex) out["\\" + s.stem] = s.tex;
    });
    return out;
  }

  function toggleInlinePeek(st, anchor, refStr) {
    var block = anchor.closest("p, li, .lib-spool-edge-row, .lib-spool-stmt") || anchor;
    var existing = block.nextElementSibling;
    if (existing && existing.classList.contains("lib-spool-peek") && existing.getAttribute("data-peek-ref") === refStr) {
      existing.remove();
      return;
    }
    var box = document.createElement("div");
    box.className = "lib-spool-peek";
    box.setAttribute("data-peek-ref", refStr);
    box.innerHTML = '<div class="lib-spool-peek-head"><span class="mono small muted">Loading ' + esc(refStr) + '…</span><button type="button" class="ctrl-xs" data-spool-peek-close="1">&times;</button></div>';
    block.parentNode.insertBefore(box, block.nextSibling);
    var params = new URLSearchParams({ ref: refStr, t: st.activeThread || "" });
    fetch("/api/spools/item?" + params.toString())
      .then(function (r) { return r.json().then(function (d) { if (!r.ok) throw new Error((d && d.error) || "Failed"); return d; }); })
      .then(function (d) {
        box.innerHTML = '<div class="lib-spool-peek-head">'
          + '<span class="mono small">' + esc(d.ref) + "</span>"
          + '<strong class="small truncate">' + esc(d.title || "") + "</strong>"
          + '<button type="button" class="ctrl-xs" data-spool-select="' + esc(d.ref) + '">Open</button>'
          + '<button type="button" class="ctrl-xs" data-spool-peek-close="1">&times;</button>'
          + "</div>"
          + '<div class="prose-body small">' + (d.statement_html || esc(d.statement || "")) + "</div>";
        var peekMacros = spoolMacrosFromDetail(d);
        box._acExtraMacros = peekMacros;
        if (typeof window.Autocrank.renderMath === "function") {
          window.Autocrank.renderMath(box, peekMacros);
        }
      })
      .catch(function (err) {
        box.innerHTML = '<div class="lib-spool-peek-head"><span class="small t-err">' + esc((err && err.message) || "Could not load peek") + '</span><button type="button" class="ctrl-xs" data-spool-peek-close="1">&times;</button></div>';
      });
  }

  function patchDetailColumn(st) {
    var det = document.getElementById("lib-spools-detail");
    if (!det) return;
    var ui = ensureSpoolState(st);
    var extra = spoolMacrosFromDetail(ui.itemDetail);
    det._acExtraMacros = extra;
    det.innerHTML = renderDetailHtml(st);
    det.scrollTop = 0;
    if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(det, extra);
    det.querySelectorAll("details.lib-spool-proof, details.lib-spool-setup-fold").forEach(function (el) {
      el.addEventListener("toggle", function () {
        if (el.open && typeof window.Autocrank.renderMath === "function") {
          window.Autocrank.renderMath(el, extra);
        }
      });
    });
  }

  L.renderSpoolsTab = function () {
    var st = L.state;
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var cited = (st.snap && st.snap.cited_spools) || [];
    var missing = (st.snap && st.snap.missing_spool_count) || 0;

    var banner = missing > 0
      ? '<div class="lib-spool-banner">'
        + "<span>" + missing + " mounted spool(s) are not downloaded on this machine yet.</span>"
        + (!st.readOnly ? '<button type="button" class="ctrl-xs primary" data-spool-fetch-all="1">Download missing spools</button>' : '<code class="mono small">autocrank spool fetch</code>')
        + "</div>"
      : "";

    var railRows = '<button type="button" class="lib-spool-rail-item' + (ui.activeMount === "" ? " is-active" : "") + '" data-spool-mount="">'
      + '<span>All mounted spools</span><span class="mono small muted">' + spools.length + "</span></button>"
      + '<button type="button" class="lib-spool-rail-item' + (ui.activeMount === "__cited__" ? " is-active" : "") + '" data-spool-mount="__cited__">'
      + '<span>Cited in workspace</span><span class="mono small muted">' + cited.length + "</span></button>";

    spools.forEach(function (m) {
      var act = ui.activeMount === m.mount ? " is-active" : "";
      var dot = m.hydrated ? (m.suspect_count ? "err" : "ok") : "warn";
      railRows += '<button type="button" class="lib-spool-rail-item' + act + '" data-spool-mount="' + esc(m.mount) + '">'
        + '<span class="lib-spool-rail-name"><span class="lib-dot ' + dot + '"></span>@' + esc(m.mount) + "</span>"
        + '<span class="mono small muted">' + esc(m.kind) + " &middot; " + esc(m.trust) + "</span>"
        + "</button>";
    });

    var bodyHtml = !spools.length
      ? renderEmptySpoolsHtml(st)
      : '<div class="lib-spools-grid">'
        + '<aside class="lib-spools-rail" id="lib-spools-rail">' + railRows + "</aside>"
        + '<section class="lib-spools-center">'
        + '<div id="lib-spool-mount-bar-host">' + renderMountBarHtml(st) + "</div>"
        + '<div class="lib-spools-searchbar">'
        + '<input type="text" class="ctrl-sm" id="lib-spools-search-input" value="' + esc(ui.query) + '" placeholder="Search mounted spools… (/)" aria-label="Search mounted spools" autocomplete="off" />'
        + '<div id="lib-spool-filters-host">' + renderFiltersBarHtml(st) + "</div>"
        + "</div>"
        + '<div class="lib-spools-results" id="lib-spools-results">' + renderResultsHtml(st) + "</div>"
        + "</section>"
        + '<section class="lib-spools-detail" id="lib-spools-detail">' + renderDetailHtml(st) + "</section>"
        + "</div>";

    return '<div class="lib-spools-shell" id="lib-spools-shell">'
      + '<div class="lib-spools-subbar">'
      + '<span class="small muted">Spools are read-only reference packs built from settled threads or external math corpora.</span>'
      + "</div>"
      + banner
      + bodyHtml
      + "</div>";
  };

  L.mountSpoolsTab = function (host) {
    var st = L.state;
    var ui = ensureSpoolState(st);
    var shell = document.getElementById("lib-spools-shell");
    var inp = document.getElementById("lib-spools-search-input");
    if (inp) {
      inp.oninput = function (ev) {
        ui.query = ev.target.value;
        if (ui.activeMount === "__cited__") {
          ui.activeMount = "";
          if (shell) {
            shell.querySelectorAll("[data-spool-mount]").forEach(function (b) {
              b.classList.toggle("is-active", (b.getAttribute("data-spool-mount") || "") === "");
            });
          }
          patchMountBar(st);
          fetchSpoolFacets(st);
        }
        if (searchTimer) clearTimeout(searchTimer);
        searchTimer = setTimeout(function () { fetchSpoolSearch(st, true, false); }, 120);
      };
    }
    patchFiltersBar(st);

    if (shell) {
      shell.addEventListener("click", function (ev) {
        var t = ev.target;
        var closePeek = t.closest && t.closest("[data-spool-peek-close]");
        if (closePeek) {
          var pk = closePeek.closest(".lib-spool-peek");
          if (pk) pk.remove();
          return;
        }
        var navBtn = t.closest && t.closest("[data-spool-nav]");
        if (navBtn) {
          var dir = navBtn.getAttribute("data-spool-nav");
          if (dir === "back" && ui.trailIdx > 0) {
            ui.trailIdx -= 1;
            fetchSpoolItem(st, ui.trail[ui.trailIdx], { fromTrail: true });
          } else if (dir === "fwd" && ui.trailIdx < ui.trail.length - 1) {
            ui.trailIdx += 1;
            fetchSpoolItem(st, ui.trail[ui.trailIdx], { fromTrail: true });
          }
          return;
        }
        var crumbBtn = t.closest && t.closest("[data-spool-trail-idx]");
        if (crumbBtn) {
          var idx = parseInt(crumbBtn.getAttribute("data-spool-trail-idx") || "-1", 10);
          if (!isNaN(idx) && idx >= 0 && idx < ui.trail.length) {
            ui.trailIdx = idx;
            fetchSpoolItem(st, ui.trail[idx], { fromTrail: true });
          }
          return;
        }
        var refLink = t.closest && t.closest("#lib-spools-detail a[data-spool-ref]");
        if (refLink && !ev.metaKey && !ev.ctrlKey && !ev.altKey) {
          ev.preventDefault();
          var targetRef = refLink.getAttribute("data-spool-ref") || "";
          if (!targetRef) return;
          if (ev.shiftKey) {
            toggleInlinePeek(st, refLink, targetRef);
          } else {
            fetchSpoolItem(st, targetRef);
          }
          return;
        }
        var mBtn = t.closest && t.closest("[data-spool-mount]");
        if (mBtn) {
          ui.activeMount = mBtn.getAttribute("data-spool-mount") || "";
          ui.kindFilter = "";
          ui.chapterFilter = "";
          shell.querySelectorAll("[data-spool-mount]").forEach(function (b) {
            b.classList.toggle("is-active", (b.getAttribute("data-spool-mount") || "") === ui.activeMount);
          });
          patchMountBar(st);
          fetchSpoolFacets(st);
          if (ui.activeMount === "__cited__") patchResultsColumn(st);
          else fetchSpoolSearch(st, true, false);
          return;
        }
        var loadMore = t.closest && t.closest("[data-spool-load-more]");
        if (loadMore) {
          fetchSpoolSearch(st, true, true);
          return;
        }
        var selBtn = t.closest && t.closest("[data-spool-select]");
        if (selBtn) {
          var r = selBtn.getAttribute("data-spool-select");
          shell.querySelectorAll("[data-spool-select]").forEach(function (b) {
            b.classList.toggle("is-selected", b.getAttribute("data-spool-select") === r);
          });
          fetchSpoolItem(st, r);
          return;
        }
        var copyBtn = t.closest && t.closest("[data-spool-copy-ref]");
        if (copyBtn) {
          var refVal = copyBtn.getAttribute("data-spool-copy-ref") || "";
          if (navigator.clipboard && navigator.clipboard.writeText) {
            navigator.clipboard.writeText(refVal).then(function () {
              if (typeof L.showToast === "function") L.showToast("Copied " + refVal);
            }).catch(function () {
              if (typeof L.showToast === "function") L.showToast(refVal);
            });
          } else if (typeof L.showToast === "function") {
            L.showToast(refVal);
          }
          return;
        }
        var fetchBtn = t.closest && t.closest("[data-spool-fetch-all]");
        if (fetchBtn) {
          fetchBtn.disabled = true;
          postFormJson("/library/spools/fetch", { t: st.activeThread || "" })
            .then(function (d) {
              ui.searchLoaded = false;
              ui.facets.mountKey = "__init__";
              if (typeof L.showToast === "function") L.showToast(d.message || "Downloaded spools");
              if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              fetchBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
          return;
        }
        var remBtn = t.closest && t.closest("[data-spool-remove]");
        if (remBtn) {
          var rm = remBtn.getAttribute("data-spool-remove");
          var citedN = parseInt(remBtn.getAttribute("data-cited-count") || "0", 10) || 0;
          var msg = citedN > 0
            ? ("Remove spool @" + rm + "? " + citedN + " card(s) cite it; removing will mark those links broken until re-mounted.")
            : ("Remove spool @" + rm + " from this workspace?");
          if (!window.confirm(msg)) return;
          remBtn.disabled = true;
          postFormJson("/library/spools/" + encodeURIComponent(rm) + "/remove", {
            force: citedN > 0 ? "1" : "0",
            t: st.activeThread || ""
          }).then(function (d) {
            ui.activeMount = "";
            ui.selectedRef = "";
            ui.itemDetail = null;
            ui.searchLoaded = false;
            ui.facets.mountKey = "__init__";
            if (typeof L.showToast === "function") L.showToast(d.message || ("Removed @" + rm));
            if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
          }).catch(function (err) {
            remBtn.disabled = false;
            if (typeof L.showToast === "function") L.showToast(err.message);
          });
          return;
        }
        var adoptSymBtn = t.closest && t.closest("[data-spool-adopt-sym]");
        if (adoptSymBtn) {
          var symM = adoptSymBtn.getAttribute("data-mount");
          var symStem = adoptSymBtn.getAttribute("data-stem");
          var isConflict = adoptSymBtn.getAttribute("data-conflict") === "1";
          var aliasVal = "";
          if (isConflict) {
            var defAlias = adoptSymBtn.getAttribute("data-suggested-alias") || (symM + "_" + symStem);
            var chosen = window.prompt("Local \\" + symStem + " already exists with a different definition. Adopt under alias:", defAlias);
            if (!chosen || !chosen.trim()) return;
            aliasVal = chosen.trim().replace(/^\\+/, "");
          }
          var th = st.activeThread || "";
          if (!th) return;
          adoptSymBtn.disabled = true;
          fetch("/t/" + encodeURIComponent(th) + "/conventions/adopt-symbol", {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              "X-Autocrank-Csrf": window.Autocrank.csrf || ""
            },
            body: JSON.stringify({ mount: symM, stem: symStem, alias: aliasVal })
          }).then(function (r) {
            return r.json().catch(function () { return {}; }).then(function (d) {
              if (!r.ok || !d.ok) throw new Error((d && d.error) || "Failed to adopt symbol");
              return d;
            });
          }).then(function (d) {
            if (typeof L.showToast === "function") L.showToast("Adopted \\" + d.key + " into thread conventions");
            if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
          }).catch(function (err) {
            adoptSymBtn.disabled = false;
            if (typeof L.showToast === "function") L.showToast(err.message);
          });
          return;
        }
        var adoptBtn = t.closest && t.closest("[data-spool-adopt]");
        if (adoptBtn) {
          var am = adoptBtn.getAttribute("data-mount");
          var aid = adoptBtn.getAttribute("data-id");
          adoptBtn.disabled = true;
          postFormJson("/library/spools/adopt", { thread: st.activeThread || "", mount: am, id: aid, rewire: "1" })
            .then(function (d) {
              if (typeof L.showToast === "function") L.showToast(d.message || "Forked into thread");
              if (d.href) window.location = d.href;
            })
            .catch(function (err) {
              adoptBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
          return;
        }
        var suspBtn = t.closest && t.closest("[data-spool-suspect]");
        if (suspBtn) {
          var val = suspBtn.getAttribute("data-spool-suspect");
          var sm = suspBtn.getAttribute("data-mount");
          var sid = suspBtn.getAttribute("data-id");
          var reason = "";
          if (val === "1") {
            var prompted = window.prompt("Optional reason for flagging suspect:", "");
            if (prompted === null) return;
            reason = prompted;
          }
          suspBtn.disabled = true;
          postFormJson("/library/spools/suspect", { mount: sm, id: sid, suspect: val, reason: reason, t: st.activeThread || "" })
            .then(function (d) {
              if (typeof L.showToast === "function") L.showToast(d.message || "Updated");
              fetchSpoolItem(st, "@" + sm + "/" + sid, { replaceHistory: true });
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              suspBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
          return;
        }
        var trustBtn = t.closest && t.closest("[data-spool-trust]");
        if (trustBtn) {
          var tr = trustBtn.getAttribute("data-spool-trust");
          var tm = trustBtn.getAttribute("data-mount");
          trustBtn.disabled = true;
          postFormJson("/library/spools/" + encodeURIComponent(tm) + "/trust", { trust: tr, t: st.activeThread || "" })
            .then(function (d) {
              if (typeof L.showToast === "function") L.showToast(d.message || "Updated trust");
              if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              trustBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
        }
      });
    }

    fetchSpoolFacets(st);
    if (ui.activeMount !== "__cited__" && !ui.searchLoaded) {
      fetchSpoolSearch(st, true, false);
    }
    if (ui.selectedRef && (!ui.itemDetail || ui.itemDetail.ref !== ui.selectedRef)) {
      fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
    } else if (host && typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(host);
    }
  };
})();
