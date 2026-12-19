// Manuscript audit module: per-slot Statement Fidelity & Proof Audit launches,
// whole-draft Seam Audit async launch + live streaming + cancellation, and report modal.
(function () {
  var shell = document.getElementById("ms-shell");
  if (!shell) return;

  var activeEs = null;
  var activeJobId = null;
  var refreshTimer = 0;

  function bridge() {
    return window.autocrankManuscript || null;
  }

  function getSlug() {
    var b = bridge();
    if (b && b.cfg && b.cfg.slug) return b.cfg.slug;
    return shell.getAttribute("data-ms-slug") || "";
  }

  function getCsrf() {
    return window.autocrankDom ? window.autocrankDom.csrf() : "";
  }

  function readAuditOptions() {
    var form = document.querySelector("[data-ms-seam-form]");
    var driver = "";
    var model = "";
    var effort = "";
    if (form) {
      var dEl = form.querySelector('select[name="driver"]');
      var mEl = form.querySelector('input[name="model"]');
      var eEl = form.querySelector('select[name="effort"]');
      if (dEl) driver = dEl.value || "";
      if (mEl) model = (mEl.value || "").trim();
      if (eEl) effort = eEl.value || "";
    }
    return { driver: driver, model: model, effort: effort };
  }

  function ensureLiveJobBox(label, jobId) {
    var b = bridge();
    if (b && typeof b.setRightTab === "function") {
      b.setRightTab("seam");
    }
    var box = document.getElementById("ms-live-job-box");
    if (!box) {
      var seamPanel = document.querySelector('[data-ms-rpanel="seam"] .ms-rr-sec');
      if (!seamPanel) return null;
      box = document.createElement("div");
      box.className = "ms-job-box";
      box.id = "ms-live-job-box";
      seamPanel.appendChild(box);
    }
    var esc = window.autocrankDom ? window.autocrankDom.esc : function (s) { return String(s || ""); };
    box.hidden = false;
    box.innerHTML =
      '<div class="ms-job-head">' +
        '<span class="small muted">' + esc(label || "Live audit output") + "</span>" +
        '<button type="button" class="btn ms-xs err-quiet" id="ms-job-cancel-btn" data-ms-cancel-job="' + esc(jobId) + '">Cancel</button>' +
      "</div>" +
      '<pre id="job-live-log" data-job-id="' + esc(jobId) + '" class="mono small" role="log" aria-live="polite" aria-atomic="false"></pre>';
    return box.querySelector("#job-live-log");
  }

  function closeStream() {
    if (refreshTimer) {
      clearTimeout(refreshTimer);
      refreshTimer = 0;
    }
    if (activeEs) {
      try { activeEs.close(); } catch (_) {}
      activeEs = null;
    }
    if (window.__autocrankJobES) {
      try { window.__autocrankJobES.close(); } catch (_) {}
      window.__autocrankJobES = null;
    }
  }

  function streamJob(jobId, label) {
    if (!jobId || typeof EventSource !== "function") return;
    closeStream();
    activeJobId = jobId;
    var logEl = document.getElementById("job-live-log");
    if (!logEl || logEl.getAttribute("data-job-id") !== jobId) {
      logEl = ensureLiveJobBox(label, jobId);
    }
    if (!logEl) return;
    logEl._msStreamed = true;
    var es = new EventSource("/api/jobs/" + encodeURIComponent(jobId) + "/stream");
    activeEs = es;
    window.__autocrankJobES = es;

    function finishJob(refresh) {
      closeStream();
      var cancelBtn = document.getElementById("ms-job-cancel-btn");
      if (cancelBtn) {
        cancelBtn.disabled = true;
        cancelBtn.hidden = true;
      }
      if (refresh) {
        var b = bridge();
        if (b && typeof b.refreshPartial === "function") {
          refreshTimer = setTimeout(function () {
            refreshTimer = 0;
            if (activeJobId === jobId) b.refreshPartial();
          }, 180);
        }
      }
    }

    var auditAppender = window.autocrankDom.createLogAppender(logEl);
    es.onmessage = function (ev) {
      var line = ev.data || "";
      auditAppender.push(line);
      if (line.indexOf("[done]") === 0) {
        auditAppender.flushNow();
        finishJob(true);
      } else if (line.indexOf("[error]") === 0) {
        auditAppender.flushNow();
        finishJob(false);
      }
    };
    es.onerror = function () {
      auditAppender.flushNow();
      if (!logEl.textContent.trim()) {
        logEl.textContent += "[error] Audit stream closed unexpectedly.\n";
      }
      finishJob(false);
    };
  }

  function launchAsyncPost(url, params, label) {
    var body = new URLSearchParams();
    body.set("csrf", getCsrf());
    Object.keys(params).forEach(function (k) {
      if (params[k] !== undefined && params[k] !== null) {
        body.set(k, String(params[k]));
      }
    });
    return fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        "X-Autocrank-CSRF": getCsrf(),
        "x-autocrank-async": "1"
      },
      body: body.toString()
    })
      .then(function (r) {
        return r.json().catch(function () { return { ok: false, error: "HTTP " + r.status }; });
      })
      .then(function (data) {
        if (!data || !data.ok || !data.job_id) {
          var logEl = ensureLiveJobBox(label, "");
          if (logEl) {
            logEl.textContent = "[error] " + ((data && data.error) || "Failed to start audit");
          }
          var cancelBtn = document.getElementById("ms-job-cancel-btn");
          if (cancelBtn) cancelBtn.hidden = true;
          return;
        }
        streamJob(data.job_id, label);
      })
      .catch(function (err) {
        var logEl = ensureLiveJobBox(label, "");
        if (logEl) logEl.textContent = "[error] " + (err && err.message ? err.message : "Network error");
        var cancelBtn = document.getElementById("ms-job-cancel-btn");
        if (cancelBtn) cancelBtn.hidden = true;
      });
  }

  function openAuditReport(kind, slot) {
    var slug = getSlug();
    var dlg = document.getElementById("ms-ref-report-modal");
    if (!slug || !dlg || typeof window.autocrankOpenRefereeReportModal !== "function") return;
    var url = "/manuscript/" + encodeURIComponent(slug) + "/audit-report?kind=" + encodeURIComponent(kind || "seam");
    if (slot) url += "&slot=" + encodeURIComponent(slot);
    fetch(url, { headers: { "Accept": "application/json" }, cache: "no-store" })
      .then(function (r) {
        return r.json().catch(function () { return null; }).then(function (data) {
          return { ok: r.ok, data: data };
        });
      })
      .then(function (res) {
        if (res.ok && res.data && !res.data.error) {
          window.autocrankOpenRefereeReportModal(dlg, res.data);
        } else {
          toast((res.data && res.data.error) || "Could not load audit report.", true);
        }
      })
      .catch(function () { toast("Network error loading audit report.", true); });
  }

  // Intercept Seam Audit form submission for live streaming + cancellation.
  shell.addEventListener("submit", function (ev) {
    var form = ev.target && ev.target.closest ? ev.target.closest("[data-ms-seam-form]") : null;
    if (!form) return;
    ev.preventDefault();
    var slug = getSlug();
    if (!slug) return;
    var opts = readAuditOptions();
    launchAsyncPost(
      "/manuscript/" + encodeURIComponent(slug) + "/verify",
      opts,
      "Live seam audit output"
    );
  });

  // Click delegation for per-slot Statement Fidelity, Proof Audit, Cancel, and View Report.
  shell.addEventListener("click", function (ev) {
    var btn = ev.target && ev.target.closest ? ev.target.closest("button") : null;
    if (!btn) return;

    var fidSlot = btn.getAttribute("data-ms-slot-fidelity");
    if (fidSlot) {
      ev.preventDefault();
      var slug = getSlug();
      if (!slug) return;
      var opts = readAuditOptions();
      opts.slot = fidSlot;
      launchAsyncPost(
        "/manuscript/" + encodeURIComponent(slug) + "/slot/fidelity",
        opts,
        "Statement fidelity · " + fidSlot
      );
      return;
    }

    var proofSlot = btn.getAttribute("data-ms-slot-proof");
    if (proofSlot) {
      ev.preventDefault();
      var slug2 = getSlug();
      if (!slug2) return;
      var opts2 = readAuditOptions();
      opts2.slot = proofSlot;
      launchAsyncPost(
        "/manuscript/" + encodeURIComponent(slug2) + "/slot/audit-proof",
        opts2,
        "Proof audit · " + proofSlot
      );
      return;
    }

    var cancelJid = btn.getAttribute("data-ms-cancel-job");
    if (cancelJid) {
      ev.preventDefault();
      var prevCancelLbl = btn.textContent;
      btn.disabled = true;
      btn.textContent = "Cancelling...";
      fetch("/api/jobs/" + encodeURIComponent(cancelJid) + "/cancel", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Autocrank-CSRF": getCsrf()
        },
        body: "{}"
      }).then(function (r) {
        if (!r.ok) throw new Error("HTTP " + r.status);
      }).catch(function () {
        btn.disabled = false;
        btn.textContent = prevCancelLbl;
        toast("Could not cancel audit job.", true);
      });
      return;
    }

    var reportKind = btn.getAttribute("data-ms-open-report");
    if (reportKind) {
      ev.preventDefault();
      openAuditReport(reportKind, btn.getAttribute("data-ms-report-slot") || "");
    }
  });

  // Boot live streaming if server rendered an active ?job=... box on page load.
  var initialLog = document.getElementById("job-live-log");
  if (initialLog && !initialLog._msStreamed) {
    var initJid = initialLog.getAttribute("data-job-id");
    if (initJid) streamJob(initJid, "Live audit output");
  }
})();
