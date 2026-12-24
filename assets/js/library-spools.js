// Library Spools segment: mounted spools rail, paginated/faceted search, hypertextual item
// reader (click-to-peek prose links, structured edge navigation, reading trail + Back/Forward),
// mount lifecycle, tri-state symbol adoption, trust/suspect/fork dialogs, and download actions.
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
  var searchSeq = 0;
  var facetsSeq = 0;
  var itemSeq = 0;
  var searchCache = new Map();
  var facetsCache = new Map();
  var itemCache = new Map();
  var cacheSig = "";

  function lruGet(map, key) {
    if (!map.has(key)) return undefined;
    var val = map.get(key);
    map.delete(key);
    map.set(key, val);
    return val;
  }

  function lruSet(map, key, val, maxSize) {
    if (map.has(key)) map.delete(key);
    map.set(key, val);
    while (map.size > maxSize) {
      map.delete(map.keys().next().value);
    }
  }

  function clearSpoolCaches() {
    searchCache.clear();
    facetsCache.clear();
    itemCache.clear();
  }

  function fmtCount(n) {
    var v = Number(n) || 0;
    try { return v.toLocaleString(); } catch (_) { return String(v); }
  }

  function currentSpoolSig(st) {
    return ((st.snap && st.snap.spools) || []).map(function (m) {
      return m.mount + ":" + (m.hydrated ? "1" : "0") + ":" + m.trust + ":" + m.file_sha256;
    }).join("|");
  }

  function suggestSpoolAlias(mount, stem) {
    var parts = String(mount || "").split(/[^A-Za-z]+/).filter(Boolean);
    var prefix = "";
    parts.forEach(function (part, idx) {
      var low = part.toLowerCase();
      prefix += idx === 0 ? low : (low.charAt(0).toUpperCase() + low.slice(1));
    });
    if (!prefix) prefix = "spool";
    var stemLetters = String(stem || "").replace(/[^A-Za-z]+/g, "");
    if (!stemLetters) return prefix + "Sym";
    return prefix + stemLetters.charAt(0).toUpperCase() + stemLetters.slice(1);
  }

  function convLedgerHref(st, key, isShared) {
    var th = (st && st.activeThread) || "";
    if (!th || !key) return "";
    var anc = (isShared ? "shared-conv-" : "conv-") + encodeURIComponent(key);
    return "/t/" + encodeURIComponent(th) + "/ledger#" + anc;
  }

  function registerAdoptedMacro(res) {
    if (!res || !res.key) return;
    if (res.tex) {
      window.Autocrank.macros = window.Autocrank.macros || {};
      window.Autocrank.macros["\\" + res.key] = res.tex;
    }
    if (res.origin) {
      window.Autocrank.shellConfig = window.Autocrank.shellConfig || {};
      window.Autocrank.shellConfig.symbolOrigins = window.Autocrank.shellConfig.symbolOrigins || {};
      window.Autocrank.shellConfig.symbolOrigins["\\" + res.key] = {
        key: res.key,
        tex: res.tex || "",
        definition: res.definition || "",
        origin: res.origin
      };
    }
  }

  function ensureSpoolState(st) {
    var sig = currentSpoolSig(st);
    if (cacheSig !== sig) {
      cacheSig = sig;
      clearSpoolCaches();
    }
    if (!st.spoolsUi) {
      var initRef = st.selectedSpoolRef || "";
      var spools = (st.snap && st.snap.spools) || [];
      var initMount = (st.initialSpoolMount && spools.some(function (m) { return m.mount === st.initialSpoolMount; }))
        ? st.initialSpoolMount
        : "";
      st.spoolsUi = {
        activeMount: initMount,
        query: "",
        kindFilter: "",
        chapterFilter: "",
        facets: { cacheKey: "__init__", kinds: [], chapters: [], chaptersByMount: {} },
        focusReader: false,
        hits: [],
        total: 0,
        cappedTotal: null,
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
      st.spoolsUi.facets.cacheKey = "__init__";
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

  function facetsCacheKey(ui) {
    var m = ui.activeMount === "__cited__" ? "__cited__" : (ui.activeMount || "__all__");
    return [m, ui.query || "", ui.kindFilter || "", ui.chapterFilter || ""].join("|");
  }

  function applyFacetsData(st, ui, key, data) {
    var parsed = {
      kinds: (data && Array.isArray(data.kinds)) ? data.kinds : [],
      chapters: (data && Array.isArray(data.chapters)) ? data.chapters : [],
      chaptersByMount: (data && data.chapters_by_mount && typeof data.chapters_by_mount === "object") ? data.chapters_by_mount : {}
    };
    lruSet(facetsCache, cacheSig + "|" + key, parsed, 40);
    ui.facets = {
      cacheKey: key,
      kinds: parsed.kinds,
      chapters: parsed.chapters,
      chaptersByMount: parsed.chaptersByMount
    };
    var pruned = false;
    if (ui.kindFilter && !ui.facets.kinds.some(function (k) { return k[0] === ui.kindFilter; })) {
      ui.kindFilter = "";
      pruned = true;
    }
    if (ui.chapterFilter && !ui.facets.chapters.some(function (ch) { return ch[0] === ui.chapterFilter; })) {
      ui.chapterFilter = "";
      pruned = true;
    }
    patchFiltersBar(st);
    return pruned;
  }

  function fetchSpoolFacets(st) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var key = facetsCacheKey(ui);
    if (!spools.length || ui.activeMount === "__cited__") {
      ui.facets = { cacheKey: key, kinds: [], chapters: [], chaptersByMount: {} };
      patchFiltersBar(st);
      return;
    }
    if (ui.facets.cacheKey === key) return;
    var cachedFacets = lruGet(facetsCache, cacheSig + "|" + key);
    if (cachedFacets) {
      ui.facets = {
        cacheKey: key,
        kinds: cachedFacets.kinds,
        chapters: cachedFacets.chapters,
        chaptersByMount: cachedFacets.chaptersByMount
      };
      patchFiltersBar(st);
      return;
    }
    if (facetsAbort) { try { facetsAbort.abort(); } catch (_) {} }
    facetsAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    var myFacetsSeq = ++facetsSeq;
    var params = new URLSearchParams();
    if (ui.activeMount) params.set("spool", ui.activeMount);
    if (ui.query) params.set("q", ui.query);
    if (ui.kindFilter) params.set("kind", ui.kindFilter);
    if (ui.chapterFilter) params.set("chapter", ui.chapterFilter);
    fetch("/api/spools/facets?" + params.toString(), {
      signal: facetsAbort ? facetsAbort.signal : undefined
    }).then(function (r) {
      if (!r.ok) throw new Error("Facets failed");
      return r.json();
    }).then(function (data) {
      if (myFacetsSeq !== facetsSeq) return;
      var pruned = applyFacetsData(st, ui, key, data);
      if (pruned) {
        ui.facets.cacheKey = "__init__";
        fetchSpoolSearch(st, true, false);
      }
    }).catch(function () {});
  }

  function fetchSpoolSearch(st, force, append) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    if (!spools.length) {
      ui.hits = [];
      ui.total = 0;
      ui.cappedTotal = null;
      ui.hasMore = false;
      ui.offset = 0;
      ui.searchLoaded = true;
      ui.loadingSearch = false;
      return;
    }
    if (!force && ui.loadingSearch) return;
    if (searchAbort) { try { searchAbort.abort(); } catch (_) {} }
    if (!append && facetsAbort) { try { facetsAbort.abort(); } catch (_) {} facetsAbort = null; facetsSeq += 1; }
    var reqOffset = append ? ui.hits.length : 0;
    var sCacheKey = cacheSig + "|" + (ui.activeMount || "__all__") + "|" + (ui.query || "") + "|" + (ui.kindFilter || "") + "|" + (ui.chapterFilter || "");
    if (!append) {
      var cached = lruGet(searchCache, sCacheKey);
      if (cached) {
        searchSeq += 1;
        ui.loadingSearch = false;
        ui.searchLoaded = true;
        ui.hits = cached.hits.slice();
        ui.total = cached.total;
        ui.cappedTotal = cached.cappedTotal;
        ui.hasMore = cached.hasMore;
        ui.offset = ui.hits.length;
        patchSummaryBar(st);
        patchResultsColumn(st, false);
        fetchSpoolFacets(st);
        return;
      }
    }
    searchAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    var mySearchSeq = ++searchSeq;
    ui.loadingSearch = true;
    if (!append) {
      patchSummaryBar(st);
      if (!ui.hits.length) patchResultsColumn(st, false);
    }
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
      if (mySearchSeq !== searchSeq) return;
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      var newHits = (data && Array.isArray(data.hits)) ? data.hits : [];
      ui.hits = append ? ui.hits.concat(newHits) : newHits;
      ui.total = (data && typeof data.total === "number") ? data.total : ui.hits.length;
      ui.cappedTotal = (data && typeof data.capped_total === "number") ? data.capped_total : null;
      ui.hasMore = !!(data && data.has_more);
      ui.offset = ui.hits.length;
      if (!append) {
        lruSet(searchCache, sCacheKey, {
          hits: ui.hits.slice(),
          total: ui.total,
          cappedTotal: ui.cappedTotal,
          hasMore: ui.hasMore
        }, 40);
      }
      patchSummaryBar(st);
      patchResultsColumn(st, append);
      if (!append) {
        if (data && data.facets && !ui.kindFilter && !ui.chapterFilter) {
          applyFacetsData(st, ui, facetsCacheKey(ui), data.facets);
        } else {
          fetchSpoolFacets(st);
        }
      }
    }).catch(function (err) {
      if (mySearchSeq !== searchSeq) return;
      if (err && err.name === "AbortError") return;
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      patchSummaryBar(st);
      patchResultsColumn(st, append);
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
    var preserveView = !!(opts && opts.preserveView);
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
    var iCacheKey = cacheSig + "|" + (st.activeThread || "") + "|" + refStr;
    if (!preserveView) {
      var cachedItem = lruGet(itemCache, iCacheKey);
      if (cachedItem) {
        itemSeq += 1;
        ui.loadingItem = false;
        ui.itemDetail = cachedItem;
        ui.itemError = "";
        if (typeof L.syncUrl === "function") L.syncUrl({ replace: !pushHist });
        patchDetailColumn(st, { preserveView: false });
        return;
      }
    }
    if (itemAbort) { try { itemAbort.abort(); } catch (_) {} }
    itemAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    var myItemSeq = ++itemSeq;
    ui.itemError = "";
    if (!preserveView) {
      ui.loadingItem = true;
      patchDetailColumn(st);
    }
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
      if (myItemSeq !== itemSeq) return;
      lruSet(itemCache, iCacheKey, data, 30);
      ui.loadingItem = false;
      ui.itemDetail = data;
      ui.itemError = "";
      if (data && data.ref && data.ref !== ui.selectedRef) {
        ui.selectedRef = data.ref;
        st.selectedSpoolRef = data.ref;
        if (ui.trailIdx >= 0 && ui.trail[ui.trailIdx]) ui.trail[ui.trailIdx] = data.ref;
      }
      patchDetailColumn(st, { preserveView: preserveView });
    }).catch(function (err) {
      if (myItemSeq !== itemSeq) return;
      if (err && err.name === "AbortError") return;
      ui.loadingItem = false;
      ui.itemError = String((err && err.message) || err || "Failed to load spool item");
      patchDetailColumn(st);
    });
  }

  L.refreshActiveSpoolItem = function () {
    var st = L.state;
    clearSpoolCaches();
    if (!st || !st.spoolsUi || !st.spoolsUi.selectedRef) return;
    fetchSpoolItem(st, st.spoolsUi.selectedRef, { replaceHistory: true, preserveView: true });
  };

  function cleanSnippetText(raw) {
    var s = String(raw || "")
      .replace(/^\s*(?:\.\.\.|…)\s*[A-Za-z0-9_.:/@-]*\|([^|\]]+)\]\]/g, "… $1")
      .replace(/^\s*[A-Za-z0-9_.:/@-]*\|([^|\]]+)\]\]/g, "$1")
      .replace(/\[\[@[^|\]]+\|([^\]]+)\]\]/g, "$1")
      .replace(/\[\[@([^\]]+)\]\]/g, "$1")
      .replace(/\[\[@[^\]]*$/g, "…")
      .replace(/\[([^\]\n]+)\]\([^)\n]*\)/g, "$1")
      .replace(/```[\s\S]*?(?:```|$)/g, "[diagram]")
      .replace(/\[\^\d+\]/g, "")
      .replace(/(^|\n)\s*#{1,6}\s+/g, "$1")
      .replace(/(^|\n)\s*>\s*/g, "$1")
      .replace(/(^|[\s(\[{])_([^_\n]{1,120})_(?=[\s.,;:!?)\]}]|$)/g, "$1$2");
    // Strip unbalanced trailing math span or incomplete command caused by snippet truncation
    s = s.replace(/\$[^$]*$/, function (m) { return m.length < 48 ? m : ""; });
    if (typeof L.texToPlain === "function") {
      s = L.texToPlain(s);
    }
    return s
      .replace(/\\(?:textit|textbf|texttt|textsf|mathsf|mathrm|operatorname|text|emph|mathbf|mathcal|mathfrak|mathscr)\{?/g, "")
      .replace(/\\([A-Za-z]+)/g, "$1")
      .replace(/\\[\s,;!:]/g, " ")
      .replace(/[*`]+/g, "")
      .replace(/\s*\[[^\]]*$/, "…")
      .replace(/\s+/g, " ")
      .trim();
  }

  function highlightSnippetHtml(plain, query) {
    var escaped = esc(plain);
    var q = String(query || "").trim();
    if (!q) return escaped;
    var tokens = q.split(/\s+/).filter(function (w) { return w.length >= 2; }).slice(0, 6);
    if (!tokens.length) return escaped;
    var pat = tokens.map(function (w) {
      return esc(w).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    }).join("|");
    if (!pat) return escaped;
    return escaped.replace(new RegExp("(" + pat + ")", "gi"), '<mark class="lib-spool-hl">$1</mark>');
  }

  function compactRowLocator(locator, id) {
    var loc = String(locator || "").trim();
    if (!loc) return "";
    if (id) {
      var escId = String(id).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      loc = loc.replace(new RegExp("^Tag\\s+" + escId + "\\s*·\\s*", "i"), "");
    }
    return loc.trim();
  }

  function renderEmptySpoolsHtml(st) {
    var addCta = !st.readOnly
      ? '<div class="lib-spools-empty-actions"><button type="button" class="ctrl-sm" data-lib-add-open="1">+ Add your first spool</button></div>'
      : "";
    return '<div class="lib-spools-empty-bed">'
      + '<div class="lib-spools-empty-inner">'
      + '<div class="lib-spools-empty-title">No spools added yet</div>'
      + '<div class="small muted">Spools are read-only reference packs (settled threads or external math corpora such as the Stacks Project). Unlike individual Library sources, pack files stay outside Git in your local cache while <code>spools.toml</code> tracks them for collaborators. Cite any item in an editor with <code>@&lt;name&gt;/&lt;id&gt;</code>.</div>'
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
      if (m.kind === "cards" || m.kind === "corpus") {
        btns += '<button type="button" class="ctrl-xs" data-spool-trust="' + (m.trust === "trusted" ? "adopted" : "trusted") + '" data-mount="' + esc(m.mount) + '">'
          + (m.trust === "trusted" ? "Revert trust" : "Mark trusted") + "</button>";
      }
      btns += '<button type="button" class="ctrl-xs err-b" data-spool-remove="' + esc(m.mount) + '" data-cited-count="' + esc(m.cited_count || 0) + '">Remove</button>';
    }
    return '<div class="lib-spool-mount-bar" id="lib-spool-mount-bar">'
      + '<div class="lib-spool-mount-meta">'
      + '<strong class="mono">@' + esc(m.mount) + "</strong>"
      + '<span class="mono small muted truncate">' + esc(m.pack_name) + " v" + esc(m.version) + " &middot; " + esc(m.trust) + " &middot; " + esc(statusTxt) + "</span>"
      + "</div>"
      + (btns ? ('<div class="lib-spool-mount-btns">' + btns + "</div>") : "")
      + "</div>";
  }

  function renderFiltersBarHtml(st) {
    var ui = ensureSpoolState(st);
    if (ui.activeMount === "__cited__") return "";
    var kinds = ui.facets.kinds || [];
    var chapters = ui.facets.chapters || [];
    if (kinds.length <= 1 && !chapters.length && !ui.kindFilter && !ui.chapterFilter) return "";
    var out = '<div class="lib-spool-filters">';
    if (kinds.length > 1 || ui.kindFilter) {
      out += '<select class="ctrl-xs" id="lib-spool-kind-filter" aria-label="Filter by kind">'
        + '<option value="">All kinds</option>'
        + kinds.map(function (k) {
          var sel = ui.kindFilter === k[0] ? " selected" : "";
          return '<option value="' + esc(k[0]) + '"' + sel + ">" + esc(k[0]) + " (" + k[1] + ")</option>";
        }).join("")
        + "</select>";
    }
    if (chapters.length > 0 || ui.chapterFilter) {
      var byMount = ui.facets.chaptersByMount || {};
      var mountKeys = !ui.activeMount ? Object.keys(byMount).sort() : [];
      var chapOptionsHtml = "";
      if (mountKeys.length >= 2) {
        chapOptionsHtml = mountKeys.map(function (mk) {
          var list = Array.isArray(byMount[mk]) ? byMount[mk] : [];
          if (!list.length) return "";
          return '<optgroup label="@' + esc(mk) + '">'
            + list.map(function (ch) {
              var sel = ui.chapterFilter === ch[0] ? " selected" : "";
              return '<option value="' + esc(ch[0]) + '"' + sel + ">" + esc(ch[0]) + " (" + ch[1] + ")</option>";
            }).join("")
            + "</optgroup>";
        }).join("");
      } else {
        chapOptionsHtml = chapters.map(function (ch) {
          var sel = ui.chapterFilter === ch[0] ? " selected" : "";
          return '<option value="' + esc(ch[0]) + '"' + sel + ">" + esc(ch[0]) + " (" + ch[1] + ")</option>";
        }).join("");
      }
      out += '<select class="ctrl-xs" id="lib-spool-chapter-filter" aria-label="Filter by chapter">'
        + '<option value="">All chapters</option>'
        + chapOptionsHtml
        + "</select>";
    }
    out += "</div>";
    return out;
  }

  function searchPlaceholder(ui) {
    if (ui.activeMount === "__cited__") return "Filter cited items… (/)";
    if (ui.activeMount) return "Search @" + ui.activeMount + "… (/)";
    return "Search mounted spools… (/)";
  }

  function renderSummaryBarHtml(st) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    if (!spools.length) return "";
    if (ui.activeMount === "__cited__") {
      var cited = (st.snap && st.snap.cited_spools) || [];
      var q = (ui.query || "").trim().toLowerCase();
      var shown = q
        ? cited.filter(function (it) { return (it.ref_str + " " + it.title + " " + (it.locator || "")).toLowerCase().indexOf(q) !== -1; }).length
        : cited.length;
      return '<div class="lib-spool-summary">'
        + '<span class="mono small muted">' + shown + (q ? (" of " + cited.length + " cited") : " cited") + "</span>"
        + (q ? '<button type="button" class="lib-txt-link" data-spool-clear-filters="1">Clear</button>' : "")
        + "</div>";
    }
    var hasFilter = !!(ui.query || ui.kindFilter || ui.chapterFilter);
    var countTxt = "";
    if (ui.loadingSearch && (!ui.searchLoaded || !ui.hits.length)) {
      countTxt = ui.activeMount ? ("Searching @" + ui.activeMount + "…") : "Searching…";
    } else if (ui.cappedTotal) {
      var scopeHint = ui.activeMount ? " · filter by chapter" : " · pick a spool or search";
      countTxt = "Top " + fmtCount(ui.cappedTotal) + " of " + fmtCount(ui.total) + (hasFilter ? " matches" : " items") + scopeHint;
    } else {
      var hasCited = ui.hits.some(function (h) { return h && h.in_degree > 0; });
      var sortTag = ui.query ? "Relevance" : (hasCited ? "Most cited" : "Browse");
      var scopeTag = ui.activeMount ? ("@" + ui.activeMount) : "All spools";
      countTxt = fmtCount(ui.total) + (hasFilter ? (ui.total === 1 ? " match" : " matches") : (ui.total === 1 ? " item" : " items")) + " · " + sortTag + " · " + scopeTag;
    }
    if (ui.loadingSearch && ui.hits.length) {
      countTxt += " · updating…";
    }
    return '<div class="lib-spool-summary">'
      + '<span class="mono small muted truncate">' + esc(countTxt) + "</span>"
      + (hasFilter ? '<button type="button" class="lib-txt-link" data-spool-clear-filters="1">Clear</button>' : "")
      + "</div>";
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
      var cq = (ui.query || "").trim().toLowerCase();
      var visCited = cq
        ? cited.filter(function (it) { return (it.ref_str + " " + it.title + " " + (it.locator || "")).toLowerCase().indexOf(cq) !== -1; })
        : cited;
      if (!visCited.length) {
        return '<div class="lib-spools-empty small muted">No cited items match "' + esc(ui.query) + '".</div>';
      }
      return visCited.map(function (it) {
        var on = ui.selectedRef === it.ref_str ? " is-selected" : "";
        var susp = it.suspect ? '<span class="mono t-err">SUSPECT</span>' : "";
        var stateBit = (it.state && it.state !== "corpus") ? (" &middot; " + esc(it.state)) : "";
        var loc = compactRowLocator(it.locator, it.id);
        var metaBits = [];
        if (loc && loc !== it.title) metaBits.push(esc(loc));
        if (it.used_by && it.used_by.length) metaBits.push("used by " + it.used_by.length + (it.used_by.length === 1 ? " card" : " cards"));
        return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(it.ref_str) + '">'
          + '<div class="lib-spool-row-top">'
          + '<span class="mono lib-spool-ref">' + esc(it.ref_str) + "</span>"
          + '<span class="mono small muted">' + esc(it.kind) + stateBit + "</span>"
          + susp
          + "</div>"
          + '<div class="lib-spool-row-title">' + esc(it.title) + "</div>"
          + (metaBits.length ? ('<div class="small muted truncate">' + metaBits.join(" &middot; ") + "</div>") : "")
          + "</button>";
      }).join("");
    }
    if (ui.loadingSearch && !ui.hits.length) {
      var loadScope = ui.activeMount ? ("@" + ui.activeMount) : "mounted spools";
      return '<div class="lib-spools-empty small muted">Searching ' + esc(loadScope) + "…</div>";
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
      var isCorpus = h.spool_kind === "corpus";
      var hideState = !h.state || h.state === "corpus" || (isCorpus && h.state === "unverified");
      var stateBit = hideState ? "" : (" &middot; " + esc(h.state));
      var loc = compactRowLocator(h.locator, h.id);
      var metaParts = [];
      if (loc && loc !== h.title) metaParts.push(esc(loc));
      if (h.in_degree) metaParts.push("cited " + fmtCount(h.in_degree) + "&times; in @" + esc(h.mount));
      var locLine = metaParts.length ? ('<div class="small muted truncate">' + metaParts.join(" &middot; ") + "</div>") : "";
      var snip = cleanSnippetText(h.snippet);
      var snipLine = snip ? ('<div class="lib-spool-row-snip small muted truncate">' + highlightSnippetHtml(snip, ui.query) + "</div>") : "";
      var plainTitle = typeof L.texToPlain === "function" ? L.texToPlain(h.title) : h.title;
      return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(h.ref) + '">'
        + '<div class="lib-spool-row-top">'
        + '<span class="mono lib-spool-ref">' + esc(h.ref) + "</span>"
        + '<span class="mono small muted">' + esc(h.kind) + stateBit + "</span>"
        + susp
        + "</div>"
        + '<div class="lib-spool-row-title" title="' + esc(plainTitle) + '">' + esc(h.title) + "</div>"
        + locLine
        + snipLine
        + "</button>";
    }).join("");
    var pager = "";
    if (ui.total > ui.hits.length || ui.hasMore) {
      var ofTxt = ui.cappedTotal
        ? ("Showing " + fmtCount(ui.hits.length) + " of top " + fmtCount(ui.cappedTotal) + " (" + fmtCount(ui.total) + " total)")
        : ("Showing " + fmtCount(ui.hits.length) + " of " + fmtCount(ui.total));
      pager = '<div class="lib-spool-pager">'
        + '<span class="small muted mono">' + esc(ofTxt) + "</span>"
        + (ui.hasMore ? '<button type="button" class="ctrl-xs" data-spool-load-more="1"' + (ui.loadingSearch ? " disabled" : "") + ">" + (ui.loadingSearch ? "Loading…" : "Load more") + "</button>" : "")
        + "</div>";
    }
    return rowsHtml + pager;
  }

  function renderTrailBarHtml(ui, multiSpool) {
    if (!ui.trail || !ui.trail.length) return "";
    var canBack = ui.trailIdx > 0;
    var canFwd = ui.trailIdx >= 0 && ui.trailIdx < ui.trail.length - 1;
    var crumbs = ui.trail.map(function (refStr, idx) {
      var shortId = multiSpool ? refStr : (refStr.indexOf("/") !== -1 ? refStr.split("/").slice(1).join("/") : refStr);
      var cur = idx === ui.trailIdx ? " is-current" : "";
      return (idx > 0 ? '<span class="small muted">&rsaquo;</span>' : "")
        + '<button type="button" class="lib-spool-crumb mono' + cur + '" data-spool-trail-idx="' + idx + '" title="' + esc(refStr) + '">' + esc(shortId) + "</button>";
    }).join("");
    var focusLbl = ui.focusReader ? "Show list" : "Focus";
    return '<div class="lib-spool-trail">'
      + '<button type="button" class="ctrl-xs" data-spool-focus-toggle="1" aria-pressed="' + (ui.focusReader ? "true" : "false") + '" title="Toggle full-width reading pane">' + focusLbl + "</button>"
      + '<button type="button" class="ctrl-xs" data-spool-nav="back"' + (canBack ? "" : " disabled") + ' title="Previous item (Alt+Left)">&larr;</button>'
      + '<button type="button" class="ctrl-xs" data-spool-nav="fwd"' + (canFwd ? "" : " disabled") + ' title="Next item (Alt+Right)">&rarr;</button>'
      + '<div class="lib-spool-trail-crumbs">' + crumbs + "</div>"
      + '<span class="lib-spool-trail-hint small muted">Click links to peek &middot; Esc closes</span>'
      + "</div>";
  }

  function renderEdgeListSection(heading, edges, extraHint, folded) {
    if (!edges || !edges.length) return "";
    var rows = edges.map(function (e) {
      var r = typeof e === "string" ? e : e.ref;
      var k = typeof e === "string" ? "" : (e.kind || "");
      var t = typeof e === "string" ? "" : (e.title || "");
      return '<div class="lib-spool-edge-row">'
        + '<button type="button" class="lib-spool-edge-toggle" data-spool-peek="' + esc(r) + '" aria-expanded="false" aria-label="Expand statement inline" title="Expand statement inline">&#9656;</button>'
        + '<a class="lib-spool-edge-link" href="/library/' + esc(r) + '" data-spool-ref="' + esc(r) + '" title="Open item (Shift+click to expand inline)">'
        + '<span class="mono lib-spool-ref">' + esc(r) + "</span>"
        + (k ? ('<span class="mono small muted">' + esc(k) + "</span>") : "")
        + '<span class="lib-spool-edge-title truncate">' + esc(t || r) + "</span>"
        + "</a>"
        + "</div>";
    }).join("");
    if (folded) {
      return '<div class="lib-spool-sec"><details class="lib-spool-setup-fold">'
        + '<summary class="lib-spool-sec-h">' + esc(heading) + (extraHint ? (' <span class="muted">(' + esc(extraHint) + ")</span>") : "") + "</summary>"
        + '<div class="lib-spool-links">' + rows + "</div>"
        + "</details></div>";
    }
    return '<div class="lib-spool-sec">'
      + '<div class="lib-spool-sec-h">' + esc(heading) + (extraHint ? (' <span class="muted">(' + esc(extraHint) + ")</span>") : "") + "</div>"
      + '<div class="lib-spool-links">' + rows + "</div>"
      + "</div>";
  }

  function renderDetailHtml(st) {
    var ui = ensureSpoolState(st);
    var multiSpool = ((st.snap && st.snap.spools) || []).length > 1;
    var trailBar = renderTrailBarHtml(ui, multiSpool);
    if (!ui.selectedRef) {
      return '<div class="lib-spools-detail-body"><div class="lib-spools-empty small muted">Select a spool item to inspect its statement, dependencies, standing setup, and workspace usage.</div></div>';
    }
    if (ui.loadingItem) {
      return trailBar + '<div class="lib-spools-detail-body"><div class="lib-spools-empty small muted">Loading ' + esc(ui.selectedRef) + "…</div></div>";
    }
    if (ui.itemError) {
      return trailBar + '<div class="lib-spools-detail-body"><div class="lib-spools-empty small t-err">' + esc(ui.itemError) + "</div></div>";
    }
    var d = ui.itemDetail;
    if (!d) return trailBar;

    var actions = '<div class="lib-spool-actions">'
      + '<button type="button" class="ctrl-xs primary" data-spool-copy-ref="' + esc(d.ref) + '">Copy ' + esc(d.ref) + "</button>";
    if (!st.readOnly) {
      actions += '<button type="button" class="ctrl-xs" data-spool-adopt="1" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '"'
        + (d.hydrated ? ' title="Copy into a thread as an editable local card"' : ' disabled title="Download the spool first"')
        + ">Fork into thread</button>"
        + '<button type="button" class="ctrl-xs' + (d.suspect ? " ok-b" : "") + '" data-spool-suspect="' + (d.suspect ? "0" : "1") + '" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '">'
        + (d.suspect ? "Clear suspect" : "Flag suspect") + "</button>";
    }
    actions += "</div>";

    var syms = (d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
    var stmtSrc = String(d.statement || "");
    var usedSyms = syms.filter(function (s) {
      var escStem = String(s.stem || "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      return escStem && new RegExp("\\\\" + escStem + "(?![A-Za-z])").test(stmtSrc);
    });
    var conflictingUsedSyms = usedSyms.filter(function (s) { return s.adoption_status === "conflict"; });

    var topConflicts = "";
    var setupHref = st.activeThread ? ("/t/" + encodeURIComponent(st.activeThread) + "/ledger?tab=setup") : "";
    if (d.conflicts && d.conflicts.length) {
      topConflicts += d.conflicts.map(function (c) {
        return '<div class="lib-notice-bar warn"><span>Convention conflict on <code>' + esc(c.key) + "</code>: "
          + esc(c.thread_label) + " uses <code>" + esc(c.thread_value) + "</code>, this spool uses <code>" + esc(c.spool_value) + "</code>.</span>"
          + (setupHref && !st.readOnly ? ('<a class="ctrl-xs" href="' + esc(setupHref) + '">Edit setup &rarr;</a>') : "")
          + "</div>";
      }).join("");
    }
    if (conflictingUsedSyms.length) {
      topConflicts += conflictingUsedSyms.map(function (s) {
        var alias = s.suggested_alias || suggestSpoolAlias(d.mount, s.stem);
        var localHref = convLedgerHref(st, s.adopted_key || s.stem, !!s.adopted_shared);
        var stemCode = localHref
          ? ('<a class="lib-txt-link mono" href="' + esc(localHref) + '">\\' + esc(s.stem) + "</a>")
          : ('<code>\\' + esc(s.stem) + "</code>");
        var localVal = s.local_tex || s.local_definition || "custom";
        var spoolVal = s.tex || s.definition || ("\\" + s.stem);
        return '<div class="lib-notice-bar warn"><span>Notation conflict on ' + stemCode + ": local uses <code>" + esc(localVal) + "</code>, @" + esc(d.mount) + " uses <code>" + esc(spoolVal) + "</code>.</span>"
          + (!st.readOnly ? ('<button type="button" class="ctrl-xs" data-spool-adopt-sym="1" data-mount="' + esc(d.mount) + '" data-stem="' + esc(s.stem) + '" data-conflict="1" data-suggested-alias="' + esc(alias) + '">Adopt as \\' + esc(alias) + "</button>") : "")
          + "</div>";
      }).join("");
    }

    var scopeHtml = "";
    if (d.scope) {
      var parts = [];
      var hasAssumptions = !!(d.scope.standing_assumptions_html || (d.scope.standing_assumptions && d.scope.standing_assumptions.trim()));
      if (d.scope.standing_assumptions_html) {
        parts.push('<div class="small"><strong>Assumptions:</strong> ' + d.scope.standing_assumptions_html + "</div>");
      } else if (d.scope.standing_assumptions && d.scope.standing_assumptions.trim()) {
        parts.push('<div class="small"><strong>Assumptions:</strong> ' + esc(d.scope.standing_assumptions) + "</div>");
      }
      var defs = d.scope.defaults || {};
      var dKeys = Object.keys(defs);
      if (dKeys.length) {
        parts.push('<div class="small mono muted">Defaults: ' + dKeys.map(function (k) { return esc(k + "=" + defs[k]); }).join(", ") + "</div>");
      }
      if (syms.length) {
        var renderSymRow = function (s) {
          var stKind = s.adoption_status || (s.already_adopted ? "matched" : "none");
          var symBtn = "";
          if (!st.readOnly) {
            if (stKind === "matched" || stKind === "aliased") {
              var aKey = s.adopted_key || s.stem;
              var cHref = convLedgerHref(st, aKey, !!s.adopted_shared);
              var lbl = stKind === "aliased" ? ("In conventions (\\" + aKey + ")") : "In conventions";
              symBtn = cHref
                ? ('<a class="lib-txt-link mono small" href="' + esc(cHref) + '">' + esc(lbl) + "</a>")
                : ('<span class="mono small muted">' + esc(lbl) + "</span>");
            } else if (stKind === "conflict") {
              var alias = s.suggested_alias || suggestSpoolAlias(d.mount, s.stem);
              symBtn = '<button type="button" class="ctrl-xs warn-b" data-spool-adopt-sym="1" data-mount="' + esc(d.mount)
                + '" data-stem="' + esc(s.stem) + '" data-conflict="1" data-suggested-alias="' + esc(alias)
                + '" title="Local \\' + esc(s.stem) + " differs (" + esc(s.local_tex || s.local_definition || "custom") + ')">Conflict &middot; Adopt as \\' + esc(alias) + "</button>";
            } else {
              symBtn = '<button type="button" class="lib-txt-link" data-spool-adopt-sym="1" data-mount="' + esc(d.mount) + '" data-stem="' + esc(s.stem) + '">+ Adopt</button>';
            }
          }
          var texPreview = '<span class="lib-spool-sym-preview">' + (s.tex ? ("$" + esc(s.tex) + "$") : "") + "</span>";
          return '<div class="lib-spool-sym-row">'
            + '<span class="mono truncate" title="\\' + esc(s.stem) + '">\\' + esc(s.stem) + "</span>"
            + texPreview
            + '<span class="small muted truncate" title="' + esc(s.definition || s.tex) + '">' + esc(s.definition || s.tex) + "</span>"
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
        var quietClean = !topConflicts && !usedSyms.length;
        if (quietClean) {
          var metaBits = [];
          if (hasAssumptions) metaBits.push("assumptions");
          if (dKeys.length) metaBits.push(dKeys.length + (dKeys.length === 1 ? " default" : " defaults"));
          if (syms.length) metaBits.push(syms.length + (syms.length === 1 ? " symbol" : " symbols"));
          var metaSummary = metaBits.join(" · ");
          scopeHtml = '<div class="lib-spool-sec"><details class="lib-spool-setup-fold"><summary class="lib-spool-sec-h">Standing setup'
            + (metaSummary ? (' <span class="muted">(' + esc(metaSummary) + ")</span>") : "")
            + "</summary>" + parts.join("") + "</details></div>";
        } else {
          scopeHtml = '<div class="lib-spool-sec"><div class="lib-spool-sec-h">Standing setup</div>' + parts.join("") + "</div>";
        }
      }
    }

    var isWikiKind = /^(entry|wiki|article|concept|page)$/i.test(String(d.kind || ""));
    var prereqHtml = renderEdgeListSection("Prerequisites", d.deps, d.deps && d.deps.length ? String(d.deps.length) : "", false);
    var linksTotal = typeof d.links_total === "number" ? d.links_total : ((d.links && d.links.length) || 0);
    var linksHint = linksTotal > (d.links || []).length
      ? ("showing " + (d.links || []).length + " of " + linksTotal)
      : (linksTotal ? String(linksTotal) : "");
    var linksHtml = renderEdgeListSection(isWikiKind ? "Links in entry" : "Cited in proof", d.links, linksHint, isWikiKind);
    var revHint = d.reverse_total > (d.reverse_edges || []).length
      ? ("showing " + (d.reverse_edges || []).length + " of " + d.reverse_total)
      : (d.reverse_total ? String(d.reverse_total) : "");
    var revHtml = renderEdgeListSection("Used by in @" + d.mount, d.reverse_edges, revHint, false);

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
        ? '<div class="lib-btn-row"><button type="button" class="ctrl-xs primary" data-spool-fetch-all="1">Download missing spools</button><button type="button" class="ctrl-xs" data-spool-upload-hydrate="' + esc(d.mount) + '">Choose local .spool file</button></div>'
        : '<code class="mono small">autocrank spool fetch</code>')
      : (!st.readOnly
        ? '<div class="small muted">Local pack without a remote URL. Choose the <code>.spool</code> file below or run <code>autocrank spool fetch --from &lt;folder&gt;</code>.</div><button type="button" class="ctrl-xs primary" data-spool-upload-hydrate="' + esc(d.mount) + '">Choose local .spool file</button>'
        : '<div class="small muted">Local pack without a remote URL. Run <code>autocrank spool fetch --from &lt;folder&gt;</code> pointing at a folder containing the <code>.spool</code> file.</div>');
    var stmtBody = d.hydrated
      ? '<div class="lib-spool-stmt prose-body">' + (d.statement_html || esc(d.statement || "")) + "</div>"
      : '<div class="lib-spool-missing-box"><div class="small">Pack file is not downloaded on this machine yet.</div>' + missingAction + "</div>";

    var proofHtml = "";
    if (d.proof_html) {
      proofHtml = isWikiKind
        ? '<div class="lib-spool-wiki-prose prose-body">' + d.proof_html + "</div>"
        : '<details class="lib-spool-proof"><summary>Proof / prose</summary><div class="prose-body">' + d.proof_html + "</div></details>";
    }
    var notesHtml = d.notes_html
      ? '<details class="lib-spool-proof"><summary>' + (isWikiKind ? "Upstream references" : "Notes &amp; references") + '</summary><div class="prose-body">' + d.notes_html + "</div></details>"
      : "";

    var extLink = d.url
      ? '<a class="lib-txt-link" href="' + esc(d.url) + '" target="_blank" rel="noopener noreferrer">Open upstream &rarr;</a>'
      : "";

    var showLoc = d.locator && d.locator !== d.title;
    var detailSpool = ((st.snap && st.snap.spools) || []).find(function (s) { return s.mount === d.mount; });
    var detailIsCorpus = (detailSpool && detailSpool.kind === "corpus") || d.spool_kind === "corpus";
    var stateMeta = (d.state && d.state !== "corpus" && !(detailIsCorpus && d.state === "unverified"))
      ? (" &middot; " + esc(d.state))
      : "";
    var footerSections = isWikiKind
      ? (notesHtml + '<div id="lib-spool-links-anchor"></div>' + prereqHtml + scopeHtml + revHtml + linksHtml + usedHtml)
      : (notesHtml + '<div id="lib-spool-links-anchor"></div>' + prereqHtml + linksHtml + scopeHtml + revHtml + usedHtml);
    return trailBar
      + '<div class="lib-spools-detail-body">'
      + '<div class="lib-spool-detail-head">'
      + '<div class="lib-spool-detail-meta mono small muted">' + esc(d.ref) + " &middot; " + esc(d.kind) + stateMeta + " &middot; trust: " + esc(d.trust) + " &middot; pack sha256:" + esc(String(d.file_sha256 || "").slice(0, 12)) + "</div>"
      + '<h2 class="lib-spool-detail-title">' + esc(d.title) + "</h2>"
      + (showLoc ? ('<div class="small muted">' + esc(d.locator) + (extLink ? (" &middot; " + extLink) : "") + "</div>") : extLink)
      + actions
      + "</div>"
      + (suspBanner || topConflicts ? ('<div class="lib-spool-alerts">' + suspBanner + topConflicts + "</div>") : "")
      + '<div id="lib-spool-toc-host"></div>'
      + stmtBody
      + proofHtml
      + footerSections
      + "</div>";
  }

  function patchMountBar(st) {
    var slot = document.getElementById("lib-spool-mount-bar-host");
    if (!slot) return;
    slot.innerHTML = renderMountBarHtml(st);
  }

  function patchSummaryBar(st) {
    var slot = document.getElementById("lib-spool-summary-host");
    if (!slot) return;
    slot.innerHTML = renderSummaryBarHtml(st);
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

  function patchResultsColumn(st, isAppend) {
    var list = document.getElementById("lib-spools-results");
    if (!list) return;
    list.innerHTML = renderResultsHtml(st);
    if (typeof window.Autocrank.renderMathLazy === "function") {
      window.Autocrank.renderMathLazy(list, list.querySelectorAll(".lib-spool-row-title"), {
        atTop: !isAppend,
        eagerCount: 15,
        eagerMargin: 350,
        rootMargin: "350px 0px"
      });
    }
  }

  function spoolMacrosFromDetail(d) {
    var out = {};
    var syms = (d && d.scope && Array.isArray(d.scope.symbols)) ? d.scope.symbols : [];
    syms.forEach(function (s) {
      if (s && s.stem && s.tex) out["\\" + s.stem] = s.tex;
    });
    return out;
  }

  function setEdgeToggleOpen(block, isOpen) {
    if (!block || !block.querySelector) return;
    var btn = block.querySelector(".lib-spool-edge-toggle");
    if (!btn) return;
    btn.setAttribute("aria-expanded", isOpen ? "true" : "false");
    btn.innerHTML = isOpen ? "&#9662;" : "&#9656;";
  }

  function loadPeekIntoBox(st, box, refStr, hist) {
    box.setAttribute("data-peek-ref", refStr);
    box._peekHistory = hist;
    var backHtml = hist.length
      ? '<button type="button" class="ctrl-xs" data-spool-peek-back="1" title="Back in peek">&larr;</button>'
      : "";
    box.innerHTML = '<div class="lib-spool-peek-head">' + backHtml + '<span class="mono small muted">Loading ' + esc(refStr) + '…</span><button type="button" class="ctrl-xs" data-spool-peek-close="1">&times;</button></div>';
    var params = new URLSearchParams({ ref: refStr, t: st.activeThread || "", peek: "1" });
    fetch("/api/spools/item?" + params.toString())
      .then(function (r) { return r.json().then(function (d) { if (!r.ok) throw new Error((d && d.error) || "Failed"); return d; }); })
      .then(function (d) {
        var isWiki = /^(entry|wiki|article|concept|page)$/i.test(String(d.kind || ""));
        box.classList.toggle("is-wiki", isWiki);
        box.innerHTML = '<div class="lib-spool-peek-head">'
          + backHtml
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
        box.innerHTML = '<div class="lib-spool-peek-head">' + backHtml + '<span class="small t-err">' + esc((err && err.message) || "Could not load peek") + '</span><button type="button" class="ctrl-xs" data-spool-peek-close="1">&times;</button></div>';
      });
  }

  function toggleInlinePeek(st, anchor, refStr) {
    var parentPeek = anchor.closest && anchor.closest(".lib-spool-peek");
    if (parentPeek) {
      var prevRef = parentPeek.getAttribute("data-peek-ref") || "";
      if (prevRef === refStr) return;
      var hist = Array.isArray(parentPeek._peekHistory) ? parentPeek._peekHistory.slice() : [];
      if (prevRef) hist.push(prevRef);
      loadPeekIntoBox(st, parentPeek, refStr, hist);
      return;
    }
    var block = anchor.closest("p, li, .lib-spool-edge-row, .lib-spool-stmt") || anchor;
    var existing = block.nextElementSibling;
    if (existing && existing.classList.contains("lib-spool-peek")) {
      var sameRef = existing.getAttribute("data-peek-ref") === refStr;
      existing.remove();
      if (sameRef) {
        setEdgeToggleOpen(block, false);
        return;
      }
    }
    setEdgeToggleOpen(block, true);
    var box = document.createElement("div");
    box.className = "lib-spool-peek";
    block.parentNode.insertBefore(box, block.nextSibling);
    loadPeekIntoBox(st, box, refStr, []);
  }

  function buildDetailToc(det, bodyEl) {
    var host = det.querySelector("#lib-spool-toc-host");
    if (!host || !bodyEl) return;
    var headings = Array.prototype.slice.call(det.querySelectorAll(".lib-spool-stmt h2, .lib-spool-stmt h3, .lib-spool-wiki-prose h2, .lib-spool-wiki-prose h3"));
    if (headings.length < 2) return;
    var btns = [];
    headings.slice(0, 12).forEach(function (h, idx) {
      var txt = (h.textContent || "").trim();
      if (!txt) return;
      var tid = "lib-spool-sec-" + idx;
      h.setAttribute("data-spool-toc-target", tid);
      btns.push('<button type="button" class="lib-spool-toc-btn" data-spool-toc-jump="' + tid + '">' + esc(txt.length > 28 ? (txt.slice(0, 27) + "…") : txt) + "</button>");
    });
    var linksAnchor = det.querySelector("#lib-spool-links-anchor");
    if (linksAnchor) {
      btns.push('<button type="button" class="lib-spool-toc-btn" data-spool-toc-jump="lib-spool-links-anchor">Setup &amp; links</button>');
    }
    if (btns.length < 2) return;
    host.innerHTML = '<div class="lib-spool-toc" role="navigation" aria-label="Jump to section">' + btns.join("") + "</div>";
  }

  function patchDetailColumn(st, opts) {
    var det = document.getElementById("lib-spools-detail");
    if (!det) return;
    var ui = ensureSpoolState(st);
    var preserve = !!(opts && opts.preserveView);
    var savedScroll = 0;
    var openDetails = [];
    if (preserve) {
      var prevBody = det.querySelector(".lib-spools-detail-body");
      savedScroll = prevBody ? prevBody.scrollTop : det.scrollTop;
      det.querySelectorAll("details").forEach(function (el, idx) {
        if (el.open) openDetails.push(idx);
      });
    }
    var extra = spoolMacrosFromDetail(ui.itemDetail);
    det._acExtraMacros = extra;
    det.innerHTML = renderDetailHtml(st);
    if (preserve && openDetails.length) {
      var nextDetails = det.querySelectorAll("details");
      openDetails.forEach(function (idx) {
        if (nextDetails[idx]) nextDetails[idx].open = true;
      });
    }
    var bodyEl = det.querySelector(".lib-spools-detail-body");
    buildDetailToc(det, bodyEl);
    if (bodyEl) bodyEl.scrollTop = preserve ? savedScroll : 0;
    else det.scrollTop = preserve ? savedScroll : 0;
    if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(det, extra);
    det.querySelectorAll("details.lib-spool-proof, details.lib-spool-setup-fold").forEach(function (el) {
      el.addEventListener("toggle", function () {
        if (el.open && typeof window.Autocrank.renderMath === "function") {
          window.Autocrank.renderMath(el, extra);
        }
      });
    });
  }

  function openForkSpoolModal(st, d) {
    if (!d || typeof L.openGenericModal !== "function") return;
    var threads = (st.snap && st.snap.threads) || [];
    var citers = Array.isArray(d.used_by) ? d.used_by : [];
    var threadOpts = threads.map(function (t) {
      return '<option value="' + esc(t.slug) + '"' + (t.slug === st.activeThread ? " selected" : "") + ">"
        + esc(t.slug + (t.title ? (" (" + t.title + ")") : "")) + "</option>";
    }).join("");
    var rewireBlock = citers.length
      ? '<label class="lib-check-row"><input type="checkbox" class="lib-chk" name="rewire" value="1" />'
        + "<span>Update citations on " + citers.length + " citing " + (citers.length === 1 ? "card" : "cards")
        + " (" + esc(citers.slice(0, 4).map(function (c) { return c.key; }).join(", "))
        + (citers.length > 4 ? (", +" + (citers.length - 4) + " more") : "")
        + ") to point to the new card. Updating citations marks their checks and referees stale; locked cards are skipped.</span></label>"
      : '<div class="small muted">No workspace cards currently cite this item.</div>';
    var body = '<form id="lib-spool-fork-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="small muted">Creates an editable local card with this statement, auto-adopts non-colliding macros used in the statement, and wires direct spool links. The proof starts blank for independent verification.</div>'
      + '<label>Target thread<select name="thread">' + threadOpts + "</select></label>"
      + rewireBlock
      + '<div id="lib-spool-fork-err" class="alert error" hidden></div></form>';
    var foot = '<span></span><div class="lib-btn-row">'
      + '<button type="button" class="ctrl-sm ghost" id="lib-spool-fork-cancel">Cancel</button>'
      + '<button type="submit" form="lib-spool-fork-form" class="ctrl-sm primary" id="lib-spool-fork-submit">Create local card</button></div>';
    L.openGenericModal("Fork spool item into thread", '<code class="mono small muted">' + esc(d.ref) + "</code>", body, foot, function () {
      var cBtn = document.getElementById("lib-spool-fork-cancel");
      if (cBtn) cBtn.onclick = L.closeGenericModal;
      var form = document.getElementById("lib-spool-fork-form");
      if (!form) return;
      form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = document.getElementById("lib-spool-fork-submit");
        if (sub) sub.disabled = true;
        var fd = new FormData(form);
        var targetThread = String(fd.get("thread") || st.activeThread || "");
        var doRewire = fd.get("rewire") ? "1" : "0";
        postFormJson("/library/spools/adopt", {
          thread: targetThread,
          mount: d.mount,
          id: d.id,
          rewire: doRewire
        }).then(function (res) {
          L.closeGenericModal();
          if (typeof L.showToast === "function") L.showToast(res.message || "Forked into thread");
          if (res.href) window.location = res.href;
        }).catch(function (err) {
          var eb = document.getElementById("lib-spool-fork-err");
          if (eb) { eb.hidden = false; eb.textContent = (err && err.message) || "Failed to fork spool item."; }
          if (sub) sub.disabled = false;
        });
      };
    });
  }

  function openSuspectSpoolModal(st, d, nextVal) {
    if (!d || typeof L.openGenericModal !== "function") return;
    if (nextVal !== "1") {
      postFormJson("/library/spools/suspect", { mount: d.mount, id: d.id, suspect: "0", reason: "", t: st.activeThread || "" })
        .then(function (res) {
          if (typeof L.showToast === "function") L.showToast(res.message || "Cleared suspect flag");
          fetchSpoolItem(st, "@" + d.mount + "/" + d.id, { replaceHistory: true, preserveView: true });
          if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
        })
        .catch(function (err) {
          if (typeof L.showToast === "function") L.showToast((err && err.message) || "Failed to clear suspect flag");
        });
      return;
    }
    var body = '<form id="lib-spool-susp-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="small muted">Flagging pauses dependent Frontier and Cook runs until cleared. Does not alter the spool file or item hashes.</div>'
      + '<label>Reason (optional)<input type="text" name="reason" id="lib-spool-susp-reason" placeholder="e.g. missing hypothesis or sign typo" autocomplete="off" /></label>'
      + '<div id="lib-spool-susp-err" class="alert error" hidden></div></form>';
    var foot = '<span></span><div class="lib-btn-row">'
      + '<button type="button" class="ctrl-sm ghost" id="lib-spool-susp-cancel">Cancel</button>'
      + '<button type="submit" form="lib-spool-susp-form" class="ctrl-sm btn-danger" id="lib-spool-susp-submit">Flag as suspect</button></div>';
    L.openGenericModal("Flag spool item as suspect", '<code class="mono small muted">' + esc(d.ref) + "</code>", body, foot, function () {
      var cBtn = document.getElementById("lib-spool-susp-cancel");
      if (cBtn) cBtn.onclick = L.closeGenericModal;
      var rInp = document.getElementById("lib-spool-susp-reason");
      if (rInp) rInp.focus();
      var form = document.getElementById("lib-spool-susp-form");
      if (!form) return;
      form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = document.getElementById("lib-spool-susp-submit");
        if (sub) sub.disabled = true;
        var reason = (rInp && rInp.value) ? rInp.value.trim() : "";
        postFormJson("/library/spools/suspect", { mount: d.mount, id: d.id, suspect: "1", reason: reason, t: st.activeThread || "" })
          .then(function (res) {
            L.closeGenericModal();
            if (typeof L.showToast === "function") L.showToast(res.message || "Flagged as suspect");
            fetchSpoolItem(st, "@" + d.mount + "/" + d.id, { replaceHistory: true, preserveView: true });
            if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
          })
          .catch(function (err) {
            var eb = document.getElementById("lib-spool-susp-err");
            if (eb) { eb.hidden = false; eb.textContent = (err && err.message) || "Failed to flag suspect."; }
            if (sub) sub.disabled = false;
          });
      };
    });
  }

  function openAdoptAliasModal(st, d, sym, defAlias) {
    if (!d || typeof L.openGenericModal !== "function") return;
    var localDesc = (sym && (sym.local_tex || sym.local_definition)) || "(custom local definition)";
    var spoolDesc = (sym && (sym.tex || sym.definition)) || ("\\" + (sym ? sym.stem : ""));
    var body = '<form id="lib-spool-alias-form" class="form-stack" data-no-dirty="1" data-js-submit="1">'
      + '<div class="small muted">Local <code>\\' + esc(sym.stem) + "</code> already exists with a different definition. Choose a new macro name to adopt @" + esc(d.mount) + "'s version alongside it.</div>"
      + '<div class="ac-conflict-row"><span class="mono small muted">Local</span><code class="mono small truncate">' + esc(localDesc) + "</code></div>"
      + '<div class="ac-conflict-row"><span class="mono small muted">@' + esc(d.mount) + '</span><code class="mono small truncate">' + esc(spoolDesc) + "</code></div>"
      + '<label>Alias macro name (without leading backslash)<input type="text" class="mono" name="alias" id="lib-spool-alias-inp" value="' + esc(defAlias) + '" required autocomplete="off" /></label>'
      + '<div id="lib-spool-alias-err" class="alert error" hidden></div></form>';
    var foot = '<span></span><div class="lib-btn-row">'
      + '<button type="button" class="ctrl-sm ghost" id="lib-spool-alias-cancel">Cancel</button>'
      + '<button type="submit" form="lib-spool-alias-form" class="ctrl-sm primary" id="lib-spool-alias-submit">Adopt alias</button></div>';
    L.openGenericModal("Adopt conflicting symbol under alias", '<code class="mono small muted">\\' + esc(sym.stem) + "</code>", body, foot, function () {
      var cBtn = document.getElementById("lib-spool-alias-cancel");
      if (cBtn) cBtn.onclick = L.closeGenericModal;
      var inp = document.getElementById("lib-spool-alias-inp");
      if (inp) { inp.focus(); inp.select(); }
      var form = document.getElementById("lib-spool-alias-form");
      if (!form) return;
      form.onsubmit = function (ev) {
        ev.preventDefault();
        var sub = document.getElementById("lib-spool-alias-submit");
        var chosen = ((inp && inp.value) || "").trim().replace(/^\\+/, "");
        if (!chosen || !st.activeThread) return;
        if (sym && sym.tex && !/^[A-Za-z]+$/.test(chosen)) {
          var eb0 = document.getElementById("lib-spool-alias-err");
          if (eb0) { eb0.hidden = false; eb0.textContent = "TeX macro names must use ASCII letters only (no underscores or digits), e.g. " + defAlias + "."; }
          return;
        }
        if (sub) sub.disabled = true;
        fetch("/t/" + encodeURIComponent(st.activeThread) + "/conventions/adopt-symbol", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Autocrank-Csrf": window.Autocrank.csrf || ""
          },
          body: JSON.stringify({ mount: d.mount, stem: sym.stem, alias: chosen })
        }).then(function (r) {
          return r.json().catch(function () { return {}; }).then(function (res) {
            if (!r.ok || !res.ok) throw new Error((res && res.error) || "Failed to adopt symbol");
            return res;
          });
        }).then(function (res) {
          L.closeGenericModal();
          registerAdoptedMacro(res);
          if (typeof L.showToast === "function") L.showToast("Adopted \\" + res.key + " into thread conventions");
          fetchSpoolItem(st, d.ref, { replaceHistory: true, preserveView: true });
        }).catch(function (err) {
          var eb = document.getElementById("lib-spool-alias-err");
          if (eb) { eb.hidden = false; eb.textContent = (err && err.message) || "Failed to adopt alias."; }
          if (sub) sub.disabled = false;
        });
      };
    });
  }

  L.openSpoolRefFromPopstate = function (refStr) {
    var st = L.state;
    if (!st) return;
    var ui = ensureSpoolState(st);
    if (!refStr) {
      ui.selectedRef = "";
      ui.itemDetail = null;
      patchDetailColumn(st);
      return;
    }
    var idx = ui.trail.indexOf(refStr);
    if (idx !== -1) {
      ui.trailIdx = idx;
    } else {
      ui.trail.push(refStr);
      if (ui.trail.length > 16) ui.trail = ui.trail.slice(ui.trail.length - 16);
      ui.trailIdx = ui.trail.length - 1;
    }
    fetchSpoolItem(st, refStr, { fromTrail: true, replaceHistory: true });
  };

  L.handleSpoolsKeydown = function (ev) {
    var st = L.state;
    if (!st || st.tab !== "spools") return false;
    var ui = ensureSpoolState(st);
    if (ev.key === "Escape") {
      var peeks = document.querySelectorAll("#lib-spools-detail .lib-spool-peek");
      if (peeks.length) {
        var newest = peeks[peeks.length - 1];
        setEdgeToggleOpen(newest.previousElementSibling, false);
        newest.remove();
        ev.preventDefault();
        return true;
      }
      return false;
    }
    if (ev.altKey && !ev.ctrlKey && !ev.metaKey && !ev.shiftKey) {
      if (ev.key === "ArrowLeft" && ui.trailIdx > 0) {
        ev.preventDefault();
        ui.trailIdx -= 1;
        fetchSpoolItem(st, ui.trail[ui.trailIdx], { fromTrail: true });
        return true;
      }
      if (ev.key === "ArrowRight" && ui.trailIdx >= 0 && ui.trailIdx < ui.trail.length - 1) {
        ev.preventDefault();
        ui.trailIdx += 1;
        fetchSpoolItem(st, ui.trail[ui.trailIdx], { fromTrail: true });
        return true;
      }
      return false;
    }
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return false;
    if (ev.key === "j" || ev.key === "k") {
      var rows = Array.prototype.slice.call(document.querySelectorAll("#lib-spools-results .lib-spool-row[data-spool-select]"));
      if (!rows.length) return false;
      ev.preventDefault();
      var curIdx = rows.findIndex(function (r) { return r.getAttribute("data-spool-select") === ui.selectedRef; });
      var nextIdx = ev.key === "j"
        ? (curIdx < 0 ? 0 : Math.min(rows.length - 1, curIdx + 1))
        : (curIdx < 0 ? 0 : Math.max(0, curIdx - 1));
      var target = rows[nextIdx];
      if (!target) return true;
      var refStr = target.getAttribute("data-spool-select") || "";
      rows.forEach(function (r) { r.classList.toggle("is-selected", r === target); });
      if (target.scrollIntoView) target.scrollIntoView({ block: "nearest" });
      if (refStr && refStr !== ui.selectedRef) fetchSpoolItem(st, refStr, { fromTrail: true, replaceHistory: true });
      return true;
    }
    return false;
  };

  L.renderSpoolsTab = function () {
    var st = L.state;
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var cited = (st.snap && st.snap.cited_spools) || [];
    var missing = (st.snap && st.snap.missing_spool_count) || 0;

    var banner = missing > 0
      ? '<div class="lib-spool-banner">'
        + "<span>" + missing + (missing === 1 ? " mounted spool is" : " mounted spools are") + " not downloaded on this machine yet.</span>"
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
        + '<span class="mono small muted">' + esc(m.trust) + "</span>"
        + "</button>";
    });

    var bodyHtml = !spools.length
      ? renderEmptySpoolsHtml(st)
      : '<div class="lib-spools-grid' + (ui.focusReader ? " is-focus-reader" : "") + '" id="lib-spools-grid">'
        + '<aside class="lib-spools-rail" id="lib-spools-rail">' + railRows + "</aside>"
        + '<section class="lib-spools-center">'
        + '<div id="lib-spool-mount-bar-host">' + renderMountBarHtml(st) + "</div>"
        + '<div class="lib-spools-searchbar">'
        + '<input type="text" class="ctrl-sm" id="lib-spools-search-input" value="' + esc(ui.query) + '" placeholder="' + esc(searchPlaceholder(ui)) + '" aria-label="Search mounted spools" autocomplete="off" />'
        + '<div id="lib-spool-filters-host">' + renderFiltersBarHtml(st) + "</div>"
        + '<div id="lib-spool-summary-host">' + renderSummaryBarHtml(st) + "</div>"
        + "</div>"
        + '<div class="lib-spools-results" id="lib-spools-results">' + renderResultsHtml(st) + "</div>"
        + "</section>"
        + '<section class="lib-spools-detail" id="lib-spools-detail">' + renderDetailHtml(st) + "</section>"
        + "</div>";

    return '<div class="lib-spools-shell" id="lib-spools-shell">'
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
          patchSummaryBar(st);
          patchResultsColumn(st);
          return;
        }
        if (searchTimer) clearTimeout(searchTimer);
        var trimmedLen = (ui.query || "").trim().length;
        var delayMs = trimmedLen === 1 ? 400 : 180;
        searchTimer = setTimeout(function () {
          fetchSpoolSearch(st, true, false);
        }, delayMs);
      };
      inp.onkeydown = function (ev) {
        if (ev.key === "Enter") {
          ev.preventDefault();
          if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
          if (ui.activeMount === "__cited__") {
            patchSummaryBar(st);
            patchResultsColumn(st, false);
          } else {
            fetchSpoolSearch(st, true, false);
          }
        } else if (ev.key === "Escape") {
          ev.stopPropagation();
          if (ui.query) {
            ui.query = "";
            inp.value = "";
            if (searchTimer) clearTimeout(searchTimer);
            if (ui.activeMount === "__cited__") {
              patchSummaryBar(st);
              patchResultsColumn(st);
            } else {
              fetchSpoolSearch(st, true, false);
            }
          } else {
            inp.blur();
          }
        }
      };
    }
    patchFiltersBar(st);

    if (shell) {
      shell.addEventListener("click", function (ev) {
        var t = ev.target;
        var closePeek = t.closest && t.closest("[data-spool-peek-close]");
        if (closePeek) {
          var pk = closePeek.closest(".lib-spool-peek");
          if (pk) {
            setEdgeToggleOpen(pk.previousElementSibling, false);
            pk.remove();
          }
          return;
        }
        var peekBack = t.closest && t.closest("[data-spool-peek-back]");
        if (peekBack) {
          var pk2 = peekBack.closest(".lib-spool-peek");
          if (pk2 && Array.isArray(pk2._peekHistory) && pk2._peekHistory.length) {
            var prevH = pk2._peekHistory.slice();
            var prevR = prevH.pop();
            if (prevR) loadPeekIntoBox(st, pk2, prevR, prevH);
          }
          return;
        }
        var focusBtn = t.closest && t.closest("[data-spool-focus-toggle]");
        if (focusBtn) {
          ui.focusReader = !ui.focusReader;
          var grid = document.getElementById("lib-spools-grid");
          if (grid) grid.classList.toggle("is-focus-reader", ui.focusReader);
          focusBtn.setAttribute("aria-pressed", ui.focusReader ? "true" : "false");
          focusBtn.textContent = ui.focusReader ? "Show list" : "Focus";
          return;
        }
        var tocBtn = t.closest && t.closest("[data-spool-toc-jump]");
        if (tocBtn) {
          var tid = tocBtn.getAttribute("data-spool-toc-jump") || "";
          var bodyEl = document.querySelector("#lib-spools-detail .lib-spools-detail-body");
          var targetEl = tid === "lib-spool-links-anchor"
            ? document.getElementById("lib-spool-links-anchor")
            : document.querySelector('#lib-spools-detail [data-spool-toc-target="' + tid + '"]');
          if (bodyEl && targetEl) {
            var topOff = targetEl.getBoundingClientRect().top - bodyEl.getBoundingClientRect().top + bodyEl.scrollTop - 44;
            bodyEl.scrollTo({ top: Math.max(0, topOff), behavior: "smooth" });
          }
          return;
        }
        var clearBtn = t.closest && t.closest("[data-spool-clear-filters]");
        if (clearBtn) {
          ui.query = "";
          ui.kindFilter = "";
          ui.chapterFilter = "";
          var sInp = document.getElementById("lib-spools-search-input");
          if (sInp) sInp.value = "";
          if (ui.activeMount === "__cited__") {
            patchSummaryBar(st);
            patchResultsColumn(st);
          } else {
            fetchSpoolSearch(st, true, false);
          }
          return;
        }
        var peekBtn = t.closest && t.closest("[data-spool-peek]");
        if (peekBtn) {
          var pRef = peekBtn.getAttribute("data-spool-peek") || "";
          if (pRef) toggleInlinePeek(st, peekBtn, pRef);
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
          var inEdgeRow = !!refLink.closest(".lib-spool-edge-row");
          if (inEdgeRow) {
            if (ev.shiftKey) toggleInlinePeek(st, refLink, targetRef);
            else fetchSpoolItem(st, targetRef);
          } else {
            if (ev.shiftKey) fetchSpoolItem(st, targetRef);
            else toggleInlinePeek(st, refLink, targetRef);
          }
          return;
        }
        var mBtn = t.closest && t.closest("[data-spool-mount]");
        if (mBtn) {
          var nextMount = mBtn.getAttribute("data-spool-mount") || "";
          ui.activeMount = nextMount;
          ui.kindFilter = "";
          ui.chapterFilter = "";
          if (searchTimer) { clearTimeout(searchTimer); searchTimer = null; }
          if (searchAbort) { try { searchAbort.abort(); } catch (_) {} searchAbort = null; }
          if (facetsAbort) { try { facetsAbort.abort(); } catch (_) {} facetsAbort = null; }
          searchSeq += 1;
          facetsSeq += 1;
          ui.hits = [];
          ui.total = 0;
          ui.cappedTotal = null;
          ui.hasMore = false;
          ui.offset = 0;
          ui.searchLoaded = false;
          ui.loadingSearch = (nextMount !== "__cited__");
          ui.facets = { cacheKey: "__init__", kinds: [], chapters: [], chaptersByMount: {} };
          shell.querySelectorAll("[data-spool-mount]").forEach(function (b) {
            b.classList.toggle("is-active", (b.getAttribute("data-spool-mount") || "") === ui.activeMount);
          });
          var sInp2 = document.getElementById("lib-spools-search-input");
          if (sInp2) sInp2.setAttribute("placeholder", searchPlaceholder(ui));
          patchMountBar(st);
          patchFiltersBar(st);
          patchSummaryBar(st);
          patchResultsColumn(st);
          if (ui.activeMount === "__cited__") fetchSpoolFacets(st);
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
          var copyMsg = "Copied " + refVal + " (paste in a card or type @ in any editor)";
          if (navigator.clipboard && navigator.clipboard.writeText) {
            navigator.clipboard.writeText(refVal).then(function () {
              if (typeof L.showToast === "function") L.showToast(copyMsg);
            }).catch(function () {
              if (typeof L.showToast === "function") L.showToast(refVal);
            });
          } else if (typeof L.showToast === "function") {
            L.showToast(refVal);
          }
          return;
        }
        var upHydrateBtn = t.closest && t.closest("[data-spool-upload-hydrate]");
        if (upHydrateBtn) {
          var hm = upHydrateBtn.getAttribute("data-spool-upload-hydrate") || "";
          if (!hm) return;
          var picker = document.createElement("input");
          picker.type = "file";
          picker.accept = ".spool";
          picker.onchange = function () {
            var file = picker.files && picker.files[0];
            if (!file) return;
            upHydrateBtn.disabled = true;
            var prevTxt = upHydrateBtn.textContent;
            upHydrateBtn.textContent = "Verifying…";
            fetch("/library/spools/upload?hydrate_mount=" + encodeURIComponent(hm), {
              method: "POST",
              headers: {
                "Content-Type": "application/octet-stream",
                "X-Autocrank-Csrf": window.Autocrank.csrf || "",
                "Accept": "application/json"
              },
              body: file
            }).then(function (r) {
              return r.json().catch(function () { return {}; }).then(function (data) {
                if (!r.ok || data.ok === false) throw new Error((data && data.error) || "Upload failed");
                return data;
              });
            }).then(function (d) {
              ui.searchLoaded = false;
              ui.facets.cacheKey = "__init__";
              if (typeof L.showToast === "function") L.showToast(d.message || ("Loaded @" + hm));
              if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            }).catch(function (err) {
              upHydrateBtn.disabled = false;
              upHydrateBtn.textContent = prevTxt;
              if (typeof L.showToast === "function") L.showToast((err && err.message) || "Failed to load local spool");
            });
          };
          picker.click();
          return;
        }
        var fetchBtn = t.closest && t.closest("[data-spool-fetch-all]");
        if (fetchBtn) {
          fetchBtn.disabled = true;
          postFormJson("/library/spools/fetch", { t: st.activeThread || "" })
            .then(function (d) {
              ui.searchLoaded = false;
              ui.facets.cacheKey = "__init__";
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
            ? ("Remove spool @" + rm + "? " + citedN + (citedN === 1 ? " card cites" : " cards cite") + " it; removing will mark those links broken until re-mounted.")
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
            ui.facets.cacheKey = "__init__";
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
          if (isConflict && ui.itemDetail) {
            var defAlias = adoptSymBtn.getAttribute("data-suggested-alias") || suggestSpoolAlias(symM, symStem);
            var symsArr = (ui.itemDetail.scope && Array.isArray(ui.itemDetail.scope.symbols)) ? ui.itemDetail.scope.symbols : [];
            var symObj = symsArr.find(function (x) { return x.stem === symStem; }) || { stem: symStem };
            openAdoptAliasModal(st, ui.itemDetail, symObj, defAlias);
            return;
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
            body: JSON.stringify({ mount: symM, stem: symStem, alias: "" })
          }).then(function (r) {
            return r.json().catch(function () { return {}; }).then(function (d) {
              if (!r.ok || !d.ok) throw new Error((d && d.error) || "Failed to adopt symbol");
              return d;
            });
          }).then(function (d) {
            registerAdoptedMacro(d);
            if (typeof L.showToast === "function") L.showToast("Adopted \\" + d.key + " into thread conventions");
            if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true, preserveView: true });
          }).catch(function (err) {
            adoptSymBtn.disabled = false;
            if (typeof L.showToast === "function") L.showToast(err.message);
          });
          return;
        }
        var adoptBtn = t.closest && t.closest("[data-spool-adopt]");
        if (adoptBtn && ui.itemDetail) {
          openForkSpoolModal(st, ui.itemDetail);
          return;
        }
        var suspBtn = t.closest && t.closest("[data-spool-suspect]");
        if (suspBtn && ui.itemDetail) {
          openSuspectSpoolModal(st, ui.itemDetail, suspBtn.getAttribute("data-spool-suspect"));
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
              if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true, preserveView: true });
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              trustBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
        }
      });
    }

    if (ui.activeMount === "__cited__") {
      fetchSpoolFacets(st);
    } else if (!ui.searchLoaded) {
      fetchSpoolSearch(st, true, false);
    } else {
      fetchSpoolFacets(st);
    }
    if (ui.selectedRef && (!ui.itemDetail || ui.itemDetail.ref !== ui.selectedRef)) {
      fetchSpoolItem(st, ui.selectedRef, { replaceHistory: true });
    } else if (host && typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(host);
    }
  };
})();
