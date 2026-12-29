#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_TOML="$ROOT/Cargo.toml"
CARGO_LOCK="$ROOT/Cargo.lock"
GETTING_STARTED="$ROOT/docs/getting-started.md"
HOSTING_DOC="$ROOT/docs/ref-hosting.md"

usage() {
  cat <<'EOF'
Usage: ./scripts/bump-version.sh [--check | <X.Y.Z>]

Modes:
  --check     Verify Cargo.toml, Cargo.lock, docs/getting-started.md, and docs/ref-hosting.md agree on version.
  <X.Y.Z>     Bump autocrank version across Cargo.toml, Cargo.lock, and docs pins, then run --check.
EOF
}

cargo_toml_version() {
  awk '
    /^\[package\]/ { in_pkg=1; next }
    /^\[/ { in_pkg=0 }
    in_pkg && /^version = "/ {
      gsub(/^version = "|".*$/, "")
      print
      exit
    }
  ' "$CARGO_TOML"
}

cargo_lock_version() {
  awk '
    /^\[\[package\]\]/ { in_ac=0; next }
    /^name = "autocrank"$/ { in_ac=1; next }
    in_ac && /^version = "/ {
      gsub(/^version = "|".*$/, "")
      print
      exit
    }
  ' "$CARGO_LOCK"
}

check_parity() {
  local ver lock_ver errs=0
  ver="$(cargo_toml_version)"
  if [[ -z "$ver" ]]; then
    echo "FAIL: could not read [package] version from Cargo.toml" >&2
    return 1
  fi

  lock_ver="$(cargo_lock_version)"
  if [[ "$lock_ver" != "$ver" ]]; then
    echo "FAIL: Cargo.lock autocrank version is '${lock_ver:-missing}', expected '$ver'" >&2
    errs=1
  fi

  if ! grep -q "AUTOCRANK_VERSION=v${ver}" "$GETTING_STARTED"; then
    echo "FAIL: docs/getting-started.md missing AUTOCRANK_VERSION=v${ver}" >&2
    errs=1
  fi
  if grep -oE 'AUTOCRANK_VERSION=v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?' "$GETTING_STARTED" | grep -qv "^AUTOCRANK_VERSION=v${ver}$"; then
    echo "FAIL: docs/getting-started.md has mismatched AUTOCRANK_VERSION pin(s)" >&2
    errs=1
  fi

  if ! grep -q "AUTOCRANK_VERSION: v${ver}" "$HOSTING_DOC"; then
    echo "FAIL: docs/ref-hosting.md missing AUTOCRANK_VERSION: v${ver}" >&2
    errs=1
  fi
  if ! grep -q "/ptem/autocrank/v${ver}/install.sh" "$HOSTING_DOC"; then
    echo "FAIL: docs/ref-hosting.md missing /ptem/autocrank/v${ver}/install.sh" >&2
    errs=1
  fi
  if grep -oE 'AUTOCRANK_VERSION: v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?' "$HOSTING_DOC" | grep -qv "^AUTOCRANK_VERSION: v${ver}$"; then
    echo "FAIL: docs/ref-hosting.md has mismatched AUTOCRANK_VERSION pin(s)" >&2
    errs=1
  fi
  if grep -oE '/ptem/autocrank/v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?/install\.sh' "$HOSTING_DOC" | grep -qv "^/ptem/autocrank/v${ver}/install.sh$"; then
    echo "FAIL: docs/ref-hosting.md has mismatched install.sh version pin(s)" >&2
    errs=1
  fi

  if [[ "$errs" -ne 0 ]]; then
    return 1
  fi
  echo "OK: version parity verified ($ver across Cargo.toml, Cargo.lock, and docs)."
}

bump_to() {
  local next_ver="$1"
  if [[ ! "$next_ver" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]; then
    echo "FAIL: invalid semver '$next_ver' (expected X.Y.Z)" >&2
    exit 2
  fi

  local tmp
  tmp="$(mktemp)"
  awk -v v="$next_ver" '
    BEGIN { in_pkg=0; done=0 }
    /^\[package\]/ { in_pkg=1; print; next }
    /^\[/ { in_pkg=0; print; next }
    in_pkg && !done && /^version = "/ {
      print "version = \"" v "\""
      done=1
      next
    }
    { print }
  ' "$CARGO_TOML" > "$tmp"
  mv "$tmp" "$CARGO_TOML"

  tmp="$(mktemp)"
  sed -E "s/AUTOCRANK_VERSION=v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?/AUTOCRANK_VERSION=v${next_ver}/g" "$GETTING_STARTED" > "$tmp"
  mv "$tmp" "$GETTING_STARTED"
  tmp="$(mktemp)"
  sed -E \
    -e "s/AUTOCRANK_VERSION: v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?/AUTOCRANK_VERSION: v${next_ver}/g" \
    -e "s#/ptem/autocrank/v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?/install\.sh#/ptem/autocrank/v${next_ver}/install.sh#g" \
    "$HOSTING_DOC" > "$tmp"
  mv "$tmp" "$HOSTING_DOC"

  if command -v cargo >/dev/null 2>&1; then
    (cd "$ROOT" && cargo update --offline -p autocrank >/dev/null)
  else
    tmp="$(mktemp)"
    awk -v v="$next_ver" '
      BEGIN { in_ac=0; done=0 }
      /^\[\[package\]\]/ { in_ac=0; print; next }
      /^name = "autocrank"$/ { in_ac=1; print; next }
      in_ac && !done && /^version = "/ {
        print "version = \"" v "\""
        done=1
        next
      }
      { print }
    ' "$CARGO_LOCK" > "$tmp"
    mv "$tmp" "$CARGO_LOCK"
  fi

  check_parity
}

case "${1:-}" in
  -h|--help|"")
    usage
    if [[ -z "${1:-}" ]]; then
      exit 2
    else
      exit 0
    fi
    ;;
  --check)
    check_parity
    ;;
  *)
    if [[ $# -ne 1 ]]; then
      usage >&2
      exit 2
    fi
    bump_to "$1"
    ;;
esac
