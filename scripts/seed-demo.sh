#!/usr/bin/env bash
set -euo pipefail

# Reproducibly seeds the rich 3-thread `spectral-expansion` showcase & QA workspace
# (default: /tmp/autocrank-demo) via `scripts/seed_showcase.py`.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="/tmp/autocrank-demo"
SCENARIO="showcase"
MOUNT_SPOOLS=()
ORIG_ARGS=("$@")
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      cat <<'EOF'
Usage: ./scripts/seed-demo.sh [--scenario showcase|hostile] [--mount-spool <path|url|sha256:...>]... [target_dir]

Seeds the reproducible spectral-expansion showcase (or hostile QA fixture) into
target_dir (default: /tmp/autocrank-demo), optionally mounting local or cached
.spool packs via `autocrank spool add`.
EOF
      exit 0
      ;;
    --scenario)
      SCENARIO="${2:-showcase}"
      shift 2
      ;;
    --mount-spool)
      MOUNT_SPOOLS+=("${2:?missing value for --mount-spool}")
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
  newer="$({ find "$ROOT/src" -type f -newer "$bin" 2>/dev/null || true; } | head -n 1)"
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

# Re-exec into the cached direnv or Nix QA shell BEFORE building or seeding so host cargo/rustc
# never drifts from flake.nix's toolchain and required tools are on PATH.
if [[ -z "${IN_NIX_SHELL:-}" && -z "${AUTOCRANK_SEED_IN_DIRENV:-}" ]] && command -v direnv >/dev/null 2>&1 && [[ -d "$ROOT/.direnv" ]]; then
  exec env AUTOCRANK_SEED_IN_DIRENV=1 direnv exec "$ROOT" "$ROOT/scripts/seed-demo.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
fi
if ! command -v python3 >/dev/null 2>&1 || { [[ "$NEED_CARGO" -eq 1 ]] && ! command -v cargo >/dev/null 2>&1; }; then
  if command -v nix >/dev/null 2>&1 && [[ -z "${AUTOCRANK_SEED_IN_NIX:-}" ]]; then
    export AUTOCRANK_SEED_IN_NIX=1
    exec nix develop "$ROOT#qa" --command "$ROOT/scripts/seed-demo.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
  fi
fi

if [[ "$NEED_CARGO" -eq 1 ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "error: cargo not found on PATH to build $BIN (run via \`direnv exec .\` or \`nix develop .#qa\`, or set AUTOCRANK_BIN)" >&2
    exit 1
  fi
  echo "Building autocrank binary..."
  cargo build --offline --manifest-path "$ROOT/Cargo.toml" --bin autocrank
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 not found on PATH (run via \`direnv exec .\` or \`nix develop .#qa\`)" >&2
  exit 1
fi

python3 "$ROOT/scripts/seed_showcase.py" --bin "$BIN" --scenario "$SCENARIO" "$TARGET"

if [[ "${#MOUNT_SPOOLS[@]}" -gt 0 ]]; then
  for spec in "${MOUNT_SPOOLS[@]}"; do
    echo "Mounting spool: $spec"
    "$BIN" --root "$TARGET" spool add "$spec"
  done
fi
