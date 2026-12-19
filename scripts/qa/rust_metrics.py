"""Per-function cognitive complexity, nesting depth, and Rust structural ratchets for autocrank.

Python 3.12+ stdlib-only. Pairs with `qa.rust_dag` to evaluate, ratchet, and report
module-DAG health and per-function cognitive/nesting ceilings in `scripts/health-baseline.json`.
"""

from __future__ import annotations

import re
from collections import defaultdict
from typing import Any

from qa.rust_dag import analyze_module_graph

DEFAULT_FUNCTION_CEILINGS: dict[str, int] = {
    "max_cognitive": 80,
    "max_nesting": 6,
}

DEFAULT_PURE_LEAVES: list[str] = ["git", "identifiers", "subprocess"]

_TOKEN_RE = re.compile(
    r"=>|->|&&|\|\||::"
    r"|'[A-Za-z_][A-Za-z0-9_]*"
    r"|[A-Za-z_][A-Za-z0-9_]*"
    r"|[{}()\[\]<>;,=|]"
)

_CLOSURE_PREV = frozenset({"=", "(", ",", "{", "=>", "return", "move", ""})


def _clean_impl_header(tokens: list[str]) -> str:
    """Compact an `impl ...` header (dropping leading generics and `where` clauses)."""
    out: list[str] = []
    i = 0
    n = len(tokens)
    if i < n and tokens[i] == "<":
        depth = 1
        i += 1
        while i < n and depth > 0:
            if tokens[i] == "<":
                depth += 1
            elif tokens[i] == ">":
                depth -= 1
            i += 1
    while i < n and tokens[i] != "where":
        tok = tokens[i]
        if tok in ("::", "<", ">", ","):
            if out:
                out[-1] = out[-1] + tok
        elif out and (out[-1].endswith("::") or out[-1].endswith("<")):
            out[-1] = out[-1] + tok
        else:
            out.append(tok)
        i += 1
    return " ".join(out).strip()


def _find_matching_token(tokens: list[str], open_idx: int, open_tok: str, close_tok: str) -> int:
    depth = 1
    i = open_idx + 1
    n = len(tokens)
    while i < n and depth > 0:
        t = tokens[i]
        if t == open_tok:
            depth += 1
        elif t == close_tok:
            depth -= 1
        i += 1
    return i - 1


def _find_fn_body_open(tokens: list[str], fn_idx: int) -> int | None:
    """Given index of `fn` keyword, return index of body `{` or None for bodyless decls."""
    n = len(tokens)
    i = fn_idx + 1
    if i >= n or not re.match(r"^[A-Za-z_]", tokens[i]):
        return None
    i += 1
    paren = 0
    bracket = 0
    while i < n:
        t = tokens[i]
        if t == "(":
            paren += 1
        elif t == ")" and paren > 0:
            paren -= 1
        elif t == "[":
            bracket += 1
        elif t == "]" and bracket > 0:
            bracket -= 1
        elif t == "{" and paren == 0 and bracket == 0:
            return i
        elif t == ";" and paren == 0 and bracket == 0:
            return None
        i += 1
    return None


def _score_fn_body(
    tokens: list[str],
    open_brace: int,
    close_brace: int,
    rel: str,
    outer_qual: str,
    results: list[tuple[str, int, int]],
) -> tuple[int, int]:
    """Score one function body; nested `fn`/`impl` blocks are scored independently."""
    cog = 0
    depth = 0
    max_nest = 0
    brace_stack: list[bool] = []
    paren_depth = 0
    pending_ctrl: str | None = None
    pending_pat_let = False
    last_bool_op: str | None = None
    prev_tok = "{"

    i = open_brace + 1
    while i < close_brace:
        tok = tokens[i]

        if tok == "impl" and paren_depth == 0:
            j = i + 1
            while j < close_brace and tokens[j] != "{":
                j += 1
            if j < close_brace:
                end_b = _find_matching_token(tokens, j, "{", "}")
                hdr = _clean_impl_header(tokens[i + 1 : j])
                sub_qual = f"{outer_qual}::{hdr}" if outer_qual and hdr else (hdr or outer_qual)
                _scan_item_range(tokens, j + 1, end_b, rel, sub_qual, results)
                i = end_b + 1
                prev_tok = "}"
                continue

        if tok == "fn" and paren_depth == 0 and i + 1 < close_brace and re.match(r"^[A-Za-z_]", tokens[i + 1]):
            body_open = _find_fn_body_open(tokens, i)
            if body_open is not None and body_open < close_brace:
                body_close = _find_matching_token(tokens, body_open, "{", "}")
                inner_name = tokens[i + 1]
                inner_qual = f"{outer_qual}::{inner_name}" if outer_qual else inner_name
                icog, inest = _score_fn_body(tokens, body_open, body_close, rel, inner_qual, results)
                results.append((inner_qual, icog, inest))
                i = body_close + 1
                prev_tok = "}"
                continue

        if tok == "(":
            paren_depth += 1
        elif tok == ")" and paren_depth > 0:
            paren_depth -= 1
        elif tok == "{":
            if pending_pat_let:
                brace_stack.append(False)
            elif pending_ctrl is not None and paren_depth == 0:
                brace_stack.append(True)
                depth += 1
                if depth > max_nest:
                    max_nest = depth
                pending_ctrl = None
                last_bool_op = None
            else:
                brace_stack.append(False)
        elif tok == "}":
            if brace_stack and brace_stack.pop():
                depth -= 1
            last_bool_op = None
        elif tok == "=":
            if pending_pat_let:
                pending_pat_let = False
        elif tok == "=>":
            pending_ctrl = None
            pending_pat_let = False
            last_bool_op = None
        elif tok in (";", ","):
            last_bool_op = None
            if tok == ";":
                pending_ctrl = None
                pending_pat_let = False
        elif tok in ("&&", "||"):
            if tok == "||" and prev_tok in _CLOSURE_PREV:
                k = i + 1
                if k < close_brace and tokens[k] == "->":
                    while k < close_brace and tokens[k] not in ("{", ";", ","):
                        k += 1
                if k < close_brace and tokens[k] == "{" and paren_depth == 0:
                    pending_ctrl = "closure"
            else:
                if last_bool_op != tok:
                    cog += 1
                    last_bool_op = tok
                if tok == "&&" and i + 1 < close_brace and tokens[i + 1] == "let":
                    pending_pat_let = True
        elif tok == "if":
            if prev_tok == "else":
                cog += 1
                pending_ctrl = "else_if"
            else:
                cog += 1 + depth
                pending_ctrl = "if"
            if i + 1 < close_brace and tokens[i + 1] == "let":
                pending_pat_let = True
            last_bool_op = None
        elif tok == "else":
            nxt = tokens[i + 1] if i + 1 < close_brace else ""
            if nxt != "if":
                cog += 1 if prev_tok == "}" else (1 + depth)
                pending_ctrl = "else"
                last_bool_op = None
        elif tok in ("while", "for", "loop", "match"):
            cog += 1 + depth
            pending_ctrl = tok
            if tok == "while" and i + 1 < close_brace and tokens[i + 1] == "let":
                pending_pat_let = True
            last_bool_op = None
        elif tok in ("break", "continue"):
            if i + 1 < close_brace and tokens[i + 1].startswith("'"):
                cog += 1
        elif tok == "|" and paren_depth == 0 and prev_tok in _CLOSURE_PREV:
            end_bar = i + 1
            while end_bar < close_brace and tokens[end_bar] not in ("|", ";", "{", "}"):
                end_bar += 1
            if end_bar < close_brace and tokens[end_bar] == "|":
                k = end_bar + 1
                if k < close_brace and tokens[k] == "->":
                    while k < close_brace and tokens[k] not in ("{", ";", ","):
                        k += 1
                if k < close_brace and tokens[k] == "{":
                    pending_ctrl = "closure"
                i = end_bar

        prev_tok = tok
        i += 1

    return cog, max_nest


def _scan_item_range(
    tokens: list[str],
    start: int,
    end: int,
    rel: str,
    prefix: str,
    results: list[tuple[str, int, int]],
) -> None:
    i = start
    while i < end:
        tok = tokens[i]
        if tok == "impl":
            j = i + 1
            while j < end and tokens[j] != "{":
                j += 1
            if j < end:
                close_b = _find_matching_token(tokens, j, "{", "}")
                hdr = _clean_impl_header(tokens[i + 1 : j])
                sub = f"{prefix}::{hdr}" if prefix and hdr else (hdr or prefix)
                _scan_item_range(tokens, j + 1, close_b, rel, sub, results)
                i = close_b + 1
                continue
        elif tok == "trait":
            j = i + 1
            name = tokens[j] if j < end and re.match(r"^[A-Za-z_]", tokens[j]) else ""
            while j < end and tokens[j] != "{":
                j += 1
            if j < end:
                close_b = _find_matching_token(tokens, j, "{", "}")
                sub = f"{prefix}::{name}" if prefix and name else (name or prefix)
                _scan_item_range(tokens, j + 1, close_b, rel, sub, results)
                i = close_b + 1
                continue
        elif tok == "fn" and i + 1 < end and re.match(r"^[A-Za-z_]", tokens[i + 1]):
            body_open = _find_fn_body_open(tokens, i)
            if body_open is not None and body_open < end:
                body_close = _find_matching_token(tokens, body_open, "{", "}")
                name = tokens[i + 1]
                qual = f"{prefix}::{name}" if prefix else name
                cog, nest = _score_fn_body(tokens, body_open, body_close, rel, qual, results)
                results.append((qual, cog, nest))
                i = body_close + 1
                continue
        i += 1


def analyze_functions(rust_code_only: dict[str, str]) -> dict[str, tuple[int, int]]:
    """Return `{qualified_key: (cognitive, max_nesting)}` for every non-test Rust function."""
    all_fns: dict[str, tuple[int, int]] = {}
    for rel, code in sorted(rust_code_only.items()):
        tokens = _TOKEN_RE.findall(code)
        raw: list[tuple[str, int, int]] = []
        _scan_item_range(tokens, 0, len(tokens), rel, "", raw)
        seen: dict[str, int] = defaultdict(int)
        for qual, cog, nest in raw:
            base = f"{rel}::{qual}"
            seen[base] += 1
            key = base if seen[base] == 1 else f"{base}#{seen[base]}"
            all_fns[key] = (cog, nest)
    return all_fns


def collect_rust_metrics(rust_code_only: dict[str, str]) -> dict[str, Any]:
    return {
        "module_graph": analyze_module_graph(rust_code_only),
        "functions": analyze_functions(rust_code_only),
    }


def evaluate_rust_metrics(
    rust_metrics: dict[str, Any],
    baseline: dict[str, Any],
) -> list[str]:
    failures: list[str] = []
    mg = rust_metrics["module_graph"]
    mg_cap = baseline.get("module_graph")
    if isinstance(mg_cap, dict):
        for key in (
            "top_max_scc_size",
            "top_scc_count",
            "web_scc_count",
            "web_views_to_state_or_handlers",
        ):
            cap = mg_cap.get(key)
            actual = mg.get(key, 0)
            if cap is not None and actual > cap:
                extra = ""
                if key == "web_views_to_state_or_handlers" and mg.get("web_views_bad_edges"):
                    extra = f" ({', '.join(mg['web_views_bad_edges'][:4])})"
                elif key == "web_scc_count" and mg.get("web_sccs"):
                    extra = f" ({mg['web_sccs'][0][:5]})"
                failures.append(f"DAG {key}: {actual} > baseline {cap}{extra}")
        for leaf in mg_cap.get("pure_leaves", []):
            outs = mg["top_outgoing"].get(leaf, [])
            if outs:
                failures.append(f"DAG pure_leaf `{leaf}` gained outgoing deps: {', '.join(outs)}")

    fn_ceilings = baseline.get("function_ceilings")
    if isinstance(fn_ceilings, dict):
        max_cog_def = fn_ceilings.get("max_cognitive", DEFAULT_FUNCTION_CEILINGS["max_cognitive"])
        max_nest_def = fn_ceilings.get("max_nesting", DEFAULT_FUNCTION_CEILINGS["max_nesting"])
        gf_cog: dict[str, int] = baseline.get("grandfathered_cognitive", {})
        gf_nest: dict[str, int] = baseline.get("grandfathered_nesting", {})
        fns: dict[str, tuple[int, int]] = rust_metrics["functions"]

        for key, (cog, nest) in sorted(fns.items()):
            cog_cap = gf_cog.get(key, max_cog_def)
            if cog > cog_cap:
                kind = "grandfathered cap" if key in gf_cog else "default ceiling"
                failures.append(f"COGNITIVE: {key} is {cog} (> {cog_cap} {kind})")
            nest_cap = gf_nest.get(key, max_nest_def)
            if nest > nest_cap:
                kind = "grandfathered cap" if key in gf_nest else "default ceiling"
                failures.append(f"NESTING: {key} is {nest} (> {nest_cap} {kind})")

        for key in sorted(gf_cog):
            if key not in fns:
                failures.append(f"STALE BASELINE (cognitive): {key} no longer exists (run --update-baseline)")
        for key in sorted(gf_nest):
            if key not in fns:
                failures.append(f"STALE BASELINE (nesting): {key} no longer exists (run --update-baseline)")

    return failures


def update_rust_baseline(
    rust_metrics: dict[str, Any],
    old: dict[str, Any],
    *,
    had_existing_baseline: bool,
    allow_increase: bool,
) -> tuple[dict[str, Any], list[str]]:
    blocked: list[str] = []
    mg = rust_metrics["module_graph"]
    old_mg = old.get("module_graph")
    has_old_mg = had_existing_baseline and isinstance(old_mg, dict)

    pure_leaves = list(old_mg.get("pure_leaves", DEFAULT_PURE_LEAVES)) if has_old_mg else list(DEFAULT_PURE_LEAVES)
    new_leaves: list[str] = []
    for leaf in pure_leaves:
        outs = mg["top_outgoing"].get(leaf, [])
        if outs:
            if allow_increase:
                continue
            blocked.append(f"module_graph.pure_leaves `{leaf}` gained deps: {', '.join(outs)}")
            new_leaves.append(leaf)
        else:
            new_leaves.append(leaf)

    new_mg: dict[str, Any] = {}
    for key in (
        "top_max_scc_size",
        "top_scc_count",
        "web_scc_count",
        "web_views_to_state_or_handlers",
    ):
        actual = mg.get(key, 0)
        prev = old_mg.get(key) if has_old_mg else None
        if prev is not None and actual > prev and not allow_increase:
            blocked.append(f"module_graph.{key}: {actual} > previous cap {prev}")
            new_mg[key] = prev
        else:
            new_mg[key] = actual
    new_mg["pure_leaves"] = new_leaves

    old_fc = old.get("function_ceilings")
    has_old_fc = had_existing_baseline and isinstance(old_fc, dict)
    fn_ceilings = dict(old_fc) if has_old_fc else dict(DEFAULT_FUNCTION_CEILINGS)
    max_cog_def = fn_ceilings.get("max_cognitive", DEFAULT_FUNCTION_CEILINGS["max_cognitive"])
    max_nest_def = fn_ceilings.get("max_nesting", DEFAULT_FUNCTION_CEILINGS["max_nesting"])
    old_gf_cog: dict[str, int] = old.get("grandfathered_cognitive", {}) if has_old_fc else {}
    old_gf_nest: dict[str, int] = old.get("grandfathered_nesting", {}) if has_old_fc else {}

    new_gf_cog: dict[str, int] = {}
    new_gf_nest: dict[str, int] = {}
    for key, (cog, nest) in sorted(rust_metrics["functions"].items()):
        if cog > max_cog_def:
            prev = old_gf_cog.get(key, max_cog_def)
            if has_old_fc and cog > prev and not allow_increase:
                blocked.append(f"cognitive {key}: {cog} > previous cap {prev}")
                new_gf_cog[key] = prev
            else:
                new_gf_cog[key] = cog
        if nest > max_nest_def:
            prev = old_gf_nest.get(key, max_nest_def)
            if has_old_fc and nest > prev and not allow_increase:
                blocked.append(f"nesting {key}: {nest} > previous cap {prev}")
                new_gf_nest[key] = prev
            else:
                new_gf_nest[key] = nest

    return (
        {
            "module_graph": new_mg,
            "function_ceilings": fn_ceilings,
            "grandfathered_cognitive": new_gf_cog,
            "grandfathered_nesting": new_gf_nest,
        },
        blocked,
    )


def print_rust_report(rust_metrics: dict[str, Any], baseline: dict[str, Any]) -> None:
    mg = rust_metrics["module_graph"]
    mg_cap = baseline.get("module_graph", {})
    print("\nModule DAG & SCC health:")
    for key in (
        "top_max_scc_size",
        "top_scc_count",
        "web_scc_count",
        "web_views_to_state_or_handlers",
    ):
        actual = mg.get(key, 0)
        cap = mg_cap.get(key)
        cap_s = str(cap) if cap is not None else "-"
        mark = "OK" if (cap is None or actual <= cap) else "FAIL"
        print(f"  [{mark:4s}] {key:32s} {actual:3d} / {cap_s}")
    leaves = mg_cap.get("pure_leaves", DEFAULT_PURE_LEAVES)
    leaf_status = [f"{lf}({len(mg['top_outgoing'].get(lf, []))})" for lf in leaves]
    print(f"  Pure leaves (outgoing deps): {', '.join(leaf_status)}")

    fns: dict[str, tuple[int, int]] = rust_metrics["functions"]
    fc = baseline.get("function_ceilings", DEFAULT_FUNCTION_CEILINGS)
    top_cog = sorted(fns.items(), key=lambda kv: (-kv[1][0], -kv[1][1], kv[0]))[:8]
    print(
        f"\nFunction complexity ({len(fns)} prod fns; defaults cog <= {fc.get('max_cognitive')}, nest <= {fc.get('max_nesting')}):"
    )
    for key, (cog, nest) in top_cog:
        print(f"  cog={cog:3d}  nest={nest:2d}  {key}")
