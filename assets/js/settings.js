function syncDriverKindFields() {
  var sel = document.getElementById("drv-kind-sel");
  if (!sel) return;
  var k = sel.value;
  document.querySelectorAll("[data-drv-for]").forEach(function (el) {
    var f = el.getAttribute("data-drv-for");
    var show = (f === "cli" && k === "cli")
      || (f === "openai_compat" && k === "openai_compat")
      || (f === "api" && (k === "openai_compat" || k === "anthropic"));
    el.style.display = show ? "" : "none";
  });
}

function parseHexNorm(raw) {
  var s = String(raw || "").trim();
  if (!s) return null;
  if (s.charAt(0) === "#") s = s.slice(1);
  if (/^[0-9a-fA-F]{3}$/.test(s)) {
    s = s[0] + s[0] + s[1] + s[1] + s[2] + s[2];
  }
  if (!/^[0-9a-fA-F]{6}$/.test(s)) return null;
  return "#" + s.toLowerCase();
}

function hexRelLum(hex) {
  var n = parseHexNorm(hex);
  if (!n) return null;
  var ch = [parseInt(n.slice(1, 3), 16) / 255, parseInt(n.slice(3, 5), 16) / 255, parseInt(n.slice(5, 7), 16) / 255];
  for (var i = 0; i < 3; i++) {
    ch[i] = ch[i] <= 0.04045 ? (ch[i] / 12.92) : Math.pow((ch[i] + 0.055) / 1.055, 2.4);
  }
  return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
}

function contrastRatio(fgHex, bgHex) {
  var l1 = hexRelLum(fgHex), l2 = hexRelLum(bgHex);
  if (l1 === null || l2 === null) return null;
  var hi = Math.max(l1, l2), lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function refreshCustomContrastWarnings() {
  var lowCount = 0;
  document.querySelectorAll("[data-hex-input]").forEach(function (inp) {
    var key = inp.getAttribute("data-hex-input");
    var bg = inp.getAttribute("data-hex-bg") || "#181b21";
    var pal = inp.getAttribute("data-hex-palette") || "";
    var warn = document.querySelector('[data-hex-warn="' + key + '"]');
    var val = parseHexNorm(inp.value) || parseHexNorm(inp.placeholder);
    var ratio = val ? contrastRatio(val, bg) : null;
    if (warn) {
      if (ratio !== null && ratio < 4.5) {
        lowCount++;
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
  var sum = document.getElementById("settings-contrast-summary");
  if (sum) {
    if (lowCount > 0) {
      sum.hidden = false;
      sum.textContent = lowCount + " color(s) below 4.5:1 WCAG AA contrast (still savable, may be harder to read).";
    } else {
      sum.hidden = true;
      sum.textContent = "";
    }
  }
}

function applyCustomThemePreset(palette, kind) {
  var presets = {
    dark: {
      default: { custom_dark_live: "#60a5fa", custom_dark_success: "#4ade80", custom_dark_warning: "#fbbf24", custom_dark_error: "#f87171", custom_dark_brand: "#e85d26" },
      balmer:  { custom_dark_live: "#00efff", custom_dark_success: "#00efff", custom_dark_warning: "#c88cff", custom_dark_error: "#ff5c5c", custom_dark_brand: "#00efff" }
    },
    light: {
      default: { custom_light_live: "#2563eb", custom_light_success: "#15803d", custom_light_warning: "#a16207", custom_light_error: "#b91c1c", custom_light_brand: "#c2410c" },
      balmer:  { custom_light_live: "#2800ff", custom_light_success: "#007585", custom_light_warning: "#6b00bd", custom_light_error: "#cc0000", custom_light_brand: "#007585" }
    }
  };
  var p = presets[palette] && presets[palette][kind];
  if (!p) return;
  Object.keys(p).forEach(function (k) {
    var inp = document.querySelector('[data-hex-input="' + k + '"]');
    var sw = document.querySelector('[data-hex-swatch="' + k + '"]');
    if (inp) inp.value = p[k];
    if (sw) sw.value = p[k];
  });
  refreshCustomContrastWarnings();
}

function copyFlakePreview(btn) {
  var el = document.getElementById("flake-preview");
  if (!el) return;
  if (typeof window.autocrankCopyText === "function") {
    window.autocrankCopyText(btn, el.textContent || "", "Copied", 1500);
  }
}

(function () {
  var panel = document.getElementById("settings-custom-theme");
  if (panel) {
    document.querySelectorAll('input[name="theme"]').forEach(function (r) {
      r.addEventListener("change", function () {
        panel.style.display = (r.value === "custom" && r.checked) ? "" : "none";
      });
    });
    document.querySelectorAll("[data-hex-swatch]").forEach(function (sw) {
      var key = sw.getAttribute("data-hex-swatch");
      var inp = document.querySelector('[data-hex-input="' + key + '"]');
      sw.addEventListener("input", function () {
        if (inp) inp.value = sw.value;
        refreshCustomContrastWarnings();
      });
      if (inp) {
        inp.addEventListener("input", function () {
          var norm = parseHexNorm(inp.value);
          if (norm) sw.value = norm;
          refreshCustomContrastWarnings();
        });
      }
    });
    refreshCustomContrastWarnings();
  }
})();
