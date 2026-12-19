"""Stdlib-only Rust lexical scanner and `#[cfg(test)]` stripper for repo-health checks.

Python 3.12+ stdlib-only. Preserves exact line numbers across all stripping operations so
downstream regexes, module-DAG extractors, and per-function complexity checks report true
source line numbers.
"""

from __future__ import annotations

import re

_MOD_HEADER_RE = re.compile(r"\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
_ITEM_PREFIX_RE = re.compile(
    r"\s*(?:pub(?:\([^)]*\))?\s+)?"
    r"(?:(?:default|unsafe|async|const)\s+)*"
    r"(?:extern\s+(?:\"[^\"]*\"\s+)?)?"
    r"(fn|struct|enum|union|trait|impl|mod|use|static|type|const)\b"
)

# Fast regex-anchored matcher for Rust comments, strings, raw/byte/c strings, and char literals.
# Block comments (`/*`) delegate to a nesting helper; raw strings match closing `"` + hashes.
_LEX_PATTERN = (
    r"//[^\n]*"
    r"|/\*"
    r"|[bc]?r(#*)\""
    r"|[bc]?\"(?:\\.|[^\"\\])*\""
    r"|b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\\n])'"
)
_LEX_RE = re.compile(_LEX_PATTERN, re.DOTALL)
_CFG_OR_LEX_RE = re.compile(r"#\[\s*cfg\(\s*test\s*\)\s*\]|" + _LEX_PATTERN, re.DOTALL)
_BRACE_OR_LEX_RE = re.compile(r"[{}]|" + _LEX_PATTERN, re.DOTALL)


def _blank_preserving_newlines(seg: str) -> str:
    if "\n" not in seg:
        return " " * len(seg)
    return "".join("\n" if c == "\n" else " " for c in seg)


def _advance_block_comment(src: str, start: int) -> int:
    """Advance past a potentially nested `/* ... */` block comment starting at `start`."""
    n = len(src)
    depth = 1
    j = start + 2
    while j + 1 < n and depth > 0:
        two = src[j : j + 2]
        if two == "/*":
            depth += 1
            j += 2
        elif two == "*/":
            depth -= 1
            j += 2
        else:
            j += 1
    return j if depth == 0 else n


def _advance_raw_string(src: str, quote_end: int, hashes: str) -> int:
    """Advance past a raw string literal whose opening `"` ends at `quote_end`."""
    end_tok = '"' + hashes
    end = src.find(end_tok, quote_end)
    return len(src) if end == -1 else end + len(end_tok)


def skip_rust_string_or_comment(src: str, idx: int) -> int | None:
    """Advance past a Rust comment or string/char literal starting at `idx`, or return None."""
    m = _LEX_RE.match(src, idx)
    if not m:
        return None
    tok = m.group(0)
    if tok == "/*":
        return _advance_block_comment(src, idx)
    if m.group(1) is not None:
        return _advance_raw_string(src, m.end(), m.group(1))
    return m.end()


def find_matching_brace(src: str, open_idx: int) -> int:
    """Return index immediately after the `}` matching `{` at `open_idx`."""
    n = len(src)
    depth = 1
    pos = open_idx + 1
    while pos < n and depth > 0:
        m = _BRACE_OR_LEX_RE.search(src, pos)
        if not m:
            return n
        tok = m.group(0)
        if tok == "{":
            depth += 1
            pos = m.end()
        elif tok == "}":
            depth -= 1
            pos = m.end()
        elif tok == "/*":
            pos = _advance_block_comment(src, m.start())
        elif m.group(1) is not None:
            pos = _advance_raw_string(src, m.end(), m.group(1))
        else:
            pos = m.end()
    return pos


def _skip_rust_attributes(src: str, idx: int) -> int:
    """Skip whitespace, comments, and stacked `#[...]` attributes following `#[cfg(test)]`."""
    n = len(src)
    i = idx
    while i < n:
        while i < n and src[i].isspace():
            i += 1
        if i + 1 < n and src[i : i + 2] in ("//", "/*"):
            skipped = skip_rust_string_or_comment(src, i)
            if skipped is not None:
                i = skipped
                continue
        if i + 1 < n and src[i : i + 2] == "#[":
            depth = 1
            i += 2
            while i < n and depth > 0:
                skipped = skip_rust_string_or_comment(src, i)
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


def _find_cfg_test_item_end(src: str, start: int) -> int:
    """Find the end offset of a non-`mod` `#[cfg(test)]`-gated Rust item or struct field."""
    n = len(src)
    item_m = _ITEM_PREFIX_RE.match(src, start)
    item_kw = item_m.group(1) if item_m else None
    is_field_or_variant = item_kw is None

    end = start
    paren = 0
    bracket = 0
    angle = 0
    while end < n:
        sk = skip_rust_string_or_comment(src, end)
        if sk is not None:
            end = sk
            continue
        if src[end : end + 2] == "->":
            end += 2
            continue
        ch = src[end]
        if ch == "(":
            paren += 1
        elif ch == ")" and paren > 0:
            paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]" and bracket > 0:
            bracket -= 1
        elif ch == "<":
            angle += 1
        elif ch == ">" and angle > 0:
            angle -= 1
        elif ch == "{" and paren == 0 and bracket == 0:
            end = find_matching_brace(src, end)
            k = end
            while k < n and src[k].isspace():
                k += 1
            if item_kw == "use" and k < n and src[k] == ";":
                end = k + 1
            elif is_field_or_variant and k < n and src[k] == ",":
                end = k + 1
            break
        elif ch == ";" and paren == 0 and bracket == 0 and angle == 0:
            end += 1
            break
        elif is_field_or_variant and paren == 0 and bracket == 0 and angle == 0:
            if ch == ",":
                end += 1
                break
            if ch == "}":
                break
        end += 1
    return end


def strip_rust_tests_with_spans(src: str) -> tuple[str, list[tuple[int, int]]]:
    """Remove `#[cfg(test)]` modules/items (preserving line numbers) and return removed spans."""
    n = len(src)
    out: list[str] = []
    spans: list[tuple[int, int]] = []
    pos = 0
    while pos < n:
        m = _CFG_OR_LEX_RE.search(src, pos)
        if not m:
            out.append(src[pos:])
            break
        start = m.start()
        if start > pos:
            out.append(src[pos:start])
        tok = m.group(0)
        if tok.startswith("#"):
            j = _skip_rust_attributes(src, m.end())
            mod_m = _MOD_HEADER_RE.match(src, j)
            if mod_m:
                end = find_matching_brace(src, mod_m.end() - 1)
            else:
                end = _find_cfg_test_item_end(src, j)
            spans.append((start, end))
            out.append("\n" * src[start:end].count("\n"))
            pos = end
        elif tok == "/*":
            end = _advance_block_comment(src, start)
            out.append(src[start:end])
            pos = end
        elif m.group(1) is not None:
            end = _advance_raw_string(src, m.end(), m.group(1))
            out.append(src[start:end])
            pos = end
        else:
            out.append(tok)
            pos = m.end()
    return "".join(out), spans


def strip_rust_tests(src: str) -> str:
    """Remove `#[cfg(test)]` modules and test-gated items while keeping line numbers intact."""
    stripped, _ = strip_rust_tests_with_spans(src)
    return stripped


def strip_comments_and_strings(src: str) -> tuple[str, str]:
    """Single-pass lexical strip preserving exact line numbers and character offsets.

    Returns `(comment_stripped, code_only)`:
    - `comment_stripped`: comments replaced with spaces; strings/chars kept verbatim.
    - `code_only`: comments replaced with spaces AND string/char literal bodies blanked
      (keeping empty `""` / `''` delimiters so expressions stay syntactically valid).
    """
    n = len(src)
    no_comments: list[str] = []
    code_only: list[str] = []
    pos = 0
    while pos < n:
        m = _LEX_RE.search(src, pos)
        if not m:
            tail = src[pos:]
            no_comments.append(tail)
            code_only.append(tail)
            break
        start = m.start()
        if start > pos:
            chunk = src[pos:start]
            no_comments.append(chunk)
            code_only.append(chunk)
        tok = m.group(0)
        if tok.startswith("//"):
            blank = " " * len(tok)
            no_comments.append(blank)
            code_only.append(blank)
            pos = m.end()
        elif tok == "/*":
            end = _advance_block_comment(src, start)
            blank = _blank_preserving_newlines(src[start:end])
            no_comments.append(blank)
            code_only.append(blank)
            pos = end
        elif m.group(1) is not None:
            end = _advance_raw_string(src, m.end(), m.group(1))
            lit = src[start:end]
            no_comments.append(lit)
            code_only.append('"' + _blank_preserving_newlines(lit[1:-1]) + '"')
            pos = end
        else:
            no_comments.append(tok)
            if tok.endswith("'"):
                code_only.append("'" + _blank_preserving_newlines(tok[1:-1]) + "'")
            else:
                code_only.append('"' + _blank_preserving_newlines(tok[1:-1]) + '"')
            pos = m.end()
    return "".join(no_comments), "".join(code_only)


def prod_line_count(
    raw: str,
    stripped: str,
    removed_spans: list[tuple[int, int]] | None = None,
) -> int:
    """Exact line count of `raw` excluding lines inside stripped `#[cfg(test)]` blocks."""
    if removed_spans is None:
        stripped, removed_spans = strip_rust_tests_with_spans(raw)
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
            is_prod.append(line_body == "" or s_line.strip() != "")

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
