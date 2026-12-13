# autocrank: contributor and agent guide

## Local verification loop

1. **Tight iteration:** `./scripts/check.sh --fast [test_filter]` (uses `mold` inside the Nix devShell; runs unit tests only and does not update `target/debug/autocrank`).
2. **Core offline CI (before committing):** `./scripts/check.sh` (`fmt` + `clippy --all-targets -D warnings` + unit/HTML/security invariants + E2E tests + `scripts/repo-health.py` ratchets). Inspect live file-size and suppression debt anytime with `python3 ./scripts/repo-health.py --report`.
3. **Pre-push QA (`--qa`) and release gate (`--release`):**
   `./scripts/check.sh --qa` runs core CI, symlinked-`TMPDIR` tests, and `visual-qa.py --fast --interactive` (auto-entering `nix develop .#qa` when needed). `./scripts/check.sh --release` runs the full multi-viewport/theme/Balmer visual matrix plus `nix flake check --all-systems`.
4. **Targeted visual QA and local branch diffing (after UI, CSS, or template changes):**
   `nix develop .#qa -c python3 ./scripts/visual-qa.py --fast --views <views>` checks `1728x1080` dark against the `spectral-expansion` showcase (`scripts/seed-demo.sh` / `scripts/seed_showcase.py`, plus `--scenario hostile` for fail-closed browser diagnostics).
   Before a wide UI refactor, capture a local baseline with `--save-baseline` and compare afterward with `--diff-baseline` (pass `--fail-on-diff` to gate on pixel changes; contact sheet writes to `<out-dir>/diff-report.html`).
   To refresh all 17 GitHub Pages screenshots in `docs/images/*.png`, run `nix develop .#qa -c python3 ./scripts/capture-docs-screenshots.py`.
5. **CLI driver contract check (after driver or prompt changes):** `./scripts/cli-contract-check.sh` (Tier 2 zero-token; pass `--live` for a 1-turn canary).
6. **Flake and template check (after `flake.nix` or `templates/` changes):** `nix flake check --all-systems`.

## Live dogfood server

Run `./scripts/dev-serve.sh <workspace-dir> [--port 8770]` from the repo root.

- Default `--watch` watches `target/debug/autocrank` and restarts `autocrank serve` automatically whenever `./scripts/check.sh` or `cargo build` produces a fresh binary, avoiding Cargo lock contention during agent-driven sessions.
- Pass `--watch-src` to rebuild automatically on edits to `src/` and `assets/` during solo editing, or `--once [--bg]` for a single rebuild and restart.
- The script enters `nix develop .#qa` automatically when `python3`, `pdftoppm`, or `watchexec` are missing on `PATH`.

## UI invariants

- Flat architectural styling: 1px hairlines, `2px-4px` radii, full-bleed panes, zero nested card cages, zero decorative non-interactive status pills.
- Control and card discipline: `0px` sibling control height drift within toolbars/bars, fixed identical heights across sibling cards regardless of state, single-line non-wrapping header/footer slots, and quiet-when-clean passing states.
- Desktop viewport clamp: `scrollHeight <= innerHeight` on full-bleed app views (`1728x1080` laptop primary, `2560x1320` 1440p, `1707x1320` 2/3-width).
- GitHub Pages screenshots (`docs/images/*.png`): `1728x1080` (1080p), standard dark theme (not Balmer).

## Docs and commits

- Keep `docs/` and `README.md` in direct, plain English (no `Option A/B`, `Wave N`, `Phase X`, `Layer 0/-1` jargon, or em dashes).
- Keep commits thematic with clean subjects describing the user-facing or engineering change (never narrate prose-cleanup mechanics in commit subjects).
