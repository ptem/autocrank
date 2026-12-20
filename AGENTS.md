# autocrank: contributor and agent guide

## Local verification loop

1. **Tight and hardware-friendly iteration:** `./scripts/check.sh --light [test_filter]` caps Cargo and test threads to 2 (`AUTOCRANK_JOBS`) at low CPU/IO priority (`nice` + `ionice`) and runs `fmt` + `cargo check --all-targets` (or targeted unit tests when a filter is passed) + `repo-health.py`. Prefix any mode with `--low-power` (or export `AUTOCRANK_LOW_POWER=1`) to apply the same CPU/IO throttle to full CI, `--qa`, `--visual`, or `--release`. `./scripts/check.sh --fast [test_filter]` runs unthrottled unit tests only (uses `mold` inside the Nix devShell and does not update `target/debug/autocrank`).
2. **Core offline CI (before committing):** `./scripts/check.sh` (`fmt` + `clippy --all-targets -D warnings` + unit/HTML/security invariants + E2E tests + `scripts/repo-health.py` ratchets). Inspect live file-size and suppression debt anytime with `python3 ./scripts/repo-health.py --report`.
3. **Pre-push QA (`--qa`), release gate (`--release`), and remote dry CI:**
   `./scripts/check.sh --qa` runs core CI, symlinked-`TMPDIR` tests, and `visual-qa.py --fast --interactive` (auto-entering `nix develop .#qa` when needed). `./scripts/check.sh --release` runs the full multi-viewport/theme/Balmer visual matrix plus `nix flake check --all-systems`. Before tagging a formal `v*` release, run `./scripts/dry-ci.sh --watch` on the pushed candidate branch to dispatch remote `ci.yml`, `release.yml` (Ubuntu + macOS test matrix and 4-target binary smoke tests, publish skipped), and `nix-check.yml` via `workflow_dispatch`.
4. **Targeted visual QA and local branch diffing (after UI, CSS, or template changes):**
   `./scripts/check.sh --visual --fast --views <views>` (auto-entering the cached QA shell when needed) checks `1728x1080` dark against the `spectral-expansion` showcase (`scripts/seed-demo.sh` / `scripts/seed_showcase.py`, plus `--scenario hostile` for fail-closed browser diagnostics).
   Before a wide UI refactor, capture a local baseline with `--save-baseline` and compare afterward with `--diff-baseline` (pass `--fail-on-diff` to gate on pixel changes; contact sheet writes to `<out-dir>/diff-report.html`).
   To refresh all 19 GitHub Pages screenshots in `docs/images/*.png`, run `nix develop .#qa -c python3 ./scripts/capture-docs-screenshots.py`.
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

## Architecture and goal invariants

- **Local-first and offline web workbench:** `assets/app.css`, `assets/js/`, and rendered HTML pages must never depend on external CDN assets or executable inline scripts (only local `src=` scripts and `application/json` data islands are permitted; enforced by `src/web/tests/security.rs`).
- **CLI-owned evidence and Merkle integrity:** `.evidence/` receipts are owned exclusively by CLI commands, blind referees stay isolated from card notes and dead ends, and 3-way receipt/TOML mergers stay commutative, idempotent, and epistemically conservative (enforced by `src/harness.rs`, `src/referee/`, and `src/merge.rs`).
- **Clean module boundaries:** pure arXiv/DOI normalization lives in `src/identifiers.rs`, shared HTTP/CSRF/partial helpers live in `src/web/http.rs`, cross-page URL builders live in `src/web/urls.rs`, and `src/frontier.rs` is imported directly rather than re-exported through `src/merkle.rs`.
- **CLI reference parity:** every non-hidden top-level and nested `clap` subcommand must be documented in `docs/cli-reference.md` (enforced by `cli_reference_covers_all_clap_subcommands` in `src/main.rs`).
- **Hotspot and lint discipline:** `scripts/repo-health.py` enforces structural coupling and anti-retreading ratchets: module-DAG and SCC ceilings (`dag`/`diff`/`fsutil`/`git`/`identifiers`/`subprocess`/`tex_scan` pure leaves, zero top-level/web/manuscript/library cycles, zero `web::views` imports of `web::state` or `web::handlers`, zero domain imports of `cli`/`web`, and per-file cross-subsystem fan-out `<= 12`), per-function complexity/nesting ratchets (defaults cognitive `<= 80`, nesting `<= 6`), CSS hygiene (unused tokens/classes/far duplicates), zero `#[allow(...)]`, and zero `#[expect(clippy::too_many_lines)]`. File and CSS line counts are reported for visibility only, without hard LOC gates; prefer cohesive modules (`src/web/views/workbench/`, `src/web/views/graph/`, `src/sync.rs`, `src/main.rs`) over arbitrary splits, and fold `#[expect(clippy::too_many_arguments)]` parameter lists into small context structs opportunistically when touching exempted functions.
- **Explicit non-goals:** no `x86_64-darwin` Nix flake target (Intel Macs use prebuilt release tarballs), no Node/Playwright QA runner, no CSS build-step split of `assets/app.css`, and no per-PR `cargo-audit`/`cargo-deny` or blanket `clippy::pedantic`/`nursery` lints.

## Docs and commits

- Keep `docs/` and `README.md` in direct, plain English (no `Option A/B`, `Wave N`, `Phase X`, `Layer 0/-1` jargon, or em dashes).
- Keep commits thematic with clean subjects describing the user-facing or engineering change (never narrate prose-cleanup mechanics in commit subjects).
