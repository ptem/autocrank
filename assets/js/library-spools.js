// Library Spools segment: mounted packs rail, paginated FTS5 search, item inspector,
// trust/suspect/adopt controls, and unhydrated hydration banner.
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
  var searchTimer = null;

  function currentSpoolSig(st) {
    return ((st.snap && st.snap.spools) || []).map(function (m) {
      return m.mount + ":" + (m.hydrated ? "1" : "0") + ":" + m.file_sha256;
    }).join("|");
  }

  function ensureSpoolState(st) {
    var sig = currentSpoolSig(st);
    if (!st.spoolsUi) {
      st.spoolsUi = {
        activeMount: "",
        query: "",
        hits: [],
        loadingSearch: false,
        searchLoaded: false,
        spoolSig: sig,
        selectedRef: st.selectedSpoolRef || "",
        itemDetail: null,
        loadingItem: false,
        itemError: ""
      };
    } else if (st.spoolsUi.spoolSig !== sig) {
      st.spoolsUi.spoolSig = sig;
      st.spoolsUi.searchLoaded = false;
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

  function fetchSpoolSearch(st, force) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    if (!spools.length) {
      ui.hits = [];
      ui.searchLoaded = true;
      ui.loadingSearch = false;
      return;
    }
    if (!force && ui.loadingSearch) return;
    if (searchAbort) { try { searchAbort.abort(); } catch (_) {} }
    searchAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    ui.loadingSearch = true;
    var params = new URLSearchParams();
    if (ui.activeMount) params.set("spool", ui.activeMount);
    if (ui.query) params.set("q", ui.query);
    params.set("limit", "50");
    fetch("/api/spools/search?" + params.toString(), {
      signal: searchAbort ? searchAbort.signal : undefined
    }).then(function (r) {
      if (!r.ok) throw new Error("Search failed");
      return r.json();
    }).then(function (data) {
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      ui.hits = (data && Array.isArray(data.hits)) ? data.hits : [];
      patchResultsColumn(st);
    }).catch(function (err) {
      if (err && err.name === "AbortError") return;
      ui.loadingSearch = false;
      ui.searchLoaded = true;
      patchResultsColumn(st);
    });
  }

  function fetchSpoolItem(st, refStr) {
    var ui = ensureSpoolState(st);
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
    if (itemAbort) { try { itemAbort.abort(); } catch (_) {} }
    itemAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    ui.loadingItem = true;
    ui.itemError = "";
    patchDetailColumn(st);
    if (typeof L.syncUrl === "function") L.syncUrl({ replace: true });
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
      patchDetailColumn(st);
    }).catch(function (err) {
      if (err && err.name === "AbortError") return;
      ui.loadingItem = false;
      ui.itemError = String((err && err.message) || err || "Failed to load spool item");
      patchDetailColumn(st);
    });
  }

  function renderEmptyCatalogHtml(st) {
    var cat = (st.snap && st.snap.spool_catalog) || [];
    var catRows = cat.map(function (c) {
      return '<div class="lib-spool-cat-card">'
        + '<div class="lib-spool-cat-head"><strong>' + esc(c.display_name) + '</strong> <span class="mono small muted">' + esc(c.kind) + "</span></div>"
        + '<div class="small muted">' + esc(c.summary) + "</div>"
        + (!st.readOnly
          ? '<button type="button" class="ctrl-xs" data-spool-install="' + esc(c.alias) + '">Add ' + esc(c.alias) + "</button>"
          : '<code class="mono small">autocrank spool add ' + esc(c.alias) + "</code>")
        + "</div>";
    }).join("");
    return '<div class="lib-spools-empty-bed">'
      + '<div class="lib-spools-empty-inner">'
      + '<div class="lib-spools-empty-title">No spools mounted in this workspace</div>'
      + '<div class="small muted">Add a read-only pack from the catalog, paste an HTTPS URL, or point to a local <code>.spool</code> file.</div>'
      + '<div class="lib-spool-cat-grid">' + catRows + "</div>"
      + "</div></div>";
  }

  function renderResultsHtml(st) {
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var cited = (st.snap && st.snap.cited_spools) || [];
    if (!spools.length) {
      return renderEmptyCatalogHtml(st);
    }
    if (ui.activeMount === "__cited__") {
      if (!cited.length) {
        return '<div class="lib-spools-empty small muted">No workspace cards cite a spool item yet. Type <code>@</code> in any editor to cite one.</div>';
      }
      return cited.map(function (it) {
        var on = ui.selectedRef === it.ref_str ? " is-selected" : "";
        var susp = it.suspect ? '<span class="mono t-err">SUSPECT</span>' : "";
        return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(it.ref_str) + '">'
          + '<div class="lib-spool-row-top">'
          + '<span class="mono lib-spool-ref">' + esc(it.ref_str) + "</span>"
          + '<span class="mono small muted">' + esc(it.kind) + " &middot; " + esc(it.state) + "</span>"
          + susp
          + "</div>"
          + '<div class="lib-spool-row-title">' + esc(it.title) + "</div>"
          + '<div class="small muted">' + esc(it.locator || "") + (it.used_by && it.used_by.length ? (" &middot; used by " + it.used_by.length) : "") + "</div>"
          + "</button>";
      }).join("");
    }
    if (ui.loadingSearch) {
      return '<div class="lib-spools-empty small muted">Searching mounted spools…</div>';
    }
    if (!ui.hits.length) {
      return '<div class="lib-spools-empty small muted">'
        + (ui.query ? ('No matching items for "' + esc(ui.query) + '".') : "Hydrate a mounted spool or enter a search term to browse items.")
        + "</div>";
    }
    return ui.hits.map(function (h) {
      var on = ui.selectedRef === h.ref ? " is-selected" : "";
      var susp = h.suspect ? '<span class="mono t-err">SUSPECT</span>' : "";
      var locLine = (h.locator && h.locator !== h.title) ? '<div class="small muted">' + esc(h.locator) + "</div>" : "";
      return '<button type="button" class="lib-spool-row' + on + '" data-spool-select="' + esc(h.ref) + '">'
        + '<div class="lib-spool-row-top">'
        + '<span class="mono lib-spool-ref">' + esc(h.ref) + "</span>"
        + '<span class="mono small muted">' + esc(h.kind) + " &middot; " + esc(h.state) + "</span>"
        + susp
        + "</div>"
        + '<div class="lib-spool-row-title">' + esc(h.title) + "</div>"
        + locLine
        + "</button>";
    }).join("");
  }

  function renderDetailHtml(st) {
    var ui = ensureSpoolState(st);
    if (!ui.selectedRef) {
      return '<div class="lib-spools-empty small muted">Select a spool item to inspect its statement, standing setup, and workspace usage.</div>';
    }
    if (ui.loadingItem) {
      return '<div class="lib-spools-empty small muted">Loading ' + esc(ui.selectedRef) + "…</div>";
    }
    if (ui.itemError) {
      return '<div class="lib-spools-empty small t-err">' + esc(ui.itemError) + "</div>";
    }
    var d = ui.itemDetail;
    if (!d) return "";

    var actions = "";
    if (!st.readOnly) {
      actions = '<div class="lib-spool-actions">'
        + '<button type="button" class="ctrl-xs primary" data-spool-adopt="1" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '">Copy into thread</button>'
        + '<button type="button" class="ctrl-xs ' + (d.suspect ? "ok-b" : "warn-b") + '" data-spool-suspect="' + (d.suspect ? "0" : "1") + '" data-mount="' + esc(d.mount) + '" data-id="' + esc(d.id) + '">'
        + (d.suspect ? "Clear suspect" : "Flag suspect") + "</button>"
        + (d.pack_kind === "cards"
          ? '<button type="button" class="ctrl-xs" data-spool-trust="' + (d.trust === "trusted" ? "adopted" : "trusted") + '" data-mount="' + esc(d.mount) + '">'
            + (d.trust === "trusted" ? "Revert trust to adopted" : "Mark spool trusted") + "</button>"
          : "")
        + "</div>";
    }

    var scopeHtml = "";
    if (d.scope) {
      var parts = [];
      if (d.scope.standing_assumptions && d.scope.standing_assumptions.trim()) {
        parts.push('<div class="small"><strong>Assumptions:</strong> ' + esc(d.scope.standing_assumptions) + "</div>");
      }
      var defs = d.scope.defaults || {};
      var dKeys = Object.keys(defs);
      if (dKeys.length) {
        parts.push('<div class="small mono muted">Defaults: ' + dKeys.map(function (k) { return esc(k + "=" + defs[k]); }).join(", ") + "</div>");
      }
      if (parts.length) {
        scopeHtml = '<div class="lib-spool-sec"><div class="lib-spool-sec-h">Standing setup</div>' + parts.join("") + "</div>";
      }
    }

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

    var stmtBody = d.hydrated
      ? '<div class="lib-spool-stmt prose-body">' + (d.statement_html || esc(d.statement || "")) + "</div>"
      : '<div class="small muted">Spool blob is not hydrated locally. Run <code>autocrank spool fetch</code> or click Download missing spools.</div>';

    var proofHtml = d.proof_html
      ? '<details class="lib-spool-proof"><summary>Proof / prose</summary><div class="prose-body">' + d.proof_html + "</div></details>"
      : "";

    var extLink = d.url
      ? '<a class="lib-txt-link" href="' + esc(d.url) + '" target="_blank" rel="noopener noreferrer">Open upstream &rarr;</a>'
      : "";

    var showLoc = d.locator && d.locator !== d.title;
    return '<div class="lib-spool-detail-head">'
      + '<div class="lib-spool-detail-meta mono small muted">' + esc(d.ref) + " &middot; " + esc(d.kind) + " &middot; " + esc(d.state) + " &middot; trust: " + esc(d.trust) + " &middot; sha256:" + esc(String(d.file_sha256 || "").slice(0, 12)) + "</div>"
      + '<h2 class="lib-spool-detail-title">' + esc(d.title) + "</h2>"
      + (showLoc ? '<div class="small muted">' + esc(d.locator) + " " + extLink + "</div>" : extLink)
      + actions
      + "</div>"
      + suspBanner
      + stmtBody
      + proofHtml
      + scopeHtml
      + usedHtml;
  }

  function patchResultsColumn(st) {
    var list = document.getElementById("lib-spools-results");
    if (!list) return;
    list.innerHTML = renderResultsHtml(st);
  }

  function patchDetailColumn(st) {
    var det = document.getElementById("lib-spools-detail");
    if (!det) return;
    det.innerHTML = renderDetailHtml(st);
    if (typeof window.Autocrank.renderMath === "function") window.Autocrank.renderMath(det);
  }

  L.renderSpoolsTab = function () {
    var st = L.state;
    var ui = ensureSpoolState(st);
    var spools = (st.snap && st.snap.spools) || [];
    var cited = (st.snap && st.snap.cited_spools) || [];
    var missing = (st.snap && st.snap.missing_spool_count) || 0;

    var banner = missing > 0
      ? '<div class="lib-spool-banner">'
        + '<span>' + missing + " mounted spool(s) are not hydrated in your local cache.</span>"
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

    var addSpoolBtn = !st.readOnly
      ? '<button type="button" class="ctrl-xs primary" data-spool-open-add="1">+ Add spool</button>'
      : "";

    var bodyHtml = !spools.length
      ? renderEmptyCatalogHtml(st)
      : '<div class="lib-spools-grid">'
        + '<aside class="lib-spools-rail" id="lib-spools-rail">' + railRows + "</aside>"
        + '<section class="lib-spools-center">'
        + '<div class="lib-spools-searchbar">'
        + '<input type="text" class="ctrl-sm" id="lib-spools-search-input" value="' + esc(ui.query) + '" placeholder="Search mounted spools…" aria-label="Search mounted spools" autocomplete="off" />'
        + "</div>"
        + '<div class="lib-spools-results" id="lib-spools-results">' + renderResultsHtml(st) + "</div>"
        + "</section>"
        + '<section class="lib-spools-detail" id="lib-spools-detail">' + renderDetailHtml(st) + "</section>"
        + "</div>";

    return '<div class="lib-spools-shell" id="lib-spools-shell">'
      + '<div class="lib-spools-subbar">'
      + '<span class="small muted">Read-only math packs like Stacks Project, nLab, or settled threads</span>'
      + addSpoolBtn
      + "</div>"
      + banner
      + bodyHtml
      + "</div>";
  };

  L.mountSpoolsTab = function (host) {
    var st = L.state;
    var ui = ensureSpoolState(st);
    var inp = document.getElementById("lib-spools-search-input");
    if (inp) {
      inp.oninput = function (ev) {
        ui.query = ev.target.value;
        if (ui.activeMount === "__cited__") ui.activeMount = "";
        if (searchTimer) clearTimeout(searchTimer);
        searchTimer = setTimeout(function () { fetchSpoolSearch(st, true); }, 120);
      };
    }

    var shell = document.getElementById("lib-spools-shell");
    if (shell) {
      shell.addEventListener("click", function (ev) {
        var t = ev.target;
        var mBtn = t.closest && t.closest("[data-spool-mount]");
        if (mBtn) {
          ui.activeMount = mBtn.getAttribute("data-spool-mount") || "";
          shell.querySelectorAll("[data-spool-mount]").forEach(function (b) {
            b.classList.toggle("is-active", (b.getAttribute("data-spool-mount") || "") === ui.activeMount);
          });
          if (ui.activeMount === "__cited__") patchResultsColumn(st);
          else fetchSpoolSearch(st, true);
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
        var openAdd = t.closest && t.closest("[data-spool-open-add]");
        if (openAdd) {
          var dlg = document.getElementById("lib-add-dialog");
          if (dlg) {
            var spTab = dlg.querySelector('[data-lib-add-tab="spool"]');
            if (spTab) spTab.click();
            if (typeof dlg.showModal === "function" && !dlg.open) dlg.showModal();
          }
          return;
        }
        var instBtn = t.closest && t.closest("[data-spool-install]");
        if (instBtn) {
          var alias = instBtn.getAttribute("data-spool-install");
          instBtn.disabled = true;
          postFormJson("/library/spools/add", { target: alias, t: st.activeThread || "" })
            .then(function (d) {
              ui.searchLoaded = false;
              if (typeof L.showToast === "function") L.showToast(d.message || "Spool added");
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              instBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
          return;
        }
        var fetchBtn = t.closest && t.closest("[data-spool-fetch-all]");
        if (fetchBtn) {
          fetchBtn.disabled = true;
          postFormJson("/library/spools/fetch", { t: st.activeThread || "" })
            .then(function (d) {
              ui.searchLoaded = false;
              if (typeof L.showToast === "function") L.showToast(d.message || "Hydrated spools");
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              fetchBtn.disabled = false;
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
              if (typeof L.showToast === "function") L.showToast(d.message || "Copied into thread");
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
          var reason = val === "1" ? (window.prompt("Optional reason for flagging suspect:", "") || "") : "";
          suspBtn.disabled = true;
          postFormJson("/library/spools/suspect", { mount: sm, id: sid, suspect: val, reason: reason, t: st.activeThread || "" })
            .then(function (d) {
              if (typeof L.showToast === "function") L.showToast(d.message || "Updated");
              fetchSpoolItem(st, "@" + sm + "/" + sid);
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
              if (ui.selectedRef) fetchSpoolItem(st, ui.selectedRef);
              if (typeof L.fetchSnapshotState === "function") L.fetchSnapshotState({ force: true });
            })
            .catch(function (err) {
              trustBtn.disabled = false;
              if (typeof L.showToast === "function") L.showToast(err.message);
            });
        }
      });
    }

    if (ui.activeMount !== "__cited__" && !ui.searchLoaded) {
      fetchSpoolSearch(st, true);
    }
    if (ui.selectedRef && (!ui.itemDetail || ui.itemDetail.ref !== ui.selectedRef)) {
      fetchSpoolItem(st, ui.selectedRef);
    } else if (host && typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(host);
    }
  };

  // Wire catalog quick-fill buttons inside #lib-add-dialog
  document.addEventListener("click", function (ev) {
    var qBtn = ev.target && ev.target.closest && ev.target.closest("[data-spool-quick]");
    if (!qBtn) return;
    var inp = document.getElementById("lib-add-spool-target");
    if (inp) {
      inp.value = qBtn.getAttribute("data-spool-quick") || "";
      inp.focus();
    }
  });
})();
