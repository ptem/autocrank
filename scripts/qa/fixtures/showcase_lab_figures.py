"""Offline zero-CDN HTML and SVG figure templates for Research Lab showcase fixtures."""

from __future__ import annotations

SL2_EXPLORER_HTML = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>SL_2(F_p) Spectrum Explorer</title>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 8px 12px; background: #111317; color: #e7ebf0; font: 12px/1.35 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
  .bar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-bottom: 8px; padding-bottom: 6px; border-bottom: 1px solid #262b35; }
  label { display: inline-flex; align-items: center; gap: 6px; color: #939eab; }
  select, input[type=range] { accent-color: #60a5fa; background: #181b21; color: #e7ebf0; border: 1px solid #394252; border-radius: 2px; padding: 2px 6px; font-size: 12px; }
  .readout { margin-left: auto; font-family: ui-monospace, Menlo, monospace; font-size: 12px; color: #4ade80; }
  svg { width: 100%; height: 196px; display: block; background: #15181e; border: 1px solid #262b35; border-radius: 2px; }
  .foot { display: flex; justify-content: space-between; margin-top: 6px; font-size: 11px; color: #939eab; font-family: ui-monospace, Menlo, monospace; }
</style>
</head>
<body>
<div class="bar">
  <label>Prime p
    <select id="pSel">
      <option value="3">p = 3 (|G| = 24)</option>
      <option value="5">p = 5 (|G| = 120)</option>
      <option value="7" selected>p = 7 (|G| = 336)</option>
      <option value="11">p = 11 (|G| = 1320)</option>
      <option value="13">p = 13 (|G| = 2184)</option>
    </select>
  </label>
  <label>Generators
    <select id="gSel">
      <option value="lubotzky" selected>Lubotzky S_4 (d=4)</option>
      <option value="random">Random symmetric (d=4)</option>
    </select>
  </label>
  <label>Laziness &alpha; <input id="aRng" type="range" min="0" max="50" value="50"><span id="aVal">0.50</span></label>
  <span class="readout" id="gapOut"></span>
</div>
<svg id="plot" viewBox="0 0 640 228" role="img" aria-label="Normalized Laplacian eigenvalue histogram"></svg>
<div class="foot">
  <span id="metaL">Ramanujan bound (d=4): 1 - sqrt(3)/2 = 0.1340</span>
  <span id="metaR">Frobenius min rep dim: (p-1)/2</span>
</div>
<script>
const DATA = {
  lubotzky: {
    3:  { gap: 0.3170, mult: 2,  bins: [1, 0, 0, 2, 3, 4, 2, 4, 4, 4] },
    5:  { gap: 0.1911, mult: 4,  bins: [1, 0, 4, 9, 15, 20, 23, 22, 16, 10] },
    7:  { gap: 0.1624, mult: 6,  bins: [1, 6, 18, 34, 52, 64, 66, 48, 30, 17] },
    11: { gap: 0.1482, mult: 10, bins: [1, 24, 72, 138, 206, 260, 258, 182, 114, 65] },
    13: { gap: 0.1426, mult: 12, bins: [1, 46, 128, 240, 356, 440, 434, 302, 156, 81] }
  },
  random: {
    3:  { gap: 0.4167, mult: 2,  bins: [1, 0, 0, 2, 4, 4, 5, 4, 2, 2] },
    5:  { gap: 0.2610, mult: 3,  bins: [1, 0, 4, 9, 16, 22, 24, 21, 14, 9] },
    7:  { gap: 0.2041, mult: 6,  bins: [1, 0, 14, 31, 52, 68, 69, 49, 32, 20] },
    11: { gap: 0.1695, mult: 10, bins: [1, 22, 78, 145, 228, 272, 241, 178, 102, 53] },
    13: { gap: 0.1518, mult: 12, bins: [1, 48, 134, 250, 368, 430, 396, 280, 174, 103] }
  }
};
const NS = "http://www.w3.org/2000/svg";
function el(tag, attrs, txt) {
  const n = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs || {})) n.setAttribute(k, String(v));
  if (txt != null) n.textContent = txt;
  return n;
}
function render() {
  const p = Number(document.getElementById("pSel").value);
  const fam = document.getElementById("gSel").value;
  const alpha = Number(document.getElementById("aRng").value) / 100;
  document.getElementById("aVal").textContent = alpha.toFixed(2);
  const row = DATA[fam][p];
  const scale = 1 - alpha;
  const effGap = row.gap * scale;
  const ram = (1 - Math.sqrt(3) / 2) * scale;
  document.getElementById("gapOut").textContent = "lambda_1 = " + effGap.toFixed(4) + "  (mult >= " + ((p - 1) / 2) + ")";
  document.getElementById("metaL").textContent = "Ramanujan ceiling: " + ram.toFixed(4) + " (alpha=" + alpha.toFixed(2) + ")";
  document.getElementById("metaR").textContent = "Frobenius bound (p-1)/2 = " + ((p - 1) / 2) + " | observed m_1 = " + row.mult;
  const svg = document.getElementById("plot");
  svg.innerHTML = "";
  const W = 640, H = 228, padL = 42, padR = 16, padT = 18, padB = 30;
  const plotW = W - padL - padR, plotH = H - padT - padB;
  const maxBin = Math.max(...row.bins, 1);
  for (let i = 0; i <= 4; i++) {
    const y = padT + (plotH * i) / 4;
    svg.appendChild(el("line", { x1: padL, y1: y, x2: W - padR, y2: y, stroke: "#262b35", "stroke-width": 1 }));
  }
  const bw = plotW / row.bins.length;
  row.bins.forEach((cnt, idx) => {
    const bh = (cnt / maxBin) * (plotH - 6);
    const x = padL + idx * bw + 3;
    const y = padT + plotH - bh;
    const fill = idx === 0 ? "#60a5fa" : (idx <= 2 ? "#4ade80" : "#3b82f6");
    svg.appendChild(el("rect", { x, y, width: Math.max(4, bw - 6), height: Math.max(1, bh), fill, opacity: idx === 0 ? 0.95 : 0.72, rx: 1 }));
    svg.appendChild(el("text", { x: x + (bw - 6) / 2, y: H - 10, fill: "#939eab", "font-size": 10, "text-anchor": "middle", "font-family": "ui-monospace, Menlo, monospace" }, ((idx * 0.2) * scale).toFixed(2)));
  });
  const xGap = padL + Math.min(1, effGap / (2 * Math.max(scale, 0.05))) * plotW;
  const xRam = padL + Math.min(1, ram / (2 * Math.max(scale, 0.05))) * plotW;
  svg.appendChild(el("line", { x1: xRam, y1: padT, x2: xRam, y2: padT + plotH, stroke: "#fbbf24", "stroke-width": 1.5, "stroke-dasharray": "4 3" }));
  svg.appendChild(el("text", { x: xRam + 4, y: padT + 12, fill: "#fbbf24", "font-size": 10, "font-family": "ui-monospace, Menlo, monospace" }, "Ramanujan"));
  svg.appendChild(el("line", { x1: xGap, y1: padT, x2: xGap, y2: padT + plotH, stroke: "#4ade80", "stroke-width": 2 }));
  svg.appendChild(el("text", { x: xGap + 4, y: padT + 26, fill: "#4ade80", "font-size": 10, "font-family": "ui-monospace, Menlo, monospace" }, "lambda_1"));
}
["pSel", "gSel", "aRng"].forEach(id => document.getElementById(id).addEventListener("input", render));
render();
</script>
</body>
</html>
"""

TV_CUTOFF_HTML = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Total-Variation Cutoff Explorer</title>
<style>
  :root { color-scheme: dark; }
  body { margin: 0; padding: 12px 14px; background: #111317; color: #e7ebf0; font: 12.5px/1.4 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
  .bar { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; margin-bottom: 10px; padding-bottom: 8px; border-bottom: 1px solid #262b35; }
  label { display: inline-flex; align-items: center; gap: 6px; color: #939eab; }
  input[type=range] { accent-color: #60a5fa; }
  .val { font-family: ui-monospace, Menlo, monospace; color: #e7ebf0; }
  svg { width: 100%; height: 220px; display: block; background: #15181e; border: 1px solid #262b35; border-radius: 2px; }
</style>
</head>
<body>
<div class="bar">
  <label>Prime p <input id="pSlider" type="range" min="5" max="29" step="2" value="13"><span class="val" id="pOut">13</span></label>
  <label>Window w <input id="wSlider" type="range" min="1" max="8" step="1" value="3"><span class="val" id="wOut">3</span></label>
  <span class="val" id="tmixOut" style="margin-left:auto;color:#60a5fa"></span>
</div>
<svg id="tvPlot" viewBox="0 0 640 220" role="img" aria-label="Total variation distance vs step t"></svg>
<script>
const NS = "http://www.w3.org/2000/svg";
function el(t, a, txt) {
  const n = document.createElementNS(NS, t);
  for (const [k, v] of Object.entries(a || {})) n.setAttribute(k, String(v));
  if (txt != null) n.textContent = txt;
  return n;
}
function draw() {
  const p = Number(document.getElementById("pSlider").value);
  const w = Number(document.getElementById("wSlider").value);
  document.getElementById("pOut").textContent = String(p);
  document.getElementById("wOut").textContent = String(w);
  const t0 = 3 * Math.log(p) / Math.log(3);
  document.getElementById("tmixOut").textContent = "t_mix(1/4) ~ " + (t0 + 1.1 * w).toFixed(1) + " steps";
  const svg = document.getElementById("tvPlot");
  svg.innerHTML = "";
  const W = 640, H = 220, padL = 42, padR = 16, padT = 16, padB = 28;
  const pW = W - padL - padR, pH = H - padT - padB;
  const maxT = Math.ceil(t0 * 2.4 + 10);
  [0, 0.25, 0.5, 0.75, 1.0].forEach(v => {
    const y = padT + (1 - v) * pH;
    svg.appendChild(el("line", { x1: padL, y1: y, x2: W - padR, y2: y, stroke: v === 0.25 ? "#fbbf24" : "#262b35", "stroke-dasharray": v === 0.25 ? "4 3" : "" }));
    svg.appendChild(el("text", { x: padL - 6, y: y + 3, fill: "#939eab", "font-size": 10, "text-anchor": "end", "font-family": "ui-monospace, Menlo, monospace" }, v.toFixed(2)));
  });
  let pts = [];
  for (let t = 0; t <= maxT; t++) {
    const d = 1 / (1 + Math.exp((t - t0) / Math.max(0.7, w * 0.45)));
    const x = padL + (t / maxT) * pW;
    const y = padT + (1 - d) * pH;
    pts.push(x.toFixed(1) + "," + y.toFixed(1));
  }
  svg.appendChild(el("polyline", { points: pts.join(" "), fill: "none", stroke: "#60a5fa", "stroke-width": 2.2 }));
  svg.appendChild(el("text", { x: W - padR - 4, y: padT + 0.75 * pH - 5, fill: "#fbbf24", "font-size": 10, "text-anchor": "end", "font-family": "ui-monospace, Menlo, monospace" }, "d_TV = 1/4 threshold"));
}
document.getElementById("pSlider").addEventListener("input", draw);
document.getElementById("wSlider").addEventListener("input", draw);
draw();
</script>
</body>
</html>
"""

GAP_SCALING_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 240">
  <rect width="640" height="240" fill="#15181e"/>
  <g stroke="#262b35" stroke-width="1">
    <line x1="56" y1="30" x2="612" y2="30"/><line x1="56" y1="74" x2="612" y2="74"/>
    <line x1="56" y1="118" x2="612" y2="118"/><line x1="56" y1="162" x2="612" y2="162"/>
    <line x1="56" y1="206" x2="612" y2="206"/>
  </g>
  <line x1="56" y1="158" x2="612" y2="158" stroke="#fbbf24" stroke-width="1.5" stroke-dasharray="5 4"/>
  <polyline fill="none" stroke="#4ade80" stroke-width="2.4" points="92,50 212,92 332,114 452,132 572,140"/>
  <polyline fill="none" stroke="#60a5fa" stroke-width="2" stroke-dasharray="3 2" points="92,74 212,118 332,136 452,147 572,152"/>
  <polyline fill="none" stroke="#f87171" stroke-width="1.6" points="92,164 212,184 332,193 452,199 572,202"/>
  <g fill="#4ade80">
    <circle cx="92" cy="50" r="4"/><circle cx="212" cy="92" r="4"/><circle cx="332" cy="114" r="4"/>
    <circle cx="452" cy="132" r="4"/><circle cx="572" cy="140" r="4"/>
  </g>
  <g fill="#939eab" font-family="ui-monospace, Menlo, monospace" font-size="11">
    <text x="92" y="224" text-anchor="middle">p=3</text><text x="212" y="224" text-anchor="middle">p=5</text>
    <text x="332" y="224" text-anchor="middle">p=7</text><text x="452" y="224" text-anchor="middle">p=11</text>
    <text x="572" y="224" text-anchor="middle">p=13</text>
    <text x="48" y="34" text-anchor="end">0.60</text><text x="48" y="122" text-anchor="end">0.30</text>
    <text x="48" y="210" text-anchor="end">0.00</text>
  </g>
  <g font-family="-apple-system, sans-serif" font-size="11">
    <text x="70" y="20" fill="#e7ebf0" font-weight="600">Normalized Laplacian spectral gap lambda_1(L_Gp)</text>
    <text x="458" y="20" fill="#4ade80">&#9632; Lubotzky S_4</text>
    <text x="548" y="20" fill="#60a5fa">&#9632; Random d=4</text>
    <text x="606" y="152" fill="#fbbf24" text-anchor="end" font-size="10">Ramanujan 0.134</text>
    <text x="606" y="196" fill="#f87171" text-anchor="end" font-size="10">Naive girth bound (DEAD)</text>
  </g>
</svg>
"""

ESCAPE_HEATMAP_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 180">
  <rect width="420" height="180" fill="#15181e"/>
  <text x="16" y="22" fill="#e7ebf0" font-family="-apple-system, sans-serif" font-size="12" font-weight="600">Subgroup escape mass P(X_t in B) for Borel B in SL_2(F_p)</text>
  <g transform="translate(24,38)">
    <rect x="0" y="0" width="54" height="32" fill="#3b82f6" opacity="0.92"/><rect x="60" y="0" width="54" height="32" fill="#3b82f6" opacity="0.64"/>
    <rect x="120" y="0" width="54" height="32" fill="#3b82f6" opacity="0.40"/><rect x="180" y="0" width="54" height="32" fill="#4ade80" opacity="0.34"/>
    <rect x="240" y="0" width="54" height="32" fill="#4ade80" opacity="0.22"/><rect x="300" y="0" width="54" height="32" fill="#4ade80" opacity="0.14"/>
    <rect x="0" y="42" width="54" height="32" fill="#3b82f6" opacity="0.72"/><rect x="60" y="42" width="54" height="32" fill="#3b82f6" opacity="0.45"/>
    <rect x="120" y="42" width="54" height="32" fill="#4ade80" opacity="0.28"/><rect x="180" y="42" width="54" height="32" fill="#4ade80" opacity="0.18"/>
    <rect x="240" y="42" width="54" height="32" fill="#4ade80" opacity="0.12"/><rect x="300" y="42" width="54" height="32" fill="#4ade80" opacity="0.08"/>
  </g>
  <text x="24" y="138" fill="#939eab" font-family="ui-monospace, Menlo, monospace" font-size="10.5">Row 1: p=7 (t = 1..6)   |   Row 2: p=11 (t = 1..6)</text>
  <text x="24" y="158" fill="#939eab" font-family="ui-monospace, Menlo, monospace" font-size="10.5">Unreferenced thread asset (inspectable in Side Bench -&gt; Other files)</text>
</svg>
"""

KLOOSTERMAN_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 540 200">
  <rect width="540" height="200" fill="#15181e"/>
  <text x="18" y="22" fill="#e7ebf0" font-family="-apple-system, sans-serif" font-size="12" font-weight="600">Normalized Kloosterman angles K(a,1;p) / (2 sqrt(p)) vs Sato-Tate semicircle</text>
  <path d="M 48 168 A 222 128 0 0 1 492 168" fill="none" stroke="#fbbf24" stroke-width="1.8" stroke-dasharray="5 3"/>
  <g fill="#60a5fa" opacity="0.78">
    <rect x="66" y="142" width="28" height="26"/><rect x="104" y="116" width="28" height="52"/>
    <rect x="142" y="88" width="28" height="80"/><rect x="180" y="64" width="28" height="104"/>
    <rect x="218" y="48" width="28" height="120"/><rect x="256" y="42" width="28" height="126"/>
    <rect x="294" y="49" width="28" height="119"/><rect x="332" y="66" width="28" height="102"/>
    <rect x="370" y="92" width="28" height="76"/><rect x="408" y="120" width="28" height="48"/>
    <rect x="446" y="146" width="28" height="22"/>
  </g>
  <text x="48" y="186" fill="#939eab" font-family="ui-monospace, Menlo, monospace" font-size="10.5">-1.0 (Weil lower)</text>
  <text x="270" y="186" fill="#939eab" text-anchor="middle" font-family="ui-monospace, Menlo, monospace" font-size="10.5">0.0</text>
  <text x="492" y="186" fill="#939eab" text-anchor="end" font-family="ui-monospace, Menlo, monospace" font-size="10.5">+1.0 (Weil upper)</text>
</svg>
"""
