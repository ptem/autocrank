"""Modular workspace fixture seeders for autocrank QA and documentation screenshots."""

from __future__ import annotations

import json
import shutil
from pathlib import Path

from qa.fixtures.common import run_cmd
from qa.fixtures.hostile import seed_hostile_workspace
from qa.fixtures.showcase_cards import seed_cards
from qa.fixtures.showcase_checks import seed_check_scripts
from qa.fixtures.showcase_evidence import seed_evidence_and_history
from qa.fixtures.showcase_lab import seed_lab_fixtures
from qa.fixtures.showcase_manuscript import seed_showcase_manuscript
from qa.fixtures.showcase_secondary import seed_notes, seed_secondary_cards
from qa.fixtures.showcase_sources import seed_conventions, seed_sources_and_excerpts
from qa.fixtures.stress_sync import seed_stress_workspace, seed_sync_fixtures

SCENARIOS = ("showcase", "stress", "sync", "hostile")


def seed_showcase(target: Path, ac_bin: Path, *, require_lean: bool = False) -> None:
    """Seed the rich 3-thread `spectral-expansion` showcase workspace at v0.2.0 parity."""
    if target.exists():
        shutil.rmtree(target)

    run_cmd([
        str(ac_bin), "init",
        "--name", "spectral-expansion",
        "--thread", "spectral-gap",
        "--mode", "hybrid",
        "--nix", "--tools", "python,lean4",
        str(target),
    ])
    sg_toml = target / "threads" / "spectral-gap" / "thread.toml"
    sg_toml.write_text(
        sg_toml.read_text(encoding="utf-8").replace(
            'title = "spectral-gap research thread"',
            'title = "Cayley graph expansion in SL_2(F_p)"',
        ),
        encoding="utf-8",
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "new-thread",
        "Gauss & Kloosterman sums mod p", "--slug", "character-sums",
        "--mode", "hybrid", "--question", "Certify uniform parabolic character cancellation over F_p.",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "new-thread",
        "Mixing & cutoff on finite quotients", "--slug", "random-walks",
        "--mode", "informal", "--question", "Connect spectral gap to sharp cutoff window on SL_2(F_p).",
    ])

    seed_conventions(target)
    seed_sources_and_excerpts(target, ac_bin)
    seed_check_scripts(target)
    qm_initial = seed_cards(target)
    seed_secondary_cards(target)
    seed_notes(target)
    run_count = seed_evidence_and_history(target, ac_bin, qm_initial, require_lean=require_lean)
    seed_showcase_manuscript(target, ac_bin)
    seed_lab_fixtures(target, ac_bin)

    run_cmd([str(ac_bin), "--root", str(target), "check"])
    stats_out = run_cmd([str(ac_bin), "--root", str(target), "stats", "--json"])
    stats_summary = json.loads(stats_out)
    assert stats_summary.get("total_runs") == run_count, (
        f"expected {run_count} ledger runs in stats --json, got {stats_summary.get('total_runs')!r}"
    )


__all__ = [
    "SCENARIOS",
    "seed_hostile_workspace",
    "seed_showcase",
    "seed_stress_workspace",
    "seed_sync_fixtures",
]
