use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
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
    pub worktree_root: PathBuf,
}

fn read_small_regular_file_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let md = fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() || !md.is_file() || md.len() > max_bytes {
        return None;
    }
    let f = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn is_real_non_symlink_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|md| !md.file_type().is_symlink() && md.is_dir())
}

/// Pure-Rust zero-subprocess resolution of `(git_dir, common_dir, worktree_root)` walking upward from `start`.
/// Supports standard repositories, linked Git worktrees, submodules, and workspace subdirectories,
/// while refusing symlinked `.git`, `gitdir`, or `commondir` targets.
pub(crate) fn resolve_git_dirs(start: &Path) -> Option<GitDirs> {
    const MAX_GIT_PTR_BYTES: u64 = 64 * 1024;
    let mut cur = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(start))
            .unwrap_or_else(|_| start.to_path_buf())
    };
    loop {
        let dot_git = cur.join(".git");
        if let Ok(md) = fs::symlink_metadata(&dot_git) {
            if md.file_type().is_symlink() {
                return None;
            }
            if md.is_dir() {
                return Some(GitDirs {
                    git_dir: dot_git.clone(),
                    common_dir: dot_git,
                    worktree_root: cur,
                });
            }
            if md.is_file() {
                let raw = read_small_regular_file_utf8(&dot_git, MAX_GIT_PTR_BYTES)?;
                let line = raw
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("gitdir:"))?
                    .trim();
                if line.is_empty() {
                    return None;
                }
                let p = PathBuf::from(line);
                let git_dir = if p.is_absolute() { p } else { cur.join(p) };
                if !is_real_non_symlink_dir(&git_dir) {
                    return None;
                }
                let commondir_file = git_dir.join("commondir");
                let common_dir = match fs::symlink_metadata(&commondir_file) {
                    Ok(cmd_md) if !cmd_md.file_type().is_symlink() && cmd_md.is_file() => {
                        let cd_raw =
                            read_small_regular_file_utf8(&commondir_file, MAX_GIT_PTR_BYTES)?;
                        let trimmed = cd_raw.trim();
                        if trimmed.is_empty() {
                            git_dir.clone()
                        } else {
                            let cd_path = PathBuf::from(trimmed);
                            let resolved = if cd_path.is_absolute() {
                                cd_path
                            } else {
                                git_dir.join(cd_path)
                            };
                            if !is_real_non_symlink_dir(&resolved) {
                                return None;
                            }
                            resolved
                        }
                    }
                    Ok(_) => return None,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
                    Err(_) => return None,
                };
                return Some(GitDirs {
                    git_dir,
                    common_dir,
                    worktree_root: cur,
                });
            }
            return None;
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Verify that a linked Cook/Swarm worktree's `.git` pointer file has not been swapped,
/// symlinked, or redirected outside `<expected_common_dir>/worktrees/<name>`, and that no
/// worker-planted per-worktree `config` or symlinked `hooks` exist inside that worktree gitdir.
pub(crate) fn verify_linked_worktree_dot_git(
    wt_dir: &Path,
    expected_common_dir: &Path,
) -> anyhow::Result<PathBuf> {
    const MAX_GIT_PTR_BYTES: u64 = 64 * 1024;
    let dot_git = wt_dir.join(".git");
    let md = fs::symlink_metadata(&dot_git).map_err(|e| {
        anyhow::anyhow!(
            "linked worktree `{}` missing `.git` pointer file ({e})",
            wt_dir.display()
        )
    })?;
    if md.file_type().is_symlink() || !md.is_file() {
        anyhow::bail!(
            "refusing tampered linked worktree `{}`: `.git` must be a regular pointer file",
            wt_dir.display()
        );
    }
    let raw = read_small_regular_file_utf8(&dot_git, MAX_GIT_PTR_BYTES).ok_or_else(|| {
        anyhow::anyhow!(
            "refusing unreadable or oversized `.git` pointer file in `{}`",
            wt_dir.display()
        )
    })?;
    let line = raw
        .lines()
        .find_map(|l| l.trim().strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "refusing malformed `.git` pointer file in `{}` (missing `gitdir:`)",
                wt_dir.display()
            )
        })?;
    let raw_target = PathBuf::from(line);
    let resolved = if raw_target.is_absolute() {
        raw_target
    } else {
        wt_dir.join(raw_target)
    };
    if !is_real_non_symlink_dir(&resolved) {
        anyhow::bail!(
            "refusing tampered linked worktree `{}`: `gitdir` target `{}` is not a real directory",
            wt_dir.display(),
            resolved.display()
        );
    }
    let git_dir_canon = resolved.canonicalize().map_err(|e| {
        anyhow::anyhow!(
            "failed to canonicalize worktree gitdir `{}`: {e}",
            resolved.display()
        )
    })?;
    let expected_worktrees_dir = expected_common_dir
        .canonicalize()
        .map_err(|e| {
            anyhow::anyhow!(
                "failed to canonicalize expected git common_dir `{}`: {e}",
                expected_common_dir.display()
            )
        })?
        .join("worktrees");
    if git_dir_canon.parent() != Some(expected_worktrees_dir.as_path()) {
        anyhow::bail!(
            "refusing tampered linked worktree `{}`: `.git` points to `{}` instead of `{}`",
            wt_dir.display(),
            git_dir_canon.display(),
            expected_worktrees_dir.display()
        );
    }
    if fs::symlink_metadata(git_dir_canon.join("hooks")).is_ok_and(|m| m.file_type().is_symlink()) {
        anyhow::bail!(
            "refusing symlinked `hooks` inside worktree gitdir `{}`",
            git_dir_canon.display()
        );
    }
    for cfg_name in ["config", "config.worktree"] {
        let cfg_p = git_dir_canon.join(cfg_name);
        if let Ok(cfg_md) = fs::symlink_metadata(&cfg_p) {
            if cfg_md.file_type().is_symlink() {
                anyhow::bail!(
                    "refusing symlinked `{cfg_name}` inside worktree gitdir `{}`",
                    git_dir_canon.display()
                );
            }
            if cfg_name == "config" {
                anyhow::bail!(
                    "refusing unexpected per-worktree `config` file inside `{}`",
                    git_dir_canon.display()
                );
            }
        }
    }
    Ok(git_dir_canon)
}

/// When `ws_root` is inside a linked Git worktree (such as `cook`/`swarm`), resolve the
/// corresponding workspace root in the main checkout without spawning a subprocess.
/// Returns `None` outside Git or when already in the main checkout.
pub(crate) fn main_worktree_workspace_root(ws_root: &Path) -> Option<PathBuf> {
    let ws_canon = ws_root.canonicalize().ok()?;
    let dirs = resolve_git_dirs(&ws_canon)?;
    let git_canon = dirs.git_dir.canonicalize().ok()?;
    let common_canon = dirs.common_dir.canonicalize().ok()?;
    if git_canon == common_canon {
        return None;
    }
    let main_repo = if common_canon.file_name() == Some(std::ffi::OsStr::new(".git")) {
        common_canon.parent()?.to_path_buf()
    } else {
        return None;
    };
    let wt_canon = dirs.worktree_root.canonicalize().ok()?;
    let rel = ws_canon.strip_prefix(&wt_canon).ok()?;
    let cand = if rel.as_os_str().is_empty() {
        main_repo
    } else {
        main_repo.join(rel)
    };
    let cand_canon = cand.canonicalize().ok()?;
    (cand_canon.is_dir() && cand_canon != ws_canon).then_some(cand_canon)
}

/// Stable machine-local repository identity for keying out-of-repo config (`~/.config/autocrank/repos/<key>`).
/// Inside Git (including linked Cook/Swarm worktrees), keys by canonical `common_dir` plus the
/// workspace's relative path inside the worktree so linked worktrees inherit the main checkout's
/// local settings, drivers, and trust approvals while monorepo subdirectories stay distinct.
pub(crate) fn repo_identity_string(ws_root: &Path) -> String {
    let ws_canon = ws_root
        .canonicalize()
        .unwrap_or_else(|_| ws_root.to_path_buf());
    if let Some(dirs) = resolve_git_dirs(&ws_canon) {
        let common_canon = dirs.common_dir.canonicalize().unwrap_or(dirs.common_dir);
        let wt_canon = dirs
            .worktree_root
            .canonicalize()
            .unwrap_or(dirs.worktree_root);
        let rel = ws_canon
            .strip_prefix(&wt_canon)
            .ok()
            .filter(|p| !p.as_os_str().is_empty());
        if common_canon.file_name().is_some_and(|n| n == ".git")
            && let Some(main_root) = common_canon.parent()
        {
            let target = match rel {
                Some(r) => main_root.join(r),
                None => main_root.to_path_buf(),
            };
            return format!("ws:{}", target.display());
        }
        let rel_str = rel
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("git:{}\0{rel_str}", common_canon.display())
    } else {
        format!("ws:{}", ws_canon.display())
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

/// Append `pattern` to the repository's local `info/exclude` file (supporting linked worktrees
/// and concurrent in-process writers via an append-only mutex-serialized write instead of `O_TRUNC`).
/// Refuses symlinked `.git`, `info`, or `info/exclude` targets.
pub(crate) fn ensure_git_info_exclude_entry(ws_root: &Path, pattern: &str) {
    static EXCLUDE_LOCK: Mutex<()> = Mutex::new(());
    let Some(dirs) = resolve_git_dirs(ws_root) else {
        return;
    };
    if !is_real_non_symlink_dir(&dirs.common_dir) {
        return;
    }
    let info_dir = dirs.common_dir.join("info");
    let exclude = info_dir.join("exclude");
    let _guard = EXCLUDE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match fs::symlink_metadata(&info_dir) {
        Ok(md) if !md.file_type().is_symlink() && md.is_dir() => {}
        Ok(_) => return,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if fs::create_dir(&info_dir).is_err() {
                return;
            }
        }
        Err(_) => return,
    }
    let existing = match fs::symlink_metadata(&exclude) {
        Ok(md) if !md.file_type().is_symlink() && md.is_file() => {
            match read_small_regular_file_utf8(&exclude, 1024 * 1024) {
                Some(s) => s,
                None => return,
            }
        }
        Ok(_) => return,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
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

/// Pure-Rust zero-subprocess lookup of a Git ref SHA from loose `refs/...` or `packed-refs`.
pub(crate) fn read_ref_sha_fast(common_dir: &Path, ref_name: &str) -> Option<String> {
    if ref_name.is_empty()
        || ref_name.starts_with('/')
        || ref_name.contains('\\')
        || ref_name
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    let loose = common_dir.join(ref_name);
    if let Some(raw) = read_small_regular_file_utf8(&loose, 256) {
        let trimmed = raw.trim();
        if trimmed.len() >= 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(packed) = fs::read_to_string(common_dir.join("packed-refs")) {
        for line in packed.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((sha, name)) = line.split_once(' ')
                && name.trim() == ref_name
                && sha.len() >= 40
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Some(sha.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PorcelainEntry {
    pub(crate) xy: [u8; 2],
    pub(crate) path: String,
    pub(crate) orig_path: Option<String>,
    pub(crate) untracked: bool,
}

/// Parse `git status --porcelain=v1 -z` raw NUL-delimited output, preserving rename/copy
/// source paths (`R`/`C` second NUL token) without mangling non-ASCII or spaces.
pub(crate) fn parse_porcelain_z(raw: &[u8]) -> Vec<PorcelainEntry> {
    let mut entries = Vec::new();
    let mut parts = raw.split(|&b| b == 0);
    while let Some(rec) = parts.next() {
        if rec.len() <= 3 || rec[2] != b' ' {
            continue;
        }
        let xy = [rec[0], rec[1]];
        let path = String::from_utf8_lossy(&rec[3..]).into_owned();
        let is_rc = xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C';
        let orig_path = if is_rc {
            parts
                .next()
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
        } else {
            None
        };
        if !path.is_empty() {
            entries.push(PorcelainEntry {
                xy,
                path,
                orig_path,
                untracked: xy == *b"??",
            });
        }
    }
    entries
}

/// Pure-Rust zero-subprocess lookup of the current `HEAD` commit OID (returns `None` if unborn
/// or outside a git work tree).
pub(crate) fn read_head_oid_fast(root: &Path) -> Option<String> {
    let dirs = resolve_git_dirs(root)?;
    let head_raw = fs::read_to_string(dirs.git_dir.join("HEAD")).ok()?;
    let trimmed = head_raw.trim();
    if let Some(ref_name) = trimmed.strip_prefix("ref:") {
        read_ref_sha_fast(&dirs.common_dir, ref_name.trim())
    } else if trimmed.len() >= 40 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Stateful, lazily spawned `git cat-file --batch` session with in-memory memoization.
/// Replaces $O(N)$ sequential `git show` subprocess spawns with a single child process.
pub(crate) struct GitBatchReader {
    root: PathBuf,
    child: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
    cache: HashMap<String, Option<Vec<u8>>>,
    failed: bool,
}

/// Validate that a Git ref passed to `git show` / `git cat-file` is strictly `"HEAD"` or a
/// 7..=64 char ASCII hex OID, preventing Git option injection (e.g. `--output=...`) from
/// untrusted `.evidence/` JSON fields.
pub(crate) fn is_safe_git_oid_or_head(s: &str) -> bool {
    s == "HEAD" || ((7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl GitBatchReader {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            child: None,
            cache: HashMap::new(),
            failed: false,
        }
    }

    /// Read a workspace-relative blob (`<git_ref>:./<rel_path>`), supporting monorepo subdirs.
    pub(crate) fn read_workspace_blob(&mut self, git_ref: &str, rel_path: &str) -> Option<&[u8]> {
        if !is_safe_git_oid_or_head(git_ref)
            || rel_path.contains('\0')
            || rel_path.contains('\n')
            || rel_path.contains('\r')
        {
            return None;
        }
        let rel_clean = rel_path.trim_start_matches("./");
        let spec = format!("{git_ref}:./{rel_clean}");
        self.read_spec(&spec)
    }

    /// Read a repository-root-relative blob (`<git_ref>:<repo_rel>`) for any valid git ref
    /// (branch, tag, `origin/main`, or commit SHA).
    pub(crate) fn read_repo_blob(&mut self, git_ref: &str, repo_rel: &str) -> Option<&[u8]> {
        let g = git_ref.trim();
        if g.is_empty()
            || g.starts_with('-')
            || g.contains('\0')
            || g.contains('\n')
            || g.contains('\r')
            || g.contains(char::is_whitespace)
            || repo_rel.contains('\0')
            || repo_rel.contains('\n')
            || repo_rel.contains('\r')
        {
            return None;
        }
        let spec = format!("{g}:{repo_rel}");
        self.read_spec(&spec)
    }

    /// UTF-8 lossy convenience wrapper around `read_repo_blob`.
    pub(crate) fn read_repo_blob_utf8(&mut self, git_ref: &str, repo_rel: &str) -> Option<String> {
        self.read_repo_blob(git_ref, repo_rel)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    /// Read a raw Git object by SHA/OID (used for unmerged index stage blobs).
    pub(crate) fn read_oid_utf8(&mut self, oid: &str) -> Option<String> {
        let trimmed = oid.trim();
        if !is_safe_git_oid_or_head(trimmed) {
            return None;
        }
        self.read_spec(trimmed)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    fn ensure_started(&mut self) -> bool {
        if self.child.is_some() {
            return true;
        }
        if self.failed {
            return false;
        }
        let Ok(mut child) = git_readonly_cmd(&self.root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            self.failed = true;
            return false;
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            self.failed = true;
            return false;
        };
        self.child = Some((child, stdin, BufReader::new(stdout)));
        true
    }

    fn read_spec(&mut self, spec: &str) -> Option<&[u8]> {
        if !self.cache.contains_key(spec) {
            let val = self.fetch_uncached(spec);
            self.cache.insert(spec.to_string(), val);
        }
        self.cache.get(spec).and_then(|v| v.as_deref())
    }

    fn fetch_uncached(&mut self, spec: &str) -> Option<Vec<u8>> {
        const MAX_GIT_BATCH_BLOB_BYTES: u64 = 32 * 1024 * 1024;
        if !self.ensure_started() {
            return None;
        }
        let (_, stdin, stdout) = self.child.as_mut()?;
        if writeln!(stdin, "{spec}").is_err() || stdin.flush().is_err() {
            self.shutdown();
            self.failed = true;
            return None;
        }
        let mut header = String::new();
        if stdout.read_line(&mut header).ok()? == 0 {
            self.shutdown();
            self.failed = true;
            return None;
        }
        let line = header.trim_end_matches(['\r', '\n']);
        if line.ends_with(" missing") || line.ends_with(" ambiguous") {
            return None;
        }
        let mut parts = line.split_whitespace();
        let (Some(_oid), Some(obj_type), Some(size_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            self.shutdown();
            self.failed = true;
            return None;
        };
        let Ok(size_u64) = size_str.parse::<u64>() else {
            self.shutdown();
            self.failed = true;
            return None;
        };
        if size_u64 > MAX_GIT_BATCH_BLOB_BYTES {
            // Kill and reap `cat-file --batch` without poisoning `self.failed`, so subsequent
            // normal-sized reads lazily respawn a clean batch reader without draining gigabytes.
            self.shutdown();
            return None;
        }
        let Ok(size) = usize::try_from(size_u64) else {
            self.shutdown();
            return None;
        };
        let mut buf = vec![0u8; size];
        if stdout.read_exact(&mut buf).is_err() {
            self.shutdown();
            self.failed = true;
            return None;
        }
        // Consume trailing LF written by `git cat-file --batch` after object payload.
        let mut lf = [0u8; 1];
        if stdout.read_exact(&mut lf).is_err() {
            self.shutdown();
            self.failed = true;
            return None;
        }
        if obj_type == "blob" { Some(buf) } else { None }
    }

    fn shutdown(&mut self) {
        if let Some((mut child, stdin, stdout)) = self.child.take() {
            drop(stdin);
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for GitBatchReader {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Build a synchronous read-only `git` command in `dir` with hooks, fsmonitor, and pagers
/// disabled so inspecting untrusted repositories never runs repo-configured hooks.
/// Callers invoking `git diff` must pass `--no-ext-diff` and `--no-textconv` to bypass any
/// repo-configured `diff.external` or `diff.<driver>.textconv` helpers.
pub(crate) fn git_readonly_cmd(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "protocol.ext.allow=never",
        "-C",
    ])
    .arg(dir)
    .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Build an async read-only `git` command in `dir` with hooks, fsmonitor, and pagers disabled.
/// Callers invoking `git diff` must pass `--no-ext-diff` and `--no-textconv` to bypass any
/// repo-configured `diff.external` or `diff.<driver>.textconv` helpers.
pub(crate) fn git_readonly_tokio_cmd(dir: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "protocol.ext.allow=never",
        "-C",
    ])
    .arg(dir)
    .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Result of an async `git` subprocess invocation.
#[derive(Debug, Clone)]
pub(crate) struct GitOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl GitOutput {
    pub(crate) fn success(&self) -> bool {
        self.code == 0
    }
}

/// Canonical non-interactive async `git` runner: disables path quoting, terminal prompts,
/// repo-local hooks (`core.hooksPath=/dev/null`), fsmonitor (`core.fsmonitor=false`), pagers,
/// `ext::` protocol transport, and external diff/textconv helpers on `diff`/`show`/`log`.
/// Sets `GIT_SSH_COMMAND="ssh -o BatchMode=yes"` when unset and enables `kill_on_drop(true)`
/// whenever a timeout is supplied so cancelled or timed-out subprocesses are never orphaned.
pub(crate) async fn run_git_raw(
    root: &Path,
    args: &[&str],
    timeout_secs: Option<u64>,
) -> anyhow::Result<GitOutput> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "core.quotePath=false",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "protocol.ext.allow=never",
    ]);
    let sub_idx = {
        let mut i = 0usize;
        let mut found = None;
        while i < args.len() {
            let tok = args[i];
            if tok == "--" {
                break;
            }
            if matches!(
                tok,
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
            ) {
                i += 2;
                continue;
            }
            if tok.starts_with('-') {
                i += 1;
                continue;
            }
            found = Some(i);
            break;
        }
        found
    };
    if let Some(idx) = sub_idx
        && matches!(
            args[idx],
            "diff" | "show" | "log" | "diff-tree" | "diff-index" | "diff-files"
        )
    {
        cmd.args(&args[..=idx]);
        let after = &args[idx + 1..];
        let pre_dash = after
            .iter()
            .position(|a| *a == "--")
            .map(|p| &after[..p])
            .unwrap_or(after);
        if !pre_dash.contains(&"--no-ext-diff") {
            cmd.arg("--no-ext-diff");
        }
        if !pre_dash.contains(&"--no-textconv") {
            cmd.arg("--no-textconv");
        }
        cmd.args(after);
    } else {
        cmd.args(args);
    }
    cmd.current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .kill_on_drop(timeout_secs.is_some());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let fut = cmd.output();
    let out = match timeout_secs {
        Some(secs) => tokio::time::timeout(std::time::Duration::from_secs(secs), fut)
            .await
            .map_err(|_| anyhow::anyhow!("git {} timed out after {secs}s", args.join(" ")))?,
        None => fut.await,
    };
    let out = anyhow::Context::with_context(out, || format!("failed to spawn git {args:?}"))?;
    Ok(GitOutput {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

/// Read raw bytes from `git show <spec>` with repo-local hooks, fsmonitor, ext-diff, and textconv disabled.
pub(crate) async fn git_show_bytes_opt(root: &Path, spec: &str) -> Option<Vec<u8>> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.pager=cat",
        "-c",
        "protocol.ext.allow=never",
        "show",
        "--no-ext-diff",
        "--no-textconv",
        "--end-of-options",
        spec,
    ])
    .current_dir(root)
    .env("GIT_TERMINAL_PROMPT", "0")
    .kill_on_drop(true);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let out = cmd.output().await.ok()?;
    out.status.success().then_some(out.stdout)
}

/// Count commits in `HEAD..<remote_ref>` asynchronously with hooks and fsmonitor disabled.
pub(crate) async fn count_behind_ref_async(root: &Path, remote_ref: &str) -> Option<usize> {
    let trimmed = remote_ref.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains('\0')
    {
        return None;
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.hooksPath=/dev/null",
        "rev-list",
        "--count",
        "--end-of-options",
        &format!("HEAD..{trimmed}"),
    ])
    .current_dir(root)
    .env("GIT_TERMINAL_PROMPT", "0")
    .kill_on_drop(true);
    let out = cmd.output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<usize>()
        .ok()
}

/// Parse `git worktree list --porcelain` output into `(worktree_path, optional_local_branch)`.
pub(crate) fn parse_worktree_list_porcelain(stdout: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_branch: Option<String> = None;
    for line in stdout.lines() {
        if line.trim().is_empty() {
            if let Some(p) = cur_path.take() {
                entries.push((p, cur_branch.take()));
            }
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("branch refs/heads/") {
            cur_branch = Some(rest.trim().to_string());
        }
    }
    if let Some(p) = cur_path {
        entries.push((p, cur_branch));
    }
    entries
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

    #[test]
    fn git_batch_reader_and_head_oid_work_for_root_and_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sub = repo.join("subws");
        fs::create_dir_all(&sub).unwrap();

        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        fs::write(repo.join("root.txt"), "root-body\n").unwrap();
        fs::write(sub.join("nested.txt"), "nested-body\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let oid = read_head_oid_fast(&sub).expect("head oid");
        assert_eq!(oid.len(), 40);

        let mut reader = GitBatchReader::new(&sub);
        assert_eq!(
            reader.read_workspace_blob(&oid, "nested.txt"),
            Some(b"nested-body\n".as_slice())
        );
        assert_eq!(reader.read_workspace_blob(&oid, "does-not-exist.txt"), None);
        // Cached hit returns identical slice
        assert_eq!(
            reader.read_workspace_blob(&oid, "nested.txt"),
            Some(b"nested-body\n".as_slice())
        );
        // After an explicit kill/shutdown (as on oversize blob rejection), reader respawns lazily.
        reader.shutdown();
        assert_eq!(
            reader.read_repo_blob(&oid, "root.txt"),
            Some(b"root-body\n".as_slice())
        );

        // Git ref validation blocks option injection while accepting HEAD and 7..=64 hex OIDs.
        assert!(is_safe_git_oid_or_head("HEAD"));
        assert!(is_safe_git_oid_or_head("deadbee"));
        assert!(is_safe_git_oid_or_head(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(!is_safe_git_oid_or_head("--output=/tmp/pwn"));
        assert!(!is_safe_git_oid_or_head("-p"));
        assert!(!is_safe_git_oid_or_head("HEAD~1"));
        assert!(!is_safe_git_oid_or_head("abc123")); // < 7 chars
        assert!(!is_safe_git_oid_or_head(""));
    }

    #[tokio::test]
    async fn git_show_bytes_opt_and_count_behind_ref_async_cover_binary_and_ref_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "commit.gpgsign", "false"]);
        let raw_bytes: &[u8] = &[0x00, 0xFF, b'a', b'\n', 0x7F];
        fs::write(repo.join("bin.dat"), raw_bytes).unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "c1"]);
        git(&["branch", "ahead"]);
        git(&["checkout", "ahead"]);
        fs::write(repo.join("extra1.txt"), "1").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "c2"]);
        fs::write(repo.join("extra2.txt"), "2").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "c3"]);
        git(&["checkout", "main"]);

        assert_eq!(
            git_show_bytes_opt(repo, "HEAD:bin.dat").await.as_deref(),
            Some(raw_bytes)
        );
        assert_eq!(git_show_bytes_opt(repo, "HEAD:missing.dat").await, None);
        assert_eq!(count_behind_ref_async(repo, "main").await, Some(0));
        assert_eq!(count_behind_ref_async(repo, "ahead").await, Some(2));
        assert_eq!(
            count_behind_ref_async(repo, "refs/heads/does-not-exist").await,
            None
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_git_raw_blocks_hooks_and_worktree_dot_git_verifier_catches_tampering() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("main");
        fs::create_dir_all(&main_repo).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        };
        git(&main_repo, &["init", "-b", "main"]);
        git(&main_repo, &["config", "user.name", "Test"]);
        git(&main_repo, &["config", "user.email", "test@example.com"]);
        git(&main_repo, &["config", "commit.gpgsign", "false"]);
        fs::write(main_repo.join("a.txt"), "one\n").unwrap();
        git(&main_repo, &["add", "."]);
        git(&main_repo, &["commit", "-m", "init"]);

        // Plant a hostile pre-commit hook that would write a marker file if executed.
        let marker = tmp.path().join("hook-ran.txt");
        let hook_p = main_repo.join(".git/hooks/pre-commit");
        fs::create_dir_all(hook_p.parent().unwrap()).unwrap();
        fs::write(
            &hook_p,
            format!("#!/bin/sh\necho pwned > {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&hook_p, fs::Permissions::from_mode(0o755)).unwrap();

        fs::write(main_repo.join("a.txt"), "two\n").unwrap();
        assert!(
            run_git_raw(&main_repo, &["add", "a.txt"], Some(10))
                .await
                .unwrap()
                .success()
        );
        assert!(
            run_git_raw(&main_repo, &["commit", "-m", "second"], Some(10))
                .await
                .unwrap()
                .success()
        );
        assert!(
            !marker.exists(),
            "run_git_raw must disable repo-local pre-commit hooks on mutating commits"
        );

        // Linked worktree verification succeeds on untampered worktree, fails on planted config or redirect.
        let wt = tmp.path().join("wt");
        git(
            &main_repo,
            &["worktree", "add", "-b", "cook/t1/1", wt.to_str().unwrap()],
        );
        let main_git = main_repo.join(".git");
        let wt_gitdir = verify_linked_worktree_dot_git(&wt, &main_git).unwrap();
        fs::write(wt_gitdir.join("config"), "[core]\nhooksPath = /tmp\n").unwrap();
        assert!(
            verify_linked_worktree_dot_git(&wt, &main_git).is_err(),
            "unexpected per-worktree config file must be rejected"
        );
        fs::remove_file(wt_gitdir.join("config")).unwrap();
        assert!(verify_linked_worktree_dot_git(&wt, &main_git).is_ok());

        let fake_dir = tmp.path().join("fake-gitdir");
        fs::create_dir_all(&fake_dir).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", fake_dir.display())).unwrap();
        assert!(
            verify_linked_worktree_dot_git(&wt, &main_git).is_err(),
            "redirected .git pointer outside expected worktrees dir must be rejected"
        );

        // Symlinked .git is refused by resolve_git_dirs.
        let sym_repo = tmp.path().join("sym-repo");
        fs::create_dir_all(&sym_repo).unwrap();
        std::os::unix::fs::symlink(&main_git, sym_repo.join(".git")).unwrap();
        assert!(resolve_git_dirs(&sym_repo).is_none());
    }
}
