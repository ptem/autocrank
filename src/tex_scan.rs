//! Pure leaf lexical primitives for TeX, Typst, and balanced delimiter scanning.
//!
//! Leaf module: zero imports from any other `crate::*` module.

/// True iff byte `idx` is preceded by an odd number of ASCII backslashes (`\`), i.e. escaped.
pub(crate) fn is_escaped_by_backslashes(bytes: &[u8], idx: usize) -> bool {
    let mut bs = 0usize;
    let mut j = idx;
    while j > 0 && bytes[j - 1] == b'\\' {
        bs += 1;
        j -= 1;
    }
    bs % 2 == 1
}

/// Find the byte index immediately AFTER the matching closing delimiter for `bytes[open_pos] == open`,
/// skipping `\.` backslash escapes cleanly. Returns `None` if unbalanced.
pub(crate) fn find_balanced_delim_end(
    bytes: &[u8],
    open_pos: usize,
    open: u8,
    close: u8,
) -> Option<usize> {
    if bytes.get(open_pos) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut k = open_pos;
    while k < bytes.len() {
        if bytes[k] == b'\\' && k + 1 < bytes.len() {
            k += 2;
            continue;
        }
        if bytes[k] == open {
            depth += 1;
        } else if bytes[k] == close {
            depth -= 1;
            if depth == 0 {
                return Some(k + 1);
            }
        }
        k += 1;
    }
    None
}

/// Strip a single line's unescaped TeX `%` comment, returning the leading code slice.
pub(crate) fn strip_tex_comment_line(line: &str) -> &str {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'%' && !is_escaped_by_backslashes(bytes, i) {
            return &line[..i];
        }
    }
    line
}

/// Extract `\begin{document}...\end{document}` body for LaTeX files together with the 1-based
/// file line number where the extracted slice begins.
pub(crate) fn extract_document_body_with_line_offset(raw: &str) -> (&str, usize) {
    let mut body_start: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    let mut line_no = 1usize;
    for raw_line in raw.split_inclusive('\n') {
        let code = strip_tex_comment_line(raw_line);
        if body_start.is_none() {
            if let Some(pos) = code.find("\\begin{document}") {
                let start = offset + pos + "\\begin{document}".len();
                if let Some(end_rel) =
                    code[pos + "\\begin{document}".len()..].find("\\end{document}")
                {
                    return (&raw[start..start + end_rel], line_no);
                }
                body_start = Some((start, line_no));
            }
        } else if let Some((start, start_line)) = body_start
            && let Some(pos) = code.find("\\end{document}")
        {
            return (&raw[start..offset + pos], start_line);
        }
        offset += raw_line.len();
        if raw_line.ends_with('\n') {
            line_no += 1;
        }
    }
    if let Some((start, start_line)) = body_start {
        return (&raw[start..], start_line);
    }
    (raw, 1)
}

/// Extract `\begin{document}...\end{document}` body for LaTeX files so the preamble
/// is not mis-parsed as mathematical prose. Falls back to full content for Typst or fragments.
pub fn extract_document_body(raw: &str) -> &str {
    extract_document_body_with_line_offset(raw).0
}

/// Slice LaTeX source up to the first uncommented `\end{document}` (preserving preamble and byte offsets).
pub(crate) fn slice_before_end_document(raw: &str) -> &str {
    let mut offset = 0usize;
    for raw_line in raw.split_inclusive('\n') {
        let code = strip_tex_comment_line(raw_line);
        if let Some(pos) = code.find("\\end{document}") {
            return &raw[..offset + pos];
        }
        offset += raw_line.len();
    }
    raw
}

/// Parse a TeX delimited optional argument (`[...]` or `(...)`) closing at the first unescaped
/// `close` at `{...}` brace depth 0, returning the inner `(start + 1, close_pos)` byte span.
pub(crate) fn parse_tex_delim_arg_at_brace_zero(
    src: &str,
    start: usize,
    open: u8,
    close: u8,
) -> Option<(usize, usize)> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&open) {
        return None;
    }
    let mut i = start + 1;
    let mut brace_depth = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b if b == close && brace_depth == 0 => return Some((start + 1, i)),
            _ => {}
        }
        i += 1;
    }
    None
}

fn try_mask_tex_verb(src: &str, i: usize, out: &mut [u8]) -> Option<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if !bytes[i..].starts_with(b"\\verb") {
        return None;
    }
    let mut j = i + 5;
    if j < len && bytes[j] == b'*' {
        j += 1;
    }
    let delim = src[j..].chars().next()?;
    if delim.is_ascii_alphabetic() || delim == '\n' {
        return None;
    }
    let body_start = j + delim.len_utf8();
    let mut end_idx = len;
    for (rel, ch) in src[body_start..].char_indices() {
        let abs = body_start + rel;
        if ch == delim {
            end_idx = abs + ch.len_utf8();
            break;
        }
        if ch == '\n' {
            end_idx = abs;
            break;
        }
        out[abs..abs + ch.len_utf8()].fill(b' ');
    }
    Some(end_idx)
}

fn try_mask_tex_verbatim_env(src: &str, i: usize, out: &mut [u8]) -> Option<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if !bytes[i..].starts_with(b"\\begin") {
        return None;
    }
    let after = i + 6;
    if after >= len || bytes[after].is_ascii_alphabetic() {
        return None;
    }
    let mut j = after;
    while j < len && matches!(bytes[j], b' ' | b'\t') {
        j += 1;
    }
    if j >= len || bytes[j] != b'{' {
        return None;
    }
    let close_excl = find_balanced_delim_end(bytes, j, b'{', b'}')?;
    let env = src[j + 1..close_excl - 1].trim();
    if !matches!(env, "verbatim" | "verbatim*" | "comment" | "lstlisting") {
        return None;
    }
    let end_pat = format!("\\end{{{env}}}");
    let body_start = close_excl;
    let body_end = src[body_start..]
        .find(&end_pat)
        .map(|rel| body_start + rel)
        .unwrap_or(len);
    for b in &mut out[body_start..body_end] {
        if *b != b'\n' {
            *b = b' ';
        }
    }
    Some((body_end + end_pat.len()).min(len))
}

/// Mask TeX comments (`%...`), `\verb|...|`, and `verbatim`/`comment`/`lstlisting` bodies
/// with ASCII spaces while preserving exact byte length and `\n` characters.
pub(crate) fn mask_tex_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'%' && !is_escaped_by_backslashes(bytes, i) {
            while i < len && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'\\' && !is_escaped_by_backslashes(bytes, i) {
            if let Some(next_i) = try_mask_tex_verb(src, i, &mut out) {
                i = next_i;
                continue;
            }
            if let Some(next_i) = try_mask_tex_verbatim_env(src, i, &mut out) {
                i = next_i;
                continue;
            }
        }
        i += 1;
    }

    #[expect(
        clippy::expect_used,
        reason = "only ASCII comment bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("mask_tex_comments preserves valid UTF-8")
}

/// Parse a TeX control sequence starting at `masked[bs_pos] == '\\'`, returning `(cs, next_pos)`.
pub(crate) fn parse_tex_cs(masked: &str, bs_pos: usize) -> Option<(&str, usize)> {
    let bytes = masked.as_bytes();
    if bs_pos >= bytes.len() || bytes[bs_pos] != b'\\' {
        return None;
    }
    let next = bs_pos + 1;
    if next >= bytes.len() {
        return None;
    }
    if bytes[next].is_ascii_alphabetic() || bytes[next] == b'@' {
        let mut end = next + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphabetic() || bytes[end] == b'@') {
            end += 1;
        }
        Some((&masked[bs_pos..end], end))
    } else {
        let ch_len = masked[next..].chars().next()?.len_utf8();
        let end = next + ch_len;
        Some((&masked[bs_pos..end], end))
    }
}

/// Mask Typst line comments (`//`), nested block comments (`/* ... */`), raw blocks (`` `...` ``),
/// and double-quoted string interiors with ASCII spaces while preserving byte length and `\n`.
pub(crate) fn mask_typst_comments(src: &str) -> String {
    mask_typst(
        src,
        TypstMaskOptions {
            mask_raw_body: true,
            mask_raw_delims: false,
            mask_strings: true,
        },
    )
}

/// Mask Typst comments and raw backtick blocks while keeping `"..."` string literals intact
/// so `#bibliography("...")` paths can be extracted safely.
pub(crate) fn strip_typst_comments_and_raw(src: &str) -> String {
    mask_typst(
        src,
        TypstMaskOptions {
            mask_raw_body: true,
            mask_raw_delims: true,
            mask_strings: false,
        },
    )
}

/// Build a same-length delimiter-matching mask over `mask_typst_comments` output: masks interior
/// bytes of `$ ... $` math spans and backslash-escaped delimiters (`\[`, `\]`, `\(`, `\)`, `\{`,
/// `\}`, `\$`, `\\`) with ASCII spaces while keeping `$` delimiters, `\n`, and byte offsets intact.
pub(crate) fn mask_typst_math_and_escapes(masked_bytes: &[u8]) -> Vec<u8> {
    let len = masked_bytes.len();
    let mut out = masked_bytes.to_vec();
    let mut i = 0usize;
    while i < len {
        if out[i] == b'\\' && i + 1 < len {
            if matches!(
                out[i + 1],
                b'[' | b']' | b'(' | b')' | b'{' | b'}' | b'$' | b'\\'
            ) {
                out[i] = b' ';
                out[i + 1] = b' ';
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if out[i] == b'$' {
            let mut k = i + 1;
            let mut closed = None;
            while k < len {
                if out[k] == b'\\' && k + 1 < len {
                    if matches!(out[k + 1], b'$' | b'\\') {
                        k += 2;
                        continue;
                    }
                    k += 1;
                    continue;
                }
                if out[k] == b'$' {
                    closed = Some(k);
                    break;
                }
                k += 1;
            }
            if let Some(close_idx) = closed {
                for b in &mut out[i + 1..close_idx] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = close_idx + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Strip TeX `%` comments to end-of-line while preserving escaped `\%` and line-break `\\`.
pub(crate) fn strip_tex_comments(s: &str) -> String {
    let normalized = s.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    for line in normalized.split_inclusive('\n') {
        let stripped = strip_tex_comment_line(line);
        out.push_str(stripped);
        if line.ends_with('\n') && !stripped.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TypstMaskOptions {
    /// Blank raw backtick block interiors with ASCII spaces (preserving newlines).
    pub mask_raw_body: bool,
    /// Also blank the opening and closing backtick fences themselves.
    pub mask_raw_delims: bool,
    /// Blank `"..."` string interiors (only when closed before a blank line `\n\n` or EOF).
    pub mask_strings: bool,
}

fn mask_typst_block_comment(bytes: &[u8], out: &mut [u8], start: usize) -> usize {
    let len = bytes.len();
    out[start] = b' ';
    out[start + 1] = b' ';
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < len && depth > 0 {
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out[i] = b' ';
            out[i + 1] = b' ';
            depth += 1;
            i += 2;
        } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
            out[i] = b' ';
            out[i + 1] = b' ';
            depth -= 1;
            i += 2;
        } else {
            if bytes[i] != b'\n' {
                out[i] = b' ';
            }
            i += 1;
        }
    }
    i
}

fn mask_typst_raw_span(
    bytes: &[u8],
    out: &mut [u8],
    start: usize,
    mask_body: bool,
    mask_delims: bool,
) -> usize {
    let len = bytes.len();
    let mut ticks = 0usize;
    while start + ticks < len && bytes[start + ticks] == b'`' {
        ticks += 1;
    }
    if mask_delims {
        for b in &mut out[start..start + ticks] {
            *b = b' ';
        }
    }
    let body_start = start + ticks;
    let mut k = body_start;
    let mut found_end = len;
    while k < len {
        if bytes[k] == b'`' {
            let mut close_ticks = 0usize;
            while k + close_ticks < len && bytes[k + close_ticks] == b'`' {
                close_ticks += 1;
            }
            if close_ticks >= ticks {
                found_end = k;
                if mask_delims {
                    for b in &mut out[k..k + close_ticks] {
                        *b = b' ';
                    }
                }
                k += close_ticks;
                break;
            }
            k += close_ticks;
        } else {
            k += 1;
        }
    }
    if mask_body {
        for b in &mut out[body_start..found_end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    k
}

fn scan_typst_string(bytes: &[u8], out: &mut [u8], start: usize, mask_interior: bool) -> usize {
    let len = bytes.len();
    // Only treat as a string literal when closed before a blank line (`\n\n`) or EOF so an
    // unmatched prose quote (e.g. an inch mark) never swallows subsequent comments/labels.
    let mut k = start + 1;
    let mut closed = None;
    while k < len {
        if bytes[k] == b'\\' && k + 1 < len {
            k += 2;
            continue;
        }
        if bytes[k] == b'"' {
            closed = Some(k);
            break;
        }
        if bytes[k] == b'\n' {
            let mut p = k + 1;
            while p < len && matches!(bytes[p], b' ' | b'\t' | b'\r') {
                p += 1;
            }
            if p < len && bytes[p] == b'\n' {
                break;
            }
        }
        k += 1;
    }
    if let Some(close_idx) = closed {
        if mask_interior {
            for b in &mut out[start + 1..close_idx] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
        close_idx + 1
    } else {
        start + 1
    }
}

/// Mask Typst line comments (`//`), nested block comments (`/* ... */`), and optionally raw
/// backtick spans / string interiors with ASCII spaces while preserving exact byte offsets and `\n`.
pub(crate) fn mask_typst(src: &str, opts: TypstMaskOptions) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = bytes.to_vec();
    let mut i = 0usize;

    while i < len {
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = mask_typst_block_comment(bytes, &mut out, i);
            continue;
        }
        if bytes[i] == b'`' {
            i = mask_typst_raw_span(bytes, &mut out, i, opts.mask_raw_body, opts.mask_raw_delims);
            continue;
        }
        if bytes[i] == b'"' && !is_escaped_by_backslashes(bytes, i) {
            i = scan_typst_string(bytes, &mut out, i, opts.mask_strings);
            continue;
        }
        i += 1;
    }

    #[expect(
        clippy::expect_used,
        reason = "only ASCII comment/raw/string bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("mask_typst preserves valid UTF-8")
}

/// Detect the highest `#1`..`#9` parameter slot referenced in a TeX macro body (ignoring `\#` and `##`).
pub fn detect_tex_macro_arity(expansion: &str) -> u8 {
    let bytes = expansion.as_bytes();
    let mut i = 0usize;
    let mut max_arg = 0u8;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'#' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'#' {
                i += 2;
                continue;
            }
            if i + 1 < bytes.len() && (b'1'..=b'9').contains(&bytes[i + 1]) {
                let n = bytes[i + 1] - b'0';
                if n > max_arg {
                    max_arg = n;
                }
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    max_arg
}

/// Consume a TeX math span starting at byte offset `start` (`$$...$$`, `$...$`, `\(...\)`, or
/// `\[...\]`), honoring backslash escape parity (`\\$` starts math, `\$` does not; `\\[2pt]` is
/// not display math) and stepping by UTF-8 character width. Returns the exclusive end byte offset.
pub(crate) fn consume_math_span(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    if start + 1 < bytes.len()
        && bytes[start] == b'$'
        && bytes[start + 1] == b'$'
        && !is_escaped_by_backslashes(bytes, start)
    {
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'$' && bytes[i + 1] == b'$' && !is_escaped_by_backslashes(bytes, i) {
                return Some(i + 2);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    if bytes[start] == b'$' && !is_escaped_by_backslashes(bytes, start) {
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next_len = input[i + 1..].chars().next().map_or(0, char::len_utf8);
                i += 1 + next_len;
                continue;
            }
            if bytes[i] == b'$' {
                return Some(i + 1);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    if bytes[start] == b'\\'
        && start + 1 < bytes.len()
        && (bytes[start + 1] == b'(' || bytes[start + 1] == b'[')
        && !is_escaped_by_backslashes(bytes, start)
    {
        let close = if bytes[start + 1] == b'(' { b')' } else { b']' };
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'\\' && bytes[i + 1] == close && !is_escaped_by_backslashes(bytes, i) {
                return Some(i + 2);
            }
            i += input[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(bytes.len());
    }
    None
}

/// Extract all LaTeX control sequences (`\foo` with 1+ ASCII letters) present in `text`,
/// skipping unescaped `%` comments and `\\` line breaks so `\\foo` does not match `\foo`.
pub fn collect_tex_control_sequences(text: &str, out: &mut std::collections::BTreeSet<String>) {
    for raw_line in text.split_inclusive('\n') {
        let code = strip_tex_comment_line(raw_line);
        let bytes = code.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                let start = i;
                i += 1;
                if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    out.insert(code[start..i].to_string());
                } else if i < bytes.len() {
                    // Single non-alphabetic control symbol (`\\`, `\%`, `\{`, etc.)
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::consume_math_span;

    #[test]
    fn consume_math_span_honors_backslash_escape_parity() {
        // `\\$x$` has an even number of backslashes before `$`, so `$x$` starts math.
        let s1 = r"\\$x$";
        assert_eq!(consume_math_span(s1, 2), Some(s1.len()));

        // `\$x$` is an escaped dollar sign, not inline math.
        assert_eq!(consume_math_span(r"\$x$", 1), None);

        // `\\[2pt]` is a TeX line break with optional spacing, not `\[...\]` display math.
        assert_eq!(consume_math_span(r"\\[2pt] foo", 1), None);

        // `\\(a)` has an escaped backslash before `(`, not `\(...\)` inline math.
        assert_eq!(consume_math_span(r"\\(a)", 1), None);

        // `$$a\$$b$$` must not close on the escaped `\$` inside `$$...$$`.
        let s5 = r"$$a\$$b$$";
        assert_eq!(consume_math_span(s5, 0), Some(s5.len()));

        // Out-of-bounds start returns None safely.
        assert_eq!(consume_math_span("$x$", 99), None);
    }
}
