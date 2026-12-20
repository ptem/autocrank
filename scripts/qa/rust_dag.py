"""Stdlib-only Rust module import graph and Tarjan SCC analyzer for autocrank.

Python 3.12+ stdlib-only. Consumes the test-, comment-, and string-stripped stream from
`qa.rust_lexer` and builds both:
- the top-level module graph (`src/<mod>.rs` + `src/<mod>/**`), and
- the collapsed depth-3 `src/web/` subtree graph (`web`, `web::<infra>`,
  `web::handlers::<name>`, `web::views::<name>`).
"""

from __future__ import annotations

import re
from collections import defaultdict
from typing import Any

_USE_STMT_RE = re.compile(
    r"\b(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);",
    re.DOTALL,
)
_INLINE_PATH_RE = re.compile(r"(::)?\b([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)+)")
_AS_ALIAS_RE = re.compile(r"\s+as\s+")

DEFAULT_PURE_LEAVES: list[str] = ["dag", "diff", "fsutil", "git", "identifiers", "subprocess", "tex_scan"]
DAG_CAP_KEYS = (
    "top_max_scc_size",
    "top_scc_count",
    "web_scc_count",
    "manuscript_scc_count",
    "library_scc_count",
    "web_views_to_state_or_handlers",
    "domain_to_adapters",
)
_WEB_IMPORTER_ALLOWLIST = frozenset({"main", "cli", "export"})
_CLI_IMPORTER_ALLOWLIST = frozenset({"main"})


def _rel_to_module_parts(rel: str) -> list[str]:
    """Map `src/a/b.rs` or `src/a/b/mod.rs` to module path segments `['a', 'b']`."""
    sub = rel.removeprefix("src/").removesuffix(".rs")
    parts = sub.split("/")
    if parts[-1] == "mod":
        parts = parts[:-1]
    return parts


def _collapse_web_node(parts: list[str]) -> str:
    if len(parts) >= 3 and parts[1] in ("views", "handlers"):
        return "::".join(parts[:3])
    if len(parts) >= 2:
        return "::".join(parts[:2])
    return "web"


def _expand_use_tree(tree: str) -> list[list[str]]:
    """Expand a Rust `use` path tree (supporting nested `{...}`) into path segment lists."""
    s = tree.strip()
    if not s:
        return []
    items: list[str] = []
    depth = 0
    start = 0
    for i, ch in enumerate(s):
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        elif ch == "," and depth == 0:
            items.append(s[start:i].strip())
            start = i + 1
    items.append(s[start:].strip())

    paths: list[list[str]] = []
    for item in items:
        if not item:
            continue
        brace = item.find("{")
        if brace == -1:
            clean = _AS_ALIAS_RE.split(item, maxsplit=1)[0].strip()
            if clean.startswith("::"):
                # Rust 2018+ leading `::crate_name::...` is always an external crate.
                continue
            segs = [p.strip() for p in clean.split("::") if p.strip()]
            if segs:
                paths.append(segs)
        else:
            raw_prefix = item[:brace].strip()
            if raw_prefix.startswith("::"):
                continue
            prefix = raw_prefix.rstrip(":")
            prefix_segs = [p.strip() for p in prefix.split("::") if p.strip()]
            close = item.rfind("}")
            inner = item[brace + 1 : close] if close > brace else item[brace + 1 :]
            for sub in _expand_use_tree(inner):
                if sub == ["self"]:
                    if prefix_segs:
                        paths.append(list(prefix_segs))
                else:
                    paths.append(prefix_segs + sub)
    return paths


def _resolve_target_mod(
    resolve_parts: list[str],
    raw_segs: list[str],
    known_mods: set[tuple[str, ...]],
) -> tuple[str, ...] | None:
    if not raw_segs:
        return None
    if raw_segs[0] == "crate":
        resolved = raw_segs[1:]
    elif raw_segs[0] == "super":
        up = 0
        while up < len(raw_segs) and raw_segs[up] == "super":
            up += 1
        if up > len(resolve_parts):
            return None
        resolved = resolve_parts[:-up] + raw_segs[up:]
    elif raw_segs[0] == "self":
        resolved = resolve_parts + raw_segs[1:]
    elif tuple(resolve_parts + raw_segs[:1]) in known_mods:
        resolved = resolve_parts + raw_segs
    else:
        return None

    for k in range(len(resolved), 0, -1):
        cand = tuple(resolved[:k])
        if cand in known_mods:
            return cand
    return None


def _tarjan_sccs(nodes: set[str], adj: dict[str, set[str]]) -> list[list[str]]:
    index = 0
    stack: list[str] = []
    on_stack: set[str] = set()
    indices: dict[str, int] = {}
    lowlink: dict[str, int] = {}
    sccs: list[list[str]] = []

    for start in sorted(nodes):
        if start in indices:
            continue
        call_stack: list[tuple[str, list[str], int]] = [(start, sorted(adj.get(start, ())), 0)]
        indices[start] = lowlink[start] = index
        index += 1
        stack.append(start)
        on_stack.add(start)

        while call_stack:
            v, nbrs, pos = call_stack[-1]
            if pos < len(nbrs):
                call_stack[-1] = (v, nbrs, pos + 1)
                w = nbrs[pos]
                if w not in indices:
                    indices[w] = lowlink[w] = index
                    index += 1
                    stack.append(w)
                    on_stack.add(w)
                    call_stack.append((w, sorted(adj.get(w, ())), 0))
                elif w in on_stack and indices[w] < lowlink[v]:
                    lowlink[v] = indices[w]
            else:
                call_stack.pop()
                if lowlink[v] == indices[v]:
                    comp: list[str] = []
                    while True:
                        w = stack.pop()
                        on_stack.remove(w)
                        comp.append(w)
                        if w == v:
                            break
                    if len(comp) > 1:
                        sccs.append(sorted(comp))
                if call_stack:
                    parent = call_stack[-1][0]
                    if lowlink[v] < lowlink[parent]:
                        lowlink[parent] = lowlink[v]

    sccs.sort(key=lambda c: (-len(c), c[0]))
    return sccs


def analyze_module_graph(rust_code_only: dict[str, str]) -> dict[str, Any]:
    """Compute top-level and collapsed depth-3 `src/web/` import graphs and Tarjan SCCs."""
    file_mods: dict[str, list[str]] = {}
    known_mods: set[tuple[str, ...]] = set()
    top_nodes: set[str] = set()
    web_nodes: set[str] = set()
    sub_nodes: dict[str, set[str]] = {"manuscript": set(), "library": set()}

    for rel in rust_code_only:
        parts = _rel_to_module_parts(rel)
        if not parts:
            continue
        file_mods[rel] = parts
        for k in range(1, len(parts) + 1):
            known_mods.add(tuple(parts[:k]))
        top_nodes.add(parts[0])
        if parts[0] == "web":
            web_nodes.add(_collapse_web_node(parts))
        elif parts[0] in sub_nodes and len(parts) >= 2:
            sub_nodes[parts[0]].add("::".join(parts[:2]))

    top_adj: dict[str, set[str]] = defaultdict(set)
    web_adj: dict[str, set[str]] = defaultdict(set)
    sub_adj: dict[str, dict[str, set[str]]] = {
        "manuscript": defaultdict(set),
        "library": defaultdict(set),
    }
    web_views_bad: set[tuple[str, str]] = set()
    domain_adapter_bad: set[tuple[str, str]] = set()
    file_fanout: dict[str, int] = {}
    file_fanout_targets: dict[str, list[str]] = {}

    for rel, code in rust_code_only.items():
        parts = file_mods.get(rel)
        if not parts:
            continue
        src_top = parts[0]
        # Crate roots (`src/main.rs`, `src/lib.rs`) resolve child/self imports from crate root `[]`.
        is_crate_root = rel in ("src/main.rs", "src/lib.rs")
        resolve_parts = [] if is_crate_root else parts
        src_web = _collapse_web_node(parts) if src_top == "web" else None
        src_sub = "::".join(parts[:2]) if src_top in sub_nodes and len(parts) >= 2 else None
        file_top_deps: set[str] = set()

        raw_paths: list[list[str]] = []
        use_spans: list[tuple[int, int]] = []
        for m in _USE_STMT_RE.finditer(code):
            use_spans.append((m.start(), m.end()))
            raw_paths.extend(_expand_use_tree(m.group(1)))

        if use_spans:
            chunks: list[str] = []
            prev = 0
            for s, e in use_spans:
                chunks.append(code[prev:s])
                chunks.append(" ")
                prev = e
            chunks.append(code[prev:])
            non_use = "".join(chunks)
        else:
            non_use = code

        for m in _INLINE_PATH_RE.finditer(non_use):
            if m.group(1):
                # Explicit `::external_crate::...` path
                continue
            raw_paths.append(m.group(2).split("::"))

        for segs in raw_paths:
            tgt = _resolve_target_mod(resolve_parts, segs, known_mods)
            if tgt is None:
                continue
            dst_top = tgt[0]
            if dst_top != src_top:
                top_adj[src_top].add(dst_top)
                if not is_crate_root:
                    file_top_deps.add(dst_top)
                if (dst_top == "web" and src_top not in _WEB_IMPORTER_ALLOWLIST) or (
                    dst_top == "cli" and src_top not in _CLI_IMPORTER_ALLOWLIST
                ):
                    domain_adapter_bad.add((src_top, dst_top))
            if src_web is not None and dst_top == "web":
                dst_web = _collapse_web_node(list(tgt))
                if dst_web != src_web:
                    web_adj[src_web].add(dst_web)
                    if src_web.startswith("web::views") and (
                        dst_web in ("web::state", "web::http", "web::handlers")
                        or dst_web.startswith("web::handlers::")
                    ):
                        web_views_bad.add((src_web, dst_web))

            if src_sub is not None and dst_top == src_top and len(tgt) >= 2:
                dst_sub = "::".join(tgt[:2])
                if dst_sub != src_sub:
                    sub_adj[src_top][src_sub].add(dst_sub)

        if not is_crate_root:
            file_fanout[rel] = len(file_top_deps)
            if file_top_deps:
                file_fanout_targets[rel] = sorted(file_top_deps)

    top_sccs = _tarjan_sccs(top_nodes, top_adj)
    web_sccs = _tarjan_sccs(web_nodes, web_adj)
    manuscript_sccs = _tarjan_sccs(sub_nodes["manuscript"], sub_adj["manuscript"])
    library_sccs = _tarjan_sccs(sub_nodes["library"], sub_adj["library"])

    return {
        "top_sccs": top_sccs,
        "top_scc_count": len(top_sccs),
        "top_max_scc_size": max((len(c) for c in top_sccs), default=0),
        "top_outgoing": {k: sorted(v) for k, v in sorted(top_adj.items()) if v},
        "web_sccs": web_sccs,
        "web_scc_count": len(web_sccs),
        "manuscript_sccs": manuscript_sccs,
        "manuscript_scc_count": len(manuscript_sccs),
        "library_sccs": library_sccs,
        "library_scc_count": len(library_sccs),
        "web_views_to_state_or_handlers": len(web_views_bad),
        "web_views_bad_edges": sorted(f"{a} -> {b}" for a, b in web_views_bad),
        "domain_to_adapters": len(domain_adapter_bad),
        "domain_to_adapters_edges": sorted(f"{a} -> {b}" for a, b in domain_adapter_bad),
        "file_fanout": file_fanout,
        "file_fanout_targets": file_fanout_targets,
    }


def evaluate_module_graph(mg: dict[str, Any], baseline: dict[str, Any]) -> list[str]:
    failures: list[str] = []
    mg_cap = baseline.get("module_graph")
    if not isinstance(mg_cap, dict):
        return failures
    for key in DAG_CAP_KEYS:
        cap = mg_cap.get(key)
        actual = mg.get(key, 0)
        if cap is not None and actual > cap:
            extra = ""
            if key == "web_views_to_state_or_handlers" and mg.get("web_views_bad_edges"):
                extra = f" ({', '.join(mg['web_views_bad_edges'][:4])})"
            elif key == "web_scc_count" and mg.get("web_sccs"):
                extra = f" ({mg['web_sccs'][0][:5]})"
            elif key == "manuscript_scc_count" and mg.get("manuscript_sccs"):
                extra = f" ({mg['manuscript_sccs'][0][:5]})"
            elif key == "library_scc_count" and mg.get("library_sccs"):
                extra = f" ({mg['library_sccs'][0][:5]})"
            elif key == "domain_to_adapters" and mg.get("domain_to_adapters_edges"):
                extra = f" ({', '.join(mg['domain_to_adapters_edges'][:4])})"
            failures.append(f"DAG {key}: {actual} > baseline {cap}{extra}")
    for leaf in mg_cap.get("pure_leaves", []):
        outs = mg["top_outgoing"].get(leaf, [])
        if outs:
            failures.append(f"DAG pure_leaf `{leaf}` gained outgoing deps: {', '.join(outs)}")
    return failures


def update_module_graph_baseline(
    mg: dict[str, Any],
    old: dict[str, Any],
    *,
    had_existing_baseline: bool,
    allow_increase: bool,
) -> tuple[dict[str, Any], list[str]]:
    blocked: list[str] = []
    old_mg = old.get("module_graph")
    has_old_mg = had_existing_baseline and isinstance(old_mg, dict)
    pure_leaves = (
        list(old_mg.get("pure_leaves", DEFAULT_PURE_LEAVES))
        if has_old_mg
        else list(DEFAULT_PURE_LEAVES)
    )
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
    for key in DAG_CAP_KEYS:
        actual = mg.get(key, 0)
        prev = old_mg.get(key) if has_old_mg else None
        if prev is not None and actual > prev and not allow_increase:
            blocked.append(f"module_graph.{key}: {actual} > previous cap {prev}")
            new_mg[key] = prev
        else:
            new_mg[key] = actual
    new_mg["pure_leaves"] = new_leaves
    return new_mg, blocked


def print_module_graph_report(mg: dict[str, Any], baseline: dict[str, Any]) -> None:
    mg_cap = baseline.get("module_graph", {})
    print("\nModule DAG & SCC health:")
    for key in DAG_CAP_KEYS:
        actual = mg.get(key, 0)
        cap = mg_cap.get(key)
        cap_s = str(cap) if cap is not None else "-"
        mark = "OK" if (cap is None or actual <= cap) else "FAIL"
        slack = f" (slack -{cap - actual})" if (cap is not None and actual < cap) else ""
        print(f"  [{mark:4s}] {key:32s} {actual:3d} / {cap_s}{slack}")
    leaves = mg_cap.get("pure_leaves", DEFAULT_PURE_LEAVES)
    leaf_status = [f"{lf}({len(mg['top_outgoing'].get(lf, []))})" for lf in leaves]
    print(f"  Pure leaves (outgoing deps): {', '.join(leaf_status)}")
    if mg.get("top_sccs"):
        print("  Top-level SCCs:")
        for idx, scc in enumerate(mg["top_sccs"], 1):
            print(f"    SCC #{idx} ({len(scc)}): {', '.join(scc)}")
