#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "==> [1/3] cargo fmt --check"
cargo fmt --check

echo "==> [2/3] cargo clippy --offline --all-targets -- -D warnings"
cargo clippy --offline --all-targets -- -D warnings

echo "==> [3/3] cargo test --offline (unit + HTML/security invariants + E2E workflows)"
cargo test --offline

echo "OK: local CI passed."
