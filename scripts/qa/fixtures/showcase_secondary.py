"""Secondary threads (`character-sums`, `random-walks`) and LaTeX/Typst notes for `spectral-expansion`."""

from __future__ import annotations

import textwrap
from pathlib import Path


def seed_secondary_cards(target: Path) -> None:
    cs_cards = target / "threads" / "character-sums" / "cards"
    rw_cards = target / "threads" / "random-walks" / "cards"

    (cs_cards / "gauss-sum-def.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Additive characters and quadratic Gauss sums over F_p"
            kind = "definition"
            lifecycle = "active"
            deps = []
            conventions = ["additive_char", "gauss_sum"]
            sources = []
            checks = []
            +++

            ## Definition

            For an odd prime $p$, let $e_p(x) = \\exp(2\\pi i x / p)$ be the canonical additive character on $\\mathbb{F}_p$. For $a, b \\in \\mathbb{F}_p^\\times$, the **Kloosterman sum** is
            $$K(a, b; p) = \\sum_{x \\in \\mathbb{F}_p^\\times} e_p(ax + b x^{-1}),$$
            and for the Legendre character $\\chi(\\cdot) = (\\frac{\\cdot}{p})$, the **quadratic Gauss sum** is $\\tau(\\chi) = \\sum_{x \\in \\mathbb{F}_p^\\times} \\chi(x) e_p(x)$.

            ## Notes

            Foundational notation card for `character-sums`.
        """),
        encoding="utf-8",
    )

    (cs_cards / "weil-kloosterman-bound.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Weil square-root bound for Kloosterman sums"
            kind = "claim"
            lifecycle = "active"
            deps = ["gauss-sum-def"]
            conventions = ["additive_char"]
            sources = []

            [[checks]]
            id = "kloosterman-falsify"
            kind = "falsification"
            path = "checks/verify_kloosterman.py"
            runner = "py"
            +++

            ## Statement

            For every prime $p$ and all $a, b \\in \\mathbb{F}_p^\\times$,
            $$|K(a, b; p)| \\le 2 \\sqrt{p}.$$

            ## Proof

            By Deligne's cohomological interpretation (or Stepanov-Bombieri's elementary method via the Artin-Schreier curve $y^p - y = ax + bx^{-1}$ of genus $g = p - 1$), the Frobenius eigenvalues on the associated rank-$2$ Kloosterman sheaf have absolute value $\\sqrt{p}$, giving $|K(a, b; p)| = |\\alpha_1 + \\alpha_2| \\le 2\\sqrt{p}$.

            ## Notes

            Verified and locked baseline for `character-sums`.
        """),
        encoding="utf-8",
    )

    (cs_cards / "kloosterman-cancellation.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Uniform character cancellation along parabolic cosets"
            kind = "claim"
            lifecycle = "active"
            deps = ["weil-kloosterman-bound"]
            conventions = ["additive_char", "spectral_gap"]
            sources = []

            [[checks]]
            id = "parabolic-falsify"
            kind = "falsification"
            path = "checks/verify_parabolic.py"
            runner = "py"
            +++

            ## Statement

            Let $U(\\mathbb{F}_p) = \\{\\left(\\begin{smallmatrix}1 & u \\\\ 0 & 1\\end{smallmatrix}\\right) : u \\in \\mathbb{F}_p\\}$ be the upper unipotent subgroup of $\\mathrm{SL}_2(\\mathbb{F}_p)$. For any nontrivial irreducible representation $\\rho$ and matrix coefficients supported on double cosets $U w U$, the averaged parabolic sum satisfies $|\\frac{1}{p} \\sum_{u \\in U} \\langle \\rho(u w u') v, v \\rangle| \\le 2 p^{-1/2} \\|v\\|^2$.

            ## Proof

            Decomposing $L^2(U(\\mathbb{F}_p))$ into additive characters $e_p(au)$ isolates the $a = 0$ invariant vector (which vanishes on nontrivial irreducibles by Bruhat decomposition) and reduces each $a \\ne 0$ Bessel kernel on the big Bruhat cell $U w U$ to a normalized Kloosterman sum $p^{-1} K(a, b; p)$. Applying `weil-kloosterman-bound` gives the $2 p^{-1/2}$ decay uniformly in $p$.

            ## Notes

            Clean cross-family refereed claim referenced cross-thread by `spectral-gap/mixing-time-corollary`.
        """),
        encoding="utf-8",
    )

    (cs_cards / "stationary-phase-example.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Explicit Kloosterman cancellation ratios for p <= 31"
            kind = "example"
            lifecycle = "active"
            deps = ["gauss-sum-def", "weil-kloosterman-bound"]
            conventions = ["additive_char"]
            sources = []

            [[checks]]
            id = "stationary-phase-sanity"
            kind = "sanity"
            path = "checks/stationary_phase_table.py"
            runner = "py"
            +++

            ## Example

            Direct evaluation of $|K(1, 1; p)| / (2\\sqrt{p})$ confirms strict adherence to the Weil bound across small primes ($p = 5, 11, 17, 23, 31$), remaining well below $1.0$ with oscillations consistent with the Sato-Tate distribution on $[-2, 2]$.

            ## Notes

            Numerical sanity example for `character-sums`.
        """),
        encoding="utf-8",
    )

    (rw_cards / "l2-to-l1-reduction.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Cauchy-Schwarz L2-to-L1 total variation bound"
            kind = "claim"
            lifecycle = "active"
            deps = []
            conventions = ["laplacian", "mixing_time"]
            sources = []
            checks = []
            +++

            ## Statement

            For any reversible Markov chain $P$ on a finite state space $V$ with uniform stationary distribution $\\pi(x) = 1/|V|$, every starting point $x \\in V$ and step $t \\ge 1$ satisfy
            $$\\|P^t(x, \\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\frac{1}{2} \\sqrt{|V|} \\,\\|P^t(x, \\cdot) - \\pi\\|_2.$$

            ## Proof

            By definition of total variation distance and the Cauchy-Schwarz inequality on $V$,
            $$2 \\|P^t(x, \\cdot) - \\pi\\|_{\\mathrm{TV}} = \\sum_{y \\in V} |P^t(x, y) - \\pi(y)| \\le \\sqrt{|V|} \\left(\\sum_{y \\in V} |P^t(x, y) - \\pi(y)|^2\\right)^{1/2} = \\sqrt{|V|} \\,\\|P^t(x, \\cdot) - \\pi\\|_2.$$
            Dividing both sides by $2$ yields the claim.

            ## Notes

            Clean green baseline lemma for `random-walks`.
        """),
        encoding="utf-8",
    )

    (rw_cards / "cutoff-window-conjecture.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Cutoff window for lazy Cayley random walks on SL_2(F_p)"
            kind = "claim"
            lifecycle = "active"
            deps = ["l2-to-l1-reduction", "spectral-gap/mixing-time-corollary"]
            conventions = ["laplacian", "mixing_time"]
            sources = ["cutoff-preprint-2026"]
            checks = []
            +++

            ## Statement

            The lazy random walk $P$ on $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ exhibits total-variation cutoff at time $t_p = \\frac{\\log |G_p|}{h_{\\mathrm{RW}}}$ with window width $O(\\sqrt{\\log p})$.

            ## Proof

            Draft strategy: combine the uniform spectral gap from `spectral-gap/mixing-time-corollary` with the entropic concentration method (Bordenave-Lacoin) once the explicit $L^2$-to-TV gap is resolved.

            ## Notes

            Cross-thread dependent target showing multi-thread dependency chains on the Board and an imported paper soft-flagged on ingestion (`cutoff-preprint-2026`).
        """),
        encoding="utf-8",
    )

    (rw_cards / "return-probability-decay.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Upper bound on lazy walk return probability on SL_2(F_p)"
            kind = "claim"
            lifecycle = "active"
            deps = ["l2-to-l1-reduction", "spectral-gap/quasirandom-multiplicity"]
            conventions = ["cayley_graph", "laplacian", "mixing_time"]
            sources = []
            checks = []
            +++

            ## Statement

            For the lazy simple random walk $P = \\frac{1}{2}(I + T_{G_p})$ on $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$, every even step $2t \\ge 2$ satisfies
            $$P^{2t}(e, e) - \\frac{1}{|G_p|} \\le (1 - \\lambda_1(\\cL_{G_p})/2)^{2t}$$
            with every nontrivial eigenspace contributing multiplicity at least $(p - 1)/2$.

            ## Proof

            Draft outline: expand $P^{2t}(e, e) = \\frac{1}{|G_p|} \\mathrm{Tr}(P^{2t})$ in an eigenbasis of $\\cL_{G_p}$ and combine `l2-to-l1-reduction` with the Frobenius multiplicity lower bound from `spectral-gap/quasirandom-multiplicity`.

            ## Notes

            Non-frontier cookable claim in `random-walks` (upstream `spectral-gap/quasirandom-multiplicity` is open), demonstrating cooking in an empty-frontier thread.
        """),
        encoding="utf-8",
    )

    (rw_cards / "hitting-time-diameter-bound.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Expected hitting time bound from Cayley diameter"
            kind = "claim"
            lifecycle = "active"
            deps = ["l2-to-l1-reduction", "spectral-gap/diameter-bound"]
            conventions = ["cayley_graph", "laplacian", "mixing_time"]
            sources = []
            checks = []
            +++

            ## Statement

            Under the logarithmic diameter bound $\\mathrm{diam}(G_p) \\le C' \\log p$, the maximal expected hitting time $H_{\\max}(G_p) = \\max_{u,v \\in G_p} \\mathbb{E}_u[\\tau_v]$ of the lazy walk satisfies
            $$H_{\\max}(G_p) \\le C_1 \\,|G_p| \\log p.$$

            ## Proof

            Draft outline: combine the effective-resistance commute-time identity on $d$-regular vertex-transitive graphs with `spectral-gap/diameter-bound` and `l2-to-l1-reduction`.

            ## Notes

            Second non-frontier cookable claim in `random-walks` (upstream `spectral-gap/diameter-bound` is open), allowing parallel non-frontier cooking when the thread frontier is empty.
        """),
        encoding="utf-8",
    )


def seed_notes(target: Path) -> None:
    notes_dir = target / "threads" / "spectral-gap" / "notes"
    notes_dir.mkdir(parents=True, exist_ok=True)
    (notes_dir / "scratch.md").write_text(
        textwrap.dedent("""\
            # Working scratch: spectral-gap

            - `?` Recompute exact Lanczos eigenvalues for `p = 5, 7, 11` with Lubotzky generators to replace suspect `draft-note-2025#prop-3`.
            - `?` Verify whether `mixing-time-corollary` needs `character-sums/kloosterman-cancellation` or only the `L^2`-to-TV reduction.
            - `diameter-bound` is clean on Frontier (`#1`) once we decide the explicit constant in `cheeger-inequality`.
        """),
        encoding="utf-8",
    )
    (notes_dir / "spectral-gap-draft.tex").write_text(
        textwrap.dedent("""\
            \\documentclass{article}
            \\usepackage{amsmath,amssymb,amsthm}
            \\newtheorem{lemma}{Lemma}
            \\newtheorem{theorem}{Theorem}
            \\begin{document}
            \\section{Uniform Spectral Gap and Mixing Time on $\\mathrm{SL}_2(\\mathbb{F}_p)$}
            \\label{sec:intro}

            Let $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ be a $d$-regular symmetric Cayley graph with normalized Laplacian $\\mathcal{L}_{G_p} = I - \\frac{1}{d} A_{G_p}$.

            \\begin{lemma}[Discrete Cheeger inequality]
            \\label{lem:cheeger}
            For any finite connected $d$-regular graph $G$, $\\frac{h(G)^2}{2} \\le \\lambda_1(\\mathcal{L}_G) \\le 2 h(G)$.
            \\end{lemma}

            \\begin{theorem}[Logarithmic mixing time]
            \\label{thm:mixing}
            Combining Lemma~\\ref{lem:cheeger}, the $\\ell^2$ flattening lemma, and the Frobenius multiplicity lower bound $(p-1)/2$, the lazy random walk on $G_p$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.
            \\end{theorem}
            \\end{document}
        """),
        encoding="utf-8",
    )
    (notes_dir / "macros.typ").write_text(
        textwrap.dedent("""\
            #let lap = $cal(L)_G$
            #let sl2p = $"SL"_2(bb(F)_p)$
        """),
        encoding="utf-8",
    )
    (notes_dir / "spectral-gap-summary.typ").write_text(
        textwrap.dedent("""\
            #import "macros.typ": lap, sl2p

            = Uniform Spectral Gap Summary

            Let $G_p = "Cay"(sl2p, S)$ be a symmetric $d$-regular Cayley graph with normalized Laplacian #lap.

            - Anchor claim: `cheeger-inequality` ($h(G)^2 / 2 <= lambda_1(lap) <= 2 h(G)$).
            - Flattening bridge: `flattening-lemma` reduces high-power convolution norms on #sl2p.
            - Target corollary: `mixing-time-corollary` bounds $t_"mix"(1/4) <= C log p$.
        """),
        encoding="utf-8",
    )
