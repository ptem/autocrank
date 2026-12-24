#!/usr/bin/env python3
"""CLI wrapper and re-export shim for modular autocrank QA fixture seeders.

Usage:
    python3 ./scripts/seed_showcase.py [/tmp/autocrank-demo] [--scenario showcase|stress|sync|hostile]
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from qa import REPO_ROOT  # noqa: E402
from qa.fixtures import (  # noqa: E402
    SCENARIOS,
    seed_hostile_workspace,
    seed_showcase,
    seed_stress_workspace,
    seed_sync_fixtures,
)
from qa.harness import resolve_and_ensure_binary  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description="Seed reproducible autocrank QA/showcase workspaces")
    parser.add_argument("target", nargs="?", default="/tmp/autocrank-demo", help="Target directory to create/overwrite")
    parser.add_argument(
        "--scenario",
        "--kind",
        dest="scenario",
        choices=SCENARIOS,
        default="showcase",
        help="Fixture scenario to seed (default: showcase)",
    )
    parser.add_argument("--bin", default=None, help="Path to autocrank binary")
    parser.add_argument("--require-lean", action="store_true", help="Fail if `lean` is absent from PATH")
    args = parser.parse_args()

    ac_bin = resolve_and_ensure_binary(REPO_ROOT, explicit_bin=args.bin)
    target = Path(args.target)
    if args.scenario == "stress":
        seed_stress_workspace(target, ac_bin)
    elif args.scenario == "sync":
        cl_ws, cf_ws = seed_sync_fixtures(target, ac_bin)
        print(f"Seeded sync fixtures at {cl_ws} and {cf_ws}")
        return 0
    elif args.scenario == "hostile":
        seed_hostile_workspace(target, ac_bin)
    else:
        os.environ.setdefault("AUTOCRANK_SHOWCASE_PERSIST_SPOOL", "1")
        seed_showcase(target, ac_bin, require_lean=args.require_lean)
    print(f"Seeded {args.scenario} workspace at {target}")
    return 0


__all__ = [
    "SCENARIOS",
    "seed_hostile_workspace",
    "seed_showcase",
    "seed_stress_workspace",
    "seed_sync_fixtures",
]

if __name__ == "__main__":
    sys.exit(main())
