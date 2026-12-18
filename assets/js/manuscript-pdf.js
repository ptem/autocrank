// Split PDF preview pane with flicker-free double-buffered iframe swaps and
// optional Follow Selection click-to-jump (#nameddest= or #page= from paper.aux).
(function () {
  window.autocrankCreateManuscriptPdf = function (ctx) {
    var shell = ctx.shell;
    var FOLLOW_KEY = "autocrank_ms_pdf_follow";
    var open = false;
    var follow = true;
    var pdfVersion = "";
    var anchors = { slots: {}, sections: {} };
    var swapSeq = 0;
    var lastUrl = "";

    try {
      var saved = localStorage.getItem(FOLLOW_KEY);
      if (saved === "0") follow = false;
      else if (saved === "1") follow = true;
    } catch (_) {}

    function isStatic() {
      return !!(ctx.isStaticExport && ctx.isStaticExport()) || location.protocol === "file:";
    }

    function setAnchors(nextAnchors) {
      if (nextAnchors && typeof nextAnchors === "object") {
        anchors = {
          slots: (nextAnchors.slots && typeof nextAnchors.slots === "object") ? nextAnchors.slots : {},
          sections: (nextAnchors.sections && typeof nextAnchors.sections === "object") ? nextAnchors.sections : {}
        };
      }
    }

    function syncControls() {
      var stageWrap = document.getElementById("ms-paper-stage");
      var pane = document.getElementById("ms-split-pdf-pane");
      var toggleBtn = document.getElementById("ms-split-pdf-btn");
      var followBtn = document.getElementById("ms-pdf-follow-btn");
      if (stageWrap) stageWrap.classList.toggle("is-split-pdf", open);
      if (pane) pane.hidden = !open;
      if (toggleBtn) {
        toggleBtn.classList.toggle("primary", open);
        toggleBtn.setAttribute("aria-pressed", open ? "true" : "false");
        toggleBtn.textContent = open ? "Close Split PDF" : "Split PDF";
      }
      if (followBtn) {
        followBtn.classList.toggle("is-toggled", follow);
        followBtn.setAttribute("aria-pressed", follow ? "true" : "false");
      }
      // Show/hide per-beat manual "Show in PDF" buttons when Split PDF is open and PDF exists.
      var hasPdf = hasPdfAvailable();
      shell.querySelectorAll("[data-ms-show-pdf]").forEach(function (b) {
        b.hidden = !(open && hasPdf);
      });
    }

    function getStage() {
      return document.getElementById("ms-pdf-stage");
    }

    function basePdfSrc() {
      var stage = getStage();
      return (stage && stage.getAttribute("data-pdf-src")) || "";
    }

    function hasPdfAvailable() {
      return !!basePdfSrc();
    }

    function resolveAnchor(kind, id) {
      if (!id) return null;
      if (kind === "slot") return anchors.slots[id] || null;
      if (kind === "section") return anchors.sections[id] || null;
      return anchors.slots[id] || anchors.sections[id] || null;
    }

    function buildTargetUrl(anchor) {
      var base = basePdfSrc();
      if (!base) return "";
      var url = base;
      if (pdfVersion && !isStatic()) {
        url += (url.indexOf("?") >= 0 ? "&" : "?") + "v=" + encodeURIComponent(pdfVersion);
      }
      if (anchor) {
        if (anchor.dest) {
          url += "#nameddest=" + encodeURIComponent(anchor.dest) + "&navpanes=0&pagemode=none";
        } else if (anchor.page) {
          url += "#page=" + encodeURIComponent(String(anchor.page)) + "&navpanes=0&pagemode=none";
        } else {
          url += "#navpanes=0&pagemode=none";
        }
      } else {
        url += "#navpanes=0&pagemode=none";
      }
      return url;
    }

    function updateLocReadout(anchor, label) {
      var loc = document.getElementById("ms-pdf-loc");
      if (!loc) return;
      if (!anchor) {
        loc.textContent = label ? (label + " · compile for anchor") : "";
        return;
      }
      if (anchor.page) {
        loc.textContent = (label ? (label + " · ") : "") + "p. " + anchor.page;
      } else if (anchor.dest) {
        loc.textContent = label || anchor.dest;
      } else {
        loc.textContent = "";
      }
    }

    // Flicker-free double-buffered iframe swap (matches nav.js .pdf-stage contract).
    function loadIntoStage(nextUrl, forceSwap) {
      var stage = getStage();
      var emptyBox = document.getElementById("ms-pdf-empty");
      if (!stage) return;
      if (!nextUrl) {
        if (emptyBox) emptyBox.hidden = false;
        return;
      }
      if (emptyBox) emptyBox.hidden = true;

      var curFrame = stage.querySelector("iframe.pdf-frame.is-active");
      if (curFrame && !forceSwap && lastUrl === nextUrl) {
        return;
      }
      lastUrl = nextUrl;

      stage.querySelectorAll("iframe.pdf-frame.is-incoming").forEach(function (f) {
        f.remove();
      });

      var nextFrame = document.createElement("iframe");
      nextFrame.className = curFrame ? "pdf-frame is-incoming" : "pdf-frame is-active";
      nextFrame.title = "Compiled manuscript PDF";
      nextFrame.src = nextUrl;

      var token = ++swapSeq;
      if (!curFrame) {
        stage.setAttribute("data-pdf-ready", "0");
        var initDone = false;
        function revealInitial() {
          if (initDone || token !== swapSeq) return;
          initDone = true;
          stage.setAttribute("data-pdf-ready", "1");
        }
        nextFrame.addEventListener("load", function () {
          setTimeout(revealInitial, 70);
        }, { once: true });
        setTimeout(revealInitial, 1200);
        stage.appendChild(nextFrame);
        return;
      }

      var done = false;
      function promote() {
        if (done) return;
        done = true;
        if (token !== swapSeq) {
          nextFrame.remove();
          return;
        }
        nextFrame.classList.remove("is-incoming");
        nextFrame.classList.add("is-active");
        stage.setAttribute("data-pdf-ready", "1");
        setTimeout(function () {
          if (token !== swapSeq) return;
          stage.querySelectorAll("iframe.pdf-frame").forEach(function (f) {
            if (f !== nextFrame) f.remove();
          });
        }, 120);
      }
      nextFrame.addEventListener("load", function () {
        setTimeout(promote, 70);
      }, { once: true });
      setTimeout(promote, 2500);
      stage.appendChild(nextFrame);
    }

    function jumpTo(kind, id, label, manual) {
      if (!open || !hasPdfAvailable()) return;
      if (!manual && !follow) return;
      var anchor = resolveAnchor(kind, id);
      updateLocReadout(anchor, label);
      if (!anchor) {
        // Still make sure the base PDF is loaded if stage has no active iframe yet.
        var stage = getStage();
        if (stage && !stage.querySelector("iframe.pdf-frame.is-active")) {
          loadIntoStage(buildTargetUrl(null), false);
        }
        return;
      }
      loadIntoStage(buildTargetUrl(anchor), manual);
    }

    function setOpen(nextOpen, focusedSlotId, focusedLabel) {
      open = !!nextOpen;
      syncControls();
      if (open && hasPdfAvailable()) {
        var anchor = focusedSlotId ? resolveAnchor("slot", focusedSlotId) : null;
        if (anchor && follow) {
          updateLocReadout(anchor, focusedLabel);
          loadIntoStage(buildTargetUrl(anchor), false);
        } else {
          var stage = getStage();
          if (stage && !stage.querySelector("iframe.pdf-frame.is-active")) {
            loadIntoStage(buildTargetUrl(null), false);
          }
        }
      }
      if (ctx.onToggle) ctx.onToggle(open);
    }

    function toggleOpen(focusedSlotId, focusedLabel) {
      setOpen(!open, focusedSlotId, focusedLabel);
    }

    function toggleFollow() {
      follow = !follow;
      try { localStorage.setItem(FOLLOW_KEY, follow ? "1" : "0"); } catch (_) {}
      syncControls();
    }

    function onCompiled(pdfUrl, version, nextAnchors, focusedSlotId, focusedLabel) {
      if (version) pdfVersion = String(version);
      else pdfVersion = String(Date.now());
      if (nextAnchors) setAnchors(nextAnchors);

      var stage = getStage();
      if (stage && pdfUrl && !isStatic()) {
        stage.setAttribute("data-pdf-src", pdfUrl);
      }
      var stale = document.getElementById("ms-pdf-stale-badge");
      if (stale) stale.hidden = true;
      var openTab = document.getElementById("ms-pdf-open-tab");
      if (!openTab && pdfUrl) {
        var barR = shell.querySelector(".ms-pdf-bar-right");
        var closeBtn = barR && barR.querySelector("[data-ms-toggle-pdf]");
        if (barR && closeBtn) {
          var a = document.createElement("a");
          a.className = "btn ms-xs ghost";
          a.id = "ms-pdf-open-tab";
          a.href = pdfUrl;
          a.target = "_blank";
          a.rel = "noopener";
          a.innerHTML = "Open &nearr;";
          barR.insertBefore(a, closeBtn);
        }
      }
      syncControls();
      if (open && hasPdfAvailable()) {
        var anchor = focusedSlotId && follow ? resolveAnchor("slot", focusedSlotId) : null;
        updateLocReadout(anchor, focusedLabel);
        loadIntoStage(buildTargetUrl(anchor), true);
      }
    }

    function onPartialUpdated(hasPdf, pdfIsStale, nextAnchors) {
      if (nextAnchors) setAnchors(nextAnchors);
      var stale = document.getElementById("ms-pdf-stale-badge");
      if (stale) stale.hidden = !(hasPdf && pdfIsStale);
      syncControls();
    }

    return {
      isOpen: function () { return open; },
      isFollow: function () { return follow; },
      setAnchors: setAnchors,
      syncControls: syncControls,
      setOpen: setOpen,
      toggleOpen: toggleOpen,
      toggleFollow: toggleFollow,
      jumpTo: jumpTo,
      onCompiled: onCompiled,
      onPartialUpdated: onPartialUpdated
    };
  };
})();
