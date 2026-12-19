// Manuscript slot interactions: Edit LaTeX with auto-grow, REFS insert,
// live symbol check, XSS-safe Split preview, PROOF 4-way mode bar, and Section TeX save.
(function () {
  var shell = document.getElementById("ms-shell");
  if (!shell) return;
  var lastActiveTa = null;

  function bridge() { return window.autocrankManuscript || null; }
  var esc = window.autocrankDom.esc;
  function getSlug() {
    var b = bridge();
    return (b && b.cfg && b.cfg.slug) || shell.getAttribute("data-ms-slug") || "";
  }
  function getSourceSha() {
    var b = bridge();
    return (b && b.cfg && b.cfg.sourceSha) || "";
  }
  function getManifestSha() {
    var b = bridge();
    return (b && b.cfg && b.cfg.manifestSha) || "";
  }
  function ackVersion() {
    var b = bridge();
    if (b && typeof b.ackVersion === "function") b.ackVersion();
    else if (typeof window.autocrankAckWorkspaceVersion === "function") window.autocrankAckWorkspaceVersion();
  }
  function notify(msg, isErr) {
    var b = bridge();
    if (b && typeof b.showToast === "function") b.showToast(msg, !!isErr);
  }
  function redrawLoom() {
    var b = bridge();
    if (b && typeof b.redrawBrackets === "function") b.redrawBrackets();
  }

  function postJson(url, payload) {
    return window.autocrankDom.postJson(url, payload || {}, {
      headers: { "Accept": "application/json" }
    });
  }

  function autoGrow(ta) {
    if (!ta) return;
    var prevFlex = ta.style.flex;
    ta.style.flex = "0 0 auto";
    ta.style.minHeight = "0px";
    ta.style.height = "auto";
    var h = Math.max(58, ta.scrollHeight + 4);
    ta.style.minHeight = h + "px";
    ta.style.height = h + "px";
    ta.style.flex = prevFlex;
  }

  function growDrawerTextareas(drawer) {
    if (!drawer || drawer.hidden) return;
    drawer.querySelectorAll("textarea.ms-tex-ta").forEach(autoGrow);
  }

  function markPreviewOverfullMath(pane) {
    if (!pane || pane.hidden) return;
    var nodes = pane.querySelectorAll(".katex-display");
    var flags = [];
    for (var i = 0; i < nodes.length; i++) {
      var el = nodes[i];
      var cw = el.clientWidth;
      flags.push(cw ? (el.scrollWidth > cw + 2) : null);
    }
    for (var j = 0; j < nodes.length; j++) {
      var over = flags[j];
      if (over === null) continue;
      var node = nodes[j];
      node.classList.toggle("is-overfull", over);
      if (over) node.setAttribute("title", "Scroll horizontally to view full equation");
      else node.removeAttribute("title");
    }
  }

  function observeEditorWidth(drawer) {
    if (!drawer || drawer._msWidthObs || typeof ResizeObserver !== "function") return;
    var edCol = drawer.querySelector(".ms-inbeat-editor");
    if (!edCol) return;
    var lastW = Math.round(edCol.clientWidth || 0);
    var obs = new ResizeObserver(function () {
      if (drawer.hidden) return;
      var w = Math.round(edCol.clientWidth || 0);
      if (w > 0 && Math.abs(w - lastW) > 1) {
        lastW = w;
        growDrawerTextareas(drawer);
        var comp = drawer.querySelector("[data-ms-inbeat-companion]");
        if (comp && !comp.hidden) {
          comp.querySelectorAll("[data-ms-split-pane]").forEach(markPreviewOverfullMath);
        }
        redrawLoom();
      }
    });
    obs.observe(edCol);
    drawer._msWidthObs = obs;
  }

  function readSlotMeta(drawer) {
    if (!drawer) return { canonicalStmt: "", canonicalProof: "", mode: "full" };
    if (drawer._msMeta) return drawer._msMeta;
    var el = drawer.querySelector("[data-ms-slot-meta]");
    var parsed = {};
    if (el) {
      try { parsed = JSON.parse(el.textContent || "{}") || {}; } catch (_) {}
    }
    drawer._msMeta = {
      canonicalStmt: String(parsed.canonicalStmt || ""),
      canonicalProof: String(parsed.canonicalProof || ""),
      mode: String(parsed.mode || "full")
    };
    return drawer._msMeta;
  }

  // Extract distinct LaTeX math symbols/commands from canonical statement for preservation check.
  function extractKeySymbols(tex) {
    if (!tex) return [];
    var seen = Object.create(null);
    var out = [];
    var re = /\\(?:mathcal|mathbb|mathrm|mathfrak|operatorname)\{[A-Za-z0-9_]+\}(?:_[A-Za-z0-9_{}]+)?|\\[a-zA-Z]{3,}(?:_[A-Za-z0-9]+)?/g;
    var ignore = {
      "\\begin": 1, "\\end": 1, "\\ref": 1, "\\eqref": 1, "\\cite": 1, "\\label": 1,
      "\\textbf": 1, "\\emph": 1, "\\textit": 1, "\\texttt": 1, "\\text": 1, "\\quad": 1,
      "\\qquad": 1, "\\left": 1, "\\right": 1, "\\frac": 1, "\\sum": 1, "\\prod": 1, "\\cdot": 1, "\\dots": 1
    };
    var m;
    while ((m = re.exec(tex)) !== null) {
      var tok = m[0];
      if (ignore[tok] || seen[tok]) continue;
      seen[tok] = true;
      out.push(tok);
      if (out.length >= 16) break;
    }
    return out;
  }

  // Strictly XSS-safe preview formatter: shares the rich list + balanced-brace LaTeX renderer
  // from manuscript-assist.js (fallback escapes raw input safely), then delegates math to KaTeX.
  function renderSafeLatexPreview(stmtTex, proofTex, mode) {
    var b = bridge();
    var graph = (b && b.cfg && b.cfg.loomGraph) || {};
    function blockHtml(raw, cls, lead) {
      if (!raw || !raw.trim()) return "";
      var body = typeof window.autocrankRenderLatexPreview === "function"
        ? window.autocrankRenderLatexPreview(raw, graph)
        : ("<p>" + esc(raw.trim()).replace(/\n\n+/g, "</p><p>").replace(/\n/g, "<br>") + "</p>");
      var leadHtml = lead ? ('<div class="ms-proof-lead-ro">' + esc(lead) + "</div>") : "";
      return '<div class="' + cls + '">' + leadHtml + body + "</div>";
    }
    var html = "";
    if (mode !== "proof") html += blockHtml(stmtTex, "ms-comp-stmt", "");
    if (mode !== "statement") {
      html += blockHtml(proofTex, "ms-comp-proof", mode === "sketch" ? "Proof sketch." : "Proof.");
    }
    return html || '<div class="small muted">Empty wording.</div>';
  }

  function renderSimpleLineDiff(beforeTxt, afterTxt) {
    var a = String(beforeTxt || "").replace(/\r\n/g, "\n").split("\n");
    var b = String(afterTxt || "").replace(/\r\n/g, "\n").split("\n");
    var setA = Object.create(null);
    var setB = Object.create(null);
    a.forEach(function (l) { setA[l] = true; });
    b.forEach(function (l) { setB[l] = true; });
    var lines = [];
    a.forEach(function (l) {
      if (!setB[l]) lines.push('<div class="ms-dline is-del"><span class="ms-dsig">-</span><span class="ms-dtxt">' + esc(l) + "</span></div>");
    });
    b.forEach(function (l) {
      if (!setA[l]) lines.push('<div class="ms-dline is-add"><span class="ms-dsig">+</span><span class="ms-dtxt">' + esc(l) + "</span></div>");
      else lines.push('<div class="ms-dline is-ctx"><span class="ms-dsig"> </span><span class="ms-dtxt">' + esc(l) + "</span></div>");
    });
    return lines.join("") || '<div class="small muted">Identical to canonical card.</div>';
  }

  function refreshEditorFeedback(drawer) {
    if (!drawer) return;
    var slotId = drawer.getAttribute("data-ms-slab-editor") || "";
    var meta = readSlotMeta(drawer);
    var stmtTa = drawer.querySelector("[data-ms-slot-stmt]");
    var proofTa = drawer.querySelector("[data-ms-slot-proof]");
    var curStmt = stmtTa ? stmtTa.value : "";
    var curProof = proofTa ? proofTa.value : "";

    // 1. Live symbol preservation check
    var stEl = drawer.querySelector("[data-ms-sym-status]");
    var drEl = drawer.querySelector("[data-ms-sym-dropped]");
    var syms = extractKeySymbols(meta.canonicalStmt);
    if (stEl && drEl && stmtTa && syms.length) {
      var dropped = syms.filter(function (sym) { return curStmt.indexOf(sym) < 0; });
      stEl.className = "mono ms-sym-status " + (dropped.length ? "t-err" : "subtle");
      stEl.title = dropped.length
        ? ("Local wording is missing " + dropped.length + " key symbol(s) from the canonical statement")
        : ("All " + syms.length + " tracked mathematical symbols from the canonical statement appear in your local wording");
      stEl.textContent = dropped.length
        ? (dropped.length + " symbol" + (dropped.length === 1 ? "" : "s") + " dropped")
        : (syms.length + "/" + syms.length + " sym");
      if (dropped.length) {
        drEl.hidden = false;
        drEl.innerHTML = '<span class="mono t-err">Dropped from statement:</span>'
          + dropped.map(function (d) { return '<span class="ms-sym-miss mono">' + esc(d) + "</span>"; }).join("");
      } else {
        drEl.hidden = true;
        drEl.innerHTML = "";
      }
    }

    // 2. Opt-in Split preview companion panes
    var comp = drawer.querySelector("[data-ms-inbeat-companion]");
    if (!comp || comp.hidden) return;
    var prevPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|preview") + '"]');
    var canonPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|canonical") + '"]');
    var diffPane = comp.querySelector('[data-ms-split-pane="' + CSS.escape(slotId + "|diff") + '"]');

    if (prevPane && !prevPane.hidden) {
      prevPane.innerHTML = renderSafeLatexPreview(curStmt, curProof, meta.mode);
      if (typeof renderAutocrankMath === "function") renderAutocrankMath(prevPane);
      markPreviewOverfullMath(prevPane);
    }
    if (canonPane && !canonPane.hidden && canonPane.dataset.msCanonDone !== "1") {
      canonPane.innerHTML = renderSafeLatexPreview(meta.canonicalStmt, meta.canonicalProof, meta.mode);
      if (typeof renderAutocrankMath === "function") renderAutocrankMath(canonPane);
      canonPane.dataset.msCanonDone = "1";
      markPreviewOverfullMath(canonPane);
    } else if (canonPane && !canonPane.hidden) {
      markPreviewOverfullMath(canonPane);
    }
    if (diffPane && !diffPane.hidden) {
      var beforeAll = [meta.canonicalStmt, meta.canonicalProof].filter(Boolean).join("\n\n");
      var afterAll = [curStmt, curProof].filter(Boolean).join("\n\n");
      diffPane.innerHTML = renderSimpleLineDiff(beforeAll, afterAll);
    }
  }

  function setSlotEditing(slab, editing) {
    if (!slab) return;
    var host = slab.querySelector(".ms-slab-editor-host");
    var body = slab.querySelector(".ms-card-slab-body");
    if (!editing) {
      slab.classList.remove("is-editing");
      if (host) host.hidden = true;
      var oldDrawer = slab.querySelector(".ms-slab-editor");
      if (oldDrawer) oldDrawer.hidden = true;
      if (body) body.hidden = false;
      window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
      redrawLoom();
      return;
    }

    var openLoadedDrawer = function (drawer) {
      var b = bridge();
      var sid = slab.getAttribute("data-ms-slot");
      if (b && typeof b.unfoldBeat === "function") b.unfoldBeat(sid);
      if (b && typeof b.focusBeat === "function") {
        b.focusBeat(sid, { skipPdf: true });
      }
      slab.classList.add("is-editing");
      if (host) host.hidden = false;
      if (drawer) drawer.hidden = false;
      if (body) body.hidden = true;
      window.AUTOCRANK_DIRTY = true;
      if (drawer) {
        observeEditorWidth(drawer);
        growDrawerTextareas(drawer);
        refreshEditorFeedback(drawer);
        var firstTa = drawer.querySelector("textarea");
        if (firstTa) {
          lastActiveTa = firstTa;
          firstTa.focus();
        }
      }
      redrawLoom();
    };

    var existingDrawer = slab.querySelector(".ms-slab-editor");
    if (existingDrawer) {
      openLoadedDrawer(existingDrawer);
      return;
    }
    if (!host || host.dataset.msLoading === "1") return;
    host.dataset.msLoading = "1";
    var slotId = host.getAttribute("data-ms-slab-editor-host") || slab.getAttribute("data-ms-slot") || "";
    var ckey = host.getAttribute("data-ms-container") || "";
    var idx = host.getAttribute("data-ms-idx") || "0";
    var url = "/manuscript/" + encodeURIComponent(getSlug())
      + "/slot/editor?slot=" + encodeURIComponent(slotId)
      + "&container=" + encodeURIComponent(ckey)
      + "&index=" + encodeURIComponent(idx);
    fetch(url, { headers: { "Accept": "text/html" }, cache: "no-store" })
      .then(function (r) {
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      })
      .then(function (html) {
        host.dataset.msLoading = "";
        host.innerHTML = html;
        openLoadedDrawer(host.querySelector(".ms-slab-editor"));
      })
      .catch(function (err) {
        host.dataset.msLoading = "";
        notify("Failed to load slot editor: " + ((err && err.message) || "error"), true);
      });
  }

  function saveSlotEditor(slotId) {
    var b = bridge();
    var drawer = shell.querySelector('.ms-slab-editor[data-ms-slab-editor="' + CSS.escape(slotId) + '"]');
    if (!drawer) return;
    var slab = drawer.closest(".ms-card-slab");

    var rawTa = drawer.querySelector("[data-ms-slot-raw]");
    var stmtTa = drawer.querySelector("[data-ms-slot-stmt]");
    var proofTa = drawer.querySelector("[data-ms-slot-proof]");
    var envSel = drawer.querySelector("[data-ms-slot-env]");
    var titleInp = drawer.querySelector("[data-ms-slot-title]");
    var hideTitleChk = drawer.querySelector("[data-ms-slot-hide-title]");
    var backingInp = drawer.querySelector("[data-ms-slot-backing]");
    var saveBtn = drawer.querySelector("[data-ms-slot-save]");
    if (saveBtn) { saveBtn.disabled = true; saveBtn.textContent = "Saving..."; }

    var editPayload = {
      slot: slotId,
      expected_source_sha256: getSourceSha(),
      expected_manifest_sha256: getManifestSha()
    };
    if (rawTa) {
      editPayload.raw_body = rawTa.value;
    } else {
      if (stmtTa) editPayload.statement = stmtTa.value;
      if (proofTa) editPayload.proof = proofTa.value;
    }
    if (envSel) editPayload.env = envSel.value;
    if (titleInp || hideTitleChk) {
      var hide = !!(hideTitleChk && hideTitleChk.checked);
      var val = titleInp ? titleInp.value.trim() : "";
      if (hide) editPayload.display_title = "";
      else if (val) editPayload.display_title = val;
      else editPayload.clear_display_title = true;
    }
    if (backingInp) {
      editPayload.backing = backingInp.value.split(",").map(function (s) { return s.trim(); }).filter(Boolean);
    }

    postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/slot/edit", editPayload).then(function (res) {
      if (!res.ok || !res.body || !res.body.ok) {
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
        notify((res.body && res.body.error) || "Failed to save slot wording.", true);
        return;
      }
      if (b && b.cfg && res.body.source_sha256) b.cfg.sourceSha = res.body.source_sha256;
      if (slab) setSlotEditing(slab, false);
      if (b && typeof b.applyPartial === "function" && res.body.partial) {
        b.applyPartial(res.body.partial, null, null);
      }
      ackVersion();
    }).catch(function (err) {
      if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
      notify("Failed to save slot wording: " + ((err && err.message) || "error"), true);
    });
  }

  function saveSectionTex(secId) {
    var wrap = shell.querySelector('.ms-sec-tex-wrap[data-ms-sec-tex="' + CSS.escape(secId) + '"]');
    if (!wrap) return;
    var saveBtn = wrap.querySelector("[data-ms-sec-tex-save]");
    if (saveBtn) { saveBtn.disabled = true; saveBtn.textContent = "Saving..."; }
    var blocks = [];
    wrap.querySelectorAll(".ms-sec-tex-blk").forEach(function (blk) {
      var kind = blk.getAttribute("data-ms-stex-kind");
      var id = blk.getAttribute("data-ms-stex-id");
      if (!kind || !id) return;
      var entry = { kind: kind, id: id };
      blk.querySelectorAll("textarea[data-ms-stex-field]").forEach(function (ta) {
        entry[ta.getAttribute("data-ms-stex-field")] = ta.value;
      });
      blocks.push(entry);
    });
    postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/section/save", {
      sec_id: secId,
      blocks: blocks,
      expected_source_sha256: getSourceSha()
    }).then(function (res) {
      if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section TeX"; }
      if (!res.ok || !res.body || !res.body.ok) {
        notify((res.body && res.body.error) || "Failed to save section TeX.", true);
        return;
      }
      wrap.hidden = true;
      wrap.classList.remove("is-editing");
      var sec = wrap.closest(".ms-sec-block");
      var body = sec && sec.querySelector(":scope > .ms-sec-body");
      if (body) body.hidden = false;
      window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
      var b = bridge();
      if (b && typeof b.applyPartial === "function" && res.body.partial) {
        b.applyPartial(res.body.partial, null, null);
      }
      ackVersion();
    }).catch(function (err) {
      if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save section TeX"; }
      notify("Section TeX save failed: " + ((err && err.message) || "error"), true);
    });
  }

  function insertRefAtCursor(labelKey) {
    if (!labelKey) return;
    var ta = (lastActiveTa && document.contains(lastActiveTa) && !lastActiveTa.closest("[hidden]"))
      ? lastActiveTa
      : shell.querySelector(".is-editing textarea.ms-tex-ta, .ms-prose-block.is-editing textarea, .ms-sec-tex-wrap:not([hidden]) textarea");
    var snip = "\\ref{" + labelKey + "}";
    if (!ta) {
      notify("Open Edit LaTeX on a card or prose block to insert " + snip, false);
      return;
    }
    var pos = ta.selectionStart != null ? ta.selectionStart : ta.value.length;
    var end = ta.selectionEnd != null ? ta.selectionEnd : pos;
    if (typeof window.autocrankInsertTextareaText === "function") {
      window.autocrankInsertTextareaText(ta, pos, end, snip);
    } else {
      ta.value = ta.value.slice(0, pos) + snip + ta.value.slice(end);
      ta.dispatchEvent(new Event("input", { bubbles: true }));
      ta.focus();
      ta.setSelectionRange(pos + snip.length, pos + snip.length);
    }
  }

  shell.addEventListener("focusin", function (ev) {
    var ta = ev.target && ev.target.closest ? ev.target.closest("textarea") : null;
    if (ta) lastActiveTa = ta;
  });

  var previewDebounceTimers = new WeakMap();
  var previewLastRunAt = new WeakMap();

  function scheduleEditorFeedback(drawer) {
    if (!drawer) return;
    var now = Date.now();
    var last = previewLastRunAt.get(drawer) || 0;
    var prev = previewDebounceTimers.get(drawer);
    if (prev) clearTimeout(prev);
    if (now - last >= 150) {
      previewLastRunAt.set(drawer, now);
      previewDebounceTimers.delete(drawer);
      refreshEditorFeedback(drawer);
      return;
    }
    previewDebounceTimers.set(drawer, setTimeout(function () {
      previewDebounceTimers.delete(drawer);
      previewLastRunAt.set(drawer, Date.now());
      refreshEditorFeedback(drawer);
    }, 150));
  }

  shell.addEventListener("input", function (ev) {
    var ta = ev.target && ev.target.closest ? ev.target.closest("textarea.ms-tex-ta") : null;
    if (!ta) return;
    autoGrow(ta);
    var drawer = ta.closest(".ms-slab-editor");
    if (drawer) scheduleEditorFeedback(drawer);
    redrawLoom();
  });

  document.addEventListener("click", function (ev) {
    var target = ev.target && ev.target.closest ? ev.target : null;
    if (!target || !shell.contains(target)) return;

    // 1. Paper header meta edit
    if (target.closest("[data-ms-open-meta]")) {
      var hdr = document.getElementById("ms-paper-header");
      var ed = document.getElementById("ms-meta-editor");
      if (ed && hdr) {
        var nextOpen = ed.hidden;
        ed.hidden = !nextOpen;
        hdr.classList.toggle("is-editing", nextOpen);
        window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
      }
      return;
    }
    if (target.closest("[data-ms-cancel-meta]")) {
      var hdrC = document.getElementById("ms-paper-header");
      var edC = document.getElementById("ms-meta-editor");
      if (edC) edC.hidden = true;
      if (hdrC) hdrC.classList.remove("is-editing");
      window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
      return;
    }
    var saveMeta = target.closest("[data-ms-save-meta]");
    if (saveMeta) {
      var tInp = document.getElementById("ms-meta-title");
      var aInp = document.getElementById("ms-meta-authors");
      var absChk = document.getElementById("ms-meta-abs-en");
      saveMeta.disabled = true;
      postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/meta", {
        title: tInp ? tInp.value : undefined,
        authors: aInp ? aInp.value : undefined,
        abstract_enabled: absChk ? !!absChk.checked : undefined
      }).then(function (res) {
        saveMeta.disabled = false;
        if (!res.ok || !res.body || !res.body.ok) {
          notify((res.body && res.body.error) || "Failed to update paper header.", true);
          return;
        }
        var hdrM = document.getElementById("ms-paper-header");
        var edM = document.getElementById("ms-meta-editor");
        if (edM) edM.hidden = true;
        if (hdrM) hdrM.classList.remove("is-editing");
        var b = bridge();
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
      }).catch(function (err) {
        saveMeta.disabled = false;
        notify("Failed to update paper header: " + ((err && err.message) || "network error"), true);
      });
      return;
    }

    // 2. PROOF 4-way segmented bar (Included | Sketch | Defer to §A | Omit)
    var pmBtn = target.closest("[data-ms-proof-mode]");
    if (pmBtn) {
      ev.stopPropagation();
      var pp = (pmBtn.getAttribute("data-ms-proof-mode") || "").split("|");
      var b = bridge();
      if (pp[0] && pp[1] && b && typeof b.sendStructure === "function") {
        b.sendStructure({ op: "set_proof_mode", slot: pp[0], placement: pp[1] });
      }
      return;
    }

    // 3. REFS quick-insert chip
    var refBtn = target.closest("[data-ms-ins-ref]");
    if (refBtn) {
      ev.stopPropagation();
      insertRefAtCursor(refBtn.getAttribute("data-ms-ins-ref"));
      return;
    }

    // 4. Stage-3 Edit LaTeX open / cancel / save / split preview / tabs / splice backing
    var editBtn = target.closest("[data-ms-edit-slot]");
    if (editBtn) {
      ev.stopPropagation();
      var slab = editBtn.closest(".ms-card-slab");
      if (slab) setSlotEditing(slab, !slab.classList.contains("is-editing"));
      return;
    }
    var cancelBtn = target.closest("[data-ms-slot-cancel]");
    if (cancelBtn) {
      ev.stopPropagation();
      var slabC = cancelBtn.closest(".ms-card-slab");
      if (slabC) setSlotEditing(slabC, false);
      return;
    }
    var saveBtn = target.closest("[data-ms-slot-save]");
    if (saveBtn) {
      ev.stopPropagation();
      var sId = saveBtn.getAttribute("data-ms-slot-save");
      if (sId) saveSlotEditor(sId);
      return;
    }
    var splitTog = target.closest("[data-ms-toggle-split-edit]");
    if (splitTog) {
      ev.stopPropagation();
      var drawer = splitTog.closest(".ms-slab-editor");
      if (drawer) {
        var grid = drawer.querySelector("[data-ms-inbeat-grid]");
        var comp = drawer.querySelector("[data-ms-inbeat-companion]");
        if (grid && comp) {
          var nextOn = comp.hidden;
          comp.hidden = !nextOn;
          grid.classList.toggle("is-split", nextOn);
          splitTog.classList.toggle("is-on", nextOn);
          splitTog.setAttribute("aria-pressed", nextOn ? "true" : "false");
          growDrawerTextareas(drawer);
          if (nextOn) refreshEditorFeedback(drawer);
          redrawLoom();
        }
      }
      return;
    }
    var splitTab = target.closest("[data-ms-split-tab]");
    if (splitTab) {
      ev.stopPropagation();
      var stp = (splitTab.getAttribute("data-ms-split-tab") || "").split("|");
      var drw = splitTab.closest(".ms-slab-editor");
      if (drw && stp[1]) {
        drw.querySelectorAll("[data-ms-split-tab]").forEach(function (btn) {
          btn.classList.toggle("is-active", btn === splitTab);
        });
        drw.querySelectorAll("[data-ms-split-pane]").forEach(function (pane) {
          pane.hidden = pane.getAttribute("data-ms-split-pane") !== (stp[0] + "|" + stp[1]);
        });
        refreshEditorFeedback(drw);
      }
      return;
    }
    var spliceBtn = target.closest("[data-ms-splice-backing]");
    if (spliceBtn) {
      ev.stopPropagation();
      var spId = spliceBtn.getAttribute("data-ms-splice-backing");
      if (!spId) return;
      if (!window.confirm("Append the formatted proofs of attached backing helper cards into this slot's local proof wording?")) return;
      spliceBtn.disabled = true;
      postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/slot/splice-backing", {
        slot: spId,
        expected_source_sha256: getSourceSha()
      }).then(function (res) {
        spliceBtn.disabled = false;
        if (!res.ok || !res.body || !res.body.ok) {
          notify((res.body && res.body.error) || "Failed to splice backing helper proofs.", true);
          return;
        }
        var b = bridge();
        if (b && b.cfg && res.body.source_sha256) b.cfg.sourceSha = res.body.source_sha256;
        var drawer = spliceBtn.closest(".ms-slab-editor");
        var pfTa = drawer ? drawer.querySelector("[data-ms-slot-proof]") : null;
        if (pfTa && typeof res.body.spliced_proof_tex === "string" && res.body.spliced_proof_tex.trim()) {
          var cur = (pfTa.value || "").trim();
          pfTa.value = cur ? (cur + "\n\n" + res.body.spliced_proof_tex) : res.body.spliced_proof_tex;
          autoGrow(pfTa);
          if (drawer) refreshEditorFeedback(drawer);
          redrawLoom();
        }
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
      }).catch(function (err) {
        spliceBtn.disabled = false;
        notify("Failed to splice backing helper proofs: " + ((err && err.message) || "network error"), true);
      });
      return;
    }

    // 5. Structured Section TeX unfurl & atomic save
    var unfBtn = target.closest("[data-ms-sec-unfurl]");
    if (unfBtn) {
      ev.stopPropagation();
      var suId = unfBtn.getAttribute("data-ms-sec-unfurl");
      var sec = suId && document.getElementById("ms-sec-" + suId);
      if (sec) {
        var wrap = sec.querySelector(':scope > .ms-sec-tex-wrap[data-ms-sec-tex="' + CSS.escape(suId) + '"]');
        var body = sec.querySelector(":scope > .ms-sec-body");
        if (wrap && body) {
          var opening = wrap.hidden;
          wrap.hidden = !opening;
          wrap.classList.toggle("is-editing", opening);
          body.hidden = opening;
          var hdrBtn = sec.querySelector('.ms-sec-head [data-ms-sec-unfurl="' + CSS.escape(suId) + '"]');
          if (hdrBtn) {
            hdrBtn.classList.toggle("is-on", opening);
            hdrBtn.textContent = opening ? "Done § TeX" : "Section TeX";
          }
          if (opening) wrap.querySelectorAll("textarea.ms-tex-ta").forEach(autoGrow);
          window.AUTOCRANK_DIRTY = !!shell.querySelector(".is-editing");
          redrawLoom();
        }
      }
      return;
    }
    var secSave = target.closest("[data-ms-sec-tex-save]");
    if (secSave) {
      ev.stopPropagation();
      var ssId = secSave.getAttribute("data-ms-sec-tex-save");
      if (ssId) saveSectionTex(ssId);
    }
  });

  // Standing setup checkbox on prose blocks
  document.addEventListener("change", function (ev) {
    var chk = ev.target && ev.target.closest ? ev.target.closest("[data-ms-prose-setup]") : null;
    if (!chk || !shell.contains(chk)) return;
    var pid = chk.getAttribute("data-ms-prose-setup");
    var b = bridge();
    if (pid && b && typeof b.sendStructure === "function") {
      b.sendStructure({ op: "set_prose_setup", prose_id: pid, setup: !!chk.checked });
    }
  });

  // Expose Stage-3 opener for double-click shortcut in manuscript.js
  window.autocrankOpenManuscriptSlotEditor = function (slab) {
    setSlotEditing(slab, true);
  };
})();
