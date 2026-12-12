#!/usr/bin/env bash
set -euo pipefail

# Opt-in live network canary (NOT part of offline CI).
# Verifies external free arXiv Atom API endpoint (export.arxiv.org) still responds cleanly.

echo "==> [1/1] Live arXiv Atom API metadata reachability"
xml="$(curl -fsS -m 15 "https://export.arxiv.org/api/query?id_list=1406.2030")"
grep -q "<entry>" <<< "$xml"
echo "OK: export.arxiv.org returned valid Atom XML."
