#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$ROOT/target/debug/autocrank"

usage() {
  cat <<'EOF'
Usage: ./scripts/dev-serve.sh <workspace-dir> [options]

Run a live local `autocrank serve` dev build against a dogfood workspace.

Modes (default: --watch):
  --watch            Watch target/debug/autocrank and restart automatically whenever
                     `./scripts/check.sh` or `cargo build` produces a fresh binary.
                     Safe alongside concurrent agent runs (no Cargo lock contention).
  --watch-src        Watch src/ and Cargo.toml, rebuilding with cargo and restarting on save.
  --once             Rebuild if stale, stop any prior managed server on --port, and start once.

Options:
  -p, --port <N>       Port to bind (default: 8770)
      --host <addr>    Host to bind (default: 127.0.0.1)
      --bg             With --once, run in background and print URL, PID, and log path
      --reseed         Re-seed <workspace-dir> via scripts/seed-demo.sh before serving
      --mount-spool S  With --reseed (or standalone), mount a .spool pack (repeatable)
      --no-build       Skip initial freshness build when binary already exists
      --no-nix         Do not auto-enter cached direnv or `nix develop .#qa` when helper tools are missing
  -h, --help           Show this help
EOF
}

ORIG_ARGS=("$@")
WORKSPACE=""
PORT="8770"
HOST="127.0.0.1"
MODE="watch"
BG=0
RESEED=0
MOUNT_SPOOLS=()
NO_BUILD=0
NO_NIX=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --watch)
      MODE="watch"
      shift
      ;;
    --watch-src)
      MODE="watch-src"
      shift
      ;;
    --once)
      MODE="once"
      shift
      ;;
    -p|--port)
      PORT="${2:-}"
      shift 2
      ;;
    --host)
      HOST="${2:-}"
      shift 2
      ;;
    --bg)
      BG=1
      shift
      ;;
    --reseed)
      RESEED=1
      shift
      ;;
    --mount-spool)
      MOUNT_SPOOLS+=("${2:?missing value for --mount-spool}")
      shift 2
      ;;
    --no-build)
      NO_BUILD=1
      shift
      ;;
    --no-nix)
      NO_NIX=1
      shift
      ;;
    -*)
      echo "Unknown option: $1 (try --help)" >&2
      exit 2
      ;;
    *)
      if [[ -z "$WORKSPACE" ]]; then
        WORKSPACE="$1"
      else
        echo "Unexpected positional argument: $1 (try --help)" >&2
        exit 2
      fi
      shift
      ;;
  esac
done

if [[ -z "$WORKSPACE" ]]; then
  echo "Error: <workspace-dir> is required." >&2
  usage >&2
  exit 2
fi

if [[ "$RESEED" -eq 0 ]]; then
  if [[ ! -d "$WORKSPACE" ]]; then
    echo "Error: workspace directory not found: $WORKSPACE" >&2
    exit 2
  fi
  WORKSPACE="$(cd "$WORKSPACE" && pwd)"
fi

if [[ "$BG" -eq 1 && "$MODE" != "once" ]]; then
  echo "Error: --bg is only supported with --once." >&2
  exit 2
fi

need_qa_shell=0
if [[ "$NO_NIX" -eq 0 && -z "${AUTOCRANK_DEV_SERVE_IN_NIX:-}" ]]; then
  if [[ -z "${IN_NIX_SHELL:-}" && -z "${AUTOCRANK_DEV_SERVE_IN_DIRENV:-}" ]] && command -v direnv >/dev/null 2>&1 && [[ -d "$ROOT/.direnv" ]]; then
    need_qa_shell=1
  fi
  if ! command -v python3 >/dev/null 2>&1 || ! command -v pdftoppm >/dev/null 2>&1; then
    need_qa_shell=1
  fi
  if [[ "$MODE" == "watch-src" ]] && ! command -v watchexec >/dev/null 2>&1; then
    need_qa_shell=1
  fi
  if [[ "$NO_BUILD" -eq 0 || "$MODE" == "watch-src" ]] && ! command -v cargo >/dev/null 2>&1; then
    need_qa_shell=1
  fi
fi

if [[ "$need_qa_shell" -eq 1 ]] && [[ -f "$ROOT/flake.nix" ]]; then
  if [[ -z "${AUTOCRANK_DEV_SERVE_IN_DIRENV:-}" ]] && command -v direnv >/dev/null 2>&1 && [[ -d "$ROOT/.direnv" ]]; then
    echo "==> Entering cached direnv shell for python3/poppler-utils/watchexec/cargo..."
    exec env AUTOCRANK_DEV_SERVE_IN_DIRENV=1 direnv exec "$ROOT" "$ROOT/scripts/dev-serve.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
  fi
  if command -v nix >/dev/null 2>&1; then
    echo "==> Entering nix develop $ROOT#qa for python3/poppler-utils/watchexec/cargo..."
    exec env AUTOCRANK_DEV_SERVE_IN_NIX=1 nix develop "$ROOT#qa" --command "$ROOT/scripts/dev-serve.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
  fi
fi

# Debug builds serve assets/app.css and assets/js/*.js live from disk via AUTOCRANK_DEV_ASSETS,
# so CSS/JS edits reload on browser refresh without recompiling the Rust binary.
export AUTOCRANK_DEV_ASSETS="${AUTOCRANK_DEV_ASSETS:-$ROOT/assets}"

binary_is_stale() {
  [[ ! -x "$BIN" ]] && return 0
  if [[ "$ROOT/Cargo.toml" -nt "$BIN" || "$ROOT/Cargo.lock" -nt "$BIN" ]]; then
    return 0
  fi
  local newer
  newer="$({ find "$ROOT/src" -type f -newer "$BIN" 2>/dev/null || true; } | head -n 1)"
  if [[ -n "$newer" ]]; then
    return 0
  fi
  return 1
}

ensure_binary() {
  if [[ "$NO_BUILD" -eq 1 && -x "$BIN" ]]; then
    return 0
  fi
  if binary_is_stale; then
    echo "==> Building $BIN..."
    (cd "$ROOT" && cargo build --offline --bin autocrank)
  fi
}

if [[ -n "${XDG_RUNTIME_DIR:-}" && -d "${XDG_RUNTIME_DIR}" ]]; then
  STATE_DIR="${XDG_RUNTIME_DIR}/autocrank-dev"
  mkdir -p "$STATE_DIR"
else
  STATE_DIR="/tmp/autocrank-dev-${UID}"
  mkdir -p "$STATE_DIR"
  chmod 700 "$STATE_DIR"
fi
PID_FILE="${STATE_DIR}/port-${PORT}.pid"
LOG_FILE="${STATE_DIR}/port-${PORT}.log"

stop_managed_pid() {
  if [[ -f "$PID_FILE" ]]; then
    local old_pid
    old_pid="$(cat "$PID_FILE" 2>/dev/null || true)"
    if [[ -n "$old_pid" ]] && kill -0 "$old_pid" 2>/dev/null; then
      local old_args
      old_args="$(ps -p "$old_pid" -o args= 2>/dev/null || true)"
      case "$old_args" in
        *autocrank*|*watchexec*)
          echo "==> Stopping previous dev server (pid $old_pid on port $PORT)..."
          kill "$old_pid" 2>/dev/null || true
          for _ in 1 2 3 4 5 6 7 8 9 10; do
            kill -0 "$old_pid" 2>/dev/null || break
            sleep 0.1
          done
          if kill -0 "$old_pid" 2>/dev/null; then
            kill -9 "$old_pid" 2>/dev/null || true
          fi
          ;;
        *)
          echo "==> Ignoring stale PID $old_pid in $PID_FILE (not autocrank/watchexec)" >&2
          ;;
      esac
    fi
    rm -f "$PID_FILE"
  fi
}

poll_watch_binary() {
  local child_pid=""
  cleanup_poll() {
    if [[ -n "$child_pid" ]] && kill -0 "$child_pid" 2>/dev/null; then
      kill "$child_pid" 2>/dev/null || true
      wait "$child_pid" 2>/dev/null || true
    fi
    rm -f "$PID_FILE"
  }
  trap cleanup_poll INT TERM EXIT

  local last_sig=""
  while true; do
    if [[ -x "$BIN" ]]; then
      local sig
      sig="$(stat -c '%i:%Y:%s' "$BIN" 2>/dev/null || stat -f '%i:%m:%z' "$BIN" 2>/dev/null || echo '')"
      if [[ "$sig" != "$last_sig" ]]; then
        if [[ -n "$child_pid" ]] && kill -0 "$child_pid" 2>/dev/null; then
          echo "==> Fresh binary detected; restarting autocrank serve on http://$HOST:$PORT..."
          kill "$child_pid" 2>/dev/null || true
          wait "$child_pid" 2>/dev/null || true
        fi
        last_sig="$sig"
        "$BIN" --root "$WORKSPACE" serve --host "$HOST" --port "$PORT" &
        child_pid=$!
        echo "$child_pid" > "$PID_FILE"
      fi
    fi
    sleep 1
  done
}

ensure_binary

if [[ "$RESEED" -eq 1 ]]; then
  seed_args=()
  for spec in ${MOUNT_SPOOLS[@]+"${MOUNT_SPOOLS[@]}"}; do
    seed_args+=(--mount-spool "$spec")
  done
  AUTOCRANK_BIN="$BIN" "$ROOT/scripts/seed-demo.sh" ${seed_args[@]+"${seed_args[@]}"} "$WORKSPACE"
  WORKSPACE="$(cd "$WORKSPACE" && pwd)"
elif [[ "${#MOUNT_SPOOLS[@]}" -gt 0 ]]; then
  for spec in "${MOUNT_SPOOLS[@]}"; do
    echo "==> Mounting spool: $spec"
    "$BIN" --root "$WORKSPACE" spool add "$spec"
  done
fi

stop_managed_pid

case "$MODE" in
  once)
    if [[ "$BG" -eq 1 ]]; then
      : > "$LOG_FILE"
      nohup "$BIN" --root "$WORKSPACE" serve --host "$HOST" --port "$PORT" >"$LOG_FILE" 2>&1 < /dev/null &
      pid=$!
      echo "$pid" > "$PID_FILE"
      for _ in $(seq 1 40); do
        if grep -q "http://" "$LOG_FILE" 2>/dev/null; then
          break
        fi
        if ! kill -0 "$pid" 2>/dev/null; then
          echo "Error: autocrank serve exited early. Log ($LOG_FILE):" >&2
          cat "$LOG_FILE" >&2
          rm -f "$PID_FILE"
          exit 1
        fi
        sleep 0.1
      done
      echo "==> Started autocrank serve (pid $pid, log $LOG_FILE):"
      head -n 5 "$LOG_FILE"
    else
      echo "==> Serving $WORKSPACE on http://$HOST:$PORT (once, foreground)..."
      exec "$BIN" --root "$WORKSPACE" serve --host "$HOST" --port "$PORT"
    fi
    ;;
  watch)
    echo "==> Watching $BIN -> serving $WORKSPACE on http://$HOST:$PORT"
    echo "    (Updates automatically whenever ./scripts/check.sh or cargo build finishes.)"
    if command -v watchexec >/dev/null 2>&1; then
      echo "$$" > "$PID_FILE"
      exec watchexec \
        --shell=none \
        --restart \
        --stop-signal SIGTERM \
        --stop-timeout 2s \
        --debounce 300ms \
        --ignore-nothing \
        --project-origin "$ROOT/target/debug" \
        --watch-non-recursive "$ROOT/target/debug" \
        --filter '/autocrank' \
        -- "$BIN" --root "$WORKSPACE" serve --host "$HOST" --port "$PORT"
    else
      echo "    (watchexec not found; using 1s binary-stat polling fallback.)"
      poll_watch_binary
    fi
    ;;
  watch-src)
    if ! command -v watchexec >/dev/null 2>&1; then
      echo "Error: --watch-src requires watchexec (run inside \`nix develop\` or \`nix develop .#qa\`)." >&2
      exit 1
    fi
    echo "==> Watching src/ and Cargo.toml -> rebuilding & serving $WORKSPACE on http://$HOST:$PORT (assets/ reload live)"
    echo "$$" > "$PID_FILE"
    exec watchexec \
      --shell=none \
      --restart \
      --stop-signal SIGTERM \
      --stop-timeout 2s \
      --debounce 300ms \
      --watch "$ROOT/src" \
      --watch "$ROOT/Cargo.toml" \
      -- bash -c 'cd "$1" && cargo build --offline --bin autocrank && exec "$2" --root "$3" serve --host "$4" --port "$5"' \
      _ "$ROOT" "$BIN" "$WORKSPACE" "$HOST" "$PORT"
    ;;
esac
