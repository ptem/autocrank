"""Primary `spectral-gap` thread card markdowns for the `spectral-expansion` showcase."""

from __future__ import annotations

import textwrap
from pathlib import Path


def seed_cards(target: Path) -> str:
    """Seed all active `spectral-gap` cards; returns initial `quasirandom-multiplicity` text."""
    sg_cards = target / "threads" / "spectral-gap" / "cards"

    (sg_cards / "cayley-laplacian-def.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Normalized Laplacian on Cay(SL_2(F_p), S)"
            kind = "definition"
            lifecycle = "active"
            deps = []
            conventions = ["cayley_graph", "laplacian", "spectral_gap"]
            sources = ["bourgain-gamburd-2008#sec-2-setup"]
            checks = []
            +++

            ## Definition

            For an odd prime $p$ and symmetric generating subset $S = S^{-1} \\subset \\mathrm{SL}_2(\\mathbb{F}_p)$ of size $d = |S|$, let $\\cG$ be the $d$-regular Cayley graph with adjacency operator $A_{\\cG} f(x) = \\sum_{s \\in S} f(sx)$.

            The **normalized Laplacian** on $L^2(\\cG)$ is
            $$\\cL_{\\cG} = I - \\frac{1}{d} A_{\\cG}, \\qquad \\langle \\cL_{\\cG} f, f \\rangle = \\frac{1}{2d} \\sum_{x \\in \\mathrm{SL}_2(\\mathbb{F}_p)} \\sum_{s \\in S} |f(sx) - f(x)|^2,$$
            with spectral gap $\\sgap{\\cG}$ satisfying $0 = \\lambda_0 < \\sgap{\\cG} \\le \\dots \\le \\lambda_{|\\cG|-1}(\\cL_{\\cG}) \\le 2$.

            ## Notes

            Shared anchor definition for all expansion and mixing cards in `spectral-gap`.
        """),
        encoding="utf-8",
    )

    (sg_cards / "cheeger-inequality.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Discrete Cheeger inequality for normalized Laplacian"
            kind = "claim"
            lifecycle = "active"
            deps = ["cayley-laplacian-def"]
            conventions = ["laplacian", "cheeger", "spectral_gap"]
            sources = ["bourgain-gamburd-2008#prop-2-cheeger"]

            [[checks]]
            id = "cheeger-lean"
            kind = "formal_proof"
            path = "checks/CheegerBound.lean"
            runner = "lean"
            target = "SpectralGap.cheeger_lower_bound"

            [[checks]]
            id = "cheeger-falsify"
            kind = "falsification"
            path = "checks/verify_cheeger.py"
            runner = "py"
            +++

            ## Statement

            For every finite connected $d$-regular graph $G = (V, E)$, the first nontrivial eigenvalue $\\sgap{G}$ of the normalized Laplacian $\\cL_G$ and the edge expansion $\\cheeg{G}$ satisfy
            $$\\frac{(\\cheeg{G})^2}{2} \\le \\sgap{G} \\le 2 \\,\\cheeg{G}.$$

            ## Proof

            1. **Upper bound.** Choose an optimal cut $U \\subset V$ with $0 < |U| \\le |V|/2$ attaining $h(G) = |\\partial U| / (d|U|)$, and set $f = |V \\setminus U|\\mathbf{1}_U - |U|\\mathbf{1}_{V \\setminus U}$. Then $f \\perp \\mathbf{1}$, and expanding the Rayleigh quotient yields
            $$\\lambda_1(\\cL_G) \\le \\frac{\\langle \\cL_G f, f \\rangle}{\\|f\\|_2^2} = \\frac{|\\partial U|}{d} \\left(\\frac{1}{|U|} + \\frac{1}{|V \\setminus U|}\\right) \\le 2 h(G).$$

            2. **Lower bound.** Let $f \\perp \\mathbf{1}$ be a Fiedler eigenvector with $\\cL_G f = \\lambda_1 f$, normalized so that $|\\{f > 0\\}| \\le |V|/2$, and put $g = \\max(f, 0)$. Vertexwise monotonicity gives $\\langle \\cL_G g, g \\rangle \\le \\lambda_1 \\|g\\|_2^2$. Applying the discrete coarea formula to the level sets $U_t = \\{g^2 > t\\}$ and Cauchy-Schwarz yields
            $$d h(G) \\sum_{x \\in V} g(x)^2 \\le \\sum_{u \\sim v} |g(u)^2 - g(v)^2| \\le \\sqrt{2 d \\langle \\cL_G g, g \\rangle} \\cdot \\sqrt{2 d \\|g\\|_2^2} \\le 2 d \\sqrt{\\lambda_1} \\|g\\|_2^2.$$
            Dividing by $d \\|g\\|_2^2$ and squaring gives $h(G)^2 / 2 \\le \\lambda_1(\\cL_G)$.

            ## Notes

            Clean verified and statement-locked anchor claim for the entire spectral-gap thread.
        """),
        encoding="utf-8",
    )

    (sg_cards / "small-prime-spectrum-example.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Exact Cayley eigenvalues for p = 3, 5, 7"
            kind = "example"
            lifecycle = "active"
            deps = ["cayley-laplacian-def"]
            conventions = ["cayley_graph", "laplacian"]
            sources = [
                "bourgain-gamburd-2008#sec-2-setup",
                "bourgain-gamburd-2008#prop-2-cheeger",
                "bourgain-gamburd-2008#lem-3-1-girth",
                "bourgain-gamburd-2008#prop-3-2-escape",
                "bourgain-gamburd-2008#thm-3-4-flattening",
            ]

            [[checks]]
            id = "small-prime-check"
            kind = "sanity"
            path = "checks/small_prime_spectrum.py"
            runner = "py"
            +++

            ## Example

            For the symmetric Lubotzky generating set $S = \\{A^{\\pm 1}, B^{\\pm 1}\\}$ modulo $p \\in \\{3, 5, 7\\}$:
            - $p = 3$: $|\\mathrm{SL}_2(\\mathbb{F}_3)| = 24$, minimal nontrivial representation dimension $D = 1$, exact spectral gap $\\lambda_1 = 0.2500$.
            - $p = 5$: $|\\mathrm{SL}_2(\\mathbb{F}_5)| = 120$, Frobenius lower bound $(p-1)/2 = 2$.
            - $p = 7$: $|\\mathrm{SL}_2(\\mathbb{F}_7)| = 336$, Frobenius lower bound $(p-1)/2 = 3$.

            ## Notes

            Worked sanity table linking the small-prime group orders to the `bourgain-gamburd-2008` asymptotic parameters.
        """),
        encoding="utf-8",
    )

    (sg_cards / "flattening-lemma.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Non-commutative l2 flattening for convolutions"
            kind = "claim"
            lifecycle = "active"
            audited_excerpt = "bourgain-gamburd-2008#thm-3-4-flattening"
            deps = ["cheeger-inequality"]
            conventions = ["cayley_graph", "spectral_gap", "flattening_exp"]
            sources = ["bourgain-gamburd-2008#thm-3-4-flattening", "bourgain-gamburd-2008#prop-4-1-trace"]

            [[checks]]
            id = "flattening-falsify"
            kind = "falsification"
            path = "checks/verify_flattening.py"
            runner = "py"
            +++

            ## Statement

            For every $\\delta > 0$, there exists $\\fexp{\\delta} > 0$ such that any symmetric probability measure $\\mu$ on $G = \\mathrm{SL}_2(\\mathbb{F}_p)$ satisfying $|G|^{-1/2 + \\delta} \\le \\|\\mu\\|_2 \\le |G|^{-\\delta}$ and $\\mu(H) \\le |G|^{-\\delta}$ for every proper subgroup $H < G$ obeys
            $$\\|\\mu * \\mu\\|_2 \\le |G|^{-\\fexp{\\delta}} \\|\\mu\\|_2.$$

            ## Proof

            Suppose toward a contradiction that $\\|\\mu * \\mu\\|_2 > |G|^{-\\varepsilon} \\|\\mu\\|_2$ for sufficiently small $\\varepsilon > 0$. By dyadic level-set decomposition and the non-commutative Balog-Szemeredi-Gowers theorem, there exists a symmetric $K$-approximate subgroup $A \\subset G$ with $K \\le |G|^{O(\\varepsilon)}$, $|A| \\asymp \\|\\mu\\|_2^{-2}$, and $\\mu(x A) \\ge |G|^{-O(\\varepsilon)}$ for some coset $x A$.

            By Helfgott's triple product theorem in $\\mathrm{SL}_2(\\mathbb{F}_p)$, any generating subset of size between $|G|^{\\delta}$ and $|G|^{1 - \\delta}$ grows by a polynomial power $|A^3| \\ge |A|^{1 + c(\\delta)}$, contradicting the $K$-approximate subgroup bound once $\\varepsilon \\ll c(\\delta)$. Hence $A$ must lie in a proper subgroup $H < G$, contradicting the non-concentration hypothesis $\\mu(H) \\le |G|^{-\\delta}$.

            ## Notes

            Created via the Ingest-to-Audit bridge (`audited_excerpt = "bourgain-gamburd-2008#thm-3-4-flattening"`). Passes cross-family blind audit; awaits human verification of `bourgain-gamburd-2008#prop-4-1-trace`.
        """),
        encoding="utf-8",
    )

    qm_initial = textwrap.dedent("""\
        +++
        title = "Frobenius multiplicity lower bound for quasirandom Cayley graphs"
        kind = "claim"
        lifecycle = "active"
        deps = ["cheeger-inequality", "flattening-lemma"]
        conventions = ["laplacian", "cayley_graph", "spectral_gap", "quasirandom_dim"]
        sources = ["bourgain-gamburd-2008#prop-3-2-escape", "bourgain-gamburd-2008#lem-3-1-girth"]

        [[checks]]
        id = "frobenius-lean"
        kind = "formal_proof"
        path = "checks/FrobeniusBound.lean"
        runner = "lean"
        target = "SpectralGap.frobenius_multiplicity_trace"

        [[checks]]
        id = "frobenius-falsify"
        kind = "falsification"
        path = "checks/verify_frobenius.py"
        runner = "py"
        +++

        ## Statement

        Let $p \\ge 5$ be prime and $\\cG$ be a connected symmetric Cayley graph. Every nontrivial eigenvalue $\\lambda \\ne 0$ of $\\cL_{\\cG}$ has multiplicity at least $\\qdim = (p - 1)/2$, and therefore
        $$\\qdim \\cdot (1 - \\sgap{\\cG})^{2\\ell} \\le |\\cG| \\|\\mu_S^{(\\ell)}\\|_2^2 - 1$$
        for every integer $\\ell \\ge 1$.

        ## Proof

        Because $\\cL_{G_p}$ commutes with the right-regular representation of $\\mathrm{SL}_2(\\mathbb{F}_p)$ on $L^2(\\mathrm{SL}_2(\\mathbb{F}_p))$, each eigenspace $E_\\lambda$ for $\\lambda \\ne 0$ is a nontrivial $\\mathrm{SL}_2(\\mathbb{F}_p)$-module orthogonal to the constant functions. By Frobenius's character degree classification (`bourgain-gamburd-2008#prop-3-2-escape`), every nontrivial irreducible representation has dimension at least $(p - 1)/2$, so $\\dim E_\\lambda \\ge (p - 1)/2$.

        Expanding $\\mathrm{Tr}(T_{G_p}^{2\\ell}) = \\sum_{j=0}^{|G_p|-1} (1 - \\lambda_j)^{2\\ell}$ and dropping all nonnegative terms except the trivial eigenvalue $1$ and the eigenspace of $\\lambda_1$ gives the stated trace inequality.

        ## Notes

        Locked statement; proof refined in commit 2 to make the trace positivity step explicit.
    """)
    (sg_cards / "quasirandom-multiplicity.md").write_text(qm_initial, encoding="utf-8")

    (sg_cards / "small-prime-constant.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Explicit small-prime spectral gap constant"
            kind = "claim"
            lifecycle = "active"
            deps = ["cheeger-inequality"]
            conventions = ["laplacian", "spectral_gap"]
            sources = ["draft-note-2025#prop-3"]

            [[checks]]
            id = "small-prime-falsify"
            kind = "falsification"
            path = "checks/verify_small_primes.py"
            runner = "py"
            +++

            ## Statement

            For every prime $p \\ge 5$ and the Lubotzky generators $S = \\{A^{\\pm 1}, B^{\\pm 1}\\}$, the Cayley graph $\\cG$ satisfies
            $$\\sgap{\\cG} \\ge \\frac{1}{12}.$$

            ## Proof

            For $p > 47$, combine the Bourgain-Gamburd trace bound with the explicit flattening constants. For $5 \\le p \\le 47$, invoke the tabulated Lanczos lower bounds from `draft-note-2025#prop-3`.

            ## Notes

            Intentionally demonstrates both an `ABSTAIN` blind-referee verdict and a red `suspect` source (`draft-note-2025#prop-3`).
        """),
        encoding="utf-8",
    )

    (sg_cards / "mixing-time-corollary.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Logarithmic mixing time for SL_2(F_p) Cayley walks"
            kind = "claim"
            lifecycle = "active"
            deps = [
                "quasirandom-multiplicity",
                "small-prime-constant",
                "character-sums/kloosterman-cancellation",
            ]
            conventions = ["laplacian", "spectral_gap", "mixing_time"]
            sources = ["bourgain-gamburd-2008#prop-4-1-trace"]

            [[checks]]
            id = "mixing-falsify"
            kind = "falsification"
            path = "checks/verify_mixing.py"
            runner = "py"
            +++

            ## Statement

            For every prime $p \\ge 5$, the lazy simple random walk $P = \\frac{1}{2}(I + T_{\\cG})$ on $\\cG$ mixes in logarithmic time:
            $$\\tmix{1/4} \\le C \\log p$$
            for an absolute constant $C$ independent of $p$.

            ## Proof

            By `quasirandom-multiplicity` and `small-prime-constant`, we have a uniform spectral gap $\\sgap{\\cG} \\ge c > 0$. Applying the $L^2$-to-$L^1$ reduction on $\\cG$, by Cauchy-Schwarz the $L^2$ decay transfers directly with constant $C = 2$ and
            $$\\|P^t(x, \\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\frac{1}{2} \\sqrt{|\\cG|} \\,(1 - c/2)^t.$$
            Combining with the parabolic cancellation estimate from `character-sums/kloosterman-cancellation` yields $\\tmix{1/4} \\le C \\log p$.

            ## Notes

            Carries an open referee `GAP` with a section-anchored quote on the explicit $\\sqrt{|G_p|}$ normalization constant.
        """),
        encoding="utf-8",
    )

    (sg_cards / "diameter-bound.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Logarithmic diameter bound from uniform spectral gap"
            kind = "claim"
            lifecycle = "active"
            deps = ["cheeger-inequality"]
            conventions = ["cayley_graph", "spectral_gap"]
            sources = ["bourgain-gamburd-2008#lem-3-1-girth"]
            checks = []
            +++

            ## Statement

            If $\\sgap{\\cG} \\ge c > 0$ uniformly in $p$, then the graph diameter satisfies $\\mathrm{diam}(\\cG) \\le C'(c) \\log p$, with the orthogonal projection $\\pi_0 : L^2(\\cG) \\to L^2_0(\\cG)$ intertwining $\\cL_{\\cG}$:

            ```tikzcd
            L^2(\\cG) \\arrow[r, "\\cL_{\\cG}"] \\arrow[d, "\\pi_0"'] & L^2(\\cG) \\arrow[d, "\\pi_0"] \\\\
            L^2_0(\\cG) \\arrow[r, "\\cL_{\\cG}|_{L^2_0}"'] & L^2_0(\\cG)
            ```

            ## Proof

            Draft outline: expand ball volumes $|B(x, r)|$ inductively using the Cheeger expansion constant $\\cheeg{\\cG} \\ge \\sgap{\\cG} / 2$ until $|B(x, r)| > |\\cG|/2$, so any two balls of radius $r$ intersect.

            ## Notes

            Clean unblocked Frontier target (`#1` in `spectral-gap`).
        """),
        encoding="utf-8",
    )

    (sg_cards / "cover-time-bound.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Logarithmic-factor cover time bound from Cayley diameter"
            kind = "claim"
            lifecycle = "active"
            deps = ["diameter-bound", "cheeger-inequality"]
            conventions = ["cayley_graph", "spectral_gap"]
            sources = []
            checks = []
            +++

            ## Statement

            For a connected $d$-regular Cayley graph $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ with uniform spectral gap $\\lambda_1(\\cL_{G_p}) \\ge c > 0$ and diameter $\\mathrm{diam}(G_p) \\le C'(c) \\log p$, the expected cover time of the lazy random walk satisfies
            $$t_{\\mathrm{cov}}(G_p) \\le C''(c) \\,|G_p| \\log |G_p|.$$

            ## Proof

            Draft outline: combine Matthews' upper bound $t_{\\mathrm{cov}}(G_p) \\le H_{|G_p|} \\max_{u,v} \\mathbb{E}_u[\\tau_v]$ with the commute-time effective-resistance estimate from `cheeger-inequality` and `diameter-bound`.

            ## Notes

            Non-frontier cookable target in `spectral-gap` (waiting on `diameter-bound`), demonstrating a thread with both frontier and non-frontier cookable claims.
        """),
        encoding="utf-8",
    )
    return qm_initial
