// Global read-only floating Card Modal (`<dialog id="card-modal">`).
// Progressive enhancement: links with `data-card-modal="thread/card"` open in place on left-click,
// while middle-click, Ctrl/Cmd-click, and static exports navigate directly to the Workbench.
(function () {
  var esc = window.Autocrank.dom.esc;

  var fetchSeq = 0;
  var currentCard = null;
  var navStack = [];

  function parseRef(raw) {
    var s = String(raw || "").trim();
    var slash = s.indexOf("/");
    if (slash <= 0 || slash === s.length - 1) return null;
    return { thread: s.slice(0, slash), card: s.slice(slash + 1) };
  }

  function parseHref(href) {
    var m = String(href || "").match(/^\/t\/([^\/?#]+)\/c\/([^\/?#]+)/);
    if (!m) return null;
    try {
      return { thread: decodeURIComponent(m[1]), card: decodeURIComponent(m[2]) };
    } catch (_) {
      return null;
    }
  }

  function renderMath(root) {
    if (!root) return;
    var macros = null;
    var mEl = root.querySelector('script[data-cm-macros="1"]');
    if (mEl) {
      try {
        var parsed = JSON.parse(mEl.textContent || "{}");
        if (parsed && typeof parsed === "object") macros = parsed;
      } catch (_) {}
    }
    if (typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(root, macros);
    }
  }

  function syncBackBtn(dlg) {
    var btn = dlg.querySelector('[data-cm-back="1"]');
    if (!btn) return;
    btn.hidden = navStack.length === 0;
    if (navStack.length > 0) {
      var prev = navStack[navStack.length - 1];
      btn.title = "Back to " + prev.thread + "/" + prev.card + " (Alt+Left)";
    }
  }

  function setTab(dlg, tab) {
    dlg.querySelectorAll("[data-cm-tab]").forEach(function (b) {
      var on = b.getAttribute("data-cm-tab") === tab;
      b.classList.toggle("is-active", on);
      if (b.getAttribute("role") === "tab") b.setAttribute("aria-selected", on ? "true" : "false");
    });
    dlg.querySelectorAll("[data-cm-panel]").forEach(function (p) {
      p.hidden = p.getAttribute("data-cm-panel") !== tab;
    });
    var active = dlg.querySelector('[data-cm-panel="' + CSS.escape(tab) + '"]');
    if (active) active.scrollTop = 0;
  }

  function bindDialogOnce(dlg) {
    if (dlg.dataset.cmBound === "1") return;
    dlg.dataset.cmBound = "1";
    var backdropDown = false;

    dlg.addEventListener("pointerdown", function (ev) {
      backdropDown = ev.target === dlg;
    });
    dlg.addEventListener("click", function (ev) {
      var hitBackdrop = backdropDown && ev.target === dlg;
      backdropDown = false;
      if (hitBackdrop) {
        if (dlg.open) dlg.close();
        return;
      }
      var t = ev.target;
      if (!t || !t.closest) return;
      if (t.closest('[data-cm-close="1"]')) {
        if (dlg.open) dlg.close();
        return;
      }
      if (t.closest('[data-cm-back="1"]')) {
        if (navStack.length > 0) {
          var prev = navStack.pop();
          loadCard(dlg, prev.thread, prev.card, false);
        }
        return;
      }
      var tabBtn = t.closest("[data-cm-tab]");
      if (tabBtn) {
        setTab(dlg, tabBtn.getAttribute("data-cm-tab") || "card");
        return;
      }
      // In-modal traversal for wikilinks inside rendered card prose
      if (ev.button === 0 && !ev.metaKey && !ev.ctrlKey && !ev.shiftKey && !ev.altKey) {
        var wiki = t.closest(".cm-doc-col a.wikilink-card");
        if (wiki) {
          var parsed = parseHref(wiki.getAttribute("href"));
          if (parsed) {
            ev.preventDefault();
            openCardModal(parsed.thread, parsed.card, true);
          }
        }
      }
    });
    dlg.addEventListener("keydown", function (ev) {
      if (ev.altKey && ev.key === "ArrowLeft" && navStack.length > 0) {
        ev.preventDefault();
        var prev = navStack.pop();
        loadCard(dlg, prev.thread, prev.card, false);
      }
    });
    dlg.addEventListener("close", function () {
      ++fetchSeq;
      currentCard = null;
      navStack = [];
      dlg.innerHTML = "";
    });
  }

  function renderErrorHtml(thread, card, detail) {
    var key = thread + "/" + card;
    var wbHref = "/t/" + encodeURIComponent(thread) + "/c/" + encodeURIComponent(card);
    return '<div class="cm-shell"><div class="cm-head">'
      + '<button type="button" class="btn ctrl-sm ghost" data-cm-back="1" hidden>&larr; Back</button>'
      + '<div class="cm-head-main"><h2 class="cm-title" id="card-modal-title">' + esc(key) + '</h2></div>'
      + '<div class="cm-head-acts"><a class="btn ctrl-sm" href="' + esc(wbHref) + '">Open in Workbench &nearr;</a>'
      + '<button type="button" class="btn ctrl-sm ghost cm-close-btn" data-cm-close="1" aria-label="Close">&times;</button></div></div>'
      + '<div class="cm-loading">' + esc(detail) + '</div></div>';
  }

  function loadCard(dlg, thread, card, pushHistory) {
    if (pushHistory && currentCard && (currentCard.thread !== thread || currentCard.card !== card)) {
      navStack.push(currentCard);
      if (navStack.length > 24) navStack.shift();
    }
    var seq = ++fetchSeq;
    var key = thread + "/" + card;
    currentCard = { thread: thread, card: card };

    if (!dlg.open) {
      dlg.innerHTML = '<div class="cm-shell"><div class="cm-loading">Loading ' + esc(key) + "...</div></div>";
      if (typeof dlg.showModal === "function") dlg.showModal();
    } else {
      dlg.classList.add("is-loading");
    }

    var url = "/t/" + encodeURIComponent(thread) + "/c/" + encodeURIComponent(card) + "/modal";
    fetch(url, { cache: "no-store", headers: { "X-Requested-With": "autocrank-card-modal" } })
      .then(function (resp) {
        return resp.text().then(function (html) {
          return { ok: resp.ok, status: resp.status, html: html };
        });
      })
      .then(function (res) {
        if (seq !== fetchSeq || !dlg.open) return;
        dlg.classList.remove("is-loading");
        if (!res.ok) {
          dlg.innerHTML = renderErrorHtml(thread, card, "Could not load card (HTTP " + res.status + ").");
          syncBackBtn(dlg);
          return;
        }
        dlg.innerHTML = res.html;
        syncBackBtn(dlg);
        renderMath(dlg);
        var docCol = dlg.querySelector(".cm-doc-col");
        if (docCol) docCol.scrollTop = 0;
        var metaCol = dlg.querySelector(".cm-meta-col");
        if (metaCol) metaCol.scrollTop = 0;
      })
      .catch(function (err) {
        if (seq !== fetchSeq || !dlg.open) return;
        dlg.classList.remove("is-loading");
        dlg.innerHTML = renderErrorHtml(thread, card, "Could not load card: " + (err && err.message ? err.message : String(err)));
        syncBackBtn(dlg);
      });
  }

  function openCardModal(thread, card, fromInside) {
    if (document.body && document.body.hasAttribute("data-static-export")) return false;
    var dlg = document.getElementById("card-modal");
    if (!dlg || typeof dlg.showModal !== "function") return false;
    bindDialogOnce(dlg);
    if (!fromInside && !dlg.open) {
      navStack = [];
      currentCard = null;
    }
    loadCard(dlg, thread, card, !!fromInside);
    return true;
  }

  document.addEventListener("click", function (ev) {
    if (ev.defaultPrevented || ev.button !== 0) return;
    if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
    if (document.body && document.body.hasAttribute("data-static-export")) return;
    var trigger = ev.target && ev.target.closest ? ev.target.closest("[data-card-modal]") : null;
    if (!trigger) return;
    var ref = parseRef(trigger.getAttribute("data-card-modal")) || parseHref(trigger.getAttribute("href"));
    if (!ref) return;
    var fromInside = !!trigger.closest("#card-modal");
    if (openCardModal(ref.thread, ref.card, fromInside)) {
      ev.preventDefault();
    }
  });

  window.Autocrank.openCardModal = function (thread, card) {
    return openCardModal(thread, card, false);
  };
})();
