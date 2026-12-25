#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: ./scripts/check.sh [--low-power] [--light [--all | test_filter...] | --fast [test_filter...] | --visual [visual-qa args...] | --qa | --release]

Modes:
  (default)              Core offline CI: fmt + clippy + cargo test (symlinked TMPDIR) + repo-health
  --light, -l [args...]  Fast iteration loop (respects --low-power / AUTOCRANK_LOW_POWER=1):
                         fmt + cargo check --bin autocrank (--all for --all-targets, or targeted unit tests) + repo-health
  --fast, -f [args...]   Tight iteration loop: cargo test --offline --bin autocrank [args...]
  --visual [args...]     Targeted visual QA: python3 ./scripts/visual-qa.py [args...]
  --qa                   Pre-push QA: core CI + visual-qa --fast --interactive --no-screenshots
  --release              Full release gate: core CI + full visual-qa + nix flake check --no-build
                         (set AUTOCRANK_FULL_NIX_CHECK=1 for a full sandboxed Nix build)

Modifiers / environment:
  --low-power            Cap Cargo/test concurrency (AUTOCRANK_JOBS, default 2) and run at low CPU/IO priority
  AUTOCRANK_LOW_POWER=1  Same as --low-power for every invocation
  AUTOCRANK_JOBS=N       Override job/thread cap used by --light, --low-power, and Nix checks (default: 2)
  AUTOCRANK_FULL_NIX_CHECK=1  Run full sandboxed `nix flake check --all-systems` in --release
EOF
}

apply_low_power() {
  local jobs="${AUTOCRANK_JOBS:-${CARGO_BUILD_JOBS:-2}}"
  export AUTOCRANK_LOW_POWER=1
  export AUTOCRANK_JOBS="$jobs"
  export CARGO_BUILD_JOBS="$jobs"
  export RUST_TEST_THREADS="$jobs"
  export RAYON_NUM_THREADS="$jobs"
  if [[ -z "${AUTOCRANK_CHECK_THROTTLED:-}" ]]; then
    local prefix=()
    if command -v ionice >/dev/null 2>&1 && ionice -c 2 -n 7 true 2>/dev/null; then
      prefix+=(ionice -c 2 -n 7)
    fi
    if command -v nice >/dev/null 2>&1 && nice -n 15 true 2>/dev/null; then
      prefix+=(nice -n 15)
    fi
    if [[ "${#prefix[@]}" -gt 0 ]]; then
      exec env AUTOCRANK_CHECK_THROTTLED=1 "${prefix[@]}" "$ROOT/scripts/check.sh" "$@"
    fi
    export AUTOCRANK_CHECK_THROTTLED=1
  fi
}

has_chromium() {
  if [[ -n "${CHROMIUM_BIN:-}" && -x "${CHROMIUM_BIN}" ]]; then
    return 0
  fi
  command -v chromium >/dev/null 2>&1 ||
    command -v chromium-browser >/dev/null 2>&1 ||
    command -v google-chrome >/dev/null 2>&1 ||
    command -v google-chrome-stable >/dev/null 2>&1 ||
    [[ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ]] ||
    [[ -x "/Applications/Chromium.app/Contents/MacOS/Chromium" ]]
}

maybe_enter_nix() {
  local shell_ref="$1"
  shift
  if [[ -n "${AUTOCRANK_CHECK_IN_NIX:-}" ]] || ! command -v nix >/dev/null 2>&1 || [[ ! -f "$ROOT/flake.nix" ]]; then
    return 0
  fi
  # Always enter the cached direnv shell when outside a Nix devShell so host cargo/rustc
  # never drifts from flake.nix's toolchain and triggers full dependency rebuilds.
  if [[ -z "${IN_NIX_SHELL:-}" && -z "${AUTOCRANK_CHECK_IN_DIRENV:-}" ]] && command -v direnv >/dev/null 2>&1 && [[ -d "$ROOT/.direnv" ]]; then
    echo "==> Entering cached direnv shell..."
    exec env AUTOCRANK_CHECK_IN_DIRENV=1 direnv exec "$ROOT" "$ROOT/scripts/check.sh" "$@"
  fi
  local need=0
  if ! command -v cargo >/dev/null 2>&1 || ! command -v python3 >/dev/null 2>&1; then
    need=1
  fi
  if [[ "$shell_ref" == "$ROOT#qa" ]] && { ! has_chromium || ! command -v pdftoppm >/dev/null 2>&1; }; then
    need=1
  fi
  if [[ "$need" -eq 1 ]]; then
    echo "==> Entering nix develop $shell_ref..."
    exec env AUTOCRANK_CHECK_IN_NIX=1 nix develop "$shell_ref" --command "$ROOT/scripts/check.sh" "$@"
  fi
}

run_core_ci() {
  echo "==> [1/4] cargo fmt --check"
  cargo fmt --check

  echo "==> [2/4] cargo clippy --offline --all-targets -- -D warnings"
  cargo clippy --offline --all-targets -- -D warnings

  echo "==> [3/4] cargo test --offline (symlinked TMPDIR: unit + HTML/security + E2E)"
  (
    real_tmp="$(mktemp -d)"
    sym_tmp="${real_tmp}-sym"
    trap 'rm -rf "$sym_tmp" "$real_tmp"' EXIT
    ln -s "$real_tmp" "$sym_tmp"
    TMPDIR="$sym_tmp" GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null cargo test --offline
  )

  echo "==> [4/4] python3 ./scripts/repo-health.py + qa unit tests"
  python3 -m unittest discover -s scripts/qa -t scripts -p 'test_*.py'
  python3 ./scripts/repo-health.py

  local hygiene_script="${HOME:-}/.gemini/config/skills/unslop-code/scripts/diff-hygiene.sh"
  if [[ -x "$hygiene_script" ]]; then
    echo "==> [hygiene] diff-hygiene.sh"
    "$hygiene_script" --repo "$ROOT"
  fi
}

run_light_ci() {
  echo "==> [light 1/3] cargo fmt --check (jobs=${CARGO_BUILD_JOBS:-auto})"
  cargo fmt --check

  if [[ "${1:-}" == "--all" ]]; then
    shift
    echo "==> [light 2/3] cargo check --offline --all-targets"
    cargo check --offline --all-targets "$@"
  elif [[ $# -gt 0 ]]; then
    echo "==> [light 2/3] cargo test --offline --bin autocrank $*"
    GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null cargo test --offline --bin autocrank "$@"
  else
    echo "==> [light 2/3] cargo check --offline --bin autocrank"
    cargo check --offline --bin autocrank
  fi

  echo "==> [light 3/3] python3 ./scripts/repo-health.py"
  python3 ./scripts/repo-health.py
}

if [[ "${1:-}" == "--low-power" ]]; then
  shift
  export AUTOCRANK_LOW_POWER=1
fi

case "${1:-}" in
  -h|--help)
    usage
    exit 0
    ;;
  -l|--light)
    maybe_enter_nix "$ROOT" "$@"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power "$@"
    fi
    shift
    run_light_ci "$@"
    echo "OK: light iteration checks passed."
    exit 0
    ;;
  -f|--fast)
    maybe_enter_nix "$ROOT" "$@"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power "$@"
    fi
    shift
    echo "==> [fast] cargo test --offline --bin autocrank $*"
    GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null cargo test --offline --bin autocrank "$@"
    echo "OK: fast unit checks passed."
    exit 0
    ;;
  --visual)
    maybe_enter_nix "$ROOT#qa" "$@"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power "$@"
    fi
    shift
    exec python3 ./scripts/visual-qa.py "$@"
    ;;
  --qa)
    maybe_enter_nix "$ROOT#qa" "$@"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power "$@"
    fi
    run_core_ci
    echo "==> [qa] python3 ./scripts/visual-qa.py --fast --interactive --no-screenshots"
    python3 ./scripts/visual-qa.py --fast --interactive --no-screenshots
    echo "OK: local QA passed. (Run ./scripts/cli-contract-check.sh after driver or prompt changes.)"
    exit 0
    ;;
  --release)
    maybe_enter_nix "$ROOT#qa" "$@"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power "$@"
    fi
    echo "==> [release] ./scripts/bump-version.sh --check"
    "$ROOT/scripts/bump-version.sh" --check
    run_core_ci
    echo "==> [release] python3 ./scripts/visual-qa.py (full viewport/theme/Balmer/interactive matrix)"
    python3 ./scripts/visual-qa.py
    if command -v nix >/dev/null 2>&1 && [[ -f "$ROOT/flake.nix" ]]; then
      untracked="$(git ls-files --others --exclude-standard)"
      if [[ -n "$untracked" ]]; then
        echo "FAIL: untracked files are invisible to git-based nix flake check:" >&2
        while IFS= read -r f; do
          echo "  $f" >&2
        done <<< "$untracked"
        echo "Stage intent-to-add (git add -N <files>) or commit them first." >&2
        exit 1
      fi
      nix_cores="${AUTOCRANK_JOBS:-${CARGO_BUILD_JOBS:-3}}"
      if [[ "${AUTOCRANK_FULL_NIX_CHECK:-0}" == "1" ]]; then
        echo "==> [release] nix flake check --all-systems (cores=$nix_cores, max-jobs=1)"
        nix flake check --all-systems --cores "$nix_cores" --max-jobs 1
      else
        echo "==> [release] nix flake check --no-build --all-systems (set AUTOCRANK_FULL_NIX_CHECK=1 for full sandbox build)"
        nix flake check --no-build --all-systems --cores "$nix_cores" --max-jobs 1
      fi
    else
      echo "==> [release] skipping nix flake check (nix not on PATH)"
    fi
    echo "OK: full release gate passed."
    exit 0
    ;;
  "")
    maybe_enter_nix "$ROOT"
    if [[ "${AUTOCRANK_LOW_POWER:-0}" == "1" ]]; then
      apply_low_power
    fi
    run_core_ci
    echo "OK: local CI passed."
    exit 0
    ;;
  *)
    echo "Unknown option: $1 (try --help)" >&2
    exit 2
    ;;
esac
