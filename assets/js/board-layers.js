window.__autocrankBoardLayers = function (ctx) {
  var DATA = ctx.DATA;
  var vp = ctx.vp;
  var stage = ctx.stage;
  var svgEl = ctx.svgEl;
  var staticEdgesG = ctx.staticEdgesG;
  var stackEdgesG = ctx.stackEdgesG;
  var srcFramesEl = ctx.srcFramesEl;
  var nodesWrap = ctx.nodesWrap;
  var deadLayerEl = ctx.deadLayerEl;
  var deadUnattachedEl = ctx.deadUnattachedEl;
  var deadBtn = ctx.deadBtn;
  var frontierBtn = ctx.frontierBtn;
  var previewDrawer = ctx.previewDrawer;
  var baseStageH = ctx.baseStageH;

  var activeStackForChild = Object.create(null);
  var expandedSources = Object.create(null);
  var scrollGroupMeta = Object.create(null);
  var groupScrollTop = Object.create(null);
  var MAX_VISIBLE_EXCERPTS = 5;
  var SRC_ITEM_H = 66;
  var SRC_ITEM_GAP = 6;
  var SRC_BODY_PAD = 6;
  var SRC_BAR_H = 24;
  var SRC_FRAME_W = 232;

  var showDead = false;
  var openDeadSkirtCardId = null;
  var openUnattachedDead = false;

  // ---- Layer -1 Collapsible Paper Stacks ----
  function escHtml(s) {
    return String(s || "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }
  function chevSvg() {
    return '<svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 3.5L10.5 8L6 12.5"/></svg>';
  }
  function statusChipHtml(tone, code) {
    var cls = tone === "err" ? "t-err" : (tone === "warn" ? "t-warn" : "t-mute");
    return '<span class="st-chip ' + cls + '"><span class="st-dot ' + tone + '"></span>' + (code ? '<span>' + escHtml(code) + '</span>' : '') + '</span>';
  }

  // Collect source groups in vertical layout order
  var sourceGroups = [];
  var sourceGroupById = Object.create(null);
  var sourceNodesOrdered = Object.keys(DATA.nodes)
    .filter(function (id) { return DATA.nodes[id].kind === "source"; })
    .sort(function (a, b) { return (DATA.nodes[a].y || 0) - (DATA.nodes[b].y || 0); });

  sourceNodesOrdered.forEach(function (id) {
    var info = DATA.nodes[id];
    var sid = info.sourceId || info.slug;
    var g = sourceGroupById[sid];
    if (!g) {
      g = {
        sid: sid,
        citation: info.sourceCitation || sid,
        blob: info.sourceBlob || "SRC",
        items: [],
        firstX: info.x || 0,
        firstY: info.y || 0
      };
      sourceGroupById[sid] = g;
      sourceGroups.push(g);
    }
    g.items.push(id);
  });

  var hasAnyMultiSource = sourceGroups.some(function (g) { return g.items.length >= 2; });
  if (hasAnyMultiSource) {
    sourceGroups.forEach(function (g) {
      if (g.items.length >= 2) {
        var hasSuspect = g.items.some(function (id) { return !!DATA.nodes[id].isSuspect; });
        expandedSources[g.sid] = !DATA.boardGroupSources || hasSuspect;
      }
    });
  }

  function summarizeSourceGroup(g) {
    var total = g.items.length;
    var ver = 0, susp = 0, todo = 0;
    var downMap = Object.create(null);
    var citeCards = Object.create(null);
    var directSignoff = 0;
    g.items.forEach(function (id) {
      var inf = DATA.nodes[id];
      if (inf.isSuspect || inf.statusTone === "err") susp++;
      else if (inf.statusTone === "ok") ver++;
      else todo++;
      (inf.downstream || []).forEach(function (d) { downMap[d] = true; });
      if (inf.statusTone !== "ok") directSignoff++;
    });
    (DATA.sourceEdges || []).forEach(function (se) {
      if (g.items.indexOf(se.from) !== -1) citeCards[se.to] = true;
    });
    var tone = "ok", code = "", stateLabel = "verified", badgeTone = "success";
    if (susp > 0) { tone = "err"; code = susp + " SUSP"; stateLabel = susp + " suspect"; badgeTone = "error"; }
    else if (todo > 0) { tone = "warn"; code = ver + "/" + total + " VER"; stateLabel = ver + "/" + total + " verified"; badgeTone = "warning"; }
    var downList = Object.keys(downMap);
    var blastCards = downList.filter(function (id) { return id.indexOf("card:") === 0; }).length;
    return {
      total: total, ver: ver, susp: susp, todo: todo,
      tone: tone, code: code, stateLabel: stateLabel, badgeTone: badgeTone,
      downstream: downList, blastCards: blastCards,
      citeCount: Object.keys(citeCards).length,
      directSignoff: directSignoff
    };
  }

  function updateScrollGroupEdges(sid) {
    var meta = scrollGroupMeta[sid];
    if (!meta || !meta.scrollEl) return;
    var sc = meta.scrollEl;
    var st = sc.scrollTop;
    groupScrollTop[sid] = st;
    if (meta.frameEl) {
      meta.frameEl.classList.toggle("has-scroll-top", st > 2);
      meta.frameEl.classList.toggle("has-scroll-bottom", st + sc.clientHeight < sc.scrollHeight - 2);
    }
    var minY = meta.bodyTop + 6;
    var maxY = meta.bodyBottom - 6;
    var x1 = meta.frameX + meta.frameW;
    meta.edgePaths.forEach(function (entry) {
      var childEl = meta.childEls[entry.from];
      var itemTop = childEl ? childEl.offsetTop : (SRC_BODY_PAD + entry.idx * (SRC_ITEM_H + SRC_ITEM_GAP));
      var rawY = meta.bodyTop + itemTop - st + SRC_ITEM_H * 0.5;
      var clipped = rawY < meta.bodyTop + 2 || rawY > meta.bodyBottom - 2;
      var y1 = Math.max(minY, Math.min(maxY, rawY));
      var x2 = entry.toNode.x;
      var y2 = entry.toNode.y + entry.toNode.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      entry.path.setAttribute("d", d);
      entry.path.classList.toggle("is-clipped-edge", clipped);
    });
  }

  function layoutSourceStacks() {
    if (!hasAnyMultiSource || !nodesWrap || !srcFramesEl || !stackEdgesG) return;

    // Hide static source edges once; dynamic <g id="cb-stack-edges"> renders all Layer -1 wires
    if (staticEdgesG) {
      Array.from(staticEdgesG.querySelectorAll(".edge-source")).forEach(function (p) {
        p.style.display = "none";
      });
    }
    // Reparent any excerpt nodes currently inside scroll containers back to nodesWrap before rebuilding
    Array.from(srcFramesEl.querySelectorAll(".cb-node.cb-source")).forEach(function (el) {
      el.classList.remove("is-in-scroll");
      nodesWrap.appendChild(el);
    });
    // Clear previous synthesized stack nodes, group frames, and stack edges
    Array.from(nodesWrap.querySelectorAll(".cb-src-stack-collapsed")).forEach(function (el) {
      el.remove();
    });
    srcFramesEl.innerHTML = "";
    stackEdgesG.innerHTML = "";
    activeStackForChild = Object.create(null);
    scrollGroupMeta = Object.create(null);

    var nodeById = ctx.getNodeById();
    var baseX = sourceGroups.length ? sourceGroups[0].firstX : 72;
    var curY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : 92;
    var geomById = Object.create(null);
    var dynEdges = [];
    var edgeSeen = Object.create(null);

    sourceGroups.forEach(function (g) {
      var sum = summarizeSourceGroup(g);
      var hasMulti = g.items.length >= 2;
      var expanded = !hasMulti || !!expandedSources[g.sid];

      if (hasMulti && !expanded) {
        var stackId = "stack:" + g.sid;
        var rect = { x: baseX, y: curY, w: 224, h: 76 };
        geomById[stackId] = rect;

        // Hide individual excerpt nodes while folded & derive live/static-safe source href
        var stackHref = "";
        g.items.forEach(function (cid) {
          activeStackForChild[cid] = stackId;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {
            if (!stackHref) {
              var ca = childEl.querySelector("a.cb-open-link");
              var rawH = ca ? (ca.getAttribute("href") || "") : "";
              if (rawH) {
                stackHref = rawH.replace(/\/e\/[^/?]+\/index\.html$/, "/index.html").replace(/\/e\/[^/?]+(?=(\?|$))/, "");
              }
            }
            childEl.classList.remove("is-in-scroll");
            childEl.hidden = true;
          }
          if (ctx.getPinnedId() === cid) ctx.setPinnedId(stackId);
        });
        if (!stackHref) stackHref = "/library/" + encodeURIComponent(g.sid);

        // Register stack metadata in DATA.nodes
        DATA.nodes[stackId] = {
          kind: "stack",
          sourceId: g.sid,
          sourceCitation: g.citation,
          slug: g.sid,
          title: g.citation,
          state: sum.stateLabel,
          tone: sum.badgeTone,
          statusTone: sum.tone,
          isSuspect: sum.susp > 0,
          upstream: [],
          downstream: sum.downstream,
          blastCards: sum.blastCards,
          blockers: sum.susp > 0 ? ["Contains suspect excerpt — unfold stack to inspect."] : [],
          directSignoff: sum.directSignoff,
          inheritedSignoff: 0,
          href: stackHref,
          x: rect.x, y: rect.y, w: rect.w, h: rect.h
        };

        var stackEl = document.createElement("div");
        stackEl.className = "cb-node cb-source cb-src-stack-collapsed st-" + sum.tone + (sum.susp > 0 ? " is-suspect" : "");
        stackEl.setAttribute("role", "group");
        stackEl.setAttribute("data-id", stackId);
        stackEl.setAttribute("data-role", "source");
        stackEl.setAttribute("data-source-id", g.sid);
        stackEl.style.left = rect.x.toFixed(1) + "px";
        stackEl.style.top = rect.y.toFixed(1) + "px";
        stackEl.style.width = rect.w.toFixed(1) + "px";
        stackEl.style.height = rect.h.toFixed(1) + "px";
        stackEl.innerHTML =
          '<div class="slot-top">' +
            '<span class="slot-top-left">' +
              '<button type="button" class="cb-stack-chev" aria-expanded="false" data-toggle-stack="' + escHtml(g.sid) + '" title="Expand ' + sum.total + ' excerpts" aria-label="Expand excerpts">' + chevSvg() + '</button>' +
              '<span class="c-kind is-src">SRC &middot; ' + escHtml(g.blob) + '</span>' +
            '</span>' +
            '<span class="slot-top-right">' +
              '<span class="slot-status-wrap">' + statusChipHtml(sum.tone, sum.code) + '</span>' +
              '<a class="cb-open-link" draggable="false" title="Open in Library" aria-label="Open source">&#8599;</a>' +
            '</span>' +
          '</div>' +
          '<button type="button" class="cb-card-title slot-title-1" aria-pressed="false" style="padding-left:19px">' + escHtml(g.citation) + '</button>' +
          '<div class="slot-foot" style="padding-left:19px">' +
            '<span class="slot-foot-left mono t-sub">' + sum.total + ' excerpts &middot; click &rsaquo;</span>' +
            '<span class="slot-foot-right mono t-sub">' + sum.citeCount + (sum.citeCount === 1 ? ' use' : ' uses') + '</span>' +
          '</div>';
        var stackLink = stackEl.querySelector("a.cb-open-link");
        if (stackLink) stackLink.setAttribute("href", stackHref);
        nodesWrap.appendChild(stackEl);
        ctx.bindNodeInteractions(stackEl);

        // Deduplicated stack edges
        (DATA.sourceEdges || []).forEach(function (se) {
          if (g.items.indexOf(se.from) === -1) return;
          var key = stackId + "->" + se.to;
          if (edgeSeen[key]) return;
          edgeSeen[key] = true;
          var sev = sum.tone === "err" ? "edge-blocker" : (sum.tone === "warn" ? "edge-warn" : (sum.tone === "ok" ? "edge-clean" : "edge-muted"));
          dynEdges.push({ from: stackId, to: se.to, severity: sev, isSuspect: sum.susp > 0, groupSid: null });
        });

        curY += rect.h + 18;
      } else if (hasMulti) {
        // Expanded paper group frame (scrollable above MAX_VISIBLE_EXCERPTS with live-bending edges)
        var frameTop = curY;
        var naturalBodyH = g.items.length * SRC_ITEM_H + Math.max(0, g.items.length - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var maxBodyH = MAX_VISIBLE_EXCERPTS * SRC_ITEM_H + (MAX_VISIBLE_EXCERPTS - 1) * SRC_ITEM_GAP + SRC_BODY_PAD * 2;
        var isScrollable = g.items.length > MAX_VISIBLE_EXCERPTS;
        var bodyH = isScrollable ? maxBodyH : naturalBodyH;
        var frameH = SRC_BAR_H + bodyH;

        var frameEl = document.createElement("div");
        frameEl.className = "cb-src-group-frame st-" + sum.tone + (sum.susp > 0 ? " has-suspect" : "") + (isScrollable ? " is-scrollable" : "");
        frameEl.setAttribute("data-source-id", g.sid);
        frameEl.style.left = baseX.toFixed(1) + "px";
        frameEl.style.top = frameTop.toFixed(1) + "px";
        frameEl.style.width = SRC_FRAME_W.toFixed(1) + "px";
        frameEl.style.height = frameH.toFixed(1) + "px";
        frameEl.innerHTML =
          '<button type="button" class="cb-src-group-bar" aria-expanded="true" data-toggle-stack="' + escHtml(g.sid) + '" title="Collapse ' + escHtml(g.citation) + '">' +
            '<span class="cb-src-group-bar-left">' +
              '<span class="cb-stack-chev is-open">' + chevSvg() + '</span>' +
              '<span class="cb-src-group-name">' + escHtml(g.citation) + '</span>' +
            '</span>' +
            statusChipHtml(sum.tone, sum.code) +
          '</button>' +
          '<div class="cb-src-group-scroll" style="height:' + bodyH.toFixed(1) + 'px"></div>';
        var scrollEl = frameEl.querySelector(".cb-src-group-scroll");
        var childEls = Object.create(null);
        var idxById = Object.create(null);
        var firstSuspectEl = null;

        g.items.forEach(function (cid, idx) {
          idxById[cid] = idx;
          var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
          if (childEl) {
            childEl.hidden = false;
            childEl.classList.add("is-in-scroll");
            childEl.style.left = "";
            childEl.style.top = "";
            childEl.style.width = "";
            childEl.style.height = "";
            scrollEl.appendChild(childEl);
            childEls[cid] = childEl;
            if (!firstSuspectEl && childEl.classList.contains("is-suspect")) firstSuspectEl = childEl;
          }
          var estY = frameTop + SRC_BAR_H + SRC_BODY_PAD + idx * (SRC_ITEM_H + SRC_ITEM_GAP);
          geomById[cid] = { x: baseX, y: estY, w: SRC_FRAME_W, h: SRC_ITEM_H };
          if (DATA.nodes[cid]) {
            DATA.nodes[cid].x = baseX;
            DATA.nodes[cid].y = estY;
            DATA.nodes[cid].w = SRC_FRAME_W;
            DATA.nodes[cid].h = SRC_ITEM_H;
          }
        });

        srcFramesEl.appendChild(frameEl);
        if (typeof groupScrollTop[g.sid] === "number") {
          scrollEl.scrollTop = groupScrollTop[g.sid];
        } else if (firstSuspectEl && isScrollable) {
          scrollEl.scrollTop = Math.max(0, firstSuspectEl.offsetTop - SRC_BODY_PAD);
        }

        var meta = {
          sid: g.sid,
          frameEl: frameEl,
          scrollEl: scrollEl,
          frameX: baseX,
          frameY: frameTop,
          frameW: SRC_FRAME_W,
          frameH: frameH,
          bodyTop: frameTop + SRC_BAR_H,
          bodyBottom: frameTop + frameH,
          childEls: childEls,
          idxById: idxById,
          edgePaths: []
        };
        scrollGroupMeta[g.sid] = meta;

        var scrollRaf = 0;
        scrollEl.addEventListener("scroll", function () {
          if (scrollRaf) return;
          scrollRaf = window.requestAnimationFrame(function () {
            scrollRaf = 0;
            updateScrollGroupEdges(g.sid);
          });
        }, { passive: true });

        if (ctx.getPinnedId() === "stack:" + g.sid) ctx.setPinnedId(g.items[0] || null);

        (DATA.sourceEdges || []).forEach(function (se) {
          if (g.items.indexOf(se.from) === -1) return;
          dynEdges.push({
            from: se.from,
            to: se.to,
            severity: se.severity,
            isSuspect: se.isSuspect,
            groupSid: g.sid
          });
        });
        curY = frameTop + frameH + 14;
      } else {
        // Single-excerpt source renders directly as a slip
        var cid = g.items[0];
        var childEl = nodeById[cid] || nodesWrap.querySelector('[data-id="' + CSS.escape(cid) + '"]');
        var rect = { x: baseX, y: curY, w: 224, h: 68 };
        geomById[cid] = rect;
        if (childEl) {
          childEl.classList.remove("is-in-scroll");
          childEl.hidden = false;
          childEl.style.left = rect.x.toFixed(1) + "px";
          childEl.style.top = rect.y.toFixed(1) + "px";
          childEl.style.width = rect.w.toFixed(1) + "px";
          childEl.style.height = rect.h.toFixed(1) + "px";
        }
        if (DATA.nodes[cid]) {
          DATA.nodes[cid].x = rect.x;
          DATA.nodes[cid].y = rect.y;
          DATA.nodes[cid].w = rect.w;
          DATA.nodes[cid].h = rect.h;
        }
        (DATA.sourceEdges || []).forEach(function (se) {
          if (se.from === cid) dynEdges.push({ from: se.from, to: se.to, severity: se.severity, isSuspect: se.isSuspect, groupSid: null });
        });
        curY += rect.h + 14;
      }
    });

    // Render live SVG Bezier curves in stage coordinates
    var svgNS = "http://www.w3.org/2000/svg";
    dynEdges.forEach(function (se) {
      var a = geomById[se.from];
      var b = DATA.nodes[se.to];
      if (!a || !b) return;
      var x1 = a.x + a.w, y1 = a.y + a.h * 0.5;
      var x2 = b.x, y2 = b.y + b.h * 0.5;
      var dx = Math.max(42, (x2 - x1) * 0.45);
      var d = "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
              " C " + (x1 + dx).toFixed(1) + " " + y1.toFixed(1) + ", " +
              (x2 - dx).toFixed(1) + " " + y2.toFixed(1) + ", " +
              x2.toFixed(1) + " " + y2.toFixed(1);
      var p = document.createElementNS(svgNS, "path");
      var cls = "cb-edge " + se.severity + " edge-source" + (se.isSuspect ? " edge-suspect-source" : "");
      var marker = se.severity === "edge-blocker" ? "url(#cb-arr-blocker)"
                 : (se.severity === "edge-clean" ? "url(#cb-arr-clean)"
                 : (se.severity === "edge-warn" ? "url(#cb-arr-warn)" : "url(#cb-arr-muted)"));
      p.setAttribute("class", cls);
      p.setAttribute("data-from", se.from);
      p.setAttribute("data-to", se.to);
      p.setAttribute("d", d);
      p.setAttribute("marker-end", marker);
      stackEdgesG.appendChild(p);
      if (se.groupSid && scrollGroupMeta[se.groupSid]) {
        var gm = scrollGroupMeta[se.groupSid];
        gm.edgePaths.push({ path: p, from: se.from, toNode: b, idx: gm.idxById[se.from] || 0 });
      }
    });

    // Sync initial curved edge endpoints & top/bottom scroll shadow indicators
    Object.keys(scrollGroupMeta).forEach(function (sid) {
      updateScrollGroupEdges(sid);
    });

    // Expand stage height if unfolded stacks exceed base height and sync live allBounds
    var nextH = Math.max(baseStageH, curY + 96);
    stage.style.height = nextH.toFixed(1) + "px";
    if (svgEl) {
      var sw = parseFloat(svgEl.getAttribute("width")) || 800;
      svgEl.setAttribute("height", nextH.toFixed(1));
      svgEl.setAttribute("viewBox", "0 0 " + sw.toFixed(1) + " " + nextH.toFixed(1));
    }
    if (DATA.allBounds && DATA.cardBounds) {
      var minSrcY = sourceGroups.length ? Math.min(sourceGroups[0].firstY, 92) : DATA.cardBounds.minY;
      DATA.allBounds.minY = Math.min(DATA.cardBounds.minY, minSrcY);
      DATA.allBounds.maxY = Math.max(DATA.cardBounds.maxY, curY + 24);
    }

    // Bind stack toggle buttons
    stage.querySelectorAll("[data-toggle-stack]").forEach(function (btn) {
      if (btn.getAttribute("data-stack-bound") === "1") return;
      btn.setAttribute("data-stack-bound", "1");
      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        ev.preventDefault();
        var sid = btn.getAttribute("data-toggle-stack");
        if (!sid) return;
        expandedSources[sid] = !expandedSources[sid];
        layoutSourceStacks();
        ctx.renderHighlight();
      });
    });

    ctx.refreshNodeAndEdgeIndex();
  }

  // ---- Dead Ends Flush Nest Layer ----
  function clearDeadPeerHighlights() {
    ctx.getNodeEls().forEach(function (el) {
      el.classList.remove("is-dead-peer");
    });
  }

  function highlightDeadPeers(deadItem) {
    clearDeadPeerHighlights();
    if (!deadItem) return;
    var nodeById = ctx.getNodeById();
    var peers = (deadItem.targets || []).concat(deadItem.deps || []);
    peers.forEach(function (cid) {
      if (nodeById[cid]) nodeById[cid].classList.add("is-dead-peer");
    });
  }

  function selectDeadEnd(deadId) {
    if (!deadId || !DATA.nodes[deadId]) return;
    ctx.setPinnedId(deadId);
    ctx.setHoveredId(null);
    ctx.setFrontierOnly(false);
    if (frontierBtn) {
      frontierBtn.setAttribute("aria-pressed", "false");
      frontierBtn.classList.remove("is-on");
    }
    ctx.renderHighlight();
    if (!DATA.staticExport && previewDrawer) {
      if (!ctx.isPreviewOpen()) ctx.setPreviewOpen(true);
      else ctx.loadPreviewForNode(deadId);
    }
    renderDeadEnds();
  }

  function closeDeadPopovers() {
    if (!openDeadSkirtCardId && !openUnattachedDead) return false;
    openDeadSkirtCardId = null;
    openUnattachedDead = false;
    clearDeadPeerHighlights();
    renderDeadEnds();
    return true;
  }

  function renderDeadEnds() {
    if (!deadLayerEl) return;
    var list = DATA.deadEnds || [];
    vp.setAttribute("data-show-dead", showDead ? "1" : "0");
    if (deadBtn) {
      deadBtn.setAttribute("aria-pressed", showDead ? "true" : "false");
      deadBtn.classList.toggle("is-on", showDead);
    }
    if (!showDead || !list.length) {
      deadLayerEl.innerHTML = "";
      if (deadUnattachedEl) {
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      }
      clearDeadPeerHighlights();
      return;
    }

    // Group dead ends under attached live cards (targets as x, deps as down-right; deduplicated per card)
    var byCard = Object.create(null);
    var unattached = [];
    list.forEach(function (d) {
      var attachedAny = false;
      var seenForThis = Object.create(null);
      (d.targets || []).forEach(function (cid) {
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({ dead: d, role: "\u00d7", roleLabel: "Failed attack targeting this card" });
      });
      (d.deps || []).forEach(function (cid) {
        if (!DATA.nodes[cid]) return;
        attachedAny = true;
        if (seenForThis[cid]) return;
        seenForThis[cid] = true;
        if (!byCard[cid]) byCard[cid] = [];
        byCard[cid].push({ dead: d, role: "\u2198", roleLabel: "Failed branch depending on this card" });
      });
      if (!attachedAny) {
        unattached.push(d);
      }
    });

    var pinnedId = ctx.getPinnedId();
    deadLayerEl.innerHTML = "";
    Object.keys(byCard).forEach(function (cid) {
      var host = DATA.nodes[cid];
      if (!host) return;
      var entries = byCard[cid];
      var isOpen = openDeadSkirtCardId === cid;
      var anyCx = entries.some(function (e) { return !!e.dead.hasCx; });
      var hasActiveDead = entries.some(function (e) { return e.dead.id === pinnedId; });

      var skirt = document.createElement("div");
      skirt.className = "cb-dead-skirt" + (isOpen ? " is-open" : "") + (hasActiveDead ? " is-active" : "");
      skirt.setAttribute("data-host-id", cid);
      skirt.style.left = host.x.toFixed(1) + "px";
      skirt.style.top = (host.y + host.h - 1).toFixed(1) + "px";
      skirt.style.width = host.w.toFixed(1) + "px";

      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "cb-dead-skirt-btn";
      btn.setAttribute("aria-expanded", isOpen ? "true" : "false");

      var leftSpan = document.createElement("span");
      leftSpan.className = "cb-dead-skirt-left";
      var tag = document.createElement("span");
      tag.className = "c-kind is-dead";
      tag.textContent = "DEAD";
      var cnt = document.createElement("span");
      cnt.className = "mono t-sub";
      cnt.textContent = "\u00b7 " + entries.length + " pruned";
      leftSpan.appendChild(tag);
      leftSpan.appendChild(cnt);
      if (anyCx) {
        var cx = document.createElement("span");
        cx.className = "mono t-mute dead-cx-tag";
        cx.textContent = "cx";
        leftSpan.appendChild(cx);
      }
      var chev = document.createElement("span");
      chev.className = "cb-dead-skirt-chev";
      chev.textContent = isOpen ? "\u25be" : "\u25b8";
      btn.appendChild(leftSpan);
      btn.appendChild(chev);

      btn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        openUnattachedDead = false;
        openDeadSkirtCardId = isOpen ? null : cid;
        clearDeadPeerHighlights();
        renderDeadEnds();
      });
      skirt.appendChild(btn);

      if (isOpen) {
        var pop = document.createElement("div");
        pop.className = "cb-dead-pop";
        entries.forEach(function (item) {
          var row = document.createElement("button");
          row.type = "button";
          row.className = "cb-dead-row" + (ctx.getPinnedId() === item.dead.id ? " is-selected" : "");
          row.title = item.dead.title + " \u2014 " + item.roleLabel;
          var rGlyph = document.createElement("span");
          rGlyph.className = "mono t-mute cb-dead-row-glyph";
          rGlyph.textContent = item.role;
          var rTitle = document.createElement("span");
          rTitle.className = "cb-dead-row-title";
          rTitle.textContent = item.dead.title;
          row.appendChild(rGlyph);
          row.appendChild(rTitle);
          if (item.dead.hasCx) {
            var rCx = document.createElement("span");
            rCx.className = "mono t-mute dead-cx-tag";
            rCx.textContent = "cx";
            row.appendChild(rCx);
          }
          row.addEventListener("mouseenter", function () { highlightDeadPeers(item.dead); });
          row.addEventListener("mouseleave", function () { clearDeadPeerHighlights(); });
          row.addEventListener("click", function (ev) {
            ev.stopPropagation();
            selectDeadEnd(item.dead.id);
          });
          pop.appendChild(row);
        });
        skirt.appendChild(pop);
      }

      deadLayerEl.appendChild(skirt);
    });

    if (deadUnattachedEl) {
      if (!unattached.length) {
        deadUnattachedEl.hidden = true;
        deadUnattachedEl.innerHTML = "";
      } else {
        deadUnattachedEl.hidden = false;
        deadUnattachedEl.innerHTML = "";
        if (openUnattachedDead) {
          var uPop = document.createElement("div");
          uPop.className = "cb-dead-unattached-pop";
          unattached.forEach(function (d) {
            var row = document.createElement("button");
            row.type = "button";
            row.className = "cb-dead-row" + (ctx.getPinnedId() === d.id ? " is-selected" : "");
            row.title = d.title;
            var rGlyph = document.createElement("span");
            rGlyph.className = "mono t-mute cb-dead-row-glyph";
            rGlyph.textContent = "\u00d7";
            var rTitle = document.createElement("span");
            rTitle.className = "cb-dead-row-title";
            rTitle.textContent = d.title;
            row.appendChild(rGlyph);
            row.appendChild(rTitle);
            if (d.hasCx) {
              var rCx = document.createElement("span");
              rCx.className = "mono t-mute dead-cx-tag";
              rCx.textContent = "cx";
              row.appendChild(rCx);
            }
            row.addEventListener("click", function (ev) {
              ev.stopPropagation();
              selectDeadEnd(d.id);
            });
            uPop.appendChild(row);
          });
          deadUnattachedEl.appendChild(uPop);
        }
        var uBtn = document.createElement("button");
        uBtn.type = "button";
        uBtn.className = "cb-hud-btn cb-dead-unattached-btn" + (openUnattachedDead ? " is-on" : "");
        uBtn.setAttribute("aria-expanded", openUnattachedDead ? "true" : "false");
        uBtn.innerHTML = '<span class="c-kind is-dead">DEAD</span><span>Thread dead ends (' + unattached.length + ')</span><span class="cb-dead-skirt-chev">' + (openUnattachedDead ? '\u25be' : '\u25b8') + '</span>';
        uBtn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          openDeadSkirtCardId = null;
          openUnattachedDead = !openUnattachedDead;
          renderDeadEnds();
        });
        deadUnattachedEl.appendChild(uBtn);
      }
    }
    syncDeadSkirtDimming();
  }

  function syncDeadSkirtDimming() {
    if (!deadLayerEl) return;
    var nodeById = ctx.getNodeById();
    deadLayerEl.querySelectorAll(".cb-dead-skirt").forEach(function (sk) {
      var hid = sk.getAttribute("data-host-id");
      var hostEl = hid ? nodeById[hid] : null;
      var dim = !!(hostEl && hostEl.classList.contains("is-dim")) && !sk.classList.contains("is-open") && !sk.classList.contains("is-active");
      sk.classList.toggle("is-dim", dim);
    });
  }

  function setShowDead(next) {
    showDead = !!next;
    if (!showDead) {
      openDeadSkirtCardId = null;
      openUnattachedDead = false;
      var pinnedId = ctx.getPinnedId();
      if (pinnedId && pinnedId.indexOf("dead:") === 0) {
        ctx.setPinnedId(null);
        if (ctx.isPreviewOpen()) ctx.renderEmptyPreview();
        ctx.renderHighlight();
      }
    }
    renderDeadEnds();
  }

  if (hasAnyMultiSource) {
    layoutSourceStacks();
  }

  return {
    SRC_ITEM_H: SRC_ITEM_H,
    hasAnyMultiSource: hasAnyMultiSource,
    layoutSourceStacks: layoutSourceStacks,
    updateScrollGroupEdges: updateScrollGroupEdges,
    getActiveStackForChild: function (id) { return activeStackForChild[id] || null; },
    getScrollGroupMeta: function (sid) { return scrollGroupMeta[sid] || null; },
    unfoldSourceForNode: function (id, info) {
      if (info && info.kind === "source" && activeStackForChild[id] && info.sourceId) {
        expandedSources[info.sourceId] = true;
        layoutSourceStacks();
      }
    },
    getShowDead: function () { return showDead; },
    setShowDead: setShowDead,
    renderDeadEnds: renderDeadEnds,
    syncDeadSkirtDimming: syncDeadSkirtDimming,
    closeDeadPopovers: closeDeadPopovers,
    focusDeadEndAnchor: function (id, anchorCard) {
      if (!showDead) showDead = true;
      if (anchorCard && DATA.nodes[anchorCard]) {
        openDeadSkirtCardId = anchorCard;
        openUnattachedDead = false;
      } else {
        openDeadSkirtCardId = null;
        openUnattachedDead = true;
      }
      selectDeadEnd(id);
    }
  };
};
