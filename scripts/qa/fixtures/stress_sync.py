"""Stress-scale (56-card, 5-thread) and team Git sync (changelog + conflict) fixtures."""

from __future__ import annotations

import json
import shutil
from pathlib import Path

from qa.fixtures.common import git_commit, run_cmd, write_human_signoff


def seed_stress_workspace(target: Path, ac_bin: Path) -> None:
    """Seed a 56-card, 5-thread stress workspace for Crank Board scale screenshots."""
    if target.exists():
        shutil.rmtree(target)

    threads = [
        ("spectral-gap", "Cayley Graph Expansion & Spectral Gap", 12),
        ("computational-tables", "Explicit Eigenvalue & Girth Tables", 10),
        ("character-sums", "Gauss, Kloosterman & Exponential Sums", 12),
        ("product-growth", "Approximate Subgroups & Product Theorems", 11),
        ("mixing-cutoff", "Random Walks, Cutoff & Diameter Bounds", 11),
    ]
    run_cmd([str(ac_bin), "init", "--name", "expansion-stress", "--thread", threads[0][0], "--mode", "hybrid", "--no-nix", str(target)])
    st_toml = target / "threads" / "spectral-gap" / "thread.toml"
    st_toml.write_text(
        st_toml.read_text(encoding="utf-8").replace(
            'title = "spectral-gap research thread"',
            f'title = "{threads[0][1]}"',
        ),
        encoding="utf-8",
    )
    for slug, title, _ in threads[1:]:
        run_cmd([str(ac_bin), "--root", str(target), "new-thread", title, "--slug", slug, "--mode", "hybrid"])

    card_specs: dict[str, list[tuple[str, str, str, list[str], str]]] = {
        "spectral-gap": [
            ("cayley-def", "definition", "Cayley graph normalized Laplacian", [], "clean"),
            ("cheeger-bound", "claim", "Discrete Cheeger inequality", ["cayley-def"], "verified"),
            ("girth-lemma", "claim", "Logarithmic girth from escape", ["cayley-def"], "verified"),
            ("frobenius-dim", "claim", "Frobenius minimal rep dimension", ["cayley-def"], "pass"),
            ("l2-flattening", "claim", "Non-commutative L2 flattening", ["girth-lemma", "product-growth/bsg-reduction"], "pass"),
            ("trace-decay", "claim", "High-power trace decay bound", ["frobenius-dim", "l2-flattening"], "stale"),
            ("small-prime-gap", "claim", "Explicit small-prime gap constant", ["cheeger-bound"], "abstain"),
            ("uniform-gap", "claim", "Uniform spectral gap for SL_2(F_p)", ["trace-decay", "small-prime-gap"], "gap"),
            ("sl2-example", "example", "Worked spectrum for SL_2(F_5)", ["cayley-def", "computational-tables/p5-table"], "clean"),
            ("congruence-lift", "claim", "Congruence subgroup transfer", ["uniform-gap"], "draft"),
            ("expanding-family", "claim", "Uniform family across odd primes", ["uniform-gap", "character-sums/kloos-cancel"], "draft"),
            ("selberg-compare", "claim", "Comparison with Selberg 3/16", ["congruence-lift", "expanding-family"], "draft"),
        ],
        "computational-tables": [
            ("bench-def", "definition", "Reproducible eigenvalue benchmark spec", [], "clean"),
            ("p3-table", "example", "Exact spectrum for SL_2(F_3)", ["bench-def"], "clean"),
            ("p5-table", "example", "Lanczos eigenvalues for SL_2(F_5)", ["bench-def"], "clean"),
            ("p7-table", "example", "Lanczos eigenvalues for SL_2(F_7)", ["p5-table"], "clean"),
            ("girth-sweep", "example", "Measured girth up to p = 53", ["bench-def"], "clean"),
            ("conv-norm-sweep", "example", "Self-convolution L2 decay sweep", ["p3-table", "p5-table"], "clean"),
            ("cheeger-ratio-ex", "example", "Cheeger tightness on Petersen & C_n", ["p3-table"], "clean"),
            ("kloos-histogram", "example", "Sato-Tate Kloosterman histogram", ["p7-table"], "clean"),
            ("tv-curve-table", "example", "Total variation decay curves", ["conv-norm-sweep", "girth-sweep"], "clean"),
            ("cutoff-profile-ex", "example", "Empirical cutoff window width", ["tv-curve-table", "kloos-histogram"], "clean"),
        ],
        "character-sums": [
            ("char-def", "definition", "Additive characters over F_p", [], "clean"),
            ("gauss-modulus", "claim", "Quadratic Gauss sum modulus sqrt(p)", ["char-def"], "verified"),
            ("weil-kloos", "claim", "Weil Kloosterman bound 2 sqrt(p)", ["gauss-modulus"], "verified"),
            ("unipotent-orth", "claim", "Unipotent subgroup orthogonality", ["char-def"], "pass"),
            ("bruhat-decomp", "claim", "Big Bruhat cell Fourier expansion", ["unipotent-orth"], "pass"),
            ("bessel-kernel", "claim", "Finite-field Bessel kernel formula", ["bruhat-decomp", "weil-kloos"], "pass"),
            ("kloos-cancel", "claim", "Uniform parabolic character cancellation", ["bessel-kernel"], "pass"),
            ("salie-sum", "claim", "Salie sum explicit evaluation", ["gauss-modulus"], "pass"),
            ("twisted-kloos", "claim", "Multiplicatively twisted Kloosterman sum", ["weil-kloos", "salie-sum"], "gap"),
            ("parseval-coset", "claim", "Coset Parseval energy identity", ["kloos-cancel"], "draft"),
            ("hecke-char-bound", "claim", "Finite Hecke operator trace bound", ["twisted-kloos", "parseval-coset"], "draft"),
            ("equidist-angles", "claim", "Equidistribution of Kloosterman angles", ["hecke-char-bound", "computational-tables/kloos-histogram"], "draft"),
        ],
        "product-growth": [
            ("approx-sub-def", "definition", "K-approximate subgroup in SL_2(F_p)", [], "clean"),
            ("torus-escape", "claim", "Escape from maximal tori", ["approx-sub-def"], "verified"),
            ("borel-escape", "claim", "Escape from Borel subgroups", ["approx-sub-def"], "verified"),
            ("pivot-argument", "claim", "Sum-product pivot in F_p", ["torus-escape"], "pass"),
            ("trace-growth", "claim", "Growth of trace sets under products", ["pivot-argument", "borel-escape"], "pass"),
            ("helfgott-triple", "claim", "Helfgott triple product theorem", ["trace-growth"], "pass"),
            ("bsg-reduction", "claim", "Non-commutative BSG reduction", ["helfgott-triple"], "pass"),
            ("subgrp-dichotomy", "claim", "Dickson subgroup classification check", ["borel-escape"], "pass"),
            ("diam-growth", "claim", "Polylogarithmic growth to full group", ["helfgott-triple", "subgrp-dichotomy"], "stale"),
            ("larsen-pink", "claim", "Dimension-bound escape for subvarieties", ["diam-growth"], "draft"),
            ("higher-rank-note", "claim", "Extension to SL_d(F_p) generators", ["larsen-pink", "bsg-reduction"], "draft"),
        ],
        "mixing-cutoff": [
            ("tv-def", "definition", "Total variation distance & mixing time", [], "clean"),
            ("l2-to-l1", "claim", "Cauchy-Schwarz L2-to-TV bound", ["tv-def"], "verified"),
            ("spectral-mixing", "claim", "Mixing time from spectral gap", ["l2-to-l1", "spectral-gap/uniform-gap"], "gap"),
            ("diameter-log", "claim", "Logarithmic diameter bound", ["spectral-gap/cheeger-bound", "tv-def"], "draft"),
            ("entropy-rate", "claim", "Asymptotic entropy rate on Cayley tree", ["tv-def"], "pass"),
            ("speed-bound", "claim", "Linear drift on universal cover", ["entropy-rate"], "pass"),
            ("lower-cutoff", "claim", "Entropic lower bound on mixing time", ["speed-bound"], "pass"),
            ("upper-cutoff", "claim", "L2 concentration upper mixing bound", ["spectral-mixing", "lower-cutoff"], "draft"),
            ("cutoff-window", "claim", "O(sqrt(log p)) cutoff window", ["upper-cutoff", "computational-tables/cutoff-profile-ex"], "draft"),
            ("return-prob", "claim", "Near-uniform return probability", ["spectral-mixing"], "draft"),
            ("expander-walk", "claim", "Expander Chernoff hitting bound", ["return-prob", "cutoff-window"], "draft"),
        ],
    }

    for th, items in card_specs.items():
        cdir = target / "threads" / th / "cards"
        for cid, kind, title, deps, _state in items:
            sec = {"definition": "Definition", "example": "Example", "claim": "Statement"}[kind]
            proof = "\n\n## Proof\n\nFollows from upstream dependencies in this thread." if kind == "claim" else ""
            (cdir / f"{cid}.md").write_text(
                f'+++\ntitle = "{title}"\nkind = "{kind}"\nlifecycle = "active"\ndeps = {json.dumps(deps)}\nconventions = []\nsources = []\nchecks = []\n+++\n\n## {sec}\n\nFormal statement for {title}.{proof}\n',
                encoding="utf-8",
            )

    for th, items in card_specs.items():
        for cid, kind, _title, _deps, state in items:
            if kind != "claim" or state == "draft":
                continue
            verdict = {
                "verified": "PASS", "pass": "PASS", "stale": "PASS",
                "gap": "GAP", "abstain": "ABSTAIN",
            }[state]
            notes = {
                "PASS": "Verified cleanly.",
                "GAP": "Missing explicit constant normalization.",
                "ABSTAIN": "Pending verification of small-prime generator table.",
            }[verdict]
            if verdict == "PASS":
                run_cmd(
                    [
                        str(ac_bin), "--root", str(target), "referee", "record", th, cid,
                        "--reviewer", "claude-code", "--stdin",
                    ],
                    input_text=(
                        "```autocrank-verdict\n"
                        "VERDICT: PASS\n"
                        "PROOF_AUDIT: PASS\n"
                        "CHECK_AUDIT: N/A\n"
                        "EXCERPT_COVERAGE: N/A\n"
                        f"SUMMARY: {notes}\n"
                        "```\n"
                    ),
                )
            else:
                run_cmd([
                    str(ac_bin), "--root", str(target), "referee", "record", th, cid,
                    "--verdict", verdict, "--reviewer", "claude-code", "--notes", notes,
                ])
            if state == "verified":
                write_human_signoff(target, th, cid, "Verified clean.")
            elif state == "stale":
                p = target / "threads" / th / "cards" / f"{cid}.md"
                p.write_text(p.read_text(encoding="utf-8") + "\nRefined constant bound.\n", encoding="utf-8")

    run_cmd([str(ac_bin), "--root", str(target), "check"])
    status = json.loads(run_cmd([str(ac_bin), "--root", str(target), "status", "--json"]))
    sg = status["spectral-gap"]
    assert sg["cheeger-bound"]["state"] == "human_verified" and sg["cheeger-bound"]["human_current"] is True
    assert sg["l2-flattening"]["state"] == "refereed_pass" and sg["l2-flattening"]["referee_current"] is True
    assert sg["trace-decay"]["state"] == "stale"
    assert sg["small-prime-gap"]["state"] == "referee_abstain"
    assert sg["uniform-gap"]["state"] == "referee_gap"


def seed_sync_fixtures(base_dir: Path, ac_bin: Path) -> tuple[Path, Path]:
    """Create two local git sync fixtures (changelog & conflict) backed by bare origins."""
    if base_dir.exists():
        shutil.rmtree(base_dir)
    base_dir.mkdir(parents=True, exist_ok=True)

    def make_pair(subdir: str) -> tuple[Path, Path, Path]:
        root = base_dir / subdir
        origin = root / "origin"
        alex = root / "alex"
        sasha = root / "sasha"
        root.mkdir(parents=True, exist_ok=True)
        run_cmd(["git", "init", "--bare", "-b", "main", str(origin)])
        run_cmd([str(ac_bin), "init", "--name", "spectral-expansion", "--thread", "spectral-gap", "--mode", "hybrid", "--no-nix", str(alex)])
        run_cmd([str(ac_bin), "--root", str(alex), "new-thread", "random-walks", "--slug", "random-walks", "--mode", "hybrid"])

        cards = alex / "threads" / "spectral-gap" / "cards"
        (cards / "cheeger-inequality.md").write_text(
            '+++\ntitle = "Discrete Cheeger inequality"\nlifecycle = "active"\ndeps = []\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nFor every finite connected $d$-regular graph $G$, $h(G)^2 / 2 \\le \\lambda_1(\\mathcal{L}_G) \\le 2 h(G)$.\n\n## Proof\n\nRayleigh quotient and discrete coarea formula.\n',
            encoding="utf-8",
        )
        (cards / "flattening-lemma.md").write_text(
            '+++\ntitle = "Non-commutative l2 flattening"\nlifecycle = "active"\ndeps = ["cheeger-inequality"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nFor symmetric non-concentrated $\\mu$ on $\\mathrm{SL}_2(\\mathbb{F}_p)$, $\\|\\mu * \\mu\\|_2 \\le |G|^{-\\varepsilon} \\|\\mu\\|_2$.\n\n## Proof\n\nBalog-Szemeredi-Gowers plus Helfgott product theorem.\n',
            encoding="utf-8",
        )
        (cards / "mixing-time-corollary.md").write_text(
            '+++\ntitle = "Logarithmic mixing time corollary"\nlifecycle = "active"\ndeps = ["flattening-lemma"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nThe lazy Cayley walk on $\\mathrm{SL}_2(\\mathbb{F}_p)$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.\n\n## Proof\n\nInitial outline pending explicit constant.\n',
            encoding="utf-8",
        )
        for cid in ("cheeger-inequality", "flattening-lemma"):
            run_cmd(
                [str(ac_bin), "--root", str(alex), "referee", "record", "spectral-gap", cid, "--reviewer", "claude-code", "--stdin"],
                input_text="```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nSUMMARY: Verified.\n```\n",
            )
            write_human_signoff(alex, "spectral-gap", cid, "Verified clean.")

        run_cmd(["git", "-C", str(alex), "init", "-b", "main"])
        run_cmd(["git", "-C", str(alex), "config", "user.name", "Alex"])
        run_cmd(["git", "-C", str(alex), "config", "user.email", "alex@math.local"])
        run_cmd(["git", "-C", str(alex), "remote", "add", "origin", str(origin)])
        run_cmd(["git", "-C", str(alex), "add", "-A"])
        git_commit(alex, "init spectral-expansion", date="2026-04-09T15:00:00Z")
        run_cmd(["git", "-C", str(alex), "push", "-q", "-u", "origin", "main"])

        run_cmd(["git", "clone", "-q", str(origin), str(sasha)])
        run_cmd(["git", "-C", str(sasha), "config", "user.name", "Sasha"])
        run_cmd(["git", "-C", str(sasha), "config", "user.email", "sasha@math.local"])
        return origin, alex, sasha

    _, alex_cl, sasha_cl = make_pair("changelog")
    (sasha_cl / "threads" / "random-walks" / "cards").mkdir(parents=True, exist_ok=True)
    (sasha_cl / "threads" / "random-walks" / "cards" / "cutoff-window.md").write_text(
        '+++\ntitle = "Cutoff window for lazy Cayley walks"\nlifecycle = "active"\ndeps = ["spectral-gap/mixing-time-corollary"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nTotal-variation cutoff occurs with window width $O(\\sqrt{\\log p})$.\n\n## Proof\n\nDraft outline.\n',
        encoding="utf-8",
    )
    ch_path = sasha_cl / "threads" / "spectral-gap" / "cards" / "cheeger-inequality.md"
    ch_path.write_text(ch_path.read_text(encoding="utf-8") + "\nAdded explicit Fiedler truncation sign convention.\n", encoding="utf-8")
    run_cmd(
        [str(ac_bin), "--root", str(sasha_cl), "referee", "record", "spectral-gap", "mixing-time-corollary", "--reviewer", "claude-code", "--stdin"],
        input_text="```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nSUMMARY: Verified L^2-to-TV bound.\n```\n",
    )
    (sasha_cl / "conventions.toml").write_text(
        '[symbols.spectral_gap]\nsymbol = "$\\\\lambda_1(\\\\mathcal{L}_G)$"\ndefinition = "First nontrivial eigenvalue of the normalized graph Laplacian."\n',
        encoding="utf-8",
    )
    (sasha_cl / "library").mkdir(parents=True, exist_ok=True)
    (sasha_cl / "library" / "index.toml").write_text(
        '[sources.bourgain-gamburd-2008]\ncitation = "Bourgain & Gamburd (2008), Uniform expansion bounds for Cayley graphs of SL_2(F_p)"\nprovenance = "local_pdf"\npdf_blob = "blobs/bourgain-gamburd-2008.pdf"\nsha256 = "82d330c82e66a1f94b1e90d31e8e4412c9a05d1985f701aa3c90e4b817c42d10"\n',
        encoding="utf-8",
    )
    run_cmd(["git", "-C", str(sasha_cl), "add", "-A"])
    git_commit(sasha_cl, "Add cutoff-window, refine Cheeger proof, pass mixing-time", date="2026-04-09T15:30:00Z")
    run_cmd(["git", "-C", str(sasha_cl), "push", "-q", "origin", "main"])

    (alex_cl / "threads" / "spectral-gap" / "notes" / "scratch.md").write_text("# Alex notes\nCheck p = 5 eigenvalues.\n", encoding="utf-8")
    (alex_cl / "Unpublished_Notes.pdf").write_bytes(b"%PDF-1.4\n%%EOF\n")

    _, alex_cf, sasha_cf = make_pair("conflict")
    s_mix = sasha_cf / "threads" / "spectral-gap" / "cards" / "mixing-time-corollary.md"
    s_mix.write_text(
        '+++\ntitle = "Logarithmic mixing time corollary"\nlifecycle = "active"\ndeps = ["flattening-lemma"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nThe lazy Cayley walk on $\\mathrm{SL}_2(\\mathbb{F}_p)$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.\n\n## Proof\n\nSasha\'s proof via direct spectral decomposition:\n\nExpand $\\|P^t(x, \\cdot) - \\pi\\|_2^2 = \\frac{1}{|G_p|} \\sum_{j \\ge 1} (1 - \\lambda_j/2)^{2t} \\le (1 - c/2)^{2t}$ and apply Cauchy-Schwarz to get $\\frac{1}{2}\\sqrt{|G_p|}(1 - c/2)^t$.\n',
        encoding="utf-8",
    )
    run_cmd(["git", "-C", str(sasha_cf), "add", "-A"])
    git_commit(sasha_cf, "Sasha: direct spectral decomposition proof", date="2026-04-09T15:35:00Z")
    run_cmd(["git", "-C", str(sasha_cf), "push", "-q", "origin", "main"])

    a_mix = alex_cf / "threads" / "spectral-gap" / "cards" / "mixing-time-corollary.md"
    a_mix.write_text(
        '+++\ntitle = "Logarithmic mixing time corollary"\nlifecycle = "active"\ndeps = ["flattening-lemma"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nThe lazy Cayley walk on $\\mathrm{SL}_2(\\mathbb{F}_p)$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.\n\n## Proof\n\nAlex\'s proof via Bourgain-Gamburd trace decay (`checks/verify_mixing.py`):\n\nSubstitute $\\|\\mu_S^{(\\ell)}\\|_2 \\le |G_p|^{-1/2 + 1/12}$ at scale $\\ell = \\lceil C_0 \\log p \\rceil$ into the $L^2$-to-TV bound to obtain $t_{\\mathrm{mix}}(1/4) \\le \\frac{3}{c} \\log p + O(1)$.\n',
        encoding="utf-8",
    )
    (alex_cf / "Unpublished_Notes.pdf").write_bytes(b"%PDF-1.4\n%%EOF\n")

    for sync_ws in (alex_cl, sasha_cl, alex_cf, sasha_cf):
        run_cmd([str(ac_bin), "--root", str(sync_ws), "check"])
    for local_ws in (alex_cl, alex_cf):
        run_cmd(["git", "-C", str(local_ws), "fetch", "-q", "origin"])

    return alex_cl, alex_cf
