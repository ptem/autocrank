(function () {
  function copySyncCmd(btn, text) {
    if (!btn) return;
    if (window.Autocrank && typeof window.Autocrank.copyText === "function") {
      window.Autocrank.copyText(btn, text, "Copied", 1400);
      return;
    }
    var orig = btn.getAttribute("data-orig-label") || btn.textContent;
    btn.setAttribute("data-orig-label", orig);
    function done() {
      if (btn._copyTimer) clearTimeout(btn._copyTimer);
      btn.textContent = "Copied";
      btn._copyTimer = setTimeout(function () { btn.textContent = orig; }, 1400);
    }
    function fallback() {
      var ta = document.createElement("textarea");
      ta.value = String(text == null ? "" : text);
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try { if (document.execCommand("copy")) done(); } catch (_) {}
      document.body.removeChild(ta);
    }
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(done, fallback);
    } else {
      fallback();
    }
  }

  document.addEventListener("click", function (ev) {
    var btn = ev.target && ev.target.closest ? ev.target.closest("[data-copy-cmd]") : null;
    if (!btn) return;
    copySyncCmd(btn, btn.getAttribute("data-copy-cmd") || "");
  });

  (function () {
    var shell = document.querySelector("main.sync-shell[data-auto-check='1']");
    if (!shell || typeof fetch !== "function") return;
    var csrf = shell.getAttribute("data-auto-check-csrf") || (window.Autocrank && window.Autocrank.csrf) || "";
    var threadSlug = shell.getAttribute("data-auto-check-thread") || "";
    var el = document.getElementById("sync-auto-msg");
    if (el) el.textContent = " \u00b7 Checking upstream\u2026";
    var body = new URLSearchParams({ csrf: csrf, t: threadSlug });
    fetch("/sync/check", {
      method: "POST",
      headers: { "X-Autocrank-Csrf": csrf, "X-Autocrank-Async": "1" },
      body: body
    }).then(function (r) {
      if (r.ok) location.reload();
      else if (el) el.textContent = "";
    }).catch(function () {
      if (el) el.textContent = "";
    });
  })();
})();
