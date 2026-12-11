#!/usr/bin/env bash
set -euo pipefail

# Reproducibly seeds the rich 3-thread, 14-card `spectral-expansion` showcase & QA workspace
# (default: /tmp/autocrank-demo) via `scripts/seed_showcase.py`.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-/tmp/autocrank-demo}"
BIN="${AUTOCRANK_BIN:-$ROOT/target/debug/autocrank}"

if [[ ! -x "$BIN" ]]; then
  echo "Building autocrank binary..."
  cargo build --offline --manifest-path "$ROOT/Cargo.toml" --bin autocrank
fi

if ! command -v python3 >/dev/null 2>&1 || ! command -v lean >/dev/null 2>&1; then
  if command -v nix >/dev/null 2>&1 && [[ -z "${AUTOCRANK_SEED_IN_NIX:-}" ]]; then
    export AUTOCRANK_SEED_IN_NIX=1
    exec nix develop "$ROOT#qa" --command python3 "$ROOT/scripts/seed_showcase.py" --bin "$BIN" "$TARGET"
  fi
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 not found on PATH (run inside \`nix develop .#qa\`)" >&2
  exit 1
fi

exec python3 "$ROOT/scripts/seed_showcase.py" --bin "$BIN" "$TARGET"
