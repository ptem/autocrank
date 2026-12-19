(function () {
  "use strict";

  function renderMath(el) {
    if (typeof window.Autocrank.renderMath === "function") {
      window.Autocrank.renderMath(el);
    } else if (typeof window.renderMathInElement === "function") {
      try {
        window.renderMathInElement(el, {
          delimiters: [
            { left: "$$", right: "$$", display: true },
            { left: "$", right: "$", display: false },
            { left: "\\(", right: "\\)", display: false },
            { left: "\\[", right: "\\]", display: true },
          ],
          throwOnError: false,
        });
      } catch (_) {}
    }
  }

  function parseCardHref(href) {
    var m = (href || "").match(/^\/t\/([^\/?#]+)\/c\/([^\/?#]+)/);
    if (!m) return null;
    return {
      thread: decodeURIComponent(m[1]),
      card: decodeURIComponent(m[2]),
    };
  }

  function findBlockAnchor(link) {
    return (
      link.closest("p, li, blockquote, dd, div.prose > *") ||
      link.parentElement
    );
  }

  function toggleInlinePeek(link) {
    var ref = parseCardHref(link.getAttribute("href"));
    if (!ref) return;
    var key = ref.thread + "/" + ref.card;
    var anchor = findBlockAnchor(link);
    if (!anchor || !anchor.parentNode) return;

    var next = anchor.nextElementSibling;
    if (next && next.classList.contains("wb-premise-peek") && next.getAttribute("data-peek-key") === key) {
      next.remove();
      link.classList.remove("is-peek-open");
      return;
    }

    // Replace any existing peek directly under the same block.
    if (next && next.classList.contains("wb-premise-peek")) {
      next.remove();
    }

    var placeholder = document.createElement("div");
    placeholder.className = "wb-premise-peek small muted";
    placeholder.setAttribute("data-peek-key", key);
    placeholder.innerHTML = '<div class="wb-premise-peek-head"><span>Loading ' + key + "...</span></div>";
    anchor.parentNode.insertBefore(placeholder, anchor.nextSibling);
    link.classList.add("is-peek-open");

    fetch(
      "/t/" +
        encodeURIComponent(ref.thread) +
        "/c/" +
        encodeURIComponent(ref.card) +
        "/premise-peek"
    )
      .then(function (r) {
        if (!r.ok) throw new Error("HTTP " + r.status);
        return r.text();
      })
      .then(function (html) {
        var wrap = document.createElement("div");
        wrap.innerHTML = html;
        var card = wrap.firstElementChild;
        if (!card) {
          placeholder.remove();
          return;
        }
        placeholder.replaceWith(card);
        renderMath(card);
        var closeBtn = card.querySelector('[data-peek-close="1"]');
        if (closeBtn) {
          closeBtn.addEventListener("click", function () {
            card.remove();
            link.classList.remove("is-peek-open");
          });
        }
      })
      .catch(function () {
        placeholder.remove();
        link.classList.remove("is-peek-open");
        window.location.href = link.getAttribute("href");
      });
  }

  document.addEventListener("click", function (ev) {
    if (ev.defaultPrevented || ev.button !== 0) return;
    if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
    if (document.body && document.body.hasAttribute("data-static-export")) return;

    var link = ev.target && ev.target.closest
      ? ev.target.closest('.center-pane .prose a.wikilink-card[data-cross-thread="1"]')
      : null;
    if (!link) return;
    ev.preventDefault();
    toggleInlinePeek(link);
  });

  // Render KaTeX inside right-rail cross-thread premise `<details>` when toggled open.
  document.addEventListener(
    "toggle",
    function (ev) {
      var det = ev.target;
      if (det && det.classList && det.classList.contains("premise-peek-details") && det.open) {
        renderMath(det);
      }
    },
    true
  );
})();
