(function () {
  var DEFAULT_LIGHT = {
    live: "#2563eb",
    success: "#15803d",
    warning: "#a16207",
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
  var HEX_RE = /^#[0-9a-f]{6}$/i;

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

  function decls(pal, indent) {
    return [
      indent + "--live: " + pal.live + ";",
      indent + "--live-bg: color-mix(in srgb, " + pal.live + " 13%, transparent);",
      indent + "--primary: " + pal.live + ";",
      indent + "--link: " + pal.live + ";",
      indent + "--primary-tint: color-mix(in srgb, " + pal.live + " 16%, transparent);",
      indent + "--active-row: color-mix(in srgb, " + pal.live + " 12%, transparent);",
      indent + "--success: " + pal.success + ";",
      indent + "--success-bg: color-mix(in srgb, " + pal.success + " 14%, transparent);",
      indent + "--warning: " + pal.warning + ";",
      indent + "--warning-bg: color-mix(in srgb, " + pal.warning + " 15%, transparent);",
      indent + "--error: " + pal.error + ";",
      indent + "--error-bg: color-mix(in srgb, " + pal.error + " 14%, transparent);",
      indent + "--error-border: color-mix(in srgb, " + pal.error + " 72%, transparent);",
      indent + "--brand-accent: " + pal.brand + ";"
    ].join("\n");
  }

  function buildCustomThemeCss(custom) {
    var light = resolvePalette(custom && custom.light, DEFAULT_LIGHT);
    var dark = resolvePalette(custom && custom.dark, DEFAULT_DARK);
    return [
      ':root[data-theme="custom"] {',
      decls(light, "  "),
      "}",
      "@media (prefers-color-scheme: dark) {",
      '  :root[data-theme="custom"]:not([data-color-scheme="light"]) {',
      decls(dark, "    "),
      "  }",
      "}",
      ':root[data-theme="custom"][data-color-scheme="dark"] {',
      decls(dark, "  "),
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

  window.autocrankApplyAppearance = function (patch) {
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
          && !ws.hasAttribute("data-keep-editor")
          && curMode !== "diff"
          && curMode !== "lean"
          && typeof window.applyResponsiveViewMode === "function"
        ) {
          window.AUTOCRANK_MANUAL_MODE = false;
          window.applyResponsiveViewMode(true);
        }
      }
    }
    try {
      document.dispatchEvent(new CustomEvent("autocrank:appearance", { detail: patch }));
    } catch (_) {}
  };
})();
