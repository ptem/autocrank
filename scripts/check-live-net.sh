#!/usr/bin/env bash
set -euo pipefail

# Opt-in live network canary (NOT part of offline CI).
# Verifies external free endpoints (leansearch.net/thm/search and export.arxiv.org) still respond cleanly.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${AUTOCRANK_BIN:-$ROOT/target/debug/autocrank}"

if [[ ! -x "$BIN" ]]; then
  cargo build --offline --manifest-path "$ROOT/Cargo.toml"
fi

echo "==> [1/2] Live LeanSearch theorem search (leansearch.net/thm/search)"
OUT="$("$BIN" source find-theorem "Cheeger inequality graph Laplacian" --limit 2 --json)"
echo "$OUT" | grep -q '"arxiv_id"'
echo "OK: leansearch.net returned valid JSON theorem hits."

echo "==> [2/2] Live arXiv Atom API metadata reachability"
curl -fsS -m 15 "https://export.arxiv.org/api/query?id_list=1406.2030" | grep -q "<entry>"
echo "OK: export.arxiv.org returned valid Atom XML."
