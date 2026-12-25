#!/usr/bin/env python3
"""Zero-Node, stdlib-only Chrome DevTools Protocol (CDP) visual, interactive, and diff QA for autocrank.

Run via cached direnv (preferred inside sandbox) or `nix develop .#qa`:
    direnv exec . python3 ./scripts/visual-qa.py [--fast] [--interactive] [--views graph,library] [--save-baseline | --diff-baseline]
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from qa.visual import run_visual_qa  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description="Headless Chromium visual, interactive, and diff QA for autocrank")
    parser.add_argument("--out-dir", default=".agents/screenshots", help="Directory for captured PNGs")
    parser.add_argument("--baseline-dir", default=".agents/screenshots/baseline", help="Directory for visual diff baseline PNGs")
    parser.add_argument("--url", default=None, help="Existing autocrank base URL (default: seed + spawn ephemeral server)")
    parser.add_argument("--fast", action="store_true", help="Quick pass: 1728x1080 dark only, skipping Balmer and interactive suites unless requested")
    parser.add_argument("--views", default=None, help="Comma-separated view names or prefixes (e.g. graph,workbench,library-excerpt)")
    parser.add_argument("--themes", default=None, help="Comma-separated themes (dark,light)")
    parser.add_argument("--viewports", default=None, help="Comma-separated presets (laptop, 1440p, 1440p-2/3, half) or WxH")
    parser.add_argument("--include-narrow", action="store_true", help="Include 2/3-width 1440p (1707x1320) viewport")
    parser.add_argument("--no-balmer", action="store_true", help="Skip Balmer theme captures")
    parser.add_argument("--no-interactive", action="store_true", help="Skip interactive HUD/sash/flow suites")
    parser.add_argument("--interactive", action="store_true", help="Run interactive suites even with --fast")
    parser.add_argument("--interactive-only", action="store_true", help="Run JS compile check and interactive suites only, skipping static view captures")
    parser.add_argument("--no-build", action="store_true", help="Skip auto-building target/debug/autocrank when sources are newer")
    parser.add_argument("--no-screenshots", action="store_true", help="Run DOM geometry and interactive assertions without encoding/writing PNG screenshots")
    parser.add_argument("--save-baseline", action="store_true", help="Save captured PNGs as local visual-diff baseline")
    parser.add_argument("--diff-baseline", action="store_true", help="Diff captured PNGs against baseline and emit diff-report.html")
    parser.add_argument("--diff-tol", type=int, default=6, help="Per-channel RGBA tolerance for visual diff (default: 6)")
    parser.add_argument("--diff-pct", type=float, default=0.05, help="Changed-pixel percentage threshold (default: 0.05)")
    parser.add_argument("--fail-on-diff", action="store_true", help="Exit non-zero when --diff-baseline detects changes")
    parser.add_argument("--list-views", action="store_true", help="Print available view names and viewport presets, then exit")
    return run_visual_qa(parser.parse_args())


if __name__ == "__main__":
    sys.exit(main())
