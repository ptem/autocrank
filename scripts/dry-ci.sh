#!/usr/bin/env bash
set -euo pipefail

# Trigger pre-release dry CI runs (ci.yml + release.yml + nix-check.yml) on a
# pushed branch without cutting a tag or publishing a GitHub Release.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REF=""
TAG=""
WORKFLOWS_RAW=""
WATCH=0
DRY_RUN=0
ALLOW_STALE=0
FORCE=0

usage() {
  cat <<'EOF'
Usage: ./scripts/dry-ci.sh [options]

Dispatch pre-release dry runs of ci.yml, release.yml (Ubuntu + macOS tests and
4-target binary smoke tests, publish skipped), and nix-check.yml via GitHub CLI.

Options:
  --ref <branch>         Remote branch ref to run against (default: current git branch)
  --tag <label>          Optional dry-run tag label for release.yml (default: v<Cargo.toml>-dryrun)
  --workflows <csv>      Subset of workflows to dispatch: ci, release, nix-check (default: all)
  --watch                Wait for the triggered runs to appear and watch them in parallel
  --force                Dispatch ci.yml/nix-check.yml even if already green or running for origin/<ref>
  --allow-stale          Allow dispatching even if local HEAD differs from origin/<ref>
  --dry-run              Print the gh commands without dispatching workflows
  -h, --help             Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --ref) REF="${2:?missing value for --ref}"; shift 2 ;;
    --tag) TAG="${2:?missing value for --tag}"; shift 2 ;;
    --workflows) WORKFLOWS_RAW="${2:?missing value for --workflows}"; shift 2 ;;
    --watch) WATCH=1; shift ;;
    --force) FORCE=1; shift ;;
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

REMOTE_SHA="$(git -C "$ROOT" rev-parse --verify --quiet "refs/remotes/origin/${REF}" || true)"
if [[ "$ALLOW_STALE" -eq 0 ]]; then
  if [[ -z "$REMOTE_SHA" ]]; then
    echo "FAIL: origin/${REF} not found locally. Push '${REF}' (or fetch origin) first, or pass --allow-stale." >&2
    exit 1
  fi
  local_branch_sha="$(git -C "$ROOT" rev-parse --verify --quiet "refs/heads/${REF}" || true)"
  if [[ -n "$local_branch_sha" && "$local_branch_sha" != "$REMOTE_SHA" ]]; then
    echo "FAIL: local branch '${REF}' (${local_branch_sha:0:8}) differs from origin/${REF} (${REMOTE_SHA:0:8})." >&2
    echo "Push '${REF}' first so GitHub Actions tests your latest commits, or pass --allow-stale." >&2
    exit 1
  fi
fi

if [[ -n "$CURRENT_BRANCH" && "$REF" == "$CURRENT_BRANCH" ]]; then
  if [[ -n "$(git -C "$ROOT" status --porcelain)" ]]; then
    echo "WARN: working tree has uncommitted changes; GitHub Actions will test pushed commits on origin/${REF} only." >&2
  fi
fi

WORKFLOWS=()
if [[ -n "$WORKFLOWS_RAW" ]]; then
  IFS=',' read -r -a requested_wfs <<< "$WORKFLOWS_RAW"
  for raw_wf in "${requested_wfs[@]}"; do
    wf_norm="${raw_wf// /}"
    case "$wf_norm" in
      ci|ci.yml) wf_file="ci.yml" ;;
      release|release.yml) wf_file="release.yml" ;;
      nix-check|nix-check.yml) wf_file="nix-check.yml" ;;
      "") continue ;;
      *)
        echo "FAIL: unknown workflow '${raw_wf}' (expected ci, release, or nix-check)." >&2
        exit 2
        ;;
    esac
    seen=0
    for existing in ${WORKFLOWS[@]+"${WORKFLOWS[@]}"}; do
      if [[ "$existing" == "$wf_file" ]]; then
        seen=1
        break
      fi
    done
    if [[ "$seen" -eq 0 ]]; then
      WORKFLOWS+=("$wf_file")
    fi
  done
  if [[ "${#WORKFLOWS[@]}" -eq 0 ]]; then
    echo "FAIL: --workflows must name at least one workflow (ci, release, nix-check)." >&2
    exit 2
  fi
else
  WORKFLOWS=(ci.yml release.yml nix-check.yml)
fi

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

TO_DISPATCH=()
WATCH_WORKFLOWS=()

# Portable Bash 3.2 per-workflow state (avoids Bash 4+ `declare -A`).
RUN_ID_ci=""
RUN_ID_release=""
RUN_ID_nix_check=""
PREV_RUN_ID_ci="0"
PREV_RUN_ID_release="0"
PREV_RUN_ID_nix_check="0"
WATCH_PID_ci=""
WATCH_PID_release=""
WATCH_PID_nix_check=""

get_run_id() {
  case "$1" in
    ci.yml) printf '%s' "$RUN_ID_ci" ;;
    release.yml) printf '%s' "$RUN_ID_release" ;;
    nix-check.yml) printf '%s' "$RUN_ID_nix_check" ;;
  esac
}
set_run_id() {
  case "$1" in
    ci.yml) RUN_ID_ci="$2" ;;
    release.yml) RUN_ID_release="$2" ;;
    nix-check.yml) RUN_ID_nix_check="$2" ;;
  esac
}
get_prev_run_id() {
  case "$1" in
    ci.yml) printf '%s' "$PREV_RUN_ID_ci" ;;
    release.yml) printf '%s' "$PREV_RUN_ID_release" ;;
    nix-check.yml) printf '%s' "$PREV_RUN_ID_nix_check" ;;
  esac
}
set_prev_run_id() {
  case "$1" in
    ci.yml) PREV_RUN_ID_ci="$2" ;;
    release.yml) PREV_RUN_ID_release="$2" ;;
    nix-check.yml) PREV_RUN_ID_nix_check="$2" ;;
  esac
}
get_watch_pid() {
  case "$1" in
    ci.yml) printf '%s' "$WATCH_PID_ci" ;;
    release.yml) printf '%s' "$WATCH_PID_release" ;;
    nix-check.yml) printf '%s' "$WATCH_PID_nix_check" ;;
  esac
}
set_watch_pid() {
  case "$1" in
    ci.yml) WATCH_PID_ci="$2" ;;
    release.yml) WATCH_PID_release="$2" ;;
    nix-check.yml) WATCH_PID_nix_check="$2" ;;
  esac
}

if [[ "$DRY_RUN" -eq 0 && "$FORCE" -eq 0 && -n "$REMOTE_SHA" ]]; then
  for wf in "${WORKFLOWS[@]}"; do
    # release.yml does not auto-run on branch pushes, so always dispatch it.
    if [[ "$wf" == "release.yml" ]]; then
      TO_DISPATCH+=("$wf")
      WATCH_WORKFLOWS+=("$wf")
      continue
    fi
    if [[ "$wf" == "ci.yml" ]]; then
      # Only reuse full workflow_dispatch ci.yml runs so a docs-only push run
      # (which skips clippy/test/visual/msrv) never satisfies a dry-CI check.
      jq_filter='([.[] | select(.event == "workflow_dispatch" and .status == "completed" and .conclusion == "success")] | .[0].databaseId) as $ok | ([.[] | select(.event == "workflow_dispatch" and (.status == "queued" or .status == "in_progress" or .status == "requested" or .status == "waiting" or .status == "pending"))] | .[0].databaseId) as $act | if $ok != null then "ok:\($ok)" elif $act != null then "active:\($act)" else "" end'
    else
      jq_filter='([.[] | select(.status == "completed" and .conclusion == "success")] | .[0].databaseId) as $ok | ([.[] | select(.status == "queued" or .status == "in_progress" or .status == "requested" or .status == "waiting" or .status == "pending")] | .[0].databaseId) as $act | if $ok != null then "ok:\($ok)" elif $act != null then "active:\($act)" else "" end'
    fi
    existing_state="$(
      cd "$ROOT" && gh run list \
        --workflow "$wf" \
        --commit "$REMOTE_SHA" \
        --limit 10 \
        --json databaseId,event,status,conclusion \
        --jq "$jq_filter" \
        2>/dev/null || true
    )"
    case "$existing_state" in
      ok:*)
        passed_id="${existing_state#ok:}"
        echo "==> Skipping ${wf}: already passed for ${REMOTE_SHA:0:8} (run ${passed_id}; pass --force to re-run)"
        continue
        ;;
      active:*)
        active_id="${existing_state#active:}"
        echo "==> Reusing in-flight ${wf} run ${active_id} for ${REMOTE_SHA:0:8}"
        set_run_id "$wf" "$active_id"
        WATCH_WORKFLOWS+=("$wf")
        continue
        ;;
    esac
    TO_DISPATCH+=("$wf")
    WATCH_WORKFLOWS+=("$wf")
  done
else
  TO_DISPATCH=("${WORKFLOWS[@]}")
  WATCH_WORKFLOWS=("${WORKFLOWS[@]}")
fi

if [[ "$DRY_RUN" -eq 0 && "$WATCH" -eq 1 ]]; then
  for wf in ${TO_DISPATCH[@]+"${TO_DISPATCH[@]}"}; do
    prev_id="$(
      cd "$ROOT" && gh run list \
        --workflow "$wf" \
        --branch "$REF" \
        --event workflow_dispatch \
        --limit 1 \
        --json databaseId \
        --jq '.[0].databaseId // 0'
    )"
    set_prev_run_id "$wf" "${prev_id:-0}"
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

for wf in ${TO_DISPATCH[@]+"${TO_DISPATCH[@]}"}; do
  run_dispatch "$wf"
done

if [[ "$DRY_RUN" -eq 1 ]]; then
  if [[ "$WATCH" -eq 1 ]]; then
    echo "[dry-run] Would snapshot previous workflow_dispatch run IDs and watch ${#TO_DISPATCH[@]} newly created run(s) in parallel."
  fi
  exit 0
fi

if [[ "${#WATCH_WORKFLOWS[@]}" -eq 0 ]]; then
  echo "OK: all requested workflows already passed for '${REF}' (${REMOTE_SHA:0:8})."
  exit 0
fi

if [[ "$WATCH" -eq 0 ]]; then
  if [[ "${#DISPATCHED[@]}" -gt 0 ]]; then
    echo "OK: dispatched ${DISPATCHED[*]} on '${REF}'. Inspect with: gh run list --branch ${REF} --limit 6"
  else
    echo "OK: reusing in-flight runs on '${REF}'. Inspect with: gh run list --branch ${REF} --limit 6"
  fi
  exit 0
fi

if [[ "${#TO_DISPATCH[@]}" -gt 0 ]]; then
  echo "==> Waiting for newly dispatched runs on '${REF}'..."
  for _ in $(seq 1 20); do
    pending=0
    for wf in ${TO_DISPATCH[@]+"${TO_DISPATCH[@]}"}; do
      if [[ -n "$(get_run_id "$wf")" ]]; then
        continue
      fi
      pending=1
      prev_id="$(get_prev_run_id "$wf")"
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
        set_run_id "$wf" "$run_id"
        echo "    found ${wf}: run ${run_id}"
      fi
    done
    if [[ "$pending" -eq 0 ]]; then
      break
    fi
    sleep 3
  done
fi

WATCH_TMP="$(mktemp -d)"
trap 'rm -rf "$WATCH_TMP"' EXIT

FAILURES=0
for wf in ${WATCH_WORKFLOWS[@]+"${WATCH_WORKFLOWS[@]}"}; do
  rid="$(get_run_id "$wf")"
  if [[ -z "$rid" ]]; then
    echo "FAIL: timed out finding dispatched run for ${wf}." >&2
    FAILURES=1
    continue
  fi
  echo "==> Watching ${wf} (run ${rid}) in parallel..."
  (
    log="${WATCH_TMP}/${wf}.log"
    if (cd "$ROOT" && gh run watch "$rid" --exit-status >"$log" 2>&1); then
      echo "PASS: ${wf} (run ${rid})"
    else
      echo "FAIL: ${wf} (run ${rid}) failed:" >&2
      tail -n 30 "$log" >&2 || true
      exit 1
    fi
  ) &
  set_watch_pid "$wf" "$!"
done

for wf in ${WATCH_WORKFLOWS[@]+"${WATCH_WORKFLOWS[@]}"}; do
  pid="$(get_watch_pid "$wf")"
  if [[ -n "$pid" ]]; then
    if ! wait "$pid"; then
      FAILURES=1
    fi
  fi
done

if [[ "$FAILURES" -ne 0 ]]; then
  exit 1
fi
echo "OK: all dry CI workflows passed on '${REF}'."
