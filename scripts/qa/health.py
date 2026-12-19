"""Ratcheted structural health and anti-retreading checks for autocrank.

Stdlib-only. Checks file-size circuit breakers (non-test LOC for `src/`, total LOC for
`scripts/`; `assets/js/` is uncapped to avoid global-state sprawl), suppression debt
(`clippy::too_many_lines` and `#[allow(...)]`), and concrete anti-retreading invariants backed
by `scripts/health-baseline.json`.
"""

from __future__ import annotations

import json
import re
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

from qa import REPO_ROOT, SCRIPTS_DIR
from qa.rust_lexer import (
    prod_line_count,
    strip_comments_and_strings,
    strip_rust_tests,
    strip_rust_tests_with_spans,
)
from qa.rust_metrics import (
    collect_rust_metrics,
    evaluate_rust_metrics,
    print_rust_report,
    update_rust_baseline,
)

BASELINE_PATH = SCRIPTS_DIR / "health-baseline.json"
TEST_ONLY_PREFIXES = ("src/web/tests/",)

_DEFAULT_CEILINGS: dict[str, int | None] = {
    "src": 2500,
    "assets_js": None,
    "scripts": 550,
}

_TOO_MANY_LINES_RE = re.compile(r"#!?\[expect\([^]]*\bclippy::too_many_lines\b", re.DOTALL)
_ALLOW_ATTR_RE = re.compile(r"#!?\[allow\(")
_SWALLOWED_RUN_GIT_RE = re.compile(r"\blet\s+_\s*=\s*(?:self\.)?run_git\w*\b")
_STRICT_LOADER_UNWRAP_RE = re.compile(
    r"\b(?:read_evidence_strict|load_evidence_strict|load_library_index_strict|load_local_settings_file_strict)"
    r"\s*\([^;{}]*?\)\s*\.unwrap_or_default\s*\(",
    re.DOTALL,
)
_SERDE_UNWRAP_RE = re.compile(
    r"\b(?:toml|serde_json)::from_str\s*(?:::<[^>]+>)?\s*\([^;{}]*?\)\s*(?:\.ok\s*\(\s*\)\s*)?\.unwrap_or_default\s*\(",
    re.DOTALL,
)
_HTML_ESCAPER_RE = re.compile(r"\bfn\s+(?:esc|esc_html|html_escape|escape_html)\s*\(")
_EXPECT_LINT_RE = re.compile(r"#!?\[expect\(([^]]+)\)", re.DOTALL)
_TEST_FN_RE = re.compile(r"#\[(?:tokio::)?test(?:\([^)]*\))?\]")

_JS_TOP_FN_RE = re.compile(r"^(?:async\s+)?function\s+([A-Za-z0-9_$]+)\s*\(", re.MULTILINE)
_JS_NS_EXPORT_RE = re.compile(
    r"(?<![.$\w])window\s*\.\s*Autocrank\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*=(?!=)\s*(?:(?:async\s+)?function\b|\{)"
)
_JS_ALLOWED_WINDOW_WRITES = frozenset({
    "Autocrank",
    "location",
    "onload",
    "onerror",
    "onbeforeunload",
})
_JS_WIN_DOT_WRITE_RE = re.compile(
    r"(?<![.$\w])(?:window|globalThis)\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:=(?!=)|(?:&&|\|\||\?\?|[+\-*/%&|^])=)"
)
_JS_WIN_BRACKET_OPEN_RE = re.compile(r"(?<![.$\w])(?:window|globalThis)\s*\[")
_JS_ASSIGN_OP_RE = re.compile(r"\s*(?:=(?!=)|(?:&&|\|\||\?\?|[+\-*/%&|^])=)")
_JS_WIN_OBJ_MUTATE_RE = re.compile(
    r"(?<![.$\w])Object\s*\.\s*(?:defineProperty|defineProperties|assign)\s*\(\s*(?:window|globalThis)\b"
)
_JS_REGEX_PREFIX_KW = frozenset({
    "return", "case", "throw", "in", "of", "typeof", "void",
    "delete", "new", "else", "do", "yield", "await",
})
_JS_REGEX_PREFIX_CH = frozenset("([,{;:?!&|^~+-*%=<>")


def _strip_js_comments_and_strings(src: str) -> str:
    """Blank JS comments, string/regex literals, and template text while preserving newlines."""
    out: list[str] = []
    n = len(src)
    i = 0
    prev_ch = ""
    prev_word = ""
    tpl_brace_stack: list[int] = []

    def push_blank(ch: str) -> None:
        out.append("\n" if ch == "\n" else " ")

    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""

        if ch == "/" and nxt == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue
        if ch == "/" and nxt == "*":
            out.extend((" ", " "))
            i += 2
            while i < n:
                if src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    out.extend((" ", " "))
                    i += 2
                    break
                push_blank(src[i])
                i += 1
            continue
        if ch in ("'", '"'):
            quote = ch
            out.append(" ")
            i += 1
            while i < n:
                c = src[i]
                if c == "\\" and i + 1 < n:
                    push_blank(c)
                    push_blank(src[i + 1])
                    i += 2
                    continue
                push_blank(c)
                i += 1
                if c == quote:
                    break
            prev_ch = quote
            prev_word = ""
            continue
        if ch == "`" or (ch == "}" and tpl_brace_stack and tpl_brace_stack[-1] == 0):
            if ch == "}":
                tpl_brace_stack.pop()
            out.append(" ")
            i += 1
            while i < n:
                c = src[i]
                if c == "\\" and i + 1 < n:
                    push_blank(c)
                    push_blank(src[i + 1])
                    i += 2
                    continue
                if c == "$" and i + 1 < n and src[i + 1] == "{":
                    out.extend((" ", " "))
                    i += 2
                    tpl_brace_stack.append(0)
                    prev_ch = "{"
                    prev_word = ""
                    break
                push_blank(c)
                i += 1
                if c == "`":
                    prev_ch = "`"
                    prev_word = ""
                    break
            continue
        if ch == "/" and (
            prev_ch == "" or prev_ch in _JS_REGEX_PREFIX_CH or prev_word in _JS_REGEX_PREFIX_KW
        ):
            out.append(" ")
            i += 1
            in_class = False
            while i < n:
                c = src[i]
                if c == "\\" and i + 1 < n:
                    push_blank(c)
                    push_blank(src[i + 1])
                    i += 2
                    continue
                if c == "[":
                    in_class = True
                elif c == "]":
                    in_class = False
                push_blank(c)
                i += 1
                if c == "/" and not in_class:
                    while i < n and src[i].isalpha():
                        out.append(" ")
                        i += 1
                    break
                if c == "\n":
                    break
            prev_ch = "/"
            prev_word = ""
            continue

        if tpl_brace_stack:
            if ch == "{":
                tpl_brace_stack[-1] += 1
            elif ch == "}":
                tpl_brace_stack[-1] -= 1

        out.append(ch)
        if ch.isalnum() or ch in ("_", "$"):
            start = i
            i += 1
            while i < n and (src[i].isalnum() or src[i] in ("_", "$")):
                out.append(src[i])
                i += 1
            prev_word = src[start:i]
            prev_ch = prev_word[-1]
            continue
        if not ch.isspace():
            prev_ch = ch
            prev_word = ""
        i += 1

    return "".join(out)


def _find_js_window_bracket_writes(stripped: str) -> list[int]:
    """Return start offsets of `window[...] = ...` / `globalThis[...] = ...` writes (supports nested brackets)."""
    offsets: list[int] = []
    n = len(stripped)
    for m in _JS_WIN_BRACKET_OPEN_RE.finditer(stripped):
        depth = 1
        j = m.end()
        while j < n and depth > 0:
            if stripped[j] == "[":
                depth += 1
            elif stripped[j] == "]":
                depth -= 1
            j += 1
        if depth == 0 and _JS_ASSIGN_OP_RE.match(stripped, j):
            offsets.append(m.start())
    return offsets

__all__ = [
    "BASELINE_PATH",
    "collect_metrics",
    "evaluate_baseline",
    "print_report",
    "prod_line_count",
    "strip_rust_tests",
    "update_baseline_file",
]


def _line_of(src: str, pos: int) -> int:
    return src.count("\n", 0, pos) + 1


def collect_metrics(repo_root: Path = REPO_ROOT) -> dict[str, Any]:
    file_locs: dict[str, int] = {}
    raw_locs: dict[str, int] = {}
    test_fn_counts: dict[str, int] = {}
    expect_lints: Counter[str] = Counter()
    rust_code_only: dict[str, str] = {}

    hits: dict[str, list[str]] = {
        "too_many_lines_expect": [],
        "allow_attrs": [],
        "swallowed_run_git": [],
        "strict_loader_unwrap_default": [],
        "serde_unwrap_default": [],
        "duplicate_html_escaper": [],
        "duplicate_js_globals": [],
        "js_window_globals": [],
    }

    # 1. Rust sources under src/
    for p in sorted((repo_root / "src").rglob("*.rs")):
        rel = p.relative_to(repo_root).as_posix()
        raw = p.read_text(encoding="utf-8")
        raw_locs[rel] = len(raw.splitlines())
        t_cnt = len(_TEST_FN_RE.findall(raw))
        if t_cnt:
            test_fn_counts[rel] = t_cnt

        for em in _EXPECT_LINT_RE.finditer(raw):
            first = em.group(1).split(",", 1)[0].strip()
            if first:
                expect_lints[first] += 1

        if any(rel.startswith(pref) for pref in TEST_ONLY_PREFIXES):
            continue

        prod, spans = strip_rust_tests_with_spans(raw)
        comment_stripped, code_only = strip_comments_and_strings(prod)
        file_locs[rel] = prod_line_count(raw, prod, spans)
        rust_code_only[rel] = code_only

        for m in _TOO_MANY_LINES_RE.finditer(comment_stripped):
            hits["too_many_lines_expect"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")
        for m in _ALLOW_ATTR_RE.finditer(comment_stripped):
            hits["allow_attrs"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")
        for m in _SWALLOWED_RUN_GIT_RE.finditer(comment_stripped):
            hits["swallowed_run_git"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")
        for m in _STRICT_LOADER_UNWRAP_RE.finditer(comment_stripped):
            hits["strict_loader_unwrap_default"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")
        for m in _SERDE_UNWRAP_RE.finditer(comment_stripped):
            hits["serde_unwrap_default"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")
        if rel != "src/markdown.rs":
            for m in _HTML_ESCAPER_RE.finditer(comment_stripped):
                hits["duplicate_html_escaper"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")

    # Also count E2E tests in tests/ for the scorecard
    tests_dir = repo_root / "tests"
    if tests_dir.is_dir():
        for p in sorted(tests_dir.rglob("*.rs")):
            rel = p.relative_to(repo_root).as_posix()
            t_cnt = len(_TEST_FN_RE.findall(p.read_text(encoding="utf-8")))
            if t_cnt:
                test_fn_counts[rel] = t_cnt

    # 2. First-party JS under assets/js/
    js_defs: dict[str, list[str]] = defaultdict(list)
    js_dir = repo_root / "assets" / "js"
    if js_dir.is_dir():
        for p in sorted(js_dir.glob("*.js")):
            rel = p.relative_to(repo_root).as_posix()
            raw = p.read_text(encoding="utf-8")
            loc = len(raw.splitlines())
            file_locs[rel] = loc
            raw_locs[rel] = loc
            stripped = _strip_js_comments_and_strings(raw)
            seen_in_file: set[str] = set()
            for prefix, pat in (("", _JS_TOP_FN_RE), ("Autocrank.", _JS_NS_EXPORT_RE)):
                for m in pat.finditer(stripped):
                    sym = prefix + m.group(1)
                    if sym not in seen_in_file:
                        seen_in_file.add(sym)
                        js_defs[sym].append(f"{rel}:{_line_of(stripped, m.start())}")
            for m in _JS_WIN_DOT_WRITE_RE.finditer(stripped):
                prop = m.group(1)
                if prop not in _JS_ALLOWED_WINDOW_WRITES:
                    hits["js_window_globals"].append(f"{rel}:{_line_of(stripped, m.start())} (window.{prop})")
            for pos in _find_js_window_bracket_writes(stripped):
                hits["js_window_globals"].append(f"{rel}:{_line_of(stripped, pos)} (window[...])")
            for m in _JS_WIN_OBJ_MUTATE_RE.finditer(stripped):
                hits["js_window_globals"].append(f"{rel}:{_line_of(stripped, m.start())} (Object.*(window))")
    for sym, locs in sorted(js_defs.items()):
        if len(locs) > 1:
            hits["duplicate_js_globals"].append(f"{sym} ({', '.join(locs)})")

    # 3. Tooling scripts under scripts/
    scripts_dir = repo_root / "scripts"
    for pattern in ("*.sh", "**/*.py"):
        for p in sorted(scripts_dir.glob(pattern)):
            if "__pycache__" in p.parts:
                continue
            rel = p.relative_to(repo_root).as_posix()
            loc = len(p.read_text(encoding="utf-8").splitlines())
            file_locs[rel] = loc
            raw_locs[rel] = loc

    return {
        "file_locs": file_locs,
        "raw_locs": raw_locs,
        "rust_metrics": collect_rust_metrics(rust_code_only),
        "hits": hits,
        "counts": {k: len(v) for k, v in hits.items()},
        "test_fn_counts": test_fn_counts,
        "expect_lints": dict(expect_lints.most_common()),
    }


def _tree_of(rel: str) -> str:
    if rel.startswith("src/"):
        return "src"
    if rel.startswith("assets/js/"):
        return "assets_js"
    return "scripts"


def evaluate_baseline(
    metrics: dict[str, Any],
    baseline: dict[str, Any],
) -> list[str]:
    failures: list[str] = []
    defaults: dict[str, int | None] = baseline.get("default_ceilings", {})
    grandfathered: dict[str, int] = baseline.get("grandfathered_files", {})
    count_caps: dict[str, int] = baseline.get("counts", {})

    for rel, loc in sorted(metrics["file_locs"].items()):
        tree = _tree_of(rel)
        cap = grandfathered.get(rel, defaults.get(tree))
        if cap is None:
            continue
        if loc > cap:
            kind = "grandfathered cap" if rel in grandfathered else f"{tree} default ceiling"
            failures.append(f"LOC: {rel} is {loc} lines (> {cap} {kind})")

    for rel in sorted(grandfathered):
        if rel not in metrics["file_locs"]:
            failures.append(f"STALE BASELINE: {rel} no longer exists (run --update-baseline)")

    for key, cap in sorted(count_caps.items()):
        actual = metrics["counts"].get(key, 0)
        if actual > cap:
            sample = ", ".join(metrics["hits"].get(key, [])[:6])
            failures.append(f"RATCHET {key}: {actual} > baseline {cap} ({sample})")

    if "rust_metrics" in metrics:
        failures.extend(evaluate_rust_metrics(metrics["rust_metrics"], baseline))

    return failures


def update_baseline_file(
    metrics: dict[str, Any],
    baseline_path: Path = BASELINE_PATH,
    *,
    allow_increase: bool = False,
) -> tuple[dict[str, Any], list[str]]:
    had_existing_baseline = baseline_path.is_file()
    if had_existing_baseline:
        old = json.loads(baseline_path.read_text(encoding="utf-8"))
    else:
        old = {
            "default_ceilings": dict(_DEFAULT_CEILINGS),
            "grandfathered_files": {},
            "counts": {},
        }

    defaults: dict[str, int | None] = old.get("default_ceilings", dict(_DEFAULT_CEILINGS))
    old_gf: dict[str, int] = old.get("grandfathered_files", {})
    old_counts: dict[str, int] = old.get("counts", {})
    blocked: list[str] = []

    new_gf: dict[str, int] = {}
    for rel, loc in sorted(metrics["file_locs"].items()):
        tree = _tree_of(rel)
        default_cap = defaults.get(tree)
        if default_cap is None:
            continue
        if loc > default_cap:
            prev = old_gf.get(rel, default_cap)
            if loc > prev and not allow_increase and had_existing_baseline:
                blocked.append(f"{rel}: {loc} > previous cap {prev}")
                new_gf[rel] = prev
            else:
                new_gf[rel] = loc

    new_counts: dict[str, int] = {}
    for key, actual in sorted(metrics["counts"].items()):
        prev = old_counts.get(key)
        if prev is not None and actual > prev and not allow_increase:
            blocked.append(f"{key}: {actual} > previous cap {prev}")
            new_counts[key] = prev
        else:
            new_counts[key] = actual

    updated: dict[str, Any] = {
        "default_ceilings": defaults,
        "grandfathered_files": new_gf,
        "counts": new_counts,
    }
    if "rust_metrics" in metrics:
        rust_updated, rust_blocked = update_rust_baseline(
            metrics["rust_metrics"],
            old,
            had_existing_baseline=had_existing_baseline,
            allow_increase=allow_increase,
        )
        blocked.extend(rust_blocked)
        updated.update(rust_updated)
    if not blocked:
        baseline_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
    return updated, blocked


def print_report(metrics: dict[str, Any], baseline: dict[str, Any]) -> None:
    print("=== autocrank repo-health scorecard ===")
    defaults: dict[str, int | None] = baseline.get("default_ceilings", {})
    grandfathered: dict[str, int] = baseline.get("grandfathered_files", {})
    for label, prefix in (("src/ (non-test LOC)", "src/"), ("assets/js/", "assets/js/"), ("scripts/", "scripts/")):
        rows = [(loc, rel) for rel, loc in metrics["file_locs"].items() if rel.startswith(prefix)]
        rows.sort(reverse=True)
        total = sum(loc for loc, _ in rows)
        print(f"\n{label}: {len(rows)} files, {total} lines")
        for loc, rel in rows[:8]:
            cap = grandfathered.get(rel, defaults.get(_tree_of(rel)))
            cap_str = f"{cap:<5d}" if cap is not None else "none "
            raw = metrics["raw_locs"].get(rel, loc)
            extra = f" (total {raw})" if raw != loc else ""
            print(f"  {loc:5d} / {cap_str}  {rel}{extra}")

    print("\nRatchet counters (actual / cap):")
    for key, cap in sorted(baseline.get("counts", {}).items()):
        actual = metrics["counts"].get(key, 0)
        mark = "OK" if actual <= cap else "FAIL"
        print(f"  [{mark:4s}] {key:30s} {actual:3d} / {cap:<3d}")

    if "rust_metrics" in metrics:
        print_rust_report(metrics["rust_metrics"], baseline)

    print("\n#[expect(...)] breakdown across src/:")
    for lint, cnt in metrics["expect_lints"].items():
        print(f"  {cnt:3d}  {lint}")

    total_tests = sum(metrics["test_fn_counts"].values())
    print(f"\nTests: {total_tests} total across {len(metrics['test_fn_counts'])} files")
    top_tests = sorted(metrics["test_fn_counts"].items(), key=lambda kv: (-kv[1], kv[0]))[:8]
    for rel, cnt in top_tests:
        print(f"  {cnt:3d}  {rel}")
