#!/usr/bin/env python3
"""Reproducibly regenerate all 21 `docs/images/*.png` screenshots from the showcase fixtures.

Run via cached direnv (preferred) or `nix develop .#qa`:
    direnv exec . python3 ./scripts/capture-docs-screenshots.py [--only stats-share,cards-workbench-anatomy]

Every screenshot is captured at 1728x1080 in standard dark theme (except
`workbench-balmer-light.png` in Balmer light theme), verified against zero horizontal/vertical
viewport overflow, zero KaTeX errors, and zero local HTTP/JS errors.
"""

from __future__ import annotations

import argparse
import base64
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from qa import fixtures as seeder  # noqa: E402
from qa.cdp import (  # noqa: E402
    SimpleCDPClient,
    eval_js,
    find_chromium,
    launch_chromium,
    stop_proc,
)
from qa.harness import (  # noqa: E402
    resolve_and_ensure_binary,
    start_isolated_server,
    verify_view,
)


def _capture_view(
    cdp: SimpleCDPClient,
    base_url: str,
    out_path: Path,
    url_path: str,
    *,
    theme: str = "dark",
    after_js: str | None = None,
    ready_js: str | None = None,
    post_ready_js: str | None = None,
    expect_navigation: bool = False,
    extra_wait_s: float = 0.0,
) -> list[str]:
    cdp.call(
        "Emulation.setEmulatedMedia",
        {"features": [{"name": "prefers-color-scheme", "value": theme}]},
    )
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
    )
    geom, errs = verify_view(
        cdp,
        base_url,
        url_path,
        after_js=after_js,
        ready_js=ready_js,
        expect_navigation=expect_navigation,
        load_timeout=10.0,
        ready_timeout=8.0,
        extra_wait_s=extra_wait_s,
        drain_wait_s=0.03,
    )
    if post_ready_js:
        eval_js(cdp, post_ready_js, return_by_value=False)

    shot = cdp.call("Page.captureScreenshot", {"format": "png"})
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(base64.b64decode(shot["data"]))
    status = "PASS" if not errs else "FAIL"
    print(f"[{status}] {out_path.name:34s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
    for e in errs:
        print(f"       -> {e}")
    return [f"{out_path.name}: {e}" for e in errs]


def main() -> int:
    parser = argparse.ArgumentParser(description="Capture all docs/images/*.png screenshots from showcase fixtures")
    parser.add_argument("--out-dir", default="docs/images", help="Output directory for PNGs (default: docs/images)")
    parser.add_argument("--only", default=None, help="Comma-separated image basenames (without .png) to capture")
    parser.add_argument("--no-build", action="store_true", help="Skip checking/building target/debug/autocrank")
    parser.add_argument(
        "--allow-mock-lean",
        action="store_true",
        help="Allow synthetic Lean 4 receipts when `lean` is absent from PATH",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir

    only: set[str] | None = None
    if args.only:
        only = {tok.strip().removesuffix(".png") for tok in args.only.split(",") if tok.strip()}

    def want(name: str) -> bool:
        return only is None or name in only

    ac_bin = resolve_and_ensure_binary(repo_root, no_build=args.no_build)

    chromium_bin = find_chromium()
    tmp_dir = Path(tempfile.mkdtemp(prefix="autocrank-docs-shots-"))
    chrome_proc: subprocess.Popen[bytes] | None = None
    server_proc: subprocess.Popen[str] | None = None
    failures: list[str] = []

    try:
        chrome_proc, cdp = launch_chromium(chromium_bin, tmp_dir / "chrome-profile")

        # 1. Core showcase screenshots (18 images)
        # Note: Loaded card/dead-end/excerpt previews carry `.cb-preview-math-col.prose`;
        # collapsed paper-stack previews use `.cb-stack-prev-list` without `.prose`.
        showcase_shots: list[dict[str, Any]] = [
            {
                "name": "cards-board-overview",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "document.getElementById('cb-sources-btn').click();"
                    "document.getElementById('cb-zoom-fit').click();"
                    "document.querySelector('.cb-node[data-card-key=\"spectral-gap/cheeger-inequality\"] .cb-card-title').click();"
                ),
                "ready_js": "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null && document.querySelectorAll('#cb-preview-drawer .katex').length > 0",
            },
            {
                "name": "cards-board-sources",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "if (document.getElementById('cb-preview-drawer').classList.contains('is-open')) {"
                    "  document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));"
                    "}"
                    "document.getElementById('cb-sources-btn').click();"
                    "document.querySelector('[data-toggle-stack]').click();"
                    "document.getElementById('cb-zoom-fit').click();"
                ),
                "ready_js": "document.querySelector('.cb-src-group-frame') !== null",
            },
            {
                "name": "cards-workbench-anatomy",
                "path": "/t/spectral-gap/graph?card=mixing-time-corollary",
                "after_js": None,
                "ready_js": "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/mixing-time-corollary\"]') !== null && document.querySelectorAll('#card-modal .katex').length >= 1",
            },
            {
                "name": "cards-library-src",
                "path": "/library/bourgain-gamburd-2008/e/prop-4-1-trace",
                "after_js": None,
                "ready_js": "(() => { const c = document.getElementById('lib-doc-canvas'); return !!c && !!(c.querySelector('img.lib-pdf-page-img') || c.querySelector('iframe.pdf-frame.is-active')); })()",
                "extra_wait_s": 0.8,
            },
            {
                "name": "cards-signoff-modal",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "if (document.getElementById('cb-preview-drawer').classList.contains('is-open')) {"
                    "  document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));"
                    "}"
                    "document.getElementById('cb-sources-btn').click();"
                    "document.getElementById('cb-zoom-fit').click();"
                    "document.getElementById('cb-signoff-btn').click();"
                ),
                "ready_js": "document.querySelector('#cb-signoff-modal[open] .cb-modal-row') !== null",
            },
            {
                "name": "workbench-dark",
                "path": "/t/spectral-gap/graph?card=cheeger-inequality",
                "after_js": None,
                "ready_js": "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/cheeger-inequality\"]') !== null && document.querySelectorAll('#card-modal .katex').length >= 1",
            },
            {
                "name": "workbench-balmer-light",
                "path": "/t/spectral-gap/graph?card=cheeger-inequality",
                "theme": "light",
                "after_js": "document.documentElement.setAttribute('data-theme', 'balmer');",
                "ready_js": "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/cheeger-inequality\"]') !== null && document.querySelectorAll('#card-modal .katex').length >= 1",
            },
            {
                "name": "workbench-split-conventions",
                "path": "/t/spectral-gap/graph?card=mixing-time-corollary",
                "after_js": "(function go(){ var b = document.querySelector('#card-modal [data-cm-act=\"edit-card\"]'); if (b) b.click(); else setTimeout(go, 30); })()",
                "ready_js": "document.querySelector('#card-modal [data-cm-edit-form]') !== null && document.querySelector('#card-modal [data-cm-panel=\"preview\"]:not([hidden])') !== null && document.querySelectorAll('#cm-live-preview .katex').length >= 1",
            },
            {
                "name": "crank-board-workspace",
                "path": "/graph",
                "after_js": (
                    "document.getElementById('cb-zoom-fit').click();"
                    "document.querySelector('.cb-node[data-card-key=\"spectral-gap/mixing-time-corollary\"] .cb-card-title').click();"
                ),
                "ready_js": "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null && document.querySelectorAll('#cb-preview-drawer .katex').length > 0",
            },
            {
                "name": "conventions-ledger",
                "path": "/t/spectral-gap/ledger",
            },
            {
                "name": "research-lab",
                "path": "/t/spectral-gap/notes?file=explore-twisted-cayley.md",
                "after_js": (
                    "document.querySelector('[data-mode-btn=\"preview\"]')?.click();"
                    "document.querySelector('[data-open-bench=\"script\"]')?.click();"
                ),
                "ready_js": "document.querySelector('#split-ws[data-view-mode=\"preview\"]') !== null && document.querySelectorAll('#note-preview-body .katex').length >= 1 && document.querySelector('#lab-staged-banner:not([hidden])') !== null && document.querySelector('#lab-side-bench [data-bench-tab=\"script\"][aria-selected=\"true\"]') !== null && !document.querySelector('.lab-shell')?.hasAttribute('data-hide-right')",
                "extra_wait_s": 0.4,
            },
            {
                "name": "dead-ends-board",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "document.getElementById('cb-zoom-fit').click();"
                    "document.getElementById('cb-dead-btn').click();"
                    "document.querySelector('.cb-dead-skirt-btn').click();"
                    "document.querySelector('.cb-dead-pop .cb-dead-row').click();"
                ),
                "ready_js": "document.querySelector('.cb-dead-pop .cb-dead-row') !== null && document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null",
            },
            {
                "name": "library-verifier",
                "path": "/library?tab=verify",
                "ready_js": "(() => { if (document.querySelectorAll('#lib-verify-scroll .lib-ex-row').length < 1) return false; const stg = document.getElementById('lib-verify-pdf-stage'); if (!stg) return !!document.querySelector('#lib-source-col .lib-nosrc-card, #lib-source-col .lib-transcript-body'); return stg.getAttribute('data-pdf-ready') === '1' && !!stg.querySelector('img.lib-pdf-page-img, iframe.pdf-frame.is-active'); })()",
                "extra_wait_s": 0.8,
            },
            {
                "name": "library-spools",
                "path": "/library/@spectral-ref/00A1",
                "ready_js": "document.querySelectorAll('#lib-spools-detail .ac-cd-wrap').length >= 1 && document.querySelectorAll('#lib-spools-detail .katex').length >= 1 && document.querySelectorAll('#lib-spools-results .lib-spool-row').length >= 3",
            },
            {
                "name": "manuscript-editor",
                "path": "/manuscript/sl2-spectral-gap",
                "after_js": (
                    "sessionStorage.removeItem('autocrank_ms_loom_mode');"
                    "document.querySelector('[data-ms-loom-mode=\"fisheye\"]')?.click();"
                    "document.querySelector('[data-ms-rib=\"sec-3\"]')?.click();"
                    "document.querySelector('[data-ms-fold-proof=\"random-walks/l2-to-l1-reduction:full\"]')?.click();"
                    "document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]')?.click();"
                    "document.querySelector('[data-ms-pin-slot=\"spectral-gap/cheeger-inequality:statement\"]')?.click();"
                ),
                "ready_js": "document.querySelector('.ms-card-slab.is-focused') !== null && document.querySelectorAll('#ms-loom-svg path').length >= 1 && document.querySelectorAll('#ms-paper-doc .katex').length > 0 && !document.getElementById('ms-float-dock').hidden",
            },
            {
                "name": "stats-share",
                "path": "/stats?t=spectral-gap&scope=all",
            },
            {
                "name": "settings-local",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "const a = document.querySelector('[data-settings-trigger=\"1\"]');"
                    "if (a) { a.href = '/settings?t=spectral-gap&section=appearance&scope=repo'; a.click(); }"
                ),
                "ready_js": "document.querySelector('#settings-dialog[open] [data-settings-root=\"1\"][data-settings-scope=\"repo\"]') !== null",
            },
            {
                "name": "settings-sandbox",
                "path": "/t/spectral-gap/graph",
                "after_js": (
                    "const a = document.querySelector('[data-settings-trigger=\"1\"]');"
                    "if (a) { a.href = '/settings?t=spectral-gap&section=sandbox&scope=repo'; a.click(); }"
                    "(function openAdv(){ const d = document.querySelector('#settings-dialog[open] [data-settings-panel=\"sandbox\"] details.settings-sb-details'); if (d) d.open = true; else setTimeout(openAdv, 30); })()"
                ),
                "ready_js": "document.querySelector('#settings-dialog[open] [data-settings-panel=\"sandbox\"]:not([hidden]) details.settings-sb-details[open]') !== null",
            },
        ]

        if any(want(s["name"]) for s in showcase_shots):
            ws_dir = tmp_dir / "showcase"
            seeder.seed_showcase(ws_dir, ac_bin, require_lean=not args.allow_mock_lean)
            server_proc, base_url = start_isolated_server(ac_bin, ws_dir, repo_root, tmp_dir / "srv-showcase")
            for s in showcase_shots:
                if not want(s["name"]):
                    continue
                failures.extend(
                    _capture_view(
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
            stop_proc(server_proc)
            server_proc = None

        # 2. 56-card, 5-thread Crank Board stress screenshot
        if want("crank-board-stress"):
            stress_dir = tmp_dir / "stress"
            seeder.seed_stress_workspace(stress_dir, ac_bin)
            server_proc, base_url = start_isolated_server(ac_bin, stress_dir, repo_root, tmp_dir / "srv-stress")
            failures.extend(
                _capture_view(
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
            stop_proc(server_proc)
            server_proc = None

        # 3. Team Sync changelog and conflict screenshots
        if want("sync-changelog") or want("sync-conflict"):
            cl_ws, cf_ws = seeder.seed_sync_fixtures(tmp_dir / "sync-fixtures", ac_bin)
            mask_sync_remote_js = (
                "document.querySelectorAll('.sync-bar code').forEach(el => {"
                "  if (el.textContent && el.textContent.includes('sync-fixtures')) {"
                "    el.textContent = 'github.com/team/spectral-expansion.git';"
                "  }"
                "});"
            )
            if want("sync-changelog"):
                server_proc, base_url = start_isolated_server(ac_bin, cl_ws, repo_root, tmp_dir / "srv-sync-cl")
                failures.extend(
                    _capture_view(
                        cdp,
                        base_url,
                        out_dir / "sync-changelog.png",
                        "/sync?t=spectral-gap",
                        after_js="document.querySelector('form[action=\"/sync/run\"] button[type=\"submit\"]').click();",
                        ready_js="document.body.textContent.includes('Incoming math changelog')",
                        post_ready_js=mask_sync_remote_js,
                        expect_navigation=True,
                    )
                )
                stop_proc(server_proc)
                server_proc = None
            if want("sync-conflict"):
                server_proc, base_url = start_isolated_server(ac_bin, cf_ws, repo_root, tmp_dir / "srv-sync-cf")
                failures.extend(
                    _capture_view(
                        cdp,
                        base_url,
                        out_dir / "sync-conflict.png",
                        "/sync?t=spectral-gap",
                        after_js="document.querySelector('form[action=\"/sync/run\"] button[type=\"submit\"]').click();",
                        ready_js=(
                            "document.body.textContent.includes('Yours (local)') && "
                            "document.body.textContent.includes('Theirs (origin/main)') && "
                            "document.querySelectorAll('.sync-diff-code').length >= 2 && "
                            "document.querySelectorAll('.sync-diff-code .katex').length === 0"
                        ),
                        post_ready_js=mask_sync_remote_js,
                        expect_navigation=True,
                    )
                )
                stop_proc(server_proc)
                server_proc = None

        cdp.close()
        if failures:
            print(f"\nFAILED with {len(failures)} screenshot issue(s).")
            return 1
        print(f"\nOK: captured screenshots into {out_dir}")
        return 0
    finally:
        stop_proc(chrome_proc)
        stop_proc(server_proc)
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
