#!/usr/bin/env python3
"""Convert a local checkout of the Stacks Project (https://github.com/stacks/stacks-project)
into autocrank's JSONL spool interchange format.

Uses a mode-aware TeX lexer (Prose vs InlineMath vs DisplayMath vs Diagram vs Footnote) so
math-mode macros (such as ``\\etale``), nested prose formatting, footnotes, cross-references,
and ``\\xymatrix`` commutative diagrams lower cleanly without leaking raw TeX.

Usage:
    python3 scripts/convert-stacks-spool.py /path/to/stacks-project \\
        | autocrank spool import - -o stacks.spool
    autocrank spool lint stacks.spool --strict
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ENV_NAMES = (
    "theorem",
    "proposition",
    "lemma",
    "definition",
    "example",
    "remark",
    "remarks",
    "situation",
    "exercise",
)

# Curated KaTeX-safe preamble macros extracted from Stacks Project preamble.tex.
# Includes \etale and \proetale so math-mode subscripts like S_\etale render cleanly in KaTeX.
STACKS_SYMBOLS = [
    ("Spec", r"\mathop{\mathrm{Spec}}", "Spec", "Prime spectrum of a commutative ring"),
    ("Hom", r"\mathop{\mathrm{Hom}}\nolimits", "Hom", "Set or group of morphisms"),
    ("Ext", r"\mathop{\mathrm{Ext}}\nolimits", "Ext", "Ext groups"),
    ("SheafHom", r"\mathop{\mathcal{H}\!\mathit{om}}\nolimits", "cal(H)om", "Internal sheaf Hom"),
    ("SheafExt", r"\mathop{\mathcal{E}\!\mathit{xt}}\nolimits", "cal(E)xt", "Sheaf Ext"),
    ("Sch", r"\mathit{Sch}", "Sch", "Category of schemes"),
    ("Mor", r"\mathop{\mathrm{Mor}}\nolimits", "Mor", "Set of morphisms"),
    ("Ob", r"\mathop{\mathrm{Ob}}\nolimits", "Ob", "Objects of a category"),
    ("Sh", r"\mathop{\mathit{Sh}}\nolimits", "Sh", "Category of sheaves"),
    ("NL", r"\mathop{N\!L}\nolimits", "NL", "Naive cotangent complex"),
    ("CH", r"\mathop{\mathrm{CH}}\nolimits", "CH", "Chow group"),
    ("QCoh", r"\mathit{QCoh}", "QCoh", "Quasi-coherent modules"),
    ("Ker", r"\mathop{\mathrm{Ker}}", "Ker", "Kernel"),
    ("Im", r"\mathop{\mathrm{Im}}", "Im", "Image"),
    ("Coker", r"\mathop{\mathrm{Coker}}", "Coker", "Cokernel"),
    ("Coim", r"\mathop{\mathrm{Coim}}", "Coim", "Coimage"),
    ("Pic", r"\mathop{\mathrm{Pic}}\nolimits", "Pic", "Picard group"),
    ("Picardstack", r"\mathcal{P}\!\mathit{ic}", "cal(P)ic", "Picard stack"),
    ("Picardfunctor", r"\mathrm{Pic}", "Pic", "Picard functor"),
    ("QCohstack", r"\mathcal{QC}\!\mathit{oh}", "cal(QC)oh", "Stack of quasi-coherent modules"),
    ("Cohstack", r"\mathcal{C}\!\mathit{oh}", "cal(C)oh", "Stack of coherent modules"),
    ("Spacesstack", r"\mathcal{S}\!\mathit{paces}", "cal(S)paces", "Stack of algebraic spaces"),
    ("Quotfunctor", r"\mathrm{Quot}", "Quot", "Quot functor"),
    ("Hilbfunctor", r"\mathrm{Hilb}", "Hilb", "Hilbert functor"),
    ("Curvesstack", r"\mathcal{C}\!\mathit{urves}", "cal(C)urves", "Stack of curves"),
    ("Polarizedstack", r"\mathcal{P}\!\mathit{olarized}", "cal(P)olarized", "Stack of polarized schemes"),
    ("Complexesstack", r"\mathcal{C}\!\mathit{omplexes}", "cal(C)omplexes", "Stack of complexes"),
    ("Deformationcategory", r"\mathcal{D}\!\mathit{ef}", "cal(D)ef", "Deformation category"),
    ("etale", r"\mathrm{\acute{e}tale}", "etale", "Étale topology or site subscript"),
    ("proetale", r"\mathrm{pro\text{-}\acute{e}tale}", "pro-etale", "Pro-étale topology or site subscript"),
    ("colim", r"\mathop{\mathrm{colim}}", "colim", "Colimit"),
]

BLOCK_START_RE = re.compile(
    r"\\begin\{(?P<env>" + "|".join(ENV_NAMES) + r")\}(?:\[(?P<title>[^\]]*)\])?"
    r"|(?P<sec_cmd>\\section\{)"
)
LABEL_RE = re.compile(r"\\label\{([^}]+)\}")
REF_RE = re.compile(r"\\(?:eq)?ref\{([^}]+)\}")
STRIP_ENV_RE = re.compile(
    r"\\begin\{(reference|history|slogan)\}(.*?)\\end\{\1\}", re.DOTALL
)
REF_NOUN_FOLD_RE = re.compile(
    r"\b(Lemma|Theorem|Proposition|Definition|Remark|Remarks|Example|Situation|Section|Equation|Exercise)"
    r"\s+\[\[@self/([A-Za-z0-9_-]+)\|Tag \2\]\]"
)
DISPLAY_ENV_OPEN_RE = re.compile(
    r"\\begin\{(equation|align|eqnarray|gather|multline)(\*?)\}"
)
UNBRACED_ACCENT_SCRIPT_RE = re.compile(r"([_^])([^\x00-\x7f])")


def strip_tex_comments(text: str) -> str:
    out = []
    for line in text.splitlines():
        m = re.search(r"(?<!\\)%", line)
        if m:
            line = line[: m.start()]
        out.append(line)
    return "\n".join(out)


def load_tags(root: Path) -> dict[str, str]:
    """Return mapping full_label -> 4-char tag."""
    mapping: dict[str, str] = {}
    tags_file = root / "tags" / "tags"
    if not tags_file.is_file():
        raise FileNotFoundError(f"missing {tags_file}")
    for raw in tags_file.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "," not in line:
            continue
        tag, full_label = line.split(",", 1)
        mapping[full_label.strip()] = tag.strip()
    return mapping


def load_chapters(root: Path) -> list[tuple[str, str]]:
    """Return ordered (chapter_slug, chapter_title) pairs from chapters.tex."""
    ch_file = root / "chapters.tex"
    chapters: list[tuple[str, str]] = []
    seen: set[str] = set()
    if ch_file.is_file():
        txt = ch_file.read_text(encoding="utf-8", errors="replace")
        for m in re.finditer(r"\\hyperref\[([a-z0-9-]+)-section-phantom\]\{([^}]+)\}", txt):
            slug = m.group(1)
            title = clean_inline_tex(m.group(2))
            if (root / f"{slug}.tex").is_file() and slug not in seen:
                seen.add(slug)
                chapters.append((slug, title))
    return chapters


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
        date = iso[:10]
        return f"{date}-{sha}", iso
    except Exception:
        return "0.1.0", "1970-01-01T00:00:00Z"


def clean_inline_tex(
    s: str,
    chapter: str = "",
    label_to_tag: dict[str, str] | None = None,
) -> str:
    for src_seq, dst_ch in (
        (r"{\v C}", "Č"),
        (r"\v{C}", "Č"),
        (r"{\v c}", "č"),
        (r"\v{c}", "č"),
        (r"{\v s}", "š"),
        (r"\v{s}", "š"),
        (r"{\'e}", "é"),
        (r"\'e", "é"),
        (r"{\'E}", "É"),
        (r"\'E", "É"),
        (r"{\`e}", "è"),
        (r"\`e", "è"),
        (r"{\^e}", "ê"),
        (r"\^e", "ê"),
        (r"{\`a}", "à"),
        (r"\`a", "à"),
        (r"{\"o}", "ö"),
        (r"\"o", "ö"),
        (r"{\"u}", "ü"),
        (r"\"u", "ü"),
        (r"{\"a}", "ä"),
        (r"\"a", "ä"),
        (r"\'o", "ó"),
        (r"\'a", "á"),
        (r"\c{c}", "ç"),
        (r"{\o}", "ø"),
        (r"{\l}", "ł"),
    ):
        s = s.replace(src_seq, dst_ch)
    s = re.sub(r"\\proetale\b", "pro-étale", s)
    s = re.sub(r"\\etale\b", "étale", s)
    s = s.replace("``", '"').replace("''", '"').replace("~", " ")
    s = re.sub(r"\\ ", " ", s)
    if label_to_tag is not None:
        def _repl_ref(m: re.Match[str]) -> str:
            lbl = m.group(1).strip()
            tag = resolve_label(chapter, lbl, label_to_tag)
            return f"Tag {tag}" if tag else lbl

        s = re.sub(r"\\(?:eq)?ref\{([^}]+)\}", _repl_ref, s)
    s = re.sub(r"\\emph\{([^{}]*)\}", r"*\1*", s)
    s = re.sub(r"\\textit\{([^{}]*)\}", r"*\1*", s)
    s = re.sub(r"\\textbf\{([^{}]*)\}", r"**\1**", s)
    s = re.sub(r"\\text\{([^{}]*)\}", r"\1", s)
    s = re.sub(r"\\url\{([^{}]*)\}", r"\1", s)
    s = re.sub(r"\s+", " ", s)
    return s.strip()


def resolve_label(chapter: str, raw_label: str, label_to_tag: dict[str, str]) -> str | None:
    lbl = raw_label.strip()
    if lbl in label_to_tag:
        return label_to_tag[lbl]
    prefixed = f"{chapter}-{lbl}"
    return label_to_tag.get(prefixed)


def find_balanced_brace(s: str, open_idx: int) -> int:
    depth = 0
    i = open_idx
    n = len(s)
    while i < n:
        ch = s[i]
        if ch == "\\" and i + 1 < n:
            i += 2
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return n - 1


def extract_xymatrix_diagrams(text: str) -> tuple[str, list[str]]:
    """Extract all \\xymatrix{...} blocks (unwrapping enclosing \\vcenter, $$, \\[, equation*)
    into placeholders so math/prose passes never nest code fences inside math delimiters."""
    diagrams: list[str] = []
    out: list[str] = []
    pos = 0
    n = len(text)
    while pos < n:
        idx = text.find(r"\xymatrix", pos)
        if idx == -1:
            out.append(text[pos:])
            break
        # Locate opening brace of \xymatrix...{...}, skipping braced @-modifiers (@C={2em}, @*{[F]})
        brace = idx + len(r"\xymatrix")
        while brace < n:
            while brace < n and text[brace].isspace():
                brace += 1
            if brace >= n or text[brace] == "{":
                break
            if text[brace] == "@":
                brace += 1
                if brace >= n:
                    break
                if text[brace] == "{":
                    brace = find_balanced_brace(text, brace) + 1
                elif text[brace] in "([<":
                    close_ch = { "(": ")", "[": "]", "<": ">" }[text[brace]]
                    end_m = text.find(close_ch, brace + 1)
                    brace = end_m + 1 if end_m != -1 else brace + 1
                else:
                    brace += 1
                    if brace < n and text[brace] == "=":
                        brace += 1
                        if brace < n and text[brace] == "{":
                            brace = find_balanced_brace(text, brace) + 1
                        else:
                            while brace < n and not text[brace].isspace() and text[brace] not in "@{":
                                brace += 1
                    elif brace < n and text[brace] == "{":
                        brace = find_balanced_brace(text, brace) + 1
                continue
            if text[brace] == "\\" and brace + 1 < n:
                brace += 2
            else:
                brace += 1
        if brace >= n:
            out.append(text[pos:])
            break
        end_brace = find_balanced_brace(text, brace)
        diagram = text[idx : end_brace + 1].strip()
        start = idx
        end = end_brace + 1

        # Unwrap optional enclosing \vcenter{ ... }
        lead = text[pos:start]
        m_vc = re.search(r"\\vcenter\s*\{\s*$", lead)
        if m_vc:
            m_vc_close = re.match(r"\s*\}", text[end:])
            if m_vc_close:
                start = pos + m_vc.start()
                end += m_vc_close.end()
                lead = text[pos:start]

        # Unwrap optional enclosing $$, \[, \begin{equation*}, or \begin{equation}
        m_open = re.search(r"(\$\$|\\\[|\\begin\{equation\*?\})\s*$", lead)
        if m_open:
            opener = m_open.group(1)
            if opener == "$$":
                close_pat = r"\s*\$\$"
            elif opener == r"\[":
                close_pat = r"\s*\\\]"
            else:
                env_full = opener[len(r"\begin{") : -1]
                close_pat = r"\s*\\end\{" + re.escape(env_full) + r"\}"
            m_close = re.match(close_pat, text[end:])
            if m_close:
                start = pos + m_open.start()
                end += m_close.end()
                lead = text[pos:start]

        out.append(lead)
        sentinel = f"\x00XY{len(diagrams)}\x00"
        diagrams.append(diagram)
        out.append(sentinel)
        pos = end

    return "".join(out), diagrams


def sanitize_math_inner(
    inner: str,
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
) -> str:
    """Keep math-mode TeX intact while resolving rare \\ref inside math and bracing non-ASCII scripts."""
    def repl_math_ref(m: re.Match[str]) -> str:
        lbl = m.group(1)
        tag = resolve_label(chapter, lbl, label_to_tag)
        if tag:
            if tag in item_tags:
                refs_out.append((tag, f"Tag {tag}"))
            return rf"\text{{Tag {tag}}}"
        return rf"\text{{{lbl}}}"

    s = REF_RE.sub(repl_math_ref, inner)
    s = UNBRACED_ACCENT_SCRIPT_RE.sub(lambda m: f"{m.group(1)}{{\\text{{{m.group(2)}}}}}", s)
    return s


def lower_prose_segment(
    seg: str,
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
    footnotes: list[str],
) -> str:
    """Lower prose-only TeX into Markdown while preserving nested inline math inside footnotes and groups."""
    out: list[str] = []
    i = 0
    n = len(seg)
    while i < n:
        # Balanced {\it ...}, {\bf ...}, {\em ...}, {\rm ...}
        if seg[i] == "{":
            m_grp = re.match(r"\{\\(it|bf|em|sl|rm|sc)\b\s*", seg[i:])
            if m_grp:
                end_b = find_balanced_brace(seg, i)
                inner_raw = seg[i + m_grp.end() : end_b]
                inner_md = convert_mixed_body(inner_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
                cmd = m_grp.group(1)
                if cmd in ("it", "em", "sl"):
                    out.append(f"*{inner_md}*" if inner_md else "")
                elif cmd == "bf":
                    out.append(f"**{inner_md}**" if inner_md else "")
                else:
                    out.append(inner_md)
                i = end_b + 1
                continue

        if seg[i] == "\\":
            # Balanced \footnote{...}
            if seg.startswith(r"\footnote{", i):
                brace = i + len(r"\footnote")
                end_b = find_balanced_brace(seg, brace)
                fn_raw = seg[brace + 1 : end_b]
                fn_md = convert_mixed_body(fn_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
                fn_idx = len(footnotes) + 1
                footnotes.append(fn_md)
                out.append(f"[^{fn_idx}]")
                i = end_b + 1
                continue

            # Balanced \emph{...}, \textit{...}, \textbf{...}, \texttt{...}, \text{...}, \url{...}
            m_fmt = re.match(r"\\(emph|textit|textbf|texttt|text|textrm|url)\{", seg[i:])
            if m_fmt:
                cmd = m_fmt.group(1)
                brace = i + m_fmt.end() - 1
                end_b = find_balanced_brace(seg, brace)
                inner_raw = seg[brace + 1 : end_b]
                if cmd == "url":
                    out.append(inner_raw.strip())
                else:
                    inner_md = convert_mixed_body(inner_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
                    if cmd in ("emph", "textit"):
                        out.append(f"*{inner_md}*" if inner_md else "")
                    elif cmd == "textbf":
                        out.append(f"**{inner_md}**" if inner_md else "")
                    elif cmd == "texttt":
                        out.append(f"`{inner_md}`" if inner_md else "")
                    else:
                        out.append(inner_md)
                i = end_b + 1
                continue

            # \hyperref[label]{text}
            if seg.startswith(r"\hyperref[", i):
                close_br = seg.find("]", i + len(r"\hyperref["))
                if close_br != -1 and close_br + 1 < n and seg[close_br + 1] == "{":
                    lbl = seg[i + len(r"\hyperref[") : close_br]
                    end_b = find_balanced_brace(seg, close_br + 1)
                    anchor = clean_inline_tex(seg[close_br + 2 : end_b])
                    tag = resolve_label(chapter, lbl, label_to_tag)
                    if tag and tag in item_tags:
                        disp = anchor or f"Tag {tag}"
                        refs_out.append((tag, disp))
                        out.append(f"[[@self/{tag}|{disp}]]")
                    elif tag:
                        out.append(f"{anchor} (Tag {tag})" if anchor else f"Tag {tag}")
                    else:
                        out.append(anchor or lbl)
                    i = end_b + 1
                    continue

            # \ref{label} and \eqref{label}
            m_ref = re.match(r"\\(?:eq)?ref\{([^}]+)\}", seg[i:])
            if m_ref:
                lbl = m_ref.group(1)
                tag = resolve_label(chapter, lbl, label_to_tag)
                if tag and tag in item_tags:
                    refs_out.append((tag, f"Tag {tag}"))
                    out.append(f"[[@self/{tag}|Tag {tag}]]")
                elif tag:
                    out.append(f"Tag {tag}")
                else:
                    out.append(f"`{lbl}`")
                i += m_ref.end()
                continue

        out.append(seg[i])
        i += 1

    s = "".join(out)
    # Fold "Lemma [[@self/070S|Tag 070S]]" -> "[[@self/070S|Lemma 070S]]"
    s = REF_NOUN_FOLD_RE.sub(r"[[@self/\2|\1 \2]]", s)

    # Prose-only layout/accent/quote cleanup (safe because math spans were split out)
    s = re.sub(r"\\(?:noindent|medskip|smallskip|bigskip|hfill|newline|break)\b", "", s)
    s = s.replace(r"\'e", "é").replace(r"\'E", "É").replace(r"\`a", "à")
    s = s.replace(r"\"o", "ö").replace(r"\"u", "ü").replace(r"\"a", "ä")
    s = s.replace(r"\'o", "ó").replace(r"\'a", "á").replace(r"\c{c}", "ç")
    s = re.sub(r"\\proetale\b", "pro-étale", s)
    s = re.sub(r"\\etale\b", "étale", s)
    s = s.replace("``", '"').replace("''", '"').replace("~", " ")
    s = re.sub(r"\\ ", " ", s)
    s = re.sub(
        r"\\cite(?:\[([^\]]*)\])?\{([^}]+)\}",
        lambda m: f"[{m.group(2)}{', ' + m.group(1) if m.group(1) else ''}]",
        s,
    )
    s = re.sub(r"\\begin\{(enumerate|itemize)\}(?:\[[^\]]*\])?", "\n", s)
    s = re.sub(r"\\end\{(enumerate|itemize)\}", "\n", s)
    s = re.sub(
        r"(?m)^\s*\\item(?:\[([^\]]*)\])?\s*",
        lambda m: f"- {m.group(1) + ' ' if m.group(1) else ''}",
        s,
    )
    return s


def convert_mixed_body(
    src: str,
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
    footnotes: list[str],
) -> str:
    """Mode-aware splitter: routes prose chunks through `lower_prose_segment` and keeps math spans intact."""
    out: list[str] = []
    prose_buf: list[str] = []
    i = 0
    n = len(src)

    def flush_prose() -> None:
        if prose_buf:
            chunk = "".join(prose_buf)
            prose_buf.clear()
            out.append(lower_prose_segment(chunk, chapter, label_to_tag, item_tags, refs_out, footnotes))

    while i < n:
        # Escaped dollar \$ stays in prose
        if src[i] == "\\" and i + 1 < n and src[i + 1] == "$":
            prose_buf.append(r"\$")
            i += 2
            continue

        # Display math environments: \begin{equation|align|eqnarray|gather|multline}[*]
        if src[i] == "\\" and src.startswith(r"\begin{", i):
            m_env = DISPLAY_ENV_OPEN_RE.match(src, i)
            if m_env:
                env_base = m_env.group(1)
                env_full = env_base + m_env.group(2)
                end_tok = f"\\end{{{env_full}}}"
                end_idx = src.find(end_tok, m_env.end())
                if end_idx != -1:
                    flush_prose()
                    inner = sanitize_math_inner(src[m_env.end() : end_idx], chapter, label_to_tag, item_tags, refs_out).strip()
                    if env_base == "equation":
                        out.append(f"\n$$\n{inner}\n$$\n")
                    else:
                        star_env = "align*" if env_base in ("align", "eqnarray") else f"{env_base}*"
                        out.append(f"\n$$\n\\begin{{{star_env}}}\n{inner}\n\\end{{{star_env}}}\n$$\n")
                    i = end_idx + len(end_tok)
                    continue

        # Display math \[ ... \]
        if src[i] == "\\" and i + 1 < n and src[i + 1] == "[":
            end_idx = src.find(r"\]", i + 2)
            if end_idx != -1:
                flush_prose()
                inner = sanitize_math_inner(src[i + 2 : end_idx], chapter, label_to_tag, item_tags, refs_out).strip()
                out.append(f"\n$$\n{inner}\n$$\n")
                i = end_idx + 2
                continue

        # Inline math \( ... \)
        if src[i] == "\\" and i + 1 < n and src[i + 1] == "(":
            end_idx = src.find(r"\)", i + 2)
            if end_idx != -1:
                flush_prose()
                inner = sanitize_math_inner(src[i + 2 : end_idx], chapter, label_to_tag, item_tags, refs_out).strip()
                out.append(f"${inner}$")
                i = end_idx + 2
                continue

        # Display math $$ ... $$
        if src[i] == "$" and i + 1 < n and src[i + 1] == "$":
            j = i + 2
            found = -1
            while j + 1 < n:
                if src[j] == "\\" and j + 1 < n:
                    j += 2
                    continue
                if src[j] == "$" and src[j + 1] == "$":
                    found = j
                    break
                j += 1
            if found != -1:
                flush_prose()
                inner = sanitize_math_inner(src[i + 2 : found], chapter, label_to_tag, item_tags, refs_out).strip()
                out.append(f"\n$$\n{inner}\n$$\n")
                i = found + 2
                continue

        # Inline math $ ... $
        if src[i] == "$":
            j = i + 1
            found = -1
            while j < n:
                if src[j] == "\\" and j + 1 < n:
                    j += 2
                    continue
                if src[j] == "$":
                    found = j
                    break
                j += 1
            if found != -1:
                flush_prose()
                inner = sanitize_math_inner(src[i + 1 : found], chapter, label_to_tag, item_tags, refs_out).strip()
                out.append(f"${inner}$")
                i = found + 1
                continue

        # Balanced prose groups containing nested inline math (\footnote{...}, {\it ...}, \emph{...})
        # must be handled at prose level before their inner $ is split off as top-level math!
        if src[i] == "\\" and src.startswith(r"\footnote{", i):
            flush_prose()
            brace = i + len(r"\footnote")
            end_b = find_balanced_brace(src, brace)
            fn_raw = src[brace + 1 : end_b]
            fn_md = convert_mixed_body(fn_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
            fn_idx = len(footnotes) + 1
            footnotes.append(fn_md)
            out.append(f"[^{fn_idx}]")
            i = end_b + 1
            continue

        if src[i] == "{":
            m_grp = re.match(r"\{\\(it|bf|em|sl|rm|sc)\b\s*", src[i:])
            if m_grp:
                flush_prose()
                end_b = find_balanced_brace(src, i)
                inner_raw = src[i + m_grp.end() : end_b]
                inner_md = convert_mixed_body(inner_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
                cmd = m_grp.group(1)
                if cmd in ("it", "em", "sl"):
                    out.append(f"*{inner_md}*" if inner_md else "")
                elif cmd == "bf":
                    out.append(f"**{inner_md}**" if inner_md else "")
                else:
                    out.append(inner_md)
                i = end_b + 1
                continue

        if src[i] == "\\":
            m_fmt = re.match(r"\\(emph|textit|textbf|texttt|text|textrm|url)\{", src[i:])
            if m_fmt:
                flush_prose()
                cmd = m_fmt.group(1)
                brace = i + m_fmt.end() - 1
                end_b = find_balanced_brace(src, brace)
                inner_raw = src[brace + 1 : end_b]
                if cmd == "url":
                    out.append(inner_raw.strip())
                else:
                    inner_md = convert_mixed_body(inner_raw, chapter, label_to_tag, item_tags, refs_out, footnotes).strip()
                    if cmd in ("emph", "textit"):
                        out.append(f"*{inner_md}*" if inner_md else "")
                    elif cmd == "textbf":
                        out.append(f"**{inner_md}**" if inner_md else "")
                    elif cmd == "texttt":
                        out.append(f"`{inner_md}`" if inner_md else "")
                    else:
                        out.append(inner_md)
                i = end_b + 1
                continue

        prose_buf.append(src[i])
        i += 1

    flush_prose()
    return "".join(out)


def clean_diagram_tex(
    diag: str,
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
) -> str:
    def repl_ref(m: re.Match[str]) -> str:
        lbl = m.group(1)
        tag = resolve_label(chapter, lbl, label_to_tag)
        if tag:
            if tag in item_tags:
                refs_out.append((tag, f"Tag {tag}"))
            return rf"\text{{Tag {tag}}}"
        return rf"\text{{{lbl}}}"

    return REF_RE.sub(repl_ref, diag).strip()


def restore_diagrams_outside_math(
    text: str,
    diagrams: list[str],
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
) -> str:
    """Restore extracted \\xymatrix sentinels as ```xymatrix blocks strictly outside $$...$$."""
    if not diagrams:
        return text

    cleaned = [clean_diagram_tex(d, chapter, label_to_tag, item_tags, refs_out) for d in diagrams]
    xy_tok_re = re.compile(r"\x00XY(\d+)\x00")
    pure_spacing_re = re.compile(
        r"^(?:\s|\\quad|\\qquad|\\,|\\;|\\:|\\!|\\ |~|[.,;:])*$"
    )
    text_only_re = re.compile(
        r"^(?:\s|\\quad|\\qquad|\\,|\\;|~)*\\text\{([^{}]*)\}(?:\s|\\quad|\\qquad|\\,|\\;|~|[.,;:])*$"
    )

    def split_display_block(m: re.Match[str]) -> str:
        inner = m.group(1)
        if "\x00XY" not in inner:
            return m.group(0)
        # If \xymatrix sits inside \begin{align*}/\begin{gather*}/\begin{multline*}, strip the outer
        # math environment wrapper around it so we never split mid-environment.
        inner = re.sub(r"\\begin\{(align|gather|multline)\*?\}", "", inner)
        inner = re.sub(r"\\end\{(align|gather|multline)\*?\}", "", inner)
        pieces: list[str] = []
        pos = 0
        for tm in xy_tok_re.finditer(inner):
            between = inner[pos : tm.start()].strip()
            if between and not pure_spacing_re.match(between):
                tm_txt = text_only_re.match(between)
                if tm_txt:
                    pieces.append(tm_txt.group(1).strip())
                else:
                    pieces.append(f"$$\n{between}\n$$")
            idx = int(tm.group(1))
            pieces.append(f"```xymatrix\n{cleaned[idx]}\n```")
            pos = tm.end()
        tail = inner[pos:].strip()
        if tail and not pure_spacing_re.match(tail):
            tm_txt = text_only_re.match(tail)
            if tm_txt:
                pieces.append(tm_txt.group(1).strip())
            else:
                pieces.append(f"$$\n{tail}\n$$")
        return "\n\n" + "\n\n".join(p for p in pieces if p) + "\n\n"

    s = re.sub(r"\$\$([\s\S]*?)\$\$", split_display_block, text)
    s = xy_tok_re.sub(
        lambda m: f"\n\n```xymatrix\n{cleaned[int(m.group(1))]}\n```\n\n",
        s,
    )
    return s


def tex_to_markdown(
    raw: str,
    chapter: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    refs_out: list[tuple[str, str]],
) -> str:
    s = strip_tex_comments(raw)
    s = LABEL_RE.sub("", s)
    s, diagrams = extract_xymatrix_diagrams(s)
    footnotes: list[str] = []
    s = convert_mixed_body(s, chapter, label_to_tag, item_tags, refs_out, footnotes)

    if footnotes:
        fn_lines = [f"[^{i}]: {body}" for i, body in enumerate(footnotes, start=1)]
        s = s.rstrip() + "\n\n" + "\n\n".join(fn_lines)

    s = restore_diagrams_outside_math(s, diagrams, chapter, label_to_tag, item_tags, refs_out)
    s = re.sub(r"\n{3,}", "\n\n", s)
    return s.strip()


def humanize_label(local_label: str, env: str, section_title: str) -> str:
    slug = local_label.strip()
    for prefix in (
        f"{env}-",
        "lemma-",
        "theorem-",
        "proposition-",
        "definition-",
        "remark-",
        "remarks-",
        "example-",
        "exercise-",
        "situation-",
    ):
        if slug.startswith(prefix):
            slug = slug[len(prefix) :]
            break
    words = slug.replace("-", " ").replace("_", " ").strip()
    if words:
        words = re.sub(r"\bpro etale\b", "pro-étale", words, flags=re.IGNORECASE)
        words = re.sub(r"\betale\b", "étale", words, flags=re.IGNORECASE)
        words = re.sub(r"\bcech\b", "Čech", words, flags=re.IGNORECASE)
        words = words[0].upper() + words[1:]
    return words or section_title or local_label


def collect_exported_tags(
    root: Path,
    chapters: list[tuple[str, str]],
    label_to_tag: dict[str, str],
    include_exercises: bool,
) -> set[str]:
    """Pre-scan selected chapters so `[[@self/<TAG>]]` is emitted only for tags present as items."""
    tags: set[str] = set()
    for ch_slug, _ in chapters:
        txt = strip_tex_comments((root / f"{ch_slug}.tex").read_text(encoding="utf-8", errors="replace"))
        pos = 0
        n = len(txt)
        while pos < n:
            m = BLOCK_START_RE.search(txt, pos)
            if not m:
                break
            if m.group("sec_cmd") is not None:
                brace_end = find_balanced_brace(txt, m.end() - 1)
                pos = brace_end + 1
                continue
            env = m.group("env")
            end_marker = f"\\end{{{env}}}"
            end_idx = txt.find(end_marker, m.end())
            if end_idx == -1:
                pos = m.end()
                continue
            pos = end_idx + len(end_marker)
            if env == "exercise" and not include_exercises:
                continue
            lm = LABEL_RE.search(txt[m.end() : end_idx])
            if not lm:
                continue
            local_label = lm.group(1).strip()
            tag = label_to_tag.get(f"{ch_slug}-{local_label}") or label_to_tag.get(local_label)
            if tag:
                tags.add(tag)
    return tags


def parse_chapter(
    tex_path: Path,
    chapter_slug: str,
    chapter_title: str,
    label_to_tag: dict[str, str],
    item_tags: set[str],
    include_exercises: bool,
) -> tuple[list[dict], list[dict], list[dict], list[dict], int]:
    raw = tex_path.read_text(encoding="utf-8", errors="replace")
    txt = strip_tex_comments(raw)
    items: list[dict] = []
    deps: list[dict] = []
    links: list[dict] = []
    ext_refs: list[dict] = []
    skipped_untagged = 0

    current_section = chapter_title
    pos = 0
    n = len(txt)
    while pos < n:
        m = BLOCK_START_RE.search(txt, pos)
        if not m:
            break
        if m.group("sec_cmd") is not None:
            brace_end = find_balanced_brace(txt, m.end() - 1)
            current_section = clean_inline_tex(txt[m.end() : brace_end])
            pos = brace_end + 1
            continue

        env = m.group("env")
        explicit_title = clean_inline_tex(m.group("title") or "", chapter_slug, label_to_tag)
        end_marker = f"\\end{{{env}}}"
        end_idx = txt.find(end_marker, m.end())
        if end_idx == -1:
            pos = m.end()
            continue
        body_raw = txt[m.end() : end_idx]
        after_env = end_idx + len(end_marker)
        pos = after_env

        if env == "exercise" and not include_exercises:
            continue

        proof_raw = ""
        m_proof = re.match(r"\s*\\begin\{proof\}(?:\[[^\]]*\])?", txt[after_env:])
        if m_proof:
            p_start = after_env + m_proof.end()
            p_end = txt.find(r"\end{proof}", p_start)
            if p_end != -1:
                proof_raw = txt[p_start:p_end]
                pos = p_end + len(r"\end{proof}")

        lm = LABEL_RE.search(body_raw)
        if not lm:
            skipped_untagged += 1
            continue
        local_label = lm.group(1).strip()
        full_label = f"{chapter_slug}-{local_label}"
        tag = label_to_tag.get(full_label) or label_to_tag.get(local_label)
        if not tag:
            skipped_untagged += 1
            continue

        slogan = ""
        notes_parts: list[str] = []

        def collect_meta(mm: re.Match[str]) -> str:
            nonlocal slogan
            k = mm.group(1)
            if k == "slogan":
                val = clean_inline_tex(mm.group(2), chapter_slug, label_to_tag)
                if val and not slogan:
                    slogan = val
            elif k in ("reference", "history"):
                note_refs: list[tuple[str, str]] = []
                val = tex_to_markdown(mm.group(2), chapter_slug, label_to_tag, item_tags, note_refs)
                if val:
                    notes_parts.append(f"{k.title()}: {val}")
            return ""

        body_clean_meta = STRIP_ENV_RE.sub(collect_meta, body_raw)
        proof_clean_meta = STRIP_ENV_RE.sub(collect_meta, proof_raw) if proof_raw else ""

        stmt_refs: list[tuple[str, str]] = []
        proof_refs: list[tuple[str, str]] = []
        stmt_md = tex_to_markdown(body_clean_meta, chapter_slug, label_to_tag, item_tags, stmt_refs)
        proof_md = (
            tex_to_markdown(proof_clean_meta, chapter_slug, label_to_tag, item_tags, proof_refs)
            if proof_clean_meta.strip()
            else ""
        )

        if explicit_title:
            title = explicit_title
        elif slogan and len(slogan) <= 120:
            title = slogan
        else:
            title = humanize_label(local_label, env, current_section)

        kind = "remark" if env == "remarks" else env
        # Keep aliases focused on stable labels and slogans (chapter/section lives in locator + chapter facet)
        # so landmark theorems aren't drowned out by section-title repetition.
        aliases = [full_label, local_label]
        if slogan and slogan != title:
            aliases.append(slogan)
        aliases_dedup = list(dict.fromkeys(a for a in aliases if a))

        if chapter_title and current_section and current_section.lower() != chapter_title.lower():
            locator = f"Tag {tag} · {chapter_title} › {current_section}"
        elif chapter_title:
            locator = f"Tag {tag} · {chapter_title}"
        else:
            locator = f"Tag {tag}"

        items.append(
            {
                "record": "item",
                "id": tag,
                "slug": full_label,
                "kind": kind,
                "title": title,
                "statement": stmt_md,
                "proof": proof_md,
                "notes": "\n\n".join(notes_parts),
                "scope_id": "root",
                "locator": locator,
                "aliases": aliases_dedup,
                "state": "corpus",
                "exported": True,
            }
        )
        ext_refs.append(
            {
                "record": "external_ref",
                "item_id": tag,
                "authority": "stacks_label",
                "ref_key": full_label,
            }
        )

        seen_deps: set[str] = set()
        for target_tag, anchor in stmt_refs:
            if target_tag != tag and target_tag not in seen_deps:
                seen_deps.add(target_tag)
                deps.append({"record": "dep", "from_id": tag, "to_id": target_tag})
                links.append(
                    {
                        "record": "link",
                        "from_id": tag,
                        "to_id": target_tag,
                        "relation": "statement_ref",
                        "anchor_text": anchor,
                    }
                )
        seen_proof_links: set[str] = set()
        for target_tag, anchor in proof_refs:
            if target_tag != tag and target_tag not in seen_proof_links:
                seen_proof_links.add(target_tag)
                links.append(
                    {
                        "record": "link",
                        "from_id": tag,
                        "to_id": target_tag,
                        "relation": "proof_ref",
                        "anchor_text": anchor,
                    }
                )

    return items, deps, links, ext_refs, skipped_untagged


def main() -> None:
    ap = argparse.ArgumentParser(description="Convert Stacks Project git checkout to autocrank spool JSONL.")
    ap.add_argument("stacks_dir", type=Path, help="Path to local stacks-project checkout")
    ap.add_argument("--chapters", nargs="*", help="Optional subset of chapter slugs (e.g. algebra schemes morphisms)")
    ap.add_argument("--include-exercises", action="store_true", help="Include exercise environments")
    ap.add_argument("-o", "--out", type=Path, help="Output JSONL file (defaults to stdout)")
    args = ap.parse_args()

    root: Path = args.stacks_dir
    label_to_tag = load_tags(root)
    chapters = load_chapters(root)
    if args.chapters:
        wanted = set(args.chapters)
        chapters = [(s, t) for (s, t) in chapters if s in wanted]
        if not chapters:
            sys.exit(f"No matching chapters found in {root}")

    version, built_at = detect_git_version(root)
    out_stream = args.out.open("w", encoding="utf-8") if args.out else sys.stdout

    def emit(obj: dict) -> None:
        out_stream.write(json.dumps(obj, ensure_ascii=False) + "\n")

    emit(
        {
            "record": "manifest",
            "name": "stacks",
            "kind": "corpus",
            "version": version,
            "built_at": built_at,
            "cite_key": "stacks-project",
            "citation": "The Stacks Project Authors, The Stacks Project",
            "url_template": "https://stacks.math.columbia.edu/tag/{id}",
            "locator_template": "Tag {id}",
        }
    )
    emit(
        {
            "record": "scope",
            "scope_id": "root",
            "standing_assumptions": (
                "ZFC set theory without universes. Every ring is commutative with $1$ "
                "(the zero ring with $1 = 0$ is allowed), and all modules are unitary. "
                "Natural numbers start at $1$ ($\\mathbf{N} = \\{1, 2, 3, \\ldots\\}$)."
            ),
            "defaults": {
                "ring": "commutative_unital",
                "natural_numbers": "from_1",
            },
            "symbols": [
                {"stem": stem, "tex": tex, "typst": typst, "definition": defn}
                for (stem, tex, typst, defn) in STACKS_SYMBOLS
            ],
        }
    )

    item_tags = collect_exported_tags(root, chapters, label_to_tag, args.include_exercises)
    total_items = 0
    total_deps = 0
    total_links = 0
    total_skipped = 0
    for ch_slug, ch_title in chapters:
        items, deps, links, ext_refs, skipped = parse_chapter(
            root / f"{ch_slug}.tex",
            ch_slug,
            ch_title,
            label_to_tag,
            item_tags,
            args.include_exercises,
        )
        for rec in items:
            emit(rec)
        for rec in deps:
            emit(rec)
        for rec in links:
            emit(rec)
        for rec in ext_refs:
            emit(rec)
        total_items += len(items)
        total_deps += len(deps)
        total_links += len(links)
        total_skipped += skipped

    if args.out:
        out_stream.close()
    print(
        f"[convert-stacks] chapters={len(chapters)} items={total_items} "
        f"deps={total_deps} links={total_links} skipped_untagged={total_skipped}",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
