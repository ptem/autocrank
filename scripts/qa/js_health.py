"""First-party JS global and namespace ratchets for `assets/js/*.js`.

Stdlib-only. Strips JS comments, strings, template text, and regex literals while
preserving line numbers, then checks:
  - `js_window_globals`: zero custom top-level `window.*` / `globalThis.*` writes
    outside `window.Autocrank` and standard browser hooks (`location`, `on*`).
  - `duplicate_js_globals`: zero duplicate top-level `function` declarations or
    duplicate `window.Autocrank.<prop>` function/object exports across files.
"""

from __future__ import annotations

import re
from collections import defaultdict
from pathlib import Path

_JS_TOP_FN_RE = re.compile(r"^(?:async\s+)?function\s+([A-Za-z0-9_$]+)\s*\(", re.MULTILINE)
_JS_ANY_FN_DECL_RE = re.compile(r"\bfunction\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*\(")
_JS_NS_EXPORT_DIRECT_RE = re.compile(
    r"(?:window|globalThis)\s*\.\s*Autocrank\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*=(?!=)\s*"
    r"(?:(?:async\s+)?function\b|\{|(?:async\s+)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>)"
)
_JS_NS_EXPORT_IDENT_RE = re.compile(
    r"(?:window|globalThis)\s*\.\s*Autocrank\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*=(?!=)\s*"
    r"([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:[;,\n\r]|$)"
)

_JS_ALLOWED_WINDOW_WRITES = frozenset({
    "Autocrank",
    "location",
    "onload",
    "onerror",
    "onbeforeunload",
})

_ASSIGN_OPS = r"(?:=(?!=)|(?:&&|\|\||\?\?|\*\*|>>>|<<|>>|[+\-*/%&|^])=|\+\+|--)"
_JS_WIN_DOT_WRITE_RE = re.compile(
    rf"(?<![$\w])(?:window|globalThis)\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:\)\s*)*{_ASSIGN_OPS}"
)
_JS_WIN_PREFIX_INC_RE = re.compile(
    r"(?:\+\+|--)\s*\(*\s*(?:window|globalThis)\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\b"
)
_JS_WIN_BRACKET_OPEN_RE = re.compile(r"(?<![$\w])(?:window|globalThis)\s*\[")
_JS_WIN_PREFIX_INC_BRACKET_RE = re.compile(r"(?:\+\+|--)\s*\(*\s*(?:window|globalThis)\s*\[")
_JS_ASSIGN_OP_AFTER_RE = re.compile(rf"\s*(?:\)\s*)*{_ASSIGN_OPS}")
_JS_WIN_OBJ_MUTATE_RE = re.compile(
    r"(?<![$\w])(?:Object\s*\.\s*(?:defineProperty|defineProperties|assign)"
    r"|Reflect\s*\.\s*(?:set|defineProperty))\s*\(\s*(?:window|globalThis)(?=\s*,)"
)
_JS_WIN_DESTRUCT_TARGET_RE = re.compile(
    r"(?<![$\w])(?:window|globalThis)\s*\.\s*([A-Za-z_$][A-Za-z0-9_$]*)(?!\s*\.)"
)

_JS_REGEX_PREFIX_KW = frozenset({
    "return", "case", "throw", "in", "of", "typeof", "void",
    "delete", "new", "else", "do", "yield", "await",
})
_JS_CTRL_PAREN_KW = frozenset({"if", "while", "for", "with"})
_JS_REGEX_PREFIX_CH = frozenset("([,{;:?!&|^~+-*%/=<>")


def _line_of(src: str, pos: int) -> int:
    return src.count("\n", 0, pos) + 1


def _preceded_by_dot(stripped: str, pos: int) -> bool:
    j = pos - 1
    while j >= 0 and stripped[j].isspace():
        j -= 1
    return j >= 0 and stripped[j] == "."


def strip_js_comments_and_strings(src: str) -> str:
    """Blank JS comments, string/regex literals, and template text while preserving newlines."""
    out: list[str] = []
    n = len(src)
    i = 0
    # Token classes: "op", "inc", "ident", "prop", "regex_kw", "ctrl_kw", "close_expr", "close_stmt", "regex"
    prev_tok = "op"
    prev_ch = ""
    tpl_brace_stack: list[int] = []
    paren_stack: list[str] = []
    brace_stack: list[str] = []

    def push_blank(ch: str) -> None:
        out.append("\n" if ch == "\n" else " ")

    def can_start_regex() -> bool:
        return prev_tok in ("op", "regex_kw", "close_stmt")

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
                if c == "\n":
                    # Unescaped newline terminates malformed string so errors cannot black out later lines.
                    break
                push_blank(c)
                i += 1
                if c == quote:
                    break
            prev_tok = "close_expr"
            prev_ch = quote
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
                    prev_tok = "op"
                    prev_ch = "{"
                    break
                push_blank(c)
                i += 1
                if c == "`":
                    prev_tok = "close_expr"
                    prev_ch = "`"
                    break
            continue
        if ch == "/" and can_start_regex():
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
                if c == "\n":
                    break
                push_blank(c)
                i += 1
                if c == "/" and not in_class:
                    while i < n and src[i].isalpha():
                        out.append(" ")
                        i += 1
                    break
            prev_tok = "regex"
            prev_ch = "R"
            continue

        if (ch == "+" and nxt == "+") or (ch == "-" and nxt == "-"):
            out.extend((ch, nxt))
            i += 2
            prev_tok = "inc"
            prev_ch = ch
            continue

        if ch.isalnum() or ch in ("_", "$"):
            start = i
            i += 1
            while i < n and (src[i].isalnum() or src[i] in ("_", "$")):
                i += 1
            word = src[start:i]
            out.append(word)
            if prev_ch == ".":
                prev_tok = "prop"
            elif word in _JS_CTRL_PAREN_KW:
                prev_tok = "ctrl_kw"
            elif word in _JS_REGEX_PREFIX_KW:
                prev_tok = "regex_kw"
            else:
                prev_tok = "ident"
            prev_ch = word[-1]
            continue

        out.append(ch)
        if ch == "(":
            paren_stack.append("ctrl" if prev_tok == "ctrl_kw" else "expr")
            prev_tok = "op"
            prev_ch = ch
        elif ch == ")":
            kind = paren_stack.pop() if paren_stack else "expr"
            prev_tok = "close_stmt" if kind == "ctrl" else "close_expr"
            prev_ch = ch
        elif ch == "{":
            if tpl_brace_stack:
                tpl_brace_stack[-1] += 1
            is_obj = prev_tok in ("op", "regex_kw") and prev_ch not in (";", "{", "}")
            brace_stack.append("obj" if is_obj else "block")
            prev_tok = "op"
            prev_ch = ch
        elif ch == "}":
            if tpl_brace_stack:
                tpl_brace_stack[-1] -= 1
            kind = brace_stack.pop() if brace_stack else "block"
            prev_tok = "close_expr" if kind == "obj" else "close_stmt"
            prev_ch = ch
        elif ch == "]":
            prev_tok = "close_expr"
            prev_ch = ch
        elif ch in _JS_REGEX_PREFIX_CH:
            prev_tok = "op"
            prev_ch = ch
        elif not ch.isspace():
            prev_tok = "close_expr"
            prev_ch = ch
        i += 1

    return "".join(out)


def _find_bracket_writes(stripped: str) -> list[int]:
    offsets: list[int] = []
    n = len(stripped)
    for m in _JS_WIN_BRACKET_OPEN_RE.finditer(stripped):
        if _preceded_by_dot(stripped, m.start()):
            continue
        depth = 1
        j = m.end()
        while j < n and depth > 0:
            if stripped[j] == "[":
                depth += 1
            elif stripped[j] == "]":
                depth -= 1
            j += 1
        if depth == 0 and _JS_ASSIGN_OP_AFTER_RE.match(stripped, j):
            offsets.append(m.start())
    for m in _JS_WIN_PREFIX_INC_BRACKET_RE.finditer(stripped):
        offsets.append(m.start())
    return offsets


def _find_destructuring_window_writes(stripped: str) -> list[tuple[int, str]]:
    """Detect `[window.x] = ...` and `({ k: window.x } = ...)` destructuring targets."""
    hits: list[tuple[int, str]] = []
    n = len(stripped)
    # Match closing `]` or `}` (optionally wrapped in `)` for `({ ... } = ...)`) directly followed by `=(?!=)`.
    for m in re.finditer(r"[\]\}]\s*(?:\)\s*)*=(?!=)", stripped):
        close_pos = m.start()
        close_ch = stripped[close_pos]
        open_ch = "[" if close_ch == "]" else "{"
        depth = 1
        j = close_pos - 1
        while j >= 0 and depth > 0:
            if stripped[j] == close_ch:
                depth += 1
            elif stripped[j] == open_ch:
                depth -= 1
            j -= 1
        if depth != 0:
            continue
        start = j + 1
        # Avoid flagging `{ ... } =` if it spans multiple statements (`;`).
        seg = stripped[start:close_pos]
        if ";" in seg:
            continue
        for wm in _JS_WIN_DESTRUCT_TARGET_RE.finditer(seg):
            abs_pos = start + wm.start()
            if _preceded_by_dot(stripped, abs_pos):
                continue
            prop = wm.group(1)
            if prop not in _JS_ALLOWED_WINDOW_WRITES:
                hits.append((abs_pos, prop))
    return hits


def scan_js_tree(
    repo_root: Path,
    file_locs: dict[str, int],
    raw_locs: dict[str, int],
    hits: dict[str, list[str]],
) -> None:
    """Scan `assets/js/*.js` for LOC, duplicate globals/exports, unused exports, and stray `window.*` writes."""
    js_defs: dict[str, list[str]] = defaultdict(list)
    ns_exports: dict[str, str] = {}
    stripped_js_files: list[str] = []
    js_dir = repo_root / "assets" / "js"
    if not js_dir.is_dir():
        return

    for p in sorted(js_dir.glob("*.js")):
        rel = p.relative_to(repo_root).as_posix()
        raw = p.read_text(encoding="utf-8")
        loc = len(raw.splitlines())
        file_locs[rel] = loc
        raw_locs[rel] = loc
        stripped = strip_js_comments_and_strings(raw)
        stripped_js_files.append(stripped)

        local_fn_names = set(_JS_ANY_FN_DECL_RE.findall(stripped))
        seen_in_file: set[str] = set()

        def record_def(sym: str, pos: int) -> None:
            if sym not in seen_in_file:
                seen_in_file.add(sym)
                js_defs[sym].append(f"{rel}:{_line_of(stripped, pos)}")

        for m in _JS_TOP_FN_RE.finditer(stripped):
            record_def(m.group(1), m.start())
        for m in _JS_NS_EXPORT_DIRECT_RE.finditer(stripped):
            if not _preceded_by_dot(stripped, m.start()):
                prop = m.group(1)
                record_def("Autocrank." + prop, m.start())
                ns_exports.setdefault(prop, f"{rel}:{_line_of(stripped, m.start())}")
        for m in _JS_NS_EXPORT_IDENT_RE.finditer(stripped):
            if not _preceded_by_dot(stripped, m.start()) and m.group(2) in local_fn_names:
                prop = m.group(1)
                record_def("Autocrank." + prop, m.start())
                ns_exports.setdefault(prop, f"{rel}:{_line_of(stripped, m.start())}")

        seen_win_hits: set[tuple[int, str]] = set()

        def record_win_hit(pos: int, label: str) -> None:
            key = (_line_of(stripped, pos), label)
            if key not in seen_win_hits:
                seen_win_hits.add(key)
                hits["js_window_globals"].append(f"{rel}:{key[0]} ({label})")

        for m in _JS_WIN_DOT_WRITE_RE.finditer(stripped):
            if _preceded_by_dot(stripped, m.start()):
                continue
            prop = m.group(1)
            if prop not in _JS_ALLOWED_WINDOW_WRITES:
                record_win_hit(m.start(), f"window.{prop}")
        for m in _JS_WIN_PREFIX_INC_RE.finditer(stripped):
            prop = m.group(1)
            if prop not in _JS_ALLOWED_WINDOW_WRITES:
                record_win_hit(m.start(), f"window.{prop}")
        for pos in _find_bracket_writes(stripped):
            record_win_hit(pos, "window[...]")
        for m in _JS_WIN_OBJ_MUTATE_RE.finditer(stripped):
            if not _preceded_by_dot(stripped, m.start()):
                record_win_hit(m.start(), "Object/Reflect(window)")
        for pos, prop in _find_destructuring_window_writes(stripped):
            record_win_hit(pos, f"window.{prop}")

    for sym, locs in sorted(js_defs.items()):
        if len(locs) > 1:
            hits["duplicate_js_globals"].append(f"{sym} ({', '.join(locs)})")

    if ns_exports and "js_unused_exports" in hits:
        ref_blobs = list(stripped_js_files)
        web_dir = repo_root / "src" / "web"
        if web_dir.is_dir():
            for rp in sorted(web_dir.rglob("*.rs")):
                if "src/web/tests/" in rp.relative_to(repo_root).as_posix():
                    continue
                ref_blobs.append(rp.read_text(encoding="utf-8", errors="replace"))
        exp_rs = repo_root / "src" / "export.rs"
        if exp_rs.is_file():
            ref_blobs.append(exp_rs.read_text(encoding="utf-8", errors="replace"))
        combined = "\n".join(ref_blobs)
        for prop, loc in sorted(ns_exports.items()):
            pat = re.compile(rf"\bAutocrank\s*(?:\?\.|\.)\s*{re.escape(prop)}\b(?!\s*=(?!=))")
            if not pat.search(combined):
                hits["js_unused_exports"].append(f"Autocrank.{prop} ({loc})")
