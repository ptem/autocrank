#!/usr/bin/env python3
"""Zero-Node, stdlib-only Chrome DevTools Protocol (CDP) visual & geometry QA for autocrank.

Run inside `nix develop .#qa`:
    python3 ./scripts/visual-qa.py [--fast] [--views graph,library] [--themes dark] [--viewports 1728x1080]

Viewport presets (realistic browser inner dimensions):
    laptop / 1728x1080      16:10 1920x1200 in browser (primary / --fast default)
    1440p  / 2560x1320      16:9 2560x1440 in browser (included in full default run)
    1440p-2/3 / 1707x1320   2/3-width 1440p in browser (opt-in via --include-narrow or --viewports)
    half   / 1280x1320      half-width 1440p in browser (opt-in)

When `--url` is omitted, seeds a fresh fixture workspace via `scripts/seed-demo.sh`
and spawns `autocrank serve --host 127.0.0.1 --port 0` automatically.
"""

from __future__ import annotations

import argparse
import base64
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from _cdp_qa import (  # noqa: E402
    drain_cdp_errors,
    eval_js,
    find_chromium,
    format_exception_details,
    launch_chromium,
    navigate_and_wait,
    resolve_and_ensure_binary,
    start_isolated_server,
    stop_proc,
    verify_view,
    wait_raf_settled,
    wait_until,
)


VIEWPORT_PRESETS: dict[str, tuple[str, int, int]] = {
    "laptop": ("1728x1080", 1728, 1080),
    "primary": ("1728x1080", 1728, 1080),
    "1728x1080": ("1728x1080", 1728, 1080),
    "1440p": ("2560x1320", 2560, 1320),
    "qhd": ("2560x1320", 2560, 1320),
    "2560x1320": ("2560x1320", 2560, 1320),
    "1440p-2/3": ("1707x1320", 1707, 1320),
    "twothirds": ("1707x1320", 1707, 1320),
    "narrow": ("1707x1320", 1707, 1320),
    "1707x1320": ("1707x1320", 1707, 1320),
    "half": ("1280x1320", 1280, 1320),
    "1280x1320": ("1280x1320", 1280, 1320),
}


def parse_viewports(raw: str | None, fast: bool, include_narrow: bool) -> list[tuple[str, int, int]]:
    if raw:
        out: list[tuple[str, int, int]] = []
        seen: set[str] = set()
        for tok in raw.split(","):
            key = tok.strip().lower()
            if not key:
                continue
            if key in VIEWPORT_PRESETS:
                vp = VIEWPORT_PRESETS[key]
            elif "x" in key:
                parts = key.split("x", 1)
                try:
                    w, h = int(parts[0]), int(parts[1])
                except ValueError as exc:
                    raise SystemExit(f"Invalid viewport `{tok}` (expected preset or WxH)") from exc
                vp = (f"{w}x{h}", w, h)
            else:
                valid = ", ".join(sorted({"laptop", "1440p", "1440p-2/3", "half"}))
                raise SystemExit(f"Unknown viewport `{tok}` (expected {valid}, or WxH)")
            if vp[0] not in seen:
                seen.add(vp[0])
                out.append(vp)
        if not out:
            raise SystemExit("No viewports specified")
        return out
    if fast:
        vps = [VIEWPORT_PRESETS["laptop"]]
    else:
        vps = [VIEWPORT_PRESETS["laptop"], VIEWPORT_PRESETS["1440p"]]
    if include_narrow:
        vps.append(VIEWPORT_PRESETS["1440p-2/3"])
    return vps


def main() -> int:
    parser = argparse.ArgumentParser(description="Headless Chromium visual & geometry QA for autocrank")
    parser.add_argument("--out-dir", default=".agents/screenshots", help="Directory for captured PNGs")
    parser.add_argument("--url", default=None, help="Existing autocrank base URL (default: seed + spawn ephemeral server)")
    parser.add_argument("--fast", action="store_true", help="Quick iteration pass: 1728x1080 dark only, skipping Balmer and interactive suites unless requested")
    parser.add_argument("--views", default=None, help="Comma-separated view names or prefixes (e.g. graph,workbench,library-excerpt)")
    parser.add_argument("--themes", default=None, help="Comma-separated themes (dark,light)")
    parser.add_argument("--viewports", default=None, help="Comma-separated presets (laptop/1728x1080, 1440p/2560x1320, 1440p-2/3/1707x1320, half/1280x1320) or WxH")
    parser.add_argument("--include-narrow", action="store_true", help="Include 2/3-width 1440p (1707x1320) viewport in the run")
    parser.add_argument("--no-balmer", action="store_true", help="Skip Balmer theme captures")
    parser.add_argument("--no-interactive", action="store_true", help="Skip interactive HUD/sash/zero-reload checks")
    parser.add_argument("--interactive", action="store_true", help="Run interactive checks even with --fast")
    parser.add_argument("--no-build", action="store_true", help="Skip auto-building target/debug/autocrank when sources are newer")
    parser.add_argument("--list-views", action="store_true", help="Print available view names and viewport presets, then exit")
    args = parser.parse_args()

    # Note: Card/dead-end/excerpt previews render `.cb-preview-math-col.prose`, whereas
    # collapsed paper-stack previews (`render_source_preview_drawer`) render `.cb-stack-prev-list`
    # without `.prose` (wait on `#cb-preview-drawer.is-open .cb-stack-prev-list` if ever tested).
    all_checks: list[tuple[str, str, str | None, str | None]] = [
        ("workbench", "/t/spectral-gap/c/mixing-time-corollary", None, None),
        ("workbench-abstain", "/t/spectral-gap/c/small-prime-constant", None, None),
        ("workbench-audited", "/t/spectral-gap/c/flattening-lemma", None, None),
        ("workbench-stale", "/t/spectral-gap/c/quasirandom-multiplicity", None, None),
        ("workbench-lean", "/t/spectral-gap/c/quasirandom-multiplicity", "document.querySelector('[data-mode-btn=\"lean\"]').click()", "document.getElementById('split-ws').getAttribute('data-view-mode') === 'lean'"),
        ("workbench-frontier", "/t/spectral-gap?filter=frontier", None, None),
        ("workbench-dead-end", "/t/spectral-gap/c/dead-naive-girth-trace", None, None),
        ("graph", "/t/spectral-gap/graph", None, None),
        ("graph-sources", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()", "document.getElementById('cb-sources-btn').classList.contains('is-on')"),
        ("graph-sources-unfolded", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.querySelector('[data-toggle-stack]').click(); document.getElementById('cb-zoom-fit').click()", "document.querySelector('.cb-src-group-frame') !== null"),
        ("graph-dead-ends", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click()", "document.querySelector('.cb-dead-pop .cb-dead-row') !== null"),
        ("graph-dead-preview", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click(); document.querySelector('.cb-dead-pop .cb-dead-row').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null"),
        ("graph-pinned", "/t/spectral-gap/graph", "document.getElementById('cb-preview-btn').click(); document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('.cb-node.is-selected') !== null && !document.getElementById('cb-preview-drawer').classList.contains('is-open')"),
        ("graph-preview-drawer", "/t/spectral-gap/graph", "document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null"),
        ("graph-signoff-modal", "/t/spectral-gap/graph", "document.getElementById('cb-signoff-btn').click()", "document.querySelector('#cb-signoff-modal[open] .cb-modal-row') || (document.querySelector('#cb-signoff-modal[open] .cb-modal-empty') && !(document.getElementById('cb-modal-body')?.textContent || '').includes('Loading'))"),
        ("graph-swarm-modal", "/t/spectral-gap/graph", "document.getElementById('cb-swarm-btn').click()", "document.querySelector('#cb-swarm-modal[open]') && !(document.getElementById('cb-swarm-preflight-status')?.textContent || '').includes('Checking')"),
        ("graph-all", "/graph", None, None),
        ("notes-tex", "/t/spectral-gap/notes?file=spectral-gap-draft.tex", None, None),
        ("library-excerpt", "/library/bourgain-gamburd-2008/e/prop-4-1-trace", None, None),
        ("library-verified", "/library/bourgain-gamburd-2008/e/thm-3-4-flattening", None, None),
        ("ledger", "/t/spectral-gap/ledger", None, None),
        ("stats", "/stats?t=spectral-gap&scope=all", None, None),
        ("stats-detailed", "/stats?t=spectral-gap&scope=all&detail=full", None, None),
        ("settings", "/settings?t=spectral-gap&section=local", None, None),
        ("settings-custom-hex", "/settings?t=spectral-gap&section=local", "document.querySelector('input[name=\"theme\"][value=\"custom\"]').click(); document.getElementById('settings-custom-theme').scrollIntoView({block:'center'})", "(() => { const el = document.getElementById('settings-custom-theme'); return !!el && getComputedStyle(el).display !== 'none'; })()"),
        ("settings-workspace", "/settings?t=spectral-gap&section=workspace", None, None),
        ("settings-env", "/settings?t=spectral-gap&section=env", None, None),
        ("sync", "/sync?t=spectral-gap", None, None),
    ]

    if args.list_views:
        print("Views:")
        for name, path, _, _ in all_checks:
            print(f"  {name:26s} {path}")
        print("\nViewport presets:")
        print("  laptop / 1728x1080      16:10 1920x1200 in browser (primary / --fast default)")
        print("  1440p  / 2560x1320      16:9 2560x1440 in browser (full default)")
        print("  1440p-2/3 / 1707x1320   2/3-width 1440p in browser (opt-in)")
        print("  half   / 1280x1320      half-width 1440p in browser (opt-in)")
        return 0

    if args.views:
        wanted = [v.strip().lower() for v in args.views.split(",") if v.strip()]
        checks = [
            c for c in all_checks
            if any(c[0] == w or c[0].startswith(f"{w}-") for w in wanted)
        ]
        if not checks:
            raise SystemExit(f"No views matched --views={args.views!r}. Run with --list-views.")
    else:
        checks = all_checks

    if args.themes:
        themes = [t.strip().lower() for t in args.themes.split(",") if t.strip()]
        for t in themes:
            if t not in ("dark", "light"):
                raise SystemExit(f"Invalid theme `{t}` (expected dark or light)")
    else:
        themes = ["dark"] if args.fast else ["dark", "light"]

    viewports = parse_viewports(args.viewports, args.fast, args.include_narrow)
    run_balmer = not args.no_balmer and not args.fast and not args.views
    run_interactive = (not args.no_interactive) and (args.interactive or (not args.fast and not args.views))
    t_start = time.monotonic()

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    chromium_bin = find_chromium()
    tmp_dir = Path(tempfile.mkdtemp(prefix="autocrank-vqa-"))
    server_proc: subprocess.Popen[str] | None = None
    chrome_proc: subprocess.Popen[bytes] | None = None
    ac_bin: str | None = None
    ws_dir: Path | None = None

    try:
        if args.url:
            base_url = args.url.rstrip("/")
        else:
            ac_bin_path = resolve_and_ensure_binary(repo_root, no_build=args.no_build)
            ac_bin = str(ac_bin_path)
            ws_dir = tmp_dir / "workspace"
            seed_env = os.environ.copy()
            seed_env["AUTOCRANK_BIN"] = ac_bin
            subprocess.run(
                [str(repo_root / "scripts" / "seed-demo.sh"), str(ws_dir)],
                check=True,
                stdout=subprocess.DEVNULL,
                env=seed_env,
            )
            server_proc, base_url = start_isolated_server(ac_bin, ws_dir, repo_root, tmp_dir)

        chrome_proc, cdp = launch_chromium(chromium_bin, tmp_dir / "chrome-profile")

        failures: list[str] = []
        captured: list[str] = []

        # 0. V8 syntax/parse check over every first-party JS asset under assets/js/
        js_dir = repo_root / "assets" / "js"
        js_files = sorted(js_dir.glob("*.js")) if js_dir.is_dir() else []
        if not js_files:
            failures.append("js-compile-check: no files found under assets/js/*.js")
            print("[FAIL] js-compile-check                   -> no files found under assets/js/*.js")
        else:
            js_compile_errs: list[str] = []
            for js_file in js_files:
                res = cdp.call(
                    "Runtime.compileScript",
                    {
                        "expression": js_file.read_text(encoding="utf-8"),
                        "sourceURL": f"assets/js/{js_file.name}",
                        "persistScript": False,
                    },
                )
                if "exceptionDetails" in res:
                    msg = format_exception_details(res["exceptionDetails"])
                    js_compile_errs.append(f"{js_file.name}: {msg}")
            if js_compile_errs:
                for err in js_compile_errs:
                    failures.append(f"js-compile-check: {err}")
                    print(f"[FAIL] js-compile-check                   -> {err}")
            else:
                print(f"[PASS] js-compile-check                   -> compiled {len(js_files)} assets/js/*.js file(s) with 0 syntax errors")

        snap_views = {
            "workbench",
            "workbench-abstain",
            "workbench-audited",
            "workbench-stale",
            "workbench-lean",
            "workbench-frontier",
            "workbench-dead-end",
            "graph",
            "graph-sources",
            "graph-sources-unfolded",
            "graph-dead-ends",
            "graph-dead-preview",
            "graph-pinned",
            "graph-preview-drawer",
            "graph-signoff-modal",
            "graph-swarm-modal",
            "graph-all",
            "notes-tex",
            "library-excerpt",
            "library-verified",
            "ledger",
            "stats",
            "stats-detailed",
            "settings",
            "settings-custom-hex",
            "settings-workspace",
            "settings-env",
            "sync",
        }

        for theme in themes:
            cdp.call(
                "Emulation.setEmulatedMedia",
                {"features": [{"name": "prefers-color-scheme", "value": theme}]},
            )
            for vp_name, vw, vh in viewports:
                cdp.call(
                    "Emulation.setDeviceMetricsOverride",
                    {"width": vw, "height": vh, "deviceScaleFactor": 1, "mobile": False},
                )
                for name, path, after_js, ready_js in checks:
                    geom, page_fail = verify_view(
                        cdp,
                        base_url,
                        path,
                        after_js=after_js,
                        ready_js=ready_js,
                    )

                    tag = f"{name}-{vp_name}-{theme}"
                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")

                    should_snap = bool(args.views) or (name in snap_views)
                    if should_snap:
                        shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                        png_path = out_dir / f"{tag}.png"
                        png_path.write_bytes(base64.b64decode(shot["data"]))
                        captured.append(str(png_path))

        # Capture Balmer theme screenshots (dark + light at primary 1728x1080) with full verification
        if run_balmer:
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            for theme in themes:
                cdp.call(
                    "Emulation.setEmulatedMedia",
                    {"features": [{"name": "prefers-color-scheme", "value": theme}]},
                )
                for bname, bpath, bjs, bready in [
                    (
                        "balmer-workbench",
                        "/t/spectral-gap/c/mixing-time-corollary",
                        "document.documentElement.setAttribute('data-theme','balmer')",
                        "document.documentElement.getAttribute('data-theme') === 'balmer'",
                    ),
                    (
                        "balmer-graph-sources",
                        "/t/spectral-gap/graph",
                        "document.documentElement.setAttribute('data-theme','balmer'); document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()",
                        "document.documentElement.getAttribute('data-theme') === 'balmer' && document.getElementById('cb-sources-btn').classList.contains('is-on')",
                    ),
                ]:
                    geom, page_fail = verify_view(
                        cdp,
                        base_url,
                        bpath,
                        after_js=bjs,
                        ready_js=bready,
                    )
                    tag = f"{bname}-1728x1080-{theme}"
                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")
                    shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                    png_path = out_dir / f"{tag}.png"
                    png_path.write_bytes(base64.b64decode(shot["data"]))
                    captured.append(str(png_path))

        if run_interactive:
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            cdp.call(
                "Emulation.setEmulatedMedia",
                {"features": [{"name": "prefers-color-scheme", "value": "dark"}]},
            )

            def check_interactive_errors(suite_name: str) -> list[str]:
                net_errs, js_errs = drain_cdp_errors(cdp, base_url)
                out: list[str] = []
                if net_errs:
                    out.append(f"network errors: {net_errs}")
                if js_errs:
                    out.append(f"js errors: {js_errs}")
                for msg in out:
                    failures.append(f"{suite_name}: {msg}")
                    print(f"[FAIL] {suite_name:34s} -> {msg}")
                return out

            # 1. Board HUD, Layer -1 stacks, preview drawer, and hotkeys
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            gval = eval_js(
                cdp,
                """(() => {
                      const stage = document.getElementById('cb-stage');
                      const noClearBtn = !document.getElementById('cb-insp-clear');
                      // Drawer starts OPEN by default in empty state
                      const defaultOpen = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      const hasEmptyText = (document.getElementById('cb-preview-drawer')?.textContent || '').includes('No node selected.');
                      // Space closes then re-opens empty drawer
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
                      const closedBySpace = !document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
                      const reopenedBySpace = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      const card = document.querySelector('.cb-node[data-role="card"] .slot-foot');
                      if (card) card.click();
                      const hiddenSrcEdges = Array.from(document.querySelectorAll('.cb-edge.edge-source:not(.edge-suspect-source)')).filter(el => el.style.display !== 'none');
                      const leaked = hiddenSrcEdges.filter(el => parseFloat(getComputedStyle(el).opacity) > 0.01).length;
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift', bubbles: true }));
                      const peekAttr = document.getElementById('cb-viewport')?.getAttribute('data-peek-sources');
                      document.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift', bubbles: true }));
                      // Toggle Sources via S hotkey -> must NOT jump camera transform!
                      const tfBefore = stage ? stage.style.transform : '';
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 's', bubbles: true }));
                      const tfAfterSrc = stage ? stage.style.transform : '';
                      const srcOn = document.getElementById('cb-sources-btn')?.classList.contains('is-on');
                      const collapsedCount = document.querySelectorAll('.cb-src-stack-collapsed').length;
                      document.querySelector('[data-toggle-stack]')?.click();
                      const frame = document.querySelector('.cb-src-group-frame');
                      const frameCount = document.querySelectorAll('.cb-src-group-frame').length;
                      const frameH = frame ? parseFloat(frame.style.height) : 9999;
                      const sc = frame ? frame.querySelector('.cb-src-group-scroll') : null;
                      const canScroll = !!(sc && sc.scrollHeight > sc.clientHeight + 10);
                      const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
                      const edgeBefore = firstEdge ? firstEdge.getAttribute('d') : '';
                      if (sc) {
                        sc.scrollTop = 90;
                        sc.dispatchEvent(new Event('scroll'));
                      }
                      // Toggle Frontier via F hotkey -> must NOT jump camera transform!
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
                      const tfAfterFront = stage ? stage.style.transform : '';
                      const frontierOn = document.getElementById('cb-frontier-btn')?.classList.contains('is-on');
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
                      // Pin card -> Escape deselects while KEEPING drawer open (empty state)
                      if (card) card.click();
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
                      const stayedOpenOnEsc = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      if (card) card.click();
                      return {
                        noClearBtn, defaultOpen, hasEmptyText, closedBySpace, reopenedBySpace, stayedOpenOnEsc,
                        camStableSrc: tfBefore === tfAfterSrc,
                        camStableFront: tfBefore === tfAfterFront,
                        frameH, canScroll, edgeBefore,
                        total: hiddenSrcEdges.length, leaked, peekAttr, srcOn, collapsedCount, frameCount, frontierOn
                      };
                    })()""",
            ) or {}
            drawer_loaded = wait_until(
                cdp,
                "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null",
            )
            drawer_check = eval_js(
                cdp,
                """(() => {
                      const d = document.getElementById('cb-preview-drawer');
                      const mc = d?.querySelector('.cb-preview-math-col.prose');
                      const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
                      return {
                        hasMathCol: !!mc,
                        hasCtxCol: !!d?.querySelector('.cb-preview-ctx-col'),
                        mathFullWidth: mc ? (getComputedStyle(mc).maxWidth === 'none' && mc.getBoundingClientRect().width > window.innerWidth * 0.6) : false,
                        edgeAfter: firstEdge ? firstEdge.getAttribute('d') : '',
                        katexErrs: d?.querySelectorAll('.katex-error').length || 0
                      };
                    })()""",
            ) or {}
            edge_bent = bool(gval.get("edgeBefore")) and gval.get("edgeBefore") != drawer_check.get("edgeAfter")
            suite1_errs = check_interactive_errors("board-hud-stacks-drawer")
            if (
                not drawer_loaded
                or not gval.get("noClearBtn")
                or not gval.get("defaultOpen")
                or not gval.get("hasEmptyText")
                or not gval.get("closedBySpace")
                or not gval.get("reopenedBySpace")
                or not gval.get("stayedOpenOnEsc")
                or not gval.get("camStableSrc")
                or not gval.get("camStableFront")
                or not gval.get("canScroll")
                or gval.get("frameH", 9999) > 395
                or not edge_bent
                or gval.get("total", 0) == 0
                or gval.get("leaked", 1) != 0
                or gval.get("peekAttr") != "1"
                or not gval.get("srcOn")
                or gval.get("collapsedCount", 0) < 1
                or gval.get("frameCount", 0) < 1
                or not gval.get("frontierOn")
                or not drawer_check.get("hasMathCol")
                or not drawer_check.get("hasCtxCol")
                or not drawer_check.get("mathFullWidth")
                or drawer_check.get("katexErrs", 1) != 0
            ):
                failures.append(f"board-hud-stacks-drawer: drawer_loaded={drawer_loaded} unexpected {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
                print(f"[FAIL] board-hud-stacks-drawer            -> drawer_loaded={drawer_loaded} {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
            elif not suite1_errs:
                print(f"[PASS] board-hud-stacks-drawer            -> 0 leaked edges, 0 camera jump, default-open full-width drawer, scrollable {gval['frameH']}px stack + live-bending arrows ok")

            # 2. IDE drag-resizable sash + snap-collapse + double-click reset on Workbench
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            sash_box = eval_js(
                cdp,
                """(() => {
                      localStorage.removeItem('autocrank_left_w');
                      const rail = document.querySelector('.left-rail');
                      const sash = document.querySelector('[data-sash="left"]');
                      if (!rail || !sash) return null;
                      const r = sash.getBoundingClientRect();
                      return { w0: Math.round(rail.getBoundingClientRect().width), sx: r.left + r.width / 2, sy: r.top + 120 };
                    })()""",
            )
            sash_res = {"ok": False}
            if sash_box:
                sx = sash_box["sx"]
                sy = sash_box["sy"]
                cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": sx + 64, "y": sy, "buttons": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": sx + 64, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
                wait_raf_settled(cdp, frames=1)
                w_grow = eval_js(cdp, "Math.round(document.querySelector('.left-rail').getBoundingClientRect().width)") or 0
                sx2 = sx + 64
                cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx2, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 40, "y": sy, "buttons": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": 40, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
                wait_raf_settled(cdp, frames=1)
                collapsed = bool(eval_js(cdp, "document.querySelector('.shell-3col')?.getAttribute('data-hide-left') === '1'"))
                eval_js(
                    cdp,
                    "document.querySelector('[data-sash=\"left\"]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))",
                    return_by_value=False,
                )
                wait_raf_settled(cdp, frames=1)
                after_reset = eval_js(
                    cdp,
                    "({ restored: document.querySelector('.shell-3col')?.getAttribute('data-hide-left') !== '1', wReset: Math.round(document.querySelector('.left-rail').getBoundingClientRect().width) })",
                ) or {}
                sash_res = {
                    "ok": True,
                    "w0": sash_box["w0"],
                    "wGrow": w_grow,
                    "collapsed": collapsed,
                    "restored": after_reset.get("restored", False),
                    "wReset": after_reset.get("wReset", 0),
                }
            suite2_errs = check_interactive_errors("workbench-sash-drag-collapse")
            if (
                not sash_res.get("ok")
                or sash_res.get("wGrow", 0) <= sash_res.get("w0", 999) + 30
                or not sash_res.get("collapsed")
                or not sash_res.get("restored")
            ):
                failures.append(f"workbench-sash-drag-collapse: unexpected {sash_res!r}")
                print(f"[FAIL] workbench-sash-drag-collapse       -> {sash_res!r}")
            elif not suite2_errs:
                print(f"[PASS] workbench-sash-drag-collapse       -> {sash_res['w0']}px -> {sash_res['wGrow']}px -> collapsed -> reset {sash_res['wReset']}px")

            # 3. Unified collapsible Library tree status filters (All | Todo | Susp | Clean)
            navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace")
            lib_res = eval_js(
                cdp,
                """(() => {
                      const allCards = document.querySelectorAll('.lib-ex-card').length;
                      document.querySelector('[data-lib-filter="clean"]').click();
                      const cleanVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="todo"]').click();
                      const todoVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="suspect"]').click();
                      const suspVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="all"]').click();
                      const restoredVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      const previewPost = document.querySelector('textarea[name="raw_text"]')?.getAttribute('hx-post') || '';
                      const previewText = document.getElementById('ex-preview')?.textContent || '';
                      return { allCards, cleanVis, todoVis, suspVis, restoredVis, previewPost, hasRawFm: previewText.includes('+++') };
                    })()""",
            ) or {}
            suite3_errs = check_interactive_errors("library-tree-filters")
            if (
                lib_res.get("allCards", 0) < 6
                or lib_res.get("cleanVis", 0) < 5
                or lib_res.get("todoVis", 0) < 1
                or lib_res.get("suspVis", 0) < 1
                or lib_res.get("restoredVis") != lib_res.get("allCards")
                or not str(lib_res.get("previewPost", "")).endswith("/api/preview-excerpt")
                or lib_res.get("hasRawFm", True)
            ):
                failures.append(f"library-tree-filters: unexpected {lib_res!r}")
                print(f"[FAIL] library-tree-filters               -> {lib_res!r}")
            elif not suite3_errs:
                print(f"[PASS] library-tree-filters               -> all={lib_res['allCards']} clean={lib_res['cleanVis']} todo={lib_res['todoVis']} susp={lib_res['suspVis']}")

            # 4. Zero-reload Library excerpt + source switching, persistent PDF iframe, and popstate Back
            eval_js(
                cdp,
                """(() => {
                      window.__navToken = 'lib-alive-1';
                      const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                      if (f) f.__origFrame = true;
                      document.querySelector('.lib-ex-card[data-lib-source="bourgain-gamburd-2008"][data-lib-excerpt="sec-2-setup"]').click();
                    })()""",
                return_by_value=False,
            )
            lib_w1 = wait_until(
                cdp,
                "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'"
                " && document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt') === 'sec-2-setup'"
                " && document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length === 1"
                " && (document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.getAttribute('src') || '').includes('page=2')",
            )
            lib_nav1 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                      h1: document.querySelector('#lib-head-slot h1')?.textContent || '',
                      katex: document.querySelectorAll('#lib-left-slot .katex').length,
                      activeEx: document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt'),
                      activeFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame.is-active').length,
                      totalFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length
                    })""",
            ) or {}
            eval_js(
                cdp,
                """(() => {
                      const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                      if (f) f.__beforeSource = true;
                      document.querySelector('#lib-head-slot .lib-breadcrumb a[href="/library/bourgain-gamburd-2008"]').click();
                    })()""",
                return_by_value=False,
            )
            lib_w2 = wait_until(cdp, "document.getElementById('lib-pane')?.getAttribute('data-lib-mode') === 'source'")
            lib_nav2 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                      sameIframe: !!(document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.__beforeSource)
                    })""",
            ) or {}
            eval_js(cdp, "history.back()", return_by_value=False)
            lib_w3 = wait_until(cdp, "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'")
            lib_back = eval_js(
                cdp,
                "({ token: window.__navToken, path: location.pathname, mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode') })",
            ) or {}
            suite4_errs = check_interactive_errors("library-zero-reload-nav")
            if (
                not (lib_w1 and lib_w2 and lib_w3)
                or lib_nav1.get("token") != "lib-alive-1"
                or lib_nav1.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
                or lib_nav1.get("activeEx") != "sec-2-setup"
                or lib_nav1.get("katex", 0) < 1
                or lib_nav1.get("activeFrames") != 1
                or lib_nav1.get("totalFrames") != 1
                or lib_nav2.get("token") != "lib-alive-1"
                or lib_nav2.get("mode") != "source"
                or not lib_nav2.get("sameIframe")
                or lib_back.get("token") != "lib-alive-1"
                or lib_back.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
            ):
                failures.append(f"library-zero-reload-nav: waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
                print(f"[FAIL] library-zero-reload-nav            -> waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
            elif not suite4_errs:
                print("[PASS] library-zero-reload-nav            -> 0 reloads, same-PDF iframe preserved, popstate ok")

            # 5. Zero-reload Workbench card switching
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            eval_js(
                cdp,
                """(() => {
                      window.__navToken = 'wb-alive-1';
                      setRailWidth('right', 368, false);
                      document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]').click();
                    })()""",
                return_by_value=False,
            )
            wb_w1 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/cheeger-inequality' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/cheeger-inequality'")
            wb_nav1 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      h1: document.querySelector('#wb-center h1')?.textContent || '',
                      katex: document.querySelectorAll('#wb-center .katex').length,
                      activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                      rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                    })""",
            ) or {}
            eval_js(cdp, "history.back()", return_by_value=False)
            wb_w2 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/mixing-time-corollary' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/mixing-time-corollary'")
            wb_back = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                      rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                    })""",
            ) or {}
            suite5_errs = check_interactive_errors("workbench-zero-reload-nav")
            if (
                not (wb_w1 and wb_w2)
                or wb_nav1.get("token") != "wb-alive-1"
                or wb_nav1.get("path") != "/t/spectral-gap/c/cheeger-inequality"
                or wb_nav1.get("activeKey") != "spectral-gap/cheeger-inequality"
                or wb_nav1.get("katex", 0) < 1
                or abs(wb_nav1.get("rightW", 0) - 368) > 2
                or wb_back.get("token") != "wb-alive-1"
                or wb_back.get("path") != "/t/spectral-gap/c/mixing-time-corollary"
                or wb_back.get("activeKey") != "spectral-gap/mixing-time-corollary"
                or abs(wb_back.get("rightW", 0) - 368) > 2
            ):
                failures.append(f"workbench-zero-reload-nav: waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
                print(f"[FAIL] workbench-zero-reload-nav          -> waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
            elif not suite5_errs:
                print(f"[PASS] workbench-zero-reload-nav          -> 0 reloads, right rail {wb_nav1['rightW']}px preserved, popstate ok")

            # 6. Side-by-side Workbench Lean pane + soft-nav fallback to non-Lean card
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/quasirandom-multiplicity")
            lean_res = eval_js(
                cdp,
                """(() => {
                      window.__leanNavToken = 'lean-alive-1';
                      document.querySelector('.lean-inspect-btn').click();
                      const ws = document.getElementById('split-ws');
                      const prev = document.querySelector('.ws-preview-col');
                      const lean = document.querySelector('.ws-lean-col');
                      const ed = document.querySelector('.ws-editor-col');
                      const pr = prev ? prev.getBoundingClientRect() : null;
                      const lr = lean ? lean.getBoundingClientRect() : null;
                      return {
                        mode: ws?.getAttribute('data-view-mode') || '',
                        prevW: pr ? Math.round(pr.width) : 0,
                        leanW: lr ? Math.round(lr.width) : 0,
                        edHidden: !ed || getComputedStyle(ed).display === 'none',
                        targetLines: document.querySelectorAll('.ws-lean-col .lean-line.is-target').length,
                        katexErrsInLean: document.querySelectorAll('.ws-lean-col .katex-error, .ws-lean-col .katex').length,
                      };
                    })()""",
            ) or {}
            eval_js(
                cdp,
                "document.querySelector('.left-rail a.scard[data-card-key=\"spectral-gap/flattening-lemma\"]').click()",
                return_by_value=False,
            )
            lean_w = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/flattening-lemma' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/flattening-lemma'")
            lean_fallback = eval_js(
                cdp,
                """(() => {
                      const ws = document.getElementById('split-ws');
                      const ed = document.querySelector('.ws-editor-col');
                      const prev = document.querySelector('.ws-preview-col');
                      return {
                        token: window.__leanNavToken,
                        mode: ws?.getAttribute('data-view-mode') || '',
                        hasLeanBtn: !!document.querySelector('[data-mode-btn="lean"]'),
                        edW: ed ? Math.round(ed.getBoundingClientRect().width) : 0,
                        prevW: prev ? Math.round(prev.getBoundingClientRect().width) : 0,
                      };
                    })()""",
            ) or {}
            suite6_errs = check_interactive_errors("workbench-lean-pane")
            if (
                not lean_w
                or lean_res.get("mode") != "lean"
                or lean_res.get("prevW", 0) < 200
                or lean_res.get("leanW", 0) < 200
                or not lean_res.get("edHidden")
                or lean_res.get("targetLines", 0) < 1
                or lean_res.get("katexErrsInLean", 1) != 0
                or lean_fallback.get("token") != "lean-alive-1"
                or lean_fallback.get("mode") == "lean"
                or lean_fallback.get("hasLeanBtn")
                or lean_fallback.get("edW", 0) < 200
                or lean_fallback.get("prevW", 0) < 200
            ):
                failures.append(f"workbench-lean-pane: lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
                print(f"[FAIL] workbench-lean-pane                -> lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
            elif not suite6_errs:
                print(f"[PASS] workbench-lean-pane                -> side-by-side {lean_res['prevW']}px|{lean_res['leanW']}px, {lean_res['targetLines']} target line(s), soft-nav fallback={lean_fallback['mode']}")

            # 7. Clicking card title selects without navigating; corner link opens Workbench
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            sel_res = eval_js(
                cdp,
                """(() => {
                      const cards = Array.from(document.querySelectorAll('.cb-node[data-role="card"]'));
                      if (cards.length < 2) return { ok: false, count: cards.length };
                      const t0 = cards[0].querySelector('.cb-card-title');
                      const t1 = cards[1].querySelector('.cb-card-title');
                      if (t0) t0.click();
                      const firstSel = cards[0].classList.contains('is-selected');
                      const pathAfter1 = window.location.pathname;
                      if (t1) t1.click();
                      const secondSel = cards[1].classList.contains('is-selected') && !cards[0].classList.contains('is-selected');
                      const pathAfter2 = window.location.pathname;
                      return { ok: true, firstSel, secondSel, pathAfter1, pathAfter2 };
                    })()""",
            ) or {}
            cdp.events.clear()
            eval_js(
                cdp,
                "document.querySelector('.cb-node[data-role=\"card\"].is-selected a.cb-open-link').click()",
                return_by_value=False,
            )
            open_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
            wait_raf_settled(cdp, frames=1)
            nav_path = eval_js(cdp, "window.location.pathname") or ""
            suite7_errs = check_interactive_errors("board-select-and-open")
            if (
                not open_loaded
                or not sel_res.get("ok")
                or not sel_res.get("firstSel")
                or not sel_res.get("secondSel")
                or sel_res.get("pathAfter1") != "/t/spectral-gap/graph"
                or sel_res.get("pathAfter2") != "/t/spectral-gap/graph"
                or not re.match(r"^/t/[^/]+/c/[^/]+$", nav_path)
            ):
                failures.append(f"board-select-and-open: loaded={open_loaded} sel={sel_res!r} nav={nav_path!r}")
                print(f"[FAIL] board-select-and-open              -> loaded={open_loaded} sel={sel_res!r} nav={nav_path!r}")
            elif not suite7_errs:
                print(f"[PASS] board-select-and-open              -> title clicks select cleanly, corner link opens {nav_path}")

            # 8. Static export Ledger: verify zero root-absolute links after boot() and zero duplicate IDs in "By paper" mode
            if ws_dir is not None and ac_bin is not None:
                export_dir = tmp_dir / "static-export"
                subprocess.run(
                    [ac_bin, "--root", str(ws_dir), "export", "--out", str(export_dir)],
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
                ledger_file = export_dir / "t" / "spectral-gap" / "ledger" / "index.html"
                ledger_url = ledger_file.as_uri()
                loaded = navigate_and_wait(cdp, ledger_url)
                ready = wait_until(
                    cdp,
                    "document.querySelector('#conv-index-root .conv-entry') !== null",
                )
                export_res = eval_js(
                    cdp,
                    """(() => {
                          const rootLinksScope = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                          const paperBtn = document.querySelector('#conv-group-seg button[data-group="source"]');
                          if (paperBtn) paperBtn.click();
                          const rootLinksPaper = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                          const idCounts = Object.create(null);
                          const dupIds = [];
                          document.querySelectorAll('[id]').forEach(el => {
                            const id = el.id;
                            if (!id) return;
                            idCounts[id] = (idCounts[id] || 0) + 1;
                            if (idCounts[id] === 2) dupIds.push(id);
                          });
                          return {
                            entries: document.querySelectorAll('#conv-index-root .conv-entry').length,
                            rootLinksScope,
                            rootLinksPaper,
                            dupIds,
                            clickedPaper: !!paperBtn,
                          };
                        })()""",
                ) or {}
                suite8_net, suite8_js = drain_cdp_errors(cdp, export_dir.as_uri())
                suite8_errs: list[str] = []
                if not loaded or not ready:
                    suite8_errs.append(f"load failed (loaded={loaded}, ready={ready})")
                if suite8_net:
                    suite8_errs.append(f"network errors: {suite8_net}")
                if suite8_js:
                    suite8_errs.append(f"js errors: {suite8_js}")
                for msg in suite8_errs:
                    failures.append(f"static-export-ledger: {msg}")
                    print(f"[FAIL] static-export-ledger               -> {msg}")
                if (
                    not export_res.get("entries")
                    or export_res.get("rootLinksScope")
                    or export_res.get("rootLinksPaper")
                    or export_res.get("dupIds")
                    or not export_res.get("clickedPaper")
                ):
                    failures.append(f"static-export-ledger: {export_res!r}")
                    print(f"[FAIL] static-export-ledger               -> {export_res!r}")
                elif not suite8_errs:
                    print(f"[PASS] static-export-ledger               -> {export_res['entries']} entries, 0 root-absolute links, 0 duplicate IDs in By paper mode")

                # 8b. Static export Board over file://: verify assets/js/board.js boots without board-swarm.js
                board_file = export_dir / "t" / "spectral-gap" / "graph" / "index.html"
                board_url = board_file.as_uri()
                b_loaded = navigate_and_wait(cdp, board_url)
                b_ready = wait_until(
                    cdp,
                    "document.querySelectorAll('.cb-node[data-role=\"card\"]').length >= 2 && document.querySelector('#cb-board-data') !== null",
                )
                board_export_res = eval_js(
                    cdp,
                    """(() => {
                          const cards = Array.from(document.querySelectorAll('.cb-node[data-role="card"]'));
                          const titleBtn = cards[0]?.querySelector('.cb-card-title');
                          if (titleBtn) titleBtn.click();
                          const selected = !!(cards[0] && cards[0].classList.contains('is-selected'));
                          const inspVisible = !document.getElementById('cb-insp-detail')?.hidden;
                          const hasSwarmScript = !!document.querySelector('script[src*="board-swarm.js"]');
                          const rootLinks = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                          return {
                            cardCount: cards.length,
                            selected,
                            inspVisible,
                            hasSwarmScript,
                            rootLinks,
                          };
                        })()""",
                ) or {}
                suite8b_net, suite8b_js = drain_cdp_errors(cdp, export_dir.as_uri())
                suite8b_errs: list[str] = []
                if not b_loaded or not b_ready:
                    suite8b_errs.append(f"load failed (loaded={b_loaded}, ready={b_ready})")
                if suite8b_net:
                    suite8b_errs.append(f"network errors: {suite8b_net}")
                if suite8b_js:
                    suite8b_errs.append(f"js errors: {suite8b_js}")
                for msg in suite8b_errs:
                    failures.append(f"static-export-board: {msg}")
                    print(f"[FAIL] static-export-board                -> {msg}")
                if (
                    board_export_res.get("cardCount", 0) < 2
                    or not board_export_res.get("selected")
                    or not board_export_res.get("inspVisible")
                    or board_export_res.get("hasSwarmScript")
                    or board_export_res.get("rootLinks")
                ):
                    failures.append(f"static-export-board: {board_export_res!r}")
                    print(f"[FAIL] static-export-board                -> {board_export_res!r}")
                elif not suite8b_errs:
                    print(f"[PASS] static-export-board                -> {board_export_res['cardCount']} cards over file://, selection + inspector ok, 0 root-absolute links")

            # 9. Narrow 760x900 responsive stacking, right-rail clamp, and keyboard :focus-visible outline
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            rr_res = eval_js(
                cdp,
                """(() => {
                      const stack = document.querySelector('.rr-pinned-stack');
                      if (stack) {
                        for (let i = 0; i < 6; i++) {
                          const d = document.createElement('div');
                          d.className = 'rr-block';
                          d.style.minHeight = '90px';
                          d.textContent = 'Synthetic pinned alert #' + i;
                          stack.appendChild(d);
                        }
                      }
                      const body = document.querySelector('.rr-body');
                      return { rrBodyH: body ? Math.round(body.getBoundingClientRect().height) : 0 };
                    })()""",
            ) or {}
            navigate_and_wait(cdp, f"{base_url}/settings?t=spectral-gap&section=local")
            eval_js(
                cdp,
                """(() => {
                      const firstRadio = document.querySelector('.settings-radio-opt input[type="radio"]');
                      if (firstRadio) firstRadio.focus();
                    })()""",
                return_by_value=False,
            )
            # Dispatch a real Tab key event so Chromium enters keyboard focus-visible modality.
            cdp.call("Input.dispatchKeyEvent", {"type": "keyDown", "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9})
            cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9})
            focus_res = eval_js(
                cdp,
                """(() => {
                      const ae = document.activeElement;
                      const target = (ae && ae.matches('.settings-radio-opt input[type="radio"]')) ? ae.nextElementSibling : ae;
                      const cs = target ? getComputedStyle(target) : null;
                      return {
                        tag: ae ? ae.tagName : '',
                        outlineStyle: cs ? cs.outlineStyle : 'none',
                        outlineWidth: cs ? parseFloat(cs.outlineWidth || '0') : 0,
                      };
                    })()""",
            ) or {}
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 760, "height": 900, "deviceScaleFactor": 1, "mobile": False},
            )
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/quasirandom-multiplicity")
            narrow_lean = eval_js(
                cdp,
                """(() => {
                      document.querySelector('.lean-inspect-btn')?.click();
                      const prev = document.querySelector('.ws-preview-col')?.getBoundingClientRect();
                      const lean = document.querySelector('.ws-lean-col')?.getBoundingClientRect();
                      return {
                        prevBottom: prev ? Math.round(prev.bottom) : 0,
                        prevW: prev ? Math.round(prev.width) : 0,
                        leanTop: lean ? Math.round(lean.top) : 0,
                        leanW: lean ? Math.round(lean.width) : 0,
                      };
                    })()""",
            ) or {}
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            narrow_board = eval_js(
                cdp,
                """(() => {
                      const vp = document.querySelector('.cb-viewport')?.getBoundingClientRect();
                      return { vpH: vp ? Math.round(vp.height) : 0 };
                    })()""",
            ) or {}
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            suite9_errs = check_interactive_errors("narrow-responsive-and-a11y")
            if (
                rr_res.get("rrBodyH", 0) < 160
                or focus_res.get("outlineStyle") == "none"
                or focus_res.get("outlineWidth", 0) < 1.0
                or narrow_lean.get("leanW", 0) < 500
                or narrow_lean.get("leanTop", 0) < narrow_lean.get("prevBottom", 1) - 2
                or narrow_board.get("vpH", 0) < 360
            ):
                failures.append(
                    f"narrow-responsive-and-a11y: rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}"
                )
                print(
                    f"[FAIL] narrow-responsive-and-a11y         -> rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}"
                )
            elif not suite9_errs:
                print(
                    f"[PASS] narrow-responsive-and-a11y         -> rr-body={rr_res['rrBodyH']}px, focus outline={focus_res['outlineWidth']}px, 760px lean stacked ({narrow_lean['prevBottom']}->{narrow_lean['leanTop']}), board vp={narrow_board['vpH']}px"
                )

        cdp.close()
        elapsed = time.monotonic() - t_start
        print(f"\nCaptured {len(captured)} screenshot(s) in {out_dir} ({elapsed:.1f}s)")
        if failures:
            print(f"FAILED with {len(failures)} visual/geometry issue(s).")
            return 1
        print("OK: all visual and DOM geometry assertions passed.")
        return 0
    finally:
        stop_proc(chrome_proc)
        stop_proc(server_proc)
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
