#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

usage() {
  cat <<'EOF'
Usage: ./scripts/check.sh [--fast [test_filter...] | --qa | --release]

Modes:
  (default)             Core offline CI: fmt + clippy + cargo test + repo-health
  --fast, -f [args...]  Tight iteration loop: cargo test --offline --bin autocrank [args...]
  --qa                  Pre-push QA: core CI + symlinked-TMPDIR tests + visual-qa --fast --interactive
  --release             Full release gate: core CI + symlinked-TMPDIR tests + full visual-qa + nix flake check
EOF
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
  local need=0
  if ! command -v cargo >/dev/null 2>&1 || ! command -v python3 >/dev/null 2>&1; then
    need=1
  fi
  if [[ "$shell_ref" == "$ROOT#qa" ]] && ! has_chromium; then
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

  echo "==> [3/4] cargo test --offline (unit + HTML/security invariants + E2E workflows)"
  cargo test --offline

  echo "==> [4/4] python3 ./scripts/repo-health.py"
  python3 ./scripts/repo-health.py
}

run_symlinked_tests() {
  echo "==> [qa] cargo test --offline under symlinked TMPDIR"
  (
    real_tmp="$(mktemp -d)"
    sym_tmp="${real_tmp}-sym"
    trap 'rm -rf "$sym_tmp" "$real_tmp"' EXIT
    ln -s "$real_tmp" "$sym_tmp"
    TMPDIR="$sym_tmp" cargo test --offline
  )
}

case "${1:-}" in
  -h|--help)
    usage
    exit 0
    ;;
  -f|--fast)
    shift
    echo "==> [fast] cargo test --offline --bin autocrank $*"
    cargo test --offline --bin autocrank "$@"
    echo "OK: fast unit checks passed."
    exit 0
    ;;
  --qa)
    maybe_enter_nix "$ROOT#qa" "$@"
    run_core_ci
    run_symlinked_tests
    echo "==> [qa] python3 ./scripts/visual-qa.py --fast --interactive"
    python3 ./scripts/visual-qa.py --fast --interactive
    echo "OK: local QA passed. (Run ./scripts/cli-contract-check.sh after driver or prompt changes.)"
    exit 0
    ;;
  --release)
    maybe_enter_nix "$ROOT#qa" "$@"
    echo "==> [release] ./scripts/bump-version.sh --check"
    "$ROOT/scripts/bump-version.sh" --check
    run_core_ci
    run_symlinked_tests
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
      echo "==> [release] nix flake check --all-systems"
      nix flake check --all-systems
    else
      echo "==> [release] skipping nix flake check (nix not on PATH)"
    fi
    echo "OK: full release gate passed."
    exit 0
    ;;
  "")
    maybe_enter_nix "$ROOT"
    run_core_ci
    echo "OK: local CI passed."
    exit 0
    ;;
  *)
    echo "Unknown option: $1 (try --help)" >&2
    exit 2
    ;;
esac
