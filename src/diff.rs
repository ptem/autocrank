//! Shared line-level LCS diff engine.
//!
//! Pure leaf module: zero imports from any other `crate::*` module.
//! Trims matching prefixes and suffixes before allocating a flat `u32` DP table so small edits
//! inside large files never blow past `max_cells` and dump entire files.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOp<'a> {
    /// Matching line `(text, 1-based old line, 1-based new line)`.
    Eq(&'a str, usize, usize),
    /// Deleted line `(text, 1-based old line)`.
    Del(&'a str, usize),
    /// Inserted line `(text, 1-based new line)`.
    Add(&'a str, usize),
}

/// Compute a line-level LCS diff between `old_lines` and `new_lines`.
///
/// Common leading and trailing lines are always matched in O(N). If the remaining changed middle
/// exceeds `max_cells` DP entries, the middle falls back cleanly to deleting the old middle and
/// adding the new middle while still preserving the exact unchanged prefix and suffix.
pub fn lcs_line_diff<'a>(
    old_lines: &[&'a str],
    new_lines: &[&'a str],
    max_cells: usize,
) -> Vec<DiffOp<'a>> {
    let old_len = old_lines.len();
    let new_len = new_lines.len();
    let min_len = old_len.min(new_len);

    let mut prefix = 0usize;
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while prefix + suffix < min_len
        && old_lines[old_len - 1 - suffix] == new_lines[new_len - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::with_capacity(old_len.max(new_len) + 16);
    for (idx, &line) in old_lines.iter().enumerate().take(prefix) {
        out.push(DiffOp::Eq(line, idx + 1, idx + 1));
    }

    let a_mid = &old_lines[prefix..old_len - suffix];
    let b_mid = &new_lines[prefix..new_len - suffix];
    let n = a_mid.len();
    let m = b_mid.len();
    let cells = (n + 1).saturating_mul(m + 1);

    if n == 0 {
        for (j, &line) in b_mid.iter().enumerate() {
            out.push(DiffOp::Add(line, prefix + j + 1));
        }
    } else if m == 0 {
        for (i, &line) in a_mid.iter().enumerate() {
            out.push(DiffOp::Del(line, prefix + i + 1));
        }
    } else if cells > max_cells {
        for (i, &line) in a_mid.iter().enumerate() {
            out.push(DiffOp::Del(line, prefix + i + 1));
        }
        for (j, &line) in b_mid.iter().enumerate() {
            out.push(DiffOp::Add(line, prefix + j + 1));
        }
    } else {
        let cols = m + 1;
        let mut dp = vec![0u32; cells];
        for i in (0..n).rev() {
            let row = i * cols;
            let next_row = (i + 1) * cols;
            for j in (0..m).rev() {
                dp[row + j] = if a_mid[i] == b_mid[j] {
                    dp[next_row + j + 1] + 1
                } else {
                    dp[next_row + j].max(dp[row + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                out.push(DiffOp::Eq(a_mid[i], prefix + i + 1, prefix + j + 1));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                out.push(DiffOp::Del(a_mid[i], prefix + i + 1));
                i += 1;
            } else {
                out.push(DiffOp::Add(b_mid[j], prefix + j + 1));
                j += 1;
            }
        }
        while i < n {
            out.push(DiffOp::Del(a_mid[i], prefix + i + 1));
            i += 1;
        }
        while j < m {
            out.push(DiffOp::Add(b_mid[j], prefix + j + 1));
            j += 1;
        }
    }

    for k in 0..suffix {
        let oi = old_len - suffix + k;
        let ni = new_len - suffix + k;
        out.push(DiffOp::Eq(old_lines[oi], oi + 1, ni + 1));
    }

    out
}

/// Return `(old_changed_flags, new_changed_flags, common_prefix_len)` for side-by-side views.
pub fn diff_line_flags(a: &[&str], b: &[&str], max_cells: usize) -> (Vec<bool>, Vec<bool>, usize) {
    let min_len = a.len().min(b.len());
    let mut prefix = 0usize;
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut a_diff = vec![false; a.len()];
    let mut b_diff = vec![false; b.len()];
    for op in lcs_line_diff(a, b, max_cells) {
        match op {
            DiffOp::Eq(_, _, _) => {}
            DiffOp::Del(_, old_ln) => a_diff[old_ln - 1] = true,
            DiffOp::Add(_, new_ln) => b_diff[new_ln - 1] = true,
        }
    }
    (a_diff, b_diff, prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcs_trims_prefix_suffix_so_large_file_single_line_edit_stays_minimal() {
        let mut a_owned: Vec<String> = (0..300).map(|i| format!("line-{i}")).collect();
        let mut b_owned = a_owned.clone();
        b_owned[150] = "line-150-edited".into();
        let a: Vec<&str> = a_owned.iter().map(String::as_str).collect();
        let b: Vec<&str> = b_owned.iter().map(String::as_str).collect();
        // 300 * 300 = 90_000 > max_cells=100, yet prefix/suffix trimming keeps middle at 1x1!
        let ops = lcs_line_diff(&a, &b, 100);
        let dels: Vec<_> = ops
            .iter()
            .filter(|o| matches!(o, DiffOp::Del(..)))
            .collect();
        let adds: Vec<_> = ops
            .iter()
            .filter(|o| matches!(o, DiffOp::Add(..)))
            .collect();
        assert_eq!(dels, vec![&DiffOp::Del("line-150", 151)]);
        assert_eq!(adds, vec![&DiffOp::Add("line-150-edited", 151)]);
        a_owned.clear();
    }
}
