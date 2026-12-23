#!/usr/bin/env python3
"""Convert a local checkout of the Stacks Project (https://github.com/stacks/stacks-project)
into autocrank's JSONL spool interchange format.

Usage:
    python3 scripts/convert-stacks-spool.py /path/to/stacks-project \
        | autocrank spool import - -o stacks.spool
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
ENV_SET = set(ENV_NAMES)

# Curated KaTeX-safe preamble macros extracted from Stacks Project preamble.tex.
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
]

BLOCK_START_RE = re.compile(
    r"\\begin\{(?P<env>" + "|".join(ENV_NAMES) + r")\}(?:\[(?P<title>[^\]]*)\])?"
    r"|\\section\{(?P<section>[^}]*)\}"
)
LABEL_RE = re.compile(r"\\label\{([^}]+)\}")
REF_RE = re.compile(r"\\(?:eq)?ref\{([^}]+)\}")
HYPERREF_RE = re.compile(r"\\hyperref\[([^\]]+)\]\{([^}]*)\}")
STRIP_ENV_RE = re.compile(
    r"\\begin\{(reference|history|slogan)\}(.*?)\\end\{\1\}", re.DOTALL
)
XY_BLOCK_RE = re.compile(
    r"(?:\$\$|\[\s*)?\\xymatrix(?:\s*@[^\{]*)?\{.*?\}\s*(?:\$\$|\\\])?",
    re.DOTALL,
)


def strip_tex_comments(text: str) -> str:
    out = []
    for line in text.splitlines():
        # Strip unescaped % comments.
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


def clean_inline_tex(s: str) -> str:
    s = s.replace(r"\'e", "é").replace(r"\'E", "É").replace(r"\`a", "à")
    s = s.replace(r"\"o", "ö").replace(r"\"u", "ü").replace(r"\"a", "ä")
    s = s.replace(r"\etale", "étale").replace(r"\proetale", "pro-étale")
    s = s.replace("``", '"').replace("''", '"').replace("~", " ")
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


def extract_balanced_braces(s: str, open_idx: int) -> int:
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


def fence_xymatrix(text: str) -> str:
    """Wrap unsupported \\xymatrix{...} commutative diagrams in fenced tex blocks."""
    out = []
    pos = 0
    n = len(text)
    while pos < n:
        idx = text.find(r"\xymatrix", pos)
        if idx == -1:
            out.append(text[pos:])
            break
        # Check if wrapped in $$ or \[ right before \xymatrix
        start = idx
        lead = text[pos:idx]
        m_open = re.search(r"(\$\$|\\\[)\s*$", lead)
        closing_delim = None
        if m_open:
            start = pos + m_open.start()
            closing_delim = "$$" if m_open.group(1) == "$$" else r"\]"
            out.append(lead[: m_open.start()])
        else:
            out.append(lead)
        brace = text.find("{", idx)
        if brace == -1:
            out.append(text[start:])
            break
        end_brace = extract_balanced_braces(text, brace)
        end = end_brace + 1
        if closing_delim:
            m_close = re.match(r"\s*" + re.escape(closing_delim), text[end:])
            if m_close:
                end += m_close.end()
        diagram = text[idx : end_brace + 1].strip()
        out.append(f"\n\n```tex\n{diagram}\n```\n\n")
        pos = end
    return "".join(out)


def tex_to_markdown(
    raw: str,
    chapter: str,
    label_to_tag: dict[str, str],
    refs_out: list[tuple[str, str]],
) -> str:
    s = strip_tex_comments(raw)
    s = LABEL_RE.sub("", s)

    # Resolve \hyperref[label]{text}
    def repl_hyperref(m: re.Match[str]) -> str:
        lbl, anchor = m.group(1), clean_inline_tex(m.group(2))
        tag = resolve_label(chapter, lbl, label_to_tag)
        if tag:
            refs_out.append((tag, anchor or f"Tag {tag}"))
            return f"{anchor} (Tag {tag})" if anchor else f"Tag {tag}"
        return anchor or lbl

    s = HYPERREF_RE.sub(repl_hyperref, s)

    # Resolve \ref{label} and \eqref{label}
    def repl_ref(m: re.Match[str]) -> str:
        lbl = m.group(1)
        tag = resolve_label(chapter, lbl, label_to_tag)
        if tag:
            refs_out.append((tag, f"Tag {tag}"))
            return f"Tag {tag}"
        return f"`{lbl}`"

    s = REF_RE.sub(repl_ref, s)

    # Clean text-mode TeX noise BEFORE fencing xymatrix so `` -> " never mangles ```tex fences.
    s = re.sub(r"\\(?:noindent|medskip|smallskip|bigskip|hfill|newline|break)\b", "", s)
    s = s.replace(r"\'e", "é").replace(r"\'E", "É").replace(r"\`a", "à")
    s = s.replace(r"\"o", "ö").replace(r"\"u", "ü").replace(r"\"a", "ä")
    s = s.replace(r"\etale", "étale").replace(r"\proetale", "pro-étale")
    s = s.replace("``", '"').replace("''", '"').replace("~", " ")
    s = re.sub(r"\{\\it\s+([^{}]*)\}", r"*\1*", s)
    s = re.sub(r"\{\\bf\s+([^{}]*)\}", r"**\1**", s)
    s = re.sub(r"\\emph\{([^{}]*)\}", r"*\1*", s)
    s = re.sub(r"\\textit\{([^{}]*)\}", r"*\1*", s)
    s = re.sub(r"\\textbf\{([^{}]*)\}", r"**\1**", s)
    s = re.sub(r"\\cite(?:\[([^\]]*)\])?\{([^}]+)\}", lambda m: f"[{m.group(2)}{', ' + m.group(1) if m.group(1) else ''}]", s)

    # Replace \begin{equation}/\begin{equation*} with $$
    s = re.sub(r"\\begin\{equation\*?\}", "\n$$\n", s)
    s = re.sub(r"\\end\{equation\*?\}", "\n$$\n", s)
    s = re.sub(r"\\begin\{(align|eqnarray|gather)\*?\}", lambda m: f"\n$$\n\\begin{{{m.group(1)}*}}", s)
    s = re.sub(r"\\end\{(align|eqnarray|gather)\*?\}", lambda m: f"\\end{{{m.group(1)}*}}\n$$\n", s)
    s = s.replace(r"\[", "\n$$\n").replace(r"\]", "\n$$\n")
    s = fence_xymatrix(s)

    # Normalize lists
    s = re.sub(r"\\begin\{(enumerate|itemize)\}(?:\[[^\]]*\])?", "\n", s)
    s = re.sub(r"\\end\{(enumerate|itemize)\}", "\n", s)
    s = re.sub(r"(?m)^\s*\\item(?:\[([^\]]*)\])?\s*", lambda m: f"- {m.group(1) + ' ' if m.group(1) else ''}", s)
    s = re.sub(r"\n{3,}", "\n\n", s)
    return s.strip()


def humanize_label(local_label: str, env: str, section_title: str) -> str:
    slug = local_label.strip()
    for prefix in (f"{env}-", "lemma-", "theorem-", "proposition-", "definition-", "remark-", "remarks-", "example-", "exercise-", "situation-"):
        if slug.startswith(prefix):
            slug = slug[len(prefix) :]
            break
    words = slug.replace("-", " ").replace("_", " ").strip()
    if words:
        words = words[0].upper() + words[1:]
    if section_title and words and words.lower() != section_title.lower():
        return f"{words} ({section_title})"
    return words or section_title or local_label


def parse_chapter(
    tex_path: Path,
    chapter_slug: str,
    chapter_title: str,
    label_to_tag: dict[str, str],
    include_exercises: bool,
) -> tuple[list[dict], list[dict], list[dict], list[dict], int]:
    raw = tex_path.read_text(encoding="utf-8", errors="replace")
    # Remove LaTeX comments before scanning for block boundaries.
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
        if m.group("section") is not None:
            current_section = clean_inline_tex(m.group("section"))
            pos = m.end()
            continue

        env = m.group("env")
        explicit_title = clean_inline_tex(m.group("title") or "")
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

        # Check for immediately following \begin{proof}...\end{proof}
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

        # Extract optional slogan, reference, and history blocks.
        slogan = ""
        notes_parts: list[str] = []

        def collect_meta(mm: re.Match[str]) -> str:
            nonlocal slogan
            k = mm.group(1)
            val = clean_inline_tex(mm.group(2))
            if k == "slogan" and val and not slogan:
                slogan = val
            elif k in ("reference", "history") and val:
                notes_parts.append(f"{k.title()}: {val}")
            return ""

        body_clean_meta = STRIP_ENV_RE.sub(collect_meta, body_raw)
        proof_clean_meta = STRIP_ENV_RE.sub(collect_meta, proof_raw) if proof_raw else ""

        stmt_refs: list[tuple[str, str]] = []
        proof_refs: list[tuple[str, str]] = []
        stmt_md = tex_to_markdown(body_clean_meta, chapter_slug, label_to_tag, stmt_refs)
        proof_md = (
            tex_to_markdown(proof_clean_meta, chapter_slug, label_to_tag, proof_refs)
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
        aliases = [full_label, local_label, chapter_title, current_section]
        if slogan and slogan != title:
            aliases.append(slogan)
        aliases_dedup = list(dict.fromkeys(a for a in aliases if a))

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
                "locator": f"Tag {tag} · {chapter_title}" if chapter_title else f"Tag {tag}",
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
