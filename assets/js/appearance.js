(function () {
  var DEFAULT_LIGHT = {
    live: "#2563eb",
    success: "#15803d",
    warning: "#854d0e",
    error: "#b91c1c",
    brand: "#c2410c"
  };
  var DEFAULT_DARK = {
    live: "#60a5fa",
    success: "#4ade80",
    warning: "#fbbf24",
    error: "#f87171",
    brand: "#e85d26"
  };

  function normHex(raw, fallback) {
    var s = typeof raw === "string" ? raw.trim() : "";
    if (!s) return fallback;
    if (s.charAt(0) === "#") s = s.slice(1);
    if (/^[0-9a-f]{3}$/i.test(s)) {
      s = s[0] + s[0] + s[1] + s[1] + s[2] + s[2];
    }
    return /^[0-9a-f]{6}$/i.test(s) ? ("#" + s.toLowerCase()) : fallback;
  }

  function resolvePalette(src, fallback) {
    var p = (src && typeof src === "object") ? src : {};
    return {
      live: normHex(p.live, fallback.live),
      success: normHex(p.success, fallback.success),
      warning: normHex(p.warning, fallback.warning),
      error: normHex(p.error, fallback.error),
      brand: normHex(p.brand, fallback.brand)
    };
  }

  var LIGHT_REF_BG = "#f7f8fa";
  var DARK_REF_BG = "#181b21";

  function parseRgb(hex) {
    var h = normHex(hex, "");
    if (!h) return null;
    return [
      parseInt(h.slice(1, 3), 16),
      parseInt(h.slice(3, 5), 16),
      parseInt(h.slice(5, 7), 16)
    ];
  }

  function relLum(rgb) {
    function lin(c) {
      var s = c / 255;
      return s <= 0.04045 ? (s / 12.92) : Math.pow((s + 0.055) / 1.055, 2.4);
    }
    return 0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2]);
  }

  function contrastRatio(fgRgb, bgRgb) {
    var l1 = relLum(fgRgb), l2 = relLum(bgRgb);
    return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
  }

  function toHexByte(n) {
    var v = Math.max(0, Math.min(255, Math.round(n)));
    return (v < 16 ? "0" : "") + v.toString(16);
  }

  function clampHexContrast(fgHex, bgHex, fallbackHex) {
    var fg = parseRgb(fgHex), bg = parseRgb(bgHex);
    if (!fg || !bg) return fallbackHex;
    if (contrastRatio(fg, bg) >= 4.5) return normHex(fgHex, fallbackHex);
    var target = (bg[0] + bg[1] + bg[2]) < 384 ? 255 : 0;
    for (var step = 1; step <= 20; step++) {
      var t = step / 20;
      var cand = [
        fg[0] + (target - fg[0]) * t,
        fg[1] + (target - fg[1]) * t,
        fg[2] + (target - fg[2]) * t
      ];
      if (contrastRatio(cand, bg) >= 4.5) {
        return "#" + toHexByte(cand[0]) + toHexByte(cand[1]) + toHexByte(cand[2]);
      }
    }
    return fallbackHex;
  }

  function decls(pal, indent, surfaceBg, fallback) {
    return [
      indent + "--live: " + pal.live + ";",
      indent + "--success: " + pal.success + ";",
      indent + "--warning: " + pal.warning + ";",
      indent + "--error: " + pal.error + ";",
      indent + "--brand-accent: " + pal.brand + ";",
      indent + "--chrome-live: " + clampHexContrast(pal.live, surfaceBg, fallback.live) + ";",
      indent + "--chrome-success: " + clampHexContrast(pal.success, surfaceBg, fallback.success) + ";",
      indent + "--chrome-warning: " + clampHexContrast(pal.warning, surfaceBg, fallback.warning) + ";",
      indent + "--chrome-error: " + clampHexContrast(pal.error, surfaceBg, fallback.error) + ";",
      indent + "--chrome-brand: " + clampHexContrast(pal.brand, surfaceBg, fallback.brand) + ";"
    ].join("\n");
  }

  function buildCustomThemeCss(custom) {
    var light = resolvePalette(custom && custom.light, DEFAULT_LIGHT);
    var dark = resolvePalette(custom && custom.dark, DEFAULT_DARK);
    return [
      ':root[data-theme="custom"] {',
      decls(light, "  ", LIGHT_REF_BG, DEFAULT_LIGHT),
      "}",
      "@media (prefers-color-scheme: dark) {",
      '  :root[data-theme="custom"]:not([data-color-scheme="light"]) {',
      decls(dark, "    ", DARK_REF_BG, DEFAULT_DARK),
      "  }",
      "}",
      ':root[data-theme="custom"][data-color-scheme="dark"] {',
      decls(dark, "  ", DARK_REF_BG, DEFAULT_DARK),
      "}"
    ].join("\n");
  }

  function setMetaColorScheme(scheme) {
    var content = scheme === "dark" ? "dark" : (scheme === "light" ? "light" : "light dark");
    var meta = document.querySelector('meta[name="color-scheme"]');
    if (!meta && document.head) {
      meta = document.createElement("meta");
      meta.setAttribute("name", "color-scheme");
      document.head.appendChild(meta);
    }
    if (meta) meta.setAttribute("content", content);
  }

  function setCustomThemeStyle(cssText) {
    var el = document.getElementById("autocrank-custom-theme");
    if (!cssText) {
      if (el) el.remove();
      return;
    }
    if (!el && document.head) {
      el = document.createElement("style");
      el.id = "autocrank-custom-theme";
      document.head.appendChild(el);
    }
    if (el) el.textContent = cssText;
  }

  window.Autocrank.applyAppearance = function (patch) {
    if (!patch || typeof patch !== "object") return;
    var root = document.documentElement;
    if (!root) return;

    if (typeof patch.theme === "string" && (patch.theme === "default" || patch.theme === "balmer" || patch.theme === "custom")) {
      root.setAttribute("data-theme", patch.theme);
      if (patch.theme !== "custom" && !patch.custom_theme) {
        setCustomThemeStyle("");
      }
    }
    if (typeof patch.color_scheme === "string" && (patch.color_scheme === "system" || patch.color_scheme === "dark" || patch.color_scheme === "light")) {
      root.setAttribute("data-color-scheme", patch.color_scheme);
      setMetaColorScheme(patch.color_scheme);
    }
    if (typeof patch.preview_width === "string" && (patch.preview_width === "standard" || patch.preview_width === "wide" || patch.preview_width === "full")) {
      root.setAttribute("data-preview-width", patch.preview_width);
    }
    if (patch.custom_theme && typeof patch.custom_theme === "object") {
      setCustomThemeStyle(buildCustomThemeCss(patch.custom_theme));
    } else if (patch.custom_theme === null) {
      setCustomThemeStyle("");
    }
    if (typeof patch.editor_default === "string" && (patch.editor_default === "auto" || patch.editor_default === "preview" || patch.editor_default === "split")) {
      var prevEd = root.getAttribute("data-editor-default") || "auto";
      root.setAttribute("data-editor-default", patch.editor_default);
      if (patch.editor_default !== prevEd) {
        var ws = document.getElementById("split-ws");
        var curMode = ws ? ws.getAttribute("data-view-mode") : "";
        if (
          ws
          && !ws.hasAttribute("data-readonly")
          && curMode !== "diff"
          && curMode !== "lean"
          && typeof window.Autocrank.applyResponsiveViewMode === "function"
        ) {
          window.Autocrank.manualMode = false;
          window.Autocrank.applyResponsiveViewMode(true);
        }
      }
    }
    try {
      document.dispatchEvent(new CustomEvent("autocrank:appearance", { detail: patch }));
    } catch (_) {}
  };
})();
