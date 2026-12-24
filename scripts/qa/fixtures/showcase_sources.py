"""Showcase conventions, PDF/BibTeX sources, tracked transcript, and verified/suspect excerpts."""

from __future__ import annotations

import json
import os
import re
import shutil
import textwrap
from pathlib import Path

from qa.fixtures.common import run_cmd, write_excerpt_verified
from qa.fixtures.pdfs import (
    build_bourgain_gamburd_pdf,
    build_cutoff_preprint_pdf,
    build_draft_note_pdf,
)


def seed_conventions(target: Path) -> None:
    (target / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.cayley_graph]
            symbol = '$G_p$'
            definition = 'Symmetric $d$-regular Cayley graph of $\\mathrm{SL}_2(\\mathbb{F}_p)$ with generating set $S = S^{-1}$ ($|G_p| = p(p^2 - 1)$).'
            katex_macro = ['\\cG', 'G_p']
            expanded_tex = '\\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)'
            source_notation = '$\\mathcal{G}(G, S)$ in Bourgain-Gamburd 2008 §2'

            [symbols.laplacian]
            symbol = '$\\mathcal{L}_G$'
            definition = 'Normalized graph Laplacian $\\mathcal{L}_G = I - \\frac{1}{d} A_G$ with eigenvalues $0 = \\lambda_0 < \\lambda_1(\\mathcal{L}_G) \\le \\dots \\le \\lambda_{n-1} \\le 2$.'
            katex_macro = ['\\cL', '\\mathcal{L}']
            expanded_tex = '\\mathrm{Lap}^{\\mathrm{norm}}'
            source_notation = '$I - T_G$ in Bourgain-Gamburd 2008 §2'

            [symbols.spectral_gap]
            symbol = '$\\lambda_1(\\mathcal{L}_G)$'
            definition = 'First nontrivial eigenvalue of the normalized Laplacian $\\mathcal{L}_G$ on $L^2_0(V) = \\{f : \\sum f = 0\\}$.'
            katex_macro = ['\\sgap', '\\lambda_1(#1)']
            expanded_tex = '\\inf_{f \\perp \\mathbf{1}} \\frac{\\langle \\cL_{#1} f, f \\rangle}{\\|f\\|_2^2}'
            source_notation = '$1 - \\lambda_1(T_G)$ in Bourgain-Gamburd 2008 §1'

            [symbols.cheeger]
            symbol = '$h(G)$'
            definition = 'Edge expansion (Cheeger constant) $h(G) = \\min_{0 < |U| \\le |V|/2} \\frac{|\\partial U|}{d |U|}$.'
            katex_macro = ['\\cheeg', 'h(#1)']
            expanded_tex = '\\min_{0 < |U| \\le |V(#1)|/2} \\frac{|\\partial U|}{d |U|}'
            source_notation = '$\\phi(G)$ in standard conductance literature'

            [symbols.additive_char]
            symbol = '$e_p(x)$'
            definition = 'Canonical additive character $e_p(x) = \\exp(2\\pi i x / p)$ on $\\mathbb{F}_p$, with Kloosterman sum $K(a, b; p) = \\sum_{x \\in \\mathbb{F}_p^\\times} e_p(ax + b x^{-1})$.'
            source_notation = '$\\psi(x)$ in Iwaniec-Kowalski §11'

            [symbols.mixing_time]
            symbol = '$t_{\\mathrm{mix}}(\\varepsilon)$'
            definition = 'Total-variation mixing time $t_{\\mathrm{mix}}(\\varepsilon) = \\min\\{t : \\max_x \\|P^t(x,\\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\varepsilon\\}$ for the lazy walk $P = \\frac{1}{2}(I + T_G)$.'
            katex_macro = ['\\tmix', 't_{\\mathrm{mix}}(#1)']
            expanded_tex = '\\min\\{t \\ge 0 : \\max_{x \\in \\cG} \\|P^t(x, \\cdot) - \\pi\\|_{\\mathrm{TV}} \\le #1\\}'
        """),
        encoding="utf-8",
    )

    (target / "threads" / "spectral-gap" / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.flattening_exp]
            symbol = '$\\varepsilon(\\delta)$'
            definition = 'Positive $\\ell^2$-flattening exponent in $\\|\\mu * \\mu\\|_2 \\le |G|^{-\\varepsilon(\\delta)} \\|\\mu\\|_2$ for non-concentrated symmetric measures $\\mu$.'
            katex_macro = ['\\fexp', '\\varepsilon(#1)']
            expanded_tex = '\\varepsilon_{\\mathrm{flat}}(\\cG; #1)'
            source_notation = '$\\varepsilon_1(\\delta)$ in Bourgain-Gamburd 2008 Thm 3.4'

            [symbols.quasirandom_dim]
            symbol = '$D_p$'
            definition = 'Minimal dimension of a nontrivial complex irreducible representation of $\\mathrm{SL}_2(\\mathbb{F}_p)$; for $p \\ge 3$, $D_p = (p - 1)/2$.'
            katex_macro = ['\\qdim', 'D_p']
            expanded_tex = '\\min\\{\\dim \\rho : 1 \\ne \\rho \\in \\mathrm{Irr}(\\mathrm{SL}_2(\\mathbb{F}_p))\\}'
            source_notation = '$D_{\\min}$ in Gowers (2008) quasirandom groups'
        """),
        encoding="utf-8",
    )

    (target / "threads" / "character-sums" / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.gauss_sum]
            symbol = '$\\tau(\\chi)$'
            definition = 'Quadratic Gauss sum $\\tau(\\chi) = \\sum_{x \\in \\mathbb{F}_p^\\times} \\chi(x) e_p(x)$ satisfying $|\\tau(\\chi)| = \\sqrt{p}$.'
        """),
        encoding="utf-8",
    )


def seed_sources_and_excerpts(target: Path, ac_bin: Path) -> None:
    tmp_src = target / ".tmp-src"
    tmp_src.mkdir(parents=True, exist_ok=True)
    bg_pdf = tmp_src / "bourgain-gamburd-2008.pdf"
    dn_pdf = tmp_src / "draft-note-2025.pdf"
    cp_pdf = tmp_src / "cutoff-preprint-2026.pdf"
    build_bourgain_gamburd_pdf(bg_pdf)
    build_draft_note_pdf(dn_pdf)
    build_cutoff_preprint_pdf(cp_pdf)

    run_cmd([
        str(ac_bin), "--root", str(target), "source", "add", str(bg_pdf),
        "--id", "bourgain-gamburd-2008",
        "--citation", "Bourgain & Gamburd (2008), Uniform expansion bounds for Cayley graphs of SL_2(F_p) (Ann. Math. 167)",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "source", "add", str(dn_pdf),
        "--id", "draft-note-2025",
        "--citation", "Small-prime spectral gap note (Unrefereed draft, 2025)",
    ])
    run_cmd([
        str(ac_bin), "--root", str(target), "source", "add", str(cp_pdf),
        "--id", "cutoff-preprint-2026",
        "--citation", "Mercer (2026), Cutoff profiles for lazy Cayley walks on SL_2(F_p) (Preprint)",
    ])

    # Offline BibTeX/DOI book source + tracked Markdown transcript with [?] doubts
    # (No local PDF blob so Library renders the tracked transcript pane directly.)
    ik_bib = tmp_src / "iwaniec-kowalski-2004.bib"
    ik_bib.write_text(
        textwrap.dedent("""\
            @book{iwaniec2004analytic,
              author    = {Henryk Iwaniec and Emmanuel Kowalski},
              title     = {Analytic Number Theory},
              series    = {AMS Colloquium Publications},
              volume    = {53},
              publisher = {American Mathematical Society},
              year      = {2004},
              isbn      = {978-0-8218-3633-0},
              doi       = {10.1090/coll/053}
            }
        """),
        encoding="utf-8",
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "source", "add", str(ik_bib),
        "--id", "iwaniec-kowalski-2004",
    ])
    ik_tr = tmp_src / "iwaniec-kowalski-2004.md"
    ik_tr.write_text(
        textwrap.dedent("""\
            # Transcript notes: Iwaniec & Kowalski, Chapter 11 (Kloosterman Sums)

            ## Page 277 (Section 11.1, Kloosterman sums over finite fields)

            For any prime $p$ and $a, b \\in \\mathbb{F}_p^\\times$, the normalized Kloosterman sum satisfies Weil's bound
            $$|K(a, b; p)| \\le 2 \\sqrt{p}.$$

            ## Page 281 (Section 11.3, Stationary phase and Bruhat cells)

            - [?] Confirm whether Corollary 11.12 assumes $p > 2$ explicitly in the ramified $a = 0$ boundary case.
            - Unipotent averaging on the big Bruhat cell reduces directly to $p^{-1} K(a, b; p)$.
        """),
        encoding="utf-8",
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "source", "attach-transcript",
        "iwaniec-kowalski-2004", str(ik_tr),
    ])
    shutil.rmtree(tmp_src)

    bg_excerpts = [
        (
            "sec-2-setup",
            "Section 2 (Cayley graph setup)",
            "2",
            2,
            "verified",
            [],
            ["cayley_graph", "laplacian"],
            "For a finite connected $d$-regular Cayley graph $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ with symmetric generating set $S = S^{-1}$, the normalized Laplacian is $\\mathcal{L}_G = I - \\frac{1}{d} A_G$ with eigenvalues $0 = \\lambda_0 < \\lambda_1(\\mathcal{L}_G) \\le \\dots \\le 2$.",
            "",
        ),
        (
            "prop-2-cheeger",
            "Proposition 2.2 (Discrete Cheeger)",
            "4",
            4,
            "verified",
            ["sec-2-setup"],
            ["laplacian", "cheeger"],
            "For every finite connected $d$-regular graph $G = (V, E)$, the first nontrivial eigenvalue of the normalized Laplacian $\\mathcal{L}_G$ satisfies\n$$\\frac{h(G)^2}{2} \\le \\lambda_1(\\mathcal{L}_G) \\le 2 h(G).$$",
            "",
        ),
        (
            "lem-3-1-girth",
            "Lemma 3.1 (Logarithmic girth)",
            "6",
            6,
            "verified",
            ["sec-2-setup"],
            ["cayley_graph"],
            "Let $S \\subset \\mathrm{SL}_2(\\mathbb{Z})$ generate a free subgroup of rank $\\ge 2$. Then there exists $c_1(S) > 0$ such that for every prime $p \\ge 5$, $\\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ contains no nontrivial reduced closed walk of length less than $c_1 \\log p$.",
            "",
        ),
        (
            "prop-3-2-escape",
            "Proposition 3.2 (Frobenius multiplicity)",
            "8",
            8,
            "verified",
            ["sec-2-setup"],
            ["cayley_graph", "laplacian"],
            "Every nontrivial irreducible complex representation of $\\mathrm{SL}_2(\\mathbb{F}_p)$ ($p \\ge 3$ prime) has dimension at least $(p-1)/2$. Consequently, every eigenvalue $\\lambda \\ne 0$ of $\\mathcal{L}_{G_p}$ has multiplicity at least $(p-1)/2$.",
            "",
        ),
        (
            "thm-3-4-flattening",
            "Theorem 3.4 (L^2 flattening lemma)",
            "10",
            10,
            "verified",
            ["sec-2-setup"],
            ["cayley_graph", "spectral_gap"],
            "For every $\\delta > 0$ there exists $\\varepsilon = \\varepsilon(\\delta) > 0$ such that if $\\mu$ is a symmetric probability measure on $G = \\mathrm{SL}_2(\\mathbb{F}_p)$ with $|G|^{-1/2+\\delta} \\le \\|\\mu\\|_2 \\le |G|^{-\\delta}$ and $\\mu(H) \\le |G|^{-\\delta}$ for every proper subgroup $H < G$, then\n$$\\|\\mu * \\mu\\|_2 \\le |G|^{-\\varepsilon} \\|\\mu\\|_2.$$",
            "",
        ),
        (
            "prop-4-1-trace",
            "Proposition 4.1 (Trace mixing bound)",
            "13",
            13,
            "ocr_unverified",
            ["sec-2-setup", "thm-3-4-flattening"],
            ["laplacian", "spectral_gap", "mixing_time"],
            "If $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ has spectral gap $\\lambda_1(\\mathcal{L}_{G_p}) \\ge c > 0$, then the lazy walk $P = \\frac{1}{2}(I + T_{G_p})$ satisfies\n$$\\|P^t(x,\\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\frac{1}{2}\\sqrt{|G_p|}\\,(1 - c/2)^t,$$\ngiving $t_{\\mathrm{mix}}(1/4) \\le \\frac{3}{c}\\log p + O(1)$.",
            "\n## Notes\n\nUnhashed reminder: double-check the $1/2$ lazy-walk factor against page 13 before human verification.",
        ),
    ]

    ex_dir = target / "library" / "excerpts" / "bourgain-gamburd-2008"
    ex_dir.mkdir(parents=True, exist_ok=True)
    for slug, title, pages_s, page_start, status, ctx, convs, body, notes in bg_excerpts:
        fm = [
            "+++",
            f'title = "{title}"',
            f'pages = "{pages_s}"',
            f"page_start = {page_start}",
            f'status = "{status}"',
        ]
        if ctx:
            fm.append(f"context = {json.dumps(ctx)}")
        if convs:
            fm.append(f"conventions = {json.dumps(convs)}")
        fm.append("+++")
        (ex_dir / f"{slug}.md").write_text("\n".join(fm) + "\n\n" + body + notes + "\n", encoding="utf-8")
        if status == "verified":
            write_excerpt_verified(
                target,
                "bourgain-gamburd-2008",
                slug,
                "2026-04-08T16:00:00Z",
                signed_by="Alex Rivera",
            )

    dn_ex_dir = target / "library" / "excerpts" / "draft-note-2025"
    dn_ex_dir.mkdir(parents=True, exist_ok=True)
    prop3_path = dn_ex_dir / "prop-3.md"
    prop3_path.write_text(
        textwrap.dedent("""\
            +++
            title = "Proposition 3 (Small-prime bound)"
            pages = "3"
            page_start = 3
            status = "draft"
            +++

            For every prime $p \\ge 5$ and the Lubotzky generators $S = \\{A^{\\pm 1}, B^{\\pm 1}\\}$, the normalized Laplacian satisfies $\\lambda_1(\\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)) \\ge 1/12$.
        """),
        encoding="utf-8",
    )
    run_cmd([
        str(ac_bin), "--root", str(target), "source", "suspect", "draft-note-2025", "prop-3",
        "--reason", "Table 1 in Section 2 omitted the extra order-5 relation at p = 5.",
    ])
    # Pin the stamped suspect date so visual diffs stay deterministic across calendar days.
    prop3_raw = prop3_path.read_text(encoding="utf-8")
    prop3_path.write_text(
        re.sub(r"Suspect \(\d{4}-\d{2}-\d{2}\):", "Suspect (2026-04-08):", prop3_raw),
        encoding="utf-8",
    )


def seed_showcase_spools(target: Path, ac_bin: Path) -> None:
    """Build and mount a small deterministic corpus spool for Library Spools visual QA."""
    import json
    import tempfile

    records = [
        {
            "record": "manifest",
            "name": "spectral-ref",
            "kind": "corpus",
            "version": "1.0.0",
            "built_at": "2026-04-08T12:00:00Z",
            "cite_key": "spectral-ref",
            "citation": "Spectral Reference Compendium",
            "locator_template": "Tag {id}",
        },
        {
            "record": "scope",
            "scope_id": "root",
            "standing_assumptions": "All finite groups are equipped with symmetric generating sets $S = S^{-1}$.",
            "defaults": {"natural_numbers": "from_1"},
            "symbols": [
                {"stem": "Cay", "tex": r"\mathrm{Cay}", "typst": "Cay", "definition": "Cayley graph of a group"},
                {"stem": "Spec", "tex": r"\mathrm{Spec}", "typst": "Spec", "definition": "Spectrum of an operator"},
            ],
        },
        {
            "record": "item",
            "id": "00A1",
            "kind": "theorem",
            "title": "Spectral projection functoriality",
            "locator": "Tag 00A1 · Spectral Theory › Cayley Projections",
            "statement": (
                "Let $\\pi : G \\to H$ be a surjective homomorphism preserving $S$. "
                "By [[@self/00A2|Lemma 00A2]], pullback intertwines the normalized adjacency operators:\n\n"
                "```xymatrix\n"
                "L^2(H) \\ar[r]^{\\pi^*} \\ar[d]_{A_H} & L^2(G) \\ar[d]^{A_G} \\\\\n"
                "L^2(H) \\ar[r]_{\\pi^*} & L^2(G)\n"
                "```\n\n"
                "In particular $\\Spec(A_H) \\subseteq \\Spec(A_G)$ for $\\Cay(G, S)$."
            ),
            "proof": "Immediate from [[@self/00A2|Lemma 00A2]] and [[@self/00A3|Definition 00A3]].",
            "scope_id": "root",
            "state": "corpus",
        },
        {
            "record": "item",
            "id": "00A2",
            "kind": "lemma",
            "title": "Unitary pullback compatibility",
            "locator": "Tag 00A2 · Spectral Theory › Cayley Projections",
            "statement": "For any surjective quotient $\\pi : G \\to H$, the pullback $\\pi^* : L^2(H) \\to L^2(G)$ is isometric up to $|\\ker \\pi|^{1/2}$.",
            "proof": "Every fiber of $\\pi$ has cardinality $|\\ker \\pi|$.",
            "scope_id": "root",
            "state": "corpus",
        },
        {
            "record": "item",
            "id": "00A3",
            "kind": "definition",
            "title": "Normalized adjacency operator",
            "locator": "Tag 00A3 · Spectral Theory › Operators",
            "statement": "The normalized adjacency operator on $\\Cay(G, S)$ acts by $(A_G f)(x) = |S|^{-1} \\sum_{s \\in S} f(xs)$.",
            "scope_id": "root",
            "state": "corpus",
        },
        {"record": "dep", "from_id": "00A1", "to_id": "00A2"},
        {"record": "link", "from_id": "00A1", "to_id": "00A3", "relation": "proof_ref", "anchor_text": "Definition 00A3"},
    ]
    jsonl = "\n".join(json.dumps(r) for r in records) + "\n"
    add_env: dict[str, str] | None = None
    if os.environ.get("AUTOCRANK_SHOWCASE_PERSIST_SPOOL") == "1":
        real_spool_dir = os.environ.get("AUTOCRANK_SPOOL_DIR", "").strip()
        if not real_spool_dir:
            xdg_data = os.environ.get("XDG_DATA_HOME", "").strip()
            if xdg_data:
                real_spool_dir = str(Path(xdg_data) / "autocrank" / "spools")
            else:
                home = os.environ.get("HOME", "").strip()
                if home:
                    real_spool_dir = str(Path(home) / ".local" / "share" / "autocrank" / "spools")
        if real_spool_dir:
            add_env = {"AUTOCRANK_SPOOL_DIR": real_spool_dir}
    with tempfile.TemporaryDirectory(prefix="autocrank-showcase-spool-") as td:
        spool_path = Path(td) / "spectral-ref.spool"
        run_cmd([str(ac_bin), "spool", "import", "-", "-o", str(spool_path)], input_text=jsonl)
        run_cmd(
            [str(ac_bin), "--root", str(target), "spool", "add", str(spool_path)],
            extra_env=add_env,
        )
