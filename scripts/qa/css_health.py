"""Stdlib-only CSS health ratchets for `assets/app.css`.

Tracks four ratcheted CSS invariants in `scripts/health-baseline.json` (plus informational `loc`):
  - `unused_tokens`: `--*` custom properties declared in `app.css` never read via `var(--*)`
  - `unused_classes`: CSS `.class` selectors never referenced in Rust views/handlers/markdown/export,
    first-party JS, or brand SVGs (excluding KaTeX internals and dynamic runtime prefixes)
  - `far_duplicate_selectors`: top-level selectors re-declared more than 50 lines apart
  - `important_count`: `!important` declarations outside comments
"""

from __future__ import annotations

import re
from collections import defaultdict
from pathlib import Path
from typing import Any

CSS_CAP_KEYS = (
    "unused_tokens",
    "unused_classes",
    "far_duplicate_selectors",
    "important_count",
)

_CSS_COMMENT_RE = re.compile(r"/\*.*?\*/", re.DOTALL)
_CSS_STRING_RE = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'')
_CUSTOM_PROP_DECL_RE = re.compile(r"(?<![A-Za-z0-9_-])(--[A-Za-z0-9_-]+)\s*:")
_CUSTOM_PROP_USE_RE = re.compile(r"var\(\s*(--[A-Za-z0-9_-]+)")
_IMPORTANT_RE = re.compile(r"!\s*important\b", re.IGNORECASE)
_CLASS_IN_SEL_RE = re.compile(r"(?<![A-Za-z0-9_-])\.([a-z][a-z0-9_-]*)", re.IGNORECASE)
_CORPUS_TOKEN_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_-]*")

# Vendor (KaTeX) and dynamic runtime class prefixes constructed via JS/Rust string concatenation.
_DYNAMIC_CLASS_PREFIXES = (
    "katex",
    "footnote-",
    "tone-",
    "t-",
    "is-lvl-",
    "is-h",
    "is-active-",
    "st-",
    "kind-",
    "tier-",
    "sev-",
    "badge-",
    "md-hl-",
    "cm-tok-",
    "l-tok-",
)
_IGNORED_VENDOR_CLASSES = frozenset(
    {
        "base",
        "strut",
        "mord",
        "mrel",
        "mbin",
        "mop",
        "mopen",
        "mclose",
        "mpunct",
        "mfrac",
        "msubsup",
        "mspace",
        "vlist",
        "vlist-t",
        "vlist-r",
        "pstrut",
        "sizing",
        "fontsize-ensurer",
        "newline",
        "tag",
        "eqn-num",
    }
)


def _strip_css_comments(src: str) -> str:
    return _CSS_COMMENT_RE.sub(lambda m: "\n" * m.group(0).count("\n"), src)


def _strip_css_strings(src: str) -> str:
    return _CSS_STRING_RE.sub(lambda m: "\n" * m.group(0).count("\n"), src)


def _collect_reference_corpus(repo_root: Path) -> tuple[set[str], set[str]]:
    """Return (identifier_tokens, var_custom_props) referenced across templates, Rust, JS, and SVGs."""
    tokens: set[str] = set()
    var_props: set[str] = set()
    scan_paths: list[Path] = []
    for rel_dir, glob in (
        ("src/web/views", "**/*.rs"),
        ("src/web/handlers", "**/*.rs"),
        ("assets/js", "*.js"),
        ("assets/brand", "*.svg"),
    ):
        d = repo_root / rel_dir
        if d.is_dir():
            scan_paths.extend(sorted(d.glob(glob)))
    for rel_file in ("src/export.rs", "src/markdown.rs", "src/web/assets.rs"):
        f = repo_root / rel_file
        if f.is_file():
            scan_paths.append(f)

    for p in scan_paths:
        text = p.read_text(encoding="utf-8", errors="replace")
        tokens.update(_CORPUS_TOKEN_RE.findall(text))
        var_props.update(_CUSTOM_PROP_USE_RE.findall(text))
        # Also catch JS `setProperty("--foo", ...)` / `getPropertyValue("--foo")`.
        for m in re.finditer(r"['\"](--[A-Za-z0-9_-]+)['\"]", text):
            var_props.add(m.group(1))
    return tokens, var_props


def _extract_selectors(clean_css: str) -> tuple[set[str], dict[str, list[int]]]:
    """Walk brace depth in comment/string-stripped CSS to extract all classes and top-level selectors."""
    all_classes: set[str] = set()
    top_selectors: dict[str, list[int]] = defaultdict(list)

    depth = 0
    buf: list[str] = []
    buf_start_line = 1
    line = 1
    in_at_rule_block: list[bool] = []

    for ch in clean_css:
        if ch == "\n":
            line += 1
            if buf:
                buf.append(ch)
            continue
        if ch == "{":
            header = "".join(buf).strip()
            is_at = header.startswith("@")
            if is_at:
                in_at_rule_block.append(True)
            else:
                in_at_rule_block.append(False)
                # Selector list (either top-level or nested inside @media / @supports)
                if depth == 0 or (depth == 1 and in_at_rule_block and in_at_rule_block[0]):
                    for part in header.split(","):
                        sel = " ".join(part.split())
                        if not sel:
                            continue
                        for cm in _CLASS_IN_SEL_RE.finditer(sel):
                            all_classes.add(cm.group(1))
                        if depth == 0:
                            top_selectors[sel].append(buf_start_line)
            depth += 1
            buf.clear()
            buf_start_line = line
        elif ch == "}":
            if depth > 0:
                depth -= 1
            if in_at_rule_block:
                in_at_rule_block.pop()
            buf.clear()
            buf_start_line = line
        elif ch == ";" and depth == 0:
            buf.clear()
            buf_start_line = line
        else:
            if not buf:
                if ch.isspace():
                    continue
                buf_start_line = line
            buf.append(ch)

    return all_classes, top_selectors


def collect_css_metrics(repo_root: Path) -> dict[str, Any]:
    css_path = repo_root / "assets" / "app.css"
    if not css_path.is_file():
        return {
            "loc": 0,
            "unused_tokens": 0,
            "unused_classes": 0,
            "far_duplicate_selectors": 0,
            "important_count": 0,
            "unused_token_list": [],
            "unused_class_list": [],
            "far_duplicate_list": [],
        }

    raw = css_path.read_text(encoding="utf-8")
    loc = len(raw.splitlines())
    no_comments = _strip_css_comments(raw)
    clean = _strip_css_strings(no_comments)

    corpus_tokens, corpus_var_props = _collect_reference_corpus(repo_root)
    css_var_uses = set(_CUSTOM_PROP_USE_RE.findall(no_comments)) | corpus_var_props
    declared_tokens = set(_CUSTOM_PROP_DECL_RE.findall(clean))
    unused_token_list = sorted(t for t in declared_tokens if t not in css_var_uses)

    all_classes, top_selectors = _extract_selectors(clean)
    unused_class_list = sorted(
        cls
        for cls in all_classes
        if cls not in corpus_tokens
        and cls not in _IGNORED_VENDOR_CLASSES
        and not any(cls.startswith(p) for p in _DYNAMIC_CLASS_PREFIXES)
    )

    far_dupes: list[str] = []
    for sel, lines in sorted(top_selectors.items()):
        if len(lines) > 1 and (lines[-1] - lines[0]) > 50:
            far_dupes.append(f"{sel} (L{lines[0]}..L{lines[-1]}, x{len(lines)})")

    important_count = len(_IMPORTANT_RE.findall(clean))

    return {
        "loc": loc,
        "unused_tokens": len(unused_token_list),
        "unused_classes": len(unused_class_list),
        "far_duplicate_selectors": len(far_dupes),
        "important_count": important_count,
        "unused_token_list": unused_token_list,
        "unused_class_list": unused_class_list,
        "far_duplicate_list": far_dupes,
    }


def evaluate_css_metrics(css_metrics: dict[str, Any], baseline: dict[str, Any]) -> list[str]:
    failures: list[str] = []
    caps = baseline.get("css_health")
    if not isinstance(caps, dict):
        return failures
    for key in CSS_CAP_KEYS:
        cap = caps.get(key)
        actual = css_metrics.get(key, 0)
        if cap is not None and actual > cap:
            sample = ""
            if key == "unused_tokens":
                sample = f" ({', '.join(css_metrics.get('unused_token_list', [])[:6])})"
            elif key == "unused_classes":
                sample = f" ({', '.join(css_metrics.get('unused_class_list', [])[:6])})"
            elif key == "far_duplicate_selectors":
                sample = f" ({', '.join(css_metrics.get('far_duplicate_list', [])[:4])})"
            failures.append(f"CSS {key}: {actual} > baseline {cap}{sample}")
    return failures


def update_css_baseline(
    css_metrics: dict[str, Any],
    old: dict[str, Any],
    *,
    had_existing_baseline: bool,
    allow_increase: bool,
) -> tuple[dict[str, int], list[str]]:
    blocked: list[str] = []
    old_css = old.get("css_health")
    has_old = had_existing_baseline and isinstance(old_css, dict)
    new_css: dict[str, int] = {}
    for key in CSS_CAP_KEYS:
        actual = int(css_metrics.get(key, 0))
        prev = old_css.get(key) if has_old else None
        if prev is not None and actual > prev and not allow_increase:
            blocked.append(f"css_health.{key}: {actual} > previous cap {prev}")
            new_css[key] = prev
        else:
            new_css[key] = actual
    return new_css, blocked


def print_css_report(css_metrics: dict[str, Any], baseline: dict[str, Any]) -> None:
    caps = baseline.get("css_health", {})
    print(f"\nCSS health (`assets/app.css`, {css_metrics.get('loc', 0)} lines):")
    for key in CSS_CAP_KEYS:
        actual = css_metrics.get(key, 0)
        cap = caps.get(key)
        cap_s = str(cap) if cap is not None else "-"
        mark = "OK" if (cap is None or actual <= cap) else "FAIL"
        slack = f" (slack -{cap - actual})" if (cap is not None and actual < cap) else ""
        print(f"  [{mark:4s}] {key:26s} {actual:5d} / {cap_s}{slack}")
    if css_metrics.get("unused_token_list"):
        print(f"  Unused CSS tokens: {', '.join(css_metrics['unused_token_list'][:10])}")
    if css_metrics.get("unused_class_list"):
        print(
            f"  Sample unreferenced classes ({css_metrics['unused_classes']} total): "
            f"{', '.join(css_metrics['unused_class_list'][:12])}"
        )
