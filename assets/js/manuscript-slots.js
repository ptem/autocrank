(function () {
  var shell = document.getElementById("ms-shell");
  if (!shell) return;

  function bridge() {
    return window.autocrankManuscript || null;
  }

  function csrfToken() {
    if (window.autocrankDom && typeof window.autocrankDom.csrf === "function") {
      return window.autocrankDom.csrf();
    }
    return window.AUTOCRANK_CSRF || "";
  }

  function postJson(url, payload) {
    return fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Autocrank-Csrf": csrfToken(),
        "Accept": "application/json"
      },
      body: JSON.stringify(payload || {})
    }).then(function (r) {
      return r.json().catch(function () { return { ok: false, error: "HTTP " + r.status }; })
        .then(function (body) { return { ok: r.ok, status: r.status, body: body }; });
    });
  }

  function getManifestSha() {
    var b = bridge();
    return (b && b.cfg && b.cfg.manifestSha) || "";
  }

  function ackVersion() {
    var b = bridge();
    if (b && typeof b.ackVersion === "function") b.ackVersion();
    else if (typeof window.autocrankAckWorkspaceVersion === "function") {
      window.autocrankAckWorkspaceVersion();
    }
  }

  function getSlug() {
    var b = bridge();
    if (b && b.cfg && b.cfg.slug) return b.cfg.slug;
    return shell.getAttribute("data-ms-slug") || "";
  }

  function getSourceSha() {
    var b = bridge();
    return (b && b.cfg && b.cfg.sourceSha) || "";
  }

  function foldedProofsKey() {
    return "autocrank_ms_folded_proofs_" + getSlug();
  }

  function loadFoldedProofs() {
    try {
      var raw = sessionStorage.getItem(foldedProofsKey());
      return raw ? JSON.parse(raw) : {};
    } catch (_) {
      return {};
    }
  }

  function saveFoldedProofs(map) {
    try {
      sessionStorage.setItem(foldedProofsKey(), JSON.stringify(map));
    } catch (_) {}
  }

  function applyFoldedProofs() {
    var map = loadFoldedProofs();
    shell.querySelectorAll(".ms-card-slab[data-ms-slot]").forEach(function (slab) {
      var sid = slab.getAttribute("data-ms-slot");
      var folded = !!(sid && map[sid]);
      var pf = slab.querySelector(".ms-slab-proof");
      var btn = slab.querySelector("[data-ms-fold-proof]");
      if (pf) pf.hidden = folded;
      if (btn) {
        btn.setAttribute("aria-expanded", folded ? "false" : "true");
        btn.textContent = folded ? "Show proof" : "Hide proof";
      }
    });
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
      return;
    }

    var openLoadedDrawer = function (drawer) {
      slab.classList.add("is-editing");
      if (host) host.hidden = false;
      if (drawer) drawer.hidden = false;
      if (body) body.hidden = true;
      window.AUTOCRANK_DIRTY = true;
      var firstTa = drawer && drawer.querySelector("textarea");
      if (firstTa) firstTa.focus();
    };

    var existingDrawer = slab.querySelector(".ms-slab-editor");
    if (existingDrawer) {
      openLoadedDrawer(existingDrawer);
      return;
    }
    if (!host) return;
    if (host.dataset.msLoading === "1") return;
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
        window.alert("Failed to load slot editor: " + ((err && err.message) || "error"));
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

    var slugEnc = encodeURIComponent(getSlug());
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
    if (envSel) {
      editPayload.env = envSel.value;
    }
    if (titleInp || hideTitleChk) {
      var hide = !!(hideTitleChk && hideTitleChk.checked);
      var val = titleInp ? titleInp.value.trim() : "";
      if (hide) {
        editPayload.display_title = "";
      } else if (val) {
        editPayload.display_title = val;
      } else {
        editPayload.clear_display_title = true;
      }
    }
    if (backingInp) {
      editPayload.backing = backingInp.value.split(",").map(function (s) { return s.trim(); }).filter(Boolean);
    }

    postJson("/manuscript/" + slugEnc + "/slot/edit", editPayload).then(function (res) {
      if (!res.ok || !res.body || !res.body.ok) {
        if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
        window.alert((res.body && res.body.error) || "Failed to save slot wording.");
        return;
      }
      if (b && b.cfg && res.body.source_sha256) b.cfg.sourceSha = res.body.source_sha256;
      if (slab) setSlotEditing(slab, false);
      if (b && typeof b.applyPartial === "function" && res.body.partial) {
        b.applyPartial(res.body.partial, null, null);
      }
      ackVersion();
      applyFoldedProofs();
    }).catch(function (err) {
      if (saveBtn) { saveBtn.disabled = false; saveBtn.textContent = "Save wording"; }
      window.alert("Failed to save slot wording: " + ((err && err.message) || "error"));
    });
  }

  document.addEventListener("click", function (ev) {
    var target = ev.target && ev.target.closest ? ev.target : null;
    if (!target || !shell.contains(target)) return;

    // 1. Paper header meta edit open/cancel/save
    var openMeta = target.closest("[data-ms-open-meta]");
    if (openMeta) {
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
    var cancelMeta = target.closest("[data-ms-cancel-meta]");
    if (cancelMeta) {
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
          window.alert((res.body && res.body.error) || "Failed to update paper header.");
          return;
        }
        var b = bridge();
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
        applyFoldedProofs();
      });
      return;
    }

    // 2. Per-slab proof fold toggle
    var foldBtn = target.closest("[data-ms-fold-proof]");
    if (foldBtn) {
      var fSlot = foldBtn.getAttribute("data-ms-fold-proof");
      if (!fSlot) return;
      var map = loadFoldedProofs();
      map[fSlot] = !map[fSlot];
      saveFoldedProofs(map);
      applyFoldedProofs();
      return;
    }

    // 3. Inline card slab editor open / cancel / save / splice-backing
    var editBtn = target.closest("[data-ms-edit-slot]");
    if (editBtn) {
      var slab = editBtn.closest(".ms-card-slab");
      if (slab) setSlotEditing(slab, !slab.classList.contains("is-editing"));
      return;
    }
    var cancelBtn = target.closest("[data-ms-slot-cancel]");
    if (cancelBtn) {
      var slabC = cancelBtn.closest(".ms-card-slab");
      if (slabC) setSlotEditing(slabC, false);
      return;
    }
    var saveBtn = target.closest("[data-ms-slot-save]");
    if (saveBtn) {
      var sId = saveBtn.getAttribute("data-ms-slot-save");
      if (sId) saveSlotEditor(sId);
      return;
    }
    var spliceBtn = target.closest("[data-ms-splice-backing]");
    if (spliceBtn) {
      var spId = spliceBtn.getAttribute("data-ms-splice-backing");
      if (!spId) return;
      if (!window.confirm("Append the formatted proofs of attached backing helper cards into this slot's local proof wording?")) {
        return;
      }
      spliceBtn.disabled = true;
      postJson("/manuscript/" + encodeURIComponent(getSlug()) + "/slot/splice-backing", {
        slot: spId,
        expected_source_sha256: getSourceSha()
      }).then(function (res) {
        spliceBtn.disabled = false;
        if (!res.ok || !res.body || !res.body.ok) {
          window.alert((res.body && res.body.error) || "Failed to splice backing helper proofs.");
          return;
        }
        var b = bridge();
        if (b && typeof b.applyPartial === "function" && res.body.partial) {
          b.applyPartial(res.body.partial, null, null);
        }
        ackVersion();
        applyFoldedProofs();
      });
    }
  });

  // 4. Standing setup checkbox on prose blocks
  document.addEventListener("change", function (ev) {
    var chk = ev.target && ev.target.closest ? ev.target.closest("[data-ms-prose-setup]") : null;
    if (!chk || !shell.contains(chk)) return;
    var pid = chk.getAttribute("data-ms-prose-setup");
    var b = bridge();
    if (pid && b && typeof b.sendStructure === "function") {
      b.sendStructure({ op: "set_prose_setup", prose_id: pid, setup: !!chk.checked });
    }
  });

  // Re-apply folded proof state after initial load and after partial refreshes.
  applyFoldedProofs();
  var observer = new MutationObserver(function () { applyFoldedProofs(); });
  var center = document.getElementById("ms-center");
  if (center) observer.observe(center, { childList: true });
})();
