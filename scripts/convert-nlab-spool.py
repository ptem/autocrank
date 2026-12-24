#!/usr/bin/env python3
"""Convert a local checkout of the nLab (https://github.com/ncatlab/nlab-content)
into autocrank's JSONL spool interchange format.

Handles nLab's Maruku Markdown + itex2MML dialect with a mode-aware pipeline:
- Strips wiki sidebar TOC chrome (+-- {: .rightHandSide}), [[!redirects]], [[!include]],
  and imagefromfile blocks.
- Lowers Maruku theorem/proof divs (+-- {: .num_defn #Anchor} ... =--) and LaTeX
  theorem environments while tracking anchors for \\ref{...} / \\eqref{...} resolution.
- Converts itex2MML \\array{...} (including \\arrayopts{\\rowlines{solid}}) into KaTeX
  \\begin{array}{...}, unwraps \\begin{tikzcd} and \\begin{xymatrix} into fenced diagram
  blocks, and converts prose HTML links/formatting without leaking raw HTML or Maruku IALs.
- Resolves [[page|label]] links through nLab's redirect table + case/plural matching into
  mount-independent [[@self/<id>|label]] links and citation-authority graph edges.

Usage:
    python3 scripts/convert-nlab-spool.py /path/to/nlab-content \\
        | autocrank spool import - -o nlab.spool
    autocrank spool lint nlab.spool --strict
"""
from __future__ import annotations

import argparse
import html
import json
import re
import subprocess
import sys
import unicodedata
from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import quote_plus

# Curated KaTeX-safe compatibility macros for nLab itex2MML expressions.
# Note: 1-argument accent macros like \widecheck are lowered inline in clean_math_span so
# standalone symbol previews ($\macro$) never fail KaTeX.
NLAB_SYMBOLS = [
    ("sslash", r"\mathbin{/\mkern-6mu/}", "//", "Homotopy quotient / double slash"),
    ("colim", r"\mathop{\mathrm{colim}}", "colim", "Colimit"),
    ("hocolim", r"\mathop{\mathrm{hocolim}}", "hocolim", "Homotopy colimit"),
    ("holim", r"\mathop{\mathrm{holim}}", "holim", "Homotopy limit"),
    ("Set", r"\mathrm{Set}", "Set", "Category of sets"),
    ("Top", r"\mathrm{Top}", "Top", "Category of topological spaces"),
    ("llbracket", r"[\![", "[[", "Left double square bracket"),
    ("rrbracket", r"]\!]", "]]", "Right double square bracket"),
    ("llangle", r"\langle\!\langle", "<<", "Left double angle bracket"),
    ("rrangle", r"\rangle\!\rangle", ">>", "Right double angle bracket"),
    ("mapsfrom", r"\leftarrow\!\!\!|", "<-|", "Reversed maps-to arrow"),
]

# Greek & math Unicode -> readable ASCII slug pieces for deterministic item IDs.
UNICODE_SLUG_MAP = {
    "∞": "infinity",
    "ℤ": "z",
    "ℝ": "r",
    "ℂ": "c",
    "ℕ": "n",
    "ℚ": "q",
    "𝔽": "f",
    "ℙ": "p",
    "α": "alpha",
    "β": "beta",
    "γ": "gamma",
    "δ": "delta",
    "ε": "epsilon",
    "ζ": "zeta",
    "η": "eta",
    "θ": "theta",
    "κ": "kappa",
    "λ": "lambda",
    "μ": "mu",
    "ν": "nu",
    "ξ": "xi",
    "π": "pi",
    "ρ": "rho",
    "σ": "sigma",
    "τ": "tau",
    "φ": "phi",
    "χ": "chi",
    "ψ": "psi",
    "ω": "omega",
    "Γ": "gamma",
    "Δ": "delta",
    "Θ": "theta",
    "Λ": "lambda",
    "Ξ": "xi",
    "Π": "pi",
    "Σ": "sigma",
    "Φ": "phi",
    "Ψ": "psi",
    "Ω": "omega",
    "₀": "0",
    "₁": "1",
    "₂": "2",
    "₃": "3",
    "₄": "4",
    "₅": "5",
    "₆": "6",
    "₇": "7",
    "₈": "8",
    "₉": "9",
    "⁰": "0",
    "¹": "1",
    "²": "2",
    "³": "3",
    "⁴": "4",
    "⁵": "5",
    "⁶": "6",
    "⁷": "7",
    "⁸": "8",
    "⁹": "9",
}

REDIRECT_RE = re.compile(r"^\s*\[\[!redirects\s+(.+?)\s*\]\]\s*$", re.M | re.I)
INCLUDE_RE = re.compile(r"^\s*\[\[!include\s+.*?\]\]\s*$", re.M | re.I)
CATEGORY_RE = re.compile(r"^\s*category:\s*(.+?)\s*$", re.M | re.I)
CONTEXT_BLOCK_RE = re.compile(r"###\s*Context\s*###([\s\S]{0,1400})")
H4_RE = re.compile(r"^####\s+(.+?)\s*$", re.M)

MARUKU_CLASS_LABELS = {
    "num_defn": ("Definition", True),
    "un_defn": ("Definition", False),
    "un_def": ("Definition", False),
    "num_prop": ("Proposition", True),
    "un_prop": ("Proposition", False),
    "un_proposition": ("Proposition", False),
    "num_theorem": ("Theorem", True),
    "un_theorem": ("Theorem", False),
    "un_thm": ("Theorem", False),
    "num_lemma": ("Lemma", True),
    "un_lemma": ("Lemma", False),
    "num_cor": ("Corollary", True),
    "num_corollary": ("Corollary", True),
    "un_cor": ("Corollary", False),
    "num_remark": ("Remark", True),
    "un_remark": ("Remark", False),
    "num_example": ("Example", True),
    "un_example": ("Example", False),
    "num_note": ("Note", True),
    "proof": ("Proof", False),
    "standout": ("Note", False),
    "query": ("Question", False),
}

TEX_THM_ENV_LABELS = {
    "definition": ("Definition", True),
    "defn": ("Definition", True),
    "proposition": ("Proposition", True),
    "prop": ("Proposition", True),
    "theorem": ("Theorem", True),
    "lemma": ("Lemma", True),
    "corollary": ("Corollary", True),
    "remark": ("Remark", True),
    "rmk": ("Remark", True),
    "example": ("Example", True),
    "proof": ("Proof", False),
}

NOTES_SECTION_HEADS = {
    "references",
    "selected writings",
    "literature",
    "related concepts",
    "related entries",
    "related nlab entries",
    "related $n$lab entries",
    "related pages",
    "see also",
    "external links",
    "links",
    "further reading",
}

TOPIC_CANON = {
    "topos theory": "Topos theory",
    "group theory": "Group theory",
    "stable homotopy theory": "Stable homotopy theory",
    "category theory": "Category theory",
    "higher category theory": "Higher category theory",
    "homotopy theory": "Homotopy theory",
    "model category theory": "Model category theory",
    "differential geometry": "Differential geometry",
    "algebraic geometry": "Algebraic geometry",
    "algebraic topology": "Algebraic topology",
    "algebraic quantum field theory": "Algebraic QFT",
    "higher algebra": "Higher algebra",
    "homological algebra": "Homological algebra",
    "monoidal categories": "Monoidal categories",
    "limits and colimits": "Limits and colimits",
    "riemannian geometry": "Riemannian geometry",
    "complex geometry": "Complex geometry",
    "higher geometry": "Higher geometry",
    "manifolds and cobordisms": "Manifolds and cobordisms",
    "type theory": "Type theory",
    "quantum systems": "Quantum systems",
    "string theory": "String theory",
}


@dataclass
class RawPage:
    dir_id: str
    title: str
    item_id: str
    raw_text: str
    chapter: str
    categories: list[str] = field(default_factory=list)
    redirects: list[str] = field(default_factory=list)


def detect_git_version(root: Path) -> tuple[str, str]:
    try:
        sha = subprocess.check_output(
            ["git", "-C", str(root), "rev-parse", "--short=8", "HEAD"],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        iso = subprocess.check_output(
            ["git", "-C", str(root), "show", "-s", "--format=%cI", "HEAD"],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        return f"{iso[:10]}-{sha}", iso
    except Exception:
        return "0.1.0", "1970-01-01T00:00:00Z"


def slugify_title(title: str, fallback_num: str) -> str:
    s = "".join(UNICODE_SLUG_MAP.get(ch, ch) for ch in title)
    s = unicodedata.normalize("NFKD", s).encode("ascii", "ignore").decode("ascii")
    s = s.lower()
    s = re.sub(r"[^a-z0-9]+", "-", s).strip("-")
    if len(s) > 96:
        s = s[:96].rstrip("-")
    if not s or not s[0].isalnum():
        s = f"page-{fallback_num}"
    return s


def norm_lookup_key(name: str) -> str:
    s = html.unescape(name).strip()
    s = re.sub(r"\s+", " ", s)
    return s.lower()


def clean_topic_label(raw: str) -> str:
    s = html.unescape(raw)
    s = re.sub(r"\[\[([^|\]]+\|)?([^\]]+)\]\]", r"\2", s)
    s = s.replace(r"$\infty$", "∞").replace(r"\infty", "∞")
    s = re.sub(r"\$\(([^$]+)\)\$", r"(\1)", s)
    s = s.replace("$", "").strip().strip("#").strip()
    s = re.sub(r"\s+", " ", s)
    if not s or s.startswith("+--") or s.startswith("=--") or s.startswith("{:"):
        return "General"
    if any(ch in s for ch in ("\\", "{", "}", "^", "_")) or len(s) > 48:
        return "General"
    low = s.lower()
    if low in TOPIC_CANON:
        return TOPIC_CANON[low]
    # Normalize "Foo Theory" / "foo theory" casing variants into consistent sentence case
    s = re.sub(r"\bTheory\b", "theory", s)
    s = re.sub(r"\bCategory\b", "category", s)
    s = re.sub(r"\bTopos\b", "topos", s)
    s = re.sub(r"\bAlgebra\b", "algebra", s)
    s = re.sub(r"\bGeometry\b", "geometry", s)
    s = re.sub(r"\bTopology\b", "topology", s)
    if s and s[0].islower():
        s = s[0].upper() + s[1:]
    return s[:60]


def extract_chapter(txt: str, cats: list[str]) -> str:
    m = CONTEXT_BLOCK_RE.search(txt)
    if m:
        for raw_h4 in H4_RE.findall(m.group(1)):
            cand = clean_topic_label(raw_h4)
            if cand and cand != "General" and cand.lower() not in {"contents", "context"}:
                return cand
    for c in cats:
        cl = c.strip().lower()
        if cl and cl not in {"people", "empty", "meta", "reference", "disambiguation"}:
            return clean_topic_label(c.strip().capitalize())
    return "General"


def load_pages(root: Path, include_people: bool, limit: int | None) -> list[RawPage]:
    pages_dir = root / "pages"
    if not pages_dir.is_dir():
        raise FileNotFoundError(f"missing {pages_dir}")

    all_paths = sorted(pages_dir.rglob("content.md"))
    raw_entries: list[tuple[str, str, str, list[str], list[str]]] = []
    for p in all_paths:
        name_file = p.parent / "name"
        if not name_file.is_file():
            continue
        title = name_file.read_text(encoding="utf-8", errors="replace").strip()
        if not title:
            continue
        if " > " in title or title.endswith(" - contents") or title.endswith(" - table"):
            continue
        txt = p.read_text(encoding="utf-8", errors="replace")
        if len(txt.strip()) < 30:
            continue
        cats: list[str] = []
        for cm in CATEGORY_RE.finditer(txt):
            for part in cm.group(1).split(","):
                pt = part.strip()
                if pt:
                    cats.append(pt)
        cat_lows = {c.lower() for c in cats}
        if "empty" in cat_lows or "meta" in cat_lows:
            continue
        if not include_people and "people" in cat_lows:
            continue
        redirects = [m.group(1).strip() for m in REDIRECT_RE.finditer(txt)]
        raw_entries.append((p.parent.name, title, txt, cats, redirects))
        if limit is not None and len(raw_entries) >= limit:
            break

    used_ids: set[str] = set()
    pages: list[RawPage] = []
    for dir_id, title, txt, cats, redirects in raw_entries:
        base_id = slugify_title(title, dir_id)
        item_id = base_id
        if item_id in used_ids:
            item_id = f"{base_id}-{dir_id}"
        while item_id in used_ids:
            item_id = f"{item_id}-x"
        used_ids.add(item_id)
        chapter = extract_chapter(txt, cats)
        pages.append(
            RawPage(
                dir_id=dir_id,
                title=title,
                item_id=item_id,
                raw_text=txt,
                chapter=chapter,
                categories=cats,
                redirects=redirects,
            )
        )
    if limit is None and len(pages) >= 20:
        chap_counts: dict[str, int] = {}
        for pg in pages:
            chap_counts[pg.chapter] = chap_counts.get(pg.chapter, 0) + 1
        for pg in pages:
            if chap_counts.get(pg.chapter, 0) <= 2:
                pg.chapter = "General"
    return pages


def build_link_index(pages: list[RawPage]) -> tuple[dict[str, str], dict[str, str]]:
    exact_idx: dict[str, str] = {}
    low_idx: dict[str, str] = {}
    # Pass 1: redirects (lower priority than canonical titles)
    for pg in pages:
        for r in pg.redirects:
            rk = re.sub(r"\s+", " ", html.unescape(r).strip())
            if rk and rk not in exact_idx:
                exact_idx[rk] = pg.item_id
            lk = rk.lower()
            if lk and lk not in low_idx:
                low_idx[lk] = pg.item_id
    # Pass 2: canonical page titles always win (preserving case distinction e.g. Set vs set)
    for pg in pages:
        ek = re.sub(r"\s+", " ", html.unescape(pg.title).strip())
        if ek:
            exact_idx[ek] = pg.item_id
        lk = ek.lower()
        if lk:
            # Prefer lowercase canonical concept over capitalized category when case-insensitive
            if lk not in low_idx or pg.title == lk:
                low_idx[lk] = pg.item_id
    return exact_idx, low_idx


def lookup_nlab_target(target: str, link_index: tuple[dict[str, str], dict[str, str]]) -> str | None:
    exact_idx, low_idx = link_index
    raw = re.sub(r"\s+", " ", html.unescape(target).strip())
    if not raw:
        return None
    if raw in exact_idx:
        return exact_idx[raw]
    k = raw.lower()
    if k in low_idx:
        return low_idx[k]
    candidates = []
    if k.endswith("ies") and len(k) > 4:
        candidates.append(k[:-3] + "y")
    if k.endswith("ves") and len(k) > 4:
        candidates.append(k[:-3] + "f")
        candidates.append(k[:-3] + "fe")
    if k.endswith("es") and len(k) > 3:
        candidates.append(k[:-2])
    if k.endswith("s") and len(k) > 2:
        candidates.append(k[:-1])
    for cand in candidates:
        if cand in low_idx:
            return low_idx[cand]
    return None


def read_balanced(s: str, i: int, open_ch: str, close_ch: str) -> tuple[str, int] | None:
    if i >= len(s) or s[i] != open_ch:
        return None
    depth = 0
    start = i
    n = len(s)
    while i < n:
        if s[i] == "\\" and i + 1 < n:
            i += 2
            continue
        if s[i] == open_ch:
            depth += 1
        elif s[i] == close_ch:
            depth -= 1
            if depth == 0:
                return s[start + 1 : i], i + 1
        i += 1
    return None


def strip_balanced_cmd_arg(s: str, cmd: str) -> str:
    """Remove all occurrences of `\\cmd{...}` cleanly with balanced brace matching."""
    out: list[str] = []
    i = 0
    n = len(s)
    needle = "\\" + cmd
    nlen = len(needle)
    while i < n:
        pos = s.find(needle, i)
        if pos == -1:
            out.append(s[i:])
            break
        after = pos + nlen
        if after < n and s[after].isalpha():
            out.append(s[i:after])
            i = after
            continue
        out.append(s[i:pos])
        j = after
        while j < n and s[j].isspace():
            j += 1
        if j < n and s[j] == "{":
            bal = read_balanced(s, j, "{", "}")
            if bal is not None:
                i = bal[1]
                continue
        i = after
    return "".join(out)


def unwrap_one_arg_cmd(s: str, cmd: str, skip_first_arg: bool = False) -> str:
    """Replace `\\cmd{X}` (or `\\cmd{arg1}{X}` when skip_first_arg=True) with `X`."""
    out: list[str] = []
    i = 0
    n = len(s)
    needle = "\\" + cmd
    nlen = len(needle)
    while i < n:
        pos = s.find(needle, i)
        if pos == -1:
            out.append(s[i:])
            break
        after = pos + nlen
        if after < n and s[after].isalpha():
            out.append(s[i:after])
            i = after
            continue
        out.append(s[i:pos])
        j = after
        while j < n and s[j].isspace():
            j += 1
        # Optional [opt] before first {
        if j < n and s[j] == "[":
            opt = read_balanced(s, j, "[", "]")
            if opt is not None:
                j = opt[1]
                while j < n and s[j].isspace():
                    j += 1
        if skip_first_arg:
            first = read_balanced(s, j, "{", "}") if j < n and s[j] == "{" else None
            if first is None:
                i = after
                continue
            j = first[1]
            while j < n and s[j].isspace():
                j += 1
            if j < n and s[j] == "[":
                opt2 = read_balanced(s, j, "[", "]")
                if opt2 is not None:
                    j = opt2[1]
                    while j < n and s[j].isspace():
                        j += 1
        if j < n and s[j] == "{":
            body = read_balanced(s, j, "{", "}")
            if body is not None:
                inner_b = body[0].strip()
                # Strip nested `$...$` inside `\scalebox{.8}{$X$}` inside math mode
                if len(inner_b) >= 2 and inner_b[0] == "$" and inner_b[-1] == "$":
                    inner_b = inner_b[1:-1]
                out.append(inner_b)
                i = body[1]
                continue
        i = after
    return "".join(out)


def convert_itex_arrays(math_src: str) -> str:
    """Recursively convert itex2MML `\\array{...}` into KaTeX `\\begin{array}{ccc...}...\\end{array}`."""
    out: list[str] = []
    i = 0
    n = len(math_src)
    while i < n:
        pos = math_src.find(r"\array", i)
        if pos == -1:
            out.append(math_src[i:])
            break
        after = pos + 6
        if after < n and math_src[after].isalpha():
            out.append(math_src[i:after])
            i = after
            continue
        j = after
        while j < n and math_src[j].isspace():
            j += 1
        if j >= n or math_src[j] != "{":
            out.append(math_src[i:after])
            i = after
            continue
        bal = read_balanced(math_src, j, "{", "}")
        if bal is None:
            # Source typo: unclosed brace inside \array{...}; balance to end of math span
            tail_inner = math_src[j + 1 :]
            open_b = tail_inner.count("{") - tail_inner.count("}")
            if open_b > 0:
                tail_inner = tail_inner + ("}" * open_b)
            bal = (tail_inner, n)
        out.append(math_src[i:pos])
        inner = convert_itex_arrays(bal[0])
        has_rowlines = r"\rowlines{solid}" in inner
        inner = strip_balanced_cmd_arg(inner, "arrayopts")
        inner = strip_balanced_cmd_arg(inner, "rowopts")
        inner = strip_balanced_cmd_arg(inner, "cellopts")
        # Split top-level rows on `\\` to count max columns accurately
        rows: list[str] = []
        cur: list[str] = []
        depth = 0
        env_d = 0
        k = 0
        m = len(inner)
        while k < m:
            if inner.startswith(r"\begin{", k):
                env_d += 1
                cur.append(r"\begin{")
                k += 7
                continue
            if inner.startswith(r"\end{", k):
                if env_d > 0:
                    env_d -= 1
                cur.append(r"\end{")
                k += 5
                continue
            if depth == 0 and env_d == 0 and inner[k : k + 2] == r"\\":
                rows.append("".join(cur))
                cur = []
                k += 2
                continue
            if inner[k] == "\\" and k + 1 < m:
                cur.append(inner[k : k + 2])
                k += 2
                continue
            if inner[k] == "{":
                depth += 1
            elif inner[k] == "}" and depth > 0:
                depth -= 1
            cur.append(inner[k])
            k += 1
        tail = "".join(cur)
        if tail.strip() or not rows:
            rows.append(tail)
        max_cols = 1
        for row in rows:
            cols = 1
            d = 0
            ed = 0
            r_idx = 0
            rn = len(row)
            while r_idx < rn:
                if row.startswith(r"\begin{", r_idx):
                    ed += 1
                    r_idx += 7
                    continue
                if row.startswith(r"\end{", r_idx):
                    if ed > 0:
                        ed -= 1
                    r_idx += 5
                    continue
                if row[r_idx] == "\\" and r_idx + 1 < rn:
                    r_idx += 2
                    continue
                if row[r_idx] == "{":
                    d += 1
                elif row[r_idx] == "}" and d > 0:
                    d -= 1
                elif d == 0 and ed == 0 and row[r_idx] == "&":
                    cols += 1
                r_idx += 1
            if cols > max_cols:
                max_cols = cols
        col_spec = "c" * min(max_cols, 24)
        sep = r" \\ \hline " if has_rowlines else r" \\ "
        joined = sep.join(r.strip() for r in rows)
        out.append(rf"\begin{{array}}{{{col_spec}}} {joined} \end{{array}}")
        i = bal[1]
    return "".join(out)


def convert_multiscripts(math_src: str) -> str:
    """Convert itex2MML `\\multiscripts{pre}{base}{post}` to `{pre}{base}{post}`."""
    out: list[str] = []
    i = 0
    n = len(math_src)
    needle = r"\multiscripts"
    while i < n:
        pos = math_src.find(needle, i)
        if pos == -1:
            out.append(math_src[i:])
            break
        out.append(math_src[i:pos])
        j = pos + len(needle)
        args = []
        for _ in range(3):
            while j < n and math_src[j].isspace():
                j += 1
            bal = read_balanced(math_src, j, "{", "}") if j < n and math_src[j] == "{" else None
            if bal is None:
                break
            args.append(bal[0])
            j = bal[1]
        if len(args) == 3:
            pre, base, post = args
            out.append(f"{{{pre}}}{{{base}}}{{{post}}}")
            i = j
        else:
            i = pos + len(needle)
    return "".join(out)


def convert_underoverset(math_src: str) -> str:
    """Convert itex2MML `\\underoverset{below}{above}{base}` into KaTeX `\\underset{below}{\\overset{above}{base}}`."""
    out: list[str] = []
    i = 0
    n = len(math_src)
    needle = r"\underoverset"
    while i < n:
        pos = math_src.find(needle, i)
        if pos == -1:
            out.append(math_src[i:])
            break
        after = pos + len(needle)
        if after < n and math_src[after].isalpha():
            out.append(math_src[i:after])
            i = after
            continue
        out.append(math_src[i:pos])
        j = after
        args = []
        for _ in range(3):
            while j < n and math_src[j].isspace():
                j += 1
            bal = read_balanced(math_src, j, "{", "}") if j < n and math_src[j] == "{" else None
            if bal is None:
                break
            args.append(convert_underoverset(bal[0]))
            j = bal[1]
        if len(args) == 3:
            below, above, base = args
            out.append(rf"\underset{{{below}}}{{\overset{{{above}}}{{{base}}}}}")
            i = j
        else:
            out.append(r"\overset")
            i = after
    return "".join(out)


MATH_ENTITY_MAP = {
    "&#8696;": r"\nrightarrow ",
    "&#x21f8;": r"\nrightarrow ",
    "&#8614;": r"\mapsto ",
    "&#8594;": r"\to ",
    "&#8592;": r"\leftarrow ",
    "&#8658;": r"\Rightarrow ",
    "&#8660;": r"\Leftrightarrow ",
    "&#x2192;": r"\to ",
    "&#x21a6;": r"\mapsto ",
    "&#x21d2;": r"\Rightarrow ",
}


def clean_math_span(
    span: str, anchors: dict[str, str], eq_counter: list[int], is_display: bool
) -> str:
    s = span
    # Replace HTML numeric entities inside itex2MML math (e.g. `&#8696;`)
    if "&#" in s:
        for ent, tex_rep in MATH_ENTITY_MAP.items():
            if ent in s or ent.lower() in s:
                s = re.sub(re.escape(ent), lambda _: tex_rep, s, flags=re.I)
        s = re.sub(r"&#(x[0-9a-fA-F]+|\d+);", lambda m: html.unescape(m.group(0)), s)

    # Number labeled display equations and strip \label{...} without leaving blank lines
    eq_tag = None
    for m in re.finditer(r"\\label\{([^}]*)\}", s):
        k = m.group(1).strip()
        if k:
            if k in anchors and anchors[k].isdigit():
                eq_tag = anchors[k]
            else:
                eq_counter[0] += 1
                eq_tag = str(eq_counter[0])
                anchors[k] = eq_tag
    s = re.sub(r"[ \t]*\\label\{[^}]*\}[ \t]*\n?", "", s)
    if eq_tag and is_display and r"\tag{" not in s:
        s = s.rstrip() + f" \\tag{{{eq_tag}}}"

    if r"\underoverset" in s:
        s = convert_underoverset(s)
    if r"\widecheck" in s:
        s = re.sub(r"\\widecheck\b", r"\\check", s)
    if r"\array" in s:
        s = convert_itex_arrays(s)
    if r"\multiscripts" in s:
        s = convert_multiscripts(s)
    for cmd, skip_first in (("scalebox", True), ("raisebox", True), ("rotatebox", True)):
        if "\\" + cmd in s:
            s = unwrap_one_arg_cmd(s, cmd, skip_first_arg=skip_first)
    # Convert xcolor `rgb,255:red,R;green,G;blue,B` into KaTeX `#RRGGBB`
    if "rgb,255:" in s:
        def repl_rgb(m: re.Match[str]) -> str:
            r = max(0, min(255, int(m.group(1))))
            g = max(0, min(255, int(m.group(2))))
            b = max(0, min(255, int(m.group(3))))
            return f"\\textcolor{{#{r:02x}{g:02x}{b:02x}}}"
        s = re.sub(
            r"\\textcolor\{rgb,255:red,(\d+);green,(\d+);blue,(\d+)\}",
            repl_rgb,
            s,
        )
    # Rewrite bare `^\dot` / `_\dot` (meaning bullet, not accent) -> `^{\bullet}`
    s = re.sub(r"([_^])\\dot(?![A-Za-z{])", r"\1{\\bullet}", s)
    # Brace unbraced macro calls after `_` or `^` (e.g. `_\mathllap{...}`, `^\dot{x}`)
    s = re.sub(
        r"([_^])(\\(?:mathllap|mathrlap|mathclap|dot|ddot|bar|hat|tilde|vec|check|acute|grave|breve|overline|underline)\{[^{}]*\})",
        r"\1{\2}",
        s,
    )
    # Collapse simple double subscript typo `B_ G_1` -> `B_{G_1}`
    s = re.sub(r"([A-Za-z0-9}])_[ \t]*([A-Za-z])_([A-Za-z0-9])", r"\1_{\2_\3}", s)
    # Brace unbraced `^op` -> `^{\mathrm{op}}` so KaTeX does not render `^o p`
    s = re.sub(r"\^op(?![A-Za-z{])", r"^{\\mathrm{op}}", s)
    # Brace unbraced non-ASCII scripts (`_é` -> `_{é}`)
    s = re.sub(r"([_^])([^\x00-\x7f])", r"\1{\2}", s)
    # Collapse blank lines inside display math so CommonMark never breaks $$ blocks
    if is_display:
        s = re.sub(r"\n[ \t]*\n+", "\n", s).strip()
    return s


def strip_maruku_and_lower_theorem_blocks(text: str, anchors: dict[str, str]) -> str:
    """Single-pass document-order lowering of both Maruku `+-- {: .num_...} ... =--`
    and LaTeX `\\begin{proposition|definition|...}` blocks using one shared counter table,
    while dropping `.rightHandSide` / `.toc` / `.clickDown` sidebars cleanly.
    """
    lines = text.splitlines()
    out: list[str] = []
    stack: list[tuple[str, str | None]] = []
    counters: dict[str, int] = {}
    skip_next_dup_heading: str | None = None

    open_re = re.compile(r"^\s*\+--\s*(\{:[^}]*\})?\s*$")
    close_re = re.compile(r"^\s*=--+\s*$")
    class_re = re.compile(r"\.([A-Za-z0-9_-]+)")
    id_re = re.compile(r"#([^}\s]+)")

    env_names = "|".join(TEX_THM_ENV_LABELS.keys())
    tex_open_re = re.compile(
        rf"\\begin\{{({env_names})\}}(?:\[([^\]]*)\])?(?:\s*\\label\{{([^}}]*)\}})?",
    )
    tex_close_re = re.compile(rf"\\end\{{({env_names})\}}")
    pending_tex_label_for: str | None = None

    def next_label(lbl: str, numbered: bool) -> str:
        if numbered:
            counters[lbl] = counters.get(lbl, 0) + 1
            return f"{lbl} {counters[lbl]}"
        return lbl

    for line in lines:
        om = open_re.match(line)
        if om:
            ial = om.group(1) or ""
            classes = class_re.findall(ial)
            ids = id_re.findall(ial)
            if any(st[0] == "drop" for st in stack) or any(
                c in {"rightHandSide", "toc", "clickDown"} for c in classes
            ):
                stack.append(("drop", None))
                continue
            label_info = None
            for c in classes:
                if c in MARUKU_CLASS_LABELS:
                    label_info = MARUKU_CLASS_LABELS[c]
                    break
            if label_info is not None:
                lbl, numbered = label_info
                full_lbl = next_label(lbl, numbered)
                for aid in ids:
                    anchors.setdefault(aid, full_lbl)
                stack.append(("keep", full_lbl))
                if lbl == "Proof":
                    out.append("")
                    out.append(f"*{full_lbl}.*")
                else:
                    out.append("")
                    out.append(f"**{full_lbl}.**")
                skip_next_dup_heading = lbl.lower()
            else:
                for aid in ids:
                    anchors.setdefault(aid, aid)
                stack.append(("keep", None))
            continue

        if close_re.match(line):
            if stack:
                mode, _ = stack.pop()
                if mode == "keep":
                    out.append("")
            skip_next_dup_heading = None
            continue

        if any(st[0] == "drop" for st in stack):
            continue

        # Capture `\label{...}` on the line immediately following `\begin{proposition}`
        if pending_tex_label_for is not None:
            lm = re.match(r"^\s*\\label\{([^}]*)\}\s*$", line)
            if lm:
                lbl_key = lm.group(1).strip()
                if lbl_key:
                    anchors.setdefault(lbl_key, pending_tex_label_for)
                pending_tex_label_for = None
                continue
            if line.strip():
                pending_tex_label_for = None

        if skip_next_dup_heading is not None:
            stripped = line.strip()
            if not stripped:
                continue
            # Match single or compound duplicate headings (`###### Definition`, `###### Definition/Proposition`)
            hm = re.match(r"^#{1,6}\s+([A-Za-z]+(?:\s*/\s*[A-Za-z]+)*)\s*#*$", stripped)
            if hm and hm.group(1).lower().startswith(skip_next_dup_heading[:4]):
                skip_next_dup_heading = None
                continue
            skip_next_dup_heading = None

        # Lower LaTeX theorem environments in document order using the SAME counters
        if r"\begin{" in line:
            def repl_tex_open(m: re.Match[str]) -> str:
                nonlocal pending_tex_label_for
                env = m.group(1)
                opt_title = (m.group(2) or "").strip()
                lbl_id = (m.group(3) or "").strip()
                lbl, numbered = TEX_THM_ENV_LABELS[env]
                full = next_label(lbl, numbered)
                if lbl_id:
                    anchors.setdefault(lbl_id, full)
                else:
                    pending_tex_label_for = full
                if lbl == "Proof":
                    return f"\n*{full}.*\n"
                if opt_title:
                    return f"\n**{full} ({opt_title}).**\n"
                return f"\n**{full}.**\n"

            line = tex_open_re.sub(repl_tex_open, line)
        if r"\end{" in line:
            line = tex_close_re.sub("\n", line)

        out.append(line)

    return "\n".join(out)


def extract_and_fence_diagrams(text: str) -> str:
    """Unwrap tikzcd / xymatrix (from optional centre/center/$$ wrappers) into fenced blocks,
    and replace non-renderable tikzpicture/svg/imagefromfile blocks cleanly.
    """
    # Convert imagefromfile blocks into clean upstream file links instead of silent drops
    def repl_imagefromfile(m: re.Match[str]) -> str:
        fm = re.search(r'"file_name"\s*:\s*"([^"]+)"', m.group(0))
        if fm:
            fname = fm.group(1).strip()
            url = f"https://ncatlab.org/nlab/files/{quote_plus(fname)}"
            return f"\n\n*(Image on nLab: [{fname}]({url}))*\n\n"
        return ""

    text = re.sub(
        r"(?:\\begin\{cent(?:re|er)\}\s*)?\\begin\{imagefromfile\}[\s\S]*?\\end\{imagefromfile\}(?:\s*\\end\{cent(?:re|er)\})?",
        repl_imagefromfile,
        text,
    )

    # Replace tikzpicture & raw svg environments with concise upstream placeholder
    text = re.sub(
        r"(?:\\begin\{cent(?:re|er)\}\s*)?\\begin\{tikzpicture\}[\s\S]*?\\end\{tikzpicture\}(?:\s*\\end\{cent(?:re|er)\})?",
        "\n\n*(TikZ diagram available on upstream nLab.)*\n\n",
        text,
    )
    text = re.sub(
        r"\\begin\{svg\}[\s\S]*?\\end\{svg\}",
        "\n\n*(SVG diagram available on upstream nLab.)*\n\n",
        text,
    )
    text = re.sub(
        r"<svg\b[\s\S]*?</svg>",
        "\n\n*(SVG diagram available on upstream nLab.)*\n\n",
        text,
        flags=re.I,
    )

    arrow_re = re.compile(r"\\(?:ar\b|arrow\b|rar\b|dar\b|lar\b|uar\b|drar\b|dlar\b|urar\b|ular\b)")

    def fence_tikzcd(m: re.Match[str]) -> str:
        body = m.group(1).strip()
        if not body:
            return ""
        if not arrow_re.search(body):
            return "\n\n*(TikZ diagram available on upstream nLab.)*\n\n"
        return f"\n\n```tikzcd\n{body}\n```\n\n"

    # Unwrap optional $$ or \begin{centre}/\begin{center} around \begin{tikzcd}...\end{tikzcd}
    text = re.sub(
        r"(?:\\begin\{cent(?:re|er)\}\s*)?(?:\$\$\s*)?(\\begin\{tikzcd\}[\s\S]*?\\end\{tikzcd\})(?:\s*\$\$)?(?:\s*\\end\{cent(?:re|er)\})?",
        fence_tikzcd,
        text,
    )

    def fence_xymatrix_env(m: re.Match[str]) -> str:
        body = m.group(1).strip()
        if not body:
            return ""
        return f"\n\n```xymatrix\n{body}\n```\n\n"

    text = re.sub(
        r"(?:\\begin\{cent(?:re|er)\}\s*)?(?:\$\$\s*)?(\\begin\{xymatrix\}[\s\S]*?\\end\{xymatrix\})(?:\s*\$\$)?(?:\s*\\end\{cent(?:re|er)\})?",
        fence_xymatrix_env,
        text,
    )

    # Also unwrap bare \begin{centre} / \begin{center}
    text = re.sub(r"\\(?:begin|end)\{cent(?:re|er)\}", "\n", text)

    # Unwrap standalone $$ \xymatrix...{...} $$ into ```xymatrix fences
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        pos = text.find(r"\xymatrix", i)
        if pos == -1:
            out.append(text[i:])
            break
        # Check if already inside a ```xymatrix fence
        preceding = text[:pos]
        if preceding.count("```") % 2 == 1:
            out.append(text[i : pos + 9])
            i = pos + 9
            continue
        # Scan modifiers until '{'
        j = pos + 9
        while j < n and text[j] != "{":
            if text[j] == "\\" and j + 1 < n:
                j += 2
            else:
                j += 1
        bal = read_balanced(text, j, "{", "}") if j < n and text[j] == "{" else None
        if bal is None:
            out.append(text[i : pos + 9])
            i = pos + 9
            continue
        xy_raw = text[pos : bal[1]]
        end_pos = bal[1]
        # Strip surrounding $$ ... $$ if immediately adjacent
        prefix = text[i:pos]
        m_pre = re.search(r"\$\$\s*$", prefix)
        m_post = re.match(r"^\s*\$\$", text[end_pos:])
        if m_pre and m_post:
            prefix = prefix[: m_pre.start()]
            end_pos += m_post.end()
        out.append(prefix)
        out.append(f"\n\n```xymatrix\n{xy_raw}\n```\n\n")
        i = end_pos
    return "".join(out)


def classify_backslash_brackets(text: str) -> str:
    """Distinguish display math `\\[ ... \\]` from Maruku escaped brackets `\\[<a href=...\\]`."""
    def repl(m: re.Match[str]) -> str:
        inner = m.group(1)
        low = inner.lower()
        if any(
            tok in low
            for tok in ("<a ", "http://", "https://", "arxiv", "doi:", "isbn", "issn", "pdf]", "pdf)")
        ):
            return f"[{inner}]"
        stripped = inner.strip()
        if stripped in {"...", "…"} or (
            "\n" not in inner
            and "\\" not in inner
            and "_" not in inner
            and "^" not in inner
            and "=" not in inner
        ):
            return f"[{inner}]"
        return f"\n\n$$\n{stripped}\n$$\n\n"

    # Skip fenced code blocks
    parts = re.split(r"(^```[^\n]*\n[\s\S]*?^```\s*$)", text, flags=re.M)
    for idx in range(0, len(parts), 2):
        if r"\[" in parts[idx]:
            parts[idx] = re.sub(r"\\\[([\s\S]*?)\\\]", repl, parts[idx])
    return "".join(parts)


def convert_html_tables(prose: str) -> str:
    """Convert simple HTML `<table>...</table>` into Markdown pipe tables or plain text."""

    def repl_table(m: re.Match[str]) -> str:
        tbl = m.group(0)
        rows_raw = re.findall(r"<tr\b[^>]*>([\s\S]*?)</tr>", tbl, flags=re.I)
        if not rows_raw:
            return ""
        parsed_rows: list[list[str]] = []
        for r in rows_raw:
            cells = re.findall(r"<t[hd]\b[^>]*>([\s\S]*?)</t[hd]>", r, flags=re.I)
            clean_cells = [
                re.sub(r"\s+", " ", re.sub(r"<[^>]+>", "", c)).replace("|", r"\|").strip()
                for c in cells
            ]
            if clean_cells:
                parsed_rows.append(clean_cells)
        if not parsed_rows:
            return ""
        ncols = max(len(r) for r in parsed_rows)
        norm_rows = [r + [""] * (ncols - len(r)) for r in parsed_rows]
        lines = [
            "| " + " | ".join(norm_rows[0]) + " |",
            "| " + " | ".join(["---"] * ncols) + " |",
        ]
        for r in norm_rows[1:]:
            lines.append("| " + " | ".join(r) + " |")
        return "\n\n" + "\n".join(lines) + "\n\n"

    return re.sub(r"<table\b[\s\S]*?</table>", repl_table, prose, flags=re.I)


def safe_unescape_prose(s: str) -> str:
    """Decode HTML entities (&#233;, &Uuml;, &#8211;) without unescaping <, >, $, or bidi controls."""
    if "&" not in s:
        return s
    def repl(m: re.Match[str]) -> str:
        raw = m.group(0)
        dec = html.unescape(raw)
        if dec in {"<", ">", "$"} or BIDI_CONTROL_RE.search(dec):
            return "" if BIDI_CONTROL_RE.search(dec) else raw
        return dec
    return re.sub(r"&(?:#\d+|#x[0-9a-fA-F]+|[A-Za-z][A-Za-z0-9]+);", repl, s)


def resolve_nlab_href(
    href: str,
    label: str,
    link_index: tuple[dict[str, str], dict[str, str]],
    current_id: str,
    emitted_links: list[tuple[str, str]],
) -> str:
    """Resolve nLab show URLs or relative `+`-separated page links into `[[@self/id|label]]`."""
    h = href.strip()
    if not h:
        return label
    # Local in-page anchor `#Foo` -> render clean text (target IDs are stripped from headings)
    if h.startswith("#"):
        return label
    # Full nLab URL: https://ncatlab.org/nlab/show/Page+Name#Anchor
    m_nlab = re.match(r"^https?://(?:www\.)?ncatlab\.org/nlab/show/([^#?]+)", h, flags=re.I)
    if m_nlab:
        page_raw = m_nlab.group(1).replace("+", " ")
        page_raw = re.sub(r"%([0-9a-fA-F]{2})", lambda mm: chr(int(mm.group(1), 16)), page_raw)
        dest_id = lookup_nlab_target(page_raw, link_index)
        if dest_id and dest_id != current_id:
            clean_lbl = (label or page_raw).replace("]]", "").replace("|", "/").strip()
            emitted_links.append((dest_id, clean_lbl[:80]))
            return f"[[@self/{dest_id}|{clean_lbl}]]"
        safe_url = h.replace("(", "%28").replace(")", "%29")
        return f"[{label}]({safe_url})"
    # External URL
    if h.startswith(("http://", "https://", "mailto:")):
        safe_url = h.replace("(", "%28").replace(")", "%29")
        return f"[{label}]({safe_url})"
    # Relative nLab file URL
    if h.startswith("/nlab/files/"):
        safe_url = f"https://ncatlab.org{h}".replace("(", "%28").replace(")", "%29")
        return f"[{label}]({safe_url})"
    # Relative nLab page link: `category+theory#References` or `monad#Relation`
    base_page = h.split("#", 1)[0].strip()
    if base_page and "/" not in base_page and not base_page.startswith("."):
        page_name = base_page.replace("+", " ").replace("%20", " ")
        dest_id = lookup_nlab_target(page_name, link_index)
        if dest_id and dest_id != current_id:
            clean_lbl = (label or page_name).replace("]]", "").replace("|", "/").strip()
            emitted_links.append((dest_id, clean_lbl[:80]))
            return f"[[@self/{dest_id}|{clean_lbl}]]"
        safe_url = f"https://ncatlab.org/nlab/show/{h}".replace("(", "%28").replace(")", "%29")
        return f"[{label}]({safe_url})"
    return label


def clean_prose_segment(
    prose: str,
    anchors: dict[str, str],
    link_index: tuple[dict[str, str], dict[str, str]],
    current_id: str,
    emitted_links: list[tuple[str, str]],
) -> str:
    s = prose

    # Remove redirects, trailing categories, TOC boilerplate, and \tableofcontents
    s = REDIRECT_RE.sub("", s)
    s = CATEGORY_RE.sub("", s)

    # HTML tables -> Markdown tables BEFORE expanding [[!include ...]] so pipe escaping never corrupts [[@self/id|lbl]]
    if "<table" in s.lower():
        s = convert_html_tables(s)

    # Convert non-sidebar [[!include Page]] into @self link (or upstream link) instead of silent deletion
    def repl_include(m: re.Match[str]) -> str:
        raw_inc = re.sub(r"^\s*\[\[!include\s+|\s*\]\]\s*$", "", m.group(0), flags=re.I).strip()
        if not raw_inc or raw_inc.lower().endswith((" - contents", " - sidebar")):
            return ""
        dest_id = lookup_nlab_target(raw_inc, link_index)
        if dest_id and dest_id != current_id:
            emitted_links.append((dest_id, raw_inc[:80]))
            return f"\n\n*(Included section: [[@self/{dest_id}|{raw_inc}]])*\n\n"
        url = f"https://ncatlab.org/nlab/show/{quote_plus(raw_inc)}"
        return f"\n\n*(Included section on nLab: [{raw_inc}]({url}))*\n\n"

    s = INCLUDE_RE.sub(repl_include, s)
    s = re.sub(r"^\s*#+\s*[Cc]ontents\s*#*\s*$", "", s, flags=re.M)
    s = re.sub(r"^\s*\*\s*table of contents\s*$", "", s, flags=re.M | re.I)
    s = re.sub(r"^\s*\{:\s*toc\s*\}\s*$", "", s, flags=re.M | re.I)
    s = s.replace(r"\tableofcontents", "")
    s = s.replace(r"\linebreak", "\n\n")

    # Convert HTML <a href="...">label</a> -> @self or Markdown link
    def repl_a(m: re.Match[str]) -> str:
        href = m.group(1).strip()
        label = re.sub(r"<[^>]+>", "", m.group(2)).strip() or href
        return resolve_nlab_href(href, label, link_index, current_id, emitted_links)

    s = re.sub(
        r"""<a\b[^>]*href\s*=\s*["']([^"']+)["'][^>]*>([\s\S]*?)</a>""",
        repl_a,
        s,
        flags=re.I,
    )
    # Strip malformed/unclosed `<a href=...` fragments from broken wiki HTML
    s = re.sub(r"<a\b[^\n>]*", "", s, flags=re.I)

    # Convert <img src="..."> into concise upstream image links so captions never dangle
    def repl_img(m: re.Match[str]) -> str:
        tag = m.group(0)
        sm = re.search(r"""src\s*=\s*["']([^"']+)["']""", tag, flags=re.I)
        if not sm:
            return ""
        src = sm.group(1).strip()
        if src.startswith("/"):
            src = f"https://ncatlab.org{src}"
        if not src.startswith(("http://", "https://")):
            return ""
        am = re.search(r"""alt\s*=\s*["']([^"']+)["']""", tag, flags=re.I)
        fname = (am.group(1).strip() if am and am.group(1).strip() else src.rsplit("/", 1)[-1])
        safe_src = src.replace("(", "%28").replace(")", "%29")
        return f" *(Image on nLab: [{fname}]({safe_src}))* "

    s = re.sub(r"<img\b[^>]*>", repl_img, s, flags=re.I)
    s = re.sub(r"<br\s*/?>", "\n", s, flags=re.I)
    s = re.sub(r"</?(?:em|i)\b[^>]*>", "*", s, flags=re.I)
    s = re.sub(r"</?(?:strong|b)\b[^>]*>", "**", s, flags=re.I)
    s = re.sub(r"</?code\b[^>]*>", "`", s, flags=re.I)
    s = re.sub(
        r"</?(?:div|span|center|p|small|big|font|sup|sub|u|blockquote|ul|ol|li|hr|details|summary|cite|math|semantics|mrow|mi|mo|mn|msup|msub|msubsup|mfrac|mtext|annotation|tr|td|th|thead|tbody|table|a)\b[^>]*>",
        "",
        s,
        flags=re.I,
    )

    # Avoid `[[text](url)]` wiki-link collision when &lbrack; wraps a Markdown link
    s = s.replace("&lbrack;[", "([").replace("]&rbrack;", "])")
    s = s.replace("&lbrack;", "[").replace("&rbrack;", "]")
    s = s.replace(r"\[", "[").replace(r"\]", "]")
    s = s.replace(r"\'", "'")
    s = safe_unescape_prose(s)

    # Strip inline Maruku IALs: `{: ...}` and `{#Anchor}` (including non-ASCII/apostrophe anchors)
    s = re.sub(r"^\s*\{[#:]\s*[^}\n]+\}\s*$", "", s, flags=re.M)
    s = re.sub(r"\{:\s*[^}\n]+\}", "", s)
    s = re.sub(r"\{#[^}\s]+\}", "", s)

    # Fix ATX headings without space (`###Title###` -> `### Title`) and trailing hashes (horizontal ws ONLY!)
    s = re.sub(
        r"^(#{1,6})([^\s#][^\n]*?)[ \t]*#*[ \t]*$",
        lambda m: f"{m.group(1)} {m.group(2).strip()}",
        s,
        flags=re.M,
    )
    s = re.sub(
        r"^(#{1,6}[ \t]+[^\n]*?)[ \t]+#+[ \t]*$",
        lambda m: m.group(1).rstrip(),
        s,
        flags=re.M,
    )

    # Close nLab's unclosed `**(subtitle)` bold lines so asterisks never leak into prose
    s = re.sub(
        r"^(\s*)\*\*(\([^*\n]+\))\s*$",
        r"\1**\2**",
        s,
        flags=re.M,
    )
    # Resolve \ref{...}, \eqref{...}, and nLab `(eq:Label)` references without noun stutter
    noun_ref_re = re.compile(
        r"\b(Def\.|Definition|Prop\.|Proposition|Thm\.|Theorem|Lem\.|Lemma|Rem\.|Remark|Ex\.|Example|Cor\.|Corollary)[ \t]*\\(eq)?ref\{([^}]*)\}",
        flags=re.I,
    )

    def repl_noun_ref(m: re.Match[str]) -> str:
        noun = m.group(1)
        key = m.group(3).strip()
        if not key:
            return noun
        resolved = anchors.get(key)
        if resolved:
            # Extract trailing number if resolved is `Definition 1` -> `Def. 1`
            num_m = re.search(r"(\d+)\s*$", resolved)
            if num_m:
                return f"{noun} {num_m.group(1)}"
            return resolved
        pretty = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", key)
        pretty = re.sub(r"([A-Za-z])(\d)", r"\1 \2", pretty).replace("_", " ").replace("-", " ")
        return f"{noun} ({pretty})"

    s = noun_ref_re.sub(repl_noun_ref, s)

    def repl_ref(m: re.Match[str]) -> str:
        is_eq = m.group(1) == "eq"
        key = m.group(2).strip()
        if not key:
            return ""
        resolved = anchors.get(key)
        if resolved:
            return f"({resolved})" if is_eq else resolved
        pretty = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", key)
        pretty = re.sub(r"([A-Za-z])(\d)", r"\1 \2", pretty).replace("_", " ").replace("-", " ")
        return f"({pretty})" if is_eq else pretty

    s = re.sub(r"\\(eq)?ref\{([^}]*)\}", repl_ref, s)
    # Resolve nLab `(eq:Label)` prose references against numbered equation anchors
    def repl_eq_paren(m: re.Match[str]) -> str:
        key = m.group(1).strip()
        resolved = anchors.get(key) or anchors.get(f"eq:{key}")
        if resolved:
            return f"({resolved})"
        return m.group(0)

    s = re.sub(r"\(eq:([A-Za-z0-9_.:-]+)\)", repl_eq_paren, s)
    s = re.sub(r"\\label\{[^}]*\}", "", s)
    s = re.sub(r"\\cite(?:\[[^\]]*\])?\{([^}]+)\}", r"[\1]", s)

    # Lower raw TeX prose formatting commands cleanly
    for cmd, wrap in (("emph", "*"), ("textit", "*"), ("textbf", "**")):
        if "\\" + cmd + "{" in s:
            s = re.sub(rf"\\{cmd}\{{([^{{}}]+)\}}", rf"{wrap}\1{wrap}", s)
    s = re.sub(r"\{\\it\s+([^{}]+)\}", r"*\1*", s)
    s = re.sub(r"\{\\bf\s+([^{}]+)\}", r"**\1**", s)
    s = re.sub(r"\\footnote\{([^{}]+)\}", r" (\1)", s)
    s = re.sub(r"\\(?:begin|end)\{(?:itemize|enumerate)\}", "\n", s)

    # Resolve nLab [[target|label]] and [[target]] wiki-links (including :pic and :file)
    def repl_wikilink(m: re.Match[str]) -> str:
        raw = m.group(1).strip()
        if not raw or raw.startswith("!") or raw.startswith("@self/"):
            return m.group(0) if raw.startswith("@self/") else ""
        if "|" in raw:
            target, label = raw.split("|", 1)
            target = target.strip()
            label = label.strip()
        else:
            target = raw
            label = raw
        if target.endswith(":pic"):
            fname = target[:-4].strip()
            url = f"https://ncatlab.org/nlab/files/{quote_plus(fname)}"
            return f"*(Diagram on nLab: [{fname}]({url}))*"
        if target.endswith(":file"):
            fname = target[:-5].strip()
            url = f"https://ncatlab.org/nlab/files/{quote_plus(fname)}"
            shown = label[:-5].strip() if label.endswith(":file") else (label or fname)
            return f"[{shown}]({url})"
        # Strip #section anchor from target
        base_target = target.split("#", 1)[0].strip()
        if not base_target:
            return label or target
        # Interwiki links like [[schreiber:Page|label]] or [[wikipedia:Page|label]]
        if ":" in base_target and not base_target.startswith("http"):
            prefix, rest = base_target.split(":", 1)
            if prefix.lower() == "wikipedia":
                url = f"https://en.wikipedia.org/wiki/{quote_plus(rest.strip())}"
                return f"[{label or rest.strip()}]({url})"
            if re.fullmatch(r"[a-zA-Z0-9_-]{2,24}", prefix):
                url = f"https://ncatlab.org/{prefix}/show/{quote_plus(rest.strip())}"
                return f"[{label or rest.strip()}]({url})"
        dest_id = lookup_nlab_target(base_target, link_index)
        if dest_id and dest_id != current_id:
            clean_lbl = (label or base_target).replace("]]", "").replace("|", "/").strip()
            if clean_lbl:
                emitted_links.append((dest_id, clean_lbl[:80]))
                return f"[[@self/{dest_id}|{clean_lbl}]]"
            emitted_links.append((dest_id, base_target[:80]))
            return f"[[@self/{dest_id}]]"
        return label or base_target

    s = re.sub(r"\[\[([^\[\]\n]+)\]\]", repl_wikilink, s)

    # Rewrite relative nLab Markdown links `[text](page+name#anchor)` and strip dead `#Anchor` links
    def repl_md_link(m: re.Match[str]) -> str:
        lbl = m.group(1)
        href = m.group(2)
        return resolve_nlab_href(href, lbl, link_index, current_id, emitted_links)

    s = re.sub(r"\[([^\[\]\n]+)\]\(([^)\s]+)\)", repl_md_link, s)
    return s


def process_text_mode_aware(
    text: str,
    anchors: dict[str, str],
    link_index: tuple[dict[str, str], dict[str, str]],
    current_id: str,
    emitted_links: list[tuple[str, str]],
) -> str:
    """Split text into fenced code blocks, math spans (`$$...$$` / `$...$`), and prose so
    math transformations never touch prose and prose cleanups never corrupt math.
    """
    # Step 1: Split out fenced code blocks (including ```tikzcd and ```xymatrix)
    parts: list[tuple[str, str]] = []
    fence_re = re.compile(r"(^```[^\n]*\n[\s\S]*?^```\s*$)", re.M)
    pos = 0
    for fm in fence_re.finditer(text):
        if fm.start() > pos:
            parts.append(("text", text[pos : fm.start()]))
        parts.append(("fence", fm.group(1)))
        pos = fm.end()
    if pos < len(text):
        parts.append(("text", text[pos:]))

    # Pre-scan display-equation \label{...} in document order so forward (eq:...) and \eqref work
    eq_counter = [0]
    for lm in re.finditer(r"\\label\{([^}]+)\}", text):
        lk = lm.group(1).strip()
        if lk and lk not in anchors:
            eq_counter[0] += 1
            anchors[lk] = str(eq_counter[0])
    eq_counter = [0]

    out_chunks: list[str] = []
    for kind, chunk in parts:
        if kind == "fence":
            out_chunks.append(chunk)
            continue
        # Step 2: Scan chunk for prose vs math spans (skipping `$` inside `[[...|...]]` links)
        n = len(chunk)
        i = 0
        prose_start = 0
        sub_out: list[str] = []
        while i < n:
            # Keep [[...]] wiki-links intact inside prose (even if label has `$...$`)
            if chunk[i : i + 2] == "[[":
                end_wl = chunk.find("]]", i + 2)
                if end_wl != -1 and "\n" not in chunk[i:end_wl]:
                    i = end_wl + 2
                    continue
            if chunk[i] == "\\" and i + 1 < n and chunk[i + 1] == "$":
                i += 2
                continue
            if chunk[i] == "$":
                is_disp = i + 1 < n and chunk[i + 1] == "$"
                dlen = 2 if is_disp else 1
                j = i + dlen
                found = -1
                while j < n:
                    if chunk[j] == "\\" and j + 1 < n:
                        j += 2
                        continue
                    if is_disp:
                        # Never let $$ swallow a markdown section heading `## ...`
                        if chunk[j] == "\n" and chunk[j + 1 : j + 4] == "## ":
                            break
                        if j + 1 < n and chunk[j] == "$" and chunk[j + 1] == "$":
                            found = j
                            break
                        # Catch single-line `$$...$` typo (e.g. `$$x = y.$ For more...`)
                        if chunk[j] == "$" and (j + 1 >= n or chunk[j + 1] != "$") and "\n" not in chunk[i + 2 : j]:
                            break
                    else:
                        if chunk[j] == "\n" and j + 1 < n and chunk[j + 1] == "\n":
                            break
                        if chunk[j] == "$":
                            found = j
                            break
                    j += 1
                if found != -1:
                    if i > prose_start:
                        sub_out.append(
                            clean_prose_segment(
                                chunk[prose_start:i], anchors, link_index, current_id, emitted_links
                            )
                        )
                    raw_inner = chunk[i + dlen : found]
                    inner_math = clean_math_span(raw_inner, anchors, eq_counter, is_disp)
                    if is_disp:
                        sub_out.append(f"\n$$\n{inner_math}\n$$\n")
                    else:
                        # Move leading/trailing spaces OUTSIDE inline `$...$` so Pandoc/markdown.rs closes math cleanly
                        if re.fullmatch(r"(?:\\[ ,;!:]|\s)*", inner_math):
                            sub_out.append(" ")
                        else:
                            lead_sp = " " if raw_inner[:1].isspace() else ""
                            trail_sp = " " if raw_inner[-1:].isspace() else ""
                            trimmed = inner_math.strip()
                            if trimmed.endswith("\\") and not trimmed.endswith("\\\\"):
                                trimmed = trimmed[:-1].rstrip()
                            if trimmed:
                                sub_out.append(f"{lead_sp}${trimmed}${trail_sp}")
                            else:
                                sub_out.append(lead_sp or trail_sp)
                    i = found + dlen
                    prose_start = i
                    continue
                # Handle nLab typo `$$...$` (opened with $$, closed with single $ in same paragraph)
                if is_disp:
                    k = i + 2
                    single_end = -1
                    while k < n:
                        if chunk[k] == "\\" and k + 1 < n:
                            k += 2
                            continue
                        if chunk[k] == "\n" and k + 1 < n and chunk[k + 1] == "\n":
                            break
                        if chunk[k] == "$":
                            single_end = k
                            break
                        k += 1
                    if single_end != -1:
                        if i > prose_start:
                            sub_out.append(
                                clean_prose_segment(
                                    chunk[prose_start:i], anchors, link_index, current_id, emitted_links
                                )
                            )
                        inner_math = clean_math_span(chunk[i + 2 : single_end], anchors, eq_counter, False)
                        trimmed = inner_math.strip()
                        if trimmed:
                            sub_out.append(f"${trimmed}$")
                        i = single_end + 1
                        prose_start = i
                        continue
                # Unclosed stray `$` or `$$`: escape so KaTeX/lint stay balanced
                if i > prose_start:
                    sub_out.append(
                        clean_prose_segment(
                            chunk[prose_start:i], anchors, link_index, current_id, emitted_links
                        )
                    )
                sub_out.append(r"\$\$" if is_disp else r"\$")
                i += dlen
                prose_start = i
                continue
            i += 1
        if prose_start < n:
            sub_out.append(
                clean_prose_segment(
                    chunk[prose_start:n], anchors, link_index, current_id, emitted_links
                )
            )
        out_chunks.append("".join(sub_out))

    res = "".join(out_chunks)
    # Collapse excessive blank lines
    res = re.sub(r"\n{3,}", "\n\n", res).strip()
    return res


def split_entry_sections(cleaned_md: str) -> tuple[str, str, str]:
    """Split a cleaned nLab entry into `(statement, body_prose, notes_refs)`."""
    # Split on level-2 headings `## ...` outside fenced code blocks
    sections: list[tuple[str, str]] = []
    cur_head = ""
    cur_lines: list[str] = []
    in_fence = False
    for line in cleaned_md.splitlines():
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            cur_lines.append(line)
            continue
        if not in_fence:
            hm = re.match(r"^##\s+(.+?)\s*$", line)
            if hm:
                sections.append((cur_head, "\n".join(cur_lines).strip()))
                cur_head = hm.group(1).strip()
                cur_lines = []
                continue
        cur_lines.append(line)
    sections.append((cur_head, "\n".join(cur_lines).strip()))

    statement_parts: list[str] = []
    body_parts: list[str] = []
    notes_parts: list[str] = []

    for head, body in sections:
        if not body:
            continue
        hlow = head.lower().strip()
        if not head:
            # Strip redundant single `# PageTitle` banner lines from opening intro
            non_h1 = [ln for ln in body.splitlines() if not re.match(r"^#\s+[^#]", ln.strip())]
            cleaned_intro = "\n".join(non_h1).strip()
            if cleaned_intro:
                statement_parts.append(cleaned_intro)
        elif hlow in {"idea", "overview", "summary", "introduction"} and (
            not statement_parts
            or sum(len(p) for p in statement_parts) < 350
        ):
            statement_parts.append(body)
        elif hlow in NOTES_SECTION_HEADS:
            notes_parts.append(f"## {head}\n\n{body}")
        else:
            body_parts.append(f"## {head}\n\n{body}")

    if not statement_parts and body_parts:
        # Promote first body section to statement so every item has a real summary
        first = body_parts.pop(0)
        statement_parts.append(first)
    elif not statement_parts and notes_parts:
        statement_parts.append(notes_parts.pop(0))

    stmt = "\n\n".join(statement_parts).strip()
    body_prose = "\n\n".join(body_parts).strip()
    notes_refs = "\n\n".join(notes_parts).strip()

    # Keep statement scannable for huge (>4 KB) intro walls,
    # never splitting inside a `$$...$$` math block or fenced code block.
    if len(stmt) > 4096:
        paras = stmt.split("\n\n")
        kept: list[str] = []
        moved: list[str] = []
        acc = 0
        in_disp_math = False
        in_code_fence = False
        for p in paras:
            if not moved and (
                not kept or in_disp_math or in_code_fence or acc + len(p) <= 3200
            ):
                kept.append(p)
                acc += len(p)
                if p.count("```") % 2 == 1:
                    in_code_fence = not in_code_fence
                if not in_code_fence and p.count("$$") % 2 == 1:
                    in_disp_math = not in_disp_math
            else:
                moved.append(p)
        if moved:
            stmt = "\n\n".join(kept).strip()
            moved_txt = "### Overview (continued)\n\n" + "\n\n".join(moved).strip()
            body_prose = f"{moved_txt}\n\n{body_prose}".strip() if body_prose else moved_txt

    return stmt, body_prose, notes_refs


BIDI_CONTROL_RE = re.compile(r"[\u200e\u200f\u202a-\u202e\u2066-\u2069\ufeff]")


def convert_page(
    pg: RawPage, link_index: tuple[dict[str, str], dict[str, str]]
) -> tuple[dict, list[tuple[str, str]]]:
    anchors: dict[str, str] = {}
    emitted_links: list[tuple[str, str]] = []

    txt = BIDI_CONTROL_RE.sub("", pg.raw_text.replace("\r\n", "\n"))
    # Strip leading/trailing horizontal spacer lines `***` + `$\,$`
    txt = re.sub(r"^\s*\$\s*\\,\s*\$\s*$", "", txt, flags=re.M)
    txt = strip_maruku_and_lower_theorem_blocks(txt, anchors)
    txt = extract_and_fence_diagrams(txt)
    txt = classify_backslash_brackets(txt)
    cleaned = process_text_mode_aware(txt, anchors, link_index, pg.item_id, emitted_links)

    stmt, body_prose, notes_refs = split_entry_sections(cleaned)
    if not stmt:
        stmt = f"nLab entry: {pg.title}."

    # Deduplicate aliases (keep redirects + clean variants, capped cleanly)
    aliases: list[str] = []
    seen_al: set[str] = {pg.title.lower()}
    for r in pg.redirects:
        rl = r.strip()
        if rl and rl.lower() not in seen_al:
            seen_al.add(rl.lower())
            aliases.append(rl)

    # Deduplicate outgoing links
    dedup_links: list[tuple[str, str]] = []
    seen_dest: set[str] = set()
    for dest_id, anchor in emitted_links:
        if dest_id not in seen_dest:
            seen_dest.add(dest_id)
            dedup_links.append((dest_id, anchor))

    item_rec = {
        "record": "item",
        "id": pg.item_id,
        "slug": pg.item_id,
        "kind": "entry",
        "title": pg.title,
        "statement": stmt,
        "proof": body_prose,
        "notes": notes_refs,
        "scope_id": "root",
        "locator": f"nLab · {pg.chapter}",
        "aliases": aliases[:40],
        "state": "corpus",
    }
    return item_rec, dedup_links


def main() -> None:
    ap = argparse.ArgumentParser(description="Convert nLab checkout into autocrank spool JSONL")
    ap.add_argument("nlab_dir", type=Path, help="Path to local ncatlab/nlab-content checkout")
    ap.add_argument("--name", default="nlab", help="Spool pack name (default: nlab)")
    ap.add_argument(
        "--include-people",
        action="store_true",
        help="Include category: people biography pages (excluded by default)",
    )
    ap.add_argument("--limit", type=int, default=None, help="Optional page cap for fast testing")
    args = ap.parse_args()

    version, built_at = detect_git_version(args.nlab_dir)
    pages = load_pages(args.nlab_dir, include_people=args.include_people, limit=args.limit)
    link_index = build_link_index(pages)

    out = sys.stdout
    manifest = {
        "record": "manifest",
        "name": args.name,
        "kind": "corpus",
        "version": version,
        "built_at": built_at,
        "cite_key": "nlab",
        "citation": "nLab authors, nLab",
        "url_template": "https://ncatlab.org/nlab/show/{title_url}",
        "locator_template": "nLab · {title}",
    }
    out.write(json.dumps(manifest, ensure_ascii=False) + "\n")

    scope = {
        "record": "scope",
        "scope_id": "root",
        "standing_assumptions": (
            "Community-edited reference wiki for mathematics, physics, and philosophy "
            "from the point of view of higher category theory and homotopy type theory. "
            "Conventions vary by entry; check each page's Definition section before citing."
        ),
        "defaults": {},
        "symbols": [
            {"stem": st, "tex": tx, "typst": ty, "definition": df}
            for st, tx, ty, df in NLAB_SYMBOLS
        ],
    }
    out.write(json.dumps(scope, ensure_ascii=False) + "\n")

    all_links: list[tuple[str, str, str]] = []
    for pg in pages:
        item_rec, links = convert_page(pg, link_index)
        out.write(json.dumps(item_rec, ensure_ascii=False) + "\n")
        for dest_id, anchor in links:
            all_links.append((pg.item_id, dest_id, anchor))

    for from_id, to_id, anchor in all_links:
        link_rec = {
            "record": "link",
            "from_id": from_id,
            "to_id": to_id,
            "relation": "wiki_link",
            "anchor_text": anchor,
        }
        out.write(json.dumps(link_rec, ensure_ascii=False) + "\n")

    sys.stderr.write(
        f"convert-nlab-spool: emitted {len(pages)} entries and {len(all_links)} internal links\n"
    )


if __name__ == "__main__":
    main()
