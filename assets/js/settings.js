(function () {
  var PRESETS = {
    dark: {
      "default": { custom_dark_live: "#60a5fa", custom_dark_success: "#4ade80", custom_dark_warning: "#fbbf24", custom_dark_error: "#f87171", custom_dark_brand: "#e85d26" },
      balmer: { custom_dark_live: "#7c9eff", custom_dark_success: "#00efff", custom_dark_warning: "#c88cff", custom_dark_error: "#ff5c5c", custom_dark_brand: "#00efff" }
    },
    light: {
      "default": { custom_light_live: "#2563eb", custom_light_success: "#15803d", custom_light_warning: "#854d0e", custom_light_error: "#b91c1c", custom_light_brand: "#c2410c" },
      balmer: { custom_light_live: "#2800ff", custom_light_success: "#007585", custom_light_warning: "#6b00bd", custom_light_error: "#cc0000", custom_light_brand: "#007585" }
    }
  };
  var NON_CSS_PREFS = {
    show_full_model_slugs: true, board_group_sources: true, board_preview_default_open: true,
    default_dev_driver: true, default_referee_driver: true, default_dev_effort: true,
    default_referee_effort: true, driver_billing: true, allow_unattended_workers: true, sync_auto_check_secs: true,
    manuscript_char_cap: true,
    sandbox_backend: true, sandbox_on_unavailable: true, sandbox_lab_scripts: true,
    sandbox_pdf_parsers: true, sandbox_pdf_compilers: true, sandbox_checks: true,
    sandbox_extra_ro_mode: true, sandbox_extra_ro_paths: true,
    sandbox_extra_rw_mode: true, sandbox_extra_rw_paths: true
  };

  function normCapPreset(raw) {
    var s = String(raw || "").trim().toLowerCase();
    if (!s || s === "inherit") return "";
    if (s === "0" || s === "unlimited" || s === "none" || s === "off") return "0";
    var c = s.replace(/[,_\s]/g, "");
    var m = /^(\d+)(?:\.(\d+))?([km])?$/.exec(c);
    if (!m) return null;
    if (!m[3]) {
      if (m[2]) return null;
      var plain = Number(m[1]);
      return Number.isSafeInteger(plain) ? String(plain) : null;
    }
    var exp = m[3] === "m" ? 6 : 3, frac = m[2] || "";
    if (frac.length > exp) return null;
    var val = Number(m[1]) * Math.pow(10, exp) + (frac ? Number(frac) * Math.pow(10, exp - frac.length) : 0);
    return Number.isSafeInteger(val) ? String(val) : null;
  }

  function syncCapCtrl(ctrl) {
    if (!ctrl) return true;
    var inp = ctrl.querySelector('[data-cap-input="1"]');
    var norm = normCapPreset(inp ? inp.value : "");
    var valid = norm !== null;
    if (inp) {
      inp.classList.toggle("is-invalid", !valid);
      if (!valid) inp.setAttribute("aria-invalid", "true");
      else inp.removeAttribute("aria-invalid");
    }
    ctrl.querySelectorAll("[data-cap-preset]").forEach(function (b) {
      b.classList.toggle("active", valid && b.getAttribute("data-cap-preset") === norm);
    });
    return valid;
  }

  function parseHexNorm(raw) {
    var s = String(raw || "").trim();
    if (!s) return null;
    if (s.charAt(0) === "#") s = s.slice(1);
    if (/^[0-9a-fA-F]{3}$/.test(s)) s = s[0] + s[0] + s[1] + s[1] + s[2] + s[2];
    return /^[0-9a-fA-F]{6}$/.test(s) ? ("#" + s.toLowerCase()) : null;
  }

  function hexRelLum(hex) {
    var n = parseHexNorm(hex);
    if (!n) return null;
    var ch = [parseInt(n.slice(1, 3), 16) / 255, parseInt(n.slice(3, 5), 16) / 255, parseInt(n.slice(5, 7), 16) / 255];
    for (var i = 0; i < 3; i++) ch[i] = ch[i] <= 0.04045 ? (ch[i] / 12.92) : Math.pow((ch[i] + 0.055) / 1.055, 2.4);
    return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
  }

  function contrastRatio(fgHex, bgHex) {
    var l1 = hexRelLum(fgHex), l2 = hexRelLum(bgHex);
    if (l1 === null || l2 === null) return null;
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  }

  function closestIn(root, target, sel) {
    var hit = target && target.closest ? target.closest(sel) : null;
    return (hit && hit !== root && root.contains(hit)) ? hit : null;
  }

  function serializeFormPairs(form) {
    var params = new URLSearchParams();
    try { new FormData(form).forEach(function (v, k) { if (typeof v === "string") params.append(k, v); }); } catch (_) {}
    return params;
  }

  function snapshotFormMap(form) {
    var map = {};
    if (!form) return map;
    form.querySelectorAll("input, select, textarea").forEach(function (el) {
      if (!el.name || el.type === "hidden" || el.disabled) return;
      if (el.type === "radio") { if (el.checked) map[el.name] = el.value; }
      else if (el.type === "checkbox") map[el.name] = el.checked ? "1" : "0";
      else map[el.name] = el.value;
    });
    return map;
  }

  function restoreFormMap(form, snap) {
    if (!form || !snap) return;
    form.querySelectorAll("input, select, textarea").forEach(function (el) {
      if (!el.name || el.type === "hidden" || el.disabled || !(el.name in snap)) return;
      if (el.type === "radio") el.checked = (el.value === snap[el.name]);
      else if (el.type === "checkbox") el.checked = (snap[el.name] === "1");
      else el.value = snap[el.name];
    });
  }

  function mapsEqual(a, b) {
    var ka = Object.keys(a), kb = Object.keys(b);
    if (ka.length !== kb.length) return false;
    for (var i = 0; i < ka.length; i++) if (a[ka[i]] !== b[ka[i]]) return false;
    return true;
  }

  function postFormJson(url, params) {
    var dom = window.Autocrank.dom;
    if (params instanceof URLSearchParams && !params.get("csrf")) {
      params.set("csrf", dom.csrf());
    }
    return dom.postForm(url, params, { headers: { "Accept": "application/json" } }).then(function (res) {
      return { ok: res.ok, status: res.status, body: res.data, error: res.error, raw: res.text };
    });
  }

  function syncDriverKindFields(root) {
    var sel = root.querySelector('[data-drv-kind-sel="1"]');
    if (!sel) return;
    var k = sel.value;
    root.querySelectorAll("[data-drv-for]").forEach(function (el) {
      var f = el.getAttribute("data-drv-for");
      el.style.display = ((f === "cli" && k === "cli") || (f === "openai_compat" && k === "openai_compat") || (f === "api" && (k === "openai_compat" || k === "anthropic"))) ? "" : "none";
    });
  }

  function refreshCustomContrastWarnings(root) {
    var lowCount = 0, darkLow = 0, lightLow = 0, invalidCount = 0;
    root.querySelectorAll("[data-hex-input]").forEach(function (inp) {
      var key = inp.getAttribute("data-hex-input");
      var bg = inp.getAttribute("data-hex-bg") || "#181b21";
      var pal = inp.getAttribute("data-hex-palette") || "";
      var warn = root.querySelector('[data-hex-warn="' + key + '"]');
      var raw = inp.value.trim();
      var parsedRaw = raw ? parseHexNorm(raw) : null;
      var bad = !!(raw && !parsedRaw);
      if (bad) invalidCount++;
      inp.classList.toggle("is-invalid", bad);
      var val = parsedRaw || parseHexNorm(inp.placeholder);
      var ratio = val ? contrastRatio(val, bg) : null;
      if (warn) {
        if (ratio !== null && ratio < 4.5) {
          lowCount++;
          if (pal === "light") lightLow++; else darkLow++;
          warn.hidden = false;
          warn.textContent = ratio.toFixed(1) + ":1 low";
          warn.setAttribute("title", "Contrast " + ratio.toFixed(2) + ":1 against " + pal + " surface (" + bg + ") is below WCAG AA 4.5:1");
        } else {
          warn.hidden = true;
          warn.textContent = "";
          warn.removeAttribute("title");
        }
      }
    });
    [["dark", darkLow], ["light", lightLow]].forEach(function (pair) {
      var el = root.querySelector('[data-hex-tab-warn="' + pair[0] + '"]');
      if (el) { el.hidden = pair[1] === 0; el.textContent = pair[1] > 0 ? ("(" + pair[1] + ")") : ""; }
    });
    var sum = root.querySelector("#settings-contrast-summary");
    if (sum) {
      sum.hidden = lowCount === 0;
      sum.textContent = lowCount > 0 ? (lowCount + " color(s) below 4.5:1 WCAG AA contrast (still savable, may be harder to read).") : "";
    }
    return { invalidCount: invalidCount, lowCount: lowCount };
  }

  function initSettingsRoot(root, overlayCtx) {
    if (!root || root.dataset.settingsInit === "1") return null;
    root.dataset.settingsInit = "1";
    root.classList.add("is-js");

    var meta = {
      mode: root.getAttribute("data-settings-mode") || "page",
      thread: root.getAttribute("data-settings-thread") || "",
      section: root.getAttribute("data-settings-section") || "appearance",
      scope: root.getAttribute("data-settings-scope") || "global",
      repoOverrides: [],
      inherited: {}
    };
    var metaEl = root.querySelector(".settings-meta-json");
    if (metaEl) { try { var parsed = JSON.parse(metaEl.textContent || "{}"); if (parsed && typeof parsed === "object") meta = parsed; } catch (_) {} }

    var isOverlay = meta.mode === "overlay";
    var activeSection = meta.section || "appearance";
    var activeScope = meta.scope || "global";
    var repoOverrideSet = {};
    (meta.repoOverrides || []).forEach(function (k) { repoOverrideSet[k] = true; });

    var localForm = root.querySelector("#settings-local-form");
    var searchEl = root.querySelector('[data-settings-search="1"]');
    var searchEmpty = root.querySelector('[data-settings-search-empty="1"]');
    var statusEl = root.querySelector('[data-settings-status="1"]');
    var scopeWrap = root.querySelector('[data-settings-scope-wrap="1"]');
    var resetForm = root.querySelector('[data-settings-reset-form="1"]');
    var ovrCountEl = root.querySelector('[data-repo-ovr-count="1"]');
    var customPanel = root.querySelector("#settings-custom-theme");
    var statusTimer = null;

    var sharedForms = {}, sharedInitial = {}, sharedDirty = {};
    root.querySelectorAll("[data-shared-form]").forEach(function (f) {
      var k = f.getAttribute("data-shared-form");
      if (!k) return;
      sharedForms[k] = f;
      sharedInitial[k] = snapshotFormMap(f);
      sharedDirty[k] = false;
    });
    var hasSharedDirty = function () {
      return Object.keys(sharedDirty).some(function (k) { return !!sharedDirty[k]; });
    };
    var isLocalSection = function (s) { return s === "appearance" || s === "drivers" || s === "sandbox"; };
    var INVALID_CAP_MSG = "Invalid char cap (use 0, 700k, 1.5M, or an integer)";

    function findInvalidCapInput(selectorOrContainer) {
      var list = typeof selectorOrContainer === "string"
        ? root.querySelectorAll(selectorOrContainer)
        : (selectorOrContainer ? selectorOrContainer.querySelectorAll('[data-cap-input="1"]') : []);
      for (var i = 0; i < list.length; i++) {
        if (!syncCapCtrl(closestIn(root, list[i], '[data-cap-ctrl="1"]'))) return list[i];
      }
      return null;
    }

    function setStatus(text, tone, autoClearMs) {
      if (!statusEl) return;
      clearTimeout(statusTimer);
      statusEl.className = "settings-save-status" + (tone ? (" is-" + tone) : "");
      statusEl.textContent = text || "";
      if (autoClearMs && text) {
        statusTimer = setTimeout(function () {
          if (hasSharedDirty()) { statusEl.className = "settings-save-status is-dirty"; statusEl.textContent = "Unsaved edits"; }
          else { statusEl.className = "settings-save-status"; statusEl.textContent = ""; }
        }, autoClearMs);
      }
    }

    function refreshSharedDirtyUi(kind) {
      var form = sharedForms[kind];
      if (!form) return;
      var dirty = !mapsEqual(snapshotFormMap(form), sharedInitial[kind]);
      sharedDirty[kind] = dirty;
      var footer = root.querySelector('[data-shared-footer="' + kind + '"]');
      var discardBtn = root.querySelector('[data-settings-discard="' + kind + '"]');
      if (footer) footer.classList.toggle("is-dirty", dirty);
      if (discardBtn) discardBtn.hidden = !dirty;
      if (hasSharedDirty()) setStatus("Unsaved edits", "dirty", 0);
      else if (statusEl && statusEl.classList.contains("is-dirty")) setStatus("", "", 0);
    }

    function updateScopeUi() {
      var local = isLocalSection(activeSection);
      var count = Object.keys(repoOverrideSet).length;
      if (scopeWrap) scopeWrap.hidden = !local;
      if (ovrCountEl) { ovrCountEl.hidden = count === 0; ovrCountEl.textContent = count > 0 ? ("(" + count + ")") : ""; }
      if (resetForm) resetForm.hidden = !(local && activeScope === "repo" && count > 0);
      var keyHasOverride = function (key) {
        return !!repoOverrideSet[key] || (key === "theme" && !!repoOverrideSet.custom_theme);
      };
      root.querySelectorAll("[data-ovr-dot]").forEach(function (dot) {
        var key = dot.getAttribute("data-ovr-dot");
        dot.hidden = !(activeScope === "repo" && keyHasOverride(key));
      });
      root.querySelectorAll("[data-shadow-cue]").forEach(function (cue) {
        var key = cue.getAttribute("data-shadow-cue");
        cue.hidden = !(activeScope === "global" && keyHasOverride(key));
      });
      var advBadge = root.querySelector('[data-sandbox-adv-ovr="1"]');
      if (advBadge) {
        var advKeys = ["sandbox_lab_scripts", "sandbox_pdf_compilers", "sandbox_checks", "sandbox_pdf_parsers", "sandbox_extra_rw_paths", "sandbox_on_unavailable"];
        var advCnt = advKeys.filter(function (k) { return !!repoOverrideSet[k]; }).length;
        advBadge.hidden = !(activeScope === "repo" && advCnt > 0);
        advBadge.textContent = advCnt > 0 ? ("(" + advCnt + " overridden)") : "";
      }
    }

    function syncScopeLinkHrefs() {
      var tEnc = encodeURIComponent(meta.thread || ""), sEnc = encodeURIComponent(activeSection), scEnc = encodeURIComponent(activeScope);
      root.querySelectorAll("[data-settings-scope]").forEach(function (a) {
        a.setAttribute("href", "/settings?t=" + tEnc + "&section=" + sEnc + "&scope=" + encodeURIComponent(a.getAttribute("data-settings-scope")));
      });
      var fullLink = root.querySelector('[data-settings-full-link="1"]');
      if (fullLink) fullLink.setAttribute("href", "/settings?t=" + tEnc + "&section=" + sEnc + "&scope=" + scEnc);
      root.querySelectorAll('[data-sync-section="1"]').forEach(function (inp) { inp.value = activeSection; });
    }

    function updateUrls() {
      syncScopeLinkHrefs();
      var tEnc = encodeURIComponent(meta.thread || ""), sEnc = encodeURIComponent(activeSection), scEnc = encodeURIComponent(activeScope);
      if (!isOverlay && typeof history.replaceState === "function") {
        try { history.replaceState(null, "", "/settings?t=" + tEnc + "&section=" + sEnc + "&scope=" + scEnc); } catch (_) {}
      }
    }

    function applySearch(rawQuery) {
      var q = String(rawQuery || "").trim().toLowerCase();
      var panels = root.querySelectorAll("[data-settings-panel]");
      if (!q) {
        panels.forEach(function (p) {
          p.classList.remove("is-search-match");
          p.hidden = (p.getAttribute("data-settings-panel") !== activeSection);
          p.querySelectorAll("[data-search-item],[data-search-group]").forEach(function (el) {
            el.hidden = false;
            if (el.tagName === "DETAILS" && el.dataset.preSearchOpen !== undefined) {
              el.open = (el.dataset.preSearchOpen === "1");
              delete el.dataset.preSearchOpen;
            }
          });
        });
        if (searchEmpty) searchEmpty.hidden = true;
        return;
      }
      var tokens = q.split(/\s+/).filter(Boolean), totalHits = 0;
      panels.forEach(function (p) {
        var panelHits = 0, label = (p.getAttribute("data-panel-label") || "").toLowerCase();
        p.querySelectorAll("[data-search-item]").forEach(function (it) {
          var hay = ((it.getAttribute("data-search-terms") || "") + " " + (it.textContent || "") + " " + label).toLowerCase();
          var matched = tokens.every(function (tok) { return hay.indexOf(tok) !== -1; });
          it.hidden = !matched;
          if (matched) panelHits++;
        });
        p.querySelectorAll("[data-search-group]").forEach(function (g) {
          if (g.hasAttribute("data-search-item")) return;
          var anyVis = Array.prototype.some.call(g.querySelectorAll("[data-search-item]"), function (it) { return !it.hidden; });
          g.hidden = !anyVis;
          if (g.tagName === "DETAILS") {
            if (g.dataset.preSearchOpen === undefined) g.dataset.preSearchOpen = g.open ? "1" : "0";
            g.open = anyVis;
          }
        });
        p.hidden = (panelHits === 0);
        p.classList.toggle("is-search-match", panelHits > 0);
        totalHits += panelHits;
      });
      if (searchEmpty) searchEmpty.hidden = (totalHits > 0);
    }

    function setSection(sec) {
      activeSection = sec;
      root.setAttribute("data-settings-section", sec);
      if (searchEl && searchEl.value) searchEl.value = "";
      applySearch("");
      root.querySelectorAll("[data-settings-tab]").forEach(function (a) {
        var on = a.getAttribute("data-settings-tab") === sec;
        a.classList.toggle("active", on);
        a.setAttribute("aria-selected", on ? "true" : "false");
      });
      updateScopeUi();
      updateUrls();
      var mainEl = root.querySelector('[data-settings-main="1"]');
      if (mainEl) mainEl.scrollTop = 0;
    }

    function readLocalVal(name) {
      var r = root.querySelector('input[type="radio"][name="' + name + '"][form="settings-local-form"]:checked');
      if (r) return r.value;
      var s = root.querySelector('select[name="' + name + '"][form="settings-local-form"]');
      return s ? s.value : "";
    }

    function collectOptimisticCustomTheme() {
      var inh = (meta.inherited && meta.inherited.custom_theme) || {}, res = { light: {}, dark: {} };
      ["light", "dark"].forEach(function (pal) {
        var inhPal = inh[pal] || {};
        ["live", "success", "warning", "error", "brand"].forEach(function (hue) {
          var inp = root.querySelector('[data-hex-input="custom_' + pal + '_' + hue + '"]');
          var norm = inp ? (parseHexNorm(inp.value) || parseHexNorm(inp.placeholder)) : null;
          res[pal][hue] = norm || inhPal[hue] || "";
        });
      });
      return res;
    }

    function applyOptimisticAppearance(changedName) {
      if (typeof window.Autocrank.applyAppearance !== "function") return;
      var inh = meta.inherited || {}, patch = {};
      var wins = function (k) {
        if (activeScope === "repo") return true;
        return (k === "theme" || k === "custom_theme") ? (!repoOverrideSet.theme && !repoOverrideSet.custom_theme) : !repoOverrideSet[k];
      };
      if ((changedName === "theme" || changedName.indexOf("custom_") === 0) && wins("theme")) {
        var rt = readLocalVal("theme");
        var effT = (!rt || rt === "inherit") ? (inh.theme || "default") : rt;
        patch.theme = effT;
        patch.custom_theme = effT === "custom" ? collectOptimisticCustomTheme() : null;
      }
      [["color_scheme", "system"], ["preview_width", "wide"], ["editor_default", "auto"]].forEach(function (spec) {
        if (changedName === spec[0] && wins(spec[0])) {
          var rv = readLocalVal(spec[0]);
          patch[spec[0]] = (!rv || rv === "inherit") ? (inh[spec[0]] || spec[1]) : rv;
        }
      });
      if (Object.keys(patch).length > 0) window.Autocrank.applyAppearance(patch);
    }

    var sandboxTouchedInput = localForm && localForm.querySelector('[data-sandbox-touched="1"]');
    var markSandboxTouchedIfNeeded = function (el) {
      if (!sandboxTouchedInput || !el) return;
      if (closestIn(root, el, '[data-settings-panel="sandbox"]')) {
        sandboxTouchedInput.value = "1";
      }
    };
    var saveTimer = null, savePending = false, saveInFlight = false, saveQueued = false, saveWaiters = [], pendingNeedsRefresh = false;
    function resolveSaveWaiters() {
      var list = saveWaiters;
      saveWaiters = [];
      list.forEach(function (fn) { try { fn(); } catch (_) {} });
    }
    function flushLocalSave() {
      if (!localForm) return Promise.resolve();
      if (refreshCustomContrastWarnings(root).invalidCount > 0) { setStatus("Invalid hex (use #rrggbb)", "error", 0); return Promise.resolve(); }
      if (findInvalidCapInput('[data-cap-input="1"][form="settings-local-form"]')) { setStatus(INVALID_CAP_MSG, "error", 0); return Promise.resolve(); }
      if (saveInFlight) {
        saveQueued = true;
        return new Promise(function (resolve) { saveWaiters.push(resolve); });
      }
      saveInFlight = true;
      saveQueued = false;
      setStatus("Saving...", "", 0);
      return postFormJson(localForm.getAttribute("action") || "/settings/local", serializeFormPairs(localForm))
        .then(function (res) {
          saveInFlight = false;
          if (res.ok && res.body && res.body.ok) {
            if (res.body.effective && typeof window.Autocrank.applyAppearance === "function") window.Autocrank.applyAppearance(res.body.effective);
            var wasSandboxSave = (activeSection === "sandbox") || (sandboxTouchedInput && sandboxTouchedInput.value === "1");
            if (sandboxTouchedInput) sandboxTouchedInput.value = "0";
            if (wasSandboxSave) {
              var legNote = root.querySelector('[data-sandbox-legacy-note="1"]');
              if (legNote) legNote.hidden = true;
            }
            if (pendingNeedsRefresh && overlayCtx) overlayCtx.needsPageRefresh = true;
            pendingNeedsRefresh = false;
            repoOverrideSet = {};
            (res.body.overridden_keys || []).forEach(function (k) { repoOverrideSet[k] = true; });
            updateScopeUi();
            setStatus(activeScope === "repo" ? "Saved to repo" : "Saved", "saved", 1800);
          } else {
            pendingNeedsRefresh = false;
            setStatus(res.error || (res.body && res.body.error) || ("Save failed (HTTP " + res.status + ")"), "error", 0);
          }
          if (saveQueued) { saveQueued = false; return flushLocalSave(); }
          resolveSaveWaiters();
        })
        .catch(function (err) {
          saveInFlight = false;
          pendingNeedsRefresh = false;
          setStatus("Save failed: " + (err && err.message ? err.message : String(err)), "error", 0);
          if (saveQueued) { saveQueued = false; return flushLocalSave(); }
          resolveSaveWaiters();
        });
    }
    var flushIfPending = function (forNavigation) {
      if (saveTimer || savePending) {
        clearTimeout(saveTimer);
        saveTimer = null;
        savePending = false;
        return flushLocalSave();
      }
      if (saveInFlight && (forNavigation || pendingNeedsRefresh || (overlayCtx && overlayCtx.needsPageRefresh))) {
        return new Promise(function (resolve) { saveWaiters.push(resolve); });
      }
      return null;
    };
    var queueLocalSave = function (ms) {
      clearTimeout(saveTimer);
      saveTimer = null;
      if (!ms) { savePending = false; flushLocalSave(); }
      else { savePending = true; saveTimer = setTimeout(function () { saveTimer = null; savePending = false; flushLocalSave(); }, ms); }
    };
    var syncSandboxPathBoxes = function () {
      [["ro", "sandbox_extra_ro_mode"], ["rw", "sandbox_extra_rw_mode"]].forEach(function (pair) {
        var mode = readLocalVal(pair[1]);
        var isCustom = mode === "custom";
        var wrap = root.querySelector('[data-sandbox-paths-wrap="' + pair[0] + '"]');
        var inh = root.querySelector('[data-sandbox-paths-inherited="' + pair[0] + '"]');
        if (wrap) wrap.hidden = !isCustom;
        if (inh) inh.hidden = isCustom;
      });
    };

    function reloadCurrentView(nextScope, nextSection, flashText) {
      var sec = nextSection || activeSection, sc = nextScope || activeScope;
      if (isOverlay && overlayCtx && typeof overlayCtx.reload === "function") {
        overlayCtx.reload(meta.thread, sec, sc, flashText);
      } else {
        Object.keys(sharedDirty).forEach(function (k) { sharedDirty[k] = false; });
        var url = "/settings?t=" + encodeURIComponent(meta.thread || "") + "&section=" + encodeURIComponent(sec) + "&scope=" + encodeURIComponent(sc);
        if (flashText) url += "&msg=" + encodeURIComponent(flashText);
        location.assign(url);
      }
    }

    function setHexTab(pal) {
      if (!customPanel) return;
      customPanel.setAttribute("data-active-palette", pal);
      customPanel.querySelectorAll("[data-hex-tab]").forEach(function (b) { b.classList.toggle("active", b.getAttribute("data-hex-tab") === pal); });
      customPanel.querySelectorAll("[data-hex-pane]").forEach(function (p) { p.hidden = (p.getAttribute("data-hex-pane") !== pal); });
    }

    root.addEventListener("click", function (ev) {
      var el;
      if ((el = closestIn(root, ev.target, "[data-settings-tab]"))) {
        if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
        ev.preventDefault();
        setSection(el.getAttribute("data-settings-tab"));
      } else if ((el = closestIn(root, ev.target, "a[data-settings-scope]"))) {
        if (ev.metaKey || ev.ctrlKey || ev.shiftKey || ev.altKey) return;
        ev.preventDefault();
        var nextSc = el.getAttribute("data-settings-scope");
        if (nextSc === activeScope) return;
        if (hasSharedDirty() && !window.confirm("You have unsaved edits to Workspace or Active thread. Discard them and switch scope?")) return;
        var swPending = flushIfPending(true);
        if (swPending && typeof swPending.then === "function") {
          swPending.then(function () { reloadCurrentView(nextSc, activeSection, ""); });
        } else {
          reloadCurrentView(nextSc, activeSection, "");
        }
      } else if (closestIn(root, ev.target, '[data-settings-close="1"]')) {
        ev.preventDefault();
        if (overlayCtx && typeof overlayCtx.requestClose === "function") overlayCtx.requestClose();
      } else if ((el = closestIn(root, ev.target, "[data-hex-tab]"))) {
        ev.preventDefault();
        setHexTab(el.getAttribute("data-hex-tab"));
      } else if ((el = closestIn(root, ev.target, "[data-hex-preset]"))) {
        ev.preventDefault();
        var pal = (customPanel && customPanel.getAttribute("data-active-palette")) || "dark";
        var p = PRESETS[pal] && PRESETS[pal][el.getAttribute("data-hex-preset")];
        if (p) {
          Object.keys(p).forEach(function (k) {
            var inp = root.querySelector('[data-hex-input="' + k + '"]'), sw = root.querySelector('[data-hex-swatch="' + k + '"]');
            if (inp) inp.value = p[k];
            if (sw) sw.value = p[k];
          });
          refreshCustomContrastWarnings(root);
          applyOptimisticAppearance("custom_preset");
          queueLocalSave(0);
        }
      } else if (closestIn(root, ev.target, '[data-hex-clear="1"]')) {
        ev.preventDefault();
        var palC = (customPanel && customPanel.getAttribute("data-active-palette")) || "dark";
        root.querySelectorAll('[data-hex-input][data-hex-palette="' + palC + '"]').forEach(function (inp) {
          inp.value = "";
          var sw = root.querySelector('[data-hex-swatch="' + inp.getAttribute("data-hex-input") + '"]');
          var fb = parseHexNorm(inp.placeholder);
          if (sw && fb) sw.value = fb;
        });
        refreshCustomContrastWarnings(root);
        applyOptimisticAppearance("custom_clear");
        queueLocalSave(0);
      } else if ((el = closestIn(root, ev.target, "[data-cap-preset]"))) {
        ev.preventDefault();
        var capCtrl = closestIn(root, el, '[data-cap-ctrl="1"]');
        var capInp = capCtrl && capCtrl.querySelector('[data-cap-input="1"]');
        if (capInp) {
          capInp.value = el.getAttribute("data-cap-preset") || "";
          syncCapCtrl(capCtrl);
          if (capInp.getAttribute("form") === "settings-local-form") {
            if (overlayCtx) overlayCtx.needsPageRefresh = true;
            queueLocalSave(0);
          } else {
            var capSf = closestIn(root, capInp, "[data-shared-form]");
            if (capSf) refreshSharedDirtyUi(capSf.getAttribute("data-shared-form"));
          }
        }
      } else if ((el = closestIn(root, ev.target, "[data-settings-discard]"))) {
        ev.preventDefault();
        var dk = el.getAttribute("data-settings-discard");
        restoreFormMap(sharedForms[dk], sharedInitial[dk]);
        if (sharedForms[dk]) sharedForms[dk].querySelectorAll('[data-cap-ctrl="1"]').forEach(syncCapCtrl);
        refreshSharedDirtyUi(dk);
      } else if ((el = closestIn(root, ev.target, '[data-drv-edit="1"]'))) {
        ev.preventDefault();
        var drvDetails = root.querySelector(".settings-drv-details");
        var drvForm = drvDetails && drvDetails.querySelector(".settings-drv-form");
        if (drvDetails && drvForm) {
          drvDetails.open = true;
          var setField = function (name, val) {
            var f = drvForm.querySelector('[name="' + name + '"]');
            if (f) f.value = val || "";
          };
          setField("name", el.getAttribute("data-drv-name"));
          setField("kind", el.getAttribute("data-drv-kind") || "openai_compat");
          setField("cmd", el.getAttribute("data-drv-cmd"));
          setField("base_url", el.getAttribute("data-drv-base-url"));
          setField("model", el.getAttribute("data-drv-model"));
          setField("api_key_env", el.getAttribute("data-drv-api-key-env"));
          setField("model_family", el.getAttribute("data-drv-model-family"));
          syncDriverKindFields(root);
          drvDetails.scrollIntoView({ block: "nearest" });
          var focusField = drvForm.querySelector('[name="name"]');
          if (focusField) focusField.focus();
        }
      } else if ((el = closestIn(root, ev.target, '[data-copy-flake="1"]'))) {
        ev.preventDefault();
        var pre = root.querySelector('[data-flake-preview="1"]');
        if (pre && typeof window.Autocrank.copyText === "function") window.Autocrank.copyText(el, pre.textContent || "", "Copied", 1500);
      }
    });

    root.addEventListener("input", function (ev) {
      var t = ev.target;
      if (!t) return;
      if (t === searchEl) { applySearch(t.value); return; }
      if (t.hasAttribute("data-hex-swatch")) {
        var key = t.getAttribute("data-hex-swatch");
        var inp = root.querySelector('[data-hex-input="' + key + '"]');
        if (inp) inp.value = t.value;
        refreshCustomContrastWarnings(root);
        applyOptimisticAppearance(key);
        queueLocalSave(160);
        return;
      }
      if (t.hasAttribute("data-hex-input")) {
        var k2 = t.getAttribute("data-hex-input");
        var sw = root.querySelector('[data-hex-swatch="' + k2 + '"]'), norm = parseHexNorm(t.value);
        if (sw && norm) sw.value = norm;
        if (refreshCustomContrastWarnings(root).invalidCount === 0) { applyOptimisticAppearance(k2); queueLocalSave(220); }
        else { clearTimeout(saveTimer); saveTimer = null; savePending = false; setStatus("Invalid hex (use #rrggbb)", "error", 0); }
        return;
      }
      if (t.hasAttribute("data-cap-input")) {
        var capValid = syncCapCtrl(closestIn(root, t, '[data-cap-ctrl="1"]'));
        if (t.getAttribute("form") === "settings-local-form") {
          if (capValid) {
            pendingNeedsRefresh = true;
            queueLocalSave(380);
          } else {
            clearTimeout(saveTimer);
            saveTimer = null;
            savePending = false;
            setStatus(INVALID_CAP_MSG, "error", 0);
          }
          return;
        }
      }
      if (t.hasAttribute("data-sandbox-paths-input")) {
        markSandboxTouchedIfNeeded(t);
        pendingNeedsRefresh = true;
        queueLocalSave(450);
        return;
      }
      var sf = closestIn(root, t, "[data-shared-form]");
      if (sf) refreshSharedDirtyUi(sf.getAttribute("data-shared-form"));
    });

    root.addEventListener("change", function (ev) {
      var t = ev.target;
      if (!t) return;
      if (t.hasAttribute("data-drv-kind-sel")) { syncDriverKindFields(root); return; }
      if (t.getAttribute("form") === "settings-local-form" && t.name) {
        if (t.hasAttribute("data-sandbox-paths-input")) {
          if (saveTimer || savePending) {
            markSandboxTouchedIfNeeded(t);
            flushIfPending();
          }
          return;
        }
        if (t.hasAttribute("data-cap-input")) {
          if (!syncCapCtrl(closestIn(root, t, '[data-cap-ctrl="1"]'))) {
            clearTimeout(saveTimer);
            saveTimer = null;
            savePending = false;
            setStatus(INVALID_CAP_MSG, "error", 0);
            return;
          }
        }
        markSandboxTouchedIfNeeded(t);
        if (t.name === "theme" && customPanel) customPanel.style.display = readLocalVal("theme") === "custom" ? "" : "none";
        if (t.name === "driver_billing") {
          var rawVal = readLocalVal("driver_billing");
          var grp = t.closest ? t.closest("[data-inherited-billing]") : null;
          var effBilling = rawVal === "inherit" ? ((grp && grp.getAttribute("data-inherited-billing")) || "quota_only") : (rawVal || "quota_only");
          var isQuota = effBilling !== "allow_api_key";
          root.querySelectorAll('.settings-list-row[data-metered-http="1"]').forEach(function (row) {
            var stEl = row.querySelector('[data-drv-status="1"]');
            var lblEl = row.querySelector('[data-drv-status-lbl="1"]');
            var dotEl = stEl ? stEl.querySelector(".rr-dot") : null;
            if (!stEl || !lblEl) return;
            var rawSt = row.getAttribute("data-raw-status") || "";
            var rawTone = row.getAttribute("data-raw-tone") || "muted";
            var nextTone = isQuota ? "warning" : rawTone;
            var nextLbl = isQuota ? "blocked (subscriptions only)" : rawSt;
            var nextTip = isQuota
              ? (rawSt === "ready"
                ? "Blocked while API billing guard is set to Subscriptions only"
                : "Blocked while API billing guard is set to Subscriptions only (currently: " + rawSt + ")")
              : rawSt;
            stEl.className = "rr-status-inline " + nextTone;
            stEl.setAttribute("title", nextTip);
            if (dotEl) dotEl.className = "rr-dot " + nextTone;
            lblEl.textContent = nextLbl;
          });
        }
        if (t.name === "sandbox_extra_ro_mode" || t.name === "sandbox_extra_rw_mode") syncSandboxPathBoxes();
        if (NON_CSS_PREFS[t.name]) pendingNeedsRefresh = true;
        applyOptimisticAppearance(t.name);
        queueLocalSave(0);
        return;
      }
      if (t.hasAttribute("data-cap-input")) syncCapCtrl(closestIn(root, t, '[data-cap-ctrl="1"]'));
      var sf = closestIn(root, t, "[data-shared-form]");
      if (sf) refreshSharedDirtyUi(sf.getAttribute("data-shared-form"));
    });

    root.addEventListener("submit", function (ev) {
      var form = ev.target;
      if (!form || !root.contains(form)) return;
      ev.preventDefault();
      if (form.id === "settings-local-form") { queueLocalSave(0); return; }
      if (form.hasAttribute("data-settings-reset-form")) {
        if (hasSharedDirty() && !window.confirm("You have unsaved edits to Workspace, Active thread, or Manuscript formatting. Discard them and clear repo overrides?")) return;
        setStatus("Clearing...", "", 0);
        postFormJson(form.getAttribute("action") || "/settings/local", serializeFormPairs(form)).then(function (res) {
          if (res.ok && res.body && res.body.ok) {
            if (res.body.effective && typeof window.Autocrank.applyAppearance === "function") window.Autocrank.applyAppearance(res.body.effective);
            if (overlayCtx) overlayCtx.needsPageRefresh = true;
            reloadCurrentView("repo", activeSection, "Cleared overrides");
          } else setStatus(res.error || (res.body && res.body.error) || "Failed to clear overrides", "error", 0);
        }).catch(function (e) { setStatus("Clear failed: " + (e.message || String(e)), "error", 0); });
        return;
      }
      if (form.hasAttribute("data-shared-form")) {
        var badCap = findInvalidCapInput(form);
        if (badCap) {
          setStatus(INVALID_CAP_MSG, "error", 0);
          badCap.focus();
          return;
        }
        var kind = form.getAttribute("data-shared-form");
        setStatus("Saving...", "", 0);
        postFormJson(form.getAttribute("action"), serializeFormPairs(form)).then(function (res) {
          if (res.ok && res.body && res.body.ok) {
            sharedInitial[kind] = snapshotFormMap(form);
            refreshSharedDirtyUi(kind);
            if (res.body.effective && typeof window.Autocrank.applyAppearance === "function") window.Autocrank.applyAppearance(res.body.effective);
            if (overlayCtx) overlayCtx.needsPageRefresh = true;
            setStatus(res.body.message || "Saved", "saved", 2200);
          } else setStatus(res.error || (res.body && res.body.error) || ("Save failed (HTTP " + res.status + ")"), "error", 0);
        }).catch(function (e) { setStatus("Save failed: " + (e.message || String(e)), "error", 0); });
        return;
      }
      if (form.hasAttribute("data-settings-ajax-form")) {
        if (hasSharedDirty() && !window.confirm("You have unsaved edits to Workspace or Active thread. Continue and refresh this panel?")) return;
        setStatus("Saving...", "", 0);
        postFormJson(form.getAttribute("action"), serializeFormPairs(form)).then(function (res) {
          if (res.ok && res.body && res.body.ok) {
            if (overlayCtx) overlayCtx.needsPageRefresh = true;
            reloadCurrentView(activeScope, activeSection, res.body.message || "Saved");
          } else setStatus(res.error || (res.body && res.body.error) || ("Save failed (HTTP " + res.status + ")"), "error", 0);
        }).catch(function (e) { setStatus("Save failed: " + (e.message || String(e)), "error", 0); });
      }
    });

    root.addEventListener("keydown", function (ev) {
      if ((ev.ctrlKey || ev.metaKey) && ev.key && ev.key.toLowerCase() === "s") {
        ev.preventDefault();
        if (isLocalSection(activeSection)) {
          queueLocalSave(0);
        } else {
          var panel = root.querySelector('[data-settings-panel="' + activeSection + '"]');
          var activeForm = closestIn(root, document.activeElement, "[data-shared-form]");
          var targetForm = null;
          if (activeForm && panel && panel.contains(activeForm) && sharedDirty[activeForm.getAttribute("data-shared-form")]) {
            targetForm = activeForm;
          } else if (panel) {
            var pForms = panel.querySelectorAll("[data-shared-form]");
            for (var fi = 0; fi < pForms.length; fi++) {
              if (sharedDirty[pForms[fi].getAttribute("data-shared-form")]) { targetForm = pForms[fi]; break; }
            }
          }
          if (targetForm) targetForm.requestSubmit();
        }
      } else if (ev.key === "/" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !window.Autocrank.dom.isTypingInput(ev.target)) {
        if (searchEl) { ev.preventDefault(); searchEl.focus(); searchEl.select(); }
      } else if (ev.key === "Escape") {
        if (searchEl && searchEl.value) {
          ev.preventDefault(); ev.stopPropagation();
          searchEl.value = ""; applySearch(""); searchEl.blur();
        } else if (isOverlay && overlayCtx && typeof overlayCtx.requestClose === "function") {
          ev.preventDefault(); ev.stopPropagation();
          overlayCtx.requestClose();
        }
      }
    });

    syncDriverKindFields(root);
    syncSandboxPathBoxes();
    refreshCustomContrastWarnings(root);
    updateScopeUi();
    syncScopeLinkHrefs();

    return {
      hasSharedDirty: hasSharedDirty,
      flushPendingSave: flushIfPending,
      clearSearchIfActive: function () {
        if (searchEl && searchEl.value) { searchEl.value = ""; applySearch(""); searchEl.blur(); return true; }
        return false;
      },
      focusSearch: function () { if (searchEl) { searchEl.focus(); searchEl.select(); } },
      setFlash: function (msg) { if (msg) setStatus(msg, "saved", 2000); }
    };
  }

  var pageController = null, activeOverlayCtrl = null, overlayState = { needsPageRefresh: false }, overlayFetchSeq = 0;

  document.addEventListener("DOMContentLoaded", function () {
    var pageRoot = document.querySelector('.app-frame [data-settings-root="1"]');
    if (pageRoot) {
      pageController = initSettingsRoot(pageRoot, null);
      document.addEventListener("keydown", function (ev) {
        if (ev.key === "/" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !window.Autocrank.dom.isTypingInput(ev.target) && !document.querySelector("dialog[open]")) {
          ev.preventDefault();
          if (pageController) pageController.focusSearch();
        }
      });
    }
  });

  function resolveOverlayThread(anchorEl, opts) {
    if (opts && opts.thread) return opts.thread;
    if (anchorEl && anchorEl.getAttribute) {
      try { var qT = new URL(anchorEl.getAttribute("href") || "", location.origin).searchParams.get("t"); if (qT) return qT; } catch (_) {}
    }
    var sel = document.querySelector(".topbar select");
    return (sel && sel.value) || "";
  }

  function bindDialogShellOnce(dlg) {
    if (dlg.dataset.settingsDlgBound === "1") return;
    dlg.dataset.settingsDlgBound = "1";
    var backdropDown = false;
    function requestClose() {
      if (!dlg.open) return;
      if (activeOverlayCtrl && activeOverlayCtrl.clearSearchIfActive()) return;
      if (activeOverlayCtrl && activeOverlayCtrl.hasSharedDirty() && !window.confirm("You have unsaved edits to Workspace or Active thread. Discard them and close Settings?")) return;
      var finishClose = function () { if (dlg.open) dlg.close(); };
      var closePending = (activeOverlayCtrl && typeof activeOverlayCtrl.flushPendingSave === "function")
        ? activeOverlayCtrl.flushPendingSave(false)
        : null;
      if (closePending && typeof closePending.then === "function") {
        closePending.then(finishClose, finishClose);
      } else {
        finishClose();
      }
    }
    document.addEventListener("keydown", function (ev) {
      if (!dlg.open || ev.key !== "Escape" || ev.defaultPrevented || ev.isComposing) return;
      var targetDlg = ev.target && ev.target.closest && ev.target.closest("dialog[open]");
      if (targetDlg && targetDlg !== dlg) return;
      if (!targetDlg) {
        var openDlgs = document.querySelectorAll("dialog[open]");
        if (openDlgs.length > 1 && openDlgs[openDlgs.length - 1] !== dlg) return;
      }
      ev.preventDefault();
      ev.stopPropagation();
      requestClose();
    });
    dlg.addEventListener("cancel", function (ev) { ev.preventDefault(); requestClose(); });
    dlg.addEventListener("pointerdown", function (ev) { backdropDown = (ev.target === dlg); });
    dlg.addEventListener("click", function (ev) { var ok = backdropDown && ev.target === dlg; backdropDown = false; if (ok) requestClose(); });
    dlg.addEventListener("close", function () {
      var shouldRefresh = !!(overlayState.needsPageRefresh || window.Autocrank.pendingReload);
      overlayState.needsPageRefresh = false;
      activeOverlayCtrl = null;
      dlg.innerHTML = "";
      document.querySelectorAll('[data-settings-trigger="1"]').forEach(function (a) { a.classList.remove("active"); });
      if (shouldRefresh) {
        window.Autocrank.pendingReload = false;
        if (window.Autocrank.dirty) { var b = document.getElementById("sync-banner"); if (b) b.classList.add("visible"); }
        else if (typeof reloadPreservingScroll === "function") reloadPreservingScroll();
        else location.reload();
        return;
      }
      if (window.Autocrank.board && typeof window.Autocrank.board.flushPendingBoardReload === "function") {
        window.Autocrank.board.flushPendingBoardReload();
      }
    });
    dlg.__autocrankRequestClose = requestClose;
  }

  function loadOverlayInto(dlg, thread, section, scope, flashText) {
    var seq = ++overlayFetchSeq;
    var url = "/settings/overlay?t=" + encodeURIComponent(thread || "") + "&section=" + encodeURIComponent(section || "appearance") + "&scope=" + encodeURIComponent(scope || "global");
    if (!dlg.innerHTML.trim()) dlg.innerHTML = '<div class="settings-dialog-loading">Loading settings...</div>';
    if (!dlg.open && typeof dlg.showModal === "function") dlg.showModal();
    fetch(url, { cache: "no-store", headers: { "X-Requested-With": "autocrank-overlay" } })
      .then(function (resp) { return resp.text().then(function (html) { return { ok: resp.ok, status: resp.status, html: html }; }); })
      .then(function (res) {
        if (seq !== overlayFetchSeq || !dlg.open) return;
        if (!res.ok) {
          dlg.innerHTML = '<div class="settings-dialog-loading">Could not load Settings (HTTP ' + res.status + '): ' + (res.html || "").replace(/</g, "&lt;") + '</div>';
          return;
        }
        dlg.innerHTML = res.html;
        var root = dlg.querySelector('[data-settings-root="1"]');
        if (root) {
          activeOverlayCtrl = initSettingsRoot(root, {
            get needsPageRefresh() { return overlayState.needsPageRefresh; },
            set needsPageRefresh(v) { overlayState.needsPageRefresh = !!v; },
            requestClose: dlg.__autocrankRequestClose,
            reload: function (t, sec, sc, msg) { loadOverlayInto(dlg, t, sec, sc, msg); }
          });
          if (activeOverlayCtrl && flashText) activeOverlayCtrl.setFlash(flashText);
        }
      })
      .catch(function (err) {
        if (seq !== overlayFetchSeq || !dlg.open) return;
        dlg.innerHTML = '<div class="settings-dialog-loading">Could not load Settings: ' + String(err && err.message ? err.message : err).replace(/</g, "&lt;") + '</div>';
      });
  }

  window.addEventListener("beforeunload", function (ev) {
    if ((pageController && pageController.hasSharedDirty()) || (activeOverlayCtrl && activeOverlayCtrl.hasSharedDirty())) {
      ev.preventDefault(); ev.returnValue = "";
    }
  });

  function resolveOverlayParam(anchorEl, key) {
    if (!anchorEl || !anchorEl.getAttribute) return "";
    try { return new URL(anchorEl.getAttribute("href") || "", location.origin).searchParams.get(key) || ""; } catch (_) { return ""; }
  }

  window.Autocrank.openSettingsOverlay = function (anchorEl, opts) {
    if (document.querySelector('.app-frame [data-settings-root="1"]')) return;
    var dlg = document.getElementById("settings-dialog");
    if (!dlg || typeof dlg.showModal !== "function") {
      if (anchorEl && anchorEl.href) location.assign(anchorEl.href);
      return;
    }
    bindDialogShellOnce(dlg);
    overlayState.needsPageRefresh = false;
    document.querySelectorAll('[data-settings-trigger="1"]').forEach(function (a) { a.classList.add("active"); });
    var sec = (opts && opts.section) || (anchorEl && anchorEl.getAttribute("data-settings-open")) || resolveOverlayParam(anchorEl, "section") || "appearance";
    var sc = (opts && opts.scope) || resolveOverlayParam(anchorEl, "scope") || "global";
    loadOverlayInto(dlg, resolveOverlayThread(anchorEl, opts), sec, sc, "");
  };
})();
