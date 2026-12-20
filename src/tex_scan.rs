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

/// Strip TeX `%` comments to end-of-line while preserving escaped `\%` and line-break `\\`.
pub(crate) fn strip_tex_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.replace("\r\n", "\n").split_inclusive('\n') {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '%' {
                if line.ends_with('\n') {
                    out.push('\n');
                }
                break;
            } else {
                out.push(c);
            }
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
    if !mask_interior {
        let mut i = start + 1;
        while i < len {
            if bytes[i] == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            let end = bytes[i] == b'"';
            i += 1;
            if end {
                break;
            }
        }
        return i;
    }
    // Only mask when closed before a blank line (`\n\n`) or EOF so an unmatched prose quote
    // never swallows subsequent labels or definitions.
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
        for b in &mut out[start + 1..close_idx] {
            if *b != b'\n' {
                *b = b' ';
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
        if bytes[i] == b'"' && (!opts.mask_strings || !is_escaped_by_backslashes(bytes, i)) {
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
