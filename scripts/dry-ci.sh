#!/usr/bin/env bash
set -euo pipefail

# Trigger pre-release dry CI runs (ci.yml + release.yml + nix-check.yml) on a
# pushed branch without cutting a tag or publishing a GitHub Release.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REF=""
TAG=""
WATCH=0
DRY_RUN=0
ALLOW_STALE=0

usage() {
  cat <<'EOF'
Usage: ./scripts/dry-ci.sh [options]

Dispatch pre-release dry runs of ci.yml, release.yml (Ubuntu + macOS tests and
4-target binary smoke tests, publish skipped), and nix-check.yml via GitHub CLI.

Options:
  --ref <branch>   Remote branch ref to run against (default: current git branch)
  --tag <label>    Optional dry-run tag label for release.yml (default: v<Cargo.toml>-dryrun)
  --watch          Wait for the triggered runs to appear and watch them to completion
  --allow-stale    Allow dispatching even if local HEAD differs from origin/<ref>
  --dry-run        Print the gh commands without dispatching workflows
  -h, --help       Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --ref) REF="${2:?missing value for --ref}"; shift 2 ;;
    --tag) TAG="${2:?missing value for --tag}"; shift 2 ;;
    --watch) WATCH=1; shift ;;
    --allow-stale) ALLOW_STALE=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

CURRENT_BRANCH="$(git -C "$ROOT" symbolic-ref --quiet --short HEAD || true)"
if [[ -z "$REF" ]]; then
  REF="$CURRENT_BRANCH"
  if [[ -z "$REF" ]]; then
    echo "FAIL: detached HEAD; pass --ref <branch> explicitly." >&2
    exit 2
  fi
fi

if [[ "$ALLOW_STALE" -eq 0 ]]; then
  remote_sha="$(git -C "$ROOT" rev-parse --verify --quiet "refs/remotes/origin/${REF}" || true)"
  if [[ -z "$remote_sha" ]]; then
    echo "FAIL: origin/${REF} not found locally. Push '${REF}' (or fetch origin) first, or pass --allow-stale." >&2
    exit 1
  fi
  local_branch_sha="$(git -C "$ROOT" rev-parse --verify --quiet "refs/heads/${REF}" || true)"
  if [[ -n "$local_branch_sha" && "$local_branch_sha" != "$remote_sha" ]]; then
    echo "FAIL: local branch '${REF}' (${local_branch_sha:0:8}) differs from origin/${REF} (${remote_sha:0:8})." >&2
    echo "Push '${REF}' first so GitHub Actions tests your latest commits, or pass --allow-stale." >&2
    exit 1
  fi
fi

if [[ -n "$CURRENT_BRANCH" && "$REF" == "$CURRENT_BRANCH" ]]; then
  if [[ -n "$(git -C "$ROOT" status --porcelain)" ]]; then
    echo "WARN: working tree has uncommitted changes; GitHub Actions will test pushed commits on origin/${REF} only." >&2
  fi
fi

WORKFLOWS=(ci.yml release.yml nix-check.yml)

if [[ "$DRY_RUN" -eq 0 ]]; then
  if ! command -v gh >/dev/null 2>&1; then
    echo "FAIL: 'gh' CLI not found on PATH." >&2
    exit 127
  fi
  if ! gh auth status >/dev/null 2>&1; then
    echo "FAIL: gh CLI is not authenticated. Run 'gh auth login' first." >&2
    exit 1
  fi
fi

declare -A PREV_RUN_IDS=()
if [[ "$DRY_RUN" -eq 0 && "$WATCH" -eq 1 ]]; then
  for wf in "${WORKFLOWS[@]}"; do
    prev_id="$(
      cd "$ROOT" && gh run list \
        --workflow "$wf" \
        --branch "$REF" \
        --event workflow_dispatch \
        --limit 1 \
        --json databaseId \
        --jq '.[0].databaseId // 0'
    )"
    PREV_RUN_IDS["$wf"]="${prev_id:-0}"
  done
fi

DISPATCHED=()
run_dispatch() {
  local wf="$1"
  local cmd=(gh workflow run "$wf" --ref "$REF")
  if [[ "$wf" == "release.yml" && -n "$TAG" ]]; then
    cmd+=(-f "tag=${TAG}")
  fi
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[dry-run]'
    printf ' %q' "${cmd[@]}"
    printf '\n'
  else
    echo "==> Dispatching ${wf} on ref '${REF}'"
    if ! (cd "$ROOT" && "${cmd[@]}"); then
      if [[ "${#DISPATCHED[@]}" -gt 0 ]]; then
        echo "FAIL: ${wf} dispatch failed after already dispatching: ${DISPATCHED[*]}" >&2
      fi
      exit 1
    fi
    DISPATCHED+=("$wf")
  fi
}

for wf in "${WORKFLOWS[@]}"; do
  run_dispatch "$wf"
done

if [[ "$DRY_RUN" -eq 1 ]]; then
  if [[ "$WATCH" -eq 1 ]]; then
    echo "[dry-run] Would snapshot previous workflow_dispatch run IDs and watch the 3 newly created runs."
  fi
  exit 0
fi

if [[ "$WATCH" -eq 0 ]]; then
  echo "OK: dispatched ${WORKFLOWS[*]} on '${REF}'. Inspect with: gh run list --branch ${REF} --event workflow_dispatch --limit 6"
  exit 0
fi

echo "==> Waiting for newly dispatched runs on '${REF}'..."
declare -A RUN_IDS=()
for _ in $(seq 1 20); do
  for wf in "${WORKFLOWS[@]}"; do
    if [[ -n "${RUN_IDS[$wf]:-}" ]]; then
      continue
    fi
    prev_id="${PREV_RUN_IDS[$wf]:-0}"
    run_id="$(
      cd "$ROOT" && gh run list \
        --workflow "$wf" \
        --branch "$REF" \
        --event workflow_dispatch \
        --limit 5 \
        --json databaseId \
        --jq "[.[] | select(.databaseId > ${prev_id})] | sort_by(.databaseId) | last | .databaseId // empty"
    )"
    if [[ -n "$run_id" ]]; then
      RUN_IDS["$wf"]="$run_id"
      echo "    found ${wf}: run ${run_id}"
    fi
  done
  if [[ "${#RUN_IDS[@]}" -eq "${#WORKFLOWS[@]}" ]]; then
    break
  fi
  sleep 3
done

FAILURES=0
for wf in "${WORKFLOWS[@]}"; do
  rid="${RUN_IDS[$wf]:-}"
  if [[ -z "$rid" ]]; then
    echo "FAIL: timed out finding dispatched run for ${wf}." >&2
    FAILURES=1
    continue
  fi
  echo "==> Watching ${wf} (run ${rid})..."
  if ! (cd "$ROOT" && gh run watch "$rid" --exit-status); then
    echo "FAIL: ${wf} (run ${rid}) failed." >&2
    FAILURES=1
  fi
done

if [[ "$FAILURES" -ne 0 ]]; then
  exit 1
fi
echo "OK: all dry CI workflows passed on '${REF}'."
