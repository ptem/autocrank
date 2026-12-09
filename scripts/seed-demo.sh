#!/usr/bin/env bash
set -euo pipefail

# Reproducibly seeds a rich demo/QA workspace in the target directory (default: /tmp/autocrank-demo)
# covering clean verified claims, tainted chains, scanned PDF + unverified excerpt, routes/dead ends,
# and an uncompiled .tex manuscript draft.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-/tmp/autocrank-demo}"
BIN="${AUTOCRANK_BIN:-$ROOT/target/debug/autocrank}"

if [[ ! -x "$BIN" ]]; then
  echo "Building autocrank binary..."
  cargo build --offline --manifest-path "$ROOT/Cargo.toml"
fi

rm -rf "$TARGET"
"$BIN" init --name demo-research --thread spectral-gap --mode hybrid "$TARGET" >/dev/null
"$BIN" --root "$TARGET" new-thread "Gauss sums & stationary phase" --slug gauss-sums --mode informal --question "Check explicit stationary phase constants mod p." >/dev/null

cat > "$TARGET/threads/spectral-gap/conventions.toml" <<'EOF'
[symbols.laplacian]
symbol = '$\mathcal{L}_G$'
definition = 'Normalized graph Laplacian $\mathcal{L}_G = I - D^{-1/2} A D^{-1/2}$ with eigenvalues $0 = \lambda_0 \le \lambda_1 \le \dots \le \lambda_{n-1} \le 2$.'
katex_macro = ['\cL', '\mathcal{L}']

[symbols.cheeger]
symbol = '$h(G)$'
definition = 'Edge expansion (Cheeger constant) $h(G) = \min_{0 < |S| \le |V|/2} \frac{|\partial S|}{|S|}$.'
EOF

cat > "$TARGET/threads/spectral-gap/sources.toml" <<'EOF'
[sources.bourgain-gamburd]
citation = "Bourgain & Gamburd, Uniform expansion bounds for Cayley graphs of SL_2(F_p) (Ann. Math., 2008)"
provenance = "local_pdf"
ref_note = "Main theorem and Proposition 2."

[sources.draft-preprint]
citation = "Unrefereed small-prime note (2025)"
provenance = "unrefereed_preprint"
ref_note = "Needs independent check for p = 5, 7."
EOF

cat > "$TARGET/threads/spectral-gap/checks/cheeger_small.sh" <<'EOF'
#!/bin/sh
echo "Verified Cheeger inequality on C_4, C_6, K_5, Petersen graph."
exit 0
EOF
chmod +x "$TARGET/threads/spectral-gap/checks/cheeger_small.sh"

# Sample scanned PDF + unverified excerpt in repo-wide library/
TMP_PDF="$TARGET/.tmp-ausoni.pdf"
printf '%%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%%%EOF\n' > "$TMP_PDF"
"$BIN" --root "$TARGET" source add "$TMP_PDF" \
  --id ausoni-2009 \
  --citation "Ausoni, On the algebraic K-theory of the complex K-theory spectrum (2009)" >/dev/null
rm -f "$TMP_PDF"

"$BIN" --root "$TARGET" source add-excerpt ausoni-2009 "Theorem 1.1" --pages "4-5" --page 4 --ocr >/dev/null
cat > "$TARGET/library/excerpts/ausoni-2009/theorem-1-1.md" <<'EOF'
+++
title = "Theorem 1.1"
pages = "4-5"
page_start = 4
status = "ocr_unverified"
+++

Let $p \ge 5$ be prime and $V(1)$ the Smith-Toda complex. Then $V(1)_* K(ku)$ is a free $P(v_2)$-module on explicitly listed generators.
EOF

cat > "$TARGET/threads/spectral-gap/cards/cheeger-inequality.md" <<'EOF'
+++
title = "Discrete Cheeger inequality for normalized Laplacian"
lifecycle = "active"
deps = []
conventions = ["laplacian", "cheeger"]
sources = ["bourgain-gamburd"]

[[checks]]
id = "cheeger-small"
kind = "falsification"
path = "checks/cheeger_small.sh"
runner = "sh"
+++

## Statement

For every finite connected $d$-regular graph $G$, the first nontrivial eigenvalue of $\cL_G$ satisfies
$$\frac{h(G)^2}{2} \le \lambda_1(\cL_G) \le 2 h(G).$$

## Proof

Standard Rayleigh quotient minimization on the Fiedler vector $f \perp \mathbf{1}$ combined with the discrete coarea formula over threshold cuts $S_t = \{v : f(v) > t\}$ and Cauchy-Schwarz.

## Notes

Clean green anchor claim for QA.
EOF

cat > "$TARGET/threads/spectral-gap/cards/explicit-small-prime-constant.md" <<'EOF'
+++
title = "Explicit small-prime expansion constant"
lifecycle = "active"
deps = ["cheeger-inequality"]
conventions = ["laplacian"]
sources = ["draft-preprint"]
checks = []
+++

## Statement

For every prime $p \ge 5$, $\lambda_1(\mathrm{Cay}(\mathrm{SL}_2(\mathbb{F}_p), S)) \ge 1/12$.

## Proof

Combines the Bourgain-Gamburd flattening lemma with explicit matrix computations for $p \le 47$.

## Notes

Intentionally carries an `unrefereed_preprint` source taint and a referee gap.
EOF

cat > "$TARGET/threads/spectral-gap/cards/mixing-time-corollary.md" <<'EOF'
+++
title = "Logarithmic mixing time corollary"
lifecycle = "active"
deps = ["explicit-small-prime-constant"]
conventions = ["laplacian"]
sources = ["bourgain-gamburd", "ausoni-2009#theorem-1-1"]
checks = []
+++

## Statement

The lazy simple random walk on $\mathrm{Cay}(\mathrm{SL}_2(\mathbb{F}_p), S)$ mixes in $t_{\mathrm{mix}} \le C \log p$ steps.

## Proof

Follows from the spectral gap $\lambda_1 \ge 1/12$ via the $L^2$-to-$L^1$ bound $\|P^t(x,\cdot) - \pi\|_{\mathrm{TV}} \le \frac{1}{2}\sqrt{|G|}(1 - \lambda_1/2)^t$.

## Notes

Inherits transitive upstream taint plus `ausoni-2009#theorem-1-1` unverified excerpt taint.
EOF

"$BIN" --root "$TARGET" run-check spectral-gap cheeger-inequality >/dev/null
"$BIN" --root "$TARGET" referee record spectral-gap cheeger-inequality --verdict PASS --reviewer qa-seed --notes "Checked Rayleigh quotient and coarea bound." >/dev/null
# `autocrank verify` is strictly human-TTY-gated; stamp a synthetic human_signoff fixture for QA.
python3 - "$TARGET/.evidence/spectral-gap/cheeger-inequality.json" <<'PY'
import json, sys
p = sys.argv[1]
ev = json.load(open(p, encoding="utf-8"))
ev["human_signoff"] = {
    "claim_hash": ev["referee"]["claim_hash"],
    "note": "Verified clean baseline.",
    "signed_at": ev["referee"]["recorded_at"],
    "had_override_warnings": [],
}
json.dump(ev, open(p, "w", encoding="utf-8"), indent=2)
PY
"$BIN" --root "$TARGET" referee record spectral-gap explicit-small-prime-constant --verdict GAP --reviewer qa-seed --notes "Missing explicit verification for p = 5, 7." >/dev/null

"$BIN" --root "$TARGET" route add spectral-gap "Direct Cheeger-to-mixing bound" \
  --status active \
  --summary "Use Bourgain-Gamburd expansion plus explicit small-prime constant" \
  --claim mixing-time-corollary >/dev/null
"$BIN" --root "$TARGET" route add spectral-gap "Naive trace-method moment bound" \
  --status dead_end \
  --obstacle 'Gives only $\lambda_1 \gg (\log p)^{-2}$, too weak for uniform spectral gap' \
  --revisit-when "Only if high-girth lemma improves trace cancellation" \
  --claim explicit-small-prime-constant >/dev/null

cat > "$TARGET/threads/spectral-gap/notes/spectral-gap-draft.tex" <<'EOF'
\documentclass{article}
\usepackage{amsmath,amssymb}
\begin{document}
\section{Spectral Gap and Mixing Time}
\label{sec:intro}

Let $G = (V, E)$ be a finite $d$-regular connected graph with normalized Laplacian $\mathcal{L}_G = I - D^{-1/2} A D^{-1/2}$.

\begin{lemma}[Cheeger inequality]
\label{lem:cheeger}
For any finite connected $d$-regular graph $G$, $\frac{h(G)^2}{2} \le \lambda_1(\mathcal{L}_G) \le 2 h(G)$.
\end{lemma}

\begin{theorem}[Logarithmic mixing]
\label{thm:mixing}
Combining Lemma~\ref{lem:cheeger} with Proposition~\ref{prop:small-primes}, the lazy simple random walk mixes in $t_{\mathrm{mix}} \le C \log |V|$ steps.
\end{theorem}
\end{document}
EOF

"$BIN" --root "$TARGET" check >/dev/null
if command -v git >/dev/null 2>&1; then
  if [[ ! -d "$TARGET/.git" ]]; then
    git -C "$TARGET" init -b main >/dev/null 2>&1
  fi
  git -C "$TARGET" config user.name "autocrank-demo"
  git -C "$TARGET" config user.email "demo@autocrank.local"
  git -C "$TARGET" add -A
  git -C "$TARGET" commit -q -m "init: seed demo workspace"
fi
echo "Seeded QA workspace at $TARGET"
