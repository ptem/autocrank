//! Deterministic KaTeX math-span scanner and syntax/compatibility linter for Markdown cards,
//! notes, and `conventions.toml` files. Zero `Workspace` or `pulldown_cmark` coupling.

/// A single KaTeX syntax or compatibility lint finding in Markdown or `conventions.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KatexLintWarning {
    /// 1-based line number within the scanned markdown text.
    pub line: usize,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MathDelimiterKind {
    DoubleDollar,
    Bracket,
    Paren,
    SingleDollar,
}

impl MathDelimiterKind {
    fn is_display(self) -> bool {
        matches!(self, Self::DoubleDollar | Self::Bracket)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScannedMathSpan {
    /// Full byte range including opening and closing delimiters.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Inner math expression byte range excluding delimiters.
    pub(crate) inner_start: usize,
    pub(crate) inner_end: usize,
    pub(crate) kind: MathDelimiterKind,
}

pub(crate) use crate::tex_scan::is_escaped_by_backslashes as is_escaped_backslash_parity;
use crate::tex_scan::{find_balanced_delim_end, parse_tex_cs};

/// Parse a CommonMark fenced code opener at line start `pos` (0..=3 leading spaces + >=3 `` ` `` or `~`).
/// Returns `Some((fence_byte, fence_len, line_end_after_nl))`.
fn match_fence_open(src: &str, pos: usize) -> Option<(u8, usize, usize)> {
    let bytes = src.as_bytes();
    let mut i = pos;
    let mut spaces = 0usize;
    while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    if i >= bytes.len() || !matches!(bytes[i], b'`' | b'~') {
        return None;
    }
    let ch = bytes[i];
    let mut count = 0usize;
    while i + count < bytes.len() && bytes[i + count] == ch {
        count += 1;
    }
    if count < 3 {
        return None;
    }
    let line_end = src[i + count..]
        .find('\n')
        .map(|r| i + count + r + 1)
        .unwrap_or(bytes.len());
    // CommonMark: backtick fence info string cannot contain backticks
    if ch == b'`' && bytes[i + count..line_end].contains(&b'`') {
        return None;
    }
    Some((ch, count, line_end))
}

fn match_fence_close(src: &str, pos: usize, fence_ch: u8, min_len: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = pos;
    let mut spaces = 0usize;
    while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
        i += 1;
        spaces += 1;
    }
    let mut count = 0usize;
    while i + count < bytes.len() && bytes[i + count] == fence_ch {
        count += 1;
    }
    if count < min_len {
        return None;
    }
    let mut j = i + count;
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r') {
        j += 1;
    }
    if j == bytes.len() {
        Some(j)
    } else if bytes[j] == b'\n' {
        Some(j + 1)
    } else {
        None
    }
}

/// Find matching closing inline-code backtick run of exact length `ticks` after `after_open`.
fn find_inline_code_close(bytes: &[u8], after_open: usize, ticks: usize) -> Option<usize> {
    let mut i = after_open;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut k = i;
            while k < bytes.len() && bytes[k] == b'`' {
                k += 1;
            }
            if k - i == ticks {
                return Some(k);
            }
            i = k;
        } else {
            i += 1;
        }
    }
    None
}

/// Match `right` delimiter starting at `inner_start` using the exact brace-depth and backslash
/// stepping logic of vendored `assets/vendor/auto-render.min.js`.
/// When `stop_at_blank_line` is true (inline `$...$`), stops at `\n\n` and requires the closing `$`
/// not to be preceded by ASCII whitespace or immediately followed by an ASCII digit.
fn find_auto_render_close(
    src: &str,
    inner_start: usize,
    right: &str,
    stop_at_blank_line: bool,
) -> Option<usize> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let rlen = right.len();
    let mut r = inner_start;
    let mut brace_depth: isize = 0;

    while r < n {
        if stop_at_blank_line && bytes[r] == b'\n' && r + 1 < n && bytes[r + 1] == b'\n' {
            return None;
        }
        if brace_depth <= 0 && src[r..].starts_with(right) {
            if stop_at_blank_line {
                let prev_space = r > inner_start && matches!(bytes[r - 1], b' ' | b'\t' | b'\r');
                let next_digit = r + rlen < n && bytes[r + rlen].is_ascii_digit();
                if prev_space || next_digit {
                    r += 1;
                    continue;
                }
            }
            return Some(r);
        }
        match bytes[r] {
            b'\\' => {
                // Skip escaped next byte/char just like `auto-render.min.js` (`"\\" === ch ? r++`)
                if r + 1 < n {
                    let ch_len = src[r + 1..].chars().next().map_or(1, char::len_utf8);
                    r += 1 + ch_len;
                    continue;
                }
            }
            b'{' => brace_depth += 1,
            b'}' => brace_depth -= 1,
            _ => {}
        }
        let ch_len = src[r..].chars().next().map_or(1, char::len_utf8);
        r += ch_len;
    }
    None
}

fn advance_line_cursor(bytes: &[u8], cursor: &mut usize, line: &mut usize, pos: usize) -> usize {
    let end = pos.min(bytes.len());
    if end > *cursor {
        *line += bytes[*cursor..end].iter().filter(|&&b| b == b'\n').count();
        *cursor = end;
    }
    *line
}

fn looks_like_unclosed_tex_after_dollar(tail: &str) -> bool {
    // Stop at paragraph boundary (`\n\n`)
    let para = tail.split("\n\n").next().unwrap_or(tail);
    let trimmed = para.trim_start();
    // Ignore currency (`$100`, `$12.50`) or shell vars (`$HOME`, `$PATH`) without TeX syntax
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                    return true;
                }
            }
            b'^' | b'{' | b'}' => return true,
            b'_' => {
                // Distinguish math subscript (`a_i`, `x_{n}`) from uppercase shell variable (`$MY_VAR`)
                let prev_upper = i > 0 && bytes[i - 1].is_ascii_uppercase();
                let next_upper = i + 1 < bytes.len() && bytes[i + 1].is_ascii_uppercase();
                if !(prev_upper && next_upper) {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Advance past a fenced code block line/delimiter or inline backtick code span at byte offset `i`.
/// Returns `Some(next_i)` when `src[i..next_i]` belongs to code/fence text and should be skipped verbatim.
pub(crate) fn advance_code_or_fence(
    src: &str,
    i: usize,
    fence: &mut Option<(u8, usize)>,
) -> Option<usize> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let at_line_start = i == 0 || bytes[i - 1] == b'\n';
    if at_line_start {
        if let Some((fch, flen)) = *fence {
            if let Some(after) = match_fence_close(src, i, fch, flen) {
                *fence = None;
                return Some(after);
            }
            return Some(src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n));
        }
        if let Some((fch, flen, after)) = match_fence_open(src, i) {
            *fence = Some((fch, flen));
            return Some(after);
        }
    }
    if fence.is_some() {
        return Some(src[i..].find('\n').map(|r| i + r + 1).unwrap_or(n));
    }
    if bytes[i] == b'`' {
        let mut k = i;
        while k < n && bytes[k] == b'`' {
            k += 1;
        }
        return Some(find_inline_code_close(bytes, k, k - i).unwrap_or(k));
    }
    None
}

/// Scan a Markdown string for all KaTeX math spans (and optionally collect unclosed-delimiter warnings).
pub(crate) fn scan_markdown_math_spans(
    src: &str,
    unclosed_warnings: Option<&mut Vec<KatexLintWarning>>,
) -> Vec<ScannedMathSpan> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let mut fence: Option<(u8, usize)> = None;
    let mut warnings = unclosed_warnings;
    let mut line_cursor = 0usize;
    let mut cur_line = 1usize;
    let mut push_unclosed = |pos: usize, msg: &str| {
        if let Some(ref mut w) = warnings {
            w.push(KatexLintWarning {
                line: advance_line_cursor(bytes, &mut line_cursor, &mut cur_line, pos),
                code: "unclosed_math_delimiter",
                message: msg.into(),
            });
        }
    };

    while i < n {
        if let Some(next_i) = advance_code_or_fence(src, i, &mut fence) {
            i = next_i;
            continue;
        }

        // Display/inline two-byte delimiters (`$$`, `\[`, `\(`)
        let delim2 = [
            (
                "$$",
                "$$",
                MathDelimiterKind::DoubleDollar,
                "Unclosed display math delimiter `$$`",
            ),
            (
                "\\[",
                "\\]",
                MathDelimiterKind::Bracket,
                "Unclosed display math delimiter `\\[`",
            ),
            (
                "\\(",
                "\\)",
                MathDelimiterKind::Paren,
                "Unclosed inline math delimiter `\\(`",
            ),
        ]
        .into_iter()
        .find(|(open, _, _, _)| src[i..].starts_with(open));
        if let Some((_, close, kind, err_msg)) = delim2
            && !is_escaped_backslash_parity(bytes, i)
        {
            if let Some(close_pos) = find_auto_render_close(src, i + 2, close, false) {
                spans.push(ScannedMathSpan {
                    start: i,
                    end: close_pos + 2,
                    inner_start: i + 2,
                    inner_end: close_pos,
                    kind,
                });
                i = close_pos + 2;
            } else {
                push_unclosed(i, err_msg);
                i += 2;
            }
            continue;
        }

        // Inline math `$...$` (not escaped by odd backslashes, not immediately followed by horizontal space or `$`;
        // newline-adjacent `$` is allowed when the span contains TeX syntax before a blank line).
        if bytes[i] == b'$' && !is_escaped_backslash_parity(bytes, i) {
            let next_ok = i + 1 < n
                && !matches!(bytes[i + 1], b' ' | b'\t' | b'\r')
                && bytes[i + 1] != b'$'
                && (bytes[i + 1] != b'\n' || (i + 2 < n && bytes[i + 2] != b'\n'));
            if next_ok {
                if let Some(close_pos) = find_auto_render_close(src, i + 1, "$", true)
                    && (bytes[i + 1] != b'\n'
                        || looks_like_unclosed_tex_after_dollar(&src[i + 1..close_pos]))
                {
                    spans.push(ScannedMathSpan {
                        start: i,
                        end: close_pos + 1,
                        inner_start: i + 1,
                        inner_end: close_pos,
                        kind: MathDelimiterKind::SingleDollar,
                    });
                    i = close_pos + 1;
                    continue;
                } else if bytes[i + 1] != b'\n'
                    && looks_like_unclosed_tex_after_dollar(&src[i + 1..])
                {
                    push_unclosed(i, "Possible unclosed inline math delimiter `$`");
                }
            }
        }

        let Some(ch) = src[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
    }

    spans
}

/// Exact environment allowlist supported by vendored `assets/vendor/katex.min.js` (v0.16.11).
const KATEX_SUPPORTED_ENVS: &[&str] = &[
    "array",
    "darray",
    "matrix",
    "pmatrix",
    "bmatrix",
    "Bmatrix",
    "vmatrix",
    "Vmatrix",
    "matrix*",
    "pmatrix*",
    "bmatrix*",
    "Bmatrix*",
    "vmatrix*",
    "Vmatrix*",
    "smallmatrix",
    "subarray",
    "cases",
    "dcases",
    "rcases",
    "drcases",
    "align",
    "align*",
    "aligned",
    "split",
    "gathered",
    "gather",
    "gather*",
    "alignat",
    "alignat*",
    "alignedat",
    "equation",
    "equation*",
    "CD",
];

/// Environments that KaTeX v0.16.11 rejects inside inline math (`$...$` / `\(...\)`).
const KATEX_DISPLAY_ONLY_ENVS: &[&str] = &[
    "align",
    "align*",
    "split",
    "gather",
    "gather*",
    "alignat",
    "alignat*",
    "equation",
    "equation*",
    "CD",
];

/// Spacing / internal commands that KaTeX v0.16.11 rejects immediately before `^` or `_`.
const KATEX_SCRIPT_FORBIDDEN_ATOMS: &[&str] = &[
    "\\,",
    "\\!",
    "\\:",
    "\\;",
    "\\thinspace",
    "\\medspace",
    "\\thickspace",
    "\\negthinspace",
    "\\negmedspace",
    "\\negthickspace",
    "\\enskip",
    "\\quad",
    "\\qquad",
    "\\relax",
];

fn find_balanced_braces_in_math(src: &str, open_pos: usize) -> Option<usize> {
    find_balanced_delim_end(src.as_bytes(), open_pos, b'{', b'}')
}

fn find_balanced_brackets_in_math(src: &str, open_pos: usize) -> Option<usize> {
    find_balanced_delim_end(src.as_bytes(), open_pos, b'[', b']')
}

fn is_text_mode_command(cs: &str) -> bool {
    matches!(
        cs,
        "\\text"
            | "\\textrm"
            | "\\textbf"
            | "\\textit"
            | "\\texttt"
            | "\\textsf"
            | "\\textnormal"
            | "\\textmd"
            | "\\textup"
            | "\\hbox"
            | "\\mbox"
            | "\\tag"
            | "\\label"
            | "\\ref"
            | "\\eqref"
            | "\\url"
            | "\\htmlId"
            | "\\htmlClass"
            | "\\htmlStyle"
    )
}

fn is_single_braced_arg_math_cmd(cs: &str) -> bool {
    matches!(
        cs,
        "\\mathbb"
            | "\\mathcal"
            | "\\mathfrak"
            | "\\mathscr"
            | "\\mathrm"
            | "\\mathbf"
            | "\\mathit"
            | "\\mathsf"
            | "\\mathtt"
            | "\\boldsymbol"
            | "\\bm"
            | "\\operatorname"
            | "\\hat"
            | "\\bar"
            | "\\tilde"
            | "\\vec"
            | "\\dot"
            | "\\ddot"
            | "\\overline"
            | "\\underline"
            | "\\widehat"
            | "\\widetilde"
            | "\\sqrt"
            | "\\text"
            | "\\textrm"
            | "\\textbf"
            | "\\textit"
            | "\\texttt"
            | "\\textsf"
            | "\\textnormal"
            | "\\hbox"
            | "\\mbox"
            | "\\phantom"
            | "\\hphantom"
            | "\\vphantom"
            | "\\cancel"
            | "\\boxed"
            | "\\mathord"
            | "\\mathrel"
            | "\\mathbin"
            | "\\mathop"
            | "\\mathopen"
            | "\\mathclose"
            | "\\mathpunct"
            | "\\mathinner"
    )
}

fn is_two_braced_arg_math_cmd(cs: &str) -> bool {
    matches!(
        cs,
        "\\frac"
            | "\\dfrac"
            | "\\tfrac"
            | "\\cfrac"
            | "\\binom"
            | "\\dbinom"
            | "\\tbinom"
            | "\\overset"
            | "\\underset"
            | "\\stackrel"
    )
}

#[derive(Debug, Clone, Copy, Default)]
struct ScriptFrame {
    has_sup: bool,
    has_sub: bool,
    sup_from_prime_only: bool,
    last_forbidden_atom: Option<&'static str>,
}

const MAX_KATEX_LINT_DEPTH: usize = 64;

struct MathLintState<'a> {
    expr: &'a str,
    bytes: &'a [u8],
    display_mode: bool,
    base_line: usize,
    depth: usize,
    warnings: &'a mut Vec<KatexLintWarning>,
    brace_depth: usize,
    frames: Vec<ScriptFrame>,
    left_stack: Vec<(usize, usize)>,
    env_stack: Vec<(String, usize)>,
    newline_offsets: Option<Vec<usize>>,
}

impl<'a> MathLintState<'a> {
    fn new(
        expr: &'a str,
        display_mode: bool,
        base_line: usize,
        depth: usize,
        warnings: &'a mut Vec<KatexLintWarning>,
    ) -> Self {
        Self {
            expr,
            bytes: expr.as_bytes(),
            display_mode,
            base_line,
            depth,
            warnings,
            brace_depth: 0,
            frames: vec![ScriptFrame::default()],
            left_stack: Vec::new(),
            env_stack: Vec::new(),
            newline_offsets: None,
        }
    }

    fn line_at(&mut self, offset: usize) -> usize {
        let end = offset.min(self.bytes.len());
        let bytes = self.bytes;
        let nls = self.newline_offsets.get_or_insert_with(|| {
            bytes
                .iter()
                .enumerate()
                .filter_map(|(idx, &b)| (b == b'\n').then_some(idx))
                .collect()
        });
        self.base_line + nls.partition_point(|&nl| nl < end)
    }

    fn reset_top_frame(&mut self) {
        if let Some(top) = self.frames.last_mut() {
            *top = ScriptFrame::default();
        }
    }

    fn push_warn(&mut self, offset: usize, code: &'static str, message: impl Into<String>) {
        let line = self.line_at(offset);
        self.warnings.push(KatexLintWarning {
            line,
            code,
            message: message.into(),
        });
    }

    fn handle_close_brace(&mut self, pos: usize) {
        if self.brace_depth == 0 {
            self.push_warn(
                pos,
                "unbalanced_braces",
                "Unmatched closing brace `}` in math expression",
            );
            return;
        }
        // Any `\left` opened inside this brace group must be closed before `}`
        while let Some(&(l_depth, l_pos)) = self.left_stack.last() {
            if l_depth == self.brace_depth {
                self.left_stack.pop();
                self.push_warn(
                    l_pos,
                    "unmatched_left_right",
                    "Unclosed `\\left` inside `{...}` group without matching `\\right`",
                );
            } else {
                break;
            }
        }
        self.brace_depth -= 1;
        self.frames.pop();
        // Closing `{...}` itself becomes a fresh base atom in the parent frame
        self.reset_top_frame();
    }

    fn handle_prime(&mut self, start_i: usize) -> usize {
        let mut i = start_i;
        while i < self.bytes.len() && self.bytes[i] == b'\'' {
            i += 1;
        }
        if let Some(top) = self.frames.last_mut() {
            if let Some(forb) = top.last_forbidden_atom {
                top.last_forbidden_atom = None;
                self.push_warn(
                    start_i,
                    "script_after_spacing",
                    format!(
                        "Prime `'` directly after spacing/internal command `{forb}` fails in KaTeX (insert `{{}}` before `'`)"
                    ),
                );
            } else if top.has_sup && !top.sup_from_prime_only {
                self.push_warn(
                    start_i,
                    "double_superscript",
                    "Double superscript (prime `'` after an existing superscript `^`) fails in KaTeX",
                );
            } else {
                top.has_sup = true;
                top.sup_from_prime_only = true;
            }
        }
        i
    }

    fn handle_script(&mut self, script_pos: usize) -> usize {
        let b = self.bytes[script_pos];
        let is_sup = b == b'^';
        if let Some(top) = self.frames.last_mut() {
            if let Some(forb) = top.last_forbidden_atom {
                top.last_forbidden_atom = None;
                self.push_warn(
                    script_pos,
                    "script_after_spacing",
                    format!(
                        "`{}` directly after spacing/internal command `{forb}` fails in KaTeX (use `{forb}{{}}{}` instead)",
                        b as char, b as char
                    ),
                );
            } else if is_sup {
                let double = top.has_sup && !top.sup_from_prime_only;
                top.has_sup = true;
                top.sup_from_prime_only = false;
                if double {
                    self.push_warn(
                        script_pos,
                        "double_superscript",
                        "Double superscript (`a^b^c` or `a'_1^2`) fails in KaTeX; group as `{a^b}^c`",
                    );
                }
            } else {
                let double = top.has_sub;
                top.has_sub = true;
                top.sup_from_prime_only = false;
                if double {
                    self.push_warn(
                        script_pos,
                        "double_subscript",
                        "Double subscript (`a_b_c`) fails in KaTeX; group as `{a_b}_c`",
                    );
                }
            }
        }

        // Consume the script argument cleanly so its tokens do NOT reset the base atom's script state!
        let n = self.bytes.len();
        let j = skip_ascii_ws(self.bytes, script_pos + 1);
        if j >= n || self.bytes[j] == b'}' {
            self.push_warn(
                script_pos,
                "missing_script_arg",
                format!("Missing argument after `{}` in math expression", b as char),
            );
            return j;
        }
        if self.bytes[j] == b'{' {
            if let Some(end_g) = find_balanced_braces_in_math(self.expr, j) {
                let sub_line = self.line_at(j);
                lint_math_slice_depth(
                    &self.expr[j + 1..end_g - 1],
                    self.display_mode,
                    sub_line,
                    self.depth + 1,
                    self.warnings,
                );
                return end_g;
            }
            self.push_warn(
                j,
                "unbalanced_braces",
                "Unclosed `{` brace in math script argument",
            );
            return n;
        }
        if self.bytes[j] == b'\\'
            && let Some((arg_cs, mut after_arg_cs)) = parse_tex_cs(self.expr, j)
        {
            if arg_cs == "\\sqrt" {
                let k = skip_ascii_ws(self.bytes, after_arg_cs);
                if k < n
                    && self.bytes[k] == b'['
                    && let Some(be) = find_balanced_brackets_in_math(self.expr, k)
                {
                    after_arg_cs = be;
                }
            }
            if is_single_braced_arg_math_cmd(arg_cs) {
                let k = skip_ascii_ws(self.bytes, after_arg_cs);
                if k < n
                    && self.bytes[k] == b'{'
                    && let Some(ge) = find_balanced_braces_in_math(self.expr, k)
                {
                    if !is_text_mode_command(arg_cs) {
                        let sub_line = self.line_at(k);
                        lint_math_slice_depth(
                            &self.expr[k + 1..ge - 1],
                            self.display_mode,
                            sub_line,
                            self.depth + 1,
                            self.warnings,
                        );
                    }
                    after_arg_cs = ge;
                }
            } else if matches!(arg_cs, "\\href" | "\\textcolor" | "\\colorbox") {
                let k1 = skip_ascii_ws(self.bytes, after_arg_cs);
                if k1 < n
                    && self.bytes[k1] == b'{'
                    && let Some(ge1) = find_balanced_braces_in_math(self.expr, k1)
                {
                    // Arg 1 is a URL (`\href`) or color name (`\textcolor`, `\colorbox`), not math.
                    after_arg_cs = ge1;
                    let k2 = skip_ascii_ws(self.bytes, after_arg_cs);
                    if k2 < n
                        && self.bytes[k2] == b'{'
                        && let Some(ge2) = find_balanced_braces_in_math(self.expr, k2)
                    {
                        let sub_line = self.line_at(k2);
                        if arg_cs == "\\textcolor" {
                            lint_math_slice_depth(
                                &self.expr[k2 + 1..ge2 - 1],
                                self.display_mode,
                                sub_line,
                                self.depth + 1,
                                self.warnings,
                            );
                        } else {
                            lint_nested_math_in_text_depth(
                                &self.expr[k2 + 1..ge2 - 1],
                                sub_line,
                                self.depth + 1,
                                self.warnings,
                            );
                        }
                        after_arg_cs = ge2;
                    }
                }
            } else if is_two_braced_arg_math_cmd(arg_cs) {
                for _ in 0..2 {
                    let k = skip_ascii_ws(self.bytes, after_arg_cs);
                    if k < n
                        && self.bytes[k] == b'{'
                        && let Some(ge) = find_balanced_braces_in_math(self.expr, k)
                    {
                        let sub_line = self.line_at(k);
                        lint_math_slice_depth(
                            &self.expr[k + 1..ge - 1],
                            self.display_mode,
                            sub_line,
                            self.depth + 1,
                            self.warnings,
                        );
                        after_arg_cs = ge;
                    }
                }
            }
            return after_arg_cs;
        }
        // Single non-whitespace character argument (e.g. `a^2`, `x_i`)
        let ch_len = self.expr[j..].chars().next().map_or(1, char::len_utf8);
        j + ch_len
    }

    fn handle_control_seq(&mut self, i: usize) -> usize {
        let n = self.bytes.len();
        let Some((cs, after_cs)) = parse_tex_cs(self.expr, i) else {
            return i + 1;
        };

        // `\limits` / `\nolimits` preserve the current operator's script frame
        if matches!(cs, "\\limits" | "\\nolimits") {
            return after_cs;
        }

        // `\verb<d>...<d>`
        if cs == "\\verb" {
            let mut k = after_cs;
            if k < n && self.bytes[k] == b'*' {
                k += 1;
            }
            if let Some(delim) = self.expr[k..].chars().next() {
                k += delim.len_utf8();
                while let Some(ch) = self.expr[k..].chars().next() {
                    k += ch.len_utf8();
                    if ch == delim {
                        break;
                    }
                }
            }
            self.reset_top_frame();
            return k;
        }

        // `\left` and `\right` exact boundary matching
        if cs == "\\left" || cs == "\\right" {
            let k = skip_ascii_ws(self.bytes, after_cs);
            let next_i = if k >= n || self.bytes[k] == b'}' {
                self.push_warn(
                    i,
                    "unmatched_left_right",
                    format!("`{cs}` is missing its delimiter token"),
                );
                after_cs
            } else {
                if cs == "\\left" {
                    self.left_stack.push((self.brace_depth, i));
                } else {
                    match self.left_stack.last().copied() {
                        Some((l_depth, _)) if l_depth == self.brace_depth => {
                            self.left_stack.pop();
                        }
                        _ => {
                            self.push_warn(
                                i,
                                "unmatched_left_right",
                                "Unmatched `\\right` without matching `\\left` in the same group",
                            );
                        }
                    }
                }
                if self.bytes[k] == b'\\' {
                    parse_tex_cs(self.expr, k).map_or(k + 1, |(_, e)| e)
                } else {
                    k + self.expr[k..].chars().next().map_or(1, char::len_utf8)
                }
            };
            self.reset_top_frame();
            return next_i;
        }

        // `\begin{env}` and `\end{env}`
        if (cs == "\\begin" || cs == "\\end")
            && let k = skip_ascii_ws(self.bytes, after_cs)
            && k < n
            && self.bytes[k] == b'{'
            && let Some(ge) = find_balanced_braces_in_math(self.expr, k)
        {
            let env_name = self.expr[k + 1..ge - 1].trim();
            let next_i = if cs == "\\begin" {
                if !KATEX_SUPPORTED_ENVS.contains(&env_name) {
                    self.push_warn(
                        i,
                        "unsupported_katex_env",
                        format!("Unsupported KaTeX environment `\\begin{{{env_name}}}`"),
                    );
                } else if !self.display_mode && KATEX_DISPLAY_ONLY_ENVS.contains(&env_name) {
                    self.push_warn(
                        i,
                        "display_only_env_inline",
                        format!(
                            "Environment `\\begin{{{env_name}}}` requires display math (`$$...$$` or `\\[...\\]`), not inline math"
                        ),
                    );
                }
                self.env_stack.push((env_name.to_string(), i));
                // Consume column spec `{cc}` for `array`/`darray`
                let mut next_i = ge;
                if matches!(env_name, "array" | "darray") {
                    let cspec = skip_ascii_ws(self.bytes, next_i);
                    if cspec < n
                        && self.bytes[cspec] == b'{'
                        && let Some(ce) = find_balanced_braces_in_math(self.expr, cspec)
                    {
                        next_i = ce;
                    }
                }
                next_i
            } else {
                match self.env_stack.pop() {
                    None => {
                        self.push_warn(
                            i,
                            "mismatched_env",
                            format!(
                                "Unmatched `\\end{{{env_name}}}` without matching `\\begin{{{env_name}}}`"
                            ),
                        );
                    }
                    Some((opened, _)) if opened != env_name => {
                        self.push_warn(
                            i,
                            "mismatched_env",
                            format!(
                                "Mismatched environment: expected `\\end{{{opened}}}`, found `\\end{{{env_name}}}`"
                            ),
                        );
                    }
                    Some(_) => {}
                }
                ge
            };
            self.reset_top_frame();
            return next_i;
        }

        // `\hspace` / `\hspace*` consumes `{len}` and still leaves a script-forbidden atom
        if cs == "\\hspace" {
            let mut k = after_cs;
            let mut forb: &'static str = "\\hspace";
            if k < n && self.bytes[k] == b'*' {
                k += 1;
                forb = "\\hspace*";
            }
            let g = skip_ascii_ws(self.bytes, k);
            let next_i = if g < n
                && self.bytes[g] == b'{'
                && let Some(ge) = find_balanced_braces_in_math(self.expr, g)
            {
                ge
            } else {
                k
            };
            if let Some(top) = self.frames.last_mut() {
                *top = ScriptFrame {
                    last_forbidden_atom: Some(forb),
                    ..ScriptFrame::default()
                };
            }
            return next_i;
        }

        // Other spacing/internal commands forbidden immediately before `^` or `_`
        if let Some(&forb) = KATEX_SCRIPT_FORBIDDEN_ATOMS.iter().find(|&&c| c == cs) {
            if let Some(top) = self.frames.last_mut() {
                *top = ScriptFrame {
                    last_forbidden_atom: Some(forb),
                    ..ScriptFrame::default()
                };
            }
            return after_cs;
        }

        // Two-argument meta commands (`\href{url}{text}`, `\textcolor{color}{math}`, `\colorbox{color}{text}`):
        // skip arg 1 (URL/color name) and lint arg 2 as math (`\textcolor`) or nested-math-in-text (`\href`, `\colorbox`).
        if matches!(cs, "\\href" | "\\textcolor" | "\\colorbox") {
            return self.handle_two_arg_meta_cmd(cs, after_cs);
        }
        if is_text_mode_command(cs) {
            let mut cur = after_cs;
            if cs == "\\tag" && cur < n && self.bytes[cur] == b'*' {
                cur += 1;
            }
            let t = skip_ascii_ws(self.bytes, cur);
            if t < n
                && self.bytes[t] == b'{'
                && let Some(te) = find_balanced_braces_in_math(self.expr, t)
            {
                if !matches!(cs, "\\url" | "\\label" | "\\ref" | "\\eqref") {
                    let sub_line = self.line_at(t);
                    lint_nested_math_in_text_depth(
                        &self.expr[t + 1..te - 1],
                        sub_line,
                        self.depth + 1,
                        self.warnings,
                    );
                }
                self.reset_top_frame();
                return te;
            }
        }

        // Ordinary math control sequence starts a fresh base atom
        self.reset_top_frame();
        after_cs
    }

    fn handle_two_arg_meta_cmd(&mut self, cs: &str, after_cs: usize) -> usize {
        let n = self.bytes.len();
        let mut cur = after_cs;
        let u = skip_ascii_ws(self.bytes, cur);
        if u < n
            && self.bytes[u] == b'{'
            && let Some(ue) = find_balanced_braces_in_math(self.expr, u)
        {
            cur = ue;
            let t = skip_ascii_ws(self.bytes, cur);
            if t < n
                && self.bytes[t] == b'{'
                && let Some(te) = find_balanced_braces_in_math(self.expr, t)
            {
                let sub_line = self.line_at(t);
                if cs == "\\textcolor" {
                    lint_math_slice_depth(
                        &self.expr[t + 1..te - 1],
                        self.display_mode,
                        sub_line,
                        self.depth + 1,
                        self.warnings,
                    );
                } else {
                    lint_nested_math_in_text_depth(
                        &self.expr[t + 1..te - 1],
                        sub_line,
                        self.depth + 1,
                        self.warnings,
                    );
                }
                cur = te;
            }
        }
        self.reset_top_frame();
        cur
    }

    fn finish(mut self) {
        if self.brace_depth > 0 {
            self.warnings.push(KatexLintWarning {
                line: self.base_line,
                code: "unbalanced_braces",
                message: format!(
                    "Unclosed `{{` brace in math expression ({} unclosed)",
                    self.brace_depth
                ),
            });
        }
        let lefts = std::mem::take(&mut self.left_stack);
        for (_, l_pos) in lefts {
            let line = self.line_at(l_pos);
            self.warnings.push(KatexLintWarning {
                line,
                code: "unmatched_left_right",
                message: "Unclosed `\\left` without matching `\\right`".into(),
            });
        }
        let envs = std::mem::take(&mut self.env_stack);
        for (env_name, e_pos) in envs {
            let line = self.line_at(e_pos);
            self.warnings.push(KatexLintWarning {
                line,
                code: "mismatched_env",
                message: format!(
                    "Unclosed `\\begin{{{env_name}}}` without matching `\\end{{{env_name}}}`"
                ),
            });
        }
    }
}

/// Lint a single raw KaTeX math expression (without outer delimiters), attributing line offsets
/// relative to `base_line` (1-based).
pub fn lint_katex_math_expr(
    expr: &str,
    display_mode: bool,
    base_line: usize,
) -> Vec<KatexLintWarning> {
    let mut warnings = Vec::new();
    lint_math_slice_depth(expr, display_mode, base_line, 0, &mut warnings);
    warnings
}

fn lint_math_slice_depth(
    expr: &str,
    display_mode: bool,
    base_line: usize,
    depth: usize,
    warnings: &mut Vec<KatexLintWarning>,
) {
    if depth >= MAX_KATEX_LINT_DEPTH {
        warnings.push(KatexLintWarning {
            line: base_line,
            code: "excessive_nesting",
            message: format!(
                "Math expression nesting exceeds maximum lint depth ({MAX_KATEX_LINT_DEPTH})"
            ),
        });
        return;
    }
    let mut state = MathLintState::new(expr, display_mode, base_line, depth, warnings);
    let n = state.bytes.len();
    let mut i = 0usize;

    while i < n {
        let b = state.bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // TeX line comment inside display/multiline math (`%...\n`)
        if b == b'%' {
            while i < n && state.bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'{' {
            state.brace_depth += 1;
            state.frames.push(ScriptFrame::default());
            i += 1;
            continue;
        }
        if b == b'}' {
            state.handle_close_brace(i);
            i += 1;
            continue;
        }
        if b == b'\'' {
            i = state.handle_prime(i);
            continue;
        }
        if b == b'^' || b == b'_' {
            i = state.handle_script(i);
            continue;
        }
        if b == b'\\' {
            i = state.handle_control_seq(i);
            continue;
        }
        // Ordinary math character starts a fresh base atom
        state.reset_top_frame();
        let ch_len = expr[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    state.finish();
}

fn lint_nested_math_in_text_depth(
    text: &str,
    base_line: usize,
    depth: usize,
    warnings: &mut Vec<KatexLintWarning>,
) {
    if depth >= MAX_KATEX_LINT_DEPTH {
        warnings.push(KatexLintWarning {
            line: base_line,
            code: "excessive_nesting",
            message: format!(
                "Math expression nesting exceeds maximum lint depth ({MAX_KATEX_LINT_DEPTH})"
            ),
        });
        return;
    }
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut line_cursor = 0usize;
    let mut cur_line = base_line;
    while i < n {
        if bytes[i] == b'$'
            && !is_escaped_backslash_parity(bytes, i)
            && let Some(close) = find_auto_render_close(text, i + 1, "$", false)
        {
            let inner_line = advance_line_cursor(bytes, &mut line_cursor, &mut cur_line, i);
            lint_math_slice_depth(&text[i + 1..close], false, inner_line, depth + 1, warnings);
            i = close + 1;
            continue;
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
}

fn skip_ascii_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Deterministically lint all KaTeX math spans inside a Markdown document (cards, notes, conventions).
/// Uses the exact same code-fence, inline-code, and `auto-render` delimiter scanner as HTML rendering.
pub fn lint_katex_markdown(input: &str) -> Vec<KatexLintWarning> {
    let norm: std::borrow::Cow<'_, str> = if input.contains("\r\n") {
        std::borrow::Cow::Owned(input.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(input)
    };
    let mut warnings = Vec::new();
    let spans = scan_markdown_math_spans(&norm, Some(&mut warnings));
    let bytes = norm.as_bytes();
    let mut line_cursor = 0usize;
    let mut cur_line = 1usize;
    for sp in spans {
        let base_line = advance_line_cursor(bytes, &mut line_cursor, &mut cur_line, sp.inner_start);
        let inner = &norm[sp.inner_start..sp.inner_end];
        let mut span_warnings = lint_katex_math_expr(inner, sp.kind.is_display(), base_line);
        warnings.append(&mut span_warnings);
    }
    warnings.sort_by_key(|w| (w.line, w.code));
    warnings
}

/// Lint a card `.md` file that begins with `+++...+++` or `---...---` TOML frontmatter, returning
/// warnings with accurate 1-based file line numbers (skipping the frontmatter block).
pub fn lint_card_markdown_file(raw: &str) -> Vec<KatexLintWarning> {
    let norm = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (body, line_offset) = match crate::model::strip_frontmatter_block(&norm) {
        Ok(Some((_, body_str, offset))) => (body_str, offset),
        _ => (norm.as_str(), 0),
    };
    let mut warns = lint_katex_markdown(body);
    for w in &mut warns {
        w.line += line_offset;
    }
    warns
}

/// Lint a Lab note/trail `.md` file that may begin with optional `+++...+++` TOML frontmatter
/// (never treating Markdown `---` horizontal rules as frontmatter).
pub fn lint_note_markdown_file(raw: &str) -> Vec<KatexLintWarning> {
    let norm = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (body, line_offset) = match crate::model::strip_plus_frontmatter_block(&norm) {
        Ok(Some((_, body_str, offset))) => (body_str, offset),
        _ => (norm.as_str(), 0),
    };
    let mut warns = lint_katex_markdown(body);
    for w in &mut warns {
        w.line += line_offset;
    }
    warns
}

/// Lint a `ConventionsFile` (`conventions.toml` or `threads/<t>/conventions.toml`), checking
/// standing assumptions, each symbol, definition, and optional `katex_macro`/`tex` expansion.
pub fn lint_katex_conventions(conv: &crate::model::ConventionsFile) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(ref assump) = conv.standing_assumptions {
        for w in lint_katex_markdown(assump) {
            out.push(format!("standing_assumptions: {}", w.message));
        }
    }
    for (key, cv) in &conv.symbols {
        for w in lint_katex_markdown(&cv.symbol) {
            out.push(format!("convention `{key}` symbol: {}", w.message));
        }
        for w in lint_katex_markdown(&cv.definition) {
            out.push(format!("convention `{key}` definition: {}", w.message));
        }
        if let Some((ref cmd, ref exp)) = cv.katex_macro {
            let cmd_t = cmd.trim();
            if !crate::tex_scan::is_valid_tex_macro_cmd(cmd_t) {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` must start with `\\` followed by ASCII letters"
                ));
            }
            if let Some(prim) = crate::tex_scan::find_unsafe_tex_macro_primitive(exp) {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` invokes disallowed TeX primitive `\\{prim}`"
                ));
            }
            if crate::tex_scan::has_unbalanced_tex_braces(exp) {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` has unbalanced braces"
                ));
            }
            for w in lint_katex_math_expr(exp, false, 1) {
                out.push(format!(
                    "convention `{key}` katex_macro `{cmd}` expansion: {}",
                    w.message
                ));
            }
        } else if let Some(ref exp) = cv.tex {
            if let Some(prim) = crate::tex_scan::find_unsafe_tex_macro_primitive(exp) {
                out.push(format!(
                    "convention `{key}` tex invokes disallowed TeX primitive `\\{prim}`"
                ));
            }
            if crate::tex_scan::has_unbalanced_tex_braces(exp) {
                out.push(format!("convention `{key}` tex has unbalanced braces"));
            }
            for w in lint_katex_math_expr(exp, false, 1) {
                out.push(format!("convention `{key}` tex expansion: {}", w.message));
            }
        }
        if let Some(exp) = cv.normalized_expanded_tex() {
            if let Some(prim) = crate::tex_scan::find_unsafe_tex_macro_primitive(exp) {
                out.push(format!(
                    "convention `{key}` expanded_tex invokes disallowed TeX primitive `\\{prim}`"
                ));
            }
            if crate::tex_scan::has_unbalanced_tex_braces(exp) {
                out.push(format!(
                    "convention `{key}` expanded_tex has unbalanced braces"
                ));
            }
            for w in lint_katex_math_expr(exp, false, 1) {
                out.push(format!(
                    "convention `{key}` expanded_tex expansion: {}",
                    w.message
                ));
            }
        }
        if let Some((name, exp)) = cv.effective_typst_macro(key) {
            if crate::tex_scan::is_reserved_typst_ident(&name) {
                out.push(format!(
                    "convention `{key}` typst binding `{name}` is a reserved Typst keyword"
                ));
            }
            if let Some(reason) = crate::tex_scan::find_unsafe_typst_macro_expr(&exp) {
                out.push(format!(
                    "convention `{key}` typst binding `{name}` contains disallowed construct ({reason})"
                ));
            }
        }
        if let Some((name, exp)) = cv.effective_expanded_typst_macro(key)
            && let Some(reason) = crate::tex_scan::find_unsafe_typst_macro_expr(&exp)
        {
            out.push(format!(
                "convention `{key}` expanded_typst binding `{name}` contains disallowed construct ({reason})"
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn katex_linter_matches_katex_0_16_11_valid_and_invalid_matrix() {
        // 1. Valid KaTeX expressions must yield ZERO warnings
        let valid_md = r#"
Valid primes and scripts: $a'^2$, $a''^2$, $a'_1$, $a_1'$, $a_1'^2$, $a^2_3$, $a_3^2$, $f'(x)^2$, $x^\mathbb{R}_0$, $a^2 {b}^3$.
Valid spacing before script: $\ ^2$, $\enspace^2$, $~^2$, $\,{}^2$.
Valid escaped braces & delimiters: $\{a, b\}$, $\left\{ x \right\}$, $\left. \frac{a}{b} \right|_0$, $\leftarrow$, $\rightarrow$.
Valid nested math inside text: $\text{if $x^2 > 0$, don't stop}$, $\href{https://example.com/a_b_c}{link}$.
Valid inline aligned: $\begin{aligned}a &= b\end{aligned}$ and $\begin{gathered}a \\ b\end{gathered}$.
Valid display environments:
$$\begin{align} a &= b \end{align}$$
\[\begin{split} a &= b \end{split}\]
$$\begin{CD} A @>f>> B \end{CD}$$
Backslash parity before closing dollar: $\text{line}\\$ and literal \$100.
Plain currency and shell vars: costs $100 and $200, range $100-$200, env $HOME and $MY_VAR.

~~~~latex
$$\begin{tikzcd} A \rar & B \end{tikzcd} \,^2 a^b^c$$
~~~~

   ```
   $a^b^c$
   ```
"#;
        let w_valid = lint_katex_markdown(valid_md);
        assert!(
            w_valid.is_empty(),
            "valid KaTeX markdown produced unexpected warnings: {w_valid:?}"
        );

        // 2. Invalid KaTeX expressions must be caught with exact codes
        for (expr, disp, expected_code) in [
            ("a^2'", false, "double_superscript"),
            ("a'_1^2", false, "double_superscript"),
            ("a^2_3^4", false, "double_superscript"),
            ("a^\\prime^2", false, "double_superscript"),
            ("a^b^c", false, "double_superscript"),
            ("a_1^2_3", false, "double_subscript"),
            ("a_b_c", false, "double_subscript"),
            ("\\,^2", false, "script_after_spacing"),
            ("\\!_1", false, "script_after_spacing"),
            ("\\hspace{1em}^2", false, "script_after_spacing"),
            ("\\hspace*{1em}_1", false, "script_after_spacing"),
            ("\\relax^2", false, "script_after_spacing"),
            (
                "\\begin{tikzcd}A \\rar & B\\end{tikzcd}",
                true,
                "unsupported_katex_env",
            ),
            (
                "\\begin{align}a&=b\\end{align}",
                false,
                "display_only_env_inline",
            ),
            (
                "\\begin{split}a&=b\\end{split}",
                false,
                "display_only_env_inline",
            ),
            (
                "\\begin{CD}A @>f>> B\\end{CD}",
                false,
                "display_only_env_inline",
            ),
            ("\\begin{pmatrix}a\\end{bmatrix}", true, "mismatched_env"),
            ("\\left( x", false, "unmatched_left_right"),
            ("{\\left( x }\\right)", false, "unmatched_left_right"),
            ("{a + b", false, "unbalanced_braces"),
            ("a + b}", false, "unbalanced_braces"),
        ] {
            let ws = lint_katex_math_expr(expr, disp, 1);
            assert!(
                ws.iter().any(|w| w.code == expected_code),
                "expected `{expected_code}` for `{expr}` (display={disp}), got {ws:?}"
            );
        }

        // 3. Unclosed display math and card frontmatter line-offset accuracy
        let card_raw = "+++\ntitle = \"Test\"\n+++\n\n## Statement\n\nBad: $\\,^2$\n\n$$x + 1\n";
        let cw = lint_card_markdown_file(card_raw);
        assert!(
            cw.iter()
                .any(|w| w.code == "script_after_spacing" && w.line == 7),
            "expected line 7 for spacing error in card, got {cw:?}"
        );
        assert!(
            cw.iter()
                .any(|w| w.code == "unclosed_math_delimiter" && w.line == 9),
            "expected line 9 for unclosed $$, got {cw:?}"
        );
    }

    #[test]
    fn unicode_math_and_non_ascii_verb_lint_without_panicking() {
        let md = "Inline $α$, display $$x ∈ X$$, arrow $$A → B$$, and \\(\\verb§αβ§ + x\\).";
        let warnings = lint_katex_markdown(md);
        assert!(
            warnings.is_empty(),
            "unexpected KaTeX warnings: {warnings:?}"
        );
        let verb_warnings = lint_katex_math_expr("\\verb§α+β§ + x", false, 1);
        assert!(
            verb_warnings.is_empty(),
            "unexpected \\verb warnings: {verb_warnings:?}"
        );
    }

    #[test]
    fn lint_card_frontmatter_conventions_and_math_branches() {
        // 1. Frontmatter variants: `---`, trailing spaces on `+++`, and empty `+++\n+++`.
        let dash_card = "---\ntitle = \"Dash\"\n---\n\nBad: $a^b^c$\n";
        let w_dash = lint_card_markdown_file(dash_card);
        assert!(
            w_dash
                .iter()
                .any(|w| w.code == "double_superscript" && w.line == 5),
            "expected line 5 for --- card, got {w_dash:?}"
        );

        let ws_card = "\u{feff}+++   \ntitle = \"Spaces\"\n+++  \n\nBad: $a_b_c$\n";
        let w_ws = lint_card_markdown_file(ws_card);
        assert!(
            w_ws.iter()
                .any(|w| w.code == "double_subscript" && w.line == 5),
            "expected line 5 for trailing-space +++ card, got {w_ws:?}"
        );

        let empty_fm = "+++\n+++\nBad: $\\,^2$\n";
        let w_empty = lint_card_markdown_file(empty_fm);
        assert!(
            w_empty
                .iter()
                .any(|w| w.code == "script_after_spacing" && w.line == 3),
            "expected line 3 for empty frontmatter card, got {w_empty:?}"
        );

        // 2. lint_katex_conventions covers symbol, definition, macro name, and macro expansion.
        let mut conv = crate::model::ConventionsFile::default();
        conv.symbols.insert(
            "bad_all".into(),
            crate::model::Convention {
                symbol: "$a^b^c$".into(),
                definition: "See $\\,^2$".into(),
                source_notation: None,
                katex_macro: Some(("noSlash".into(), "x_1_2".into())),
                ..Default::default()
            },
        );
        let cw = lint_katex_conventions(&conv);
        assert!(cw.iter().any(|m| m.contains("symbol:")), "{cw:?}");
        assert!(cw.iter().any(|m| m.contains("definition:")), "{cw:?}");
        assert!(
            cw.iter().any(|m| m.contains("must start with `\\`")),
            "{cw:?}"
        );
        assert!(cw.iter().any(|m| m.contains("expansion:")), "{cw:?}");

        // 3. Previously uncovered lint_math_slice and unclosed delimiter branches.
        for (expr, disp, expected) in [
            ("x^", false, "missing_script_arg"),
            ("{\\left}", false, "unmatched_left_right"),
            ("\\left( x \\right", false, "unmatched_left_right"),
            ("x \\right)", false, "unmatched_left_right"),
            ("\\end{pmatrix}", true, "mismatched_env"),
            ("\\begin{pmatrix} a", true, "mismatched_env"),
            ("\\text{bad $a^b^c$ here}", false, "double_superscript"),
        ] {
            let ws = lint_katex_math_expr(expr, disp, 1);
            assert!(
                ws.iter().any(|w| w.code == expected),
                "expected `{expected}` for `{expr}`, got {ws:?}"
            );
        }
        assert!(lint_katex_math_expr("\\verb|$a^b^c$| + x", false, 1).is_empty());
        assert!(
            lint_katex_math_expr(r"x^\href{https://example.com/a_b_c}{hi}", false, 1).is_empty(),
            "URL arg of \\href in script must not trigger double_subscript"
        );
        assert!(
            lint_katex_math_expr(r"x^\textcolor{dark_red_1}{a_1}", false, 1).is_empty(),
            "color arg of \\textcolor in script must not trigger double_subscript"
        );
        assert!(
            lint_katex_math_expr(r"x^\colorbox{light_yellow_1}{a_b_c}", false, 1).is_empty(),
            "color and text args of \\colorbox in script must not trigger math warnings"
        );
        assert!(
            lint_katex_math_expr(r"x^\href{https://example.com/a_b_c}{bad $y_1_2$}", false, 1)
                .iter()
                .any(|w| w.code == "double_subscript"),
            "nested math inside \\href label in script must still be linted"
        );
        assert!(
            lint_katex_math_expr(r"x^\textcolor{red}{y_1_2}", false, 1)
                .iter()
                .any(|w| w.code == "double_subscript"),
            "math arg of \\textcolor in script must still be linted"
        );
        assert!(
            lint_katex_math_expr(r"\textcolor{dark_red_1}{a_1}", false, 1).is_empty(),
            "top-level \\textcolor color arg must not trigger double_subscript"
        );
        assert!(
            lint_katex_math_expr(r"\colorbox{light_yellow_1}{a_b_c}", false, 1).is_empty(),
            "top-level \\colorbox args must not trigger math warnings"
        );
        assert!(
            lint_katex_math_expr(r"\textcolor{red}{y_1_2}", false, 1)
                .iter()
                .any(|w| w.code == "double_subscript"),
            "top-level \\textcolor math arg must still be linted"
        );
        for unclosed in ["\\[x + 1", "\\(x + 1", "foo $\\alpha + x^2"] {
            let ws = lint_katex_markdown(unclosed);
            assert!(
                ws.iter().any(|w| w.code == "unclosed_math_delimiter"),
                "expected unclosed_math_delimiter for `{unclosed}`, got {ws:?}"
            );
        }

        // Deeply nested `\text{$...$}` must emit `excessive_nesting` without stack overflow.
        let deep = format!("{}x{}", "\\text{$".repeat(400), "$}".repeat(400));
        let deep_ws = lint_katex_math_expr(&deep, false, 1);
        assert!(
            deep_ws.iter().any(|w| w.code == "excessive_nesting"),
            "expected excessive_nesting warning, got {deep_ws:?}"
        );
    }
}
