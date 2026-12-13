"""Zero-dependency local branch visual diff via CDP `<canvas>` and HTML contact sheet.

Baseline PNGs live under `.agents/screenshots/baseline/` (gitignored).
Uses `data:image/png;base64,...` URIs so headless Chromium never hits opaque-origin
`<canvas>` `SecurityError` when reading pixels.
"""

from __future__ import annotations

import base64
import html
import json
import os
import shutil
from pathlib import Path
from typing import Any

from qa.cdp import SimpleCDPClient, eval_js, navigate_and_wait

# Mask volatile temp-dir paths (`autocrank-vqa-*`), wall-clock UTC dates on `stats`,
# and in-flight CSS transitions/animations during `--save-baseline` / `--diff-baseline`
# runs so identical reruns produce 0 spurious pixel diffs.
VOLATILE_MASK_JS = r"""
(() => {
  if (!document.getElementById('qa-freeze-motion')) {
    const st = document.createElement('style');
    st.id = 'qa-freeze-motion';
    st.textContent = '*, *::before, *::after { transition: none !important; animation: none !important; caret-color: transparent !important; }';
    (document.head || document.documentElement).appendChild(st);
  }
  if (typeof document.getAnimations === 'function') {
    for (const anim of document.getAnimations({ subtree: true })) {
      try { anim.finish(); } catch (_) {}
    }
  }
  const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const reTmp = /\/(?:private\/)?tmp\/[^\s"'<>]*autocrank-vqa-[^\s"'<>\/]+/g;
  const reDate = /\b20\d{2}-\d{2}-\d{2} UTC\b/g;
  let node;
  while ((node = walk.nextNode())) {
    const t = node.nodeValue;
    if (!t) continue;
    let next = t.replace(reTmp, '/tmp/autocrank-vqa-BASELINE');
    if (location.pathname === '/stats') {
      next = next.replace(reDate, '2026-04-09 UTC');
    }
    if (next !== t) node.nodeValue = next;
  }
})()
"""

_CANVAS_DIFF_JS = r"""
(async (baseUri, curUri, channelTol) => {
  function loadImg(uri) {
    return new Promise((resolve, reject) => {
      const img = new Image();
      img.onload = () => resolve(img);
      img.onerror = () => reject(new Error('Failed to decode PNG data URI'));
      img.src = uri;
    });
  }
  const [imgA, imgB] = await Promise.all([loadImg(baseUri), loadImg(curUri)]);
  if (imgA.width !== imgB.width || imgA.height !== imgB.height) {
    return {
      dimMismatch: true,
      baseW: imgA.width, baseH: imgA.height,
      curW: imgB.width, curH: imgB.height,
      changedPixels: imgA.width * imgA.height,
      totalPixels: Math.max(imgA.width * imgA.height, imgB.width * imgB.height),
      pct: 100.0,
      diffUri: ''
    };
  }
  const w = imgA.width, h = imgA.height;
  const cA = document.createElement('canvas'); cA.width = w; cA.height = h;
  const cB = document.createElement('canvas'); cB.width = w; cB.height = h;
  const cD = document.createElement('canvas'); cD.width = w; cD.height = h;
  const gA = cA.getContext('2d'); const gB = cB.getContext('2d'); const gD = cD.getContext('2d');
  gA.drawImage(imgA, 0, 0);
  gB.drawImage(imgB, 0, 0);
  const dA = gA.getImageData(0, 0, w, h).data;
  const dB = gB.getImageData(0, 0, w, h).data;
  const out = gD.createImageData(w, h);
  const dO = out.data;
  let changed = 0;
  for (let i = 0; i < dA.length; i += 4) {
    const dr = Math.abs(dA[i] - dB[i]);
    const dg = Math.abs(dA[i + 1] - dB[i + 1]);
    const db = Math.abs(dA[i + 2] - dB[i + 2]);
    const da = Math.abs(dA[i + 3] - dB[i + 3]);
    if (dr > channelTol || dg > channelTol || db > channelTol || da > channelTol) {
      changed++;
      dO[i] = 248; dO[i + 1] = 81; dO[i + 2] = 73; dO[i + 3] = 255;
    } else {
      const lum = Math.round((dB[i] * 0.3 + dB[i + 1] * 0.59 + dB[i + 2] * 0.11) * 0.35);
      dO[i] = lum; dO[i + 1] = lum; dO[i + 2] = lum; dO[i + 3] = 255;
    }
  }
  const total = w * h;
  const pct = total > 0 ? (changed * 100.0) / total : 0.0;
  let diffUri = '';
  if (changed > 0) {
    gD.putImageData(out, 0, 0);
    diffUri = cD.toDataURL('image/png');
  }
  return { dimMismatch: false, baseW: w, baseH: h, curW: w, curH: h, changedPixels: changed, totalPixels: total, pct, diffUri };
})
"""


def save_baseline(captured: list[str], baseline_dir: Path) -> int:
    baseline_dir.mkdir(parents=True, exist_ok=True)
    for raw in captured:
        src = Path(raw)
        if src.is_file():
            shutil.copy2(src, baseline_dir / src.name)
    return len(captured)


def _png_data_uri(path: Path) -> str:
    return "data:image/png;base64," + base64.b64encode(path.read_bytes()).decode("ascii")


def run_visual_diff(
    cdp: SimpleCDPClient,
    captured: list[str],
    baseline_dir: Path,
    report_path: Path,
    *,
    channel_tol: int = 6,
    pct_threshold: float = 0.05,
) -> tuple[list[dict[str, Any]], int, int]:
    """Compare captured PNGs against `baseline_dir` and emit a local HTML contact sheet.

    Returns `(changed_rows, unchanged_count, missing_baseline_count)`.
    """
    navigate_and_wait(cdp, "about:blank")
    diff_img_dir = report_path.parent / "diff-images"
    diff_img_dir.mkdir(parents=True, exist_ok=True)

    changed_rows: list[dict[str, Any]] = []
    unchanged = 0
    missing = 0

    for raw in captured:
        cur = Path(raw)
        base = baseline_dir / cur.name
        if not base.is_file():
            missing += 1
            continue
        expr = f"({_CANVAS_DIFF_JS})({json.dumps(_png_data_uri(base))}, {json.dumps(_png_data_uri(cur))}, {channel_tol})"
        res = eval_js(cdp, expr, return_by_value=True, await_promise=True) or {}
        pct = float(res.get("pct", 0.0))
        if res.get("dimMismatch") or pct > pct_threshold:
            diff_file = diff_img_dir / f"diff-{cur.name}"
            diff_uri = str(res.get("diffUri") or "")
            if diff_uri.startswith("data:image/png;base64,"):
                diff_file.write_bytes(base64.b64decode(diff_uri.split(",", 1)[1]))
            changed_rows.append({
                "name": cur.name,
                "base": base,
                "cur": cur,
                "diff": diff_file if diff_file.is_file() else None,
                "pct": pct,
                "changedPixels": int(res.get("changedPixels", 0)),
                "dimMismatch": bool(res.get("dimMismatch")),
                "dims": f"{res.get('baseW')}x{res.get('baseH')} vs {res.get('curW')}x{res.get('curH')}",
            })
        else:
            unchanged += 1

    _write_contact_sheet(report_path, changed_rows, unchanged, missing, channel_tol, pct_threshold)
    return changed_rows, unchanged, missing


def _write_contact_sheet(
    report_path: Path,
    changed: list[dict[str, Any]],
    unchanged: int,
    missing: int,
    channel_tol: int,
    pct_threshold: float,
) -> None:
    report_dir = report_path.parent
    cards_html: list[str] = []
    for row in changed:
        name = html.escape(row["name"])
        base_rel = html.escape(os.path.relpath(row["base"], report_dir))
        cur_rel = html.escape(os.path.relpath(row["cur"], report_dir))
        diff_cell = (
            f'<figure><figcaption>Diff ({row["pct"]:.3f}%, {row["changedPixels"]} px)</figcaption>'
            f'<img src="{html.escape(os.path.relpath(row["diff"], report_dir))}" loading="lazy"></figure>'
            if row["diff"] is not None
            else f'<figure><figcaption>Dimension mismatch: {html.escape(row["dims"])}</figcaption></figure>'
        )
        cards_html.append(
            f'<section class="row"><h2>{name} <span class="meta">{row["pct"]:.3f}% changed</span></h2>'
            f'<div class="grid">'
            f'<figure><figcaption>Baseline</figcaption><img src="{base_rel}" loading="lazy"></figure>'
            f'<figure><figcaption>Current</figcaption><img src="{cur_rel}" loading="lazy"></figure>'
            f'{diff_cell}'
            f'</div></section>'
        )

    body = "\n".join(cards_html) if cards_html else '<p class="clean">Zero visual diffs above threshold.</p>'
    doc = (
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>"
        "<title>autocrank local visual diff</title>"
        "<style>"
        "body{margin:0;padding:16px 20px;background:#14171c;color:#e6eaf2;font:13px/1.45 system-ui,sans-serif}"
        "header{display:flex;justify-content:space-between;align-items:baseline;border-bottom:1px solid #2c3340;padding-bottom:10px;margin-bottom:16px}"
        "h1{margin:0;font-size:16px}h2{margin:0 0 8px;font-size:14px;font-family:ui-monospace,monospace}"
        ".meta{color:#f85149;font-weight:500;margin-left:8px}.sum{color:#95a0b3;font-family:ui-monospace,monospace}"
        ".row{border-bottom:1px solid #2c3340;padding:0 0 18px;margin-bottom:18px}"
        ".grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:10px}"
        "figure{margin:0;border:1px solid #2c3340;border-radius:3px;background:#1d222b;padding:6px}"
        "figcaption{font-size:12px;color:#95a0b3;margin-bottom:6px}"
        "img{width:100%;height:auto;display:block;border:1px solid #2c3340}"
        ".clean{color:#3fb950;font-size:14px}"
        "</style></head><body>"
        f"<header><h1>autocrank local visual diff</h1>"
        f"<span class='sum'>changed={len(changed)} · unchanged={unchanged} · missing_baseline={missing} · tol={channel_tol} · min={pct_threshold}%</span></header>"
        f"{body}</body></html>\n"
    )
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(doc, encoding="utf-8")
