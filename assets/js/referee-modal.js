(function () {
  var escHtml = window.Autocrank.dom.esc;

  function renderSubchecksHtml(subs) {
    if (!subs || !subs.length) return "";
    return '<div class="rr-subchecks">' + subs.map(function (s) {
      return '<span class="rr-subcheck tone-' + escHtml(s.tone) + '">'
        + escHtml(s.label) + " <strong>" + escHtml(s.status) + "</strong></span>";
    }).join("") + "</div>";
  }

  function renderEvalRunsHtml(runs) {
    if (!runs || !runs.length) return "";
    var sb = (runs[0] && runs[0].sandbox) ? runs[0].sandbox : "sandbox";
    var items = runs.map(function (r, idx) {
      var outBlock = r.stdout_tail && r.stdout_tail.trim()
        ? '<pre class="cm-ref-eval-pre"><code>' + escHtml(r.stdout_tail.trim()) + "</code></pre>"
        : "";
      var errBlock = r.stderr_tail && r.stderr_tail.trim()
        ? '<pre class="cm-ref-eval-pre tone-error"><code>' + escHtml(r.stderr_tail.trim()) + "</code></pre>"
        : "";
      return '<div class="cm-ref-eval-item">'
        + '<div class="cm-ref-eval-head">'
        + '<span class="mono">#' + (idx + 1) + " " + escHtml(r.lang) + "</span>"
        + '<span class="rr-status-inline ' + escHtml(r.tone) + '"><span class="rr-dot ' + escHtml(r.tone) + '"></span>' + escHtml(r.status_label) + "</span>"
        + '<span class="small muted">' + escHtml(String(r.duration_ms)) + "ms</span>"
        + "</div>"
        + '<pre class="cm-ref-eval-pre"><code>' + escHtml((r.code || "").trim()) + "</code></pre>"
        + outBlock + errBlock
        + "</div>";
    }).join("");
    return '<details class="cm-ref-evals">'
      + '<summary class="cm-ref-evals-sum mono">COMPUTATION LOG (' + runs.length + " run(s) &middot; " + escHtml(sb) + ")</summary>"
      + '<div class="cm-ref-evals-list">' + items + "</div>"
      + "</details>";
  }

  function formatEvalRunsMarkdown(runs) {
    if (!runs || !runs.length) return "";
    return "\n\n### Computation log (" + runs.length + " run(s))\n" + runs.map(function (r, idx) {
      var out = r.stdout_tail && r.stdout_tail.trim() ? "\nstdout:\n```\n" + r.stdout_tail.trim() + "\n```" : "";
      var err = r.stderr_tail && r.stderr_tail.trim() ? "\nstderr:\n```\n" + r.stderr_tail.trim() + "\n```" : "";
      return "- #" + (idx + 1) + " `" + r.lang + "` (" + r.status_label + ", " + r.duration_ms + "ms)\n```" + r.lang + "\n" + (r.code || "").trim() + "\n```" + out + err;
    }).join("\n");
  }

  function renderMathInside(el) {
    if (!el) return;
    if (typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(el);
    } else if (typeof window.renderMathInElement === "function") {
      try {
        window.renderMathInElement(el, {
          delimiters: [
            { left: "$$", right: "$$", display: true },
            { left: "$", right: "$", display: false }
          ],
          macros: Object.assign({}, window.Autocrank.macros || {}),
          trust: false,
          maxSize: 20,
          maxExpand: 500,
          throwOnError: false
        });
      } catch (_) {}
    }
  }

  function copyWithFeedback(btn, text, doneLabel) {
    if (!text) return;
    if (typeof window.Autocrank.copyText === "function") {
      window.Autocrank.copyText(btn, text, doneLabel || "Copied", 1200);
    }
  }

  function formatReportMarkdown(data, target) {
    if (!data) return "";
    if (target === "history") {
      var hist = Array.isArray(data.history) ? data.history : [];
      return hist.map(function (h) {
        var rev = h.is_current_hash ? "current hash " + h.short_hash : "prior hash " + h.short_hash;
        var baseHead = h.heading || ("Audit #" + h.index + ": " + h.verdict);
        var head = "## " + baseHead + " (" + rev + (h.meta ? " · " + h.meta : "") + ")";
        var subs = (h.subchecks || []).map(function (s) { return s.label + "=" + s.status; }).join(", ");
        var body = h.notes_md || "(no notes recorded)";
        return head + (h.recorded_at ? "\nRecorded: " + h.recorded_at : "")
          + (subs ? "\nSub-checks: " + subs : "") + "\n\n" + body + formatEvalRunsMarkdown(h.eval_runs);
      }).join("\n\n---\n\n");
    }
    var passes = Array.isArray(data.passes) ? data.passes : [];
    var list = target === "all" ? passes : [passes[parseInt(target, 10) || 0]].filter(Boolean);
    return list.map(function (p) {
      var baseHead = p.heading || ("Pass #" + p.index + ": " + p.verdict);
      var head = "## " + baseHead + (p.meta ? " (" + p.meta + ")" : "");
      var subs = (p.subchecks || []).map(function (s) { return s.label + "=" + s.status; }).join(", ");
      return head + (subs ? "\nSub-checks: " + subs : "") + "\n\n" + (p.notes_md || "") + formatEvalRunsMarkdown(p.eval_runs);
    }).join("\n\n---\n\n");
  }

  function renderPassBlock(p) {
    var unanch = p.unanchored_quote ? ' &middot; <span class="rr-status-inline warning">unanchored quote</span>' : "";
    var heading = p.heading ? escHtml(p.heading) : ("Pass #" + p.index + ": " + escHtml(p.verdict));
    return '<section class="wb-ref-pass-block">'
      + '<div class="wb-ref-pass-head">'
      + '<span class="rr-status-inline ' + escHtml(p.tone) + '"><span class="rr-dot ' + escHtml(p.tone) + '"></span>' + heading + "</span>"
      + '<span class="small muted">' + escHtml(p.meta) + (p.recorded_at ? " &middot; " + escHtml(p.recorded_at) : "") + unanch + "</span>"
      + "</div>"
      + renderSubchecksHtml(p.subchecks)
      + '<div class="wb-ref-pass-notes md-rendered">' + (p.notes_html || '<p class="muted">No notes recorded.</p>') + "</div>"
      + renderEvalRunsHtml(p.eval_runs)
      + "</section>";
  }

  function renderHistoryBlock(h) {
    var revCls = h.is_current_hash ? "wb-ref-rev-tag is-cur" : "wb-ref-rev-tag";
    var revLbl = (h.is_current_hash ? "current " : "prior ") + escHtml(h.short_hash);
    var unanch = h.unanchored_quote ? ' &middot; <span class="rr-status-inline warning">unanchored quote</span>' : "";
    var sumHint = h.summary_only
      ? '<div class="small muted wb-ref-summary-hint">Summary only (recorded before full-text audit history retention).</div>'
      : "";
    var heading = h.heading ? escHtml(h.heading) : ("Audit #" + h.index + ": " + escHtml(h.verdict));
    return '<section class="wb-ref-pass-block">'
      + '<div class="wb-ref-pass-head">'
      + '<span class="wb-ref-pass-left">'
      + '<span class="rr-status-inline ' + escHtml(h.tone) + '"><span class="rr-dot ' + escHtml(h.tone) + '"></span>' + heading + "</span>"
      + '<code class="' + revCls + '">' + revLbl + "</code>"
      + "</span>"
      + '<span class="small muted">' + escHtml(h.meta) + (h.recorded_at ? " &middot; " + escHtml(h.recorded_at) : "") + unanch + "</span>"
      + "</div>"
      + renderSubchecksHtml(h.subchecks)
      + sumHint
      + '<div class="wb-ref-pass-notes md-rendered">' + (h.notes_html || '<p class="muted">No notes recorded.</p>') + "</div>"
      + renderEvalRunsHtml(h.eval_runs)
      + "</section>";
  }

  function openRefereeReportModal(dlg, data, initialTarget) {
    if (!dlg || !data) return;
    var titleEl = dlg.querySelector("h2");
    var subEl = dlg.querySelector(".wb-ref-modal-head-main .small");
    var tabsEl = dlg.querySelector("[data-ref-modal-tabs]");
    var bodyEl = dlg.querySelector("[data-ref-modal-body]");
    var copyBtn = dlg.querySelector("[data-ref-modal-copy]");
    var closeBtn = dlg.querySelector("[data-ref-modal-close]");
    var passes = Array.isArray(data.passes) ? data.passes : [];
    var history = Array.isArray(data.history) ? data.history : [];

    if (titleEl) {
      titleEl.textContent = data.modal_title || ("Referee report \u00b7 " + (data.card_title || data.card_ref || ""));
    }
    if (subEl) subEl.textContent = (data.governing_heading || "") + (data.outdated_note ? " \u00b7 " + data.outdated_note : "");

    var defaultTab = passes.length > 1 ? "all" : (passes.length === 1 ? "0" : "history");
    var activeTarget = initialTarget || defaultTab;
    if (activeTarget === "history" && !history.length) activeTarget = defaultTab;
    if (activeTarget === "all" && passes.length <= 1) activeTarget = defaultTab;

    function renderTab(sel) {
      activeTarget = sel;
      if (tabsEl) {
        tabsEl.querySelectorAll(".wb-ref-modal-tab").forEach(function (b) {
          b.classList.toggle("active", b.getAttribute("data-pass-sel") === sel);
        });
      }
      var html;
      if (sel === "history") {
        html = history.length
          ? history.map(renderHistoryBlock).join("")
          : '<div class="small muted">No audit history entries recorded.</div>';
      } else {
        var list = sel === "all" ? passes : [passes[parseInt(sel, 10) || 0]].filter(Boolean);
        html = list.length
          ? list.map(renderPassBlock).join("")
          : '<div class="small muted">' + escHtml(data.empty_message || "No current referee pass recorded.") + "</div>";
      }
      if (bodyEl) {
        bodyEl.innerHTML = html;
        renderMathInside(bodyEl);
        bodyEl.scrollTop = 0;
      }
    }

    if (tabsEl) {
      var tabBtns = [];
      if (passes.length > 1) {
        tabBtns.push('<button type="button" class="wb-ref-modal-tab" data-pass-sel="all">All current (' + passes.length + ")</button>");
        passes.forEach(function (p, i) {
          tabBtns.push('<button type="button" class="wb-ref-modal-tab" data-pass-sel="' + i + '">Pass #' + p.index + " (" + escHtml(p.verdict) + ")</button>");
        });
      } else if (passes.length === 1 && history.length > 0) {
        tabBtns.push('<button type="button" class="wb-ref-modal-tab" data-pass-sel="0">Current (' + escHtml(passes[0].verdict) + ")</button>");
      }
      if (history.length > 0) {
        tabBtns.push('<button type="button" class="wb-ref-modal-tab" data-pass-sel="history">Audit history (' + history.length + ")</button>");
      }
      if (tabBtns.length > 1) {
        tabsEl.hidden = false;
        tabsEl.innerHTML = tabBtns.join("");
        tabsEl.querySelectorAll(".wb-ref-modal-tab").forEach(function (b) {
          b.addEventListener("click", function () { renderTab(b.getAttribute("data-pass-sel") || defaultTab); });
        });
      } else {
        tabsEl.hidden = true;
        tabsEl.innerHTML = "";
      }
    }
    if (copyBtn) {
      copyBtn.onclick = function () {
        copyWithFeedback(copyBtn, formatReportMarkdown(data, activeTarget), "Copied");
      };
    }
    if (closeBtn) {
      closeBtn.onclick = function () { if (dlg.open) dlg.close(); };
    }
    window.Autocrank.dom.bindDialog(dlg);
    renderTab(activeTarget);
    if (!dlg.open && typeof dlg.showModal === "function") dlg.showModal();
  }

  window.Autocrank.openRefereeReportModal = openRefereeReportModal;
})();
