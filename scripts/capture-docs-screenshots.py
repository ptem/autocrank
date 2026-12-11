#!/usr/bin/env python3
"""Reproducibly regenerate all 17 `docs/images/*.png` screenshots from the showcase fixtures.

Run inside `nix develop .#qa`:
    python3 ./scripts/capture-docs-screenshots.py [--only stats-share,cards-workbench-anatomy]

Every screenshot is captured at 1728x1080 in standard dark theme (except
`workbench-balmer-light.png` in Balmer light theme), verified against zero horizontal/vertical
viewport overflow, zero KaTeX errors, and zero local HTTP/JS errors.
"""

from __future__ import annotations

import argparse
import base64
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any


def _load_module(name: str, path: Path) -> Any:
    spec = importlib.util.spec_from_file_location(name, str(path))
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _capture_view(
    vqa: Any,
    cdp: Any,
    base_url: str,
    out_path: Path,
    url_path: str,
    *,
    theme: str = "dark",
    after_js: str | None = None,
    ready_js: str | None = None,
    extra_wait_s: float = 0.0,
    allow_vertical_scroll: bool = False,
) -> list[str]:
    cdp.call(
        "Emulation.setEmulatedMedia",
        {"features": [{"name": "prefers-color-scheme", "value": theme}]},
    )
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
    )
    loaded = vqa.navigate_and_wait(cdp, f"{base_url}{url_path}", timeout=10.0)
    ready_ok = True
    if after_js:
        cdp.call("Runtime.evaluate", {"expression": after_js})
        if ready_js:
            ready_ok = vqa.wait_until(cdp, ready_js, timeout=8.0)
        else:
            vqa.wait_raf_settled(cdp, frames=3)
    if extra_wait_s > 0:
        time.sleep(extra_wait_s)
        vqa.wait_raf_settled(cdp, frames=2)

    events = cdp.drain_events(0.03)
    net_errors = []
    js_errors = []
    for ev in events:
        method = ev.get("method")
        params = ev.get("params", {})
        if method == "Network.responseReceived":
            resp = params.get("response", {})
            st = resp.get("status", 0)
            u = resp.get("url", "")
            if st >= 400 and u.startswith(base_url):
                net_errors.append(f"HTTP {st} {u}")
        elif method == "Runtime.exceptionThrown":
            js_errors.append(params.get("exceptionDetails", {}).get("text", "JS exception"))

    geom = cdp.call(
        "Runtime.evaluate",
        {"expression": vqa.GEOMETRY_JS, "returnByValue": True},
    ).get("result", {}).get("value", {})

    errs: list[str] = []
    if not loaded:
        errs.append("Page.loadEventFired timed out")
    if not ready_ok:
        errs.append("ready condition timed out")
    if geom.get("pageOverflow"):
        errs.append(f"horizontal overflow sw={geom.get('sw')} > vw={geom.get('vw')}")
    if not allow_vertical_scroll and geom.get("verticalOverflow"):
        errs.append(f"vertical overflow sh={geom.get('sh')} > vh={geom.get('vh')}")
    if geom.get("navOverflow"):
        errs.append("nav overflow")
    if geom.get("containerOverflows"):
        errs.append(f"container escape: {geom['containerOverflows']}")
    if geom.get("heightDrifts"):
        errs.append(f"control height drift: {geom['heightDrifts']}")
    if geom.get("cardDrifts"):
        errs.append(f"card height drift: {geom['cardDrifts']}")
    if geom.get("slotWraps", 0) > 0:
        errs.append(f"slot wrapped ({geom['slotWraps']})")
    if geom.get("katexErrors"):
        errs.append(f"katex errors: {geom['katexErrors']}")
    if net_errors:
        errs.append(f"network errors: {net_errors}")
    if js_errors:
        errs.append(f"js errors: {js_errors}")

    shot = cdp.call("Page.captureScreenshot", {"format": "png"})
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(base64.b64decode(shot["data"]))
    status = "PASS" if not errs else "FAIL"
    print(f"[{status}] {out_path.name:34s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
    for e in errs:
        print(f"       -> {e}")
    return [f"{out_path.name}: {e}" for e in errs]


def _stop_proc(proc: subprocess.Popen[Any] | None) -> None:
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()


def main() -> int:
    parser = argparse.ArgumentParser(description="Capture all docs/images/*.png screenshots from showcase fixtures")
    parser.add_argument("--out-dir", default="docs/images", help="Output directory for PNGs (default: docs/images)")
    parser.add_argument("--only", default=None, help="Comma-separated image basenames (without .png) to capture")
    parser.add_argument("--no-build", action="store_true", help="Skip checking/building target/debug/autocrank")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir

    vqa = _load_module("visual_qa", repo_root / "scripts" / "visual-qa.py")
    seeder = _load_module("seed_showcase", repo_root / "scripts" / "seed_showcase.py")

    only: set[str] | None = None
    if args.only:
        only = {tok.strip().removesuffix(".png") for tok in args.only.split(",") if tok.strip()}

    def want(name: str) -> bool:
        return only is None or name in only

    ac_bin = os.environ.get("AUTOCRANK_BIN", str(repo_root / "target" / "debug" / "autocrank"))
    if "AUTOCRANK_BIN" not in os.environ and not args.no_build:
        vqa.ensure_binary_fresh(repo_root, Path(ac_bin))

    chromium_bin = vqa.find_chromium()
    tmp_dir = Path(tempfile.mkdtemp(prefix="autocrank-docs-shots-"))
    chrome_proc: subprocess.Popen[bytes] | None = None
    server_proc: subprocess.Popen[str] | None = None
    failures: list[str] = []

    try:
        cdp_port = vqa.find_free_port()
        profile_dir = tmp_dir / "chrome-profile"
        chrome_proc = subprocess.Popen(
            [
                chromium_bin,
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                f"--user-data-dir={profile_dir}",
                f"--remote-debugging-port={cdp_port}",
                "about:blank",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        ws_url = vqa.wait_cdp_target(cdp_port)
        cdp = vqa.SimpleCDPClient(ws_url, timeout=20.0)
        cdp.call("Page.enable")
        cdp.call("Runtime.enable")
        cdp.call("Network.enable")

        # 1. Core showcase screenshots (14 images)
        showcase_shots: list[dict[str, Any]] = [
            {
                "name": "cards-board-overview",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "document.getElementById('cb-sources-btn')?.click();"
                    "document.getElementById('cb-zoom-fit')?.click();"
                    "document.querySelector('.cb-node[data-card-key=\"spectral-gap/cheeger-inequality\"] .cb-card-title')?.click();"
                ),
                "ready_js": "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col')",
            },
            {
                "name": "cards-board-sources",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "if (document.getElementById('cb-preview-drawer')?.classList.contains('is-open')) {"
                    "  document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));"
                    "}"
                    "document.getElementById('cb-sources-btn')?.click();"
                    "document.querySelector('[data-toggle-stack]')?.click();"
                    "document.getElementById('cb-zoom-fit')?.click();"
                ),
                "ready_js": "document.querySelector('.cb-src-group-frame')",
            },
            {
                "name": "cards-workbench-anatomy",
                "path": "/t/spectral-gap/c/mixing-time-corollary",
                "after_js": "setViewMode('preview', false);",
                "ready_js": "document.getElementById('split-ws')?.getAttribute('data-view-mode') === 'preview'",
            },
            {
                "name": "cards-library-src",
                "path": "/library/bourgain-gamburd-2008/e/prop-4-1-trace",
                "extra_wait_s": 1.4,
            },
            {
                "name": "cards-signoff-modal",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "if (document.getElementById('cb-preview-drawer')?.classList.contains('is-open')) {"
                    "  document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));"
                    "}"
                    "document.getElementById('cb-sources-btn')?.click();"
                    "document.getElementById('cb-zoom-fit')?.click();"
                    "document.getElementById('cb-signoff-btn')?.click();"
                ),
                "ready_js": "document.querySelector('#cb-signoff-modal[open] .cb-modal-row')",
            },
            {
                "name": "workbench-dark",
                "path": "/t/spectral-gap/c/quasirandom-multiplicity",
                "after_js": "setViewMode('preview', false);",
                "ready_js": "document.getElementById('split-ws')?.getAttribute('data-view-mode') === 'preview'",
            },
            {
                "name": "workbench-balmer-light",
                "path": "/t/spectral-gap/c/cheeger-inequality",
                "theme": "light",
                "after_js": "document.documentElement.setAttribute('data-theme', 'balmer'); setViewMode('preview', false);",
                "ready_js": "document.getElementById('split-ws')?.getAttribute('data-view-mode') === 'preview'",
            },
            {
                "name": "workbench-split-conventions",
                "path": "/t/spectral-gap/c/flattening-lemma",
                "after_js": (
                    "setViewMode('split', false);"
                    "setRightRailTab('notation');"
                    "Array.from(document.querySelectorAll('[data-rr-panel=\"notation\"] details')).slice(0, 3).forEach(d => d.setAttribute('open', ''));"
                ),
                "ready_js": "document.querySelector('.rr-tab[data-rr-tab=\"notation\"].active')",
            },
            {
                "name": "crank-board-workspace",
                "path": "/graph",
                "after_js": (
                    "document.getElementById('cb-zoom-fit')?.click();"
                    "document.querySelector('.cb-node[data-card-key=\"spectral-gap/mixing-time-corollary\"] .cb-card-title')?.click();"
                ),
                "ready_js": "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col')",
            },
            {
                "name": "conventions-ledger",
                "path": "/t/spectral-gap/ledger",
            },
            {
                "name": "dead-ends-board",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "document.getElementById('cb-zoom-fit')?.click();"
                    "document.getElementById('cb-dead-btn')?.click();"
                    "document.querySelector('.cb-dead-skirt-btn')?.click();"
                    "document.querySelector('.cb-dead-pop .cb-dead-row')?.click();"
                ),
                "ready_js": "document.querySelector('.cb-dead-pop .cb-dead-row') && document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col')",
            },
            {
                "name": "library-verifier",
                "path": "/library/bourgain-gamburd-2008/e/thm-3-4-flattening",
                "extra_wait_s": 1.4,
            },
            {
                "name": "stats-share",
                "path": "/stats?t=spectral-gap&scope=all",
            },
            {
                "name": "settings-local",
                "path": "/settings?t=spectral-gap&section=local&scope=repo",
            },
        ]

        if any(want(s["name"]) for s in showcase_shots):
            ws_dir = tmp_dir / "showcase"
            seeder.seed_showcase(ws_dir, Path(ac_bin))
            server_proc, base_url = vqa.start_isolated_server(ac_bin, ws_dir, repo_root, tmp_dir / "srv-showcase")
            for s in showcase_shots:
                if not want(s["name"]):
                    continue
                failures.extend(
                    _capture_view(
                        vqa,
                        cdp,
                        base_url,
                        out_dir / f"{s['name']}.png",
                        s["path"],
                        theme=s.get("theme", "dark"),
                        after_js=s.get("after_js"),
                        ready_js=s.get("ready_js"),
                        extra_wait_s=s.get("extra_wait_s", 0.0),
                    )
                )
            _stop_proc(server_proc)
            server_proc = None

        # 2. 56-card, 5-thread Crank Board stress screenshot
        if want("crank-board-stress"):
            stress_dir = tmp_dir / "stress"
            seeder.seed_stress_workspace(stress_dir, Path(ac_bin))
            server_proc, base_url = vqa.start_isolated_server(ac_bin, stress_dir, repo_root, tmp_dir / "srv-stress")
            failures.extend(
                _capture_view(
                    vqa,
                    cdp,
                    base_url,
                    out_dir / "crank-board-stress.png",
                    "/graph",
                    after_js=(
                        "if (document.getElementById('cb-preview-drawer')?.classList.contains('is-open')) {"
                        "  document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));"
                        "}"
                        "document.getElementById('cb-zoom-fit')?.click();"
                    ),
                )
            )
            _stop_proc(server_proc)
            server_proc = None

        # 3. Team Sync changelog and conflict screenshots
        if want("sync-changelog") or want("sync-conflict"):
            cl_ws, cf_ws = seeder.seed_sync_fixtures(tmp_dir / "sync-fixtures", Path(ac_bin))
            if want("sync-changelog"):
                server_proc, base_url = vqa.start_isolated_server(ac_bin, cl_ws, repo_root, tmp_dir / "srv-sync-cl")
                failures.extend(
                    _capture_view(
                        vqa,
                        cdp,
                        base_url,
                        out_dir / "sync-changelog.png",
                        "/sync?t=spectral-gap",
                        after_js="document.querySelector('form[action=\"/sync/run\"] button[type=\"submit\"]')?.click();",
                        ready_js="document.body.textContent.includes('Incoming math changelog')",
                    )
                )
                _stop_proc(server_proc)
                server_proc = None
            if want("sync-conflict"):
                server_proc, base_url = vqa.start_isolated_server(ac_bin, cf_ws, repo_root, tmp_dir / "srv-sync-cf")
                failures.extend(
                    _capture_view(
                        vqa,
                        cdp,
                        base_url,
                        out_dir / "sync-conflict.png",
                        "/sync?t=spectral-gap",
                        after_js="document.querySelector('form[action=\"/sync/run\"] button[type=\"submit\"]')?.click();",
                        ready_js="document.body.textContent.includes('Yours (local)') && document.querySelectorAll('.katex').length > 0",
                    )
                )
                _stop_proc(server_proc)
                server_proc = None

        cdp.close()
        if failures:
            print(f"\nFAILED with {len(failures)} screenshot issue(s).")
            return 1
        print(f"\nOK: captured screenshots into {out_dir}")
        return 0
    finally:
        _stop_proc(chrome_proc)
        _stop_proc(server_proc)
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
