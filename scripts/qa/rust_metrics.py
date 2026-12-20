"""Per-function cognitive complexity, nesting depth, and Rust structural ratchets for autocrank.

Python 3.12+ stdlib-only. Pairs with `qa.rust_dag` to evaluate, ratchet, and report
module-DAG health and per-function cognitive/nesting ceilings in `scripts/health-baseline.json`.
"""

from __future__ import annotations

import re
from collections import defaultdict
from typing import Any

from qa.rust_dag import (
    analyze_module_graph,
    evaluate_module_graph,
    print_module_graph_report,
    update_module_graph_baseline,
)

DEFAULT_FUNCTION_CEILINGS: dict[str, int] = {
    "max_cognitive": 80,
    "max_nesting": 6,
}
DEFAULT_COUPLING_CEILINGS: dict[str, int] = {
    "max_file_fanout": 12,
}

# Keep comparison/compound operators, blanked string/char literals, and numbers intact so
# `x == "" || y` is never confused with `x = || y`.
_TOKEN_RE = re.compile(
    r"=>|->|&&|\|\||::|==|!=|<=|>=|<<|>>|\+=|-=|\*=|/=|%=|&=|\|=|\^="
    r"|\"\"|''"
    r"|'[A-Za-z_][A-Za-z0-9_]*"
    r"|[0-9][0-9A-Za-z_.]*"
    r"|[A-Za-z_][A-Za-z0-9_]*"
    r"|[{}()\[\]<>;,=|:!+]"
)

_CLOSURE_PREV = frozenset({"=", "(", "[", ",", "{", "=>", "return", "move", ""})
_IMPL_ITEM_PREV = frozenset({"", ";", "}", "{", "]", "unsafe", "default"})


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


def _find_fn_body_or_semi(tokens: list[str], fn_idx: int, limit: int) -> tuple[str | None, int]:
    """Return `('{', idx)` for fn body, `(';', idx)` for bodyless decl, or `(None, fn_idx)`."""
    i = fn_idx + 1
    if i >= limit or not re.match(r"^[A-Za-z_]", tokens[i]):
        return None, fn_idx
    i += 1
    paren = 0
    bracket = 0
    while i < limit:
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
            return "{", i
        elif t == ";" and paren == 0 and bracket == 0:
            return ";", i
        i += 1
    return None, fn_idx


def _find_item_block_open(tokens: list[str], kw_idx: int, limit: int) -> int | None:
    """Find `{` opening an `impl`/`trait` item without crossing `;` or `}`."""
    j = kw_idx + 1
    paren = 0
    bracket = 0
    while j < limit:
        t = tokens[j]
        if t == "(":
            paren += 1
        elif t == ")" and paren > 0:
            paren -= 1
        elif t == "[":
            bracket += 1
        elif t == "]" and bracket > 0:
            bracket -= 1
        elif paren == 0 and bracket == 0:
            if t == "{":
                return j
            if t in (";", "}"):
                return None
        j += 1
    return None


def _closure_block_open(tokens: list[str], after_bar: int, limit: int) -> int | None:
    """Return index of `{` opening a closure body (skipping `-> Result<A, B>`), or None."""
    k = after_bar
    if k >= limit or tokens[k] != "->":
        return k if (k < limit and tokens[k] == "{") else None
    k += 1
    angle = paren = bracket = 0
    while k < limit:
        t = tokens[k]
        if t == "<":
            angle += 1
        elif t == ">" and angle > 0:
            angle -= 1
        elif t == "(":
            paren += 1
        elif t == ")" and paren > 0:
            paren -= 1
        elif t == "[":
            bracket += 1
        elif t == "]" and bracket > 0:
            bracket -= 1
        elif angle == 0 and paren == 0 and bracket == 0:
            if t == "{":
                return k
            if t in (";", ",", ")"):
                return None
        k += 1
    return None


def _score_fn_body(
    tokens: list[str],
    open_brace: int,
    close_brace: int,
    rel: str,
    outer_qual: str,
    results: list[tuple[str, int, int]],
) -> tuple[int, int]:
    """Score one function body; nested `fn`/`impl`/`trait` items are scored independently."""
    cog = 0
    depth = 0
    max_nest = 0
    brace_stack: list[bool] = []
    paren_depth = 0
    bracket_depth = 0
    # Stack of `(kind, ctrl_paren, ctrl_bracket, ctrl_brace)` so nested scopes stay isolated.
    pending_ctrls: list[tuple[str, int, int, int]] = []
    # Pattern guard `(end_tok, pat_paren, pat_bracket, pat_brace)` for `if let`/`while let` (`=`) & `for` (`in`).
    pat_guard: tuple[str, int, int, int] | None = None
    last_bool_op: str | None = None
    prev_tok = "{"

    def drop_stale_ctrls(p: int, b: int) -> None:
        while pending_ctrls and (pending_ctrls[-1][1] > p or pending_ctrls[-1][2] > b):
            pending_ctrls.pop()

    def top_ctrl_matches() -> bool:
        return bool(
            pending_ctrls
            and pending_ctrls[-1][1] == paren_depth
            and pending_ctrls[-1][2] == bracket_depth
            and pending_ctrls[-1][3] == len(brace_stack)
        )

    i = open_brace + 1
    while i < close_brace:
        tok = tokens[i]

        if tok in ("impl", "trait") and prev_tok in _IMPL_ITEM_PREV:
            body_open = _find_item_block_open(tokens, i, close_brace)
            if body_open is not None:
                end_b = _find_matching_token(tokens, body_open, "{", "}")
                hdr = (
                    _clean_impl_header(tokens[i + 1 : body_open])
                    if tok == "impl"
                    else (tokens[i + 1] if i + 1 < body_open else "")
                )
                sub_qual = f"{outer_qual}::{hdr}" if outer_qual and hdr else (hdr or outer_qual)
                _scan_item_range(tokens, body_open + 1, end_b, rel, sub_qual, results)
                i = end_b + 1
                prev_tok = "}"
                continue

        if tok == "fn" and i + 1 < close_brace and re.match(r"^[A-Za-z_]", tokens[i + 1]):
            kind, pos_tok = _find_fn_body_or_semi(tokens, i, close_brace)
            if kind == "{":
                body_close = _find_matching_token(tokens, pos_tok, "{", "}")
                inner_name = tokens[i + 1]
                inner_qual = f"{outer_qual}::{inner_name}" if outer_qual else inner_name
                icog, inest = _score_fn_body(tokens, pos_tok, body_close, rel, inner_qual, results)
                results.append((inner_qual, icog, inest))
                i = body_close + 1
                prev_tok = "}"
                continue
            if kind == ";":
                i = pos_tok + 1
                prev_tok = ";"
                continue

        if tok == "(":
            paren_depth += 1
        elif tok == ")" and paren_depth > 0:
            paren_depth -= 1
            drop_stale_ctrls(paren_depth, bracket_depth)
            if pat_guard and pat_guard[1] > paren_depth:
                pat_guard = None
        elif tok == "[":
            bracket_depth += 1
        elif tok == "]" and bracket_depth > 0:
            bracket_depth -= 1
            drop_stale_ctrls(paren_depth, bracket_depth)
            if pat_guard and pat_guard[2] > bracket_depth:
                pat_guard = None
        elif tok == "{":
            if pat_guard is not None:
                brace_stack.append(False)
            elif top_ctrl_matches():
                pending_ctrls.pop()
                brace_stack.append(True)
                depth += 1
                if depth > max_nest:
                    max_nest = depth
                last_bool_op = None
            else:
                brace_stack.append(False)
        elif tok == "}":
            if brace_stack and brace_stack.pop():
                depth -= 1
            last_bool_op = None
        elif (
            pat_guard is not None
            and tok == pat_guard[0]
            and paren_depth == pat_guard[1]
            and bracket_depth == pat_guard[2]
            and len(brace_stack) == pat_guard[3]
        ):
            pat_guard = None
        elif tok == "=>":
            if top_ctrl_matches():
                pending_ctrls.pop()
            pat_guard = None
            last_bool_op = None
        elif tok in (";", ","):
            last_bool_op = None
            if top_ctrl_matches() and (tok == ";" or pat_guard is None):
                pending_ctrls.pop()
            if tok == ";":
                pat_guard = None
        elif tok in ("&&", "||"):
            if tok == "||" and prev_tok in _CLOSURE_PREV:
                c_open = _closure_block_open(tokens, i + 1, close_brace)
                if c_open is not None:
                    pending_ctrls.append(("closure", paren_depth, bracket_depth, len(brace_stack)))
                    i = c_open - 1
            else:
                if last_bool_op != tok:
                    cog += 1
                    last_bool_op = tok
                if tok == "&&" and i + 1 < close_brace and tokens[i + 1] == "let":
                    pat_guard = ("=", paren_depth, bracket_depth, len(brace_stack))
        elif tok == "if":
            if prev_tok == "else":
                cog += 1
                pending_ctrls.append(("else_if", paren_depth, bracket_depth, len(brace_stack)))
            else:
                cog += 1 + depth
                pending_ctrls.append(("if", paren_depth, bracket_depth, len(brace_stack)))
            if i + 1 < close_brace and tokens[i + 1] == "let":
                pat_guard = ("=", paren_depth, bracket_depth, len(brace_stack))
            last_bool_op = None
        elif tok == "else":
            nxt = tokens[i + 1] if i + 1 < close_brace else ""
            if nxt != "if":
                cog += 1 if prev_tok == "}" else (1 + depth)
                pending_ctrls.append(("else", paren_depth, bracket_depth, len(brace_stack)))
                last_bool_op = None
        elif tok in ("while", "for", "loop", "match"):
            cog += 1 + depth
            pending_ctrls.append((tok, paren_depth, bracket_depth, len(brace_stack)))
            if tok == "while" and i + 1 < close_brace and tokens[i + 1] == "let":
                pat_guard = ("=", paren_depth, bracket_depth, len(brace_stack))
            elif tok == "for":
                pat_guard = ("in", paren_depth, bracket_depth, len(brace_stack))
            last_bool_op = None
        elif tok == "async":
            nxt = tokens[i + 1] if i + 1 < close_brace else ""
            nxt2 = tokens[i + 2] if i + 2 < close_brace else ""
            if nxt == "{" or (nxt == "move" and nxt2 == "{"):
                pending_ctrls.append(("async_block", paren_depth, bracket_depth, len(brace_stack)))
        elif tok in ("break", "continue"):
            if i + 1 < close_brace and tokens[i + 1].startswith("'"):
                cog += 1
        elif tok == "|" and prev_tok in _CLOSURE_PREV:
            end_bar = i + 1
            while end_bar < close_brace and tokens[end_bar] not in ("|", ";", "{", "}"):
                end_bar += 1
            if end_bar < close_brace and tokens[end_bar] == "|":
                c_open = _closure_block_open(tokens, end_bar + 1, close_brace)
                if c_open is not None:
                    pending_ctrls.append(("closure", paren_depth, bracket_depth, len(brace_stack)))
                    i = c_open - 1
                else:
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
    prev_tok = ""
    while i < end:
        tok = tokens[i]
        if tok == "impl" and prev_tok in _IMPL_ITEM_PREV:
            body_open = _find_item_block_open(tokens, i, end)
            if body_open is not None:
                close_b = _find_matching_token(tokens, body_open, "{", "}")
                hdr = _clean_impl_header(tokens[i + 1 : body_open])
                sub = f"{prefix}::{hdr}" if prefix and hdr else (hdr or prefix)
                _scan_item_range(tokens, body_open + 1, close_b, rel, sub, results)
                i = close_b + 1
                prev_tok = "}"
                continue
        elif tok == "trait" and prev_tok in _IMPL_ITEM_PREV:
            name = tokens[i + 1] if i + 1 < end and re.match(r"^[A-Za-z_]", tokens[i + 1]) else ""
            body_open = _find_item_block_open(tokens, i, end)
            if body_open is not None:
                close_b = _find_matching_token(tokens, body_open, "{", "}")
                sub = f"{prefix}::{name}" if prefix and name else (name or prefix)
                _scan_item_range(tokens, body_open + 1, close_b, rel, sub, results)
                i = close_b + 1
                prev_tok = "}"
                continue
        elif tok == "fn" and i + 1 < end and re.match(r"^[A-Za-z_]", tokens[i + 1]):
            kind, pos_tok = _find_fn_body_or_semi(tokens, i, end)
            if kind == "{":
                body_close = _find_matching_token(tokens, pos_tok, "{", "}")
                name = tokens[i + 1]
                qual = f"{prefix}::{name}" if prefix else name
                cog, nest = _score_fn_body(tokens, pos_tok, body_close, rel, qual, results)
                results.append((qual, cog, nest))
                i = body_close + 1
                prev_tok = "}"
                continue
            if kind == ";":
                i = pos_tok + 1
                prev_tok = ";"
                continue
        prev_tok = tok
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
    failures = evaluate_module_graph(rust_metrics["module_graph"], baseline)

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

    coupling_ceilings = baseline.get("coupling_ceilings")
    if isinstance(coupling_ceilings, dict):
        max_fanout_def = coupling_ceilings.get(
            "max_file_fanout", DEFAULT_COUPLING_CEILINGS["max_file_fanout"]
        )
        gf_fanout: dict[str, int] = baseline.get("grandfathered_fanout", {})
        file_fanout: dict[str, int] = rust_metrics["module_graph"].get("file_fanout", {})
        for rel, fanout in sorted(file_fanout.items()):
            cap = gf_fanout.get(rel, max_fanout_def)
            if fanout > cap:
                kind = "grandfathered cap" if rel in gf_fanout else "default ceiling"
                failures.append(f"FANOUT: {rel} imports {fanout} crate subsystems (> {cap} {kind})")
        for rel in sorted(gf_fanout):
            if rel not in file_fanout:
                failures.append(f"STALE BASELINE (fanout): {rel} no longer exists (run --update-baseline)")

    return failures


def update_rust_baseline(
    rust_metrics: dict[str, Any],
    old: dict[str, Any],
    *,
    had_existing_baseline: bool,
    allow_increase: bool,
) -> tuple[dict[str, Any], list[str]]:
    new_mg, blocked = update_module_graph_baseline(
        rust_metrics["module_graph"],
        old,
        had_existing_baseline=had_existing_baseline,
        allow_increase=allow_increase,
    )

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

    old_cc = old.get("coupling_ceilings")
    has_old_cc = had_existing_baseline and isinstance(old_cc, dict)
    coupling_ceilings = dict(DEFAULT_COUPLING_CEILINGS)
    if has_old_cc:
        coupling_ceilings.update(old_cc)
    max_fanout_def = coupling_ceilings["max_file_fanout"]
    old_gf_fanout: dict[str, int] = old.get("grandfathered_fanout", {}) if has_old_cc else {}
    new_gf_fanout: dict[str, int] = {}
    for rel, fanout in sorted(rust_metrics["module_graph"].get("file_fanout", {}).items()):
        if fanout > max_fanout_def:
            prev = old_gf_fanout.get(rel, max_fanout_def)
            if has_old_cc and fanout > prev and not allow_increase:
                blocked.append(f"fanout {rel}: {fanout} > previous cap {prev}")
                new_gf_fanout[rel] = prev
            else:
                new_gf_fanout[rel] = fanout

    return {
        "module_graph": new_mg,
        "coupling_ceilings": coupling_ceilings,
        "grandfathered_fanout": new_gf_fanout,
        "function_ceilings": fn_ceilings,
        "grandfathered_cognitive": new_gf_cog,
        "grandfathered_nesting": new_gf_nest,
    }, blocked


def print_rust_report(rust_metrics: dict[str, Any], baseline: dict[str, Any]) -> None:
    print_module_graph_report(rust_metrics["module_graph"], baseline)

    mg = rust_metrics["module_graph"]
    cc = baseline.get("coupling_ceilings", DEFAULT_COUPLING_CEILINGS)
    gf_fanout: dict[str, int] = baseline.get("grandfathered_fanout", {})
    file_fanout: dict[str, int] = mg.get("file_fanout", {})
    top_fanout = sorted(file_fanout.items(), key=lambda kv: (-kv[1], kv[0]))[:8]
    print(
        f"\nCross-subsystem file fan-out ({len(file_fanout)} files; default <= {cc.get('max_file_fanout')}):"
    )
    for rel, fanout in top_fanout:
        cap = gf_fanout.get(rel, cc.get("max_file_fanout", DEFAULT_COUPLING_CEILINGS["max_file_fanout"]))
        print(f"  {fanout:3d} / {cap:<3d}  {rel}")

    fns: dict[str, tuple[int, int]] = rust_metrics["functions"]
    fc = baseline.get("function_ceilings", DEFAULT_FUNCTION_CEILINGS)
    top_cog = sorted(fns.items(), key=lambda kv: (-kv[1][0], -kv[1][1], kv[0]))[:8]
    print(
        f"\nFunction complexity ({len(fns)} prod fns; defaults cog <= {fc.get('max_cognitive')}, nest <= {fc.get('max_nesting')}):"
    )
    for key, (cog, nest) in top_cog:
        print(f"  cog={cog:3d}  nest={nest:2d}  {key}")
