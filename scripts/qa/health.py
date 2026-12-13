"""Ratcheted structural health and anti-retreading checks for autocrank.

Stdlib-only. Checks file-size ceilings (non-test LOC for `src/`, total LOC for
`assets/js/` and `scripts/`), suppression debt (`clippy::too_many_lines` and
`#[allow(...)]`), and concrete anti-retreading invariants backed by
`scripts/health-baseline.json`.
"""

from __future__ import annotations

import json
import re
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

from qa import REPO_ROOT, SCRIPTS_DIR

BASELINE_PATH = SCRIPTS_DIR / "health-baseline.json"
TEST_ONLY_PREFIXES = ("src/web/tests/",)

_CFG_TEST_RE = re.compile(r"#\[\s*cfg\(\s*test\s*\)\s*\]")
_MOD_HEADER_RE = re.compile(r"\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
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
_JS_WIN_EXPORT_RE = re.compile(
    r"\bwindow\.(autocrank[A-Za-z0-9_$]*)\s*=(?!=)\s*(?!null\b|false\b|true\b|undefined\b)"
)
_JS_WIN_DUNDER_FN_RE = re.compile(
    r"\bwindow\.(__autocrank[A-Za-z0-9_$]*)\s*=(?!=)\s*(?:async\s+)?function\b"
)


def _skip_rust_string_or_comment(src: str, idx: int) -> int | None:
    """Advance past a Rust comment or string/char literal starting at `idx`, or return None."""
    n = len(src)
    ch = src[idx]
    if ch == "/" and idx + 1 < n:
        nxt = src[idx + 1]
        if nxt == "/":
            nl = src.find("\n", idx + 2)
            return n if nl == -1 else nl + 1
        if nxt == "*":
            depth = 1
            j = idx + 2
            while j + 1 < n and depth > 0:
                if src[j : j + 2] == "/*":
                    depth += 1
                    j += 2
                elif src[j : j + 2] == "*/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            return j
    if ch == '"':
        j = idx + 1
        while j < n:
            if src[j] == "\\":
                j += 2
            elif src[j] == '"':
                return j + 1
            else:
                j += 1
        return n
    if ch == "r" and idx + 1 < n and src[idx + 1] in ('"', "#"):
        hashes = 0
        j = idx + 1
        while j < n and src[j] == "#":
            hashes += 1
            j += 1
        if j < n and src[j] == '"':
            end_tok = '"' + ("#" * hashes)
            end = src.find(end_tok, j + 1)
            return n if end == -1 else end + len(end_tok)
    if ch == "'":
        # Distinguish char literals ('a', '\n', '\x7f') from lifetimes ('a)
        if idx + 2 < n and src[idx + 1] == "\\":
            end = src.find("'", idx + 3)
            if end != -1 and end - idx <= 10:
                return end + 1
        elif idx + 2 < n and src[idx + 2] == "'":
            return idx + 3
    return None


def _find_matching_brace(src: str, open_idx: int) -> int:
    """Return index immediately after the `}` matching `{` at `open_idx`."""
    n = len(src)
    depth = 1
    i = open_idx + 1
    while i < n and depth > 0:
        skipped = _skip_rust_string_or_comment(src, i)
        if skipped is not None:
            i = skipped
            continue
        if src[i] == "{":
            depth += 1
        elif src[i] == "}":
            depth -= 1
        i += 1
    return i


def _skip_rust_attributes(src: str, idx: int) -> int:
    """Skip whitespace and stacked `#[...]` attributes following `#[cfg(test)]`."""
    n = len(src)
    i = idx
    while i < n:
        while i < n and src[i].isspace():
            i += 1
        if i + 1 < n and src[i : i + 2] == "#[":
            depth = 1
            i += 2
            while i < n and depth > 0:
                skipped = _skip_rust_string_or_comment(src, i)
                if skipped is not None:
                    i = skipped
                    continue
                if src[i] == "[":
                    depth += 1
                elif src[i] == "]":
                    depth -= 1
                i += 1
            continue
        break
    return i


def _strip_rust_tests_impl(src: str) -> tuple[str, list[tuple[int, int]]]:
    """Remove `#[cfg(test)]` modules/items (keeping line numbers) and return removed spans."""
    n = len(src)
    out: list[str] = []
    spans: list[tuple[int, int]] = []
    i = 0
    while i < n:
        skipped = _skip_rust_string_or_comment(src, i)
        if skipped is not None:
            out.append(src[i:skipped])
            i = skipped
            continue
        m = _CFG_TEST_RE.match(src, i)
        if not m:
            out.append(src[i])
            i += 1
            continue
        j = _skip_rust_attributes(src, m.end())
        mod_m = _MOD_HEADER_RE.match(src, j)
        if mod_m:
            end = _find_matching_brace(src, mod_m.end() - 1)
        else:
            # Single test-gated item (use/mod decl, fn/struct/impl block, or struct field)
            end = j
            while end < n:
                sk = _skip_rust_string_or_comment(src, end)
                if sk is not None:
                    end = sk
                    continue
                ch = src[end]
                if ch == "{":
                    end = _find_matching_brace(src, end)
                    break
                if ch in (";", ","):
                    end += 1
                    break
                end += 1
        spans.append((i, end))
        removed = src[i:end]
        out.append("\n" * removed.count("\n"))
        i = end
    return "".join(out), spans


def strip_rust_tests(src: str) -> str:
    """Remove `#[cfg(test)]` modules and test-gated items while keeping line numbers intact."""
    stripped, _ = _strip_rust_tests_impl(src)
    return stripped


def prod_line_count(raw: str, stripped: str, removed_spans: list[tuple[int, int]] | None = None) -> int:
    """Exact line count of `raw` excluding lines inside stripped `#[cfg(test)]` blocks."""
    if removed_spans is None:
        stripped, removed_spans = _strip_rust_tests_impl(raw)
    raw_lines = raw.splitlines(keepends=True)
    stripped_lines = stripped.splitlines()
    is_prod: list[bool] = []
    pos = 0
    span_idx = 0
    n_spans = len(removed_spans)
    for idx, full_line in enumerate(raw_lines):
        line_start = pos
        line_body = full_line.rstrip("\r\n")
        line_end = line_start + len(line_body)
        pos += len(full_line)

        while span_idx < n_spans and removed_spans[span_idx][1] < line_start:
            span_idx += 1

        covered = False
        k = span_idx
        while k < n_spans and removed_spans[k][0] <= line_end:
            s, e = removed_spans[k]
            if s <= line_start and line_end <= e:
                covered = True
                break
            k += 1

        if covered:
            is_prod.append(False)
        else:
            s_line = stripped_lines[idx] if idx < len(stripped_lines) else ""
            # Keep untouched blank lines; drop lines whose only content was removed by stripping
            is_prod.append(line_body == "" or s_line.strip() != "")

    # Exclude blank separator lines immediately preceding a stripped trailing `mod tests`
    end = len(raw_lines)
    saw_tail_test = False
    while end > 0 and not is_prod[end - 1]:
        saw_tail_test = True
        end -= 1
    if saw_tail_test:
        while end > 0 and raw_lines[end - 1].strip() == "":
            is_prod[end - 1] = False
            end -= 1
    return sum(1 for keep in is_prod if keep)


def _strip_rust_comments(src: str) -> str:
    """Replace Rust comments with spaces (preserving newlines) so scans ignore doc comments."""
    n = len(src)
    out: list[str] = []
    i = 0
    while i < n:
        if src[i] == "/" and i + 1 < n and src[i + 1] in ("/", "*"):
            end = _skip_rust_string_or_comment(src, i)
            assert end is not None
            seg = src[i:end]
            out.append("".join("\n" if c == "\n" else " " for c in seg))
            i = end
            continue
        if src[i] in ('"', "'", "r"):
            end = _skip_rust_string_or_comment(src, i)
            if end is not None:
                out.append(src[i:end])
                i = end
                continue
        out.append(src[i])
        i += 1
    return "".join(out)


def _line_of(src: str, pos: int) -> int:
    return src.count("\n", 0, pos) + 1


def collect_metrics(repo_root: Path = REPO_ROOT) -> dict[str, Any]:
    file_locs: dict[str, int] = {}
    raw_locs: dict[str, int] = {}
    test_fn_counts: dict[str, int] = {}
    expect_lints: Counter[str] = Counter()

    hits: dict[str, list[str]] = {
        "too_many_lines_expect": [],
        "allow_attrs": [],
        "swallowed_run_git": [],
        "strict_loader_unwrap_default": [],
        "serde_unwrap_default": [],
        "duplicate_html_escaper": [],
        "duplicate_js_globals": [],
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

        prod, spans = _strip_rust_tests_impl(raw)
        code = _strip_rust_comments(prod)
        file_locs[rel] = prod_line_count(raw, prod, spans)

        for m in _TOO_MANY_LINES_RE.finditer(code):
            hits["too_many_lines_expect"].append(f"{rel}:{_line_of(code, m.start())}")
        for m in _ALLOW_ATTR_RE.finditer(code):
            hits["allow_attrs"].append(f"{rel}:{_line_of(code, m.start())}")
        for m in _SWALLOWED_RUN_GIT_RE.finditer(code):
            hits["swallowed_run_git"].append(f"{rel}:{_line_of(code, m.start())}")
        for m in _STRICT_LOADER_UNWRAP_RE.finditer(code):
            hits["strict_loader_unwrap_default"].append(f"{rel}:{_line_of(code, m.start())}")
        for m in _SERDE_UNWRAP_RE.finditer(code):
            hits["serde_unwrap_default"].append(f"{rel}:{_line_of(code, m.start())}")
        if rel != "src/markdown.rs":
            for m in _HTML_ESCAPER_RE.finditer(code):
                hits["duplicate_html_escaper"].append(f"{rel}:{_line_of(code, m.start())}")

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
            seen_in_file: set[str] = set()
            for pat in (_JS_TOP_FN_RE, _JS_WIN_EXPORT_RE, _JS_WIN_DUNDER_FN_RE):
                for m in pat.finditer(raw):
                    sym = m.group(1)
                    if sym not in seen_in_file:
                        seen_in_file.add(sym)
                        js_defs[sym].append(f"{rel}:{_line_of(raw, m.start())}")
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
    defaults: dict[str, int] = baseline["default_ceilings"]
    grandfathered: dict[str, int] = baseline.get("grandfathered_files", {})
    count_caps: dict[str, int] = baseline.get("counts", {})

    for rel, loc in sorted(metrics["file_locs"].items()):
        tree = _tree_of(rel)
        cap = grandfathered.get(rel, defaults[tree])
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

    return failures


def update_baseline_file(
    metrics: dict[str, Any],
    baseline_path: Path = BASELINE_PATH,
    *,
    allow_increase: bool = False,
) -> tuple[dict[str, Any], list[str]]:
    if baseline_path.is_file():
        old = json.loads(baseline_path.read_text(encoding="utf-8"))
    else:
        old = {
            "default_ceilings": {"src": 1000, "assets_js": 1000, "scripts": 550},
            "grandfathered_files": {},
            "counts": {},
        }

    defaults: dict[str, int] = old["default_ceilings"]
    old_gf: dict[str, int] = old.get("grandfathered_files", {})
    old_counts: dict[str, int] = old.get("counts", {})
    blocked: list[str] = []

    new_gf: dict[str, int] = {}
    for rel, loc in sorted(metrics["file_locs"].items()):
        tree = _tree_of(rel)
        default_cap = defaults[tree]
        if loc > default_cap:
            prev = old_gf.get(rel, default_cap)
            if loc > prev and not allow_increase and old_gf:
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

    updated = {
        "default_ceilings": defaults,
        "grandfathered_files": new_gf,
        "counts": new_counts,
    }
    if not blocked:
        baseline_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
    return updated, blocked


def print_report(metrics: dict[str, Any], baseline: dict[str, Any]) -> None:
    print("=== autocrank repo-health scorecard ===")
    for label, prefix in (("src/ (non-test LOC)", "src/"), ("assets/js/", "assets/js/"), ("scripts/", "scripts/")):
        rows = [(loc, rel) for rel, loc in metrics["file_locs"].items() if rel.startswith(prefix)]
        rows.sort(reverse=True)
        total = sum(loc for loc, _ in rows)
        print(f"\n{label}: {len(rows)} files, {total} lines")
        for loc, rel in rows[:8]:
            cap = baseline.get("grandfathered_files", {}).get(rel, baseline["default_ceilings"][_tree_of(rel)])
            raw = metrics["raw_locs"].get(rel, loc)
            extra = f" (total {raw})" if raw != loc else ""
            print(f"  {loc:5d} / {cap:<5d}  {rel}{extra}")

    print("\nRatchet counters (actual / cap):")
    for key, cap in sorted(baseline.get("counts", {}).items()):
        actual = metrics["counts"].get(key, 0)
        mark = "OK" if actual <= cap else "FAIL"
        print(f"  [{mark:4s}] {key:30s} {actual:3d} / {cap:<3d}")

    print("\n#[expect(...)] breakdown across src/:")
    for lint, cnt in metrics["expect_lints"].items():
        print(f"  {cnt:3d}  {lint}")

    total_tests = sum(metrics["test_fn_counts"].values())
    print(f"\nTests: {total_tests} total across {len(metrics['test_fn_counts'])} files")
    top_tests = sorted(metrics["test_fn_counts"].items(), key=lambda kv: (-kv[1], kv[0]))[:8]
    for rel, cnt in top_tests:
        print(f"  {cnt:3d}  {rel}")
