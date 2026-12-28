"""Check runs, referee receipts, dead-end cards, 14-run ledger, and git history for the showcase."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

from qa.fixtures.common import (
    HARNESS_BY_DRIVER,
    canonicalize_text,
    git_commit,
    hermetic_env,
    make_human_signoff,
    run_cmd,
    sha256_bytes,
)

_PINNED_CHECK_TIME = "2026-04-09T14:05:00Z"
_PINNED_DURATION_MS = 42


def _pin_check_receipts(target: Path, thread: str, card: str) -> None:
    """Normalize wall-clock `ran_at` and `duration_ms` on check receipts for deterministic diffs."""
    ev_path = target / ".evidence" / thread / f"{card}.json"
    if not ev_path.is_file():
        return
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    for chk in ev.get("checks", {}).values():
        chk["duration_ms"] = _PINNED_DURATION_MS
        chk["ran_at"] = _PINNED_CHECK_TIME
    for fail in ev.get("check_failure_history", []):
        fail["ran_at"] = _PINNED_CHECK_TIME
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def _stamp_lean_receipt(
    target: Path,
    thread: str,
    card: str,
    check_id: str,
    lean_rel: str,
    sig: str,
    axioms: list[str],
    ran_at: str,
) -> None:
    ev_path = target / ".evidence" / thread / f"{card}.json"
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    claim_hash = None
    for chk in ev.get("checks", {}).values():
        claim_hash = chk.get("claim_hash")
        break
    if not claim_hash and ev.get("referee"):
        claim_hash = ev["referee"]["claim_hash"]
    assert claim_hash, f"missing claim_hash on {thread}/{card}"
    lean_bytes = (target / "threads" / thread / lean_rel).read_bytes()
    decl_name = sig.split(" :", 1)[0].strip()
    if axioms:
        axiom_line = f"'{decl_name}' depends on axioms: [{', '.join(axioms)}]"
    else:
        axiom_line = f"'{decl_name}' does not depend on any axioms"
    ev.setdefault("checks", {})[check_id] = {
        "check_id": check_id,
        "kind": "formal_proof",
        "claim_hash": claim_hash,
        "file_hash": sha256_bytes(lean_bytes),
        "passed": True,
        "exit_code": 0,
        "duration_ms": _PINNED_DURATION_MS,
        "ran_at": ran_at,
        "stdout_tail": f"{sig}\n{axiom_line}",
        "stderr_tail": "",
        "lean_axioms": axioms,
        "lean_signature": sig,
    }
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def _enrich_referee(
    target: Path,
    thread: str,
    card: str,
    passes: list[dict[str, Any]],
    *,
    history: list[dict[str, Any]] | None = None,
    human_signoff_note: str | None = None,
    signed_by: str | None = None,
    statement_history_extra: list[dict[str, Any]] | None = None,
    check_failure_history_extra: list[dict[str, Any]] | None = None,
) -> None:
    ev_path = target / ".evidence" / thread / f"{card}.json"
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    base_rec = ev["referee"]
    ch = base_rec["claim_hash"]
    cfh = base_rec.get("check_file_hashes", {})
    built_passes: list[dict[str, Any]] = []
    for p in passes:
        built_passes.append({
            "verdict": p["verdict"],
            "claim_hash": ch,
            "reviewer": p["reviewer"],
            "driver": p.get("driver"),
            "model": p.get("model"),
            "model_family": p.get("model_family"),
            "effort": p.get("effort", "high"),
            "notes": p["notes"],
            "recorded_at": p["recorded_at"],
            "check_file_hashes": cfh,
        })
    sev = {"PASS": 0, "ABSTAIN": 1, "GAP": 2, "FAIL": 3}
    governing = max(built_passes, key=lambda r: (sev[r["verdict"]], r["recorded_at"]))
    ev["referee"] = governing
    if len(built_passes) >= 2:
        ev["referee_passes"] = built_passes
    else:
        ev.pop("referee_passes", None)

    hist_entries: list[dict[str, Any]] = list(history or [])
    for r in built_passes:
        hist_entries.append({
            "claim_hash": r["claim_hash"],
            "verdict": r["verdict"],
            "reviewer": r["reviewer"],
            "driver": r["driver"],
            "model": r["model"],
            "model_family": r["model_family"],
            "effort": r["effort"],
            "recorded_at": r["recorded_at"],
            "summary": r["notes"].splitlines()[0][:240],
            "check_file_hashes": cfh,
        })
    ev["referee_history"] = hist_entries

    if human_signoff_note is not None:
        ev["human_signoff"] = make_human_signoff(
            ch,
            human_signoff_note,
            governing["recorded_at"],
            signed_by=signed_by,
        )
    if statement_history_extra:
        sh = ev.get("statement_history", [])
        sh.extend(statement_history_extra)
        ev["statement_history"] = sh
    if check_failure_history_extra:
        cf = ev.get("check_failure_history", [])
        cf.extend(check_failure_history_extra)
        ev["check_failure_history"] = cf
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def _seed_dead_ends(target: Path, ac_bin: Path) -> None:
    run_cmd([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Direct Selberg 3/16 eigenvalue transfer",
        "--kind", "dead_end", "--slug", "dead-selberg-transfer",
        "--target", "small-prime-constant", "--dep", "cheeger-inequality",
        "--approach", "Lift Cayley generators $S \\subset \\mathrm{SL}_2(\\mathbb{F}_p)$ to congruence subgroups $\\Gamma(p) \\subset \\mathrm{SL}_2(\\mathbb{Z})$ and transfer Selberg's $\\lambda_1 \\ge 3/16$ bound from $\\mathbb{H}/\\Gamma(p)$.",
        "--obstruction", "Requires generators of finite index in $\\mathrm{SL}_2(\\mathbb{Z})$; fails completely for thin Zariski-dense subgroups generated by two parabolic/hyperbolic matrices.",
        "--revisit-when", "If restricting strictly to finite-index congruence lattices where Selberg's bound applies directly.",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Naive high-girth trace moment bound without flattening",
        "--kind", "dead_end", "--slug", "dead-naive-girth-trace",
        "--dep", "quasirandom-multiplicity", "--target", "mixing-time-corollary",
        "--approach", "Estimate $\\mathrm{Tr}(T_G^{2\\ell})$ using only the logarithmic girth tree bound at scale $\\ell = c \\log p$ without non-commutative flattening.",
        "--obstruction", "Gives only $\\lambda_1 \\gg (\\log p)^{-2}$, which vanishes as $p \\to \\infty$ instead of giving a uniform spectral gap.",
        "--revisit-when", "Only if a stronger super-logarithmic girth bound becomes available.",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Direct Cheeger cut bound on Cayley balls",
        "--kind", "dead_end", "--slug", "dead-direct-cheeger-cut",
        "--dep", "cayley-laplacian-def", "--target", "cheeger-inequality", "--target", "diameter-bound",
        "--approach", "Try to lower-bound $h(G_p)$ directly from combinatorial ball growth in $\\mathrm{SL}_2(\\mathbb{F}_p)$.",
        "--obstruction", "Combinatorial expansion for small sets does not rule out bottleneck cuts near size $|G_p|/2$ without product-theorem control.",
        "--revisit-when", "Only for abelian or solvable quotients with explicit isoperimetric profiles.",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Abelian Fourier inversion on SL2(Fp)",
        "--kind", "dead_end", "--slug", "dead-abelian-fourier",
        "--approach", "Expand the walk operator $T_G$ in 1-dimensional characters of $\\mathrm{SL}_2(\\mathbb{F}_p)$.",
        "--obstruction", "$\\mathrm{SL}_2(\\mathbb{F}_p)$ is perfect for $p \\ge 5$, so its abelianization is trivial and there are no non-trivial 1-dimensional characters.",
    ])
    girth_cx = target / "threads/spectral-gap/checks/girth_trace_cx.py"
    girth_cx.write_text(
        "import math, sys\n"
        "p = 101\n"
        "girth_bound = 1.0 / (math.log(p) ** 2)\n"
        "print(f'Naive girth bound at p={p}: {girth_bound:.4f} -> 0 as p -> inf')\n"
        "sys.exit(1)\n",
        encoding="utf-8",
    )
    girth_card = target / "threads/spectral-gap/cards/dead-naive-girth-trace.md"
    girth_raw = girth_card.read_text(encoding="utf-8")
    girth_card.write_text(
        girth_raw.replace(
            "checks = []\n+++\n",
            '\n[[checks]]\nid = "girth-cx"\nrunner = "py"\npath = "checks/girth_trace_cx.py"\nkind = "falsification"\n+++\n',
            1,
        ),
        encoding="utf-8",
    )
    subprocess.run(
        [str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "dead-naive-girth-trace"],
        env=hermetic_env(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    _pin_check_receipts(target, "spectral-gap", "dead-naive-girth-trace")


def _seed_ledger(target: Path) -> int:
    ledger_dir = target / ".ledger" / "runs"
    ledger_dir.mkdir(parents=True, exist_ok=True)
    demo_runs = [
        ("2026-04-08T17-10-00Z-develop-cheeger", "2026-04-08T17:10:00Z", "develop", "dev", "spectral-gap", "cheeger-inequality", "claude-code", "claude-sonnet-4-6", "high", 42100, "ok", [], 8400, 19200, 148000, 4120),
        ("2026-04-08T18-05-00Z-develop-flattening", "2026-04-08T18:05:00Z", "develop", "dev", "spectral-gap", "flattening-lemma", "claude-code", "claude-sonnet-4-6", "high", 58400, "ok", [], 10200, 26400, 224000, 5680),
        ("2026-04-08T19-12-00Z-develop-frobenius", "2026-04-08T19:12:00Z", "develop", "dev", "spectral-gap", "quasirandom-multiplicity", "claude-code", "claude-sonnet-4-6", "high", 51300, "ok", [], 9100, 21800, 196000, 4890),
        ("2026-04-09T13-30-00Z-referee-l2l1", "2026-04-09T13:30:00Z", "referee", "referee", "random-walks", "l2-to-l1-reduction", "claude-code", "claude-opus-4-6", "medium", 14800, "PASS", ["no-cache"], 14200, 0, 0, 920),
        ("2026-04-09T13-45-00Z-referee-weil", "2026-04-09T13:45:00Z", "referee", "referee", "character-sums", "weil-kloosterman-bound", "claude-code", "claude-opus-4-6", "high", 21600, "PASS", ["no-cache"], 23400, 0, 0, 1180),
        ("2026-04-09T14-02-00Z-referee-kloos-1", "2026-04-09T14:02:00Z", "referee", "referee", "character-sums", "kloosterman-cancellation", "claude-code", "claude-opus-4-6", "high", 24900, "PASS", ["no-cache"], 26100, 0, 0, 1340),
        ("2026-04-09T14-09-00Z-referee-kloos-2", "2026-04-09T14:09:00Z", "referee", "referee", "character-sums", "kloosterman-cancellation", "codex-cli", "gpt-5.4", "high", 31200, "PASS", ["no-cache"], 28400, 0, 0, 1620),
        ("2026-04-09T14-12-00Z-referee-cheeger-1", "2026-04-09T14:12:00Z", "referee", "referee", "spectral-gap", "cheeger-inequality", "claude-code", "claude-opus-4-6", "high", 19400, "PASS", ["no-cache"], 22800, 0, 0, 1140),
        ("2026-04-09T14-18-00Z-referee-cheeger-2", "2026-04-09T14:18:00Z", "referee", "referee", "spectral-gap", "cheeger-inequality", "codex-cli", "gpt-5.4", "high", 26800, "PASS", ["no-cache"], 25100, 0, 0, 1480),
        ("2026-04-09T14-40-00Z-referee-flat-gap", "2026-04-09T14:40:00Z", "referee", "referee", "spectral-gap", "flattening-lemma", "claude-code", "claude-opus-4-6", "high", 28100, "GAP", ["no-cache"], 29400, 0, 0, 1890),
        ("2026-04-09T14-52-00Z-fix-flattening", "2026-04-09T14:52:00Z", "fix", "dev", "spectral-gap", "flattening-lemma", "claude-code", "claude-sonnet-4-6", "medium", 39200, "ok", [], 5800, 15200, 128000, 3210),
        ("2026-04-09T15-18-00Z-fidelity-flat", "2026-04-09T15:18:00Z", "fidelity_check", "fidelity", "spectral-gap", "flattening-lemma", "agy-cli", "gemini-2.5-pro", "high", 16200, "EQUIVALENT", ["no-cache"], 12400, 0, 0, 740),
        ("2026-04-09T15-30-00Z-referee-smallp", "2026-04-09T15:30:00Z", "referee", "referee", "spectral-gap", "small-prime-constant", "claude-code", "claude-opus-4-6", "high", 22900, "ABSTAIN", ["no-cache"], 24800, 0, 0, 1380),
        ("2026-04-09T16-04-00Z-referee-mixing", "2026-04-09T16:04:00Z", "referee", "referee", "spectral-gap", "mixing-time-corollary", "codex-cli", "gpt-5.4", "high", 34500, "GAP", ["no-cache"], 33200, 0, 0, 2040),
    ]
    for (
        run_id, rec_at, task_type, role, th, card, drv, model, eff, wall_ms,
        outcome, flags, inp, cw, cr, out_tok,
    ) in demo_runs:
        payload = {
            "schema_version": 1,
            "run_id": run_id,
            "recorded_at": rec_at,
            "task_type": task_type,
            "role": role,
            "thread": th,
            "card": card,
            "driver": drv,
            "model": model,
            "effort": eff,
            "harness": HARNESS_BY_DRIVER[drv],
            "wall_ms": wall_ms,
            "raw_outcome": outcome,
            "policy_flags": flags,
            "requests": [
                {
                    "input_tokens": inp,
                    "cache_write_tokens": cw,
                    "cache_read_tokens": cr,
                    "output_tokens": out_tok,
                }
            ],
        }
        (ledger_dir / f"{run_id}.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return len(demo_runs)


def seed_evidence_and_history(
    target: Path,
    ac_bin: Path,
    qm_initial: str,
    *,
    require_lean: bool = False,
) -> int:
    sg_cards = target / "threads" / "spectral-gap" / "cards"
    ex_dir = target / "library" / "excerpts" / "bourgain-gamburd-2008"

    checked_cards = [
        ("spectral-gap", "cheeger-inequality", "cheeger-falsify"),
        ("spectral-gap", "small-prime-spectrum-example", "small-prime-check"),
        ("spectral-gap", "flattening-lemma", "flattening-falsify"),
        ("spectral-gap", "quasirandom-multiplicity", "frobenius-falsify"),
        ("spectral-gap", "small-prime-constant", "small-prime-falsify"),
        ("character-sums", "weil-kloosterman-bound", "kloosterman-falsify"),
        ("character-sums", "kloosterman-cancellation", "parabolic-falsify"),
        ("character-sums", "stationary-phase-example", "stationary-phase-sanity"),
    ]
    for th, cid, chk_id in checked_cards:
        run_cmd([str(ac_bin), "--root", str(target), "run-check", th, cid, "--check", chk_id])

    lean_bin = shutil.which("lean", path=hermetic_env().get("PATH"))
    if lean_bin:
        run_cmd([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "cheeger-inequality", "--check", "cheeger-lean"])
        run_cmd([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "quasirandom-multiplicity", "--check", "frobenius-lean"])
    else:
        if require_lean:
            raise RuntimeError(
                "`lean` not found on PATH (run inside `nix develop .#qa` or pass --allow-mock-lean)"
            )
        print(
            "warning: `lean` not found on PATH; stamping synthetic Lean 4 receipts for showcase fixture",
            file=sys.stderr,
        )
        _stamp_lean_receipt(
            target, "spectral-gap", "cheeger-inequality", "cheeger-lean", "checks/CheegerBound.lean",
            "SpectralGap.cheeger_lower_bound : ∀ (d h lam1 : Nat), 0 < d → d * (h * h) ≤ 2 * d * lam1 → h * h / 2 ≤ lam1",
            ["propext", "Quot.sound"], "2026-04-09T14:10:00Z",
        )
        _stamp_lean_receipt(
            target, "spectral-gap", "quasirandom-multiplicity", "frobenius-lean", "checks/FrobeniusBound.lean",
            "SpectralGap.frobenius_multiplicity_trace : ∀ (p mult term trace_excess : Nat), (p - 1) / 2 ≤ mult → mult * term ≤ trace_excess → (p - 1) / 2 * term ≤ trace_excess",
            [], "2026-04-09T14:22:00Z",
        )

    for th, cid, _ in checked_cards:
        _pin_check_receipts(target, th, cid)

    def _pass_block(summary: str) -> str:
        return (
            "```autocrank-verdict\n"
            "VERDICT: PASS\n"
            "PROOF_AUDIT: PASS\n"
            "CHECK_AUDIT: PASS\n"
            "EXCERPT_COVERAGE: PASS\n"
            f"SUMMARY: {summary}\n"
            "```\n"
        )

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "cheeger-inequality",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Verified upper cut test function, discrete coarea step, and Cauchy-Schwarz inequality."),
    )
    _enrich_referee(
        target, "spectral-gap", "cheeger-inequality",
        passes=[
            {
                "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
                "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
                "notes": "Verified upper cut test function, discrete coarea step, and Cauchy-Schwarz inequality.",
                "recorded_at": "2026-04-09T14:12:00Z",
            },
            {
                "verdict": "PASS", "reviewer": "driver:codex-cli", "driver": "codex-cli",
                "model": "gpt-5.4", "model_family": "openai", "effort": "high",
                "notes": "Independent audit confirms Fiedler truncation monotonicity and Lean 4 axiom footprint.",
                "recorded_at": "2026-04-09T14:18:00Z",
            },
        ],
        human_signoff_note="Verified Rayleigh quotient, Lean 4 target, and Python falsification suite.",
        signed_by="Alex Rivera",
    )
    run_cmd([str(ac_bin), "--root", str(target), "lock-statement", "spectral-gap", "cheeger-inequality"])

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "flattening-lemma",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Verified BSG reduction and Helfgott triple-product contradiction against non-concentration."),
    )
    fl_md = (sg_cards / "flattening-lemma.md").read_text(encoding="utf-8")
    fl_stmt = fl_md.split("## Statement", 1)[1].split("## Proof", 1)[0].strip()
    fl_stmt_hash = sha256_bytes(("autocrank-statement-v1\n" + canonicalize_text(fl_stmt)).encode("utf-8"))
    bg_thm_raw = (ex_dir / "thm-3-4-flattening.md").read_text(encoding="utf-8")
    bg_thm_body = bg_thm_raw.split("+++", 2)[2].strip()
    bg_thm_hash = sha256_bytes(("autocrank-statement-v1\n" + canonicalize_text(bg_thm_body)).encode("utf-8"))
    _enrich_referee(
        target, "spectral-gap", "flattening-lemma",
        passes=[
            {
                "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
                "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
                "notes": "Verified BSG reduction and Helfgott triple-product contradiction against non-concentration.",
                "recorded_at": "2026-04-09T15:05:00Z",
            },
            {
                "verdict": "PASS", "reviewer": "driver:codex-cli", "driver": "codex-cli",
                "model": "gpt-5.4", "model_family": "openai", "effort": "high",
                "notes": "Second-opinion audit confirms exponent scaling and SL_2(F_3) convolution check.",
                "recorded_at": "2026-04-09T15:14:00Z",
            },
        ],
        history=[{
            "claim_hash": "9c21ab0483f10a44", "verdict": "GAP", "reviewer": "driver:claude-code",
            "driver": "claude-code", "model": "claude-opus-4-6", "model_family": "anthropic",
            "effort": "high", "recorded_at": "2026-04-09T14:40:00Z",
            "summary": "Gaps: Missing explicit non-concentration hypothesis mu(H) <= |G|^{-delta} on proper subgroups.",
        }],
        statement_history_extra=[{
            "from_statement_hash": bg_thm_hash, "to_statement_hash": fl_stmt_hash,
            "recorded_at": "2026-04-09T15:18:00Z", "action": "fidelity_check",
            "reason": "Matches Bourgain-Gamburd Theorem 3.4 quantifiers and non-concentration hypotheses.",
            "fidelity": "EQUIVALENT",
        }],
        check_failure_history_extra=[{
            "check_id": "flattening-falsify",
            "kind": "falsification",
            "claim_hash": "9c21ab0483f10a44",
            "statement_hash": bg_thm_hash,
            "file_hash": "b71c0a3e29a14e88",
            "exit_code": 1,
            "ran_at": "2026-04-09T14:32:00Z",
            "stdout_tail": "Counterexample on proper Borel subgroup B(F_5): ||mu*mu||_2 == ||mu||_2 without mu(H) <= |G|^{-delta}.",
            "stderr_tail": "",
        }],
    )

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "quasirandom-multiplicity",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Verified right-regular commutativity, Frobenius lower bound (p-1)/2, and trace drop step."),
    )
    _enrich_referee(
        target, "spectral-gap", "quasirandom-multiplicity",
        passes=[{
            "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
            "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
            "notes": "Verified right-regular commutativity, Frobenius lower bound (p-1)/2, and trace drop step.",
            "recorded_at": "2026-04-09T14:26:00Z",
        }],
    )
    run_cmd([str(ac_bin), "--root", str(target), "lock-statement", "spectral-gap", "quasirandom-multiplicity"])

    abstain_notes = (
        "Abstain reason: Cannot certify the explicit constant 1/12 for p = 5, 7 because "
        "draft-note-2025#prop-3 is flagged suspect and omits the order-5 generator relation.\n\n"
        "Summary: Replace the draft-note citation with a deterministic Lanczos/exact matrix check for p <= 47."
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "small-prime-constant",
        "--verdict", "ABSTAIN", "--reviewer", "claude-code", "--notes", abstain_notes,
    ])
    _enrich_referee(
        target, "spectral-gap", "small-prime-constant",
        passes=[{
            "verdict": "ABSTAIN", "reviewer": "driver:claude-code", "driver": "claude-code",
            "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
            "notes": abstain_notes, "recorded_at": "2026-04-09T15:30:00Z",
        }],
    )

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "character-sums", "weil-kloosterman-bound",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Verified Weil bound citation and exact numerical checks across p <= 13."),
    )
    _enrich_referee(
        target, "character-sums", "weil-kloosterman-bound",
        passes=[{
            "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
            "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
            "notes": "Verified Weil bound citation and exact numerical checks across p <= 13.",
            "recorded_at": "2026-04-09T13:45:00Z",
        }],
        human_signoff_note="Standard Weil bound verified cleanly.",
        signed_by="Alex Rivera",
    )
    run_cmd([str(ac_bin), "--root", str(target), "lock-statement", "character-sums", "weil-kloosterman-bound"])

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "character-sums", "kloosterman-cancellation",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Verified Bruhat cell decomposition and reduction to normalized Kloosterman sums."),
    )
    _enrich_referee(
        target, "character-sums", "kloosterman-cancellation",
        passes=[
            {
                "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
                "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "high",
                "notes": "Verified Bruhat cell decomposition and reduction to normalized Kloosterman sums.",
                "recorded_at": "2026-04-09T14:02:00Z",
            },
            {
                "verdict": "PASS", "reviewer": "driver:codex-cli", "driver": "codex-cli",
                "model": "gpt-5.4", "model_family": "openai", "effort": "high",
                "notes": "Second-opinion audit confirms unipotent averaging and 2 p^{-1/2} constant.",
                "recorded_at": "2026-04-09T14:09:00Z",
            },
        ],
    )

    run_cmd(
        [
            str(ac_bin), "--root", str(target), "referee", "record", "random-walks", "l2-to-l1-reduction",
            "--reviewer", "claude-code", "--stdin",
        ],
        input_text=_pass_block("Elementary Cauchy-Schwarz inequality verified cleanly."),
    )
    _enrich_referee(
        target, "random-walks", "l2-to-l1-reduction",
        passes=[{
            "verdict": "PASS", "reviewer": "driver:claude-code", "driver": "claude-code",
            "model": "claude-opus-4-6", "model_family": "anthropic", "effort": "medium",
            "notes": "Elementary Cauchy-Schwarz inequality verified cleanly.",
            "recorded_at": "2026-04-09T13:30:00Z",
        }],
    )

    _seed_dead_ends(target, ac_bin)
    run_count = _seed_ledger(target)

    has_git = bool(shutil.which("git", path=hermetic_env().get("PATH")))
    if has_git:
        run_cmd(["git", "-C", str(target), "init", "-b", "main"])
        run_cmd(["git", "-C", str(target), "config", "user.name", "autocrank-showcase"])
        run_cmd(["git", "-C", str(target), "config", "user.email", "showcase@autocrank.local"])
        run_cmd(["git", "-C", str(target), "add", "-A"])
        git_commit(target, "Seed spectral-expansion baseline cards and evidence", date="2026-04-09T16:00:00Z")

    qm_updated = qm_initial.replace(
        "Expanding $\\mathrm{Tr}(T_{G_p}^{2\\ell}) = \\sum_{j=0}^{|G_p|-1} (1 - \\lambda_j)^{2\\ell}$ and dropping all nonnegative terms except the trivial eigenvalue $1$ and the eigenspace of $\\lambda_1$ gives the stated trace inequality.",
        "Since $T_{G_p}$ is self-adjoint with real eigenvalues $1 - \\lambda_j \\in [-1, 1]$, every term $(1 - \\lambda_j)^{2\\ell} \\ge 0$ is nonnegative. Expanding $\\mathrm{Tr}(T_{G_p}^{2\\ell}) = |G_p| \\|\\mu_S^{(\\ell)}\\|_2^2$ and retaining only the trivial eigenvalue $1$ together with the $\\ge (p - 1)/2$ copies of $(1 - \\lambda_1)^{2\\ell}$ gives the stated trace inequality.",
    )
    (sg_cards / "quasirandom-multiplicity.md").write_text(qm_updated, encoding="utf-8")

    run_cmd([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "mixing-time-corollary", "--check", "mixing-falsify"])
    _pin_check_receipts(target, "spectral-gap", "mixing-time-corollary")
    gap_notes = (
        "Gaps:\n"
        '- [Proof]: "by Cauchy-Schwarz the $L^2$ decay transfers directly with constant $C = 2$" '
        "-- The factor sqrt(|G_p|) grows like p^{3/2}, so C must be at least (3/c) rather than 2; "
        "also clarify how parabolic cancellation enters the mixing step at p = 5.\n\n"
        "Summary: Bound is valid up to an explicit constant C(c) >= 3/c once small-prime-constant is certified."
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "mixing-time-corollary",
        "--verdict", "GAP", "--reviewer", "codex-cli", "--notes", gap_notes,
    ])
    _enrich_referee(
        target, "spectral-gap", "mixing-time-corollary",
        passes=[{
            "verdict": "GAP", "reviewer": "driver:codex-cli", "driver": "codex-cli",
            "model": "gpt-5.4", "model_family": "openai", "effort": "high",
            "notes": gap_notes, "recorded_at": "2026-04-09T16:04:00Z",
        }],
        history=[{
            "claim_hash": "4a12e8f7b0019c11", "verdict": "GAP", "reviewer": "driver:claude-code",
            "driver": "claude-code", "model": "claude-opus-4-6", "model_family": "anthropic",
            "effort": "high", "recorded_at": "2026-04-09T15:42:00Z",
            "summary": "Gaps: Missing lazy-walk self-loop factor 1/2 in the eigenvalue contraction bound.",
        }],
    )

    if has_git:
        run_cmd(["git", "-C", str(target), "add", "-A"])
        git_commit(target, "Clarify even-power trace positivity step in quasirandom-multiplicity", date="2026-04-09T16:20:00Z")

    return run_count
