"""Shared hermetic subprocess, hashing, Git, and receipt helpers for fixture seeders."""

from __future__ import annotations

import atexit
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Any

_AGENT_CLI_NAMES = frozenset({"claude", "codex", "agy", "gemini"})
_STRIPPED_ENV_KEYS = (
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "CLAUDECODE",
    "CODEX_CI",
    "AGY_ACCOUNT",
    "AUTOCRANK_SPOOL_DIR",
)
HARNESS_BY_DRIVER: dict[str, str] = {
    "claude-code": "cli:claude",
    "codex-cli": "cli:codex",
    "agy-cli": "cli:agy",
}
DEFAULT_GIT_DATE = "2026-04-09T16:30:00Z"
_HERMETIC_ENV_CACHE: dict[str, str] | None = None


def hermetic_env() -> dict[str, str]:
    """Build a deterministic subprocess environment free of host git config, AI CLIs, and API keys."""
    global _HERMETIC_ENV_CACHE
    if _HERMETIC_ENV_CACHE is not None:
        return dict(_HERMETIC_ENV_CACHE)

    tmp_root = Path(tempfile.mkdtemp(prefix="autocrank-seed-env-"))
    atexit.register(shutil.rmtree, tmp_root, True)
    home_dir = tmp_root / "home"
    xdg_dir = tmp_root / "xdg"
    xdg_data_dir = tmp_root / "xdg-data"
    home_dir.mkdir(parents=True, exist_ok=True)
    xdg_dir.mkdir(parents=True, exist_ok=True)
    xdg_data_dir.mkdir(parents=True, exist_ok=True)

    env = dict(os.environ)
    for k in _STRIPPED_ENV_KEYS:
        env.pop(k, None)
    env["HOME"] = str(home_dir)
    env["XDG_CONFIG_HOME"] = str(xdg_dir)
    env["XDG_DATA_HOME"] = os.environ.get("AUTOCRANK_QA_XDG_DATA_HOME") or str(xdg_data_dir)
    env["GIT_CONFIG_GLOBAL"] = "/dev/null"
    env["GIT_CONFIG_NOSYSTEM"] = "1"

    raw_path = env.get("PATH", "")
    clean_entries: list[str] = []
    shadow_idx = 0
    for entry in raw_path.split(os.pathsep):
        if not entry:
            continue
        p = Path(entry)
        try:
            has_agent_cli = p.is_dir() and any((p / cli).exists() for cli in _AGENT_CLI_NAMES)
        except OSError:
            continue
        if not has_agent_cli:
            clean_entries.append(entry)
            continue
        shadow_dir = tmp_root / f"bin-{shadow_idx}"
        shadow_idx += 1
        shadow_dir.mkdir(parents=True, exist_ok=True)
        try:
            for child in p.iterdir():
                if child.name in _AGENT_CLI_NAMES:
                    continue
                try:
                    os.symlink(child, shadow_dir / child.name)
                except OSError:
                    pass
        except OSError:
            continue
        clean_entries.append(str(shadow_dir))

    env["PATH"] = os.pathsep.join(clean_entries)
    _HERMETIC_ENV_CACHE = env
    return dict(env)


def hermetic_xdg_data_dir() -> Path:
    """Return the isolated XDG_DATA_HOME directory used by seeded QA spools."""
    return Path(hermetic_env()["XDG_DATA_HOME"])


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonicalize_text(text: str) -> str:
    return " ".join(text.replace("\r\n", "\n").split())


def excerpt_body_hash(verbatim_body: str) -> str:
    return sha256_bytes(canonicalize_text(verbatim_body).encode("utf-8"))


def run_cmd(
    cmd: list[str],
    cwd: Path | None = None,
    input_text: str | None = None,
    extra_env: dict[str, str] | None = None,
) -> str:
    env = hermetic_env()
    if extra_env:
        env.update(extra_env)
    res = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        input=input_text,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(
            f"Command failed ({res.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}"
        )
    return res.stdout


def git_commit(repo: Path, message: str, *, date: str = DEFAULT_GIT_DATE) -> None:
    run_cmd(
        [
            "git",
            "-c", "commit.gpgsign=false",
            "-c", "core.hooksPath=/dev/null",
            "-C", str(repo),
            "commit", "-q", "-m", message,
        ],
        extra_env={"GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date},
    )


def make_human_signoff(
    claim_hash: str,
    note: str,
    signed_at: str,
    *,
    signed_by: str | None = None,
) -> dict[str, Any]:
    rec: dict[str, Any] = {
        "claim_hash": claim_hash,
        "note": note,
        "signed_at": signed_at,
        "had_override_warnings": [],
    }
    if signed_by:
        rec["signed_by"] = signed_by
    return rec


def write_referee_pass(
    ac_bin: Path,
    ws: Path,
    thread: str,
    card: str,
    summary: str,
    *,
    reviewer: str = "claude-code",
) -> None:
    """Seed a deterministic PASS referee receipt in offline QA fixtures (non-TTY safe)."""
    run_cmd([
        str(ac_bin), "--root", str(ws), "referee", "record", thread, card,
        "--verdict", "ABSTAIN", "--reviewer", reviewer, "--notes", summary,
    ])
    ev_path = ws / ".evidence" / thread / f"{card}.json"
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    ref = ev["referee"]
    ref["verdict"] = "PASS"
    ref["proof_audit"] = "PASS"
    ref["notes"] = summary
    ref["provenance"] = "isolated_cli"
    if ev.get("referee_history"):
        ev["referee_history"][-1]["verdict"] = "PASS"
        ev["referee_history"][-1]["summary"] = summary.splitlines()[0][:240]
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def write_human_signoff(
    ws: Path,
    thread: str,
    card: str,
    note: str,
    *,
    signed_at: str | None = None,
    signed_by: str | None = None,
) -> None:
    ev_path = ws / ".evidence" / thread / f"{card}.json"
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    ref = ev["referee"]
    ev["human_signoff"] = make_human_signoff(
        ref["claim_hash"],
        note,
        signed_at or ref["recorded_at"],
        signed_by=signed_by,
    )
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def write_excerpt_verified(
    ws: Path,
    source_id: str,
    slug: str,
    verified_at: str,
    *,
    signed_by: str | None = None,
) -> None:
    ex_path = ws / "library" / "excerpts" / source_id / f"{slug}.md"
    raw = ex_path.read_text(encoding="utf-8")
    parts = raw.split("+++", 2)
    body = parts[2].strip() if len(parts) >= 3 else raw.strip()
    verbatim = body.split("\n## Notes", 1)[0].strip()
    rec: dict[str, Any] = {
        "source_id": source_id,
        "excerpt_slug": slug,
        "body_hash": excerpt_body_hash(verbatim),
        "method": "human_verified",
        "verified_at": verified_at,
    }
    if signed_by:
        rec["signed_by"] = signed_by
    rec_path = ws / ".evidence" / "_excerpts" / source_id / f"{slug}.json"
    rec_path.parent.mkdir(parents=True, exist_ok=True)
    rec_path.write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")
