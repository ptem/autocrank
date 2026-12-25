"""View catalog, viewport/theme/Balmer runner, V8 JS check, and visual QA orchestrator."""

from __future__ import annotations

import argparse
import base64
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any

from qa import REPO_ROOT
from qa.cdp import (
    SimpleCDPClient,
    find_chromium,
    format_exception_details,
    launch_chromium,
    stop_proc,
)
from qa.diff import VOLATILE_MASK_JS, run_visual_diff, save_baseline
from qa.fixtures import seed_showcase
from qa.harness import resolve_and_ensure_binary, start_isolated_server, verify_view
from qa.interactive_export import run_export_and_a11y_suites
from qa.interactive_flows import run_browser_flow_suites
from qa.interactive_library import run_library_read_suites
from qa.interactive_nav import run_nav_suites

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

# Tuple: (name, path, after_js, ready_js, extra_wait_s)
ALL_CHECKS: list[tuple[str, str, str | None, str | None, float]] = [
    ("card-studio-read", "/t/spectral-gap/graph?card=mixing-time-corollary", None, "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/mixing-time-corollary\"]') !== null && document.querySelectorAll('#card-modal .katex').length >= 1", 0.0),
    ("card-studio-edit", "/t/spectral-gap/graph?card=mixing-time-corollary", "(function go(){ var b = document.querySelector('#card-modal [data-cm-act=\"edit-card\"]'); if (b) b.click(); else setTimeout(go, 30); })()", "document.querySelector('#card-modal [data-cm-edit-form]') !== null && document.querySelector('#card-modal [data-cm-panel=\"preview\"]:not([hidden])') !== null && document.querySelectorAll('#cm-live-preview .katex').length >= 1", 0.0),
    ("card-studio-referee", "/t/spectral-gap/graph?card=mixing-time-corollary", "(function go(){ var b = document.querySelector('#card-modal [data-cm-tab=\"referee\"]'); if (b) b.click(); else setTimeout(go, 30); })()", "document.querySelector('#card-modal [data-cm-panel=\"referee\"]:not([hidden])') !== null", 0.0),
    ("card-studio-abstain", "/t/spectral-gap/graph?card=small-prime-constant", None, "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/small-prime-constant\"]') !== null", 0.0),
    ("card-studio-audited", "/t/spectral-gap/graph?card=flattening-lemma", None, "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/flattening-lemma\"]') !== null", 0.0),
    ("card-studio-lean", "/t/spectral-gap/graph?card=quasirandom-multiplicity", "(function go(){ var b = document.querySelector('#card-modal [data-cm-tab=\"lean\"]'); if (b) b.click(); else setTimeout(go, 30); })()", "document.querySelector('#card-modal [data-cm-panel=\"lean\"]:not([hidden])') !== null", 0.0),
    ("card-studio-dead-end", "/t/spectral-gap/graph?card=dead-naive-girth-trace", None, "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/dead-naive-girth-trace\"]') !== null", 0.0),
    ("card-studio-flagged-source", "/t/random-walks/graph?card=cutoff-window-conjecture", None, "document.querySelector('#card-modal[open] .source-scan-note') !== null", 0.0),
    ("graph", "/t/spectral-gap/graph", None, None, 0.0),
    ("graph-sources", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()", "document.getElementById('cb-sources-btn').classList.contains('is-on')", 0.0),
    ("graph-sources-unfolded", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.querySelector('[data-toggle-stack]').click(); document.getElementById('cb-zoom-fit').click()", "document.querySelector('.cb-src-group-frame') !== null", 0.0),
    ("graph-dead-ends", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click()", "document.querySelector('.cb-dead-pop .cb-dead-row') !== null", 0.0),
    ("graph-dead-preview", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click(); document.querySelector('.cb-dead-pop .cb-dead-row').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null", 0.0),
    ("graph-pinned", "/t/spectral-gap/graph", "document.getElementById('cb-preview-btn').click(); document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('.cb-node.is-selected') !== null && !document.getElementById('cb-preview-drawer').classList.contains('is-open')", 0.0),
    ("graph-preview-drawer", "/t/spectral-gap/graph", "document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null", 0.0),
    ("graph-signoff-modal", "/t/spectral-gap/graph", "document.getElementById('cb-signoff-btn').click()", "document.querySelector('#cb-signoff-modal[open] .cb-modal-row') || (document.querySelector('#cb-signoff-modal[open] .cb-modal-empty') && !(document.getElementById('cb-modal-body')?.textContent || '').includes('Loading'))", 0.0),
    ("graph-swarm-modal", "/t/spectral-gap/graph", "document.getElementById('cb-swarm-btn').click()", "document.querySelector('#cb-swarm-modal[open]') && !(document.getElementById('cb-swarm-preflight-status')?.textContent || '').includes('Checking')", 0.0),
    ("graph-all", "/graph", None, None, 0.0),
    ("manuscript", "/manuscript/sl2-spectral-gap", "sessionStorage.removeItem('autocrank_ms_loom_mode'); document.querySelector('[data-ms-loom-mode=\"fisheye\"]')?.click(); document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/cheeger-inequality:statement\"]')?.click()", "document.querySelector('.ms-card-slab.is-focused') !== null && document.querySelectorAll('#ms-loom-svg path').length >= 1", 0.0),
    ("manuscript-full", "/manuscript/sl2-spectral-gap", "document.querySelector('[data-ms-loom-mode=\"all\"]')?.click(); const s = document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]'); if (s) { s.scrollIntoView({block:'center'}); s.click(); }", "document.getElementById('ms-paper-doc').classList.contains('is-full-stream') && document.querySelectorAll('#ms-loom-svg path').length >= 1", 0.0),
    ("manuscript-gates", "/manuscript/sl2-spectral-gap", "document.querySelector('[data-ms-toggle-gates=\"1\"]')?.click()", "!document.getElementById('ms-right').hidden", 0.0),
    ("manuscript-diff", "/manuscript/sl2-spectral-gap", "document.querySelector('[data-ms-loom-mode=\"all\"]')?.click(); const s = document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/flattening-lemma:full\"]'); if (s) { s.scrollIntoView({block:'center'}); s.click(); } const b = document.querySelector('[data-ms-toggle-diff=\"spectral-gap/flattening-lemma:full\"]'); if (b) b.click();", "document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] .ms-diff-drawer') !== null", 0.0),
    ("manuscript-tex", "/manuscript/sl2-spectral-gap", "document.querySelector('[data-ms-toggle-raw=\"1\"]')?.click()", "!document.querySelector('[data-ms-panel=\"tex\"]').hidden", 0.0),
    ("manuscript-split-pdf", "/manuscript/sl2-spectral-gap", "document.querySelector('[data-ms-toggle-pdf=\"1\"]')?.click()", "(() => { const p = document.getElementById('ms-split-pdf-pane'); const s = document.getElementById('ms-pdf-stage'); const f = s?.querySelector('iframe.pdf-frame.is-active'); return !!p && !p.hidden && !!f && s.getAttribute('data-pdf-ready') !== '0'; })()", 1.0),
    ("notes-md", "/t/spectral-gap/notes?file=scratch.md", None, None, 0.0),
    ("lab-trail", "/t/spectral-gap/notes?file=explore-twisted-cayley.md", None, None, 0.0),
    ("notes-tex", "/t/spectral-gap/notes?file=spectral-gap-draft.tex", None, None, 0.0),
    ("notes-typ", "/t/spectral-gap/notes?file=spectral-gap-summary.typ", None, None, 0.0),
    ("library-sources", "/library", "localStorage.removeItem('autocrank_lib_sources_view'); document.querySelector('[data-src-view=\"cards\"]')?.click()", "document.querySelectorAll('.lib-src-row').length >= 3 && !document.getElementById('lib-preview-rail')", 0.0),
    ("library-table", "/library", "document.querySelector('[data-src-view=\"table\"]')?.click()", "document.querySelector('.lib-src-table tbody tr.data-row') !== null", 0.0),
    ("library-excerpt", "/library/bourgain-gamburd-2008/e/prop-4-1-trace", None, "document.getElementById('ex-bourgain-gamburd-2008__prop-4-1-trace') !== null && document.querySelectorAll('#lib-reader-scroll .katex').length >= 1", 0.0),
    ("library-verified", "/library/bourgain-gamburd-2008/e/thm-3-4-flattening", None, "(() => { const c = document.getElementById('lib-doc-canvas'); if (!c) return false; if (c.querySelector('img.lib-pdf-page-img')) return true; const f = c.querySelector('iframe.pdf-frame.is-active'); return !!f && c.querySelector('[data-pdf-ready=\"1\"]') !== null; })()", 0.8),
    ("library-transcript", "/library/iwaniec-kowalski-2004", None, "document.querySelector('#lib-doc-canvas .lib-transcript-body') !== null", 0.0),
    ("library-flagged", "/library/cutoff-preprint-2026", None, "(() => { const c = document.getElementById('lib-doc-canvas'); return !!c && !!document.querySelector('.lib-reader-alert .lib-notice-bar.err') && !!(c.querySelector('img.lib-pdf-page-img') || c.querySelector('iframe.pdf-frame.is-active')); })()", 0.8),
    ("library-verify", "/library?tab=verify", None, "(() => { if (document.querySelectorAll('#lib-verify-scroll .lib-ex-row').length < 1) return false; const stg = document.getElementById('lib-verify-pdf-stage'); if (!stg) return !!document.querySelector('#lib-source-col .lib-nosrc-card, #lib-source-col .lib-transcript-body'); return stg.getAttribute('data-pdf-ready') === '1' && !!stg.querySelector('img.lib-pdf-page-img, iframe.pdf-frame.is-active'); })()", 0.8),
    ("library-spools", "/library/@spectral-ref/00A1", None, "document.querySelectorAll('#lib-spools-detail .ac-cd-wrap').length >= 1 && document.querySelectorAll('#lib-spools-detail .katex').length >= 1 && document.querySelectorAll('#lib-spools-results .lib-spool-row').length >= 3", 0.0),
    ("ledger", "/t/spectral-gap/ledger", None, None, 0.0),
    ("stats", "/stats?t=spectral-gap&scope=all", None, None, 0.0),
    ("stats-detailed", "/stats?t=spectral-gap&scope=all&detail=full", None, None, 0.0),
    ("settings", "/settings?t=spectral-gap&section=local", None, None, 0.0),
    ("settings-overlay", "/t/spectral-gap/graph", "document.querySelector('[data-settings-trigger=\"1\"]').click()", "document.querySelector('#settings-dialog[open] [data-settings-root=\"1\"]') !== null", 0.0),
    ("settings-custom-hex", "/settings?t=spectral-gap&section=local", "const r = document.querySelector('input[name=\"theme\"][value=\"custom\"]'); if (r) r.checked = true; const p = document.getElementById('settings-custom-theme'); if (p) { p.style.display = ''; p.scrollIntoView({block:'center'}); }", "(() => { const el = document.getElementById('settings-custom-theme'); return !!el && getComputedStyle(el).display !== 'none'; })()", 0.0),
    ("settings-workspace", "/settings?t=spectral-gap&section=workspace", None, None, 0.0),
    ("settings-sandbox", "/settings?t=spectral-gap&section=sandbox", None, "document.querySelector('[data-settings-panel=\"sandbox\"]:not([hidden])') !== null", 0.0),
    ("settings-env", "/settings?t=spectral-gap&section=env", None, None, 0.0),
    ("sync", "/sync?t=spectral-gap", None, None, 0.0),
]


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
    vps = [VIEWPORT_PRESETS["laptop"]] if fast else [VIEWPORT_PRESETS["laptop"], VIEWPORT_PRESETS["1440p"]]
    if include_narrow:
        vps.append(VIEWPORT_PRESETS["1440p-2/3"])
    return vps


def _check_js_compile(cdp: SimpleCDPClient, repo_root: Path, failures: list[str]) -> None:
    js_dir = repo_root / "assets" / "js"
    js_files = sorted(js_dir.glob("*.js")) if js_dir.is_dir() else []
    if not js_files:
        failures.append("js-compile-check: no files found under assets/js/*.js")
        print("[FAIL] js-compile-check                   -> no files found under assets/js/*.js")
        return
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
            js_compile_errs.append(f"{js_file.name}: {format_exception_details(res['exceptionDetails'])}")
    if js_compile_errs:
        for err in js_compile_errs:
            failures.append(f"js-compile-check: {err}")
            print(f"[FAIL] js-compile-check                   -> {err}")
    else:
        print(f"[PASS] js-compile-check                   -> compiled {len(js_files)} assets/js/*.js file(s) with 0 syntax errors")


def run_visual_qa(args: argparse.Namespace) -> int:
    if args.list_views:
        print("Views:")
        for name, path, _, _, _ in ALL_CHECKS:
            print(f"  {name:26s} {path}")
        print("\nViewport presets:")
        print("  laptop / 1728x1080      16:10 1920x1200 in browser (primary / --fast default)")
        print("  1440p  / 2560x1320      16:9 2560x1440 in browser (full default)")
        print("  1440p-2/3 / 1707x1320   2/3-width 1440p in browser (opt-in)")
        print("  half   / 1280x1320      half-width 1440p in browser (opt-in)")
        return 0

    if args.views:
        wanted = [v.strip().lower() for v in args.views.split(",") if v.strip()]
        checks = [c for c in ALL_CHECKS if any(c[0] == w or c[0].startswith(f"{w}-") for w in wanted)]
        if not checks:
            raise SystemExit(f"No views matched --views={args.views!r}. Run with --list-views.")
    else:
        checks = ALL_CHECKS

    if args.themes:
        themes = [t.strip().lower() for t in args.themes.split(",") if t.strip()]
        for t in themes:
            if t not in ("dark", "light"):
                raise SystemExit(f"Invalid theme `{t}` (expected dark or light)")
    else:
        themes = ["dark"] if args.fast else ["dark", "light"]

    interactive_only = bool(getattr(args, "interactive_only", False))
    if interactive_only and args.no_interactive:
        raise SystemExit("--interactive-only cannot be combined with --no-interactive")
    if interactive_only and (args.views or args.save_baseline or args.diff_baseline):
        raise SystemExit("--interactive-only cannot be combined with --views, --save-baseline, or --diff-baseline")

    viewports = parse_viewports(args.viewports, args.fast, args.include_narrow)
    run_views = not interactive_only
    run_balmer = run_views and not args.no_balmer and not args.fast and not args.views
    run_interactive = interactive_only or ((not args.no_interactive) and (args.interactive or (not args.fast and not args.views)))
    mask_volatile = bool(args.save_baseline or args.diff_baseline)
    no_screenshots = bool(getattr(args, "no_screenshots", False))
    if no_screenshots and mask_volatile:
        raise SystemExit("--no-screenshots cannot be combined with --save-baseline or --diff-baseline")
    t_start = time.monotonic()

    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = REPO_ROOT / out_dir
    if run_views and not no_screenshots:
        out_dir.mkdir(parents=True, exist_ok=True)
    baseline_dir = Path(args.baseline_dir)
    if not baseline_dir.is_absolute():
        baseline_dir = REPO_ROOT / baseline_dir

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
            # Live views read assets/ from disk via AUTOCRANK_DEV_ASSETS; only rebuild Rust on
            # assets/ edits when running interactive static-export suites that test embedded bytes.
            ac_bin_path = resolve_and_ensure_binary(
                REPO_ROOT,
                no_build=args.no_build,
                include_assets=run_interactive,
            )
            ac_bin = str(ac_bin_path)
            ws_dir = tmp_dir / "workspace"
            seed_showcase(ws_dir, ac_bin_path)
            server_proc, base_url = start_isolated_server(ac_bin, ws_dir, REPO_ROOT, tmp_dir)

        chrome_proc, cdp = launch_chromium(chromium_bin, tmp_dir / "chrome-profile")
        failures: list[str] = []
        captured: list[str] = []

        _check_js_compile(cdp, REPO_ROOT, failures)

        pre_js = VOLATILE_MASK_JS if mask_volatile else None
        if run_views:
            for theme in themes:
                cdp.call("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": theme}]})
                for vp_name, vw, vh in viewports:
                    cdp.call("Emulation.setDeviceMetricsOverride", {"width": vw, "height": vh, "deviceScaleFactor": 1, "mobile": False})
                    for name, path, after_js, ready_js, extra_wait in checks:
                        geom, page_fail = verify_view(
                            cdp,
                            base_url,
                            path,
                            after_js=after_js,
                            ready_js=ready_js,
                            pre_capture_js=pre_js,
                            extra_wait_s=extra_wait if mask_volatile else (0.3 if extra_wait > 0 else 0.0),
                        )
                        tag = f"{name}-{vp_name}-{theme}"
                        status_lbl = "PASS" if not page_fail else "FAIL"
                        print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")
                        if not no_screenshots:
                            shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                            png_path = out_dir / f"{tag}.png"
                            png_path.write_bytes(base64.b64decode(shot["data"]))
                            captured.append(str(png_path))

        if run_balmer:
            cdp.call("Emulation.setDeviceMetricsOverride", {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False})
            for theme in themes:
                cdp.call("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": theme}]})
                for bname, bpath, bjs, bready in [
                    ("balmer-card-studio", "/t/spectral-gap/graph?card=mixing-time-corollary", "document.documentElement.setAttribute('data-theme','balmer')", "document.documentElement.getAttribute('data-theme') === 'balmer' && document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/mixing-time-corollary\"]') !== null"),
                    ("balmer-graph-sources", "/t/spectral-gap/graph", "document.documentElement.setAttribute('data-theme','balmer'); document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()", "document.documentElement.getAttribute('data-theme') === 'balmer' && document.getElementById('cb-sources-btn').classList.contains('is-on')"),
                    ("balmer-library-sources", "/library", "localStorage.removeItem('autocrank_lib_sources_view'); document.documentElement.setAttribute('data-theme','balmer'); document.querySelector('[data-src-view=\"cards\"]')?.click()", "document.documentElement.getAttribute('data-theme') === 'balmer' && document.querySelectorAll('.lib-src-row').length >= 3"),
                ]:
                    geom, page_fail = verify_view(cdp, base_url, bpath, after_js=bjs, ready_js=bready, pre_capture_js=pre_js)
                    tag = f"{bname}-1728x1080-{theme}"
                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    for f in page_fail:
                        print(f"       -> {f}")
                        failures.append(f"{tag}: {f}")
                    if not no_screenshots:
                        shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                        png_path = out_dir / f"{tag}.png"
                        png_path.write_bytes(base64.b64decode(shot["data"]))
                        captured.append(str(png_path))

        if run_interactive:
            # Clear accumulated screenshot captures so Chromium's 50-entry history cap never prunes interactive popstate tests.
            cdp.call("Page.resetNavigationHistory")
            cdp.call("Emulation.setDeviceMetricsOverride", {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False})
            cdp.call("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": "dark"}]})
            run_nav_suites(cdp, base_url, failures)
            run_library_read_suites(cdp, base_url, failures)
            run_export_and_a11y_suites(cdp, base_url, ws_dir, ac_bin, tmp_dir, failures)
            run_browser_flow_suites(cdp, ws_dir, ac_bin, REPO_ROOT, tmp_dir, failures)

        if args.save_baseline:
            n_saved = save_baseline(captured, baseline_dir)
            print(f"[INFO] Saved {n_saved} baseline PNG(s) to {baseline_dir}")

        if args.diff_baseline:
            report_path = out_dir / "diff-report.html"
            changed, unchanged, missing = run_visual_diff(
                cdp,
                captured,
                baseline_dir,
                report_path,
                channel_tol=args.diff_tol,
                pct_threshold=args.diff_pct,
            )
            print(
                f"[DIFF] changed={len(changed)} unchanged={unchanged} missing_baseline={missing} -> {report_path}"
            )
            for row in changed:
                print(f"       diff: {row['name']} ({row['pct']:.3f}%, {row['changedPixels']} px)")
            if args.fail_on_diff and changed:
                failures.append(f"visual-diff: {len(changed)} view(s) changed above {args.diff_pct}%")

        cdp.close()
        elapsed = time.monotonic() - t_start
        if interactive_only:
            print(f"\nVerified interactive browser suites ({elapsed:.1f}s)")
        elif no_screenshots:
            print(f"\nVerified {len(checks) * len(themes) * len(viewports) + (3 * len(themes) if run_balmer else 0)} view(s) without screenshots ({elapsed:.1f}s)")
        else:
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
