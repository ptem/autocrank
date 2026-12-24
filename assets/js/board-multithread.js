(function () {
  "use strict";

  function qs(sel, root) {
    return (root || document).querySelector(sel);
  }
  function qsa(sel, root) {
    return Array.prototype.slice.call((root || document).querySelectorAll(sel));
  }

  function showInlineNotice(msg, isError) {
    var el = qs("#pm-toast");
    if (!el) {
      el = document.createElement("div");
      el.id = "pm-toast";
      el.className = "pm-toast";
      el.setAttribute("role", "status");
      el.setAttribute("aria-live", "polite");
      document.body.appendChild(el);
    }
    el.textContent = msg;
    el.classList.toggle("is-error", !!isError);
    el.classList.add("is-show");
    clearTimeout(el._t);
    el._t = setTimeout(function () {
      el.classList.remove("is-show");
    }, 2600);
  }

  var postForm = window.Autocrank.dom.postForm;

  function hydrateThreadInspectorHeader(bodyEl, headerRoot) {
    var payload = qs(".pm-drawer-payload", bodyEl);
    if (!payload) return;
    var root = headerRoot || document;
    var titleEl = qs("#pm-drawer-title", root);
    var subEl = qs("#pm-drawer-sub", root);
    var chipEl = qs("#pm-drawer-chip", root);
    var actionsEl = qs("#pm-drawer-actions", root);

    if (titleEl) titleEl.textContent = payload.getAttribute("data-pm-title") || "";
    if (subEl) subEl.innerHTML = payload.getAttribute("data-pm-sub") || "";
    if (chipEl) {
      var cls = payload.getAttribute("data-pm-chip-cls") || "mute";
      chipEl.className = "pm-status-chip " + cls;
      chipEl.innerHTML = payload.getAttribute("data-pm-chip-lbl") || "";
    }
    if (actionsEl) {
      var tpl = qs(".pm-drawer-actions-tpl", payload);
      actionsEl.innerHTML = tpl ? tpl.innerHTML : "";
    }
    wireInspectorMutations(root);
  }

  var escHtml = window.Autocrank.dom.esc;

  function ensureLifecycleDialog() {
    var dlg = qs("#pm-lifecycle-dialog");
    if (dlg) return dlg;
    dlg = document.createElement("dialog");
    dlg.id = "pm-lifecycle-dialog";
    dlg.className = "confirm-dialog pm-life-dialog";
    dlg.setAttribute("aria-labelledby", "pm-life-title");
    dlg.innerHTML =
      '<h2 id="pm-life-title"></h2>' +
      '<p id="pm-life-lead"></p>' +
      '<ul id="pm-life-effects" class="pm-life-effects"></ul>' +
      '<div id="pm-life-note" class="pm-life-note" hidden></div>' +
      '<label id="pm-life-opt" class="pm-life-opt" hidden>' +
      '<input type="checkbox" id="pm-life-opt-chk" />' +
      '<span id="pm-life-opt-lbl"></span>' +
      "</label>" +
      '<div id="pm-life-err" class="pm-life-err" hidden></div>' +
      '<div class="confirm-dialog-actions">' +
      '<button type="button" id="pm-life-cancel">Cancel</button>' +
      '<button type="button" id="pm-life-confirm" class="primary"></button>' +
      "</div>";
    document.body.appendChild(dlg);
    qs("#pm-life-cancel", dlg).addEventListener("click", function () {
      dlg.close();
    });
    dlg.addEventListener("click", function (ev) {
      if (ev.target === dlg) dlg.close();
    });
    return dlg;
  }

  function openLifecycleModal(btn) {
    var act = btn.getAttribute("data-pm-action");
    var slug = btn.getAttribute("data-pm-thread") || "";
    var csrf = btn.getAttribute("data-pm-csrf") || "";
    var allowUnref = btn.getAttribute("data-pm-allow-unref") === "1";
    var unrefCount = parseInt(btn.getAttribute("data-pm-unref-count") || "0", 10) || 0;
    var blockedCount = parseInt(btn.getAttribute("data-pm-blocked-count") || "0", 10) || 0;
    var cardCount = parseInt(btn.getAttribute("data-pm-card-count") || "0", 10) || 0;
    var downCount = parseInt(btn.getAttribute("data-pm-down-count") || "0", 10) || 0;

    var dlg = ensureLifecycleDialog();
    var titleEl = qs("#pm-life-title", dlg);
    var leadEl = qs("#pm-life-lead", dlg);
    var effEl = qs("#pm-life-effects", dlg);
    var noteEl = qs("#pm-life-note", dlg);
    var optWrap = qs("#pm-life-opt", dlg);
    var optChk = qs("#pm-life-opt-chk", dlg);
    var optLbl = qs("#pm-life-opt-lbl", dlg);
    var errEl = qs("#pm-life-err", dlg);
    var confirmBtn = qs("#pm-life-confirm", dlg);

    errEl.hidden = true;
    errEl.textContent = "";
    noteEl.hidden = true;
    noteEl.className = "pm-life-note";
    optWrap.hidden = true;
    optChk.checked = false;
    confirmBtn.disabled = false;
    confirmBtn.className = "primary";

    var slugCode = "<code>" + escHtml(slug) + "</code>";
    var url = "";
    var baseParams = { csrf: csrf };

    if (act === "settle") {
      url = "/t/" + encodeURIComponent(slug) + "/settle";
      titleEl.textContent = "Settle " + slug;
      leadEl.innerHTML = "Mark " + slugCode + " as a settled foundation thread.";
      effEl.innerHTML =
        "<li>Locks active card statements (" +
        cardCount +
        " card" +
        (cardCount === 1 ? "" : "s") +
        ") so downstream threads can rely on a stable interface with solid edges on Project map.</li>" +
        "<li>Collapses this thread to a 1-row public interface strip in Active threads and groups it under Settled foundations. You can still adjust exported cards or reopen later.</li>";
      if (blockedCount > 0) {
        noteEl.hidden = false;
        noteEl.className = "pm-life-note is-err";
        noteEl.textContent =
          blockedCount +
          " card" +
          (blockedCount === 1 ? " is" : "s are") +
          " currently blocked (open referee gap, failed check, broken lock, or cycle). Clear blockers before settling.";
        confirmBtn.textContent = "Cannot settle yet";
        confirmBtn.disabled = true;
      } else if (allowUnref && unrefCount > 0) {
        noteEl.hidden = false;
        noteEl.className = "pm-life-note is-warn";
        noteEl.textContent =
          unrefCount +
          " claim" +
          (unrefCount === 1 ? " is" : "s are") +
          " not yet refereed. Settling now will still lock " +
          (unrefCount === 1 ? "its statement." : "their statements.");
        baseParams.allow_unrefereed = "1";
        confirmBtn.textContent = "Settle anyway";
      } else {
        confirmBtn.textContent = "Settle thread";
      }
    } else if (act === "park") {
      url = "/t/" + encodeURIComponent(slug) + "/park";
      baseParams.parked = "1";
      titleEl.textContent = "Park " + slug;
      leadEl.innerHTML = "Move " + slugCode + " out of active day-to-day work without deleting anything.";
      effEl.innerHTML =
        "<li>Excludes this thread's claims from <code>autocrank next</code>, the Frontier, and Cook runs.</li>" +
        "<li>Moves it into the Parked tray on Project map and collapses it in Active threads. Existing cards and cross-thread links stay intact, and you can unpark anytime.</li>";
      if (downCount > 0) {
        noteEl.hidden = false;
        noteEl.className = "pm-life-note is-warn";
        noteEl.textContent =
          downCount +
          " dependent thread" +
          (downCount === 1 ? " depends" : "s depend") +
          " on this thread, so it will remain visible on Project map while those dependencies exist.";
      }
      confirmBtn.className = "btn";
      confirmBtn.textContent = "Park thread";
    } else if (act === "reopen") {
      url = "/t/" + encodeURIComponent(slug) + "/reopen";
      titleEl.textContent = "Reopen " + slug;
      leadEl.innerHTML = "Return " + slugCode + " from settled foundation back to active work.";
      effEl.innerHTML =
        "<li>Re-expands this thread by default in Active threads and marks dependent edges as active again.</li>" +
        "<li>Keeps existing statement locks intact unless you choose to unlock them below.</li>";
      optWrap.hidden = false;
      optLbl.textContent = "Also unlock card statements in " + slug;
      confirmBtn.textContent = "Reopen thread";
    } else if (act === "unpark") {
      url = "/t/" + encodeURIComponent(slug) + "/park";
      baseParams.parked = "0";
      titleEl.textContent = "Unpark " + slug;
      leadEl.innerHTML = "Return " + slugCode + " to active status.";
      effEl.innerHTML =
        "<li>Restores this thread's claims to <code>autocrank next</code>, the Frontier, and Cook runs.</li>" +
        "<li>Moves it back into the main Project map columns and expands its lane in Active threads.</li>";
      confirmBtn.textContent = "Unpark thread";
    } else {
      return;
    }

    var nextConfirm = confirmBtn.cloneNode(true);
    confirmBtn.parentNode.replaceChild(nextConfirm, confirmBtn);
    nextConfirm.addEventListener("click", function () {
      var params = Object.assign({}, baseParams);
      if (act === "reopen" && optChk.checked) {
        params.unlock_statements = "1";
      }
      nextConfirm.disabled = true;
      errEl.hidden = true;
      postForm(url, params)
        .then(function (res) {
          if (!res.ok) {
            nextConfirm.disabled = false;
            errEl.hidden = false;
            errEl.textContent =
              (res.data && res.data.error) || res.text || "Action failed";
            return;
          }
          dlg.close();
          window.location.reload();
        })
        .catch(function (err) {
          nextConfirm.disabled = false;
          errEl.hidden = false;
          errEl.textContent = "Request failed: " + err.message;
        });
    });

    window.Autocrank.dom.bindDialog(dlg);
    if (typeof dlg.showModal === "function") dlg.showModal();
  }

  function wireInspectorMutations(root) {
    qsa("[data-pm-export-card]", root).forEach(function (btn) {
      if (btn._pmWired) return;
      btn._pmWired = true;
      btn.addEventListener("click", function () {
        var slug = btn.getAttribute("data-pm-export-thread");
        var card = btn.getAttribute("data-pm-export-card");
        var action = btn.getAttribute("data-pm-export-action") || "add";
        var csrf = btn.getAttribute("data-pm-csrf") || "";
        btn.disabled = true;
        postForm("/t/" + encodeURIComponent(slug) + "/exports", {
          csrf: csrf,
          card: card,
          action: action,
        })
          .then(function (res) {
            if (!res.ok) {
              btn.disabled = false;
              showInlineNotice(
                (res.data && res.data.error) || res.text || "Export update failed",
                true
              );
              return;
            }
            window.location.reload();
          })
          .catch(function (err) {
            btn.disabled = false;
            showInlineNotice("Request failed: " + err.message, true);
          });
      });
    });

    qsa("[data-pm-action]", root).forEach(function (btn) {
      if (btn._pmWired) return;
      btn._pmWired = true;
      btn.addEventListener("click", function () {
        openLifecycleModal(btn);
      });
    });
  }

  var inspectorSeq = 0;

  function loadThreadInspector(slug, onDone) {
    var drawer = qs("#cb-preview-drawer");
    if (!drawer) return;
    var bodyEl = qs("#cb-preview-body", drawer);
    var isDedicatedMapDrawer = !!bodyEl;
    var seq = ++inspectorSeq;
    if (!isDedicatedMapDrawer && window.Autocrank.board) {
      window.Autocrank.board.setBottomTab("preview");
      window.Autocrank.board.setPreviewOpenRaw(true);
      window.Autocrank.board.syncBottomDrawer();
    } else {
      drawer.hidden = false;
      drawer.classList.add("is-open");
      if (!isDedicatedMapDrawer) {
        if (!drawer.style.height || parseInt(drawer.style.height, 10) < 220) {
          drawer.style.height = "250px";
        }
        var prevBtn = qs("#cb-preview-btn");
        if (prevBtn) {
          prevBtn.setAttribute("aria-expanded", "true");
          prevBtn.classList.add("is-on");
        }
      }
    }
    fetch("/t/" + encodeURIComponent(slug) + "/inspector-drawer", { cache: "no-store" })
      .then(function (r) {
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      })
      .then(function (html) {
        if (seq !== inspectorSeq) return;
        if (!isDedicatedMapDrawer && window.Autocrank.board && !window.Autocrank.board.getPreviewOpen()) {
          return;
        }
        if (isDedicatedMapDrawer) {
          bodyEl.innerHTML = html;
          hydrateThreadInspectorHeader(bodyEl, document);
        } else {
          drawer.innerHTML =
            '<div class="pm-inline-drawer">' +
            '<div class="pm-drawer-head">' +
            '<div class="pm-drawer-title-wrap">' +
            '<span class="pm-status-chip mute" id="pm-drawer-chip"></span>' +
            '<span class="pm-drawer-title" id="pm-drawer-title"></span>' +
            '<span class="pm-drawer-sub mono small muted" id="pm-drawer-sub"></span>' +
            "</div>" +
            '<div class="pm-drawer-actions" id="pm-drawer-actions"></div>' +
            "</div>" +
            '<div class="pm-drawer-body" id="pm-inline-body">' +
            html +
            "</div></div>";
          var inlineBody = qs("#pm-inline-body", drawer);
          if (inlineBody) hydrateThreadInspectorHeader(inlineBody, drawer);
        }
        if (typeof onDone === "function") onDone();
      })
      .catch(function (err) {
        if (seq !== inspectorSeq) return;
        showInlineNotice("Failed to load thread inspector: " + err.message, true);
      });
  }

  /* =========================================================================
     Part 1: Project Map (`/graph/map`) — Pan/Zoom + Bezier Edges + Inspector
     ========================================================================= */
  function initProjectMap() {
    var dataEl = qs("#pm-map-data");
    if (!dataEl) return;
    var cfg = {};
    try {
      cfg = JSON.parse(dataEl.textContent || "{}");
    } catch (_) {
      return;
    }

    var vp = qs("#cb-viewport");
    var stage = qs("#cb-stage");
    var svg = qs("#pm-svg");
    if (!vp || !stage || !svg) return;

    var selected = cfg.selected || "";
    var edges = Array.isArray(cfg.edges) ? cfg.edges : [];
    var scale = 1.0;
    var tx = 0;
    var ty = 0;
    var dragging = false;
    var dragStartX = 0;
    var dragStartY = 0;
    var dragMoved = false;

    function applyTransform() {
      stage.style.transform =
        "translate(" + tx.toFixed(1) + "px," + ty.toFixed(1) + "px) scale(" + scale.toFixed(4) + ")";
      var pct = qs("#pm-zoom-pct");
      if (pct) pct.textContent = Math.round(scale * 100) + "%";
    }

    function fitMap() {
      var vw = vp.clientWidth || 1200;
      var vh = vp.clientHeight || 560;
      var sw = cfg.stageW || 920;
      var sh = cfg.stageH || 420;
      var hudClear = 56;
      var s = Math.min(1.0, (vw - 48) / sw, (vh - hudClear - 36) / sh);
      scale = Math.max(0.35, Math.min(1.0, s));
      tx = Math.max(16, (vw - sw * scale) * 0.5);
      ty = Math.max(14, (vh - hudClear - sh * scale) * 0.42);
      applyTransform();
    }

    function nodeRect(slug) {
      var el = qs('[data-pm-node="' + CSS.escape(slug) + '"]', stage);
      if (!el || el.classList.contains("pm-parked-chip")) return null;
      var left = parseFloat(el.style.left) || 0;
      var top = parseFloat(el.style.top) || 0;
      var w = parseFloat(el.style.width) || el.offsetWidth || 304;
      var h = parseFloat(el.style.height) || el.offsetHeight || 150;
      return {
        left: left,
        top: top,
        right: left + w,
        bottom: top + h,
        cx: left + w * 0.5,
        cy: top + h * 0.5,
      };
    }

    function drawEdges() {
      var connected = {};
      if (selected) connected[selected] = true;
      edges.forEach(function (e) {
        if (e.provider === selected) connected[e.consumer] = true;
        if (e.consumer === selected) connected[e.provider] = true;
      });

      qsa("[data-pm-node]", stage).forEach(function (el) {
        var s = el.getAttribute("data-pm-node");
        el.classList.toggle("is-selected", s === selected);
        if (!el.classList.contains("pm-parked-chip")) {
          el.classList.toggle("is-dimmed", !!selected && !connected[s]);
        }
      });

      var html =
        '<defs>' +
        '<marker id="pm-arr-s" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto"><path d="M0,1 L7,4 L0,7 z" class="pm-arr-s"/></marker>' +
        '<marker id="pm-arr-hi" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto"><path d="M0,1 L7,4 L0,7 z" class="pm-arr-hi"/></marker>' +
        '<marker id="pm-arr-w" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto"><path d="M0,1 L7,4 L0,7 z" class="pm-arr-w"/></marker>' +
        "</defs>";

      edges.forEach(function (e, idx) {
        var a = nodeRect(e.provider);
        var b = nodeRect(e.consumer);
        if (!a || !b) return;
        var hi = !selected || e.provider === selected || e.consumer === selected;
        var d = "";
        var lx = 0;
        var ly = 0;

        if (e.isBack) {
          var arcY = Math.min(a.top, b.top) - 32;
          d =
            "M " + a.cx + " " + a.top +
            " C " + a.cx + " " + arcY + ", " + b.cx + " " + arcY + ", " + b.cx + " " + (b.top - 2);
          lx = (a.cx + b.cx) * 0.5;
          ly = arcY + 8;
          html +=
            '<path d="' + d + '" class="pm-edge is-back' + (hi ? " is-hi" : " is-dim") + '" marker-end="url(#pm-arr-w)"/>';
          if (hi) {
            html +=
              '<rect x="' + (lx - 58) + '" y="' + (ly - 9) + '" width="116" height="18" rx="2" class="pm-edge-pill warn"/>' +
              '<text x="' + lx + '" y="' + ly + '" class="pm-edge-txt warn">mutual coupling</text>';
          }
          return;
        }

        var x1 = a.right;
        var x2 = b.left - 2;
        if (e.cCol - e.pCol > 1) {
          var goLow = idx % 2 === 1;
          var skipY = goLow ? Math.max(a.bottom, b.bottom) + 22 : Math.min(a.top, b.top) - 24;
          var sy = goLow ? a.bottom - 18 : a.top + 18;
          var ey = goLow ? b.bottom - 18 : b.top + 18;
          d =
            "M " + x1 + " " + sy +
            " C " + (x1 + 110) + " " + skipY + ", " + (x2 - 110) + " " + skipY + ", " + x2 + " " + ey;
          lx = (x1 + x2) * 0.5;
          ly = goLow ? skipY - 6 : skipY + 10;
        } else {
          var y1 = a.cy + (idx % 2 ? 9 : -9);
          var y2 = b.cy + (idx % 2 ? -9 : 9);
          var dx = Math.max(44, (x2 - x1) * 0.48);
          d =
            "M " + x1 + " " + y1 +
            " C " + (x1 + dx) + " " + y1 + ", " + (x2 - dx) + " " + y2 + ", " + x2 + " " + y2;
          lx = (x1 + x2) * 0.5;
          ly = (y1 + y2) * 0.5;
        }

        var mkr =
          e.vkind === "active-moving"
            ? "url(#pm-arr-w)"
            : hi
            ? "url(#pm-arr-hi)"
            : "url(#pm-arr-s)";
        html +=
          '<path d="' + d + '" class="pm-edge is-' + e.vkind + (hi ? " is-hi" : " is-dim") + '" marker-end="' + mkr + '"/>';

        if (hi && selected) {
          var lbl =
            e.vkind === "declared"
              ? "import"
              : e.vkind === "active-moving" || e.vkind === "active-clean"
              ? e.cardCount + " dep" + (e.cardCount === 1 ? "" : "s") + " · active"
              : e.cardCount + " dep" + (e.cardCount === 1 ? "" : "s");
          var w = lbl.length * 6.3 + 12;
          var isW = e.vkind === "active-moving";
          html +=
            '<rect x="' + (lx - w * 0.5) + '" y="' + (ly - 9) + '" width="' + w + '" height="18" rx="2" class="pm-edge-pill' + (isW ? " warn" : "") + '"/>' +
            '<text x="' + lx + '" y="' + ly + '" class="pm-edge-txt' + (isW ? " warn" : "") + '">' + lbl + "</text>";
        }
      });

      svg.innerHTML = html;
    }

    function selectThread(slug) {
      selected = slug;
      drawEdges();
      if (!cfg.staticExport) {
        var enc = encodeURIComponent(slug);
        if (window.history && typeof window.history.replaceState === "function") {
          try {
            window.history.replaceState(window.history.state, "", "/graph/map?thread=" + enc);
          } catch (_) {}
        }
        if (typeof window.Autocrank.syncTopbarThread === "function") {
          window.Autocrank.syncTopbarThread(slug);
        }
        var thisLink = qs('#cb-scope-hud a[href^="/t/"]');
        if (thisLink) thisLink.setAttribute("href", "/t/" + enc + "/graph");
        loadThreadInspector(slug);
      }
    }

    var mapDrawer = qs("#cb-preview-drawer");
    if (mapDrawer) {
      mapDrawer.addEventListener("click", function (ev) {
        var btn = ev.target && ev.target.closest ? ev.target.closest("[data-pm-inspect-thread]") : null;
        if (!btn || !mapDrawer.contains(btn)) return;
        var target = btn.getAttribute("data-pm-inspect-thread");
        if (target) selectThread(target);
      });
    }

    qsa("[data-pm-node]", stage).forEach(function (el) {
      el.addEventListener("click", function (ev) {
        if (dragMoved) return;
        ev.stopPropagation();
        selectThread(el.getAttribute("data-pm-node"));
      });
      el.addEventListener("dblclick", function (ev) {
        ev.stopPropagation();
        var slug = el.getAttribute("data-pm-node");
        if (!slug) return;
        var enc = encodeURIComponent(slug);
        window.location.href = cfg.staticExport
          ? ("../../t/" + enc + "/graph/index.html")
          : ("/t/" + enc + "/graph");
      });
    });

    vp.addEventListener("mousedown", function (ev) {
      if (ev.button !== 0) return;
      if (ev.target.closest("#cb-scope-hud, #cb-canvas-hud, button, a, input")) return;
      dragging = true;
      dragMoved = false;
      dragStartX = ev.clientX - tx;
      dragStartY = ev.clientY - ty;
    });
    window.addEventListener("mousemove", function (ev) {
      if (!dragging) return;
      var nx = ev.clientX - dragStartX;
      var ny = ev.clientY - dragStartY;
      if (Math.abs(nx - tx) > 3 || Math.abs(ny - ty) > 3) dragMoved = true;
      tx = nx;
      ty = ny;
      applyTransform();
    });
    window.addEventListener("mouseup", function () {
      dragging = false;
    });
    function zoomAt(factor, cx, cy) {
      var next = Math.max(0.35, Math.min(1.6, scale * factor));
      var ratio = next / scale;
      tx = cx - (cx - tx) * ratio;
      ty = cy - (cy - ty) * ratio;
      scale = next;
      applyTransform();
    }

    vp.addEventListener(
      "wheel",
      function (ev) {
        ev.preventDefault();
        if (ev.ctrlKey || ev.metaKey) {
          if (!ev.deltaY) return;
          var rect = vp.getBoundingClientRect();
          var factor = ev.deltaMode !== 0
            ? (ev.deltaY < 0 ? 1.12 : 0.89)
            : Math.exp(-Math.max(-60, Math.min(60, ev.deltaY)) * 0.01);
          zoomAt(factor, ev.clientX - rect.left, ev.clientY - rect.top);
        } else {
          var mult = ev.deltaMode === 1 ? 28 : (ev.deltaMode === 2 ? 240 : 1);
          tx -= ev.deltaX * mult;
          ty -= ev.deltaY * mult;
          applyTransform();
        }
      },
      { passive: false }
    );

    var zin = qs("#pm-zoom-in");
    var zout = qs("#pm-zoom-out");
    var zfit = qs("#pm-zoom-fit");
    if (zin)
      zin.addEventListener("click", function () {
        var rect = vp.getBoundingClientRect();
        zoomAt(1.15, rect.width * 0.5, rect.height * 0.5);
      });
    if (zout)
      zout.addEventListener("click", function () {
        var rect = vp.getBoundingClientRect();
        zoomAt(1 / 1.15, rect.width * 0.5, rect.height * 0.5);
      });
    if (zfit) zfit.addEventListener("click", fitMap);

    var findEl = qs("#pm-find");
    if (findEl) {
      findEl.addEventListener("keydown", function (ev) {
        if (ev.key === "Escape") {
          ev.preventDefault();
          findEl.blur();
          return;
        }
        if (ev.key !== "Enter") return;
        var q = findEl.value.trim().toLowerCase();
        if (!q) return;
        var match = qsa("[data-pm-node]", stage).find(function (el) {
          var s = (el.getAttribute("data-pm-node") || "").toLowerCase();
          var t = (el.textContent || "").toLowerCase();
          return s.indexOf(q) >= 0 || t.indexOf(q) >= 0;
        });
        if (match) selectThread(match.getAttribute("data-pm-node"));
      });
    }

    document.addEventListener("keydown", function (ev) {
      if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
      if (ev.key === "0") fitMap();
      if (ev.key === "/" && findEl) {
        ev.preventDefault();
        findEl.focus();
      }
    });

    hydrateThreadInspectorHeader(qs("#cb-preview-body"));
    fitMap();
    drawEdges();
    window.addEventListener("resize", fitMap);
  }

  /* =========================================================================
     Part 2: Active Threads (`/graph`) — Per-Thread Collapse, Subset Filter & Thread Inspector
     ========================================================================= */
  function initActiveThreadsControls() {
    if (qs("#pm-map-data")) return;

    function navigateWithQuery(mutate) {
      var u = new URL(window.location.href);
      var sp = u.searchParams;
      var exp = new Set(
        (sp.get("expand") || "")
          .split(",")
          .map(function (s) { return s.trim(); })
          .filter(Boolean)
      );
      var col = new Set(
        (sp.get("collapse") || "")
          .split(",")
          .map(function (s) { return s.trim(); })
          .filter(Boolean)
      );
      mutate(sp, exp, col);
      if (exp.size > 0) sp.set("expand", Array.from(exp).join(","));
      else sp.delete("expand");
      if (col.size > 0) sp.set("collapse", Array.from(col).join(","));
      else sp.delete("collapse");
      window.location.href = u.pathname + (sp.toString() ? "?" + sp.toString() : "");
    }

    qsa("[data-lane-toggle]").forEach(function (btn) {
      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        var slug = btn.getAttribute("data-lane-toggle");
        var isCollapsed = btn.getAttribute("data-lane-collapsed") === "1";
        var status = btn.getAttribute("data-lane-status") || "active";
        navigateWithQuery(function (_sp, exp, col) {
          if (isCollapsed) {
            col.delete(slug);
            if (status !== "active") exp.add(slug);
          } else {
            exp.delete(slug);
            if (status === "active") col.add(slug);
          }
        });
      });
    });

    var filterSel = qs("#cb-thread-filter");
    if (filterSel) {
      filterSel.addEventListener("change", function () {
        var val = filterSel.value;
        navigateWithQuery(function (sp) {
          if (!val || val === "all") sp.delete("filter");
          else sp.set("filter", val);
        });
      });
    }

    var collAllBtn = qs("#cb-collapse-all-btn");
    if (collAllBtn) {
      collAllBtn.addEventListener("click", function () {
        var action = collAllBtn.getAttribute("data-collapse-action");
        var lanes = qsa(".cb-lane[data-lane-slug]");
        navigateWithQuery(function (_sp, exp, col) {
          exp.clear();
          col.clear();
          if (action === "collapse-all") {
            lanes.forEach(function (l) {
              col.add(l.getAttribute("data-lane-slug"));
            });
          }
        });
      });
    }

    qsa("[data-pm-inspect-thread]").forEach(function (btn) {
      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        var slug = btn.getAttribute("data-pm-inspect-thread");
        if (!slug) return;
        loadThreadInspector(slug);
      });
    });
    var boardDrawer = qs("#cb-preview-drawer");
    if (boardDrawer) {
      boardDrawer.addEventListener("click", function (ev) {
        var btn = ev.target && ev.target.closest ? ev.target.closest("[data-pm-inspect-thread]") : null;
        if (!btn || !boardDrawer.contains(btn)) return;
        ev.stopPropagation();
        var slug = btn.getAttribute("data-pm-inspect-thread");
        if (slug) loadThreadInspector(slug);
      });
    }
  }

  document.addEventListener("DOMContentLoaded", function () {
    initProjectMap();
    initActiveThreadsControls();
  });
})();
