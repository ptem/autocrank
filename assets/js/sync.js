(function () {
  function copySyncCmd(btn, text) {
    if (!btn) return;
    window.Autocrank.copyText(btn, text, "Copied", 1400);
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
