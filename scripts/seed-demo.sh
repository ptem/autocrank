#!/usr/bin/env bash
set -euo pipefail

# Reproducibly seeds the rich 3-thread `spectral-expansion` showcase & QA workspace
# (default: /tmp/autocrank-demo) via `scripts/seed_showcase.py`.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="/tmp/autocrank-demo"
SCENARIO="showcase"
ORIG_ARGS=("$@")
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      cat <<'EOF'
Usage: ./scripts/seed-demo.sh [--scenario showcase|hostile] [target_dir]

Seeds the reproducible spectral-expansion showcase (or hostile QA fixture) into
target_dir (default: /tmp/autocrank-demo).
EOF
      exit 0
      ;;
    --scenario|--kind)
      SCENARIO="${2:-showcase}"
      shift 2
      ;;
    -*)
      echo "error: unknown flag '$1' (run with --help)" >&2
      exit 2
      ;;
    *)
      TARGET="$1"
      shift
      ;;
  esac
done
DEFAULT_BIN="$ROOT/target/debug/autocrank"
EXPLICIT_BIN="${AUTOCRANK_BIN:-}"

binary_is_stale() {
  local bin="$1"
  [[ ! -x "$bin" ]] && return 0
  [[ "$ROOT/Cargo.toml" -nt "$bin" || "$ROOT/Cargo.lock" -nt "$bin" ]] && return 0
  local newer
  newer="$(find "$ROOT/src" "$ROOT/assets" -type f -newer "$bin" -print -quit)"
  [[ -n "$newer" ]]
}

if [[ -n "$EXPLICIT_BIN" ]]; then
  if [[ ! -x "$EXPLICIT_BIN" ]]; then
    echo "error: AUTOCRANK_BIN does not point to an executable binary: $EXPLICIT_BIN" >&2
    exit 1
  fi
  BIN="$EXPLICIT_BIN"
  NEED_CARGO=0
else
  BIN="$DEFAULT_BIN"
  if binary_is_stale "$BIN"; then
    NEED_CARGO=1
  else
    NEED_CARGO=0
  fi
fi

# Re-exec into the Nix QA shell BEFORE building or seeding when python3, lean, or needed cargo are missing.
if ! command -v python3 >/dev/null 2>&1 || ! command -v lean >/dev/null 2>&1 || { [[ "$NEED_CARGO" -eq 1 ]] && ! command -v cargo >/dev/null 2>&1; }; then
  if command -v nix >/dev/null 2>&1 && [[ -z "${AUTOCRANK_SEED_IN_NIX:-}" ]]; then
    export AUTOCRANK_SEED_IN_NIX=1
    exec nix develop "$ROOT#qa" --command "$ROOT/scripts/seed-demo.sh" "${ORIG_ARGS[@]}"
  fi
fi

if [[ "$NEED_CARGO" -eq 1 ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "error: cargo not found on PATH to build $BIN (run inside \`nix develop .#qa\` or set AUTOCRANK_BIN)" >&2
    exit 1
  fi
  echo "Building autocrank binary..."
  cargo build --offline --manifest-path "$ROOT/Cargo.toml" --bin autocrank
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 not found on PATH (run inside \`nix develop .#qa\`)" >&2
  exit 1
fi

exec python3 "$ROOT/scripts/seed_showcase.py" --bin "$BIN" --scenario "$SCENARIO" "$TARGET"
