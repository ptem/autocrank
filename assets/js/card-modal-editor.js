// Card Studio Modal Editor controller (loaded in LocalEdit mode only):
// Sections + Raw .md + quick inline NoteOnly editing, left-aligned [+] chip picker,
// staged dashed-red Undo, explicit hashed-save confirmation, live preview, and 409 disk diff.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  var editMode = null; // null | "note" | "sections" | "raw"
  var draft = null;
  var savedReadHtml = null;
  var statementUnlockedInDraft = false;
  var saveConfirmPending = null; // null | "save" | "save-and-run"
  var conflictDiskRaw = null;
  var conflictDiffMode = false;
  var pickerField = null;
  var previewTimer = null;
  var previewSeq = 0;
  var editorScope = null;
  var saving = false;

  function syncGlobalDirty(st) {
    var isDirty = !!(editMode && draft && st && analyzeChanges(st).dirty);
    window.Autocrank.dirtyScope("card-modal", isDirty);
  }

  function cm() { return window.Autocrank._cm || {}; }
  function esc(s) { return window.Autocrank.dom.esc(s); }
  function canon(s) { return String(s || "").replace(/\r\n/g, "\n").trim().replace(/\s+/g, " "); }

  function countUnquotedBrackets(line) {
    var delta = 0;
    var inStr = null;
    var escNext = false;
    for (var i = 0; i < line.length; i++) {
      var ch = line.charAt(i);
      if (escNext) { escNext = false; continue; }
      if (inStr) {
        if (inStr === '"' && ch === "\\") { escNext = true; continue; }
        if (ch === inStr) inStr = null;
        continue;
      }
      if (ch === "#") break;
      if (ch === '"' || ch === "'") { inStr = ch; continue; }
      if (ch === "[") delta += 1;
      else if (ch === "]") delta -= 1;
    }
    return delta;
  }

  function patchTomlFrontmatter(fmText, updates) {
    var lines = fmText.replace(/\r\n/g, "\n").split("\n");
    var splitIdx = lines.length;
    var depth = 0;
    for (var i = 0; i < lines.length; i++) {
      if (depth === 0 && /^\s*\[/.test(lines[i])) {
        splitIdx = i;
        break;
      }
      depth = Math.max(0, depth + countUnquotedBrackets(lines[i]));
    }
    var topLines = lines.slice(0, splitIdx);
    var tailLines = lines.slice(splitIdx);

    var entries = [];
    var idx = 0;
    while (idx < topLines.length) {
      var m = /^\s*([A-Za-z0-9_-]+)\s*=/.exec(topLines[idx]);
      if (m) {
        var key = m[1];
        var chunk = [topLines[idx]];
        var d = countUnquotedBrackets(topLines[idx]);
        idx += 1;
        while (d > 0 && idx < topLines.length) {
          chunk.push(topLines[idx]);
          d += countUnquotedBrackets(topLines[idx]);
          idx += 1;
        }
        entries.push({ key: key, lines: chunk });
      } else {
        entries.push({ key: null, lines: [topLines[idx]] });
        idx += 1;
      }
    }

    var seen = Object.create(null);
    var outTop = [];
    entries.forEach(function (ent) {
      if (ent.key && Object.prototype.hasOwnProperty.call(updates, ent.key)) {
        seen[ent.key] = true;
        var repl = updates[ent.key];
        if (repl !== null) outTop.push(repl);
      } else {
        ent.lines.forEach(function (l) { outTop.push(l); });
      }
    });

    // Trim trailing blank lines from top section before inserting new keys, then restore spacing.
    var trailingBlanks = [];
    while (outTop.length && outTop[outTop.length - 1].trim() === "") {
      trailingBlanks.unshift(outTop.pop());
    }
    Object.keys(updates).forEach(function (k) {
      if (!seen[k] && updates[k] !== null) outTop.push(updates[k]);
    });
    trailingBlanks.forEach(function (l) { outTop.push(l); });

    return tailLines.length ? outTop.concat(tailLines).join("\n") : outTop.join("\n");
  }

  function synthesizeRawMd(st, d) {
    var updates = {
      title: "title = " + JSON.stringify(d.title || st.title || ""),
      deps: (d.deps && d.deps.length) ? ("deps = " + JSON.stringify(d.deps)) : null,
      sources: (d.sources && d.sources.length) ? ("sources = " + JSON.stringify(d.sources)) : null,
      conventions: (d.conventions && d.conventions.length) ? ("conventions = " + JSON.stringify(d.conventions)) : null
    };
    if (st.kind === "dead_end") {
      updates.targets = (d.targets && d.targets.length) ? ("targets = " + JSON.stringify(d.targets)) : null;
      updates.revisit_when = (d.revisitWhen && d.revisitWhen.trim()) ? ("revisit_when = " + JSON.stringify(d.revisitWhen.trim())) : null;
    }

    var fmOut = null;
    var rawSrc = (st && st.rawText) || "";
    var fmMatch = /^(?:\uFEFF)?\+\+\+[ \t]*\r?\n([\s\S]*?)\r?\n\+\+\+[ \t]*(?:\r?\n|$)/.exec(rawSrc);
    if (fmMatch) {
      fmOut = patchTomlFrontmatter(fmMatch[1], updates);
    }

    var lines = ["+++"];
    if (fmOut !== null) {
      lines.push(fmOut);
    } else {
      lines.push(updates.title);
      lines.push("kind = " + JSON.stringify(st.kind || "claim"));
      if (updates.deps) lines.push(updates.deps);
      if (updates.targets) lines.push(updates.targets);
      if (updates.sources) lines.push(updates.sources);
      if (updates.conventions) lines.push(updates.conventions);
      if (updates.revisit_when) lines.push(updates.revisit_when);
      if (st.proofFile) lines.push("proof_file = " + JSON.stringify(st.proofFile));
    }
    lines.push("+++", "", "## " + (st.primaryLabel || "Statement"), "", (d.statement || "").trim());
    if (st.kind === "claim" || st.kind === "dead_end" || (d.proof && d.proof.trim())) {
      lines.push("", "## " + (st.secondaryLabel || "Proof"), "", (d.proof || "").trim());
    }
    if (d.notes && d.notes.trim()) {
      lines.push("", "## Notes", "", d.notes.trim());
    }
    lines.push("");
    return lines.join("\n");
  }

  function autoGrowAll() {
    var dlg = cm().getDialog && cm().getDialog();
    if (!dlg) return;
    dlg.querySelectorAll("textarea.cm-autogrow, textarea.cm-ed-title-ta").forEach(function (ta) {
      ta.style.height = "auto";
      ta.style.height = (ta.scrollHeight + 4) + "px";
    });
    if (editorScope) editorScope.refreshMetrics();
  }

  function analyzeChanges(st) {
    if (!st || !draft) {
      return { dirty: false, hashedReasons: [], needsConfirm: false, consequence: "" };
    }
    if (editMode === "note") {
      var nChg = String(draft.notes || "").trim() !== String(st.notes || "").trim();
      return { dirty: nChg, hashedReasons: [], needsConfirm: false, consequence: "" };
    }
    if (editMode === "raw") {
      var rChg = draft.raw !== draft.initialRaw;
      var rawReasons = rChg ? [{ kind: "edit", text: "Raw Markdown edited" }] : [];
      return {
        dirty: rChg,
        hashedReasons: rawReasons,
        needsConfirm: rChg,
        consequence: buildConsequence(st, true)
      };
    }

    var titleChg = String(draft.title || "").trim() !== String(st.title || "").trim();
    var stmtChg = canon(draft.statement) !== canon(st.statement);
    var proofChg = !st.proofFile && canon(draft.proof) !== canon(st.proof);
    var notesChg = String(draft.notes || "").trim() !== String(st.notes || "").trim();
    var revisitChg = st.kind === "dead_end" && String(draft.revisitWhen || "").trim() !== String(st.revisitWhen || "").trim();
    var targetsChg = st.kind === "dead_end" && JSON.stringify((draft.targets || []).slice().sort()) !== JSON.stringify((st.targets || []).slice().sort());

    var hashedReasons = [];
    if (stmtChg) hashedReasons.push({ kind: "edit", text: (st.primaryLabel || "Statement") + " edited" });
    if (proofChg) hashedReasons.push({ kind: "edit", text: (st.secondaryLabel || "Proof") + " edited" });

    var linkSpecs = [
      { field: "deps", singular: st.kind === "dead_end" ? "branch" : "premise" },
      { field: "sources", singular: "source" },
      { field: "conventions", singular: "convention" }
    ];
    linkSpecs.forEach(function (spec) {
      var orig = st[spec.field] || [];
      var cur = draft[spec.field] || [];
      orig.forEach(function (v) {
        if (cur.indexOf(v) === -1) hashedReasons.push({ kind: "rm", text: "Removed " + spec.singular + ": " + v });
      });
      cur.forEach(function (v) {
        if (orig.indexOf(v) === -1) hashedReasons.push({ kind: "add", text: "Added " + spec.singular + ": " + v });
      });
    });

    var unhashedChg = titleChg || notesChg || revisitChg || targetsChg;
    return {
      dirty: hashedReasons.length > 0 || unhashedChg,
      hashedReasons: hashedReasons,
      needsConfirm: hashedReasons.length > 0,
      stmtChg: stmtChg,
      proofChg: proofChg,
      consequence: buildConsequence(st, false)
    };
  }

  function joinList(arr) {
    if (arr.length <= 1) return arr[0] || "";
    if (arr.length === 2) return arr[0] + " and " + arr[1];
    return arr.slice(0, -1).join(", ") + ", and " + arr[arr.length - 1];
  }

  function buildConsequence(st, isRaw) {
    var resets = [];
    if (st.hasCurrentReferee) resets.push("blind referee");
    if (st.checksCount > 0) resets.push(st.checksCount + (st.checksCount === 1 ? " bound check" : " bound checks"));
    if (st.hasCurrentHumanSignoff) resets.push("human sign-off");
    var segs = [];
    if (resets.length) segs.push((isRaw ? "May reset " : "Resets ") + joinList(resets));
    else if (st.kind === "dead_end") segs.push("Updates hashed obstruction record");
    else if (st.kind === "claim") segs.push("Updates revision hash");
    if (st.staleDependents > 0) segs.push("marks " + st.staleDependents + (st.staleDependents === 1 ? " dependent card" : " dependent cards") + " stale");
    return segs.length ? (segs.join(" \u00b7 ") + ".") : "Changes the card revision hash.";
  }

  function setAuditControlsDisabled(dlg, disabled) {
    dlg.querySelectorAll("[data-cm-mut]").forEach(function (el) {
      if (disabled) {
        if (!el.hasAttribute("data-cm-prev-dis")) {
          el.setAttribute("data-cm-prev-dis", el.disabled ? "1" : "0");
          if (el.hasAttribute("title")) {
            el.setAttribute("data-cm-prev-title", el.getAttribute("title") || "");
          }
        }
        el.disabled = true;
        el.setAttribute("title", "Save or cancel edits first");
      } else if (el.hasAttribute("data-cm-prev-dis")) {
        el.disabled = el.getAttribute("data-cm-prev-dis") === "1";
        el.removeAttribute("data-cm-prev-dis");
        if (el.hasAttribute("data-cm-prev-title")) {
          el.setAttribute("title", el.getAttribute("data-cm-prev-title") || "");
          el.removeAttribute("data-cm-prev-title");
        } else {
          el.removeAttribute("title");
        }
      }
    });
    var note = dlg.querySelector('[data-cm-edit-note="1"]');
    if (note) note.hidden = !disabled;
    var editBtn = dlg.querySelector('[data-cm-act="edit-card"]');
    if (editBtn) editBtn.hidden = disabled;
    var pvTab = dlg.querySelector('[data-cm-tab="preview"]');
    if (pvTab) pvTab.hidden = !disabled;
  }

  function renderChipRowHtml(label, field, st) {
    var orig = st[field] || [];
    var cur = (draft && draft[field]) || [];
    var suspectMap = st.suspectSources || {};
    var spoolTitles = st.spoolTitles || {};
    var pills = [];

    orig.forEach(function (v) {
      var kept = cur.indexOf(v) !== -1;
      var isSusp = field === "sources" && !!suspectMap[v];
      var tip = spoolTitles[v] ? (' title="' + esc(spoolTitles[v]) + '"') : "";
      if (kept) {
        pills.push('<span class="cm-chip-pill' + (isSusp ? " is-suspect" : "") + '"' + tip + '>'
          + (isSusp ? '<span class="st-dot warn" title="Suspect excerpt"></span>' : "")
          + '<span class="cm-chip-txt">' + esc(v) + "</span>"
          + '<button type="button" class="cm-chip-rm" data-cm-rm-chip="1" data-chip-field="' + field + '" data-chip-val="' + esc(v) + '" aria-label="Remove ' + esc(v) + '">&times;</button></span>');
      } else {
        pills.push('<span class="cm-chip-pill is-removed" title="Staged for removal on save">'
          + '<span class="cm-chip-txt">' + esc(v) + "</span>"
          + '<button type="button" class="cm-chip-undo" data-cm-undo-chip="1" data-chip-field="' + field + '" data-chip-val="' + esc(v) + '" aria-label="Undo removal of ' + esc(v) + '">&#8634; Undo</button></span>');
      }
    });

    cur.forEach(function (v) {
      if (orig.indexOf(v) === -1) {
        pills.push('<span class="cm-chip-pill is-added" title="Added in this draft">'
          + '<span class="cm-chip-txt">+ ' + esc(v) + "</span>"
          + '<button type="button" class="cm-chip-rm" data-cm-rm-chip="1" data-chip-field="' + field + '" data-chip-val="' + esc(v) + '" aria-label="Remove ' + esc(v) + '">&times;</button></span>');
      }
    });

    var isOpen = pickerField === field;
    var empty = pills.length ? "" : '<span class="xs muted" style="line-height:22px">None</span>';
    return '<div class="cm-chip-ed-row">'
      + '<span class="cm-chip-ed-lbl">' + esc(label) + "</span>"
      + '<button type="button" class="cm-chip-add-btn' + (isOpen ? " is-open" : "") + '" data-cm-open-picker="' + field + '" aria-label="Add ' + esc(label.toLowerCase()) + '" title="Add ' + esc(label.toLowerCase()) + '">+</button>'
      + '<div class="cm-chip-ed-vals">' + pills.join("") + empty + "</div>"
      + "</div>";
  }

  function renderFullEditorLeftHtml(st) {
    var isRaw = editMode === "raw";
    var isDead = st.kind === "dead_end";
    var isLocked = st.locked && !statementUnlockedInDraft;
    var mdEd = window.Autocrank.mdEditor;
    var toolsHtml = mdEd
      ? mdEd.renderToolbarHtml({ tools: ["link", "spool", "macro", "slash", "math", "question"] })
      : "";
    var topbar = '<div class="cm-ed-topbar">'
      + '<div class="cm-seg">'
      + '<button type="button" data-cm-act="sw-sections" class="' + (!isRaw ? "is-active" : "") + '">Sections</button>'
      + '<button type="button" data-cm-act="sw-raw" class="' + (isRaw ? "is-active" : "") + '">Raw .md</button>'
      + "</div>"
      + toolsHtml
      + "</div>";
    var errBarHtml = '<div id="cm-err-bar" class="md-ed-err-bar" role="status" hidden></div>';

    if (isRaw) {
      var lockNote = isLocked
        ? '<span class="xs t-warn">Statement is locked (unlock to edit statement)</span>'
        : '<span class="xs muted">Full TOML frontmatter and body</span>';
      return topbar
        + '<div class="cm-ed-scroll" data-cm-edit-form="1"><div class="cm-ed-row is-raw-grow">'
        + '<div class="cm-ed-lbl"><span>cards/' + esc(st.card) + ".md</span>" + lockNote + "</div>"
        + '<textarea class="cm-ed-ta" data-cm-draft="raw">' + esc(draft.raw) + "</textarea>"
        + "</div></div>" + errBarHtml;
    }

    var stmtHint = st.staleDependents > 0
      ? ("Editing affects " + st.staleDependents + (st.staleDependents === 1 ? " dependent card" : " dependent cards"))
      : (st.checksCount > 0 ? "Editing resets bound checks" : "Hashed section");
    var stmtRow = isLocked
      ? '<div class="cm-ed-lbl"><span>' + esc(st.primaryLabel) + "</span>"
        + '<button type="button" class="btn xs" data-cm-act="open-unlock-prompt">Unlock statement</button></div>'
        + '<div class="cm-locked-stmt-box">' + esc(draft.statement) + "</div>"
        + '<div class="cm-unlock-slot" data-cm-unlock-slot="1" hidden></div>'
      : '<div class="cm-ed-lbl"><span>' + esc(st.primaryLabel) + '</span><span class="xs muted">' + esc(stmtHint) + "</span></div>"
        + '<textarea class="cm-ed-ta cm-autogrow" data-cm-draft="statement">' + esc(draft.statement) + "</textarea>";

    var proofRow;
    if (st.proofFile) {
      proofRow = '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>' + esc(st.secondaryLabel) + '</span><span class="xs muted">External file</span></div>'
        + '<div class="cm-ext-proof"><div class="cm-ext-proof-top">'
        + '<span>Bound to <code class="mono">' + esc(st.proofFile) + '</code>. Edit that file directly or switch to Raw .md for frontmatter.</span>'
        + '<button type="button" class="btn xs ghost" data-cm-copy-text="' + esc(st.proofFile) + '">Copy path</button>'
        + "</div></div></div>";
    } else {
      var hasVerifyState = !!(st.hasCurrentReferee || st.checksCount > 0);
      var pHint = isDead
        ? "Editing updates obstruction record"
        : (st.kind === "claim" && st.hasCurrentReferee
          ? "Editing resets referee" + (st.checksCount ? " & checks" : "")
          : (st.checksCount ? "Editing resets bound checks" : "Hashed section"));
      var pTone = (hasVerifyState && !isDead) ? "t-warn" : "muted";
      proofRow = '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>' + esc(st.secondaryLabel) + '</span><span class="xs ' + pTone + '">' + esc(pHint) + "</span></div>"
        + '<textarea class="cm-ed-ta cm-autogrow is-proof" data-cm-draft="proof">' + esc(draft.proof) + "</textarea></div>";
    }

    var revisitRow = isDead
      ? '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>Revisit when</span><span class="xs muted">Unhashed condition to reopen</span></div>'
        + '<input type="text" class="cm-ed-input" data-cm-draft="revisitWhen" value="' + esc(draft.revisitWhen) + '" /></div>'
      : "";

    var linkHint = isDead
      ? "Staged until save \u00b7 targets unhashed"
      : (st.kind === "claim" && st.hasCurrentReferee
        ? ("Staged until save \u00b7 resets " + (st.checksCount ? "checks & referee" : "referee"))
        : (st.checksCount ? "Staged until save \u00b7 resets bound checks" : "Staged until save"));

    var chipRows = renderChipRowHtml(isDead ? "Branched from" : "Prerequisites", "deps", st)
      + renderChipRowHtml("Sources", "sources", st)
      + renderChipRowHtml("Conventions", "conventions", st)
      + (isDead ? renderChipRowHtml("Targets", "targets", st) : "");

    return topbar
      + '<div class="cm-ed-scroll" data-cm-edit-form="1">'
      + '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>Title</span><span class="xs muted">Unhashed</span></div>'
      + '<textarea rows="1" class="cm-ed-title-ta" data-cm-draft="title">' + esc(draft.title) + "</textarea></div>"
      + '<div class="cm-ed-row">' + stmtRow + "</div>"
      + proofRow
      + revisitRow
      + '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>Links &amp; conventions</span><span class="xs muted">' + esc(linkHint) + "</span></div>"
      + '<div class="cm-chip-ed-grid" data-cm-chip-grid="1">' + chipRows + "</div></div>"
      + '<div class="cm-ed-row"><div class="cm-ed-lbl"><span>Notes</span><span class="xs t-ok">Safe to edit anytime &middot; revision hash unchanged</span></div>'
      + '<textarea class="cm-ed-ta cm-autogrow" data-cm-draft="notes">' + esc(draft.notes) + "</textarea></div>"
      + "</div>" + errBarHtml;
  }

  function renderConflictBarHtml() {
    if (!conflictDiskRaw || (editMode !== "sections" && editMode !== "raw" && editMode !== "note")) return "";
    return '<div class="cm-conflict-bar">'
      + '<span class="t-err"><strong>File changed on disk</strong> while you were editing. Resolve before saving.</span>'
      + '<div class="cm-foot-acts">'
      + '<button type="button" class="btn xs" data-cm-act="view-disk-diff">View disk diff</button>'
      + '<button type="button" class="btn xs" data-cm-act="copy-draft">Copy full .md draft</button>'
      + '<button type="button" class="btn xs danger" data-cm-act="reload-disk">Discard draft &amp; reload</button>'
      + "</div></div>";
  }

  function renderStickyFooterHtml(st) {
    if (editMode !== "sections" && editMode !== "raw") return "";
    var info = analyzeChanges(st);
    if (saveConfirmPending && (!info.needsConfirm || conflictDiskRaw)) saveConfirmPending = null;

    var failChk = st.firstFailingCheck;

    if (saveConfirmPending && info.needsConfirm && !conflictDiskRaw) {
      var confirmLbl = (saveConfirmPending === "save-and-run" && failChk)
        ? ("Confirm, save &amp; re-run " + esc(failChk))
        : "Confirm &amp; save";
      var confirmAct = (saveConfirmPending === "save-and-run" && failChk) ? "confirm-save-run" : "confirm-save";
      var maxPills = 5;
      var shown = info.hashedReasons.slice(0, maxPills);
      var rem = info.hashedReasons.length - shown.length;
      var pillsHtml = shown.map(function (r) {
        return '<span class="cm-chg-pill ' + r.kind + '">' + esc(r.text) + "</span>";
      }).join("") + (rem > 0 ? '<span class="cm-chg-pill">+' + rem + " more</span>" : "");
      return '<div class="cm-confirm-foot">'
        + '<div class="cm-confirm-head">'
        + '<span class="t-warn"><strong>Confirm save &middot; revision hash will change</strong></span>'
        + '<span class="xs muted">' + esc(info.consequence) + "</span>"
        + "</div>"
        + '<div class="cm-confirm-bot">'
        + '<div class="cm-confirm-items">' + pillsHtml + "</div>"
        + '<div class="cm-foot-acts">'
        + '<button type="button" class="btn ghost" data-cm-act="cancel-save-confirm">Back to edit</button>'
        + '<button type="button" class="btn warn" data-cm-act="' + confirmAct + '"' + (saving ? " disabled" : "") + ">" + (saving ? "Saving..." : confirmLbl) + "</button>"
        + "</div></div></div>";
    }

    var impact = conflictDiskRaw
      ? '<span class="muted">Save disabled until conflict is resolved</span>'
      : !info.dirty
        ? '<span class="muted">No unsaved changes</span>'
        : editMode === "raw"
          ? '<span class="muted">Raw Markdown edit: checks and referee re-evaluate on save</span>'
          : info.needsConfirm
            ? '<span class="t-warn">' + esc(info.hashedReasons.length + " hashed " + (info.hashedReasons.length === 1 ? "change" : "changes") + ": " + info.consequence) + "</span>"
            : '<span class="t-ok">Unhashed edit only: revision hash unchanged</span>';

    var saveDisabled = (!info.dirty || !!conflictDiskRaw || saving) ? " disabled" : "";
    return '<div class="cm-sticky-foot">'
      + '<span class="small">' + impact + "</span>"
      + '<div class="cm-foot-acts">'
      + '<button type="button" class="btn ghost" data-cm-act="cancel-edit">Cancel</button>'
      + (failChk && info.needsConfirm && !conflictDiskRaw ? '<button type="button" class="btn" data-cm-act="save-and-run"' + (saving ? " disabled" : "") + ">Save &amp; re-run " + esc(failChk) + "</button>" : "")
      + '<button type="button" class="btn primary" data-cm-act="save-edit"' + saveDisabled + ">" + (saving ? "Saving..." : "Save changes") + "</button>"
      + "</div></div>";
  }

  function updateFootSlots(dlg) {
    var st = cm().getState && cm().getState();
    var cSlot = dlg && dlg.querySelector("#cm-conflict-slot");
    var fSlot = dlg && dlg.querySelector("#cm-edit-foot-slot");
    if (cSlot) cSlot.innerHTML = renderConflictBarHtml();
    if (fSlot && st) fSlot.innerHTML = renderStickyFooterHtml(st);
    if (editMode === "note" && dlg) {
      var noteBtn = dlg.querySelector('.cm-quick-note-ed [data-cm-act="save-edit"]');
      if (noteBtn && st) {
        noteBtn.disabled = !!conflictDiskRaw || saving || !analyzeChanges(st).dirty;
      }
    }
    syncGlobalDirty(st);
  }

  function refreshChipGridInPlace(dlg) {
    var st = cm().getState && cm().getState();
    var grid = dlg && dlg.querySelector('[data-cm-chip-grid="1"]');
    if (!grid || !st) return;
    var isDead = st.kind === "dead_end";
    grid.innerHTML = renderChipRowHtml(isDead ? "Branched from" : "Prerequisites", "deps", st)
      + renderChipRowHtml("Sources", "sources", st)
      + renderChipRowHtml("Conventions", "conventions", st)
      + (isDead ? renderChipRowHtml("Targets", "targets", st) : "");
    updateFootSlots(dlg);
  }

  function scheduleLivePreview(dlg) {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(function () { runLivePreview(dlg); }, 180);
  }

  function runLivePreview(dlg) {
    var st = cm().getState && cm().getState();
    var pv = dlg && dlg.querySelector("#cm-live-preview");
    if (!st || !draft || !pv) return;
    var seq = ++previewSeq;
    var url = "/t/" + encodeURIComponent(st.thread) + "/api/preview";
    var body;
    if (editMode === "raw") {
      body = { raw_text: draft.raw };
    } else {
      var md = "### " + (st.primaryLabel || "Statement") + "\n\n" + (draft.statement || "");
      if (!st.proofFile && (draft.proof || "").trim()) {
        md += "\n\n### " + (st.secondaryLabel || "Proof") + "\n\n" + draft.proof;
      }
      if ((draft.notes || "").trim()) {
        md += "\n\n### Notes\n\n" + draft.notes;
      }
      body = { raw_text: md, deps: JSON.stringify(draft.deps || []) };
    }
    cm().domApi().postForm(url, body)
      .then(function (res) {
        if (seq !== previewSeq || !draft || !pv.isConnected) return;
        if (res.ok && res.text) {
          pv.innerHTML = res.text;
          if (cm().renderMathIn) cm().renderMathIn(pv);
          refreshCmMathErrorBar(dlg, pv);
        }
      })
      .catch(function () {});
  }

  function renderDiskConflictDiff(dlg) {
    var st = cm().getState && cm().getState();
    var body = dlg && dlg.querySelector("#cm-diff-body");
    if (!st || !draft || !body || !conflictDiskRaw) return;
    var mine = editMode === "raw" ? draft.raw : synthesizeRawMd(st, draft);
    var ops = cm().domApi().diffLines(conflictDiskRaw, mine);
    if (cm().invalidateDiff) cm().invalidateDiff();
    var out = ['<div class="diff-meta"><strong>Draft vs. disk conflict</strong> &middot; <code>cards/' + esc(st.card) + '.md</code></div><div class="diff-view cm-diff-view">'];
    for (var i = 0; i < ops.length; i++) {
      var op = ops[i];
      if (op.kind === "eq") {
        out.push('<div class="diff-line"> ' + esc(op.text) + "</div>");
      } else if (op.kind === "del") {
        out.push('<div class="diff-line diff-del">- (disk) ' + esc(op.text) + "</div>");
      } else {
        out.push('<div class="diff-line diff-add">+ (draft) ' + esc(op.text) + "</div>");
      }
    }
    out.push("</div>");
    body.innerHTML = out.join("");
  }

  function closePicker(silent) {
    pickerField = null;
    var dlg = cm().getDialog && cm().getDialog();
    var el = dlg && dlg.querySelector("#cm-chip-picker");
    if (el) el.hidden = true;
    if (!silent && dlg) {
      dlg.querySelectorAll(".cm-chip-add-btn.is-open").forEach(function (b) { b.classList.remove("is-open"); });
    }
  }

  function renderPickerList(dlg) {
    var st = cm().getState && cm().getState();
    if (!pickerField || !draft || !st) return;
    var inp = dlg.querySelector("#cm-chip-picker-inp");
    var listEl = dlg.querySelector("#cm-chip-picker-list");
    if (!inp || !listEl) return;
    var q = (inp.value || "").trim().toLowerCase();
    var cur = draft[pickerField] || [];
    var orig = st[pickerField] || [];
    var pool = ((st.catalog && st.catalog[pickerField]) || []).slice();
    orig.forEach(function (v) { if (pool.indexOf(v) === -1) pool.unshift(v); });
    var avail = pool.filter(function (v) {
      return cur.indexOf(v) === -1 && (!q || v.toLowerCase().indexOf(q) !== -1);
    });
    var html = avail.slice(0, 40).map(function (v) {
      var isRestore = orig.indexOf(v) !== -1;
      return '<button type="button" class="cm-chip-picker-opt" data-cm-pick-val="' + esc(v) + '">'
        + '<span class="truncate">' + esc(v) + "</span>"
        + (isRestore ? '<span class="xs t-warn">restore</span>' : '<span class="xs muted">+ add</span>')
        + "</button>";
    }).join("");
    var rawTyped = (inp.value || "").trim();
    if (rawTyped && avail.indexOf(rawTyped) === -1 && cur.indexOf(rawTyped) === -1) {
      html += '<button type="button" class="cm-chip-picker-opt" data-cm-pick-val="' + esc(rawTyped) + '">'
        + '<span>Add "' + esc(rawTyped) + '"</span><span class="xs muted">Enter</span></button>';
    }
    listEl.innerHTML = html || '<div class="cm-chip-picker-empty">All known items already linked. Type a custom slug and press Enter.</div>';
  }

  function openPicker(dlg, field) {
    if (pickerField === field) { closePicker(false); return; }
    pickerField = field;
    dlg.querySelectorAll(".cm-chip-add-btn").forEach(function (b) {
      b.classList.toggle("is-open", b.getAttribute("data-cm-open-picker") === field);
    });
    var el = dlg.querySelector("#cm-chip-picker");
    var inp = dlg.querySelector("#cm-chip-picker-inp");
    var btn = dlg.querySelector('.cm-chip-add-btn[data-cm-open-picker="' + field + '"]');
    if (!el || !inp || !btn) return;
    var lbl = field === "deps" ? "premise" : field === "targets" ? "target card" : field === "sources" ? "source excerpt" : "convention";
    inp.value = "";
    inp.placeholder = "Filter or type " + lbl + "...";
    el.hidden = false;
    renderPickerList(dlg);
    var r = btn.getBoundingClientRect();
    var ph = el.offsetHeight || 190;
    var top = (window.innerHeight - r.bottom) < (ph + 16) ? Math.max(12, r.top - ph - 4) : (r.bottom + 4);
    var left = Math.min(window.innerWidth - 304, Math.max(12, r.left));
    el.style.top = top + "px";
    el.style.left = left + "px";
    inp.focus();
  }

  function addPickedValue(dlg, val) {
    if (!pickerField || !draft || !val) return;
    if (!draft[pickerField]) draft[pickerField] = [];
    if (draft[pickerField].indexOf(val) === -1) draft[pickerField].push(val);
    closePicker(false);
    refreshChipGridInPlace(dlg);
    scheduleLivePreview(dlg);
  }

  function refreshCmMathErrorBar(dlg, pv) {
    var bar = dlg && dlg.querySelector("#cm-err-bar");
    var mdEd = window.Autocrank.mdEditor;
    if (!bar || !pv || !mdEd) return;
    var info = mdEd.inspectMathErrors(pv);
    if (!info.count) {
      bar.hidden = true;
      bar.innerHTML = "";
      return;
    }
    bar.innerHTML = '<span class="truncate">' + esc((info.count > 1 ? "(" + info.count + ") " : "") + info.firstText) + "</span>"
      + '<button type="button" class="lab-mini-btn" data-cm-jump-math="1">Jump</button>';
    var btn = bar.querySelector("[data-cm-jump-math]");
    if (btn) {
      btn.addEventListener("click", function () {
        var tas = dlg.querySelectorAll("textarea.cm-ed-ta");
        for (var i = 0; i < tas.length; i++) {
          if (mdEd.jumpToText(tas[i], info.needle, null)) return;
        }
        var activeTa = editorScope && editorScope.getActiveTextarea ? editorScope.getActiveTextarea() : tas[0];
        if (activeTa) activeTa.focus();
      });
    }
    bar.hidden = false;
  }

  function destroyEditorScope() {
    if (editorScope && typeof editorScope.destroy === "function") {
      try { editorScope.destroy(); } catch (_) {}
    }
    editorScope = null;
  }

  function mountEditorScope(dlg) {
    destroyEditorScope();
    var mdEd = window.Autocrank.mdEditor;
    if (!dlg || !mdEd) return;
    var host = editMode === "note"
      ? dlg.querySelector(".cm-quick-note-ed")
      : dlg.querySelector("[data-cm-doc-col]");
    if (!host) return;
    editorScope = mdEd.mount(host, {
      selector: "textarea.cm-ed-ta",
      defaultSelector: 'textarea[data-cm-draft="raw"], textarea[data-cm-draft="statement"], textarea[data-cm-draft="proof"], #cm-note-ta',
      autoHeightFor: function (ta) { return ta.getAttribute("data-cm-draft") !== "raw"; },
      ac: {
        wikiHeader: "CARDS & EXCERPTS ([[)",
        onAccept: function (_ta, it) {
          var isNotesTa = _ta && (_ta.getAttribute("data-cm-draft") === "notes" || _ta.id === "cm-note-ta");
          if (editMode !== "raw" && !isNotesTa && it && it.kind === "at-item" && it.source === "spool" && it.ref && draft) {
            var isDepKind = it.itemKind === "claim" || it.itemKind === "definition" || it.itemKind === "example";
            var field = (it.spoolKind === "cards" && isDepKind) ? "deps" : "sources";
            if (!draft[field]) draft[field] = [];
            if (draft[field].indexOf(it.ref) === -1) {
              draft[field].push(it.ref);
              refreshChipGridInPlace(dlg);
            }
          }
          return false;
        },
        getWikiItems: function (q) {
          var st = cm().getState && cm().getState();
          var cat = (st && st.catalog) || {};
          var items = [];
          (cat.deps || []).forEach(function (slug) {
            if (!q || slug.toLowerCase().indexOf(q) !== -1) {
              items.push({ lead: slug, sub: "Card", key: "CARD", insert: slug + "]]", dedupClose: "]]" });
            }
          });
          (cat.sources || []).forEach(function (ref) {
            if (!q || ref.toLowerCase().indexOf(q) !== -1) {
              items.push({ lead: ref, sub: "Source excerpt", key: "SRC", insert: ref + "]]", dedupClose: "]]" });
            }
          });
          return items;
        }
      }
    });
  }

  function startEdit(dlg, mode) {
    var st = cm().getState && cm().getState();
    if (!st || st.readOnly) return;
    var prevNoteDraft = (editMode === "note" && draft) ? draft.notes : null;
    if (!savedReadHtml) {
      var docCol = dlg.querySelector("[data-cm-doc-col]");
      if (docCol) {
        savedReadHtml = docCol.innerHTML;
        docCol.dataset.acSavedMode = document.documentElement.getAttribute("data-notation-mode") || "compact";
      }
    }

    editMode = mode;
    saveConfirmPending = null;
    conflictDiskRaw = null;
    conflictDiffMode = false;
    statementUnlockedInDraft = !st.locked;
    draft = {
      title: st.title || "",
      statement: st.statement || "",
      proof: st.proof || "",
      notes: prevNoteDraft !== null ? prevNoteDraft : (st.notes || ""),
      revisitWhen: st.revisitWhen || "",
      deps: (st.deps || []).slice(),
      targets: (st.targets || []).slice(),
      sources: (st.sources || []).slice(),
      conventions: (st.conventions || []).slice(),
      raw: st.rawText || "",
      initialRaw: st.rawText || ""
    };

    if (mode === "note") {
      var notesSlot = dlg.querySelector('[data-cm-notes-view="1"]');
      if (notesSlot) {
        var mdEd = window.Autocrank.mdEditor;
        var noteTools = mdEd ? mdEd.renderToolbarHtml({ tools: ["link", "spool", "macro", "math", "question"] }) : "";
        notesSlot.innerHTML =
          '<div class="cm-quick-note-ed">'
          + '<div class="cm-ed-lbl"><span class="xs t-ok">Safe to edit anytime &middot; revision hash unchanged</span>' + noteTools + "</div>"
          + '<textarea class="cm-ed-ta cm-autogrow" id="cm-note-ta">' + esc(draft.notes) + "</textarea>"
          + '<div class="cm-quick-note-foot"><span class="xs muted">Cmd/Ctrl+Enter saves &middot; Esc cancels</span>'
          + '<div class="cm-foot-acts"><button type="button" class="btn xs ghost" data-cm-act="cancel-edit">Cancel</button>'
          + '<button type="button" class="btn xs primary" data-cm-act="save-edit" disabled>Save note</button></div></div></div>';
        mountEditorScope(dlg);
        setAuditControlsDisabled(dlg, true);
        autoGrowAll();
        var ta = dlg.querySelector("#cm-note-ta");
        if (ta) ta.focus();
      }
      return;
    }

    var docCol2 = dlg.querySelector("[data-cm-doc-col]");
    if (docCol2) {
      destroyEditorScope();
      docCol2.classList.add("is-editing");
      docCol2.innerHTML = renderFullEditorLeftHtml(st);
      mountEditorScope(dlg);
    }
    setAuditControlsDisabled(dlg, true);
    updateFootSlots(dlg);
    autoGrowAll();
    if (cm().setActiveTab) cm().setActiveTab(dlg, "preview");
    runLivePreview(dlg);
  }

  function cancelEdit(dlg) {
    var st = cm().getState && cm().getState();
    var info = analyzeChanges(st);
    if (info.dirty && !window.confirm("Discard unsaved edits on this card?")) return false;
    clearTimeout(previewTimer);
    previewSeq += 1;
    destroyEditorScope();
    closePicker(true);
    editMode = null;
    draft = null;
    saveConfirmPending = null;
    conflictDiskRaw = null;
    conflictDiffMode = false;
    setAuditControlsDisabled(dlg, false);
    var docCol = dlg.querySelector("[data-cm-doc-col]");
    if (docCol && savedReadHtml !== null) {
      docCol.classList.remove("is-editing");
      docCol.innerHTML = savedReadHtml;
      var curMode = document.documentElement.getAttribute("data-notation-mode") || "compact";
      if (docCol.dataset.acSavedMode !== curMode && typeof window.Autocrank.rerenderMathIn === "function") {
        window.Autocrank.rerenderMathIn(docCol);
      } else if (cm().renderMathIn) {
        cm().renderMathIn(docCol);
      }
    }
    savedReadHtml = null;
    updateFootSlots(dlg);
    if (cm().setActiveTab) cm().setActiveTab(dlg, "audit");
    return true;
  }

  function requestSave(dlg, runFailingAfter) {
    var st = cm().getState && cm().getState();
    if (!st || !draft || conflictDiskRaw || saving) return;
    var info = analyzeChanges(st);
    if (!info.dirty) return;
    if (info.needsConfirm && !saveConfirmPending) {
      saveConfirmPending = runFailingAfter ? "save-and-run" : "save";
      updateFootSlots(dlg);
      return;
    }
    var shouldRun = !!runFailingAfter || saveConfirmPending === "save-and-run";
    executeSave(dlg, shouldRun);
  }

  var saveSeq = 0;

  function executeSave(dlg, runFailingAfter) {
    var st = cm().getState && cm().getState();
    if (!st || !draft || saving) return;
    saving = true;
    var seq = ++saveSeq;
    var saveThread = st.thread;
    var saveCard = st.card;
    updateFootSlots(dlg);

    var payload = { expected_sha256: st.rawSha256 };
    if (editMode === "note") {
      payload.mode = "note_only";
      payload.notes = draft.notes;
    } else if (editMode === "raw") {
      payload.mode = "raw";
      payload.raw_text = draft.raw;
    } else {
      payload.mode = "sections";
      payload.title = draft.title;
      payload.statement = draft.statement;
      if (!st.proofFile) payload.proof = draft.proof;
      payload.notes = draft.notes;
      if (st.kind === "dead_end") {
        payload.revisit_when = draft.revisitWhen;
        payload.targets = draft.targets;
      }
      payload.deps = draft.deps;
      payload.sources = draft.sources;
      payload.conventions = draft.conventions;
    }

    var url = "/t/" + encodeURIComponent(saveThread) + "/c/" + encodeURIComponent(saveCard) + "/edit";
    var failingCheckId = runFailingAfter ? st.firstFailingCheck : null;
    var isStillTargetCard = function () {
      var cur = cm().getState && cm().getState();
      return seq === saveSeq && !!cur && cur.thread === saveThread && cur.card === saveCard;
    };
    cm().domApi().postJson(url, payload).then(function (res) {
      if (!isStillTargetCard()) {
        if (res.ok && res.body && res.body.ok) {
          cm().markMutated(saveThread, saveCard);
        }
        return;
      }
      saving = false;
      if (res.ok && res.body && res.body.ok) {
        var msg = res.body.hash_changed ? "Saved changes (revision hash updated)" : "Saved (revision hash unchanged)";
        clearTimeout(previewTimer);
        previewSeq += 1;
        destroyEditorScope();
        editMode = null;
        draft = null;
        savedReadHtml = null;
        saveConfirmPending = null;
        conflictDiskRaw = null;
        conflictDiffMode = false;
        closePicker(true);
        syncGlobalDirty(null);
        cm().markMutated(saveThread, saveCard);
        cm().showToast(msg);
        cm().refreshCurrentCard({ preserveTab: false }).then(function (ok) {
          if (ok && failingCheckId && cm().handleRunCheck) {
            cm().handleRunCheck(dlg, failingCheckId, null);
          }
        });
      } else if (res.status === 409 && res.body && res.body.conflict && typeof res.body.disk_raw === "string") {
        conflictDiskRaw = res.body.disk_raw;
        saveConfirmPending = null;
        updateFootSlots(dlg);
        cm().showToast("File changed on disk; review conflict before saving", true);
      } else {
        saveConfirmPending = null;
        updateFootSlots(dlg);
        cm().showToast((res.body && res.body.error) || ("Save failed (HTTP " + res.status + ")"), true);
      }
    }).catch(function () {
      if (!isStillTargetCard()) return;
      saving = false;
      saveConfirmPending = null;
      updateFootSlots(dlg);
      cm().showToast("Network error saving card (server unreachable)", true);
    });
  }

  function bindGlobalListeners() {
    var dlg = cm().getDialog && cm().getDialog();
    if (!dlg || dlg.dataset.cmEditorBound === "1") return;
    dlg.dataset.cmEditorBound = "1";

    dlg.addEventListener("input", function (ev) {
      var el = ev.target;
      if (!el) return;
      if (el.id === "cm-chip-picker-inp") { renderPickerList(dlg); return; }
      if (el.classList.contains("cm-autogrow") || el.classList.contains("cm-ed-title-ta")) {
        el.style.height = "auto";
        el.style.height = (el.scrollHeight + 4) + "px";
        if (editorScope) editorScope.refreshMetrics();
      }
      if (el.id === "cm-note-ta" && draft) {
        draft.notes = el.value;
        var st = cm().getState && cm().getState();
        var sb = dlg.querySelector('.cm-quick-note-ed [data-cm-act="save-edit"]');
        if (sb && st) sb.disabled = !!conflictDiskRaw || saving || !analyzeChanges(st).dirty;
        syncGlobalDirty(st);
        return;
      }
      var f = el.getAttribute("data-cm-draft");
      if (f && draft) {
        draft[f] = el.value;
        updateFootSlots(dlg);
        scheduleLivePreview(dlg);
      }
    });

    dlg.addEventListener("scroll", function (ev) {
      if (pickerField && ev.target && ev.target.classList && ev.target.classList.contains("cm-ed-scroll")) {
        closePicker(false);
      }
    }, true);

    window.addEventListener("resize", function () {
      if (pickerField) closePicker(false);
    });

    dlg.addEventListener("mousedown", function (ev) {
      if (!pickerField) return;
      if (ev.target.closest("#cm-chip-picker") || ev.target.closest("[data-cm-open-picker]")) return;
      closePicker(false);
    });

    dlg.addEventListener("keydown", function (ev) {
      if (ev.target && ev.target.id === "cm-chip-picker-inp") {
        if (ev.key === "Enter") {
          ev.preventDefault();
          var firstOpt = dlg.querySelector("#cm-chip-picker-list .cm-chip-picker-opt");
          var val = firstOpt ? firstOpt.getAttribute("data-cm-pick-val") : ev.target.value.trim();
          if (val) addPickedValue(dlg, val);
          return;
        }
        if (ev.key === "Escape") {
          ev.preventDefault();
          ev.stopPropagation();
          closePicker(false);
          return;
        }
      }
      if ((ev.metaKey || ev.ctrlKey) && (ev.key === "Enter" || ev.key.toLowerCase() === "s") && editMode && !conflictDiskRaw) {
        var st = cm().getState && cm().getState();
        if (st && analyzeChanges(st).dirty) {
          ev.preventDefault();
          ev.stopPropagation();
          requestSave(dlg, false);
        }
      }
    });
  }

  function handleClick(dlg, el, ev) {
    bindGlobalListeners();
    var st = cm().getState && cm().getState();
    if (el.hasAttribute("data-cm-pick-val")) {
      ev.preventDefault();
      addPickedValue(dlg, el.getAttribute("data-cm-pick-val"));
      return true;
    }
    if (el.hasAttribute("data-cm-open-picker") && draft) {
      ev.preventDefault();
      ev.stopPropagation();
      openPicker(dlg, el.getAttribute("data-cm-open-picker"));
      return true;
    }
    if (el.hasAttribute("data-cm-rm-chip") && draft) {
      ev.preventDefault();
      var rf = el.getAttribute("data-chip-field");
      var rv = el.getAttribute("data-chip-val");
      draft[rf] = (draft[rf] || []).filter(function (x) { return x !== rv; });
      refreshChipGridInPlace(dlg);
      scheduleLivePreview(dlg);
      return true;
    }
    if (el.hasAttribute("data-cm-undo-chip") && draft) {
      ev.preventDefault();
      var uf = el.getAttribute("data-chip-field");
      var uv = el.getAttribute("data-chip-val");
      if (!draft[uf]) draft[uf] = [];
      if (draft[uf].indexOf(uv) === -1) draft[uf].push(uv);
      refreshChipGridInPlace(dlg);
      scheduleLivePreview(dlg);
      return true;
    }

    var act = el.getAttribute("data-cm-act");
    if (!act) return false;
    if (act === "edit-card") { ev.preventDefault(); startEdit(dlg, "sections"); return true; }
    if (act === "edit-note") { ev.preventDefault(); startEdit(dlg, "note"); return true; }
    if (act === "sw-raw" && draft && st) {
      ev.preventDefault();
      if (editMode === "sections") {
        var info = analyzeChanges(st);
        if (info.dirty) draft.raw = synthesizeRawMd(st, draft);
        editMode = "raw";
        saveConfirmPending = null;
        var docCol = dlg.querySelector("[data-cm-doc-col]");
        if (docCol) {
          destroyEditorScope();
          docCol.innerHTML = renderFullEditorLeftHtml(st);
          mountEditorScope(dlg);
        }
        updateFootSlots(dlg);
        scheduleLivePreview(dlg);
      }
      return true;
    }
    if (act === "sw-sections" && draft && st) {
      ev.preventDefault();
      if (editMode === "raw") {
        if (draft.raw !== draft.initialRaw && !window.confirm("Switch to Sections view? Unsaved Raw .md changes will be discarded.")) return true;
        draft.raw = draft.initialRaw;
        editMode = "sections";
        saveConfirmPending = null;
        var docCol2 = dlg.querySelector("[data-cm-doc-col]");
        if (docCol2) {
          destroyEditorScope();
          docCol2.innerHTML = renderFullEditorLeftHtml(st);
          mountEditorScope(dlg);
        }
        updateFootSlots(dlg);
        autoGrowAll();
        scheduleLivePreview(dlg);
      }
      return true;
    }
    if (act === "cancel-edit") { ev.preventDefault(); cancelEdit(dlg); return true; }
    if (act === "save-edit") { ev.preventDefault(); requestSave(dlg, false); return true; }
    if (act === "save-and-run") { ev.preventDefault(); requestSave(dlg, true); return true; }
    if (act === "confirm-save") { ev.preventDefault(); executeSave(dlg, false); return true; }
    if (act === "confirm-save-run") { ev.preventDefault(); executeSave(dlg, true); return true; }
    if (act === "cancel-save-confirm") { ev.preventDefault(); saveConfirmPending = null; updateFootSlots(dlg); return true; }
    if (act === "view-disk-diff") {
      ev.preventDefault();
      conflictDiffMode = true;
      renderDiskConflictDiff(dlg);
      if (cm().setActiveTab) cm().setActiveTab(dlg, "diff");
      return true;
    }
    if (act === "copy-draft" && draft && st) {
      ev.preventDefault();
      var fullMd = editMode === "raw" ? draft.raw : synthesizeRawMd(st, draft);
      var dom = window.Autocrank.dom;
      if (dom && dom.copyText) {
        dom.copyText(fullMd).then(function () { cm().showToast("Copied full .md draft"); }).catch(function () {});
      }
      return true;
    }
    if (act === "reload-disk") {
      ev.preventDefault();
      if (!window.confirm("Discard your unsaved draft and reload the disk revision?")) return true;
      var reopenMode = editMode === "note" ? "note" : "sections";
      clearTimeout(previewTimer);
      previewSeq += 1;
      destroyEditorScope();
      editMode = null;
      draft = null;
      savedReadHtml = null;
      conflictDiskRaw = null;
      conflictDiffMode = false;
      syncGlobalDirty(null);
      cm().refreshCurrentCard({ openEdit: reopenMode });
      return true;
    }
    return false;
  }

  window.Autocrank._cmEditor = {
    startEdit: function (dlg, mode) { bindGlobalListeners(); startEdit(dlg, mode); },
    handleClick: handleClick,
    closePicker: closePicker,
    autoGrowAll: autoGrowAll,
    isFullEdit: function () { return editMode === "sections" || editMode === "raw"; },
    isDirty: function () {
      var st = cm().getState && cm().getState();
      return !!(editMode && draft && st && analyzeChanges(st).dirty);
    },
    isShowingConflictDiff: function () { return !!(conflictDiskRaw && conflictDiffMode); },
    onStatementLockChanged: function (isLockedNow) {
      var dlg = cm().getDialog && cm().getDialog();
      var st = cm().getState && cm().getState();
      if (!dlg || !st) return;
      st.locked = !!isLockedNow;
      statementUnlockedInDraft = !isLockedNow;
      var docCol = dlg.querySelector("[data-cm-doc-col]");
      if (docCol) {
        destroyEditorScope();
        docCol.innerHTML = renderFullEditorLeftHtml(st);
        mountEditorScope(dlg);
      }
      autoGrowAll();
    },
    confirmDiscardIfDirty: function () {
      var st = cm().getState && cm().getState();
      if (!editMode || !draft || !st) return true;
      if (!analyzeChanges(st).dirty) return true;
      return window.confirm("Discard unsaved edits on this card?");
    },
    handleEscapeBeforeUnlock: function (dlg) {
      if (pickerField) { closePicker(false); return true; }
      if (saveConfirmPending) { saveConfirmPending = null; updateFootSlots(dlg); return true; }
      return false;
    },
    handleEscapeAfterUnlock: function (dlg) {
      if (editMode) { cancelEdit(dlg); return true; }
      return false;
    },
    handleEscapeStep: function (dlg) {
      if (pickerField) { closePicker(false); return true; }
      if (saveConfirmPending) { saveConfirmPending = null; updateFootSlots(dlg); return true; }
      var unlockSlot = dlg && dlg.querySelector('[data-cm-unlock-slot="1"]');
      if (unlockSlot && !unlockSlot.hidden) { unlockSlot.innerHTML = ""; unlockSlot.hidden = true; return true; }
      if (editMode) { cancelEdit(dlg); return true; }
      return false;
    },
    reset: function () {
      clearTimeout(previewTimer);
      previewSeq += 1;
      saveSeq += 1;
      destroyEditorScope();
      closePicker(true);
      editMode = null;
      draft = null;
      savedReadHtml = null;
      statementUnlockedInDraft = false;
      saveConfirmPending = null;
      conflictDiskRaw = null;
      conflictDiffMode = false;
      saving = false;
      syncGlobalDirty(null);
    }
  };
})();
