#!/usr/bin/env python3
"""Ratcheted structural health and anti-retreading check for autocrank.

Usage:
    python3 ./scripts/repo-health.py                  # Verify all ceilings and ratchets
    python3 ./scripts/repo-health.py --report         # Print full repo-health scorecard
    python3 ./scripts/repo-health.py --update-baseline [--allow-increase]
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from qa import REPO_ROOT  # noqa: E402
from qa.health import (  # noqa: E402
    BASELINE_PATH,
    collect_metrics,
    evaluate_baseline,
    print_report,
    update_baseline_file,
)


def main() -> int:
    parser = argparse.ArgumentParser(description="Ratcheted structural health check for autocrank")
    parser.add_argument("--report", action="store_true", help="Print full scorecard summary")
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Ratchet scripts/health-baseline.json downward to current metrics",
    )
    parser.add_argument(
        "--allow-increase",
        action="store_true",
        help="With --update-baseline, permit intentional ceiling increases",
    )
    args = parser.parse_args()

    metrics = collect_metrics(REPO_ROOT)

    if args.update_baseline:
        updated, blocked = update_baseline_file(
            metrics,
            BASELINE_PATH,
            allow_increase=args.allow_increase,
        )
        if blocked:
            print("FAIL: --update-baseline refused to raise ceilings (pass --allow-increase if intentional):")
            for item in blocked:
                print(f"  - {item}")
            return 1
        print(f"Updated {BASELINE_PATH.relative_to(REPO_ROOT)} ({len(updated['grandfathered_files'])} grandfathered file caps).")
        if args.report:
            print_report(metrics, updated)
        return 0

    if not BASELINE_PATH.is_file():
        print(f"FAIL: missing {BASELINE_PATH.relative_to(REPO_ROOT)} (run with --update-baseline --allow-increase)")
        return 1

    baseline = json.loads(BASELINE_PATH.read_text(encoding="utf-8"))
    failures = evaluate_baseline(metrics, baseline)
    if args.report:
        print_report(metrics, baseline)
    if failures:
        print(f"\nFAILED repo-health ({len(failures)} violation(s)):")
        for f in failures:
            print(f"  - {f}")
        return 1
    print(
        f"OK: repo-health passed ({len(metrics['file_locs'])} files checked, "
        f"{len(baseline.get('grandfathered_files', {}))} grandfathered caps)."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
