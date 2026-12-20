use crate::fsutil::safe_join;
use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::process::Command;

/// Normalize a path relative to `base_dir` into a `/`-separated path relative to `ws_root`,
/// stripping `.` segments and rejecting escapes outside `ws_root`.
pub(crate) fn repo_rel_for_abs_path(ws_root: &Path, abs: &Path) -> Option<String> {
    let canon_root = ws_root
        .canonicalize()
        .unwrap_or_else(|_| ws_root.to_path_buf());
    let stripped = abs
        .strip_prefix(&canon_root)
        .or_else(|_| abs.strip_prefix(ws_root))
        .ok()?;
    let mut parts = Vec::new();
    for comp in stripped.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub fn normalize_repo_rel_path(ws_root: &Path, base_dir: &Path, rel: &str) -> Option<String> {
    let joined = safe_join(base_dir, rel).ok()?;
    repo_rel_for_abs_path(ws_root, &joined)
}

pub(crate) fn git_rev_parse_head(root: &Path) -> Option<String> {
    crate::git::resolve_git_dirs(root)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

pub(crate) fn git_path_in_head(root: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-e", &format!("HEAD:./{rel_path}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Returns `Some(HEAD_sha)` when `rel_path` is tracked in `HEAD` and has zero staged, unstaged,
/// or untracked changes relative to `HEAD`.
pub fn git_head_if_file_clean(root: &Path, rel_path: &str) -> Option<String> {
    let head = git_rev_parse_head(root)?;
    if !git_path_in_head(root, rel_path) {
        return None;
    }
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            rel_path,
        ])
        .output()
        .ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}

/// Batched equivalent of `git_head_if_file_clean` for all cards in one thread (`3` git calls
/// total instead of `3 * K`). Returns `Some((HEAD_sha, clean_card_slugs))` when `HEAD` exists.
pub fn git_clean_thread_cards_at_head(
    root: &Path,
    thread: &str,
) -> Option<(String, BTreeSet<String>)> {
    let head = git_rev_parse_head(root)?;
    let cards_prefix = format!("threads/{thread}/cards/");
    let tree_out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-tree", "--name-only", "HEAD", "--", &cards_prefix])
        .output()
        .ok()?;
    if !tree_out.status.success() {
        return Some((head, BTreeSet::new()));
    }
    let mut tracked: BTreeSet<String> = String::from_utf8_lossy(&tree_out.stdout)
        .lines()
        .filter_map(|line| {
            line.strip_prefix(&cards_prefix)
                .and_then(|f| f.strip_suffix(".md"))
                .filter(|s| !s.contains('/'))
                .map(str::to_string)
        })
        .collect();
    if tracked.is_empty() {
        return Some((head, tracked));
    }
    let repo_prefix = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let st_out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            &cards_prefix,
        ])
        .output()
        .ok()?;
    if !st_out.status.success() {
        return None;
    }
    for e in crate::git::parse_porcelain_z(&st_out.stdout) {
        for raw_p in [Some(e.path.as_str()), e.orig_path.as_deref()]
            .into_iter()
            .flatten()
        {
            let ws_rel = if repo_prefix.is_empty() {
                raw_p
            } else {
                raw_p.strip_prefix(&repo_prefix).unwrap_or(raw_p)
            };
            if let Some(slug) = ws_rel
                .strip_prefix(&cards_prefix)
                .and_then(|f| f.strip_suffix(".md"))
            {
                tracked.remove(slug);
            }
        }
    }
    Some((head, tracked))
}
