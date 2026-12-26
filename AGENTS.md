# autocrank: contributor and agent guide

## Local verification loop

1. **Tight iteration and cached direnv discipline:** Use `./scripts/check.sh --light [--all | test_filter]` (`fmt` + `cargo check --bin autocrank`, `--all` for `--all-targets`, or targeted unit tests + `repo-health.py`) or `./scripts/check.sh --fast [test_filter]` (unit tests only, using `mold` without rebuilding `target/debug/autocrank`) during edit loops, and reserve full `./scripts/check.sh` for pre-commit. Prefix any mode with `--low-power` (or set `AUTOCRANK_LOW_POWER=1`, defaulted by `.envrc.local`) to cap Cargo and test threads (`AUTOCRANK_JOBS`) at low CPU/IO priority (`nice` + `ionice`). Whenever `.direnv/` exists, run project tools via `./scripts/check.sh` or `direnv exec . <cmd>` (35ms, stays inside the sandbox) instead of `nix develop ...` (hits the Nix daemon socket and forces unsandboxed retries) and never mix host `rustc` with `flake.nix`.
2. **Core offline CI (before committing):** `./scripts/check.sh` (`fmt` + `clippy --all-targets -D warnings` + unit/HTML/security invariants + E2E tests + `scripts/repo-health.py` ratchets + `diff-hygiene.sh`). Inspect live file-size and suppression debt anytime with `direnv exec . python3 ./scripts/repo-health.py --report`.
3. **Pre-push QA (`--qa`), release gate (`--release`), and remote dry CI:**
   `./scripts/check.sh --qa` runs core CI, symlinked-`TMPDIR` tests, and `visual-qa.py --fast --interactive --no-screenshots` (auto-entering the cached `.direnv` shell). `./scripts/check.sh --release` runs the full multi-viewport/theme/Balmer visual matrix plus `nix flake check --no-build --all-systems` (set `AUTOCRANK_FULL_NIX_CHECK=1` for a full sandboxed Nix build, capped to `AUTOCRANK_JOBS` cores). For remote verification, dispatch `./scripts/dry-ci.sh` non-blocking (or `./scripts/dry-ci.sh --workflows ci,nix-check` on non-release branches; pass `--force` to bypass workflow run dedup, including in-flight reuse on the same remote SHA, independent of `--allow-stale`); before tagging a formal `v*` release, run `./scripts/dry-ci.sh --watch` (watches `ci.yml`, `release.yml`, and `nix-check.yml` in parallel; run in the background rather than blocking foreground turns).
4. **Targeted visual QA and local branch diffing (after UI, CSS, or template changes):**
   `./scripts/check.sh --visual --fast --views <views>` (auto-entering the cached QA shell when needed) checks `1728x1080` dark against the `spectral-expansion` showcase (`scripts/seed-demo.sh` / `scripts/seed_showcase.py`, plus `--scenario hostile` for fail-closed browser diagnostics) and serves `assets/` live via `AUTOCRANK_DEV_ASSETS` without rebuilding Rust on CSS/JS edits. Pass `--no-screenshots` when checking DOM geometry only.
   Before a wide UI refactor, capture a local baseline with `--save-baseline` and compare afterward with `--diff-baseline` (pass `--fail-on-diff` to gate on pixel changes; contact sheet writes to `<out-dir>/diff-report.html`).
   To refresh all 21 GitHub Pages screenshots in `docs/images/*.png`, run `direnv exec . python3 ./scripts/capture-docs-screenshots.py`.
5. **CLI driver contract check (after driver or prompt changes):** `./scripts/cli-contract-check.sh` (Tier 2 zero-token; pass `--live` for a 1-turn canary).
6. **Flake and template check (after `flake.nix` or `templates/` changes):** `nix flake check --no-build --all-systems` (or `--cores 3 --max-jobs 1` for a full local build).

## Live dogfood server

Run `./scripts/dev-serve.sh <workspace-dir> [--port 8770] [--reseed] [--mount-spool S]...` from the repo root. Debug builds export `AUTOCRANK_DEV_ASSETS=$ROOT/assets` so CSS and JS edits reload on browser refresh without rebuilding Rust.

- Default `--watch` watches `target/debug/autocrank` and restarts `autocrank serve` automatically whenever `./scripts/check.sh` or `cargo build` produces a fresh binary, avoiding Cargo lock contention during agent-driven sessions.
- Pass `--watch-src` to rebuild automatically on edits to `src/` and `Cargo.toml` during solo editing, or `--once [--bg]` for a single rebuild and restart.
- Pass `--reseed` to wipe and re-seed `<workspace-dir>` via `scripts/seed-demo.sh` (destructive), or repeatable `--mount-spool <spec>` (which also works standalone on an existing workspace).
- The script enters the cached `.direnv` shell (or `nix develop .#qa`) automatically when outside a Nix shell or when helper tools are missing on `PATH`.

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
- Keep commits thematic with clean subjects describing the user-facing or engineering change (never narrate prose-cleanup mechanics in commit subjects). Keep `git add` and `git commit` in clean, prefix-matchable commands (avoid chaining them with `&&` or heredocs where practical) and batch changes into thematic commits rather than micro-commits.
