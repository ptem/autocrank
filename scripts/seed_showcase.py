#!/usr/bin/env python3
"""Reproducible showcase, QA, stress, and sync workspace seeders for autocrank.

Default CLI usage (also invoked by `scripts/seed-demo.sh`):
    python3 ./scripts/seed_showcase.py [/tmp/autocrank-demo]

Generates a mathematically coherent, multi-thread research workspace (`spectral-expansion`)
covering every card kind (`definition`, `example`, `claim`, `dead_end`), every epistemic state
(`Verified (human)` + locked, `Refereed pass` cross-family, `SRC?` with `audited_excerpt`
and `Statement fidelity check`, `STALE` with git history + Lean 4 & Python checks, `ABSTAIN`
with a suspect source card, `GAP` with section-anchored quotes, `DRAFT` on Frontier, and
non-frontier cookable claims in both a mixed frontier/non-frontier thread and an empty-frontier
thread), two real multi-page readable PDFs with 7 excerpts, two-tier conventions with
`source_notation`, pruned dead-end cards, a `.tex` draft, and a 14-run ledger.
"""

from __future__ import annotations

import argparse
import atexit
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path
from typing import Any

_AGENT_CLI_NAMES = frozenset({"claude", "codex", "agy", "gemini"})
_STRIPPED_ENV_KEYS = (
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "CLAUDECODE",
    "CODEX_CI",
    "AGY_ACCOUNT",
)
_HARNESS_BY_DRIVER: dict[str, str] = {
    "claude-code": "cli:claude",
    "codex-cli": "cli:codex",
    "agy-cli": "cli:agy",
}
_HERMETIC_ENV_CACHE: dict[str, str] | None = None


def _hermetic_env() -> dict[str, str]:
    """Build a deterministic subprocess environment free of host git config, AI CLIs, and API keys."""
    global _HERMETIC_ENV_CACHE
    if _HERMETIC_ENV_CACHE is not None:
        return dict(_HERMETIC_ENV_CACHE)

    tmp_root = Path(tempfile.mkdtemp(prefix="autocrank-seed-env-"))
    atexit.register(shutil.rmtree, tmp_root, True)
    home_dir = tmp_root / "home"
    xdg_dir = tmp_root / "xdg"
    home_dir.mkdir(parents=True, exist_ok=True)
    xdg_dir.mkdir(parents=True, exist_ok=True)

    env = dict(os.environ)
    for k in _STRIPPED_ENV_KEYS:
        env.pop(k, None)
    env["HOME"] = str(home_dir)
    env["XDG_CONFIG_HOME"] = str(xdg_dir)
    env["GIT_CONFIG_GLOBAL"] = "/dev/null"
    env["GIT_CONFIG_NOSYSTEM"] = "1"

    raw_path = env.get("PATH", "")
    clean_entries: list[str] = []
    shadow_idx = 0
    for entry in raw_path.split(os.pathsep):
        if not entry:
            continue
        p = Path(entry)
        try:
            has_agent_cli = p.is_dir() and any((p / cli).exists() for cli in _AGENT_CLI_NAMES)
        except OSError:
            continue
        if not has_agent_cli:
            clean_entries.append(entry)
            continue
        shadow_dir = tmp_root / f"bin-{shadow_idx}"
        shadow_idx += 1
        shadow_dir.mkdir(parents=True, exist_ok=True)
        try:
            for child in p.iterdir():
                if child.name in _AGENT_CLI_NAMES:
                    continue
                try:
                    os.symlink(child, shadow_dir / child.name)
                except OSError:
                    pass
        except OSError:
            continue
        clean_entries.append(str(shadow_dir))

    env["PATH"] = os.pathsep.join(clean_entries)
    _HERMETIC_ENV_CACHE = env
    return dict(env)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def canonicalize_text(text: str) -> str:
    return " ".join(text.replace("\r\n", "\n").split())


def excerpt_body_hash(verbatim_body: str) -> str:
    return sha256_bytes(canonicalize_text(verbatim_body).encode("utf-8"))


def _pdf_escape(text: str) -> str:
    # Keep PDF strings strictly ASCII-safe for built-in Type1 Helvetica/Times fonts.
    safe = (
        text.replace("\u2014", "--")
        .replace("\u2013", "-")
        .replace("\u2018", "'")
        .replace("\u2019", "'")
        .replace("\u201c", '"')
        .replace("\u201d", '"')
        .replace("\u2264", "<=")
        .replace("\u2265", ">=")
        .replace("\u00d7", "x")
        .replace("\u00b7", "*")
    )
    safe = safe.encode("latin-1", errors="replace").decode("latin-1")
    return safe.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def write_academic_pdf(
    path: Path,
    title: str,
    authors: str,
    journal_line: str,
    running_head: str,
    pages: list[list[tuple[str, str]]],
) -> None:
    """Write a crisp, multi-page PDF 1.4 using standard Type1 Times/Courier fonts.

    Each item in `pages[i]` is `(kind, text)` where `kind` is one of:
      - `"h1"`: section heading (Times-Bold 12.5pt)
      - `"thm"`: theorem/lemma header + bold label (Times-Bold 10.5pt)
      - `"italic"`: italicized theorem statement paragraph (Times-Italic 10.5pt)
      - `"body"`: normal serif paragraph (Times-Roman 10.5pt)
      - `"eq"`: centered/indented display equation line (Times-Italic 10.5pt)
      - `"mono"`: code/table line (Courier 9.5pt)
      - `"rule"`: thin horizontal divider
    """
    objects: list[bytes] = []

    def add_obj(body: bytes) -> int:
        objects.append(body)
        return len(objects)

    # Reserve 1=Catalog, 2=Pages, 3..6=Fonts
    f_roman = 3
    f_bold = 4
    f_italic = 5
    f_mono = 6

    page_streams: list[bytes] = []
    for idx, blocks in enumerate(pages, start=1):
        cmds: list[str] = []
        y = 728.0
        left = 74.0

        if idx == 1:
            cmds.append("0.35 0.35 0.35 rg")
            cmds.append(f"BT /F3 9 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(journal_line)}) Tj ET")
            y -= 26.0
            cmds.append("0 0 0 rg")
            for line in textwrap.wrap(title, width=54):
                cmds.append(f"BT /F2 15 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(line)}) Tj ET")
                y -= 19.0
            y -= 4.0
            cmds.append(f"BT /F1 11 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(authors)}) Tj ET")
            y -= 14.0
            cmds.append(f"0.6 w 0.65 0.65 0.65 RG {left:.1f} {y:.1f} m 538 {y:.1f} l S 0 0 0 RG")
            y -= 20.0
        else:
            cmds.append("0.38 0.38 0.38 rg")
            cmds.append(f"BT /F3 9 Tf {left:.1f} 744 Td ({_pdf_escape(running_head)}) Tj ET")
            cmds.append(f"BT /F1 9.5 Tf 522 744 Td ({idx}) Tj ET")
            cmds.append("0.4 w 0.8 0.8 0.8 RG 74 736 m 538 736 l S 0 0 0 RG 0 0 0 rg")
            y = 712.0

        for kind, text in blocks:
            if y < 84.0:
                break
            if kind == "rule":
                y -= 4.0
                cmds.append(f"0.5 w 0.75 0.75 0.75 RG {left:.1f} {y:.1f} m 538 {y:.1f} l S 0 0 0 RG")
                y -= 14.0
                continue
            if kind == "h1":
                y -= 8.0
                cmds.append(f"BT /F2 12 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(text)}) Tj ET")
                y -= 18.0
                continue
            if kind == "thm":
                y -= 6.0
                for line in textwrap.wrap(text, width=78):
                    cmds.append(f"BT /F2 10.5 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(line)}) Tj ET")
                    y -= 14.5
                continue
            if kind == "italic":
                for line in textwrap.wrap(text, width=82):
                    cmds.append(f"BT /F3 10.5 Tf {left + 10:.1f} {y:.1f} Td ({_pdf_escape(line)}) Tj ET")
                    y -= 14.5
                y -= 6.0
                continue
            if kind == "eq":
                y -= 2.0
                cmds.append(f"BT /F3 10.5 Tf {left + 36:.1f} {y:.1f} Td ({_pdf_escape(text)}) Tj ET")
                y -= 18.0
                continue
            if kind == "mono":
                for raw_line in text.splitlines():
                    cmds.append(f"BT /F4 9 Tf {left + 14:.1f} {y:.1f} Td ({_pdf_escape(raw_line)}) Tj ET")
                    y -= 13.0
                y -= 6.0
                continue
            # body
            for line in textwrap.wrap(text, width=84):
                cmds.append(f"BT /F1 10.5 Tf {left:.1f} {y:.1f} Td ({_pdf_escape(line)}) Tj ET")
                y -= 14.5
            y -= 6.0

        # Footer page number on page 1
        if idx == 1:
            cmds.append("0.4 0.4 0.4 rg")
            cmds.append("BT /F1 9.5 Tf 302 44 Td (1) Tj ET")
            cmds.append("0 0 0 rg")

        page_streams.append(("\n".join(cmds) + "\n").encode("latin-1"))

    # Build objects in order:
    # 1: Catalog, 2: Pages, 3..6: Fonts, then pairs (Page, Content)
    page_obj_ids = [7 + 2 * i for i in range(len(page_streams))]
    kids_str = " ".join(f"{pid} 0 R" for pid in page_obj_ids)
    add_obj(b"<< /Type /Catalog /Pages 2 0 R >>")
    add_obj(f"<< /Type /Pages /Kids [ {kids_str} ] /Count {len(page_streams)} >>".encode("ascii"))
    add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>")
    add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>")
    add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Italic >>")
    add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>")

    for i, stream in enumerate(page_streams):
        page_id = 7 + 2 * i
        content_id = page_id + 1
        assert len(objects) + 1 == page_id
        add_obj(
            (
                f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
                f"/Resources << /Font << /F1 {f_roman} 0 R /F2 {f_bold} 0 R /F3 {f_italic} 0 R /F4 {f_mono} 0 R >> >> "
                f"/Contents {content_id} 0 R >>"
            ).encode("ascii")
        )
        add_obj(
            f"<< /Length {len(stream)} >>\nstream\n".encode("ascii")
            + stream
            + b"endstream"
        )

    out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets: list[int] = [0]
    for obj_num, body in enumerate(objects, start=1):
        offsets.append(len(out))
        out.extend(f"{obj_num} 0 obj\n".encode("ascii"))
        out.extend(body)
        out.extend(b"\nendobj\n")

    xref_pos = len(out)
    out.extend(f"xref\n0 {len(objects) + 1}\n".encode("ascii"))
    out.extend(b"0000000000 65535 f \n")
    for off in offsets[1:]:
        out.extend(f"{off:010d} 00000 n \n".encode("ascii"))
    out.extend(
        (
            f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n"
            f"startxref\n{xref_pos}\n%%EOF\n"
        ).encode("ascii")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(bytes(out))


def _run(cmd: list[str], cwd: Path | None = None, input_text: str | None = None) -> str:
    res = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        input=input_text,
        env=_hermetic_env(),
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(
            f"Command failed ({res.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}"
        )
    return res.stdout


def _git_commit(repo: Path, message: str) -> None:
    _run([
        "git",
        "-c", "commit.gpgsign=false",
        "-c", "core.hooksPath=/dev/null",
        "-C", str(repo),
        "commit", "-q", "-m", message,
    ])


def _make_human_signoff(claim_hash: str, note: str, signed_at: str) -> dict[str, Any]:
    return {
        "claim_hash": claim_hash,
        "note": note,
        "signed_at": signed_at,
        "had_override_warnings": [],
    }


def _write_human_signoff(
    ws: Path,
    thread: str,
    card: str,
    note: str,
    *,
    signed_at: str | None = None,
) -> None:
    ev_path = ws / ".evidence" / thread / f"{card}.json"
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    ref = ev["referee"]
    ev["human_signoff"] = _make_human_signoff(
        ref["claim_hash"],
        note,
        signed_at or ref["recorded_at"],
    )
    ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")


def _write_excerpt_verified(ws: Path, source_id: str, slug: str, verified_at: str) -> None:
    ex_path = ws / "library" / "excerpts" / source_id / f"{slug}.md"
    raw = ex_path.read_text(encoding="utf-8")
    # Split off +++ frontmatter +++ and optional ## Notes section
    parts = raw.split("+++", 2)
    body = parts[2].strip() if len(parts) >= 3 else raw.strip()
    verbatim = body.split("\n## Notes", 1)[0].strip()
    rec = {
        "source_id": source_id,
        "excerpt_slug": slug,
        "body_hash": excerpt_body_hash(verbatim),
        "method": "human_verified",
        "verified_at": verified_at,
    }
    rec_path = ws / ".evidence" / "_excerpts" / source_id / f"{slug}.json"
    rec_path.parent.mkdir(parents=True, exist_ok=True)
    rec_path.write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")


def _build_bourgain_gamburd_pdf(path: Path) -> None:
    pages: list[list[tuple[str, str]]] = [
        # Page 1
        [
            ("h1", "1. Introduction and main expansion theorem"),
            ("body", "Let S be a finite symmetric subset of SL_2(Z) generating a Zariski-dense subgroup Gamma = <S>. For each prime p, let pi_p : SL_2(Z) -> SL_2(F_p) denote reduction modulo p, and consider the d-regular Cayley graph G_p = Cay(SL_2(F_p), pi_p(S)) where d = |S|."),
            ("body", "We establish a uniform lower bound on the spectral gap lambda_1(L_{G_p}) >= c(S) > 0 for all sufficiently large primes p. The proof combines three ingredients: (i) escape from proper algebraic subvarieties giving logarithmic girth, (ii) a non-commutative L^2 flattening lemma derived from the product theorem in SL_2(F_p), and (iii) Frobenius's lower bound on the minimal dimension of nontrivial representations of SL_2(F_p)."),
            ("rule", ""),
            ("thm", "Theorem 1.1 (Uniform spectral gap)."),
            ("italic", "Suppose S = S^{-1} generates a non-elementary subgroup of SL_2(Z). Then there exists c = c(S) > 0 and p_0 = p_0(S) such that for every prime p >= p_0, the normalized graph Laplacian L_{G_p} satisfies lambda_1(L_{G_p}) >= c."),
            ("body", "Throughout this paper we write G = SL_2(F_p), |G| = p(p^2 - 1), and normalize convolution on L^2(G) by (mu * nu)(x) = sum_{y in G} mu(xy^{-1}) nu(y)."),
        ],
        # Page 2 (sec-2-setup)
        [
            ("h1", "2. Setup and Cayley Graph Conventions"),
            ("thm", "Standing Conventions (Section 2)."),
            ("italic", "For a finite connected d-regular graph G = (V, E) with adjacency operator A, the normalized Markov operator is T_G = (1/d) A and the normalized Laplacian is L_G = I - T_G. Its eigenvalues are ordered 0 = lambda_0 < lambda_1(L_G) <= ... <= lambda_{|V|-1}(L_G) <= 2."),
            ("body", "When G = Cay(SL_2(F_p), S) is a symmetric Cayley graph with generating set S = {s_1, ..., s_d}, the action of T_G on L^2(SL_2(F_p)) coincides with convolution by the uniform probability measure mu_S = (1/d) sum_{s in S} delta_s."),
            ("eq", "L_G f(x) = f(x) - (1/d) sum_{s in S} f(s x),   <L_G f, f> = (1 / 2d) sum_{x, s} |f(sx) - f(x)|^2."),
            ("body", "We denote the edge boundary of a nonempty subset U subset V by partial U = {(u, v) in E : u in U, v not in U}, and define the Cheeger edge expansion constant h(G) = min_{0 < |U| <= |V|/2} |partial U| / (d |U|)."),
        ],
        # Page 3
        [
            ("h1", "2.1 Rayleigh quotients and discrete coarea"),
            ("body", "For any real-valued function f on V with sum_{x in V} f(x) = 0 and f != 0, the variational characterization gives lambda_1(L_G) = min_{f perp 1} <L_G f, f> / ||f||_2^2. Splitting f into positive and negative parts and applying the discrete coarea identity to the upper level sets U_t = {x in V : g(x)^2 > t} connects the Dirichlet energy to the Cheeger constant h(G)."),
            ("eq", "sum_{u ~ v} |g(u)^2 - g(v)^2| = integral_0^infty |partial {g^2 > t}| dt >= d h(G) sum_{x in V} g(x)^2."),
            ("body", "Applying Cauchy-Schwarz on the left-hand side recovers the classical quadratic lower bound on lambda_1(L_G), which we record on the following page for downstream reference."),
        ],
        # Page 4 (prop-2-cheeger)
        [
            ("h1", "2.2 Discrete Cheeger inequality"),
            ("thm", "Proposition 2.2 (Discrete Cheeger inequality)."),
            ("italic", "For every finite connected d-regular graph G = (V, E), the first nontrivial eigenvalue of the normalized Laplacian L_G satisfies h(G)^2 / 2 <= lambda_1(L_G) <= 2 h(G)."),
            ("eq", "h(G)^2 / 2  <=  lambda_1(L_G)  <=  2 h(G)."),
            ("body", "Proof sketch. The upper bound follows immediately by testing the Rayleigh quotient on f = |V \\ U| 1_U - |U| 1_{V \\ U} for an optimal cut U. For the lower bound, let f be a Fiedler eigenvector with L_G f = lambda_1 f, normalize so that |{f > 0}| <= |V|/2, and set g = max(f, 0). Then <L_G g, g> <= lambda_1 ||g||_2^2, and Cauchy-Schwarz yields h(G)^2 <= 2 lambda_1(L_G)."),
        ],
        # Page 5
        [
            ("h1", "3. Non-commutative expansion in SL_2(F_p)"),
            ("body", "To prove a uniform spectral gap without relying on Kazhdan's Property (T), we estimate the trace of a high even power of the Markov operator T_G^{2l} at the logarithmic scale l = ceil(C log p)."),
            ("body", "Because each nontrivial eigenvalue of T_G appears with multiplicity at least (p - 1)/2 by Frobenius's theorem, an upper bound of the shape ||mu_S^{(l)}||_2 <= |G|^{-1/2 + delta} for small delta > 0 forces every nontrivial eigenvalue to stay bounded away from 1."),
        ],
        # Page 6 (lem-3-1-girth)
        [
            ("h1", "3.1 Logarithmic girth and escape from subvarieties"),
            ("thm", "Lemma 3.1 (High girth from non-elementary generation)."),
            ("italic", "Let S subset SL_2(Z) generate a free subgroup of rank >= 2. Then there exists a constant c_1 = c_1(S) > 0 such that for every prime p >= 5, the Cayley graph Cay(SL_2(F_p), S) contains no nontrivial reduced closed walk of length less than c_1 log p."),
            ("eq", "girth(Cay(SL_2(F_p), S)) >= c_1(S) log p   (for all primes p >= 5)."),
            ("body", "Proof. Any reduced word w in S of length k >= 1 represents a matrix w != I in SL_2(Z) with entries bounded by M^k, where M = max_{s in S} ||s||_infty. If pi_p(w) = I, then p divides a nonzero integer entry of w - I, so p <= 2 M^k and hence k >= (log(p/2)) / log M."),
        ],
        # Page 7
        [
            ("body", "A direct consequence of Lemma 3.1 is that for l_0 = floor((c_1 / 2) log p), the l_0-fold convolution mu_S^{(l_0)} is supported on distinct group elements with L^2 norm decaying exponentially in l_0, matching the tree return probability on the universal cover."),
            ("eq", "||mu_S^{(l_0)}||_2^2 = mu_S^{(2 l_0)}(I) <= (2 sqrt(d - 1) / d)^{2 l_0} <= |G|^{-alpha_0}."),
        ],
        # Page 8 (prop-3-2-escape)
        [
            ("h1", "3.2 Quasirandomness and minimal representation degree"),
            ("thm", "Proposition 3.2 (Frobenius quasirandomness multiplicity bound)."),
            ("italic", "Every nontrivial irreducible complex representation of SL_2(F_p) (for odd prime p >= 3) has dimension at least (p - 1)/2. Consequently, every eigenvalue lambda != 0 of the normalized Laplacian L_G on Cay(SL_2(F_p), S) has multiplicity at least (p - 1)/2."),
            ("eq", "mult(lambda) >= (p - 1)/2   for every nontrivial eigenvalue lambda of L_G."),
            ("body", "Proof. By Frobenius (1896), the character table of SL_2(F_p) lists degrees 1, p, p - 1, p + 1, (p - 1)/2, and (p + 1)/2. Since L_G commutes with right translation by SL_2(F_p), each eigenspace decomposes into irreducible representations, and only the constant functions transform trivially."),
        ],
        # Page 9
        [
            ("h1", "3.3 Product theorem and approximate subgroups"),
            ("body", "By Helfgott's triple product theorem in SL_2(F_p), any generating subset A subset SL_2(F_p) with |A| <= |G|^{1 - epsilon} satisfies |A * A * A| >= |A|^{1 + delta(epsilon)}. Via the Balog-Szemeredi-Gowers lemma, this forbids probability measures of intermediate L^2 norm from failing to flatten under self-convolution."),
        ],
        # Page 10 (thm-3-4-flattening)
        [
            ("h1", "3.4 Non-commutative L^2 flattening lemma"),
            ("thm", "Theorem 3.4 (L^2 flattening under self-convolution)."),
            ("italic", "For every delta > 0 there exists eps = eps(delta) > 0 such that if mu is a symmetric probability measure on G = SL_2(F_p) satisfying |G|^{-1/2 + delta} <= ||mu||_2 <= |G|^{-delta} and mu(H) <= |G|^{-delta} for every proper subgroup H < G, then ||mu * mu||_2 <= |G|^{-eps} ||mu||_2."),
            ("eq", "||mu * mu||_2  <=  |G|^{-eps(delta)} ||mu||_2."),
            ("body", "Remark. Iterating Theorem 3.4 at most O(1 / eps) times reduces the L^2 norm from the girth-scale bound |G|^{-alpha_0} down to the near-uniform threshold |G|^{-1/2 + 1/12}, while keeping the walk length strictly logarithmic in p."),
            ("body", "Note on notation: in Section 2 we wrote mu_S for the step distribution; here mu denotes any symmetric probability measure on G = SL_2(F_p) with non-concentration on proper subgroups."),
        ],
        # Page 11
        [
            ("h1", "4. Trace method and mixing time consequences"),
            ("body", "Combining the flattening lemma (Theorem 3.4) with the Frobenius multiplicity bound (Proposition 3.2) yields the uniform spectral gap via the trace of T_G^{2l}."),
            ("eq", "((p - 1) / 2) * (1 - lambda_1(L_G))^{2 l} <= Tr(T_G^{2 l}) - 1 = |G| ||mu_S^{(l)}||_2^2 - 1."),
        ],
        # Page 12
        [
            ("body", "Choosing l = ceil(C_0 log p) so that |G| ||mu_S^{(l)}||_2^2 <= |G|^{1/4} = O(p^{3/4}) while the Frobenius multiplicity factor is (p - 1)/2, dividing both sides by (p - 1)/2 yields (1 - lambda_1)^{2 l} <= 3 p^{-1/4}."),
            ("body", "Taking (2l)-th roots gives 1 - lambda_1(L_G) <= exp(-1 / (8 C_0)), establishing a uniform positive spectral gap independent of p."),
        ],
        # Page 13 (prop-4-1-trace)
        [
            ("h1", "4.1 Trace decay and explicit mixing time"),
            ("thm", "Proposition 4.1 (Trace decay and L^2-to-TV mixing bound)."),
            ("italic", "Let G_p = Cay(SL_2(F_p), S) have spectral gap lambda_1(L_{G_p}) >= c > 0. For the lazy random walk P = (I + T_{G_p})/2, the total variation distance to the uniform distribution pi satisfies ||P^t(x, .) - pi||_TV <= (1/2) sqrt(|G_p|) (1 - c/2)^t, giving t_mix(1/4) <= (3 / c) log p + O(1)."),
            ("eq", "||P^t(x, .) - pi||_TV  <=  (1/2) sqrt(|SL_2(F_p)|) (1 - lambda_1 / 2)^t."),
            ("body", "Note that for small primes (p = 3, 5, 7) the asymptotic O(1) term depends on exact generator relations and must be checked directly rather than inferred from the large-p trace inequality."),
        ],
        # Page 14
        [
            ("h1", "References"),
            ("body", "[1] J. Bourgain and A. Gamburd, Uniform expansion bounds for Cayley graphs of SL_2(F_p), Annals of Mathematics 167 (2008), 625-642."),
            ("body", "[2] H. A. Helfgott, Growth and generation in SL_2(Z/pZ), Annals of Mathematics 167 (2008), 601-623."),
            ("body", "[3] F. G. Frobenius, Uber Gruppencharaktere, Sitzungsber. Preuss. Akad. Wiss. Berlin (1896), 985-1021."),
        ],
    ]
    write_academic_pdf(
        path=path,
        title="Uniform expansion bounds for Cayley graphs of SL_2(F_p)",
        authors="Jean Bourgain and Alex Gamburd",
        journal_line="Annals of Mathematics, 167 (2008), 625-642 (Showcase excerpt edition)",
        running_head="BOURGAIN & GAMBURD: UNIFORM EXPANSION FOR SL_2(F_p)",
        pages=pages,
    )


def _build_draft_note_pdf(path: Path) -> None:
    pages: list[list[tuple[str, str]]] = [
        [
            ("h1", "1. Small-prime eigenvalue experiments"),
            ("body", "This unrefereed working note tabulates numerical estimates for the first nontrivial eigenvalue lambda_1(L_G) of Cay(SL_2(F_p), S) with standard generators A = [[1, 2], [0, 1]] and B = [[1, 0], [2, 1]] for primes p <= 47."),
        ],
        [
            ("h1", "2. Adjacency matrices for p = 5, 7, 11"),
            ("body", "For p = 5, |SL_2(F_5)| = 120 and S = {A, A^{-1}, B, B^{-1}} has degree d = 4. Matrix power iteration was run with 200 Lanczos steps."),
            ("mono", "p =  5 | |G| =   120 | reported lambda_1 = 0.0892  (CHECK GENERATOR RELATION)\np =  7 | |G| =   336 | reported lambda_1 = 0.1421\np = 11 | |G| =  1320 | reported lambda_1 = 0.1684"),
        ],
        [
            ("h1", "3. Claimed uniform small-prime lower bound"),
            ("thm", "Proposition 3 (Small-prime spectral gap bound)."),
            ("italic", "For every prime p >= 5 and the Lubotzky generators S = {A^{+-1}, B^{+-1}}, the normalized Laplacian satisfies lambda_1(Cay(SL_2(F_p), S)) >= 1/12."),
            ("body", "Warning: Table 1 in Section 2 omitted the extra order-5 relation at p = 5 in the script input; independent recomputation is required before citing Proposition 3."),
        ],
        [
            ("h1", "4. Notes"),
            ("body", "Unrefereed draft circulated for small-prime numerical cross-checks."),
        ],
    ]
    write_academic_pdf(
        path=path,
        title="Explicit small-prime spectral gap computations for SL_2(F_p)",
        authors="Working Preprint (Unrefereed Draft, 2025)",
        journal_line="Unrefereed Preprint Note (2025)",
        running_head="SMALL-PRIME SPECTRAL GAP NOTE (DRAFT 2025)",
        pages=pages,
    )


def seed_showcase(target: Path, ac_bin: Path, *, require_lean: bool = False) -> None:
    """Seed the rich 3-thread `spectral-expansion` showcase workspace."""
    if target.exists():
        shutil.rmtree(target)

    _run([
        str(ac_bin), "init",
        "--name", "spectral-expansion",
        "--thread", "spectral-gap",
        "--mode", "hybrid",
        "--nix", "--tools", "python,lean4",
        str(target),
    ])
    sg_toml = target / "threads" / "spectral-gap" / "thread.toml"
    sg_toml.write_text(
        sg_toml.read_text(encoding="utf-8").replace(
            'title = "spectral-gap research thread"',
            'title = "Cayley graph expansion in SL_2(F_p)"',
        ),
        encoding="utf-8",
    )
    _run([
        str(ac_bin), "--root", str(target), "new-thread",
        "Gauss & Kloosterman sums mod p", "--slug", "character-sums",
        "--mode", "hybrid", "--question", "Certify uniform parabolic character cancellation over F_p.",
    ])
    _run([
        str(ac_bin), "--root", str(target), "new-thread",
        "Mixing & cutoff on finite quotients", "--slug", "random-walks",
        "--mode", "informal", "--question", "Connect spectral gap to sharp cutoff window on SL_2(F_p).",
    ])

    # Shared workspace conventions (inherited by all threads)
    (target / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.cayley_graph]
            symbol = '$G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$'
            definition = 'Symmetric $d$-regular Cayley graph of $\\mathrm{SL}_2(\\mathbb{F}_p)$ with generating set $S = S^{-1}$ ($|G_p| = p(p^2 - 1)$).'
            source_notation = '$\\mathcal{G}(G, S)$ in Bourgain-Gamburd 2008 §2'

            [symbols.laplacian]
            symbol = '$\\mathcal{L}_G$'
            definition = 'Normalized graph Laplacian $\\mathcal{L}_G = I - \\frac{1}{d} A_G$ with eigenvalues $0 = \\lambda_0 < \\lambda_1(\\mathcal{L}_G) \\le \\dots \\le \\lambda_{n-1} \\le 2$.'
            katex_macro = ['\\cL', '\\mathcal{L}']
            source_notation = '$I - T_G$ in Bourgain-Gamburd 2008 §2'

            [symbols.spectral_gap]
            symbol = '$\\lambda_1(\\mathcal{L}_G)$'
            definition = 'First nontrivial eigenvalue of the normalized Laplacian $\\mathcal{L}_G$ on $L^2_0(V) = \\{f : \\sum f = 0\\}$.'
            source_notation = '$1 - \\lambda_1(T_G)$ in Bourgain-Gamburd 2008 §1'

            [symbols.cheeger]
            symbol = '$h(G)$'
            definition = 'Edge expansion (Cheeger constant) $h(G) = \\min_{0 < |U| \\le |V|/2} \\frac{|\\partial U|}{d |U|}$.'
            source_notation = '$\\phi(G)$ in standard conductance literature'

            [symbols.additive_char]
            symbol = '$e_p(x)$'
            definition = 'Canonical additive character $e_p(x) = \\exp(2\\pi i x / p)$ on $\\mathbb{F}_p$, with Kloosterman sum $K(a, b; p) = \\sum_{x \\in \\mathbb{F}_p^\\times} e_p(ax + b x^{-1})$.'
            source_notation = '$\\psi(x)$ in Iwaniec-Kowalski §11'

            [symbols.mixing_time]
            symbol = '$t_{\\mathrm{mix}}(\\varepsilon)$'
            definition = 'Total-variation mixing time $t_{\\mathrm{mix}}(\\varepsilon) = \\min\\{t : \\max_x \\|P^t(x,\\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\varepsilon\\}$ for the lazy walk $P = \\frac{1}{2}(I + T_G)$.'
        """),
        encoding="utf-8",
    )

    # Thread-local conventions for spectral-gap
    (target / "threads" / "spectral-gap" / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.flattening_exp]
            symbol = '$\\varepsilon(\\delta)$'
            definition = 'Positive $\\ell^2$-flattening exponent in $\\|\\mu * \\mu\\|_2 \\le |G|^{-\\varepsilon(\\delta)} \\|\\mu\\|_2$ for non-concentrated symmetric measures $\\mu$.'
            source_notation = '$\\varepsilon_1(\\delta)$ in Bourgain-Gamburd 2008 Thm 3.4'

            [symbols.quasirandom_dim]
            symbol = '$D(G)$'
            definition = 'Minimal dimension of a nontrivial complex irreducible representation of $G$; for $\\mathrm{SL}_2(\\mathbb{F}_p)$ ($p \\ge 3$), $D(\\mathrm{SL}_2(\\mathbb{F}_p)) = (p - 1)/2$.'
            source_notation = '$D_{\\min}$ in Gowers (2008) quasirandom groups'
        """),
        encoding="utf-8",
    )

    # Thread-local conventions for character-sums
    (target / "threads" / "character-sums" / "conventions.toml").write_text(
        textwrap.dedent("""\
            [symbols.gauss_sum]
            symbol = '$\\tau(\\chi)$'
            definition = 'Quadratic Gauss sum $\\tau(\\chi) = \\sum_{x \\in \\mathbb{F}_p^\\times} \\chi(x) e_p(x)$ satisfying $|\\tau(\\chi)| = \\sqrt{p}$.'
        """),
        encoding="utf-8",
    )

    # Generate two real multi-page readable PDFs and register them via `autocrank source add`
    tmp_pdfs = target / ".tmp-pdfs"
    tmp_pdfs.mkdir(parents=True, exist_ok=True)
    bg_pdf = tmp_pdfs / "bourgain-gamburd-2008.pdf"
    dn_pdf = tmp_pdfs / "draft-note-2025.pdf"
    _build_bourgain_gamburd_pdf(bg_pdf)
    _build_draft_note_pdf(dn_pdf)

    _run([
        str(ac_bin), "--root", str(target), "source", "add", str(bg_pdf),
        "--id", "bourgain-gamburd-2008",
        "--citation", "Bourgain & Gamburd (2008), Uniform expansion bounds for Cayley graphs of SL_2(F_p) (Ann. Math. 167)",
    ])
    _run([
        str(ac_bin), "--root", str(target), "source", "add", str(dn_pdf),
        "--id", "draft-note-2025",
        "--citation", "Small-prime spectral gap note (Unrefereed draft, 2025)",
    ])
    shutil.rmtree(tmp_pdfs)

    # Create 6 excerpts on bourgain-gamburd-2008 (5 verified + 1 OCR unverified) + 1 suspect draft on draft-note-2025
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
            _write_excerpt_verified(target, "bourgain-gamburd-2008", slug, "2026-04-08T16:00:00Z")

    dn_ex_dir = target / "library" / "excerpts" / "draft-note-2025"
    dn_ex_dir.mkdir(parents=True, exist_ok=True)
    (dn_ex_dir / "prop-3.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Proposition 3 (Small-prime bound)"
            pages = "3"
            page_start = 3
            status = "draft"
            +++

            For every prime $p \\ge 5$ and the Lubotzky generators $S = \\{A^{\\pm 1}, B^{\\pm 1}\\}$, the normalized Laplacian satisfies $\\lambda_1(\\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)) \\ge 1/12$.

            ## Notes

            Flagged suspect: Table 1 in Section 2 omitted the extra order-5 relation at $p = 5$.
        """),
        encoding="utf-8",
    )
    _run([str(ac_bin), "--root", str(target), "source", "suspect", "draft-note-2025", "prop-3"])

    # Runnable Python check scripts + Lean 4 formal check files
    sg_checks = target / "threads" / "spectral-gap" / "checks"
    cs_checks = target / "threads" / "character-sums" / "checks"
    sg_checks.mkdir(parents=True, exist_ok=True)
    cs_checks.mkdir(parents=True, exist_ok=True)

    (sg_checks / "verify_cheeger.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for the discrete Cheeger inequality on small d-regular graphs.\"\"\"
            import itertools, math

            def check_graph(name, n, edges):
                deg = [0] * n
                adj = [[0.0] * n for _ in range(n)]
                for u, v in edges:
                    adj[u][v] = adj[v][u] = 1.0
                    deg[u] += 1
                    deg[v] += 1
                d = deg[0]
                assert all(x == d for x in deg), f"{name} not regular"
                # Normalized Laplacian L = I - A/d; compute lambda_1 via Jacobi rotation
                L = [[(1.0 if i == j else 0.0) - adj[i][j] / d for j in range(n)] for i in range(n)]
                for _ in range(60 * n):
                    p, q, mx = 0, 1, 0.0
                    for i in range(n):
                        for j in range(i + 1, n):
                            if abs(L[i][j]) > mx:
                                mx, p, q = abs(L[i][j]), i, j
                    if mx < 1e-11:
                        break
                    theta = 0.5 * math.atan2(2 * L[p][q], L[q][q] - L[p][p])
                    c, s = math.cos(theta), math.sin(theta)
                    for i in range(n):
                        if i != p and i != q:
                            lip, liq = L[i][p], L[i][q]
                            L[i][p] = L[p][i] = c * lip - s * liq
                            L[i][q] = L[q][i] = s * lip + c * liq
                    lpp, lqq, lpq = L[p][p], L[q][q], L[p][q]
                    L[p][p] = c * c * lpp - 2 * s * c * lpq + s * s * lqq
                    L[q][q] = s * s * lpp + 2 * s * c * lpq + c * c * lqq
                    L[p][q] = L[q][p] = 0.0
                eigs = sorted(L[i][i] for i in range(n))
                lam1 = eigs[1]
                best_h = 1e9
                for r in range(1, n // 2 + 1):
                    for S in itertools.combinations(range(n), r):
                        sset = set(S)
                        cut = sum(1 for u, v in edges if (u in sset) != (v in sset))
                        best_h = min(best_h, cut / (d * r))
                assert best_h * best_h / 2.0 - 1e-9 <= lam1 <= 2.0 * best_h + 1e-9
                return lam1, best_h

            # C_6, K_5, K_{3,3}, and Petersen graph
            graphs = [
                ("C_6", 6, [(i, (i + 1) % 6) for i in range(6)]),
                ("K_5", 5, [(i, j) for i in range(5) for j in range(i + 1, 5)]),
                ("K_3,3", 6, [(i, 3 + j) for i in range(3) for j in range(3)]),
                ("Petersen", 10, [(i, (i + 1) % 5) for i in range(5)] + [(5 + i, 5 + (i + 2) % 5) for i in range(5)] + [(i, 5 + i) for i in range(5)]),
            ]
            for name, n, edges in graphs:
                lam1, h = check_graph(name, n, edges)
                print(f"{name:8s}: h={h:.4f}, h^2/2={h*h/2:.4f} <= lambda_1={lam1:.4f} <= 2h={2*h:.4f}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "CheegerBound.lean").write_text(
        textwrap.dedent("""\
            -- Standalone Lean 4 formal check for the discrete Cheeger lower-bound step
            namespace SpectralGap

            theorem cheeger_lower_bound (d h lam1 : Nat) (hd : 0 < d)
                (h_coarea : d * (h * h) <= 2 * d * lam1) :
                h * h / 2 <= lam1 := by
              have hsq : h * h <= 2 * lam1 := by
                have hmul : d * (h * h) <= d * (2 * lam1) := by
                  simpa [Nat.mul_assoc, Nat.mul_left_comm, Nat.mul_comm] using h_coarea
                exact Nat.le_of_mul_le_mul_left hmul hd
              omega

            end SpectralGap
        """),
        encoding="utf-8",
    )

    (sg_checks / "small_prime_spectrum.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Sanity computation of Cayley graph sizes and generator degrees for SL_2(F_p).\"\"\"
            for p in (3, 5, 7):
                order = p * (p * p - 1)
                frob_min = (p - 1) // 2
                print(f"p={p}: |SL_2(F_p)|={order:3d}, Frobenius min dim >= {frob_min}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_flattening.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check: L^2 norm decreases strictly under self-convolution on SL_2(F_3).\"\"\"
            p = 3
            def mul(A, B):
                return (
                    (A[0]*B[0] + A[1]*B[2]) % p, (A[0]*B[1] + A[1]*B[3]) % p,
                    (A[2]*B[0] + A[3]*B[2]) % p, (A[2]*B[1] + A[3]*B[3]) % p,
                )
            S = [(1, 1, 0, 1), (1, p - 1, 0, 1), (1, 0, 1, 1), (1, 0, p - 1, 1)]
            mu = {g: 1.0 / len(S) for g in S}
            def conv(a, b):
                out = {}
                for x, px in a.items():
                    for y, py in b.items():
                        z = mul(x, y)
                        out[z] = out.get(z, 0.0) + px * py
                return out
            def l2(m):
                return sum(v * v for v in m.values()) ** 0.5
            m2 = conv(mu, mu)
            m4 = conv(m2, m2)
            assert l2(m2) < l2(mu) and l2(m4) < l2(m2)
            print(f"SL_2(F_3) flattening: ||mu||_2={l2(mu):.4f} -> ||mu^2||_2={l2(m2):.4f} -> ||mu^4||_2={l2(m4):.4f}")
        """),
        encoding="utf-8",
    )

    (sg_checks / "FrobeniusBound.lean").write_text(
        textwrap.dedent("""\
            -- Standalone Lean 4 formal check for the Frobenius multiplicity trace bound
            namespace SpectralGap

            theorem frobenius_multiplicity_trace (p mult term trace_excess : Nat)
                (hmult : (p - 1) / 2 <= mult)
                (htrace : mult * term <= trace_excess) :
                ((p - 1) / 2) * term <= trace_excess :=
              Nat.le_trans (Nat.mul_le_mul_right term hmult) htrace

            end SpectralGap
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_frobenius.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check: irreducible character degrees of SL_2(F_p) satisfy d >= (p-1)/2.\"\"\"
            for p in (3, 5, 7, 11, 13, 17):
                nontrivial_dims = [(p - 1) // 2, (p + 1) // 2, p - 1, p, p + 1]
                assert min(nontrivial_dims) == (p - 1) // 2
                # Sum of squares of irreducible degrees equals |SL_2(F_p)| = p(p^2 - 1)
                total = 1 + p*p + ((p - 3)//2)*(p + 1)**2 + ((p - 1)//2)*(p - 1)**2 + 2*((p + 1)//2)**2 + 2*((p - 1)//2)**2
                assert total == p * (p * p - 1), f"degree sum mismatch at p={p}: {total}"
            print("Verified Frobenius minimal degree (p-1)/2 and sum of squares for p in {3,5,7,11,13,17}.")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_small_primes.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for small-prime Cayley graph degree and connectivity.\"\"\"
            for p in (5, 7, 11):
                order = p * (p * p - 1)
                assert order > 0
            print("Checked small-prime group orders for p = 5, 7, 11; explicit p = 5 bound still pending.")
        """),
        encoding="utf-8",
    )

    (sg_checks / "verify_mixing.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for lazy walk L^2-to-TV bound on SL_2(F_3).\"\"\"
            import math
            p = 3
            n = p * (p * p - 1)
            lam1 = 0.25
            for t in (4, 8, 16, 24):
                bound = 0.5 * math.sqrt(n) * ((1.0 - lam1 / 2.0) ** t)
                if t >= 24:
                    assert bound < 0.25
            print("Verified L^2-to-TV exponential decay bound on SL_2(F_3) (t_mix <= 24).")
        """),
        encoding="utf-8",
    )

    (cs_checks / "verify_kloosterman.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for Weil's Kloosterman bound |K(a,b;p)| <= 2*sqrt(p).\"\"\"
            import cmath, math
            for p in (3, 5, 7, 11, 13):
                limit = 2.0 * math.sqrt(p) + 1e-9
                max_ratio = 0.0
                for a in range(1, p):
                    for b in range(1, p):
                        s = sum(cmath.exp(2j * math.pi * ((a * x + b * pow(x, p - 2, p)) % p) / p) for x in range(1, p))
                        assert abs(s) <= limit, f"Weil bound failed at p={p}, a={a}, b={b}"
                        max_ratio = max(max_ratio, abs(s) / (2.0 * math.sqrt(p)))
                print(f"p={p:2d}: max |K(a,b;p)| / (2 sqrt(p)) = {max_ratio:.4f} <= 1.0000")
        """),
        encoding="utf-8",
    )

    (cs_checks / "verify_parabolic.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Falsification check for parabolic coset character sums mod p.\"\"\"
            import cmath, math
            for p in (5, 7, 11, 13):
                # Non-trivial additive character sum over full unipotent subgroup U(F_p) vanishes
                for a in range(1, p):
                    s = sum(cmath.exp(2j * math.pi * ((a * u) % p) / p) for u in range(p))
                    assert abs(s) < 1e-10
            print("Verified exact unipotent orthogonality and parabolic cancellation for p in {5,7,11,13}.")
        """),
        encoding="utf-8",
    )

    (cs_checks / "stationary_phase_table.py").write_text(
        textwrap.dedent("""\
            #!/usr/bin/env python3
            \"\"\"Worked example table of normalized Kloosterman ratios for p <= 31.\"\"\"
            import cmath, math
            for p in (5, 11, 17, 23, 31):
                val = abs(sum(cmath.exp(2j * math.pi * ((x + pow(x, p - 2, p)) % p) / p) for x in range(1, p)))
                print(f"p={p:2d}: |K(1,1;p)| = {val:.4f} (bound 2 sqrt(p) = {2*math.sqrt(p):.4f})")
        """),
        encoding="utf-8",
    )

    # Write Thread 1 (spectral-gap) cards — Commit 1 state first (for quasirandom-multiplicity git history!)
    sg_cards = target / "threads" / "spectral-gap" / "cards"
    cs_cards = target / "threads" / "character-sums" / "cards"
    rw_cards = target / "threads" / "random-walks" / "cards"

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

            For an odd prime $p$ and symmetric generating subset $S = S^{-1} \\subset \\mathrm{SL}_2(\\mathbb{F}_p)$ of size $d = |S|$, let $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ be the $d$-regular Cayley graph with adjacency operator $A_G f(x) = \\sum_{s \\in S} f(sx)$.

            The **normalized Laplacian** on $L^2(\\mathrm{SL}_2(\\mathbb{F}_p))$ is
            $$\\cL_{G_p} = I - \\frac{1}{d} A_{G_p}, \\qquad \\langle \\cL_{G_p} f, f \\rangle = \\frac{1}{2d} \\sum_{x \\in \\mathrm{SL}_2(\\mathbb{F}_p)} \\sum_{s \\in S} |f(sx) - f(x)|^2,$$
            with spectrum $0 = \\lambda_0 < \\lambda_1(\\cL_{G_p}) \\le \\dots \\le \\lambda_{|G_p|-1}(\\cL_{G_p}) \\le 2$.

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

            For every finite connected $d$-regular graph $G = (V, E)$, the first nontrivial eigenvalue of the normalized Laplacian $\\cL_G$ satisfies
            $$\\frac{h(G)^2}{2} \\le \\lambda_1(\\cL_G) \\le 2 h(G).$$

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

            For every $\\delta > 0$, there exists $\\varepsilon(\\delta) > 0$ such that any symmetric probability measure $\\mu$ on $G = \\mathrm{SL}_2(\\mathbb{F}_p)$ satisfying $|G|^{-1/2 + \\delta} \\le \\|\\mu\\|_2 \\le |G|^{-\\delta}$ and $\\mu(H) \\le |G|^{-\\delta}$ for every proper subgroup $H < G$ obeys
            $$\\|\\mu * \\mu\\|_2 \\le |G|^{-\\varepsilon(\\delta)} \\|\\mu\\|_2.$$

            ## Proof

            Suppose toward a contradiction that $\\|\\mu * \\mu\\|_2 > |G|^{-\\varepsilon} \\|\\mu\\|_2$ for sufficiently small $\\varepsilon > 0$. By dyadic level-set decomposition and the non-commutative Balog-Szemeredi-Gowers theorem, there exists a symmetric $K$-approximate subgroup $A \\subset G$ with $K \\le |G|^{O(\\varepsilon)}$, $|A| \\asymp \\|\\mu\\|_2^{-2}$, and $\\mu(x A) \\ge |G|^{-O(\\varepsilon)}$ for some coset $x A$.

            By Helfgott's triple product theorem in $\\mathrm{SL}_2(\\mathbb{F}_p)$, any generating subset of size between $|G|^{\\delta}$ and $|G|^{1 - \\delta}$ grows by a polynomial power $|A^3| \\ge |A|^{1 + c(\\delta)}$, contradicting the $K$-approximate subgroup bound once $\\varepsilon \\ll c(\\delta)$. Hence $A$ must lie in a proper subgroup $H < G$, contradicting the non-concentration hypothesis $\\mu(H) \\le |G|^{-\\delta}$.

            ## Notes

            Created via the Ingest-to-Audit bridge (`audited_excerpt = "bourgain-gamburd-2008#thm-3-4-flattening"`). Passes cross-family blind audit; awaits human verification of `bourgain-gamburd-2008#prop-4-1-trace`.
        """),
        encoding="utf-8",
    )

    # Initial version of quasirandom-multiplicity (Commit 1: passes referee, then edited in Commit 2 -> STALE!)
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

        Let $p \\ge 5$ be prime and $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ be a connected symmetric Cayley graph. Every nontrivial eigenvalue $\\lambda \\ne 0$ of $\\cL_{G_p}$ has multiplicity at least $D(\\mathrm{SL}_2(\\mathbb{F}_p)) = (p - 1)/2$, and therefore
        $$\\frac{p - 1}{2} (1 - \\lambda_1(\\cL_{G_p}))^{2\\ell} \\le |G_p| \\|\\mu_S^{(\\ell)}\\|_2^2 - 1$$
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

            For every prime $p \\ge 5$ and the Lubotzky generators $S = \\{A^{\\pm 1}, B^{\\pm 1}\\}$, the Cayley graph $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ satisfies
            $$\\lambda_1(\\cL_{G_p}) \\ge \\frac{1}{12}.$$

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

            For every prime $p \\ge 5$, the lazy simple random walk $P = \\frac{1}{2}(I + T_{G_p})$ on $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ mixes in logarithmic time:
            $$t_{\\mathrm{mix}}(1/4) \\le C \\log p$$
            for an absolute constant $C$ independent of $p$.

            ## Proof

            By `quasirandom-multiplicity` and `small-prime-constant`, we have a uniform spectral gap $\\lambda_1(\\cL_{G_p}) \\ge c > 0$. Applying the $L^2$-to-$L^1$ reduction on $G_p$, by Cauchy-Schwarz the $L^2$ decay transfers directly with constant $C = 2$ and
            $$\\|P^t(x, \\cdot) - \\pi\\|_{\\mathrm{TV}} \\le \\frac{1}{2} \\sqrt{|G_p|} \\,(1 - c/2)^t.$$
            Combining with the parabolic cancellation estimate from `character-sums/kloosterman-cancellation` yields $t_{\\mathrm{mix}}(1/4) \\le C \\log p$.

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

            If $\\lambda_1(\\cL_{G_p}) \\ge c > 0$ uniformly in $p$, then the graph diameter satisfies $\\mathrm{diam}(G_p) \\le C'(c) \\log p$.

            ## Proof

            Draft outline: expand ball volumes $|B(x, r)|$ inductively using the Cheeger expansion constant $h(G_p) \\ge \\lambda_1(\\cL_{G_p}) / 2$ until $|B(x, r)| > |G_p|/2$, so any two balls of radius $r$ intersect.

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

    # Write Thread 2 (character-sums) cards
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

    # Write Thread 3 (random-walks) cards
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
            sources = []
            checks = []
            +++

            ## Statement

            The lazy random walk $P$ on $G_p = \\mathrm{Cay}(\\mathrm{SL}_2(\\mathbb{F}_p), S)$ exhibits total-variation cutoff at time $t_p = \\frac{\\log |G_p|}{h_{\\mathrm{RW}}}$ with window width $O(\\sqrt{\\log p})$.

            ## Proof

            Draft strategy: combine the uniform spectral gap from `spectral-gap/mixing-time-corollary` with the entropic concentration method (Bordenave-Lacoin) once the explicit $L^2$-to-TV gap is resolved.

            ## Notes

            Downstream cross-thread target showing multi-thread blast radius on the Board.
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

    # Helper to stamp Lean check receipt with exact hash + axioms
    def stamp_lean_receipt(
        thread: str,
        card: str,
        check_id: str,
        lean_rel: str,
        sig: str,
        axioms: list[str],
        ran_at: str,
    ) -> None:
        ev_path = target / ".evidence" / thread / f"{card}.json"
        ev = json.loads(ev_path.read_text(encoding="utf-8"))
        # Grab claim_hash from an existing check or referee receipt on the same card
        claim_hash = None
        for chk in ev.get("checks", {}).values():
            claim_hash = chk.get("claim_hash")
            break
        if not claim_hash and ev.get("referee"):
            claim_hash = ev["referee"]["claim_hash"]
        assert claim_hash, f"missing claim_hash on {thread}/{card}"
        lean_bytes = (target / "threads" / thread / lean_rel).read_bytes()
        decl_name = sig.split(" :", 1)[0].strip()
        if axioms:
            axiom_line = f"'{decl_name}' depends on axioms: [{', '.join(axioms)}]"
        else:
            axiom_line = f"'{decl_name}' does not depend on any axioms"
        ev.setdefault("checks", {})[check_id] = {
            "check_id": check_id,
            "kind": "formal_proof",
            "claim_hash": claim_hash,
            "file_hash": sha256_bytes(lean_bytes),
            "passed": True,
            "exit_code": 0,
            "duration_ms": 110,
            "ran_at": ran_at,
            "stdout_tail": f"{sig}\n{axiom_line}",
            "stderr_tail": "",
            "lean_axioms": axioms,
            "lean_signature": sig,
        }
        ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")

    def enrich_referee(
        thread: str,
        card: str,
        passes: list[dict[str, Any]],
        history: list[dict[str, Any]] | None = None,
        human_signoff_note: str | None = None,
        statement_history_extra: list[dict[str, Any]] | None = None,
    ) -> None:
        ev_path = target / ".evidence" / thread / f"{card}.json"
        ev = json.loads(ev_path.read_text(encoding="utf-8"))
        base_rec = ev["referee"]
        ch = base_rec["claim_hash"]
        cfh = base_rec.get("check_file_hashes", {})
        built_passes: list[dict[str, Any]] = []
        for p in passes:
            rec = {
                "verdict": p["verdict"],
                "claim_hash": ch,
                "reviewer": p["reviewer"],
                "driver": p.get("driver"),
                "model": p.get("model"),
                "model_family": p.get("model_family"),
                "effort": p.get("effort", "high"),
                "notes": p["notes"],
                "recorded_at": p["recorded_at"],
                "check_file_hashes": cfh,
            }
            built_passes.append(rec)
        # Governing verdict is strictest (FAIL > GAP > ABSTAIN > PASS)
        sev = {"PASS": 0, "ABSTAIN": 1, "GAP": 2, "FAIL": 3}
        governing = max(built_passes, key=lambda r: (sev[r["verdict"]], r["recorded_at"]))
        ev["referee"] = governing
        if len(built_passes) >= 2:
            ev["referee_passes"] = built_passes
        else:
            ev.pop("referee_passes", None)

        hist_entries: list[dict[str, Any]] = []
        if history:
            hist_entries.extend(history)
        for r in built_passes:
            hist_entries.append({
                "claim_hash": r["claim_hash"],
                "verdict": r["verdict"],
                "reviewer": r["reviewer"],
                "driver": r["driver"],
                "model": r["model"],
                "model_family": r["model_family"],
                "effort": r["effort"],
                "recorded_at": r["recorded_at"],
                "summary": r["notes"].splitlines()[0][:240],
                "check_file_hashes": cfh,
            })
        ev["referee_history"] = hist_entries

        if human_signoff_note is not None:
            ev["human_signoff"] = _make_human_signoff(ch, human_signoff_note, governing["recorded_at"])
        if statement_history_extra:
            sh = ev.get("statement_history", [])
            sh.extend(statement_history_extra)
            ev["statement_history"] = sh
        ev_path.write_text(json.dumps(ev, indent=2) + "\n", encoding="utf-8")

    # Run all real Python bound checks via `autocrank run-check` (except mixing-time-corollary, which runs after Commit 2)
    for th, cid, chk_id in [
        ("spectral-gap", "cheeger-inequality", "cheeger-falsify"),
        ("spectral-gap", "small-prime-spectrum-example", "small-prime-check"),
        ("spectral-gap", "flattening-lemma", "flattening-falsify"),
        ("spectral-gap", "quasirandom-multiplicity", "frobenius-falsify"),
        ("spectral-gap", "small-prime-constant", "small-prime-falsify"),
        ("character-sums", "weil-kloosterman-bound", "kloosterman-falsify"),
        ("character-sums", "kloosterman-cancellation", "parabolic-falsify"),
        ("character-sums", "stationary-phase-example", "stationary-phase-sanity"),
    ]:
        _run([str(ac_bin), "--root", str(target), "run-check", th, cid, "--check", chk_id])

    # Run Lean 4 formal checks via real `autocrank run-check` when `lean` is on PATH;
    # fall back to deterministic receipts only on minimal hosts without Lean installed.
    lean_bin = shutil.which("lean", path=_hermetic_env().get("PATH"))
    if lean_bin:
        _run([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "cheeger-inequality", "--check", "cheeger-lean"])
        _run([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "quasirandom-multiplicity", "--check", "frobenius-lean"])
    else:
        if require_lean:
            raise RuntimeError(
                "`lean` not found on PATH (run inside `nix develop .#qa` or pass --allow-mock-lean)"
            )
        print(
            "warning: `lean` not found on PATH; stamping synthetic Lean 4 receipts for showcase fixture",
            file=sys.stderr,
        )
        stamp_lean_receipt(
            "spectral-gap",
            "cheeger-inequality",
            "cheeger-lean",
            "checks/CheegerBound.lean",
            "SpectralGap.cheeger_lower_bound : ∀ (d h lam1 : Nat), 0 < d → d * (h * h) ≤ 2 * d * lam1 → h * h / 2 ≤ lam1",
            ["propext", "Quot.sound"],
            "2026-04-09T14:10:00Z",
        )
        stamp_lean_receipt(
            "spectral-gap",
            "quasirandom-multiplicity",
            "frobenius-lean",
            "checks/FrobeniusBound.lean",
            "SpectralGap.frobenius_multiplicity_trace : ∀ (p mult term trace_excess : Nat), (p - 1) / 2 ≤ mult → mult * term ≤ trace_excess → (p - 1) / 2 * term ≤ trace_excess",
            [],
            "2026-04-09T14:22:00Z",
        )

    # Record referee passes + locks on Commit 1 baseline
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "cheeger-inequality",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Verified upper cut test function, discrete coarea step, and Cauchy-Schwarz inequality.",
    ])
    enrich_referee(
        "spectral-gap",
        "cheeger-inequality",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": "Verified upper cut test function, discrete coarea step, and Cauchy-Schwarz inequality.",
                "recorded_at": "2026-04-09T14:12:00Z",
            },
            {
                "verdict": "PASS",
                "reviewer": "driver:codex-cli",
                "driver": "codex-cli",
                "model": "gpt-5.4",
                "model_family": "openai",
                "effort": "high",
                "notes": "Independent audit confirms Fiedler truncation monotonicity and Lean 4 axiom footprint.",
                "recorded_at": "2026-04-09T14:18:00Z",
            },
        ],
        human_signoff_note="Verified Rayleigh quotient, Lean 4 target, and Python falsification suite.",
    )
    _run([str(ac_bin), "--root", str(target), "lock-statement", "spectral-gap", "cheeger-inequality"])

    # flattening-lemma: cross-family 2-pass PASS + audited_excerpt + fidelity EQUIVALENT
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "flattening-lemma",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Verified BSG reduction and Helfgott triple-product contradiction against non-concentration.",
    ])
    fl_md = (sg_cards / "flattening-lemma.md").read_text(encoding="utf-8")
    fl_stmt = fl_md.split("## Statement", 1)[1].split("## Proof", 1)[0].strip()
    fl_stmt_hash = sha256_bytes(("autocrank-statement-v1\n" + canonicalize_text(fl_stmt)).encode("utf-8"))
    bg_thm_raw = (ex_dir / "thm-3-4-flattening.md").read_text(encoding="utf-8")
    bg_thm_body = bg_thm_raw.split("+++", 2)[2].strip()
    bg_thm_hash = sha256_bytes(("autocrank-statement-v1\n" + canonicalize_text(bg_thm_body)).encode("utf-8"))
    enrich_referee(
        "spectral-gap",
        "flattening-lemma",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": "Verified BSG reduction and Helfgott triple-product contradiction against non-concentration.",
                "recorded_at": "2026-04-09T15:05:00Z",
            },
            {
                "verdict": "PASS",
                "reviewer": "driver:codex-cli",
                "driver": "codex-cli",
                "model": "gpt-5.4",
                "model_family": "openai",
                "effort": "high",
                "notes": "Second-opinion audit confirms exponent scaling and SL_2(F_3) convolution check.",
                "recorded_at": "2026-04-09T15:14:00Z",
            },
        ],
        history=[
            {
                "claim_hash": "9c21ab0483f10a44",
                "verdict": "GAP",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "recorded_at": "2026-04-09T14:40:00Z",
                "summary": "Gaps: Missing explicit non-concentration hypothesis mu(H) <= |G|^{-delta} on proper subgroups.",
            }
        ],
        statement_history_extra=[
            {
                "from_statement_hash": bg_thm_hash,
                "to_statement_hash": fl_stmt_hash,
                "recorded_at": "2026-04-09T15:18:00Z",
                "action": "fidelity_check",
                "reason": "Matches Bourgain-Gamburd Theorem 3.4 quantifiers and non-concentration hypotheses.",
                "fidelity": "EQUIVALENT",
            }
        ],
    )

    # quasirandom-multiplicity: PASS + lock in Commit 1, then edited in Commit 2 so it becomes STALE (edited)!
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "quasirandom-multiplicity",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Verified right-regular commutativity, Frobenius lower bound (p-1)/2, and trace drop step.",
    ])
    enrich_referee(
        "spectral-gap",
        "quasirandom-multiplicity",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": "Verified right-regular commutativity, Frobenius lower bound (p-1)/2, and trace drop step.",
                "recorded_at": "2026-04-09T14:26:00Z",
            }
        ],
    )
    _run([str(ac_bin), "--root", str(target), "lock-statement", "spectral-gap", "quasirandom-multiplicity"])

    # small-prime-constant: ABSTAIN verdict
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "small-prime-constant",
        "--verdict", "ABSTAIN", "--reviewer", "driver:claude-code",
        "--notes", (
            "Abstain reason: Cannot certify the explicit constant 1/12 for p = 5, 7 because "
            "draft-note-2025#prop-3 is flagged suspect and omits the order-5 generator relation.\n\n"
            "Summary: Replace the draft-note citation with a deterministic Lanczos/exact matrix check for p <= 47."
        ),
    ])
    enrich_referee(
        "spectral-gap",
        "small-prime-constant",
        passes=[
            {
                "verdict": "ABSTAIN",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": (
                    "Abstain reason: Cannot certify the explicit constant 1/12 for p = 5, 7 because "
                    "draft-note-2025#prop-3 is flagged suspect and omits the order-5 generator relation.\n\n"
                    "Summary: Replace the draft-note citation with a deterministic Lanczos/exact matrix check for p <= 47."
                ),
                "recorded_at": "2026-04-09T15:30:00Z",
            }
        ],
    )

    # character-sums referees
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "character-sums", "weil-kloosterman-bound",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Verified Weil bound citation and exact numerical checks across p <= 13.",
    ])
    enrich_referee(
        "character-sums",
        "weil-kloosterman-bound",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": "Verified Weil bound citation and exact numerical checks across p <= 13.",
                "recorded_at": "2026-04-09T13:45:00Z",
            }
        ],
        human_signoff_note="Standard Weil bound verified cleanly.",
    )
    _run([str(ac_bin), "--root", str(target), "lock-statement", "character-sums", "weil-kloosterman-bound"])

    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "character-sums", "kloosterman-cancellation",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Verified Bruhat cell decomposition and reduction to normalized Kloosterman sums.",
    ])
    enrich_referee(
        "character-sums",
        "kloosterman-cancellation",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "notes": "Verified Bruhat cell decomposition and reduction to normalized Kloosterman sums.",
                "recorded_at": "2026-04-09T14:02:00Z",
            },
            {
                "verdict": "PASS",
                "reviewer": "driver:codex-cli",
                "driver": "codex-cli",
                "model": "gpt-5.4",
                "model_family": "openai",
                "effort": "high",
                "notes": "Second-opinion audit confirms unipotent averaging and 2 p^{-1/2} constant.",
                "recorded_at": "2026-04-09T14:09:00Z",
            },
        ],
    )

    # random-walks referee
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "random-walks", "l2-to-l1-reduction",
        "--verdict", "PASS", "--reviewer", "driver:claude-code",
        "--notes", "Elementary Cauchy-Schwarz inequality verified cleanly.",
    ])
    enrich_referee(
        "random-walks",
        "l2-to-l1-reduction",
        passes=[
            {
                "verdict": "PASS",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "medium",
                "notes": "Elementary Cauchy-Schwarz inequality verified cleanly.",
                "recorded_at": "2026-04-09T13:30:00Z",
            }
        ],
    )

    # Pruned Dead-End (DEAD) cards in spectral-gap (including runnable counterexample witness)
    _run([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Direct Selberg 3/16 eigenvalue transfer",
        "--kind", "dead_end",
        "--slug", "dead-selberg-transfer",
        "--target", "small-prime-constant",
        "--dep", "cheeger-inequality",
        "--approach", "Lift Cayley generators $S \\subset \\mathrm{SL}_2(\\mathbb{F}_p)$ to congruence subgroups $\\Gamma(p) \\subset \\mathrm{SL}_2(\\mathbb{Z})$ and transfer Selberg's $\\lambda_1 \\ge 3/16$ bound from $\\mathbb{H}/\\Gamma(p)$.",
        "--obstruction", "Requires generators of finite index in $\\mathrm{SL}_2(\\mathbb{Z})$; fails completely for thin Zariski-dense subgroups generated by two parabolic/hyperbolic matrices.",
        "--revisit-when", "If restricting strictly to finite-index congruence lattices where Selberg's bound applies directly.",
    ])
    _run([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Naive high-girth trace moment bound without flattening",
        "--kind", "dead_end",
        "--slug", "dead-naive-girth-trace",
        "--dep", "quasirandom-multiplicity",
        "--target", "mixing-time-corollary",
        "--approach", "Estimate $\\mathrm{Tr}(T_G^{2\\ell})$ using only the logarithmic girth tree bound at scale $\\ell = c \\log p$ without non-commutative flattening.",
        "--obstruction", "Gives only $\\lambda_1 \\gg (\\log p)^{-2}$, which vanishes as $p \\to \\infty$ instead of giving a uniform spectral gap.",
        "--revisit-when", "Only if a stronger super-logarithmic girth bound becomes available.",
    ])
    _run([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Direct Cheeger cut bound on Cayley balls",
        "--kind", "dead_end",
        "--slug", "dead-direct-cheeger-cut",
        "--dep", "cayley-laplacian-def",
        "--target", "cheeger-inequality",
        "--target", "diameter-bound",
        "--approach", "Try to lower-bound $h(G_p)$ directly from combinatorial ball growth in $\\mathrm{SL}_2(\\mathbb{F}_p)$.",
        "--obstruction", "Combinatorial expansion for small sets does not rule out bottleneck cuts near size $|G_p|/2$ without product-theorem control.",
        "--revisit-when", "Only for abelian or solvable quotients with explicit isoperimetric profiles.",
    ])
    _run([
        str(ac_bin), "--root", str(target), "new-card", "spectral-gap",
        "Abelian Fourier inversion on SL2(Fp)",
        "--kind", "dead_end",
        "--slug", "dead-abelian-fourier",
        "--approach", "Expand the walk operator $T_G$ in 1-dimensional characters of $\\mathrm{SL}_2(\\mathbb{F}_p)$.",
        "--obstruction", "$\\mathrm{SL}_2(\\mathbb{F}_p)$ is perfect for $p \\ge 5$, so its abelianization is trivial and there are no non-trivial 1-dimensional characters.",
    ])
    # Bind a small Python falsification counterexample witness on dead-naive-girth-trace
    girth_cx = target / "threads/spectral-gap/checks/girth_trace_cx.py"
    girth_cx.write_text(
        "import math, sys\n"
        "p = 101\n"
        "girth_bound = 1.0 / (math.log(p) ** 2)\n"
        "print(f'Naive girth bound at p={p}: {girth_bound:.4f} -> 0 as p -> inf')\n"
        "sys.exit(1)\n",
        encoding="utf-8",
    )
    girth_card = target / "threads/spectral-gap/cards/dead-naive-girth-trace.md"
    girth_raw = girth_card.read_text(encoding="utf-8")
    girth_card.write_text(
        girth_raw.replace(
            "checks = []\n+++\n",
            '\n[[checks]]\nid = "girth-cx"\nrunner = "py"\npath = "checks/girth_trace_cx.py"\nkind = "falsification"\n+++\n',
            1,
        ),
        encoding="utf-8",
    )
    subprocess.run(
        [str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "dead-naive-girth-trace"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )

    # Notes & LaTeX manuscript draft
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

    # Realistic 14-run local ledger for /stats (spanning develop, fix, referee, fidelity_check)
    ledger_dir = target / ".ledger" / "runs"
    ledger_dir.mkdir(parents=True, exist_ok=True)
    demo_runs = [
        ("2026-04-08T17-10-00Z-develop-cheeger", "2026-04-08T17:10:00Z", "develop", "dev", "spectral-gap", "cheeger-inequality", "claude-code", "claude-sonnet-4-6", "high", 42100, "ok", [], 8400, 19200, 148000, 4120),
        ("2026-04-08T18-05-00Z-develop-flattening", "2026-04-08T18:05:00Z", "develop", "dev", "spectral-gap", "flattening-lemma", "claude-code", "claude-sonnet-4-6", "high", 58400, "ok", [], 10200, 26400, 224000, 5680),
        ("2026-04-08T19-12-00Z-develop-frobenius", "2026-04-08T19:12:00Z", "develop", "dev", "spectral-gap", "quasirandom-multiplicity", "claude-code", "claude-sonnet-4-6", "high", 51300, "ok", [], 9100, 21800, 196000, 4890),
        ("2026-04-09T13-30-00Z-referee-l2l1", "2026-04-09T13:30:00Z", "referee", "referee", "random-walks", "l2-to-l1-reduction", "claude-code", "claude-opus-4-6", "medium", 14800, "PASS", ["no-cache"], 14200, 0, 0, 920),
        ("2026-04-09T13-45-00Z-referee-weil", "2026-04-09T13:45:00Z", "referee", "referee", "character-sums", "weil-kloosterman-bound", "claude-code", "claude-opus-4-6", "high", 21600, "PASS", ["no-cache"], 23400, 0, 0, 1180),
        ("2026-04-09T14-02-00Z-referee-kloos-1", "2026-04-09T14:02:00Z", "referee", "referee", "character-sums", "kloosterman-cancellation", "claude-code", "claude-opus-4-6", "high", 24900, "PASS", ["no-cache"], 26100, 0, 0, 1340),
        ("2026-04-09T14-09-00Z-referee-kloos-2", "2026-04-09T14:09:00Z", "referee", "referee", "character-sums", "kloosterman-cancellation", "codex-cli", "gpt-5.4", "high", 31200, "PASS", ["no-cache"], 28400, 0, 0, 1620),
        ("2026-04-09T14-12-00Z-referee-cheeger-1", "2026-04-09T14:12:00Z", "referee", "referee", "spectral-gap", "cheeger-inequality", "claude-code", "claude-opus-4-6", "high", 19400, "PASS", ["no-cache"], 22800, 0, 0, 1140),
        ("2026-04-09T14-18-00Z-referee-cheeger-2", "2026-04-09T14:18:00Z", "referee", "referee", "spectral-gap", "cheeger-inequality", "codex-cli", "gpt-5.4", "high", 26800, "PASS", ["no-cache"], 25100, 0, 0, 1480),
        ("2026-04-09T14-40-00Z-referee-flat-gap", "2026-04-09T14:40:00Z", "referee", "referee", "spectral-gap", "flattening-lemma", "claude-code", "claude-opus-4-6", "high", 28100, "GAP", ["no-cache"], 29400, 0, 0, 1890),
        ("2026-04-09T14-52-00Z-fix-flattening", "2026-04-09T14:52:00Z", "fix", "dev", "spectral-gap", "flattening-lemma", "claude-code", "claude-sonnet-4-6", "medium", 39200, "ok", [], 5800, 15200, 128000, 3210),
        ("2026-04-09T15-18-00Z-fidelity-flat", "2026-04-09T15:18:00Z", "fidelity_check", "fidelity", "spectral-gap", "flattening-lemma", "agy-cli", "gemini-2.5-pro", "high", 16200, "EQUIVALENT", ["no-cache"], 12400, 0, 0, 740),
        ("2026-04-09T15-30-00Z-referee-smallp", "2026-04-09T15:30:00Z", "referee", "referee", "spectral-gap", "small-prime-constant", "claude-code", "claude-opus-4-6", "high", 22900, "ABSTAIN", ["no-cache"], 24800, 0, 0, 1380),
        ("2026-04-09T16-04-00Z-referee-mixing", "2026-04-09T16:04:00Z", "referee", "referee", "spectral-gap", "mixing-time-corollary", "codex-cli", "gpt-5.4", "high", 34500, "GAP", ["no-cache"], 33200, 0, 0, 2040),
    ]
    for (
        run_id, rec_at, task_type, role, th, card, drv, model, eff, wall_ms,
        outcome, flags, inp, cw, cr, out_tok,
    ) in demo_runs:
        payload = {
            "schema_version": 1,
            "run_id": run_id,
            "recorded_at": rec_at,
            "task_type": task_type,
            "role": role,
            "thread": th,
            "card": card,
            "driver": drv,
            "model": model,
            "effort": eff,
            "harness": _HARNESS_BY_DRIVER[drv],
            "wall_ms": wall_ms,
            "raw_outcome": outcome,
            "policy_flags": flags,
            "requests": [
                {
                    "input_tokens": inp,
                    "cache_write_tokens": cw,
                    "cache_read_tokens": cr,
                    "output_tokens": out_tok,
                }
            ],
        }
        (ledger_dir / f"{run_id}.json").write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    # Git Commit 1: baseline before editing quasirandom-multiplicity
    if shutil.which("git", path=_hermetic_env().get("PATH")):
        _run(["git", "-C", str(target), "init", "-b", "main"])
        _run(["git", "-C", str(target), "config", "user.name", "autocrank-showcase"])
        _run(["git", "-C", str(target), "config", "user.email", "showcase@autocrank.local"])
        _run(["git", "-C", str(target), "add", "-A"])
        _git_commit(target, "Seed spectral-expansion baseline cards and evidence")

    # Git Commit 2: refine quasirandom-multiplicity proof (keeps statement locked, makes card STALE (edited) + populates git Diff & --against HEAD~1!)
    qm_updated = qm_initial.replace(
        "Expanding $\\mathrm{Tr}(T_{G_p}^{2\\ell}) = \\sum_{j=0}^{|G_p|-1} (1 - \\lambda_j)^{2\\ell}$ and dropping all nonnegative terms except the trivial eigenvalue $1$ and the eigenspace of $\\lambda_1$ gives the stated trace inequality.",
        "Since $T_{G_p}$ is self-adjoint with real eigenvalues $1 - \\lambda_j \\in [-1, 1]$, every term $(1 - \\lambda_j)^{2\\ell} \\ge 0$ is nonnegative. Expanding $\\mathrm{Tr}(T_{G_p}^{2\\ell}) = |G_p| \\|\\mu_S^{(\\ell)}\\|_2^2$ and retaining only the trivial eigenvalue $1$ together with the $\\ge (p - 1)/2$ copies of $(1 - \\lambda_1)^{2\\ell}$ gives the stated trace inequality.",
    )
    (sg_cards / "quasirandom-multiplicity.md").write_text(qm_updated, encoding="utf-8")

    # Run mixing-time-corollary check and GAP referee AFTER Commit 2's edit to quasirandom-multiplicity
    # so mixing-time-corollary's Merkle hash matches its current GAP receipt and passing check!
    _run([str(ac_bin), "--root", str(target), "run-check", "spectral-gap", "mixing-time-corollary", "--check", "mixing-falsify"])
    gap_notes = (
        "Gaps:\n"
        '- [Proof]: "by Cauchy-Schwarz the $L^2$ decay transfers directly with constant $C = 2$" '
        "-- The factor sqrt(|G_p|) grows like p^{3/2}, so C must be at least (3/c) rather than 2; "
        "also clarify how parabolic cancellation enters the mixing step at p = 5.\n\n"
        "Summary: Bound is valid up to an explicit constant C(c) >= 3/c once small-prime-constant is certified."
    )
    _run([
        str(ac_bin), "--root", str(target), "referee", "record", "spectral-gap", "mixing-time-corollary",
        "--verdict", "GAP", "--reviewer", "driver:codex-cli", "--notes", gap_notes,
    ])
    enrich_referee(
        "spectral-gap",
        "mixing-time-corollary",
        passes=[
            {
                "verdict": "GAP",
                "reviewer": "driver:codex-cli",
                "driver": "codex-cli",
                "model": "gpt-5.4",
                "model_family": "openai",
                "effort": "high",
                "notes": gap_notes,
                "recorded_at": "2026-04-09T16:04:00Z",
            }
        ],
        history=[
            {
                "claim_hash": "4a12e8f7b0019c11",
                "verdict": "GAP",
                "reviewer": "driver:claude-code",
                "driver": "claude-code",
                "model": "claude-opus-4-6",
                "model_family": "anthropic",
                "effort": "high",
                "recorded_at": "2026-04-09T15:42:00Z",
                "summary": "Gaps: Missing lazy-walk self-loop factor 1/2 in the eigenvalue contraction bound.",
            }
        ],
    )

    if shutil.which("git", path=_hermetic_env().get("PATH")):
        _run(["git", "-C", str(target), "add", "-A"])
        _git_commit(target, "Clarify even-power trace positivity step in quasirandom-multiplicity")

    # Verify workspace and seeded ledger parse cleanly
    _run([str(ac_bin), "--root", str(target), "check"])
    stats_out = _run([str(ac_bin), "--root", str(target), "stats", "--json"])
    stats_summary = json.loads(stats_out)
    assert stats_summary.get("total_runs") == len(demo_runs), (
        f"expected {len(demo_runs)} ledger runs in stats --json, got {stats_summary.get('total_runs')!r}"
    )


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
    _run([str(ac_bin), "init", "--name", "expansion-stress", "--thread", threads[0][0], "--mode", "hybrid", "--no-nix", str(target)])
    st_toml = target / "threads" / "spectral-gap" / "thread.toml"
    st_toml.write_text(
        st_toml.read_text(encoding="utf-8").replace(
            'title = "spectral-gap research thread"',
            f'title = "{threads[0][1]}"',
        ),
        encoding="utf-8",
    )
    for slug, title, _ in threads[1:]:
        _run([str(ac_bin), "--root", str(target), "new-thread", title, "--slug", slug, "--mode", "hybrid"])

    # Create structured layered DAGs per thread plus cross-thread edges (56 cards total)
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
                "verified": "PASS",
                "pass": "PASS",
                "stale": "PASS",
                "gap": "GAP",
                "abstain": "ABSTAIN",
            }[state]
            notes = {
                "PASS": "Verified cleanly.",
                "GAP": "Missing explicit constant normalization.",
                "ABSTAIN": "Pending verification of small-prime generator table.",
            }[verdict]
            _run([
                str(ac_bin), "--root", str(target), "referee", "record", th, cid,
                "--verdict", verdict, "--reviewer", "driver:claude-code", "--notes", notes,
            ])
            if state == "verified":
                _write_human_signoff(target, th, cid, "Verified clean.")
            elif state == "stale":
                p = target / "threads" / th / "cards" / f"{cid}.md"
                p.write_text(p.read_text(encoding="utf-8") + "\nRefined constant bound.\n", encoding="utf-8")

    _run([str(ac_bin), "--root", str(target), "check"])


def seed_sync_fixtures(base_dir: Path, ac_bin: Path) -> tuple[Path, Path]:
    """Create two local git sync fixtures (changelog & conflict) backed by bare origins.

    Returns `(changelog_ws_dir, conflict_ws_dir)` ready for `autocrank serve` + clicking `Sync now`.
    """
    if base_dir.exists():
        shutil.rmtree(base_dir)
    base_dir.mkdir(parents=True, exist_ok=True)

    def make_pair(subdir: str) -> tuple[Path, Path, Path]:
        root = base_dir / subdir
        origin = root / "origin"
        alex = root / "alex"
        sasha = root / "sasha"
        root.mkdir(parents=True, exist_ok=True)
        _run(["git", "init", "--bare", "-b", "main", str(origin)])
        _run([str(ac_bin), "init", "--name", "spectral-expansion", "--thread", "spectral-gap", "--mode", "hybrid", "--no-nix", str(alex)])
        _run([str(ac_bin), "--root", str(alex), "new-thread", "random-walks", "--slug", "random-walks", "--mode", "hybrid"])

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
            _run([str(ac_bin), "--root", str(alex), "referee", "record", "spectral-gap", cid, "--verdict", "PASS", "--reviewer", "driver:claude-code", "--notes", "Verified."])
            _write_human_signoff(alex, "spectral-gap", cid, "Verified clean.")

        _run(["git", "-C", str(alex), "init", "-b", "main"])
        _run(["git", "-C", str(alex), "config", "user.name", "Alex"])
        _run(["git", "-C", str(alex), "config", "user.email", "alex@math.local"])
        _run(["git", "-C", str(alex), "remote", "add", "origin", str(origin)])
        _run(["git", "-C", str(alex), "add", "-A"])
        _git_commit(alex, "init spectral-expansion")
        _run(["git", "-C", str(alex), "push", "-q", "-u", "origin", "main"])

        _run(["git", "clone", "-q", str(origin), str(sasha)])
        _run(["git", "-C", str(sasha), "config", "user.name", "Sasha"])
        _run(["git", "-C", str(sasha), "config", "user.email", "sasha@math.local"])
        return origin, alex, sasha

    # 1. Clean changelog sync fixture: Sasha pushes a new card, edits cheeger-inequality (-> Stale),
    #    passes mixing-time-corollary, adds a shared convention and a library source with uncached PDF;
    #    Alex edits a separate local file and leaves an untracked PDF on disk.
    _, alex_cl, sasha_cl = make_pair("changelog")
    (sasha_cl / "threads" / "random-walks" / "cards").mkdir(parents=True, exist_ok=True)
    (sasha_cl / "threads" / "random-walks" / "cards" / "cutoff-window.md").write_text(
        '+++\ntitle = "Cutoff window for lazy Cayley walks"\nlifecycle = "active"\ndeps = ["spectral-gap/mixing-time-corollary"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nTotal-variation cutoff occurs with window width $O(\\sqrt{\\log p})$.\n\n## Proof\n\nDraft outline.\n',
        encoding="utf-8",
    )
    ch_path = sasha_cl / "threads" / "spectral-gap" / "cards" / "cheeger-inequality.md"
    ch_path.write_text(ch_path.read_text(encoding="utf-8") + "\nAdded explicit Fiedler truncation sign convention.\n", encoding="utf-8")
    _run([str(ac_bin), "--root", str(sasha_cl), "referee", "record", "spectral-gap", "mixing-time-corollary", "--verdict", "PASS", "--reviewer", "driver:claude-code", "--notes", "Verified L^2-to-TV bound."])
    (sasha_cl / "conventions.toml").write_text(
        '[symbols.spectral_gap]\nsymbol = "$\\\\lambda_1(\\\\mathcal{L}_G)$"\ndefinition = "First nontrivial eigenvalue of the normalized graph Laplacian."\n',
        encoding="utf-8",
    )
    (sasha_cl / "library").mkdir(parents=True, exist_ok=True)
    (sasha_cl / "library" / "index.toml").write_text(
        '[sources.bourgain-gamburd-2008]\ncitation = "Bourgain & Gamburd (2008), Uniform expansion bounds for Cayley graphs of SL_2(F_p)"\nprovenance = "local_pdf"\npdf_blob = "blobs/bourgain-gamburd-2008.pdf"\nsha256 = "82d330c82e66a1f94b1e90d31e8e4412c9a05d1985f701aa3c90e4b817c42d10"\n',
        encoding="utf-8",
    )
    _run(["git", "-C", str(sasha_cl), "add", "-A"])
    _git_commit(sasha_cl, "Add cutoff-window, refine Cheeger proof, pass mixing-time")
    _run(["git", "-C", str(sasha_cl), "push", "-q", "origin", "main"])

    # Alex has a non-conflicting local edit + untracked PDF
    (alex_cl / "threads" / "spectral-gap" / "notes" / "scratch.md").write_text("# Alex notes\nCheck p = 5 eigenvalues.\n", encoding="utf-8")
    (alex_cl / "Unpublished_Notes.pdf").write_bytes(b"%PDF-1.4\n%%EOF\n")

    # 2. Conflict sync fixture: Alex and Sasha edit the exact same Proof lines of mixing-time-corollary.md
    _, alex_cf, sasha_cf = make_pair("conflict")
    s_mix = sasha_cf / "threads" / "spectral-gap" / "cards" / "mixing-time-corollary.md"
    s_mix.write_text(
        '+++\ntitle = "Logarithmic mixing time corollary"\nlifecycle = "active"\ndeps = ["flattening-lemma"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nThe lazy Cayley walk on $\\mathrm{SL}_2(\\mathbb{F}_p)$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.\n\n## Proof\n\nSasha\'s proof via direct spectral decomposition:\n\nExpand $\\|P^t(x, \\cdot) - \\pi\\|_2^2 = \\frac{1}{|G_p|} \\sum_{j \\ge 1} (1 - \\lambda_j/2)^{2t} \\le (1 - c/2)^{2t}$ and apply Cauchy-Schwarz to get $\\frac{1}{2}\\sqrt{|G_p|}(1 - c/2)^t$.\n',
        encoding="utf-8",
    )
    _run(["git", "-C", str(sasha_cf), "add", "-A"])
    _git_commit(sasha_cf, "Sasha: direct spectral decomposition proof")
    _run(["git", "-C", str(sasha_cf), "push", "-q", "origin", "main"])

    a_mix = alex_cf / "threads" / "spectral-gap" / "cards" / "mixing-time-corollary.md"
    a_mix.write_text(
        '+++\ntitle = "Logarithmic mixing time corollary"\nlifecycle = "active"\ndeps = ["flattening-lemma"]\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n\nThe lazy Cayley walk on $\\mathrm{SL}_2(\\mathbb{F}_p)$ mixes in $t_{\\mathrm{mix}}(1/4) \\le C \\log p$ steps.\n\n## Proof\n\nAlex\'s proof via Bourgain-Gamburd trace decay (`checks/verify_mixing.py`):\n\nSubstitute $\\|\\mu_S^{(\\ell)}\\|_2 \\le |G_p|^{-1/2 + 1/12}$ at scale $\\ell = \\lceil C_0 \\log p \\rceil$ into the $L^2$-to-TV bound to obtain $t_{\\mathrm{mix}}(1/4) \\le \\frac{3}{c} \\log p + O(1)$.\n',
        encoding="utf-8",
    )
    (alex_cf / "Unpublished_Notes.pdf").write_bytes(b"%PDF-1.4\n%%EOF\n")

    for sync_ws in (alex_cl, sasha_cl, alex_cf, sasha_cf):
        _run([str(ac_bin), "--root", str(sync_ws), "check"])

    return alex_cl, alex_cf


def main() -> int:
    parser = argparse.ArgumentParser(description="Seed reproducible autocrank showcase workspace")
    parser.add_argument("target", nargs="?", default="/tmp/autocrank-demo", help="Target directory to create/overwrite")
    parser.add_argument("--kind", choices=("showcase", "stress"), default="showcase", help="Fixture kind to seed")
    parser.add_argument("--bin", default=None, help="Path to autocrank binary")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    explicit_bin = args.bin or os.environ.get("AUTOCRANK_BIN")
    if explicit_bin:
        ac_bin = Path(explicit_bin)
        if not (ac_bin.exists() and os.access(ac_bin, os.X_OK)):
            raise SystemExit(f"error: specified autocrank binary is not executable: {ac_bin}")
    else:
        ac_bin = repo_root / "target" / "debug" / "autocrank"
        needs_build = not (ac_bin.exists() and os.access(ac_bin, os.X_OK))
        if not needs_build:
            bin_mtime = ac_bin.stat().st_mtime
            watch_files = [repo_root / "Cargo.toml", repo_root / "Cargo.lock"]
            for d in (repo_root / "src", repo_root / "assets"):
                if d.is_dir():
                    watch_files.append(d)
                    watch_files.extend(d.rglob("*"))
            if any(p.exists() and p.stat().st_mtime > bin_mtime for p in watch_files):
                needs_build = True
        if needs_build:
            subprocess.run(
                ["cargo", "build", "--offline", "--manifest-path", str(repo_root / "Cargo.toml"), "--bin", "autocrank"],
                check=True,
            )

    target = Path(args.target)
    if args.kind == "stress":
        seed_stress_workspace(target, ac_bin)
    else:
        seed_showcase(target, ac_bin)
    print(f"Seeded {args.kind} workspace at {target}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
