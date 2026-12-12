use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Resolved per-worktree (`git_dir`) and shared repository (`common_dir`) Git metadata paths.
///
/// In a standard checkout both paths equal `<repo>/.git`.
/// In a linked `git worktree`, `git_dir` points to `<main>/.git/worktrees/<name>` (holding
/// `HEAD`, `MERGE_HEAD`, `FETCH_HEAD`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `BISECT_LOG`, and
/// `autocrank-sync-state.json`) while `common_dir` points to `<main>/.git` (holding `refs/`,
/// `packed-refs`, and `info/exclude`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitDirs {
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
}

/// Pure-Rust zero-subprocess resolution of `(git_dir, common_dir)` walking upward from `start`.
/// Supports standard repositories, linked Git worktrees, submodules, and workspace subdirectories.
pub(crate) fn resolve_git_dirs(start: &Path) -> Option<GitDirs> {
    let mut cur = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(start))
            .unwrap_or_else(|_| start.to_path_buf())
    };
    loop {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            return Some(GitDirs {
                git_dir: dot_git.clone(),
                common_dir: dot_git,
            });
        }
        if dot_git.is_file() {
            let raw = fs::read_to_string(&dot_git).ok()?;
            let line = raw
                .lines()
                .find_map(|l| l.trim().strip_prefix("gitdir:"))?
                .trim();
            if line.is_empty() {
                return None;
            }
            let p = PathBuf::from(line);
            let git_dir = if p.is_absolute() { p } else { cur.join(p) };
            let commondir_file = git_dir.join("commondir");
            let common_dir = if commondir_file.is_file()
                && let Ok(cd_raw) = fs::read_to_string(&commondir_file)
            {
                let trimmed = cd_raw.trim();
                if trimmed.is_empty() {
                    git_dir.clone()
                } else {
                    let cd_path = PathBuf::from(trimmed);
                    if cd_path.is_absolute() {
                        cd_path
                    } else {
                        git_dir.join(cd_path)
                    }
                }
            } else {
                git_dir.clone()
            };
            return Some(GitDirs {
                git_dir,
                common_dir,
            });
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Returns true iff an active Git merge (`MERGE_HEAD`) is in progress for `root` (including linked
/// worktrees and subdirectories), without spawning a subprocess.
pub(crate) fn is_git_merge_in_progress(root: &Path) -> bool {
    resolve_git_dirs(root).is_some_and(|d| d.git_dir.join("MERGE_HEAD").is_file())
}

/// Detect any in-progress Git state-machine operation in `git_dir` (`merge`, `rebase`,
/// `cherry-pick`, `revert`, or `bisect`).
pub(crate) fn detect_in_progress_git_op(git_dir: &Path) -> Option<String> {
    if git_dir.join("MERGE_HEAD").is_file() {
        return Some("merge".into());
    }
    if git_dir.join("REBASE_HEAD").is_file()
        || git_dir.join("rebase-merge").is_dir()
        || git_dir.join("rebase-apply").is_dir()
    {
        return Some("rebase".into());
    }
    if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        return Some("cherry-pick".into());
    }
    if git_dir.join("REVERT_HEAD").is_file() {
        return Some("revert".into());
    }
    if git_dir.join("BISECT_LOG").is_file() {
        return Some("bisect".into());
    }
    None
}

/// Resolve the repository's shared `info/exclude` path (works in standard repos, linked worktrees,
/// and workspace subdirectories without spawning `git`).
pub(crate) fn resolve_git_info_exclude(ws_root: &Path) -> Option<PathBuf> {
    resolve_git_dirs(ws_root).map(|d| d.common_dir.join("info").join("exclude"))
}

/// Append `pattern` to the repository's local `info/exclude` file (supporting linked worktrees
/// and concurrent in-process writers via an append-only mutex-serialized write instead of `O_TRUNC`).
pub(crate) fn ensure_git_info_exclude_entry(ws_root: &Path, pattern: &str) {
    static EXCLUDE_LOCK: Mutex<()> = Mutex::new(());
    let Some(exclude) = resolve_git_info_exclude(ws_root) else {
        return;
    };
    let _guard = EXCLUDE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = exclude.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let existing = fs::read_to_string(&exclude).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == pattern) {
        return;
    }
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
    {
        if !existing.is_empty() && !existing.ends_with('\n') {
            let _ = f.write_all(b"\n");
        }
        let _ = writeln!(f, "{pattern}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn resolve_git_dirs_handles_standard_subdir_and_linked_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("main-repo");
        fs::create_dir_all(&main_repo).unwrap();

        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        git(&main_repo, &["init", "-b", "main"]);
        git(&main_repo, &["config", "user.name", "Test"]);
        git(&main_repo, &["config", "user.email", "test@example.com"]);
        fs::write(main_repo.join("README.md"), "hi\n").unwrap();
        git(&main_repo, &["add", "README.md"]);
        git(&main_repo, &["commit", "-m", "init"]);

        // 1. Standard repo & nested subdirectory.
        let nested = main_repo.join("sub").join("ws");
        fs::create_dir_all(&nested).unwrap();
        let main_dirs = resolve_git_dirs(&main_repo).unwrap();
        assert_eq!(main_dirs.git_dir, main_repo.join(".git"));
        assert_eq!(main_dirs.common_dir, main_repo.join(".git"));
        let nested_dirs = resolve_git_dirs(&nested).unwrap();
        assert_eq!(nested_dirs, main_dirs);

        // 2. Real linked worktree (`git worktree add`).
        let wt = tmp.path().join("linked-wt");
        git(
            &main_repo,
            &["worktree", "add", "-b", "feat", wt.to_str().unwrap()],
        );
        let wt_dirs = resolve_git_dirs(&wt).unwrap();
        assert_ne!(
            wt_dirs.git_dir.canonicalize().unwrap(),
            wt_dirs.common_dir.canonicalize().unwrap()
        );
        assert_eq!(
            wt_dirs.common_dir.canonicalize().unwrap(),
            main_repo.join(".git").canonicalize().unwrap()
        );

        // Per-worktree MERGE_HEAD detection must work in linked worktree without affecting main.
        assert!(!is_git_merge_in_progress(&wt));
        fs::write(wt_dirs.git_dir.join("MERGE_HEAD"), "0123456789abcdef\n").unwrap();
        assert!(is_git_merge_in_progress(&wt));
        assert!(!is_git_merge_in_progress(&main_repo));
        assert_eq!(
            detect_in_progress_git_op(&wt_dirs.git_dir).as_deref(),
            Some("merge")
        );
        fs::remove_file(wt_dirs.git_dir.join("MERGE_HEAD")).unwrap();

        // Other Git ops (cherry-pick, revert, rebase, bisect).
        for (marker, expected) in [
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
            ("REBASE_HEAD", "rebase"),
            ("BISECT_LOG", "bisect"),
        ] {
            fs::write(wt_dirs.git_dir.join(marker), "x\n").unwrap();
            assert_eq!(
                detect_in_progress_git_op(&wt_dirs.git_dir).as_deref(),
                Some(expected)
            );
            fs::remove_file(wt_dirs.git_dir.join(marker)).unwrap();
        }
        assert_eq!(detect_in_progress_git_op(&wt_dirs.git_dir), None);

        // `ensure_git_info_exclude_entry` in linked worktree writes to shared `common_dir/info/exclude`.
        ensure_git_info_exclude_entry(&wt, ".autocrank/");
        let exclude = fs::read_to_string(main_repo.join(".git/info/exclude")).unwrap();
        assert!(exclude.lines().any(|l| l.trim() == ".autocrank/"));
    }

    #[test]
    fn ensure_git_info_exclude_entry_handles_concurrent_writers_without_truncation() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join(".git/info")).unwrap();
        fs::write(repo.join(".git/info/exclude"), "# existing\n*.tmp").unwrap();

        let handles: Vec<_> = (0..8)
            .map(|i| {
                let r = repo.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        let pat = if i % 2 == 0 {
                            ".ledger/"
                        } else {
                            ".autocrank/"
                        };
                        ensure_git_info_exclude_entry(&r, pat);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        let lines: Vec<&str> = exclude.lines().map(str::trim).collect();
        assert!(lines.contains(&"*.tmp"));
        assert_eq!(lines.iter().filter(|&&l| l == ".ledger/").count(), 1);
        assert_eq!(lines.iter().filter(|&&l| l == ".autocrank/").count(), 1);
    }
}
