#!/usr/bin/env bash
set -euo pipefail

# Opt-in live contract checker against real installed `claude` and `agy` CLIs.
#
# Tier 2 (default, 0 tokens, ~2s):
#   Checks that every flag emitted by `prepare_cli_invocation` still exists in
#   `claude --help` / `agy --help`, and verifies `claude auth status --json`
#   and `agy models` parse cleanly with autocrank's real parsers.
#
# Tier 3 (--live, ~50-100 tokens):
#   Runs a minimal 1-turn Referee + Dev canary through autocrank's real driver
#   invoker against installed `claude` / `agy`, asserting NDJSON/JSON parsing,
#   token accounting, and live StreamSummarizer output.
#
# Cassette refresh (--live --record):
#   Redacts volatile IDs/paths and updates `tests/fixtures/cli-cassettes/`,
#   then immediately re-runs the Tier 1 offline cassette replay test.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ORIG_ARGS=("$@")
if [[ -z "${IN_NIX_SHELL:-}" && -z "${AUTOCRANK_CONTRACT_IN_DIRENV:-}" ]] && command -v direnv >/dev/null 2>&1 && [[ -d "$ROOT/.direnv" ]]; then
  echo "==> Entering cached direnv shell..."
  exec env AUTOCRANK_CONTRACT_IN_DIRENV=1 direnv exec "$ROOT" "$ROOT/scripts/cli-contract-check.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
fi
if [[ -z "${AUTOCRANK_CONTRACT_IN_NIX:-}" ]] && ! command -v cargo >/dev/null 2>&1 && command -v nix >/dev/null 2>&1 && [[ -f "$ROOT/flake.nix" ]]; then
  echo "==> Entering nix develop $ROOT..."
  exec env AUTOCRANK_CONTRACT_IN_NIX=1 nix develop "$ROOT" --command "$ROOT/scripts/cli-contract-check.sh" ${ORIG_ARGS[@]+"${ORIG_ARGS[@]}"}
fi

LIVE=0
RECORD=0
DRIVERS=""
CLAUDE_MODEL=""
AGY_MODEL=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      cat <<'EOF'
Usage: ./scripts/cli-contract-check.sh [options]

Options:
  --live                 Run Tier 3 minimal 1-turn live canary (~50-100 tokens) after Tier 2
  --record               Update tests/fixtures/cli-cassettes/ with redacted wire traces (use with --live)
  --driver <list>        Comma-separated subset to check: claude, agy (default: both if installed)
  --claude-model <slug>  Override Claude model for --live canary (default: haiku)
  --agy-model <slug>     Override Antigravity model for --live canary (default: gemini-3-flash)
  -h, --help             Show this help
EOF
      exit 0
      ;;
    --live)
      LIVE=1
      shift
      ;;
    --record)
      RECORD=1
      shift
      ;;
    --driver|--drivers)
      DRIVERS="${2:-}"
      shift 2
      ;;
    --claude-model)
      CLAUDE_MODEL="${2:-}"
      shift 2
      ;;
    --agy-model)
      AGY_MODEL="${2:-}"
      shift 2
      ;;
    *)
      echo "Unknown option: $1 (try --help)" >&2
      exit 2
      ;;
  esac
done

if [[ "$RECORD" -eq 1 && "$LIVE" -eq 0 ]]; then
  echo "Error: --record requires --live so all cassettes are refreshed consistently." >&2
  exit 2
fi

export AUTOCRANK_CONTRACT_DRIVERS="$DRIVERS"
export AUTOCRANK_RECORD_CASSETTES="$RECORD"
[[ -n "$CLAUDE_MODEL" ]] && export AUTOCRANK_LIVE_CLAUDE_MODEL="$CLAUDE_MODEL"
[[ -n "$AGY_MODEL" ]] && export AUTOCRANK_LIVE_AGY_MODEL="$AGY_MODEL"

echo "==> [Tier 2] Zero-token live CLI contract check (flags + auth/models probes)"
cargo test --offline --bin autocrank drivers::tests::live_cli_contract_zero_token -- --ignored --exact --nocapture

if [[ "$LIVE" -eq 1 ]]; then
  echo "==> [Tier 3] Live 1-turn CLI canary (real claude / agy wire traces)"
  AUTOCRANK_LIVE_CLI_TEST=1 \
    cargo test --offline --bin autocrank drivers::tests::live_cli_canary_one_turn -- --ignored --exact --nocapture
fi

if [[ "$RECORD" -eq 1 ]]; then
  echo "==> [Tier 1] Replaying newly recorded cassettes offline"
  cargo test --offline --bin autocrank drivers::tests::cassettes_replay_claude_and_agy_wire_traces -- --exact
fi

echo "OK: CLI contract check passed."
