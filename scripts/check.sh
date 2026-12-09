#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

case "${1:-}" in
  -h|--help)
    cat <<'EOF'
Usage: ./scripts/check.sh [--fast [test_filter...]]

Modes:
  (default)             Full local CI: fmt + clippy + unit + E2E tests (also updates target/debug/autocrank)
  --fast, -f [args...]  Tight iteration loop: cargo test --offline --bin autocrank [args...]
EOF
    exit 0
    ;;
  -f|--fast)
    shift
    echo "==> [fast] cargo test --offline --bin autocrank $*"
    cargo test --offline --bin autocrank "$@"
    echo "OK: fast unit checks passed."
    exit 0
    ;;
esac

echo "==> [1/3] cargo fmt --check"
cargo fmt --check

echo "==> [2/3] cargo clippy --offline --all-targets -- -D warnings"
cargo clippy --offline --all-targets -- -D warnings

echo "==> [3/3] cargo test --offline (unit + HTML/security invariants + E2E workflows)"
cargo test --offline

echo "OK: local CI passed."
