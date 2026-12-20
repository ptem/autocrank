#!/bin/sh
# One-line installer for prebuilt autocrank binaries (macOS, Linux, WSL).
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
#   AUTOCRANK_VERSION=v0.1.0 sh install.sh
#   AUTOCRANK_INSTALL_DIR=/usr/local/bin sh install.sh

set -eu

REPO="${AUTOCRANK_REPO:-ptem/autocrank}"
INSTALL_DIR="${AUTOCRANK_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${AUTOCRANK_VERSION:-}"

die() {
  printf 'error: %s\n' "$1" >&2
  exit 1
}

need_cmd() {
  command -v "$1" >/dev/null 2>&1
}

detect_target() {
  os=$(uname -s 2>/dev/null || printf 'unknown')
  arch=$(uname -m 2>/dev/null || printf 'unknown')

  case "$os" in
    Darwin) os_part="apple-darwin" ;;
    Linux) os_part="unknown-linux-musl" ;;
    *)
      die "unsupported OS '${os}'. Install from source with: cargo install --git https://github.com/${REPO}"
      ;;
  esac

  case "$arch" in
    arm64|aarch64) arch_part="aarch64" ;;
    x86_64|amd64) arch_part="x86_64" ;;
    *)
      die "unsupported architecture '${arch}'. Install from source with: cargo install --git https://github.com/${REPO}"
      ;;
  esac

  printf '%s-%s' "$arch_part" "$os_part"
}

wget_supports_https_only() {
  wget --help 2>&1 | grep -q -- '--https-only'
}

download_file() {
  url="$1"
  dest="$2"
  if need_cmd curl; then
    case "$url" in
      https://*)
        curl -fsSL --proto '=https' --tlsv1.2 "$url" -o "$dest"
        ;;
      *)
        curl -fsSL "$url" -o "$dest"
        ;;
    esac
  elif need_cmd wget; then
    case "$url" in
      https://*)
        if wget_supports_https_only; then
          wget --https-only --secure-protocol=TLSv1_2 -qO "$dest" "$url"
        else
          wget -qO "$dest" "$url"
        fi
        ;;
      *)
        wget -qO "$dest" "$url"
        ;;
    esac
  else
    die "neither curl nor wget was found on PATH"
  fi
}

resolve_latest_tag() {
  latest_url="https://github.com/${REPO}/releases/latest"
  if need_cmd curl; then
    effective=$(curl -fsSL --proto '=https' --tlsv1.2 -o /dev/null -w '%{url_effective}' "$latest_url") \
      || die "failed to query latest release at ${latest_url}"
  elif need_cmd wget; then
    if wget_supports_https_only; then
      effective=$(wget --https-only --secure-protocol=TLSv1_2 -S -O /dev/null "$latest_url" 2>&1 \
        | awk 'tolower($1) == "location:" { loc = $2 } END { gsub(/\r/, "", loc); print loc }')
    else
      effective=$(wget -S -O /dev/null "$latest_url" 2>&1 \
        | awk 'tolower($1) == "location:" { loc = $2 } END { gsub(/\r/, "", loc); print loc }')
    fi
    [ -n "$effective" ] || die "failed to query latest release at ${latest_url}"
  else
    die "neither curl nor wget was found on PATH"
  fi

  case "$effective" in
    */releases/tag/v*)
      printf '%s' "${effective##*/tag/}"
      ;;
    *)
      die "no published release found at ${latest_url} (got '${effective}'). Set AUTOCRANK_VERSION or build with: cargo install --git https://github.com/${REPO}"
      ;;
  esac
}

sha256_file() {
  file="$1"
  if need_cmd sha256sum; then
    sha256sum "$file" | awk '{print $1}'
  elif need_cmd shasum; then
    shasum -a 256 "$file" | awk '{print $1}'
  else
    die "neither sha256sum nor shasum was found to verify download checksum"
  fi
}

tmpdir=""
tmpbin=""

cleanup() {
  if [ -n "${tmpdir:-}" ]; then
    rm -rf "$tmpdir"
  fi
  if [ -n "${tmpbin:-}" ]; then
    rm -f "$tmpbin"
  fi
}

main() {
  need_cmd tar || die "tar is required to unpack the release archive"

  target=$(detect_target)
  if [ -n "$VERSION" ]; then
    case "$VERSION" in
      v*) tag="$VERSION" ;;
      *) tag="v${VERSION}" ;;
    esac
  else
    tag=$(resolve_latest_tag)
  fi

  archive="autocrank-${tag}-${target}.tar.gz"
  base_url="${AUTOCRANK_DOWNLOAD_BASE_URL:-https://github.com/${REPO}/releases/download/${tag}}"

  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  tmpdir=$(mktemp -d 2>/dev/null || mktemp -d -t autocrank-install)

  printf 'Downloading %s (%s)...\n' "$archive" "$tag"
  download_file "${base_url}/${archive}" "${tmpdir}/${archive}" \
    || die "failed to download ${base_url}/${archive}"
  download_file "${base_url}/SHA256SUMS" "${tmpdir}/SHA256SUMS" \
    || die "failed to download ${base_url}/SHA256SUMS"

  expected=$(awk -v f="$archive" '$2 == f || $2 == ("*" f) { print $1; exit }' "${tmpdir}/SHA256SUMS")
  [ -n "$expected" ] || die "SHA256SUMS does not contain an entry for ${archive}"
  actual=$(sha256_file "${tmpdir}/${archive}")
  if [ "$actual" != "$expected" ]; then
    die "SHA-256 mismatch for ${archive}: expected ${expected}, got ${actual}"
  fi

  tar -xzf "${tmpdir}/${archive}" -C "$tmpdir"
  extracted="${tmpdir}/autocrank-${tag}-${target}/autocrank"
  [ -f "$extracted" ] || die "unexpected archive layout: missing autocrank binary"

  mkdir -p "$INSTALL_DIR"
  tmpbin=$(mktemp "${INSTALL_DIR}/.autocrank.XXXXXX" 2>/dev/null || printf '%s/.autocrank.tmp.%s' "$INSTALL_DIR" "$$")
  cp "$extracted" "$tmpbin"
  chmod 0755 "$tmpbin"
  mv -f "$tmpbin" "${INSTALL_DIR}/autocrank"
  tmpbin=""

  printf 'Installed %s\n' "$("${INSTALL_DIR}/autocrank" --version 2>/dev/null || printf '%s' "${INSTALL_DIR}/autocrank")"
  printf 'Location: %s/autocrank\n' "$INSTALL_DIR"

  case ":${PATH:-}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      printf '\nNote: %s is not on your PATH. Add it to your shell profile:\n' "$INSTALL_DIR"
      # shellcheck disable=SC2016
      printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
      ;;
  esac
}

main "$@"
