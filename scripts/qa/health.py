"""Ratcheted structural health and anti-retreading checks for autocrank.

Stdlib-only. Checks structural coupling smells (module DAG/SCC cycles, layer boundaries,
per-file cross-subsystem fan-out), per-function complexity/nesting ceilings, suppression debt
(`clippy::too_many_lines` and `#[allow(...)]`), CSS hygiene, and anti-retreading invariants
backed by `scripts/health-baseline.json`. File line counts are reported for visibility without
hard LOC gates.
"""

from __future__ import annotations

import json
import re
from collections import Counter
from pathlib import Path
from typing import Any

from qa import REPO_ROOT, SCRIPTS_DIR
from qa.css_health import (
    collect_css_metrics,
    evaluate_css_metrics,
    print_css_report,
    update_css_baseline,
)
from qa.js_health import scan_js_tree
from qa.rust_lexer import (
    prod_line_count,
    strip_comments_and_strings,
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
    "src": None,
    "assets_js": None,
    "scripts": None,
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
_RAW_GIT_COMMAND_RE = re.compile(r'\bCommand::new\s*\(\s*"git"\s*\)')
_RAW_GIT_ALLOWLIST = frozenset({
    "src/git.rs",
    "src/fsutil.rs",
    "src/workspace/init.rs",
    "src/test_support.rs",
})
_EXPECT_LINT_RE = re.compile(r"#!?\[expect\(([^]]+)\)", re.DOTALL)
_TEST_FN_RE = re.compile(r"#\[(?:tokio::)?test(?:\([^)]*\))?\]")

__all__ = [
    "BASELINE_PATH",
    "collect_metrics",
    "evaluate_baseline",
    "print_report",
    "prod_line_count",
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
        "raw_git_command": [],
        "duplicate_js_globals": [],
        "js_unused_exports": [],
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

        if any(rel.startswith(pref) for pref in TEST_ONLY_PREFIXES) or rel.endswith("/tests.rs"):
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
        if rel not in _RAW_GIT_ALLOWLIST:
            for m in _RAW_GIT_COMMAND_RE.finditer(comment_stripped):
                hits["raw_git_command"].append(f"{rel}:{_line_of(comment_stripped, m.start())}")

    # Also count E2E tests in tests/ for the scorecard
    tests_dir = repo_root / "tests"
    if tests_dir.is_dir():
        for p in sorted(tests_dir.rglob("*.rs")):
            rel = p.relative_to(repo_root).as_posix()
            t_cnt = len(_TEST_FN_RE.findall(p.read_text(encoding="utf-8")))
            if t_cnt:
                test_fn_counts[rel] = t_cnt

    # 2. First-party JS under assets/js/
    scan_js_tree(repo_root, file_locs, raw_locs, hits)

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
        "css_health": collect_css_metrics(repo_root),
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
    if "css_health" in metrics:
        failures.extend(evaluate_css_metrics(metrics["css_health"], baseline))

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
    if "css_health" in metrics:
        css_updated, css_blocked = update_css_baseline(
            metrics["css_health"],
            old,
            had_existing_baseline=had_existing_baseline,
            allow_increase=allow_increase,
        )
        blocked.extend(css_blocked)
        updated["css_health"] = css_updated
    if not blocked:
        baseline_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
    return updated, blocked


def _collect_ratchet_slack(metrics: dict[str, Any], baseline: dict[str, Any]) -> list[str]:
    slack: list[str] = []
    for rel, cap in sorted(baseline.get("grandfathered_files", {}).items()):
        actual = metrics["file_locs"].get(rel)
        if actual is not None and actual < cap:
            slack.append(f"file {rel}: {actual} < {cap} (-{cap - actual})")
    for key, cap in sorted(baseline.get("counts", {}).items()):
        actual = metrics["counts"].get(key, 0)
        if actual < cap:
            slack.append(f"count {key}: {actual} < {cap} (-{cap - actual})")
    mg = metrics.get("rust_metrics", {}).get("module_graph", {})
    for key, cap in sorted(baseline.get("module_graph", {}).items()):
        if isinstance(cap, int):
            actual = mg.get(key, 0)
            if actual < cap:
                slack.append(f"dag {key}: {actual} < {cap} (-{cap - actual})")
    file_fanout = mg.get("file_fanout", {})
    for rel, cap in sorted(baseline.get("grandfathered_fanout", {}).items()):
        actual = file_fanout.get(rel)
        if actual is not None and actual < cap:
            slack.append(f"fanout {rel}: {actual} < {cap} (-{cap - actual})")
    fns = metrics.get("rust_metrics", {}).get("functions", {})
    for key, cap in sorted(baseline.get("grandfathered_cognitive", {}).items()):
        actual = fns.get(key, (cap, 0))[0]
        if actual < cap:
            slack.append(f"cognitive {key}: {actual} < {cap} (-{cap - actual})")
    for key, cap in sorted(baseline.get("grandfathered_nesting", {}).items()):
        actual = fns.get(key, (0, cap))[1]
        if actual < cap:
            slack.append(f"nesting {key}: {actual} < {cap} (-{cap - actual})")
    css = metrics.get("css_health", {})
    for key, cap in sorted(baseline.get("css_health", {}).items()):
        if isinstance(cap, int):
            actual = css.get(key, 0)
            if actual < cap:
                slack.append(f"css {key}: {actual} < {cap} (-{cap - actual})")
    return slack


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
        slack = f" (slack -{cap - actual})" if actual < cap else ""
        print(f"  [{mark:4s}] {key:30s} {actual:3d} / {cap:<3d}{slack}")

    if "rust_metrics" in metrics:
        print_rust_report(metrics["rust_metrics"], baseline)
    if "css_health" in metrics:
        print_css_report(metrics["css_health"], baseline)

    slack_items = _collect_ratchet_slack(metrics, baseline)
    if slack_items:
        print(f"\nRatchet slack ({len(slack_items)} caps can be tightened via --update-baseline):")
        for item in slack_items[:15]:
            print(f"  - {item}")
        if len(slack_items) > 15:
            print(f"  ... and {len(slack_items) - 15} more")

    print("\n#[expect(...)] breakdown across src/:")
    for lint, cnt in metrics["expect_lints"].items():
        print(f"  {cnt:3d}  {lint}")

    total_tests = sum(metrics["test_fn_counts"].values())
    print(f"\nTests: {total_tests} total across {len(metrics['test_fn_counts'])} files")
    top_tests = sorted(metrics["test_fn_counts"].items(), key=lambda kv: (-kv[1], kv[0]))[:8]
    for rel, cnt in top_tests:
        print(f"  {cnt:3d}  {rel}")
