"""Fast hostile and degraded workspace fixture for fail-closed browser and UI QA.

Never used for marketing/docs screenshots. Exercises:
- Corrupt `.evidence/t1/corrupt-card.json` (truncated JSON -> fail-closed banner, zero 500)
- Malformed card frontmatter (`bad-frontmatter.md` -> Workspace diagnostics banner on Workbench)
- Broken statement lock (`locked-edited.md` -> LOCK! error state)
- Unicode math + XSS payloads (`unicode-xss.md` -> `$α$`, `$$x ∈ X$$`, `\\verb§foo§`, escaped scripts)
- Out-of-repo machine config (`repos/<key>/local.toml`) with deliberate low-contrast dual custom themes
"""

from __future__ import annotations

import hashlib
import os
import shutil
import textwrap
from pathlib import Path

from qa.fixtures.common import git_commit, hermetic_env, run_cmd


def seed_hostile_workspace(
    target: Path,
    ac_bin: Path,
    xdg_config_home: Path | None = None,
) -> None:
    if target.exists():
        shutil.rmtree(target)

    run_cmd([
        str(ac_bin), "init",
        "--name", "hostile-qa",
        "--thread", "t1",
        "--mode", "hybrid",
        "--no-nix",
        str(target),
    ])

    cards_dir = target / "threads" / "t1" / "cards"

    # 1. Clean card whose .evidence JSON will be corrupted to verify fail-closed UI
    (cards_dir / "corrupt-card.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Card with truncated evidence receipt"
            kind = "claim"
            lifecycle = "active"
            deps = []
            conventions = []
            sources = []
            checks = []
            +++

            ## Statement

            For every integer $n \\ge 1$, $n^2 \\ge n$.

            ## Proof

            Since $n \\ge 1$, multiplying both sides by $n$ yields $n^2 \\ge n$.
        """),
        encoding="utf-8",
    )

    # 2. Locked card whose statement is then edited after lock -> LOCK! broken state
    locked_path = cards_dir / "locked-edited.md"
    locked_path.write_text(
        textwrap.dedent("""\
            +++
            title = "Locked statement edited after lock"
            kind = "claim"
            lifecycle = "active"
            deps = []
            conventions = []
            sources = []
            checks = []
            +++

            ## Statement

            Original locked statement: $x + 0 = x$.

            ## Proof

            Additive identity axiom.
        """),
        encoding="utf-8",
    )
    run_cmd([str(ac_bin), "--root", str(target), "lock-statement", "t1", "locked-edited"])
    locked_path.write_text(
        locked_path.read_text(encoding="utf-8").replace(
            "Original locked statement: $x + 0 = x$.",
            "Tampered statement after lock: $x + 1 = x$.",
        ),
        encoding="utf-8",
    )

    # 3. Malformed frontmatter card -> omitted from claims, triggers `Workspace diagnostics:` banner
    (cards_dir / "bad-frontmatter.md").write_text(
        "+++\ntitle = \"Broken TOML\nkind = [unclosed\n+++\n\n## Statement\n\nUnparseable.\n",
        encoding="utf-8",
    )

    # 4. Unicode math + XSS payload card across title, notes, convention, and library citation
    (target / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.xss_sym]
            symbol = '$\\alpha$'
            definition = 'Hostile <script>window.__xss=1</script> and <img src=x onerror=window.__xss=1> convention.'
        """),
        encoding="utf-8",
    )
    tmp_bib = target / ".tmp-hostile.bib"
    tmp_bib.write_text(
        textwrap.dedent("""\
            @misc{hostile2026,
              author = {Mallory <script>window.__xss=1</script>},
              title  = {Hostile '><img src=x onerror=window.__xss=1> Citation},
              year   = {2026}
            }
        """),
        encoding="utf-8",
    )
    run_cmd([str(ac_bin), "--root", str(target), "source", "add", str(tmp_bib), "--id", "hostile-src"])
    tmp_bib.unlink()

    (cards_dir / "unicode-xss.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Unicode & <script>window.__xss=1</script> '><img src=x onerror=window.__xss=1>"
            kind = "claim"
            lifecycle = "active"
            deps = ["corrupt-card"]
            conventions = ["xss_sym"]
            sources = ["hostile-src"]
            checks = []
            +++

            ## Statement

            Unicode math $α$ and display $$x ∈ X$$ with arrow $$A → B$$ and delimiter `\\verb§foo§`.

            ## Proof

            Safe link [blocked](javascript:window.__xss=1) and raw HTML <script>window.__xss=1</script>.

            ## Notes

            Hostile note '><img src=x onerror=window.__xss=1>.
        """),
        encoding="utf-8",
    )

    # Corrupt the evidence receipt for `corrupt-card`
    ev_dir = target / ".evidence" / "t1"
    ev_dir.mkdir(parents=True, exist_ok=True)
    (ev_dir / "corrupt-card.json").write_text('{"referee": {"verdict": "PASS"', encoding="utf-8")

    # Initialize git BEFORE computing `repo_key` so `load_repo_settings` resolves the repo entry.
    if shutil.which("git", path=hermetic_env().get("PATH")):
        run_cmd(["git", "-C", str(target), "init", "-b", "main"])
        run_cmd(["git", "-C", str(target), "config", "user.name", "hostile-qa"])
        run_cmd(["git", "-C", str(target), "config", "user.email", "hostile@autocrank.local"])
        run_cmd(["git", "-C", str(target), "add", "-A"])
        git_commit(target, "Seed hostile QA fixture", date="2026-04-09T17:00:00Z")

    # Deliberate low-contrast dual custom theme in out-of-repo machine config (`repos/<key>/local.toml`).
    cfg_root = (
        xdg_config_home
        if xdg_config_home is not None
        else Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
    )
    repo_key = hashlib.sha256(f"ws:{target.resolve()}".encode("utf-8")).hexdigest()[:32]
    local_dir = cfg_root / "autocrank" / "repos" / repo_key
    local_dir.mkdir(parents=True, exist_ok=True)
    (local_dir / "local.toml").write_text(
        textwrap.dedent("""\
            theme = "custom"

            [custom_theme_dark]
            live = "#1f242d"
            brand = "#222730"
            success = "#3fb950"
            warning = "#d29922"
            error = "#f85149"

            [custom_theme_light]
            live = "#f0f2f5"
            brand = "#e9ecf0"
            success = "#1a7f37"
            warning = "#9a6700"
            error = "#cf222e"
        """),
        encoding="utf-8",
    )
