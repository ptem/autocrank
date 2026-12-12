use crate::library::{excerpt_body_hash, hydrate_arxiv_source, hydrate_url_pdf, load_library};
use crate::manuscript::ManuscriptVerifyReceipt;
use crate::merge::{
    MergeOutcome, StructuredFileKind, classify_structured_path, classify_structured_path_in_repo,
    has_conflict_markers, merge_evidence_3way, merge_excerpt_receipt_3way, merge_manuscript_3way,
    merge_toml_table_3way, scan_workspace_conflict_markers,
};
use crate::merkle::{
    WorkspaceEvaluation, current_check_file_hashes, evaluate_workspace, sha256_file,
};
use crate::model::{EpistemicState, EvidenceFile, ExcerptVerifyReceipt};
use crate::workspace::{Workspace, atomic_write_bytes, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tokio::process::Command;

const MAX_AUTO_STAGE_BYTES: u64 = 5 * 1024 * 1024;
const GIT_NET_TIMEOUT_SECS: u64 = 30;
const GIT_PROBE_TIMEOUT_SECS: u64 = 10;
const SYNC_STATE_FILE: &str = "autocrank-sync-state.json";

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    /// Allow syncing despite locally broken statement locks (annotated in the commit message).
    pub allow_broken_lock: bool,
    /// When on a non-default feature branch, also merge updates from `origin/<default_branch>`.
    pub pull_default_into_branch: bool,
    /// Skip pushing to remote (fetch + merge + hydrate only).
    pub pull_only: bool,
    /// Skip remote source hydration after sync.
    pub skip_source_fetch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncConflict {
    pub path: String,
    pub reason: String,
    pub has_ours: bool,
    pub has_theirs: bool,
}

fn default_managed_by_sync() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncState {
    pub branch: String,
    pub default_branch: String,
    pub pre_sync_head: Option<String>,
    pub created_auto_commit: bool,
    /// Exact commit SHA of the synthetic auto-commit created by this sync run so `abort_sync`
    /// only rewinds to `pre_sync_head` when `HEAD` has not moved past that auto-commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_commit_sha: Option<String>,
    pub target_ref: String,
    pub allow_broken_lock: bool,
    pub conflicts: Vec<SyncConflict>,
    /// SHA-256 (or `"<missing>"`) of conflicted files at pause time so stage-0 semantic TOML,
    /// evidence, and binary conflicts stay paused until resolved or edited on disk.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_hashes: BTreeMap<String, String>,
    /// Structured `.evidence/` paths already resolved explicitly via `resolve_sync_conflict` or
    /// verified manual edit on disk so resume does not overwrite or loop on them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub resolved_evidence: BTreeSet<String>,
    /// True when `autocrank sync` itself initiated the active `MERGE_HEAD`.
    #[serde(default = "default_managed_by_sync")]
    pub managed_by_sync: bool,
    /// Remaining remote refs queued for this sync run after the currently paused `target_ref`
    /// (for example `origin/<default_branch>` after resolving a conflict with `origin/<branch>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remaining_targets: Vec<String>,
    /// Preserves `--pull-default` / feature-branch default-branch merging across conflict resume.
    #[serde(default)]
    pub pull_default_into_branch: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncChangelog {
    pub added_cards: Vec<String>,
    pub removed_cards: Vec<String>,
    pub state_changes: Vec<String>,
    pub newly_stale: Vec<String>,
    pub added_conventions: Vec<String>,
    pub added_sources: Vec<String>,
    pub hydrated_sources: Vec<String>,
    pub hydrate_warnings: Vec<String>,
    pub missing_local_pdfs: Vec<String>,
}

impl SyncChangelog {
    pub fn is_empty(&self) -> bool {
        self.added_cards.is_empty()
            && self.removed_cards.is_empty()
            && self.state_changes.is_empty()
            && self.newly_stale.is_empty()
            && self.added_conventions.is_empty()
            && self.added_sources.is_empty()
            && self.hydrated_sources.is_empty()
            && self.hydrate_warnings.is_empty()
            && self.missing_local_pdfs.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitBrief {
    pub short_sha: String,
    pub author: String,
    pub relative_time: String,
    pub subject: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamProbe {
    pub ok: bool,
    pub transport: String,
    pub summary: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub checked_unix: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncNavIndicator {
    Clean,
    Behind(usize),
    Conflict,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub has_origin: bool,
    pub origin_url: Option<String>,
    pub origin_display: Option<String>,
    pub origin_transport: Option<String>,
    pub git_user_name: Option<String>,
    pub git_user_email: Option<String>,
    pub has_remote_branch: bool,
    pub ahead_count: usize,
    pub behind_count: usize,
    pub default_behind_count: usize,
    pub unpushed_commits: Vec<CommitBrief>,
    pub incoming_commits: Vec<CommitBrief>,
    pub default_incoming_commits: Vec<CommitBrief>,
    pub latest_remote_commit: Option<CommitBrief>,
    pub overlap_paths: Vec<String>,
    pub last_fetch_unix: Option<i64>,
    pub in_merge_conflict: bool,
    pub conflicts: Vec<SyncConflict>,
    pub dirty_paths: Vec<String>,
    pub skipped_paths: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum SyncOutcome {
    Synced {
        branch: String,
        committed_message: Option<String>,
        pushed: bool,
        auto_resolved: Vec<String>,
        skipped_files: Vec<(String, String)>,
        warnings: Vec<String>,
        changelog: Box<SyncChangelog>,
    },
    Conflicts {
        branch: String,
        auto_resolved: Vec<String>,
        conflicts: Vec<SyncConflict>,
        skipped_files: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    Mine,
    Theirs,
}

#[derive(Debug, Clone)]
struct GitOutput {
    code: i32,
    stdout: String,
    stderr: String,
}

impl GitOutput {
    fn success(&self) -> bool {
        self.code == 0
    }
}

async fn run_git_raw(root: &Path, args: &[&str], timeout_secs: Option<u64>) -> Result<GitOutput> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.quotePath=false"])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let fut = cmd.output();
    let out = match timeout_secs {
        Some(secs) => tokio::time::timeout(Duration::from_secs(secs), fut)
            .await
            .map_err(|_| anyhow!("git {} timed out after {secs}s", args.join(" ")))?
            .with_context(|| format!("failed to spawn git {args:?}"))?,
        None => fut
            .await
            .with_context(|| format!("failed to spawn git {args:?}"))?,
    };
    Ok(GitOutput {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

async fn run_git_ok(root: &Path, args: &[&str], timeout_secs: Option<u64>) -> Result<String> {
    let out = run_git_raw(root, args, timeout_secs).await?;
    if !out.success() {
        let msg = if out.stderr.trim().is_empty() {
            out.stdout.trim()
        } else {
            out.stderr.trim()
        };
        let clean = redact_url_credentials(msg);
        bail!("git {} failed: {clean}", args.join(" "));
    }
    Ok(out.stdout)
}

async fn git_show_bytes_opt(root: &Path, spec: &str) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(["show", spec])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let out = cmd.output().await.ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

async fn git_show_opt(root: &Path, spec: &str) -> Option<String> {
    let out = run_git_raw(root, &["show", spec], None).await.ok()?;
    if out.success() {
        Some(out.stdout)
    } else {
        None
    }
}

fn is_git_dir_path(rel_path: &str) -> bool {
    Path::new(rel_path).components().any(|c| match c {
        Component::Normal(seg) => seg.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")),
        _ => false,
    })
}

fn format_conflict_bytes_for_display(bytes: Vec<u8>) -> String {
    let len = bytes.len();
    if bytes.contains(&0) {
        return format!("(binary file, {len} bytes — choose Keep mine or Keep theirs)");
    }
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => format!("(binary file, {len} bytes — choose Keep mine or Keep theirs)"),
    }
}

fn disk_state_fingerprint(path: &Path) -> String {
    sha256_file(path).unwrap_or_else(|| "<missing>".to_string())
}

fn is_evidence_structured_kind(kind: StructuredFileKind) -> bool {
    matches!(
        kind,
        StructuredFileKind::CardEvidenceJson
            | StructuredFileKind::ManuscriptReceiptJson
            | StructuredFileKind::ExcerptReceiptJson
    )
}

fn is_valid_structured_json(kind: StructuredFileKind, text: &str) -> bool {
    match kind {
        StructuredFileKind::CardEvidenceJson => serde_json::from_str::<EvidenceFile>(text).is_ok(),
        StructuredFileKind::ManuscriptReceiptJson => {
            serde_json::from_str::<ManuscriptVerifyReceipt>(text).is_ok()
        }
        StructuredFileKind::ExcerptReceiptJson => {
            serde_json::from_str::<ExcerptVerifyReceipt>(text).is_ok()
        }
        _ => false,
    }
}

fn sync_state_path(root: &Path) -> Option<PathBuf> {
    crate::git::resolve_git_dirs(root).map(|d| d.git_dir.join(SYNC_STATE_FILE))
}

pub fn load_sync_state(root: &Path) -> Option<SyncState> {
    let raw = fs::read_to_string(sync_state_path(root)?).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_sync_state(root: &Path, st: &SyncState) -> Result<()> {
    let p = sync_state_path(root)
        .ok_or_else(|| anyhow!("could not resolve Git directory for sync state"))?;
    let body = serde_json::to_string_pretty(st)? + "\n";
    atomic_write_bytes(&p, body.as_bytes())?;
    Ok(())
}

fn clear_sync_state(root: &Path) {
    if let Some(p) = sync_state_path(root) {
        let _ = fs::remove_file(p);
    }
}

/// Inspect a workspace path against the Sync auto-staging allowlist and safety blocklist.
/// Returns `Ok(())` if safe to auto-stage, or `Err(reason)` if it must be skipped.
pub fn check_stageable_path(root: &Path, rel: &str, is_untracked: bool) -> Result<(), String> {
    let norm = rel.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    let parts: Vec<&str> = norm.split('/').collect();
    let file_name = parts.last().copied().unwrap_or("");
    let file_name_lower = file_name.to_ascii_lowercase();
    let ext_lower = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);

    // 1. Hard blocklist (secrets, local caches, machine configs, build artifacts)
    if norm.starts_with(".autocrank/")
        || norm.starts_with(".ledger/")
        || file_name_lower == ".env"
        || file_name_lower.starts_with(".env.")
        || file_name_lower == "drivers.toml"
        || file_name_lower == ".ds_store"
        || file_name_lower == "thumbs.db"
        || file_name_lower == "result"
        || file_name_lower.starts_with("result-")
        || file_name_lower.ends_with(".synctex.gz")
        || matches!(
            ext_lower.as_deref(),
            Some(
                "key"
                    | "pem"
                    | "p12"
                    | "tmp"
                    | "pyc"
                    | "aux"
                    | "log"
                    | "fls"
                    | "fdb_latexmk"
                    | "toc"
                    | "bbl"
                    | "blg"
            )
        )
    {
        return Err("blocked local/secret/build file".into());
    }
    if parts.iter().any(|p| {
        matches!(
            *p,
            ".direnv"
                | ".autocrank-worktrees"
                | ".ledger"
                | ".lake"
                | ".venv"
                | "__pycache__"
                | "target"
                | "node_modules"
        )
    }) || norm.starts_with("library/blobs/")
        || norm.starts_with("library/cache/")
        || norm.starts_with("site/")
    {
        return Err("blocked cache/artifact/export directory".into());
    }

    // 2. Embedded git repository or out-of-workspace symlink or oversized file check
    let full = root.join(norm);
    if full.is_dir() || full.join(".git").exists() {
        return Err("blocked embedded git directory".into());
    }
    if let Ok(meta) = fs::symlink_metadata(&full) {
        if meta.file_type().is_symlink() {
            let root_c = root.canonicalize().ok();
            let target_c = full.canonicalize().ok();
            if let (Some(rc), Some(tc)) = (root_c, target_c) {
                if !tc.starts_with(&rc) {
                    return Err("blocked symlink pointing outside workspace".into());
                }
            } else {
                return Err("blocked dangling symlink".into());
            }
        }
        if meta.is_file() {
            if meta.len() > MAX_AUTO_STAGE_BYTES {
                return Err(format!(
                    "exceeds 5 MB auto-stage limit ({:.1} MB)",
                    (meta.len() as f64) / (1024.0 * 1024.0)
                ));
            }
            if file_name.to_ascii_lowercase().ends_with(".pdf") {
                let is_compiled_note =
                    parts.len() >= 4 && parts[0] == "threads" && parts[2] == "notes";
                if !is_compiled_note {
                    return Err(
                        "raw PDF outside threads/*/notes/ — use `autocrank source add <file>` instead"
                            .into(),
                    );
                }
            }
        }
    }

    // 3. Untracked files must fall inside the workspace allowlist so stray personal files never leak.
    if is_untracked {
        let allowed = matches!(
            norm,
            "project.toml"
                | "conventions.toml"
                | "README.md"
                | "flake.nix"
                | "flake.lock"
                | ".envrc"
                | ".gitignore"
                | ".gitattributes"
                | "AGENTS.md"
                | "CLAUDE.md"
                | "library/index.toml"
                | "lakefile.toml"
                | "lakefile.lean"
                | "lean-toolchain"
        ) || norm.starts_with("threads/")
            || norm.starts_with("formal/")
            || norm.starts_with("library/excerpts/")
            || norm.starts_with("library/transcripts/")
            || norm.starts_with(".evidence/")
            || norm.starts_with(".claude/")
            || norm.starts_with(".agents/")
            || norm.starts_with(".github/");
        if !allowed {
            return Err(
                "untracked file outside workspace paths (stage manually if intended)".into(),
            );
        }
    }

    Ok(())
}

#[derive(Debug, Default)]
pub(crate) struct WorkingTreeChanges {
    pub(crate) stage_add: Vec<String>,
    pub(crate) stage_rm: Vec<String>,
    pub(crate) skipped: Vec<(String, String)>,
    pub(crate) skipped_tracked: Vec<(String, String)>,
    pub(crate) staged_blocked: Vec<(String, String)>,
}

pub(crate) async fn scan_working_tree(root: &Path) -> Result<WorkingTreeChanges> {
    let out = run_git_ok(root, &["status", "--porcelain=v1", "-z", "-uall"], None).await?;
    let mut res = WorkingTreeChanges::default();
    let entries: Vec<&str> = out.split('\0').filter(|s| !s.is_empty()).collect();
    let mut i = 0usize;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let path = &entry[3..];
        // Rename/copy entries have a second NUL-terminated old path right after.
        let mut rename_old: Option<&str> = None;
        if (xy.starts_with('R') || xy.starts_with('C') || xy.ends_with('R') || xy.ends_with('C'))
            && i < entries.len()
        {
            if xy.starts_with('R') || xy.ends_with('R') {
                rename_old = Some(entries[i]);
            }
            i += 1;
        }
        let is_untracked = xy == "??";
        let is_staged = !xy.starts_with(' ') && !xy.starts_with('?');
        let is_deleted = xy.ends_with('D') || (xy == "D " && !root.join(path).exists());
        match check_stageable_path(root, path, is_untracked) {
            Ok(()) => {
                if is_deleted {
                    res.stage_rm.push(path.to_string());
                } else {
                    res.stage_add.push(path.to_string());
                }
                if let Some(old_p) = rename_old
                    && !root.join(old_p).exists()
                {
                    res.stage_rm.push(old_p.to_string());
                }
            }
            Err(reason) => {
                if !is_untracked {
                    res.skipped_tracked.push((path.to_string(), reason.clone()));
                }
                if is_staged {
                    res.staged_blocked.push((path.to_string(), reason.clone()));
                }
                res.skipped.push((path.to_string(), reason));
            }
        }
    }
    res.stage_add.sort();
    res.stage_add.dedup();
    res.stage_rm.sort();
    res.stage_rm.dedup();
    Ok(res)
}

pub(crate) fn ensure_no_staged_blocked(wt: &WorkingTreeChanges) -> Result<()> {
    if wt.staged_blocked.is_empty() {
        return Ok(());
    }
    let details: Vec<String> = wt
        .staged_blocked
        .iter()
        .map(|(p, r)| format!("`{p}` ({r})"))
        .collect();
    let paths: Vec<&str> = wt.staged_blocked.iter().map(|(p, _)| p.as_str()).collect();
    bail!(
        "refusing to sync with blocked/secret file(s) already staged in Git index: {}. Unstage first with:\n  git reset HEAD -- {}",
        details.join(", "),
        paths.join(" ")
    );
}

async fn ensure_no_local_staged_blocked_during_merge(
    root: &Path,
    wt: &WorkingTreeChanges,
) -> Result<()> {
    if wt.staged_blocked.is_empty() {
        return Ok(());
    }
    let mut local_blocked: Vec<(String, String)> = Vec::new();
    for (path, reason) in &wt.staged_blocked {
        // Allow paths that came purely unchanged from MERGE_HEAD during `git merge`, but block
        // any secret/oversized/excluded file staged locally into the merge index.
        let idx_oid = run_git_raw(
            root,
            &["rev-parse", "--verify", &format!(":0:{path}")],
            None,
        )
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string());
        let merge_oid = run_git_raw(
            root,
            &["rev-parse", "--verify", &format!("MERGE_HEAD:{path}")],
            None,
        )
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string());
        if idx_oid.is_some() && idx_oid == merge_oid {
            continue;
        }
        local_blocked.push((path.clone(), reason.clone()));
    }
    if local_blocked.is_empty() {
        return Ok(());
    }
    let details: Vec<String> = local_blocked
        .iter()
        .map(|(p, r)| format!("`{p}` ({r})"))
        .collect();
    let paths: Vec<&str> = local_blocked.iter().map(|(p, _)| p.as_str()).collect();
    bail!(
        "refusing to finalize merge with blocked/secret file(s) staged in Git index: {}. Unstage first with:\n  git reset HEAD -- {}",
        details.join(", "),
        paths.join(" ")
    );
}

async fn stage_unstaged_allowlisted_repairs(root: &Path) -> Result<()> {
    let out = run_git_ok(root, &["status", "--porcelain=v1", "-z", "-uall"], None).await?;
    let entries: Vec<&str> = out.split('\0').filter(|s| !s.is_empty()).collect();
    let mut stage_add: Vec<String> = Vec::new();
    let mut stage_rm: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let path = &entry[3..];
        if (xy.starts_with('R') || xy.starts_with('C') || xy.ends_with('R') || xy.ends_with('C'))
            && i < entries.len()
        {
            i += 1;
        }
        // Skip unmerged entries and cleanly staged merge entries with no working-tree edits.
        if xy.contains('U') || xy == "AA" || xy == "DD" {
            continue;
        }
        let is_untracked = xy == "??";
        let has_worktree_change = is_untracked || xy.as_bytes().get(1) != Some(&b' ');
        if !has_worktree_change {
            continue;
        }
        if check_stageable_path(root, path, is_untracked).is_ok() {
            let is_deleted = xy.ends_with('D') || !root.join(path).exists();
            if is_deleted {
                stage_rm.push(path.to_string());
            } else {
                stage_add.push(path.to_string());
            }
        }
    }
    stage_add.sort();
    stage_add.dedup();
    stage_rm.sort();
    stage_rm.dedup();
    if !stage_add.is_empty() {
        let mut args = vec!["add", "--"];
        args.extend(stage_add.iter().map(String::as_str));
        run_git_ok(root, &args, None).await?;
    }
    if !stage_rm.is_empty() {
        let mut args = vec!["rm", "-f", "--ignore-unmatch", "--"];
        args.extend(stage_rm.iter().map(String::as_str));
        run_git_ok(root, &args, None).await?;
    }
    Ok(())
}

async fn unmerged_paths_with_stages(root: &Path) -> Result<BTreeMap<String, (bool, bool, bool)>> {
    let out = run_git_ok(root, &["ls-files", "-u", "-z"], None).await?;
    let mut map: BTreeMap<String, (bool, bool, bool)> = BTreeMap::new();
    for item in out.split('\0').filter(|s| !s.is_empty()) {
        let Some((meta, path)) = item.split_once('\t') else {
            continue;
        };
        let stage = meta
            .split_whitespace()
            .last()
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);
        let entry = map.entry(path.to_string()).or_insert((false, false, false));
        match stage {
            1 => entry.0 = true,
            2 => entry.1 = true,
            3 => entry.2 = true,
            _ => {}
        }
    }
    Ok(map)
}

async fn detect_default_branch(root: &Path, current_branch: &str) -> String {
    if let Ok(sym) = run_git_ok(
        root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        None,
    )
    .await
        && let Some(name) = sym.trim().strip_prefix("refs/remotes/origin/")
        && !name.is_empty()
    {
        return name.to_string();
    }
    for cand in ["main", "master"] {
        if run_git_raw(
            root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{cand}"),
            ],
            None,
        )
        .await
        .is_ok_and(|o| o.success())
        {
            return cand.to_string();
        }
    }
    for cand in ["main", "master"] {
        if run_git_raw(
            root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{cand}"),
            ],
            None,
        )
        .await
        .is_ok_and(|o| o.success())
        {
            return cand.to_string();
        }
    }
    current_branch.to_string()
}

async fn ref_exists(root: &Path, full_ref: &str) -> bool {
    run_git_raw(root, &["show-ref", "--verify", "--quiet", full_ref], None)
        .await
        .is_ok_and(|o| o.success())
}

async fn head_sha(root: &Path) -> Option<String> {
    let out = run_git_raw(root, &["rev-parse", "--verify", "HEAD"], None)
        .await
        .ok()?;
    if out.success() {
        Some(out.stdout.trim().to_string())
    } else {
        None
    }
}

/// Strip embedded `userinfo@` credentials from any `http://`, `https://`, or `ssh://` URLs
/// appearing in arbitrary text (such as Git stderr shown in CLI errors or `/sync` UI).
pub(crate) fn redact_url_credentials(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let scheme_len = if i == 0 || !bytes[i - 1].is_ascii_alphanumeric() {
            if bytes[i..].len() >= 8 && bytes[i..i + 8].eq_ignore_ascii_case(b"https://") {
                Some(8)
            } else if bytes[i..].len() >= 7 && bytes[i..i + 7].eq_ignore_ascii_case(b"http://") {
                Some(7)
            } else if bytes[i..].len() >= 6 && bytes[i..i + 6].eq_ignore_ascii_case(b"ssh://") {
                Some(6)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(slen) = scheme_len {
            let auth_start = i + slen;
            let mut auth_end = auth_start;
            while auth_end < bytes.len()
                && !matches!(
                    bytes[auth_end],
                    b'/' | b'?'
                        | b'#'
                        | b' '
                        | b'\t'
                        | b'\r'
                        | b'\n'
                        | b'\''
                        | b'"'
                        | b'<'
                        | b'>'
                        | b'('
                        | b')'
                        | b','
                        | b';'
                )
            {
                auth_end += 1;
            }
            let auth = &text[auth_start..auth_end];
            if let Some((_, host_part)) = auth.rsplit_once('@') {
                out.push_str(&text[cursor..auth_start]);
                out.push_str(host_part);
                cursor = auth_end;
            }
            i = auth_end;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

fn strip_scheme_userinfo(rest: &str) -> String {
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..auth_end];
    let tail = &rest[auth_end..];
    let host_part = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    format!("{host_part}{tail}")
}

/// Format a Git remote URL safely for display (stripping embedded credentials, including
/// email usernames or passwords containing `@`) and infer transport.
pub fn display_remote_url(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("git@") {
        let cleaned = rest.trim_end_matches(".git").replacen(':', "/", 1);
        return (cleaned, "SSH".into());
    }
    let scheme_transport = trimmed
        .strip_prefix("ssh://")
        .map(|rest| (rest, "SSH"))
        .or_else(|| {
            trimmed
                .strip_prefix("https://")
                .or_else(|| trimmed.strip_prefix("http://"))
                .map(|rest| (rest, "HTTPS"))
        });
    if let Some((rest, transport)) = scheme_transport {
        let host_path = match url::Url::parse(trimmed) {
            Ok(parsed) if parsed.host_str().is_some() => {
                let host = parsed.host_str().unwrap_or_default();
                match parsed.port() {
                    Some(port) => format!("{host}:{port}{}", parsed.path()),
                    None => format!("{host}{}", parsed.path()),
                }
            }
            _ => strip_scheme_userinfo(rest),
        };
        return (
            host_path.trim_end_matches(".git").to_string(),
            transport.into(),
        );
    }
    (trimmed.trim_end_matches(".git").to_string(), "Local".into())
}

pub fn format_relative_age(unix_ts: i64) -> String {
    let now = Utc::now().timestamp();
    let delta = (now - unix_ts).max(0);
    if delta < 45 {
        "just now".into()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

fn read_git_ref_sha(git_dir: &Path, ref_name: &str) -> Option<String> {
    let loose = git_dir.join(ref_name);
    if let Ok(raw) = fs::read_to_string(loose) {
        let t = raw.trim();
        if t.len() >= 40 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(t.to_string());
        }
    }
    let packed = fs::read_to_string(git_dir.join("packed-refs")).ok()?;
    for line in packed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((sha, rname)) = line.split_once(' ')
            && rname.trim() == ref_name
        {
            return Some(sha.trim().to_string());
        }
    }
    None
}

enum QuickSyncCheck {
    Resolved(SyncNavIndicator),
    NeedRevList { remote_ref: String },
}

fn quick_sync_check_refs(root: &Path) -> QuickSyncCheck {
    let Some(dirs) = crate::git::resolve_git_dirs(root) else {
        return QuickSyncCheck::Resolved(SyncNavIndicator::Clean);
    };
    if dirs.git_dir.join("MERGE_HEAD").is_file() {
        return QuickSyncCheck::Resolved(SyncNavIndicator::Conflict);
    }
    let Ok(head_raw) = fs::read_to_string(dirs.git_dir.join("HEAD")) else {
        return QuickSyncCheck::Resolved(SyncNavIndicator::Clean);
    };
    let Some(branch) = head_raw.trim().strip_prefix("ref: refs/heads/") else {
        return QuickSyncCheck::Resolved(SyncNavIndicator::Clean);
    };
    let local_sha = read_git_ref_sha(&dirs.common_dir, &format!("refs/heads/{branch}"));
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let remote_sha = read_git_ref_sha(&dirs.common_dir, &remote_ref);
    if let (Some(l), Some(r)) = (local_sha, remote_sha)
        && l != r
    {
        return QuickSyncCheck::NeedRevList { remote_ref };
    }
    QuickSyncCheck::Resolved(SyncNavIndicator::Clean)
}

/// Async topbar sync indicator for Tokio web handlers (zero network I/O; 0 subprocesses in
/// the common clean case, non-blocking `tokio::process::Command` when local and remote refs differ).
pub async fn quick_sync_indicator_async(root: &Path) -> SyncNavIndicator {
    match quick_sync_check_refs(root) {
        QuickSyncCheck::Resolved(ind) => ind,
        QuickSyncCheck::NeedRevList { remote_ref } => {
            if let Ok(out) = Command::new("git")
                .args(["rev-list", "--count", &format!("HEAD..{remote_ref}")])
                .current_dir(root)
                .kill_on_drop(true)
                .output()
                .await
                && out.status.success()
                && let Ok(n) = String::from_utf8_lossy(&out.stdout).trim().parse::<usize>()
                && n > 0
            {
                return SyncNavIndicator::Behind(n);
            }
            SyncNavIndicator::Clean
        }
    }
}

fn read_fetch_head_unix(root: &Path) -> Option<i64> {
    let dirs = crate::git::resolve_git_dirs(root)?;
    let meta = fs::metadata(dirs.git_dir.join("FETCH_HEAD")).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_secs() as i64)
}

async fn rev_list_ahead_behind(root: &Path, left: &str, right: &str) -> (usize, usize) {
    let Ok(out) = run_git_raw(
        root,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{left}...{right}"),
        ],
        None,
    )
    .await
    else {
        return (0, 0);
    };
    if !out.success() {
        return (0, 0);
    }
    let mut parts = out.stdout.split_whitespace();
    let ahead = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let behind = parts
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    (ahead, behind)
}

async fn list_commits_range(root: &Path, range: &str, limit: usize) -> Vec<CommitBrief> {
    let limit_arg = format!("-n{limit}");
    let Ok(out) = run_git_raw(
        root,
        &[
            "log",
            &limit_arg,
            "--format=%x1e%h%x1f%an%x1f%ar%x1f%s",
            "--name-only",
            range,
        ],
        None,
    )
    .await
    else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    let mut commits = Vec::new();
    for rec in out.stdout.split('\x1e') {
        let rec = rec.trim();
        if rec.is_empty() {
            continue;
        }
        let mut lines = rec.lines();
        let Some(header) = lines.next() else {
            continue;
        };
        let fields: Vec<&str> = header.split('\x1f').collect();
        if fields.len() < 4 {
            continue;
        }
        let mut files: Vec<String> = lines
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        files.sort();
        files.dedup();
        commits.push(CommitBrief {
            short_sha: fields[0].to_string(),
            author: fields[1].to_string(),
            relative_time: fields[2].to_string(),
            subject: fields[3].to_string(),
            files,
        });
    }
    commits
}

async fn latest_commit_on(root: &Path, rev: &str) -> Option<CommitBrief> {
    list_commits_range(root, rev, 1).await.into_iter().next()
}

fn compute_overlap_paths(
    dirty_paths: &[String],
    unpushed: &[CommitBrief],
    incoming: &[CommitBrief],
    default_incoming: &[CommitBrief],
) -> Vec<String> {
    let mut local_set: BTreeSet<&str> = dirty_paths.iter().map(String::as_str).collect();
    for c in unpushed {
        for f in &c.files {
            local_set.insert(f.as_str());
        }
    }
    let mut remote_set: BTreeSet<&str> = BTreeSet::new();
    for c in incoming.iter().chain(default_incoming.iter()) {
        for f in &c.files {
            remote_set.insert(f.as_str());
        }
    }
    local_set
        .intersection(&remote_set)
        .filter(|p| classify_structured_path(p).is_none())
        .map(|p| (*p).to_string())
        .collect()
}

pub fn classify_fetch_failure(transport: &str, err_text: &str) -> (String, Option<String>) {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("permission denied (publickey)")
        || lower.contains("host key verification failed")
        || lower.contains("could not read from remote repository") && transport == "SSH"
    {
        return (
            "SSH authentication failed".into(),
            Some("Load your SSH key (`ssh-add`) or switch to HTTPS with `gh auth login`, then retry.".into()),
        );
    }
    if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("invalid username or token")
        || lower.contains("terminal prompts disabled")
        || lower.contains("403")
    {
        return (
            "HTTPS authentication failed".into(),
            Some("Run `gh auth login` (or configure your Git credential helper) and retry.".into()),
        );
    }
    if lower.contains("could not resolve host")
        || lower.contains("timed out")
        || lower.contains("network is unreachable")
        || lower.contains("unable to access")
        || lower.contains("connection refused")
    {
        return (
            "Cannot reach remote (offline or network blocked)".into(),
            Some("Check network connectivity, then click Retry check.".into()),
        );
    }
    if lower.contains("repository not found")
        || lower.contains("does not appear to be a git repository")
    {
        return (
            "Remote repository not found or no access".into(),
            Some("Verify `git remote -v` and confirm you have access to the repository.".into()),
        );
    }
    (format!("{transport} check failed"), None)
}

/// Strictly read-only on the working tree & HEAD: runs `git fetch --prune origin` with a short
/// non-interactive timeout to verify Git auth/connectivity and refresh `refs/remotes/origin/*`.
pub async fn probe_upstream(root: &Path) -> UpstreamProbe {
    let checked_unix = Utc::now().timestamp();
    let origin_url = run_git_raw(root, &["remote", "get-url", "origin"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| redact_url_credentials(o.stdout.trim()))
        .filter(|s| !s.is_empty());
    let Some(url) = origin_url else {
        return UpstreamProbe {
            ok: false,
            transport: "None".into(),
            summary: "No origin remote configured".into(),
            detail: None,
            hint: Some("Run `git remote add origin <repo-url>` and push once.".into()),
            checked_unix,
        };
    };
    let (_, transport) = display_remote_url(&url);
    match run_git_raw(
        root,
        &["fetch", "--prune", "origin"],
        Some(GIT_PROBE_TIMEOUT_SECS),
    )
    .await
    {
        Ok(out) if out.success() => UpstreamProbe {
            ok: true,
            transport: transport.clone(),
            summary: format!("{transport} ready"),
            detail: None,
            hint: None,
            checked_unix,
        },
        Ok(out) => {
            let raw_err = redact_url_credentials(if !out.stderr.trim().is_empty() {
                out.stderr.trim()
            } else {
                out.stdout.trim()
            });
            let first_line = raw_err
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("git fetch failed")
                .to_string();
            let (summary, hint) = classify_fetch_failure(&transport, &raw_err);
            UpstreamProbe {
                ok: false,
                transport,
                summary,
                detail: Some(first_line),
                hint,
                checked_unix,
            }
        }
        Err(e) => {
            let msg = redact_url_credentials(&e.to_string());
            let (summary, hint) = classify_fetch_failure(&transport, &msg);
            UpstreamProbe {
                ok: false,
                transport,
                summary,
                detail: Some(msg),
                hint,
                checked_unix,
            }
        }
    }
}

/// Inspect current Git + Sync status (strictly read-only; zero network I/O).
pub async fn get_sync_status(root: &Path) -> SyncStatus {
    let is_git = run_git_raw(root, &["rev-parse", "--is-inside-work-tree"], None)
        .await
        .is_ok_and(|o| o.success() && o.stdout.trim() == "true");
    if !is_git {
        return SyncStatus {
            is_git_repo: false,
            branch: None,
            default_branch: None,
            has_origin: false,
            origin_url: None,
            origin_display: None,
            origin_transport: None,
            git_user_name: None,
            git_user_email: None,
            has_remote_branch: false,
            ahead_count: 0,
            behind_count: 0,
            default_behind_count: 0,
            unpushed_commits: Vec::new(),
            incoming_commits: Vec::new(),
            default_incoming_commits: Vec::new(),
            latest_remote_commit: None,
            overlap_paths: Vec::new(),
            last_fetch_unix: None,
            in_merge_conflict: false,
            conflicts: Vec::new(),
            dirty_paths: Vec::new(),
            skipped_paths: Vec::new(),
        };
    }

    let branch = run_git_raw(root, &["symbolic-ref", "--short", "HEAD"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string());
    let default_branch = match branch.as_deref() {
        Some(b) => Some(detect_default_branch(root, b).await),
        None => None,
    };
    let origin_url = run_git_raw(root, &["remote", "get-url", "origin"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| redact_url_credentials(o.stdout.trim()))
        .filter(|s| !s.is_empty());
    let has_origin = origin_url.is_some();
    let (origin_display, origin_transport) = match origin_url.as_deref() {
        Some(u) => {
            let (d, t) = display_remote_url(u);
            (Some(d), Some(t))
        }
        None => (None, None),
    };
    let git_user_name = run_git_raw(root, &["config", "--get", "user.name"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());
    let git_user_email = run_git_raw(root, &["config", "--get", "user.email"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());

    let in_merge = crate::git::is_git_merge_in_progress(root);
    let saved = load_sync_state(root);
    let mut conflicts = Vec::new();
    if in_merge {
        let unmerged = unmerged_paths_with_stages(root).await.unwrap_or_default();
        let saved_reasons: BTreeMap<String, String> = saved
            .as_ref()
            .map(|s| {
                s.conflicts
                    .iter()
                    .map(|c| (c.path.clone(), c.reason.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (path, (_, has_ours, has_theirs)) in unmerged {
            let reason = saved_reasons
                .get(&path)
                .cloned()
                .unwrap_or_else(|| "concurrent edits to the same lines".into());
            conflicts.push(SyncConflict {
                path,
                reason,
                has_ours,
                has_theirs,
            });
        }
        // Also surface any saved semantic conflicts (e.g., lock conflict or clean-merge duplicate TOML key)
        if let Some(st) = saved {
            for c in st.conflicts {
                if !conflicts.iter().any(|x| x.path == c.path) {
                    conflicts.push(c);
                }
            }
        }
    }

    let wt = scan_working_tree(root).await.unwrap_or_default();
    let mut dirty_paths = wt.stage_add;
    dirty_paths.extend(wt.stage_rm);
    dirty_paths.sort();

    let mut has_remote_branch = false;
    let mut ahead_count = 0usize;
    let mut behind_count = 0usize;
    let mut default_behind_count = 0usize;
    let mut unpushed_commits = Vec::new();
    let mut incoming_commits = Vec::new();
    let mut default_incoming_commits = Vec::new();
    let mut latest_remote_commit = None;

    if has_origin
        && head_sha(root).await.is_some()
        && let Some(ref br) = branch
    {
        let remote_ref = format!("refs/remotes/origin/{br}");
        if ref_exists(root, &remote_ref).await {
            has_remote_branch = true;
            let (ah, bh) = rev_list_ahead_behind(root, "HEAD", &remote_ref).await;
            ahead_count = ah;
            behind_count = bh;
            if ah > 0 {
                unpushed_commits =
                    list_commits_range(root, &format!("{remote_ref}..HEAD"), 10).await;
            }
            if bh > 0 {
                incoming_commits =
                    list_commits_range(root, &format!("HEAD..{remote_ref}"), 15).await;
            }
            latest_remote_commit = latest_commit_on(root, &remote_ref).await;
        }
        if let Some(ref def_br) = default_branch
            && def_br != br
        {
            let def_ref = format!("refs/remotes/origin/{def_br}");
            if ref_exists(root, &def_ref).await {
                let (_, def_bh) = rev_list_ahead_behind(root, "HEAD", &def_ref).await;
                default_behind_count = def_bh;
                if def_bh > 0 {
                    default_incoming_commits =
                        list_commits_range(root, &format!("HEAD..{def_ref}"), 10).await;
                }
                if latest_remote_commit.is_none() {
                    latest_remote_commit = latest_commit_on(root, &def_ref).await;
                }
            }
        }
    }

    let overlap_paths = compute_overlap_paths(
        &dirty_paths,
        &unpushed_commits,
        &incoming_commits,
        &default_incoming_commits,
    );
    let last_fetch_unix = read_fetch_head_unix(root);

    SyncStatus {
        is_git_repo: true,
        branch,
        default_branch,
        has_origin,
        origin_url,
        origin_display,
        origin_transport,
        git_user_name,
        git_user_email,
        has_remote_branch,
        ahead_count,
        behind_count,
        default_behind_count,
        unpushed_commits,
        incoming_commits,
        default_incoming_commits,
        latest_remote_commit,
        overlap_paths,
        last_fetch_unix,
        in_merge_conflict: in_merge,
        conflicts,
        dirty_paths,
        skipped_paths: wt.skipped,
    }
}

/// Read the `ours` and `theirs` contents for a currently conflicted path (for browser side-by-side UI).
pub async fn read_conflict_versions(
    root: &Path,
    rel_path: &str,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    if is_git_dir_path(rel_path) {
        bail!("refusing to read `.git/` path `{rel_path}`");
    }
    let full = safe_join(root, rel_path)?;
    let ours = match git_show_bytes_opt(root, &format!(":2:{rel_path}")).await {
        Some(bytes) => Some(format_conflict_bytes_for_display(bytes)),
        // Stage-0 semantic conflicts (e.g. TOML/JSON merged by git before semantic merge rejected them)
        // have no `:2:`/`:3:` index entries; fall back to `HEAD` and `MERGE_HEAD` matching `resolve_sync_conflict`.
        None => git_show_bytes_opt(root, &format!("HEAD:{rel_path}"))
            .await
            .map(format_conflict_bytes_for_display),
    };
    let theirs = match git_show_bytes_opt(root, &format!(":3:{rel_path}")).await {
        Some(bytes) => Some(format_conflict_bytes_for_display(bytes)),
        None => git_show_bytes_opt(root, &format!("MERGE_HEAD:{rel_path}"))
            .await
            .map(format_conflict_bytes_for_display),
    };
    let current = fs::read(&full).ok().map(format_conflict_bytes_for_display);
    Ok((ours, theirs, current))
}

/// Resolve one conflicted path by keeping either our side or their side (handles `AA`/`DU`/`UD`
/// and binary files cleanly, refusing paths outside the active merge conflict set or inside `.git/`).
pub async fn resolve_sync_conflict(
    root: &Path,
    rel_path: &str,
    side: ConflictSide,
) -> Result<String> {
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank sync --resolve` inside an automated cook/swarm worker (`{}=1`): workers must not mutate sync state",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    if !crate::git::is_git_merge_in_progress(root) {
        bail!("no active sync merge in progress");
    }
    if is_git_dir_path(rel_path) {
        bail!("refusing to touch `.git/` path `{rel_path}`");
    }
    let full = safe_join(root, rel_path)?;
    let unmerged = unmerged_paths_with_stages(root).await?;
    let saved = load_sync_state(root);
    let is_active_conflict = unmerged.contains_key(rel_path)
        || saved.as_ref().is_some_and(|st| {
            st.conflicts
                .iter()
                .any(|c| c.path != "(post-merge check)" && c.path == rel_path)
        });
    if !is_active_conflict {
        bail!("path `{rel_path}` is not an active merge conflict");
    }
    let (stage, fallback_ref) = match side {
        ConflictSide::Mine => (2, "HEAD"),
        ConflictSide::Theirs => (3, "MERGE_HEAD"),
    };
    let content_opt = match git_show_bytes_opt(root, &format!(":{stage}:{rel_path}")).await {
        Some(bytes) => Some(bytes),
        // Deferred structured conflicts (e.g. `both_changed` evidence files merged to stage 0
        // by git before semantic/parse checks rejected them) lack `:2:`/`:3:` index entries.
        None => git_show_bytes_opt(root, &format!("{fallback_ref}:{rel_path}")).await,
    };
    let action = match content_opt {
        Some(bytes) => {
            atomic_write_bytes(&full, &bytes)?;
            run_git_ok(root, &["add", "--", rel_path], None).await?;
            match side {
                ConflictSide::Mine => format!("Kept your version of `{rel_path}`"),
                ConflictSide::Theirs => format!("Kept collaborator version of `{rel_path}`"),
            }
        }
        None => {
            // Side deleted the file (`DU`/`UD` conflict): remove cleanly instead of crashing `git checkout`.
            let _ = fs::remove_file(&full);
            run_git_ok(
                root,
                &["rm", "-f", "--ignore-unmatch", "--", rel_path],
                None,
            )
            .await?;
            match side {
                ConflictSide::Mine => format!("Kept your deletion of `{rel_path}`"),
                ConflictSide::Theirs => format!("Accepted collaborator deletion of `{rel_path}`"),
            }
        }
    };
    let is_evidence =
        classify_structured_path_in_repo(root, rel_path).is_some_and(is_evidence_structured_kind);
    if let Some(mut st) = saved {
        st.conflicts.retain(|c| c.path != rel_path);
        st.paused_hashes.remove(rel_path);
        if is_evidence {
            st.resolved_evidence.insert(rel_path.to_string());
        }
        save_sync_state(root, &st)?;
    } else if is_evidence {
        // Record resolved evidence even for a manual `git merge` (keeping `managed_by_sync = false`).
        let mut resolved_evidence = BTreeSet::new();
        resolved_evidence.insert(rel_path.to_string());
        let branch = run_git_raw(root, &["symbolic-ref", "--short", "HEAD"], None)
            .await
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout.trim().to_string())
            .unwrap_or_default();
        let default_branch = detect_default_branch(root, &branch).await;
        save_sync_state(
            root,
            &SyncState {
                branch,
                default_branch,
                pre_sync_head: None,
                created_auto_commit: false,
                auto_commit_sha: None,
                target_ref: "MERGE_HEAD".into(),
                allow_broken_lock: false,
                conflicts: Vec::new(),
                paused_hashes: BTreeMap::new(),
                resolved_evidence,
                managed_by_sync: false,
                remaining_targets: Vec::new(),
                pull_default_into_branch: false,
            },
        )?;
    }
    Ok(action)
}

/// Safely abort an in-progress sync merge, handling post-merge file touches without exit 128
/// for sync-managed merges and cleanly unwinding any synthetic auto-commit only when `HEAD`
/// still points to that auto-commit.
pub async fn abort_sync(root: &Path) -> Result<String> {
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank sync --abort` inside an automated cook/swarm worker (`{}=1`): workers must not mutate sync state",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    let saved = load_sync_state(root);
    let in_merge = crate::git::is_git_merge_in_progress(root);
    if !in_merge && saved.is_none() {
        bail!("no active sync merge to abort");
    }

    let managed_by_sync = saved.as_ref().is_some_and(|s| s.managed_by_sync);
    if in_merge {
        let abort_out = run_git_raw(root, &["merge", "--abort"], None).await?;
        if !abort_out.success() {
            if managed_by_sync {
                // `git merge --abort` fails with exit 128 if any auto-resolved or cleanly merged
                // file was touched during a sync-managed MERGE_HEAD. Because Case 2 refuses to
                // start with uncommitted tracked excluded edits, `git reset --hard HEAD` safely
                // clears MERGE_HEAD back to the pre-merge commit.
                run_git_ok(root, &["reset", "--hard", "HEAD"], None).await?;
            } else {
                let detail = if abort_out.stderr.trim().is_empty() {
                    abort_out.stdout.trim()
                } else {
                    abort_out.stderr.trim()
                };
                bail!(
                    "git merge --abort failed for non-autocrank merge (refusing destructive `git reset --hard`): {detail}"
                );
            }
        }
    }

    let mut msg = "Aborted sync merge and restored your pre-merge state.".to_string();
    if let Some(st) = saved {
        let cur_head = head_sha(root).await;
        if st.managed_by_sync
            && st.created_auto_commit
            && let Some(ref pre_head) = st.pre_sync_head
            && st.auto_commit_sha.is_some()
            && cur_head == st.auto_commit_sha
        {
            // Unwind the synthetic auto-commit back to working tree edits only when HEAD has not
            // advanced past it (never unwinding a prior completed merge commit).
            run_git_ok(root, &["reset", "--mixed", pre_head], None).await?;
            msg = "Aborted sync merge and restored your local uncommitted edits.".to_string();
        }
        clear_sync_state(root);
    }
    Ok(msg)
}

pub(crate) fn generate_math_commit_message(
    changes: &WorkingTreeChanges,
    broken_lock_override_cards: &[String],
) -> String {
    let mut cards: BTreeSet<String> = BTreeSet::new();
    let mut check_receipts = 0usize;
    let mut convs = 0usize;
    let mut sources = 0usize;
    let mut routes = 0usize;
    let mut notes = 0usize;
    let mut scripts = 0usize;

    for p in changes.stage_add.iter().chain(changes.stage_rm.iter()) {
        if let Some(rest) = p.strip_prefix("threads/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() >= 3
                && parts[1] == "cards"
                && Path::new(parts[2])
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            {
                let cid = Path::new(parts[2])
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(parts[2]);
                cards.insert(format!("{}/{cid}", parts[0]));
            } else if parts.len() == 2 && parts[1] == "conventions.toml" {
                convs += 1;
            } else if parts.len() == 2 && parts[1] == "routes.toml" {
                routes += 1;
            } else if parts.len() == 2 && parts[1] == "sources.toml" {
                sources += 1;
            } else if parts.len() >= 3 && parts[1] == "notes" {
                notes += 1;
            } else if parts.len() >= 3 && (parts[1] == "checks" || parts[1] == "formal") {
                scripts += 1;
            }
        } else if p == "conventions.toml" {
            convs += 1;
        } else if p == "library/index.toml"
            || p.starts_with("library/excerpts/")
            || p.starts_with("library/transcripts/")
        {
            sources += 1;
        } else if p.starts_with(".evidence/")
            && Path::new(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            check_receipts += 1;
        }
    }

    let mut summary_parts = Vec::new();
    if !cards.is_empty() {
        let list: Vec<&str> = cards.iter().take(3).map(String::as_str).collect();
        if cards.len() > 3 {
            summary_parts.push(format!(
                "update {} (+{} more cards)",
                list.join(", "),
                cards.len() - 3
            ));
        } else {
            summary_parts.push(format!("update {}", list.join(", ")));
        }
    }
    if scripts > 0 {
        summary_parts.push(format!("{scripts} check/formal file(s)"));
    }
    if check_receipts > 0 {
        summary_parts.push(format!("{check_receipts} receipt(s)"));
    }
    if convs > 0 {
        summary_parts.push("conventions".into());
    }
    if sources > 0 {
        summary_parts.push("library sources/excerpts".into());
    }
    if routes > 0 {
        summary_parts.push("routes".into());
    }
    if notes > 0 {
        summary_parts.push(format!("{notes} note(s)"));
    }

    let headline = if summary_parts.is_empty() {
        format!(
            "sync: update {} workspace file(s)",
            changes.stage_add.len() + changes.stage_rm.len()
        )
    } else {
        format!("sync: {}", summary_parts.join(", "))
    };

    if broken_lock_override_cards.is_empty() {
        headline
    } else {
        format!(
            "{headline}\n\nOverride: --allow-broken-lock acknowledged for: {}",
            broken_lock_override_cards.join(", ")
        )
    }
}

#[derive(Debug, Clone)]
struct EvalSnapshot {
    cards: BTreeMap<String, (String, EpistemicState, String)>, // "t/c" -> (hash, state, label)
    conventions: BTreeSet<String>,
    sources: BTreeSet<String>,
}

fn snapshot_workspace(ws: &Workspace, eval: &WorkspaceEvaluation) -> EvalSnapshot {
    let mut cards = BTreeMap::new();
    let mut conventions = BTreeSet::new();
    for k in ws.conventions.symbols.keys() {
        conventions.insert(format!("shared/{k}"));
    }
    for (ts, td) in &ws.threads {
        for k in td.conventions.symbols.keys() {
            conventions.insert(format!("{ts}/{k}"));
        }
        if let Some(te) = eval.threads.get(ts) {
            for (cid, st) in &te.states {
                cards.insert(
                    format!("{ts}/{cid}"),
                    (st.merkle_hash.clone(), st.state, st.label.clone()),
                );
            }
        }
    }
    let sources = ws.library.index.sources.keys().cloned().collect();
    EvalSnapshot {
        cards,
        conventions,
        sources,
    }
}

fn diff_snapshots(before: &EvalSnapshot, after: &EvalSnapshot) -> SyncChangelog {
    let mut cl = SyncChangelog::default();
    for (k, (_, _, lbl)) in &after.cards {
        if !before.cards.contains_key(k) {
            cl.added_cards.push(format!("{k} ({lbl})"));
        }
    }
    for k in before.cards.keys() {
        if !after.cards.contains_key(k) {
            cl.removed_cards.push(k.clone());
        }
    }
    for (k, (ah, astate, albl)) in &after.cards {
        if let Some((bh, bstate, blbl)) = before.cards.get(k) {
            if *astate == EpistemicState::Stale && *bstate != EpistemicState::Stale {
                cl.newly_stale.push(format!("{k} ({blbl} -> {albl})"));
            } else if blbl != albl || bh != ah {
                cl.state_changes.push(format!("{k}: {blbl} -> {albl}"));
            }
        }
    }
    for k in &after.conventions {
        if !before.conventions.contains(k) {
            cl.added_conventions.push(k.clone());
        }
    }
    for s in &after.sources {
        if !before.sources.contains(s) {
            cl.added_sources.push(s.clone());
        }
    }
    cl
}

fn collect_broken_locks(eval: &WorkspaceEvaluation) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (ts, te) in &eval.threads {
        for (cid, st) in &te.states {
            if st.statement_lock_broken {
                out.insert(format!("{ts}/{cid}"));
            }
        }
    }
    out
}

/// Evaluate structural errors (parse errors, conflict markers, cycles, dangling refs, broken locks),
/// separating broken-statement-lock cards so sync can enforce the `--allow-broken-lock` rule cleanly
/// without allowing unrelated remote broken locks to deadlock other threads.
pub(crate) fn check_structural_gate(
    root: &Path,
    remote_broken_locks: &BTreeSet<String>,
    allow_broken_lock: bool,
) -> (Vec<String>, Vec<String>) {
    let mut hard_errors = Vec::new();
    for cf in scan_workspace_conflict_markers(root) {
        hard_errors.push(format!("{cf}: unresolved Git conflict markers (`<<<<<<<`)"));
    }
    let ws = match Workspace::load(root) {
        Ok(w) => w,
        Err(e) => {
            hard_errors.push(format!("workspace parse failed: {e:#}"));
            return (hard_errors, Vec::new());
        }
    };
    let eval = evaluate_workspace(&ws);
    for d in &ws.parse_errors {
        hard_errors.push(d.clone());
    }
    let mut local_broken_locks = Vec::new();
    for (ts, te) in &eval.threads {
        for d in &te.diagnostics {
            if d.contains("statement lock broken:") {
                // Handled below via per-card lock inspection so remote pre-existing broken locks
                // do not virally block unrelated collaborators.
                continue;
            }
            hard_errors.push(d.clone());
        }
        for (cid, st) in &te.states {
            if st.state == EpistemicState::Cycle {
                hard_errors.push(format!("{ts}/{cid}: dependency cycle"));
            }
            if st.statement_lock_broken {
                let key = format!("{ts}/{cid}");
                if !remote_broken_locks.contains(&key) {
                    local_broken_locks.push(key);
                }
            }
        }
    }
    local_broken_locks.sort();
    if !allow_broken_lock && !local_broken_locks.is_empty() {
        for k in &local_broken_locks {
            hard_errors.push(format!(
                "{k}: statement lock broken (revert statement edit, unlock with `autocrank lock-statement --unlock`, or pass `--allow-broken-lock`)"
            ));
        }
    }
    (hard_errors, local_broken_locks)
}

/// Determine which cards on a remote ref ALREADY had a broken statement lock by comparing
/// each card's statement hash against its locked_statement_hash in that ref (zero checkout needed).
async fn broken_locks_in_ref(root: &Path, git_ref: &str) -> BTreeSet<String> {
    let mut broken = BTreeSet::new();
    let Ok(list) = run_git_ok(
        root,
        &["ls-tree", "-r", "--name-only", git_ref, ".evidence"],
        None,
    )
    .await
    else {
        return broken;
    };
    for p in list.lines() {
        let Some(rest) = p.strip_prefix(".evidence/") else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != 2
            || parts[0].starts_with('_')
            || !Path::new(parts[1])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let thread = parts[0];
        let card = parts[1].trim_end_matches(".json");
        let Some(ev_raw) = git_show_opt(root, &format!("{git_ref}:{p}")).await else {
            continue;
        };
        let Ok(ev) = serde_json::from_str::<EvidenceFile>(&ev_raw) else {
            continue;
        };
        let Some(locked_hash) = ev.locked_statement_hash else {
            continue;
        };
        let card_path = format!("threads/{thread}/cards/{card}.md");
        let Some(card_raw) = git_show_opt(root, &format!("{git_ref}:{card_path}")).await else {
            continue;
        };
        if let Ok(doc) = crate::workspace::parse_claim_file(&card_raw) {
            let cur_sh = crate::merkle::compute_card_statement_hash(
                doc.frontmatter.kind,
                &doc.statement_section,
            );
            if cur_sh != locked_hash {
                broken.insert(format!("{thread}/{card}"));
            }
        }
    }
    broken
}

/// Merge `target_ref` into `HEAD` cleanly, running structured TOML mergers on ALL registries touched
/// by both sides (catching clean Git merges that produce duplicate TOML keys) and post-merge
/// hash-aware `.evidence/` + `_manuscripts/` receipt mergers after cards/scripts are resolved.
async fn merge_target_ref(
    root: &Path,
    target_ref: &str,
    auto_resolved: &mut Vec<String>,
) -> Result<(bool, Vec<SyncConflict>)> {
    let ahead_theirs: usize = run_git_ok(
        root,
        &["rev-list", "--count", &format!("HEAD..{target_ref}")],
        None,
    )
    .await?
    .trim()
    .parse()
    .unwrap_or(0);
    if ahead_theirs == 0 {
        return Ok((false, Vec::new()));
    }

    let ahead_ours: usize = run_git_ok(
        root,
        &["rev-list", "--count", &format!("{target_ref}..HEAD")],
        None,
    )
    .await?
    .trim()
    .parse()
    .unwrap_or(0);
    if ahead_ours == 0 {
        // Pure fast-forward!
        run_git_ok(root, &["merge", "--ff-only", target_ref], None).await?;
        return Ok((false, Vec::new()));
    }

    // Verify related histories before merging.
    let mb_out = run_git_raw(root, &["merge-base", "HEAD", target_ref], None).await?;
    if !mb_out.success() || mb_out.stdout.trim().is_empty() {
        bail!(
            "local repository and `{target_ref}` have unrelated Git histories (if GitHub created an initial README on a brand-new repo, pull/merge that initial commit once before using `autocrank sync`)"
        );
    }
    let merge_base = mb_out.stdout.trim().to_string();

    // Collect every path modified on BOTH sides since merge-base so structured mergers also catch
    // clean Git merges that create invalid duplicate TOML keys!
    let ours_changed: BTreeSet<String> = run_git_ok(
        root,
        &["diff", "--name-only", &format!("{merge_base}..HEAD")],
        None,
    )
    .await?
    .lines()
    .map(str::to_string)
    .collect();
    let theirs_changed: BTreeSet<String> = run_git_ok(
        root,
        &[
            "diff",
            "--name-only",
            &format!("{merge_base}..{target_ref}"),
        ],
        None,
    )
    .await?
    .lines()
    .map(str::to_string)
    .collect();
    let both_changed: BTreeSet<String> = ours_changed
        .intersection(&theirs_changed)
        .cloned()
        .collect();

    // Run 3-way merge without committing yet so we can apply semantic mergers first.
    let merge_out =
        run_git_raw(root, &["merge", "--no-commit", "--no-ff", target_ref], None).await?;
    if !crate::git::is_git_merge_in_progress(root) {
        let detail = if merge_out.stderr.trim().is_empty() {
            merge_out.stdout.trim()
        } else {
            merge_out.stderr.trim()
        };
        bail!("git merge --no-commit --no-ff {target_ref} failed before starting merge: {detail}");
    }

    let unmerged_initial = unmerged_paths_with_stages(root).await?;
    let mut structured_candidates: BTreeSet<String> = both_changed.clone();
    for p in unmerged_initial.keys() {
        structured_candidates.insert(p.clone());
    }

    let mut remaining_conflicts: Vec<SyncConflict> = Vec::new();
    let mut deferred_evidence: Vec<(String, StructuredFileKind)> = Vec::new();

    // Phase 1: Resolve structured TOML registries (`conventions.toml`, `library/index.toml`, `routes.toml`, `sources.toml`).
    for path in &structured_candidates {
        let Some(kind) = classify_structured_path_in_repo(root, path) else {
            continue;
        };
        match kind {
            StructuredFileKind::ConventionsToml
            | StructuredFileKind::SourcesToml
            | StructuredFileKind::RoutesToml => {
                resolve_structured_toml_path(
                    root,
                    &merge_base,
                    "MERGE_HEAD",
                    path,
                    kind,
                    auto_resolved,
                    &mut remaining_conflicts,
                )
                .await?;
            }
            StructuredFileKind::CardEvidenceJson
            | StructuredFileKind::ManuscriptReceiptJson
            | StructuredFileKind::ExcerptReceiptJson => {
                deferred_evidence.push((path.clone(), kind));
            }
        }
    }

    // Phase 2: Collect any non-evidence unmerged conflicts (cards, notes, scripts, project.toml, etc.).
    let unmerged_after_toml = unmerged_paths_with_stages(root).await?;
    for (path, (_, has_ours, has_theirs)) in &unmerged_after_toml {
        if matches!(
            classify_structured_path_in_repo(root, path),
            Some(
                StructuredFileKind::CardEvidenceJson
                    | StructuredFileKind::ManuscriptReceiptJson
                    | StructuredFileKind::ExcerptReceiptJson
            )
        ) {
            continue;
        }
        if !remaining_conflicts.iter().any(|c| c.path == *path) {
            remaining_conflicts.push(SyncConflict {
                path: path.clone(),
                reason: "concurrent edits to the same lines".into(),
                has_ours: *has_ours,
                has_theirs: *has_theirs,
            });
        }
    }

    // If any card/script/TOML conflict remains, pause BEFORE mutating/staging `.evidence/` so
    // evidence merges run with the true post-resolution Merkle hashes once cards are reconciled!
    if !remaining_conflicts.is_empty() {
        return Ok((true, remaining_conflicts));
    }

    // Phase 3: Now every card, convention, source, and script on disk is cleanly resolved!
    // Evaluate post-merge Merkle hashes and resolve `.evidence/` + `_manuscripts/` receipts.
    resolve_deferred_evidence(
        root,
        &merge_base,
        "MERGE_HEAD",
        &deferred_evidence,
        auto_resolved,
        &mut remaining_conflicts,
    )
    .await?;

    Ok((true, remaining_conflicts))
}

pub(crate) async fn resolve_structured_toml_path(
    root: &Path,
    merge_base: &str,
    target_ref: &str,
    path: &str,
    kind: StructuredFileKind,
    auto_resolved: &mut Vec<String>,
    remaining_conflicts: &mut Vec<SyncConflict>,
) -> Result<()> {
    let Some(table_key) = kind.toml_table_key() else {
        return Ok(());
    };
    let base_txt = git_show_opt(root, &format!("{merge_base}:{path}")).await;
    let ours_txt = git_show_opt(root, &format!("HEAD:{path}")).await;
    let theirs_txt = git_show_opt(root, &format!("{target_ref}:{path}")).await;
    let outcome = match merge_toml_table_3way(
        base_txt.as_deref(),
        ours_txt.as_deref(),
        theirs_txt.as_deref(),
        table_key,
    ) {
        Ok(o) => o,
        Err(e) => MergeOutcome::Conflict {
            reasons: vec![format!("structured TOML merge failed: {e}")],
        },
    };
    let full = safe_join(root, path)?;
    match outcome {
        MergeOutcome::Clean(merged) => {
            atomic_write_bytes(&full, merged.as_bytes())?;
            run_git_ok(root, &["add", "--", path], None).await?;
            auto_resolved.push(path.to_string());
        }
        MergeOutcome::Deleted => {
            let _ = fs::remove_file(&full);
            run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", path], None).await?;
            auto_resolved.push(format!("{path} (deleted)"));
        }
        MergeOutcome::Conflict { reasons } => {
            let has_ours = ours_txt.is_some();
            let has_theirs = theirs_txt.is_some();
            remaining_conflicts.push(SyncConflict {
                path: path.to_string(),
                reason: reasons.join("; "),
                has_ours,
                has_theirs,
            });
        }
    }
    Ok(())
}

pub(crate) async fn resolve_deferred_evidence(
    root: &Path,
    merge_base: &str,
    target_ref: &str,
    deferred_evidence: &[(String, StructuredFileKind)],
    auto_resolved: &mut Vec<String>,
    remaining_conflicts: &mut Vec<SyncConflict>,
) -> Result<()> {
    if deferred_evidence.is_empty() {
        return Ok(());
    }
    let ws_post = Workspace::load(root).ok();
    let eval_post = ws_post.as_ref().map(evaluate_workspace);

    for (path, kind) in deferred_evidence {
        let base_txt = git_show_opt(root, &format!("{merge_base}:{path}")).await;
        let ours_txt = git_show_opt(root, &format!("HEAD:{path}")).await;
        let theirs_txt = git_show_opt(root, &format!("{target_ref}:{path}")).await;
        let full = safe_join(root, path)?;

        fn parse_opt_json<T: serde::de::DeserializeOwned>(
            raw: &Option<String>,
            stage: &str,
            path: &str,
        ) -> std::result::Result<Option<T>, String> {
            match raw.as_deref() {
                None => Ok(None),
                Some(s) => serde_json::from_str::<T>(s)
                    .map(Some)
                    .map_err(|e| format!("unparseable {stage} JSON in `{path}`: {e}")),
            }
        }

        match kind {
            StructuredFileKind::CardEvidenceJson => {
                let (b, o, t) = match (
                    parse_opt_json::<EvidenceFile>(&base_txt, "base", path),
                    parse_opt_json::<EvidenceFile>(&ours_txt, "ours", path),
                    parse_opt_json::<EvidenceFile>(&theirs_txt, "theirs", path),
                ) {
                    (Ok(b), Ok(o), Ok(t)) => (b, o, t),
                    (rb, ro, rt) => {
                        let reasons: Vec<String> = [rb.err(), ro.err(), rt.err()]
                            .into_iter()
                            .flatten()
                            .collect();
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                        continue;
                    }
                };

                let (cur_merkle, cur_legacy, cur_checks, cur_kind) =
                    extract_card_hashes_for_evidence(path, ws_post.as_ref(), eval_post.as_ref());
                match merge_evidence_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_merkle.as_deref(),
                    cur_legacy.as_deref(),
                    &cur_checks,
                    cur_kind,
                ) {
                    MergeOutcome::Clean(merged) => {
                        let body = serde_json::to_string_pretty(&merged)? + "\n";
                        atomic_write_bytes(&full, body.as_bytes())?;
                        run_git_ok(root, &["add", "--", path], None).await?;
                        auto_resolved.push(path.clone());
                    }
                    MergeOutcome::Deleted => {
                        let _ = fs::remove_file(&full);
                        run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", path], None)
                            .await?;
                        auto_resolved.push(format!("{path} (deleted)"));
                    }
                    MergeOutcome::Conflict { reasons } => {
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                    }
                }
            }
            StructuredFileKind::ManuscriptReceiptJson => {
                let (b, o, t) = match (
                    parse_opt_json::<ManuscriptVerifyReceipt>(&base_txt, "base", path),
                    parse_opt_json::<ManuscriptVerifyReceipt>(&ours_txt, "ours", path),
                    parse_opt_json::<ManuscriptVerifyReceipt>(&theirs_txt, "theirs", path),
                ) {
                    (Ok(b), Ok(o), Ok(t)) => (b, o, t),
                    (rb, ro, rt) => {
                        let reasons: Vec<String> = [rb.err(), ro.err(), rt.err()]
                            .into_iter()
                            .flatten()
                            .collect();
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                        continue;
                    }
                };

                let rel_ms = o
                    .as_ref()
                    .or(t.as_ref())
                    .or(b.as_ref())
                    .map(|r| r.rel_path.as_str());
                let thread_slug = path.strip_prefix(".evidence/").and_then(|r| {
                    let mut it = r.split('/');
                    match it.next() {
                        Some("_manuscripts") => it.next(),
                        other => other,
                    }
                });
                let cur_file_hash = match (thread_slug, rel_ms) {
                    (Some(ts), Some(rel)) => safe_join(&root.join("threads").join(ts), rel)
                        .ok()
                        .and_then(|p| sha256_file(&p)),
                    _ => None,
                };
                match merge_manuscript_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_file_hash.as_deref(),
                ) {
                    MergeOutcome::Clean(merged) => {
                        let body = serde_json::to_string_pretty(&merged)? + "\n";
                        atomic_write_bytes(&full, body.as_bytes())?;
                        run_git_ok(root, &["add", "--", path], None).await?;
                        auto_resolved.push(path.clone());
                    }
                    MergeOutcome::Deleted => {
                        let _ = fs::remove_file(&full);
                        run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", path], None)
                            .await?;
                        auto_resolved.push(format!("{path} (deleted)"));
                    }
                    MergeOutcome::Conflict { reasons } => {
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                    }
                }
            }
            StructuredFileKind::ExcerptReceiptJson => {
                let (b, o, t) = match (
                    parse_opt_json::<ExcerptVerifyReceipt>(&base_txt, "base", path),
                    parse_opt_json::<ExcerptVerifyReceipt>(&ours_txt, "ours", path),
                    parse_opt_json::<ExcerptVerifyReceipt>(&theirs_txt, "theirs", path),
                ) {
                    (Ok(b), Ok(o), Ok(t)) => (b, o, t),
                    (rb, ro, rt) => {
                        let reasons: Vec<String> = [rb.err(), ro.err(), rt.err()]
                            .into_iter()
                            .flatten()
                            .collect();
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                        continue;
                    }
                };
                let cur_body_hash = path
                    .strip_prefix(".evidence/_excerpts/")
                    .and_then(|rest| rest.split_once('/'))
                    .and_then(|(sid, fname)| {
                        let slug = fname.strip_suffix(".json")?;
                        let ex = ws_post.as_ref()?.library.excerpts.get(sid)?.get(slug)?;
                        Some(excerpt_body_hash(&ex.verbatim_body))
                    });
                match merge_excerpt_receipt_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_body_hash.as_deref(),
                ) {
                    MergeOutcome::Clean(merged) => {
                        let body = serde_json::to_string_pretty(&merged)? + "\n";
                        atomic_write_bytes(&full, body.as_bytes())?;
                        run_git_ok(root, &["add", "--", path], None).await?;
                        auto_resolved.push(path.clone());
                    }
                    MergeOutcome::Deleted => {
                        let _ = fs::remove_file(&full);
                        run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", path], None)
                            .await?;
                        auto_resolved.push(format!("{path} (deleted)"));
                    }
                    MergeOutcome::Conflict { reasons } => {
                        remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                    }
                }
            }
            StructuredFileKind::ConventionsToml
            | StructuredFileKind::SourcesToml
            | StructuredFileKind::RoutesToml => {}
        }
    }
    Ok(())
}

fn extract_card_hashes_for_evidence(
    ev_path: &str,
    ws: Option<&Workspace>,
    eval: Option<&WorkspaceEvaluation>,
) -> (
    Option<String>,
    Option<String>,
    BTreeMap<String, String>,
    Option<crate::model::CardKind>,
) {
    let Some(rest) = ev_path.strip_prefix(".evidence/") else {
        return (None, None, BTreeMap::new(), None);
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 2
        || !Path::new(parts[1])
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        return (None, None, BTreeMap::new(), None);
    }
    let thread = parts[0];
    let card = parts[1].trim_end_matches(".json");
    let st_opt = eval.and_then(|e| e.card(thread, card));
    let merkle = st_opt.map(|st| st.merkle_hash.clone());
    let legacy = st_opt.and_then(|st| st.legacy_merkle_hash.clone());
    let (checks, card_kind) = ws
        .and_then(|w| {
            let td = w.threads.get(thread)?;
            let doc = td.claims.get(card)?;
            Some((
                current_check_file_hashes(td, doc),
                Some(doc.frontmatter.kind),
            ))
        })
        .unwrap_or_else(|| (BTreeMap::new(), None));
    (merkle, legacy, checks, card_kind)
}

async fn hydrate_new_sources_readonly(root: &Path, changelog: &mut SyncChangelog) {
    let lib = load_library(root);
    for (slug, src) in &lib.index.sources {
        let missing_pdf = src.expects_pdf_blob()
            && crate::library::resolve_local_pdf_blob(root, slug, src).is_err();
        let missing_tex = src
            .tex_dir
            .as_ref()
            .is_some_and(|d| !root.join("library").join(d).is_dir());
        if !missing_pdf && !missing_tex {
            continue;
        }
        if let Some(ref aid) = src.arxiv_id {
            match hydrate_arxiv_source(root, slug, src).await {
                Ok(()) => changelog
                    .hydrated_sources
                    .push(format!("{slug} (arXiv:{aid})")),
                Err(e) => changelog
                    .hydrate_warnings
                    .push(format!("could not fetch `{slug}` (arXiv:{aid}): {e}")),
            }
        } else if let Some(url) = src.downloadable_pdf_url() {
            match hydrate_url_pdf(root, slug, src).await {
                Ok(warn) => {
                    changelog.hydrated_sources.push(format!("{slug} ({url})"));
                    if let Some(w) = warn {
                        changelog.hydrate_warnings.push(w);
                    }
                }
                Err(e) => changelog
                    .hydrate_warnings
                    .push(format!("could not fetch `{slug}` ({url}): {e}")),
            }
        } else if missing_pdf {
            let sha_short = src
                .sha256
                .as_deref()
                .map_or("unknown", |h| &h[..12.min(h.len())]);
            changelog
                .missing_local_pdfs
                .push(format!("{slug} (sha256 {sha_short}) — {}", src.citation));
        }
    }
}

async fn verify_git_prereqs(root: &Path) -> Result<(String, String)> {
    let in_git = run_git_raw(root, &["rev-parse", "--is-inside-work-tree"], None).await?;
    if !in_git.success() || in_git.stdout.trim() != "true" {
        bail!("not a Git repository (run `git init -b main` and add an `origin` remote first)");
    }
    if let Some(dirs) = crate::git::resolve_git_dirs(root)
        && let Some(op) = crate::git::detect_in_progress_git_op(&dirs.git_dir)
        && op != "merge"
    {
        bail!(
            "cannot sync while a Git `{op}` is in progress — finish or abort the `{op}` before syncing"
        );
    }
    let remote = run_git_raw(root, &["remote", "get-url", "origin"], None).await?;
    if !remote.success() || remote.stdout.trim().is_empty() {
        bail!("no `origin` remote configured (run `git remote add origin <repo-url>` first)");
    }
    let name = run_git_raw(root, &["config", "user.name"], None).await?;
    let email = run_git_raw(root, &["config", "user.email"], None).await?;
    if !name.success()
        || name.stdout.trim().is_empty()
        || !email.success()
        || email.stdout.trim().is_empty()
    {
        bail!(
            "Git author identity is not configured. Run:\n  git config --global user.name \"Your Name\"\n  git config --global user.email \"you@example.com\""
        );
    }
    let branch_out = run_git_raw(root, &["symbolic-ref", "--short", "HEAD"], None).await?;
    if !branch_out.success() || branch_out.stdout.trim().is_empty() {
        bail!("HEAD is detached — switch to a branch (e.g. `git checkout main`) before syncing");
    }
    let branch = branch_out.stdout.trim().to_string();
    let default_branch = detect_default_branch(root, &branch).await;
    Ok((branch, default_branch))
}

fn format_merge_commit_message(
    target_label: &str,
    branch: &str,
    override_cards: &[String],
) -> String {
    if override_cards.is_empty() {
        format!("sync: merge {target_label} into {branch}")
    } else {
        format!(
            "sync: merge {target_label} into {branch}\n\nOverride: --allow-broken-lock acknowledged for: {}",
            override_cards.join(", ")
        )
    }
}

async fn build_merge_targets(
    root: &Path,
    branch: &str,
    default_branch: &str,
    pull_default_into_branch: bool,
) -> Vec<String> {
    let mut merge_targets = Vec::new();
    if ref_exists(root, &format!("refs/remotes/origin/{branch}")).await {
        merge_targets.push(format!("origin/{branch}"));
    }
    if branch != default_branch
        && pull_default_into_branch
        && ref_exists(root, &format!("refs/remotes/origin/{default_branch}")).await
    {
        merge_targets.push(format!("origin/{default_branch}"));
    }
    merge_targets
}

async fn collect_remote_broken_locks(
    root: &Path,
    default_branch: &str,
    merge_targets: &[String],
) -> BTreeSet<String> {
    let mut broken = BTreeSet::new();
    for target in merge_targets {
        broken.extend(broken_locks_in_ref(root, target).await);
    }
    if merge_targets.is_empty() {
        let default_remote_ref = format!("refs/remotes/origin/{default_branch}");
        if ref_exists(root, &default_remote_ref).await {
            broken.extend(broken_locks_in_ref(root, &format!("origin/{default_branch}")).await);
        }
    }
    broken
}

struct MergePushContext<'a> {
    root: &'a Path,
    branch: &'a str,
    default_branch: &'a str,
    opts: &'a SyncOptions,
    pull_default_into_branch: bool,
    allow_broken_lock: bool,
    pre_sync_head: Option<String>,
    created_auto_commit: bool,
    auto_commit_sha: Option<String>,
    skipped_files: Vec<(String, String)>,
    evidence_lock: Option<&'a tokio::sync::Mutex<()>>,
}

enum MergePushResult {
    Done {
        pushed: bool,
        last_merge_msg: Option<String>,
    },
    Paused(SyncOutcome),
}

async fn merge_targets_and_push(
    ctx: &MergePushContext<'_>,
    initial_targets: Vec<String>,
    remote_broken: &mut BTreeSet<String>,
    auto_resolved: &mut Vec<String>,
) -> Result<MergePushResult> {
    let mut pushed = false;
    let mut last_merge_msg = None;

    for attempt in 0..2 {
        let merge_targets = if attempt == 0 {
            initial_targets.clone()
        } else {
            run_git_ok(
                ctx.root,
                &["fetch", "origin", "--prune"],
                Some(GIT_NET_TIMEOUT_SECS),
            )
            .await?;
            let refreshed = build_merge_targets(
                ctx.root,
                ctx.branch,
                ctx.default_branch,
                ctx.pull_default_into_branch,
            )
            .await;
            remote_broken.extend(
                collect_remote_broken_locks(ctx.root, ctx.default_branch, &refreshed).await,
            );
            refreshed
        };

        let ev_guard_merge = match ctx.evidence_lock {
            Some(m) => Some(m.lock().await),
            None => None,
        };
        for (idx, target_ref) in merge_targets.iter().enumerate() {
            let remaining_targets = merge_targets[idx + 1..].to_vec();
            let (created_merge_head, conflicts) =
                merge_target_ref(ctx.root, target_ref, auto_resolved).await?;
            if !conflicts.is_empty() {
                let mut paused_hashes = BTreeMap::new();
                for c in &conflicts {
                    paused_hashes.insert(
                        c.path.clone(),
                        disk_state_fingerprint(&ctx.root.join(&c.path)),
                    );
                }
                save_sync_state(
                    ctx.root,
                    &SyncState {
                        branch: ctx.branch.to_string(),
                        default_branch: ctx.default_branch.to_string(),
                        pre_sync_head: ctx.pre_sync_head.clone(),
                        created_auto_commit: ctx.created_auto_commit,
                        auto_commit_sha: ctx.auto_commit_sha.clone(),
                        target_ref: target_ref.clone(),
                        allow_broken_lock: ctx.allow_broken_lock,
                        conflicts: conflicts.clone(),
                        paused_hashes,
                        resolved_evidence: BTreeSet::new(),
                        managed_by_sync: true,
                        remaining_targets,
                        pull_default_into_branch: ctx.pull_default_into_branch,
                    },
                )?;
                return Ok(MergePushResult::Paused(SyncOutcome::Conflicts {
                    branch: ctx.branch.to_string(),
                    auto_resolved: auto_resolved.clone(),
                    conflicts,
                    skipped_files: ctx.skipped_files.clone(),
                }));
            }
            if created_merge_head && crate::git::is_git_merge_in_progress(ctx.root) {
                // Full post-merge structural check BEFORE finalizing the merge commit!
                let (post_errs, post_override_cards) =
                    check_structural_gate(ctx.root, remote_broken, ctx.allow_broken_lock);
                if !post_errs.is_empty() {
                    // Leave MERGE_HEAD paused cleanly with actionable state so the user can fix or --abort.
                    let synth_conflicts: Vec<SyncConflict> = post_errs
                        .iter()
                        .map(|e| SyncConflict {
                            path: "(post-merge check)".into(),
                            reason: e.clone(),
                            has_ours: false,
                            has_theirs: false,
                        })
                        .collect();
                    save_sync_state(
                        ctx.root,
                        &SyncState {
                            branch: ctx.branch.to_string(),
                            default_branch: ctx.default_branch.to_string(),
                            pre_sync_head: ctx.pre_sync_head.clone(),
                            created_auto_commit: ctx.created_auto_commit,
                            auto_commit_sha: ctx.auto_commit_sha.clone(),
                            target_ref: target_ref.clone(),
                            allow_broken_lock: ctx.allow_broken_lock,
                            conflicts: synth_conflicts.clone(),
                            paused_hashes: BTreeMap::new(),
                            resolved_evidence: BTreeSet::new(),
                            managed_by_sync: true,
                            remaining_targets,
                            pull_default_into_branch: ctx.pull_default_into_branch,
                        },
                    )?;
                    return Ok(MergePushResult::Paused(SyncOutcome::Conflicts {
                        branch: ctx.branch.to_string(),
                        auto_resolved: auto_resolved.clone(),
                        conflicts: synth_conflicts,
                        skipped_files: ctx.skipped_files.clone(),
                    }));
                }
                let merge_msg =
                    format_merge_commit_message(target_ref, ctx.branch, &post_override_cards);
                run_git_ok(ctx.root, &["commit", "-m", &merge_msg], None).await?;
                last_merge_msg = Some(merge_msg);
            }
        }
        drop(ev_guard_merge);

        if ctx.opts.pull_only {
            break;
        }

        let push_out = run_git_raw(
            ctx.root,
            &["push", "-u", "origin", ctx.branch],
            Some(GIT_NET_TIMEOUT_SECS),
        )
        .await?;
        if push_out.success() {
            pushed = true;
            break;
        }
        let err_lower = push_out.stderr.to_ascii_lowercase();
        let is_race = err_lower.contains("non-fast-forward")
            || err_lower.contains("fetch first")
            || err_lower.contains("rejected");
        if attempt == 0 && is_race {
            continue;
        }
        bail!(
            "git push origin {} failed: {}",
            ctx.branch,
            redact_url_credentials(push_out.stderr.trim())
        );
    }

    Ok(MergePushResult::Done {
        pushed,
        last_merge_msg,
    })
}

struct ResumeConflictScan {
    still_conflicted: Vec<SyncConflict>,
    ready_to_stage: Vec<String>,
    deferred_evidence: Vec<(String, StructuredFileKind)>,
    resolved_evidence: BTreeSet<String>,
}

fn collect_resume_conflicts(
    root: &Path,
    saved: Option<&SyncState>,
    unmerged: &BTreeMap<String, (bool, bool, bool)>,
) -> ResumeConflictScan {
    let mut still_conflicted = Vec::new();
    let mut ready_to_stage = Vec::new();
    let mut deferred_evidence = Vec::new();
    let mut resolved_evidence: BTreeSet<String> = saved
        .map(|s| s.resolved_evidence.clone())
        .unwrap_or_default();

    for (path, (_, has_ours, has_theirs)) in unmerged {
        let full = root.join(path);
        if let Some(kind) = classify_structured_path_in_repo(root, path)
            && is_evidence_structured_kind(kind)
        {
            if let Some(paused_h) = saved.and_then(|s| s.paused_hashes.get(path)) {
                let cur_fp = disk_state_fingerprint(&full);
                if cur_fp != *paused_h {
                    if !full.exists() {
                        ready_to_stage.push(path.clone());
                        resolved_evidence.insert(path.clone());
                    } else if let Ok(txt) = fs::read_to_string(&full)
                        && !has_conflict_markers(&txt)
                        && is_valid_structured_json(kind, &txt)
                    {
                        ready_to_stage.push(path.clone());
                        resolved_evidence.insert(path.clone());
                    } else {
                        still_conflicted.push(SyncConflict {
                            path: path.clone(),
                            reason: "edited evidence JSON still fails to parse cleanly".into(),
                            has_ours: *has_ours,
                            has_theirs: *has_theirs,
                        });
                    }
                    continue;
                }
            }
            if !resolved_evidence.contains(path) {
                deferred_evidence.push((path.clone(), kind));
            }
            continue;
        }
        // Delete/modify (`DU`/`UD`) and delete/delete (`DD`) conflicts contain no `<<<<<<<`
        // markers on disk; keep paused until explicitly resolved (`--resolve` or `git add/rm`).
        if !(*has_ours && *has_theirs) {
            still_conflicted.push(SyncConflict {
                path: path.clone(),
                reason: "delete/modify conflict — resolve with Keep mine or Keep theirs".into(),
                has_ours: *has_ours,
                has_theirs: *has_theirs,
            });
            continue;
        }
        if full.is_file() {
            match fs::read(&full) {
                Ok(bytes) => {
                    let is_binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
                    if is_binary {
                        let cur_fp = disk_state_fingerprint(&full);
                        let changed = saved
                            .and_then(|s| s.paused_hashes.get(path))
                            .is_some_and(|h| h != &cur_fp);
                        if changed {
                            ready_to_stage.push(path.clone());
                        } else {
                            still_conflicted.push(SyncConflict {
                                path: path.clone(),
                                reason: "binary conflict — resolve with Keep mine or Keep theirs"
                                    .into(),
                                has_ours: *has_ours,
                                has_theirs: *has_theirs,
                            });
                        }
                    } else if let Ok(txt) = std::str::from_utf8(&bytes)
                        && has_conflict_markers(txt)
                    {
                        still_conflicted.push(SyncConflict {
                            path: path.clone(),
                            reason: "still contains unresolved `<<<<<<<` conflict markers".into(),
                            has_ours: *has_ours,
                            has_theirs: *has_theirs,
                        });
                    } else {
                        ready_to_stage.push(path.clone());
                    }
                }
                Err(_) => {
                    still_conflicted.push(SyncConflict {
                        path: path.clone(),
                        reason: "unreadable conflicted file on disk".into(),
                        has_ours: *has_ours,
                        has_theirs: *has_theirs,
                    });
                }
            }
        } else {
            still_conflicted.push(SyncConflict {
                path: path.clone(),
                reason: "conflicted file missing on disk — resolve with Keep mine or Keep theirs"
                    .into(),
                has_ours: *has_ours,
                has_theirs: *has_theirs,
            });
        }
    }

    // Also re-check stage-0 semantic conflicts recorded in `saved.conflicts` (e.g.
    // `library/index.toml`, `conventions.toml`, `routes.toml`, `.evidence/*` merged cleanly
    // by Git textually before semantic merge rejected them) so blind resume never commits
    // unresolved conflicts.
    if let Some(st) = saved {
        for sc in &st.conflicts {
            if sc.path == "(post-merge check)" || unmerged.contains_key(&sc.path) {
                continue;
            }
            let full = root.join(&sc.path);
            if let Some(kind) = classify_structured_path_in_repo(root, &sc.path)
                && is_evidence_structured_kind(kind)
            {
                if resolved_evidence.contains(&sc.path) {
                    continue;
                }
                if let Some(paused_h) = st.paused_hashes.get(&sc.path) {
                    let cur_fp = disk_state_fingerprint(&full);
                    if cur_fp != *paused_h {
                        if !full.exists() {
                            ready_to_stage.push(sc.path.clone());
                            resolved_evidence.insert(sc.path.clone());
                        } else if let Ok(txt) = fs::read_to_string(&full)
                            && !has_conflict_markers(&txt)
                            && is_valid_structured_json(kind, &txt)
                        {
                            ready_to_stage.push(sc.path.clone());
                            resolved_evidence.insert(sc.path.clone());
                        } else {
                            still_conflicted.push(SyncConflict {
                                path: sc.path.clone(),
                                reason: "edited evidence JSON still fails to parse cleanly".into(),
                                has_ours: sc.has_ours,
                                has_theirs: sc.has_theirs,
                            });
                        }
                        continue;
                    }
                }
                if !deferred_evidence.iter().any(|(p, _)| p == &sc.path) {
                    deferred_evidence.push((sc.path.clone(), kind));
                }
                continue;
            }
            let cur_fp = disk_state_fingerprint(&full);
            let unchanged = match st.paused_hashes.get(&sc.path) {
                Some(paused_h) => cur_fp == *paused_h,
                None => true,
            };
            if full.is_file()
                && let Ok(txt) = fs::read_to_string(&full)
            {
                if has_conflict_markers(&txt) {
                    still_conflicted.push(SyncConflict {
                        path: sc.path.clone(),
                        reason: "still contains unresolved `<<<<<<<` conflict markers".into(),
                        has_ours: sc.has_ours,
                        has_theirs: sc.has_theirs,
                    });
                    continue;
                }
                if unchanged {
                    still_conflicted.push(sc.clone());
                    continue;
                }
                if Path::new(&sc.path)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
                    && toml::from_str::<toml::Value>(&txt).is_err()
                {
                    still_conflicted.push(SyncConflict {
                        path: sc.path.clone(),
                        reason: "edited TOML still fails to parse cleanly".into(),
                        has_ours: sc.has_ours,
                        has_theirs: sc.has_theirs,
                    });
                    continue;
                }
                ready_to_stage.push(sc.path.clone());
            } else if unchanged {
                still_conflicted.push(sc.clone());
            } else {
                ready_to_stage.push(sc.path.clone());
            }
        }
    }

    ResumeConflictScan {
        still_conflicted,
        ready_to_stage,
        deferred_evidence,
        resolved_evidence,
    }
}

async fn resume_sync_merge(
    root: &Path,
    branch: String,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    let mut auto_resolved: Vec<String> = Vec::new();
    let warnings: Vec<String> = Vec::new();
    let ev_guard = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    let saved = load_sync_state(root);
    let unmerged = unmerged_paths_with_stages(root).await?;
    let ResumeConflictScan {
        still_conflicted,
        ready_to_stage,
        mut deferred_evidence,
        resolved_evidence,
    } = collect_resume_conflicts(root, saved.as_ref(), &unmerged);

    if !still_conflicted.is_empty() {
        if let Some(mut st) = saved.clone() {
            st.conflicts = still_conflicted.clone();
            st.resolved_evidence = resolved_evidence;
            for c in &still_conflicted {
                st.paused_hashes
                    .entry(c.path.clone())
                    .or_insert_with(|| disk_state_fingerprint(&root.join(&c.path)));
            }
            let _ = save_sync_state(root, &st);
        }
        return Ok(SyncOutcome::Conflicts {
            branch,
            auto_resolved,
            conflicts: still_conflicted,
            skipped_files: Vec::new(),
        });
    }
    for p in &ready_to_stage {
        let full = root.join(p);
        if full.exists() {
            run_git_ok(root, &["add", "--", p], None).await?;
        } else {
            run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", p], None).await?;
        }
    }

    // Include any `.evidence/` or receipt files modified on BOTH sides (even if Git's
    // textual 3-way merge succeeded without conflict markers before pausing on a card
    // conflict) unless the user already resolved them explicitly.
    let mb = run_git_raw(root, &["merge-base", "HEAD", "MERGE_HEAD"], None)
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .unwrap_or_else(|| "HEAD".into());
    if mb != "HEAD"
        && let (Ok(ours_diff), Ok(theirs_diff)) = (
            run_git_ok(root, &["diff", "--name-only", &format!("{mb}..HEAD")], None).await,
            run_git_ok(
                root,
                &["diff", "--name-only", &format!("{mb}..MERGE_HEAD")],
                None,
            )
            .await,
        )
    {
        let ours_set: BTreeSet<&str> = ours_diff.lines().collect();
        for p in theirs_diff.lines() {
            if !ours_set.contains(p) || resolved_evidence.contains(p) {
                continue;
            }
            if let Some(kind) = classify_structured_path_in_repo(root, p)
                && is_evidence_structured_kind(kind)
                && !deferred_evidence.iter().any(|(existing, _)| existing == p)
            {
                deferred_evidence.push((p.to_string(), kind));
            }
        }
    }

    // Now resolve any deferred `.evidence/` files using the freshly reconciled card hashes
    // and the immutable `MERGE_HEAD` commit (never a potentially stale `saved.target_ref`).
    if !deferred_evidence.is_empty() {
        let mut ev_conflicts = Vec::new();
        resolve_deferred_evidence(
            root,
            &mb,
            "MERGE_HEAD",
            &deferred_evidence,
            &mut auto_resolved,
            &mut ev_conflicts,
        )
        .await?;
        if !ev_conflicts.is_empty() {
            let mut paused_hashes = saved
                .as_ref()
                .map(|s| s.paused_hashes.clone())
                .unwrap_or_default();
            for c in &ev_conflicts {
                paused_hashes.insert(c.path.clone(), disk_state_fingerprint(&root.join(&c.path)));
            }
            let next_state = if let Some(mut st) = saved.clone() {
                st.conflicts = ev_conflicts.clone();
                st.paused_hashes = paused_hashes;
                st.resolved_evidence = resolved_evidence;
                st
            } else {
                let default_branch = detect_default_branch(root, &branch).await;
                SyncState {
                    branch: branch.clone(),
                    default_branch,
                    pre_sync_head: None,
                    created_auto_commit: false,
                    auto_commit_sha: None,
                    target_ref: "MERGE_HEAD".into(),
                    allow_broken_lock: opts.allow_broken_lock,
                    conflicts: ev_conflicts.clone(),
                    paused_hashes,
                    resolved_evidence,
                    managed_by_sync: false,
                    remaining_targets: Vec::new(),
                    pull_default_into_branch: opts.pull_default_into_branch,
                }
            };
            save_sync_state(root, &next_state)?;
            return Ok(SyncOutcome::Conflicts {
                branch,
                auto_resolved,
                conflicts: ev_conflicts,
                skipped_files: Vec::new(),
            });
        }
    }

    // Stage any allowlisted working-tree repairs made while paused (e.g. fixing a
    // `(post-merge check)` structural failure) and refuse locally pre-staged secrets.
    stage_unstaged_allowlisted_repairs(root).await?;
    let wt_resume = scan_working_tree(root).await?;
    ensure_no_local_staged_blocked_during_merge(root, &wt_resume).await?;

    let mut remote_broken = broken_locks_in_ref(root, "MERGE_HEAD").await;
    let allow_override =
        opts.allow_broken_lock || saved.as_ref().is_some_and(|s| s.allow_broken_lock);
    let (hard_errs, override_cards) = check_structural_gate(root, &remote_broken, allow_override);
    if !hard_errs.is_empty() {
        bail!(
            "resolved files still have structural errors:\n  - {}",
            hard_errs.join("\n  - ")
        );
    }

    let target_label = saved
        .as_ref()
        .map(|s| s.target_ref.clone())
        .unwrap_or_else(|| "remote".into());
    let merge_msg = format_merge_commit_message(&target_label, &branch, &override_cards);
    run_git_ok(root, &["commit", "-m", &merge_msg], None).await?;
    clear_sync_state(root);
    drop(ev_guard);

    let default_branch = match saved
        .as_ref()
        .map(|s| s.default_branch.clone())
        .filter(|s| !s.is_empty())
    {
        Some(db) => db,
        None => detect_default_branch(root, &branch).await,
    };
    let effective_pull_default =
        opts.pull_default_into_branch || saved.as_ref().is_some_and(|s| s.pull_default_into_branch);
    let remaining_targets = saved
        .as_ref()
        .map(|s| s.remaining_targets.clone())
        .unwrap_or_default();
    if !remaining_targets.is_empty() {
        remote_broken
            .extend(collect_remote_broken_locks(root, &default_branch, &remaining_targets).await);
    }

    let ctx = MergePushContext {
        root,
        branch: &branch,
        default_branch: &default_branch,
        opts,
        pull_default_into_branch: effective_pull_default,
        allow_broken_lock: allow_override,
        pre_sync_head: head_sha(root).await,
        created_auto_commit: false,
        auto_commit_sha: None,
        skipped_files: Vec::new(),
        evidence_lock,
    };
    let (pushed, last_merge_msg) = match merge_targets_and_push(
        &ctx,
        remaining_targets,
        &mut remote_broken,
        &mut auto_resolved,
    )
    .await?
    {
        MergePushResult::Paused(outcome) => return Ok(outcome),
        MergePushResult::Done {
            pushed,
            last_merge_msg,
        } => (pushed, last_merge_msg),
    };
    clear_sync_state(root);

    let mut changelog = SyncChangelog::default();
    if !opts.skip_source_fetch {
        hydrate_new_sources_readonly(root, &mut changelog).await;
    }
    Ok(SyncOutcome::Synced {
        branch,
        committed_message: last_merge_msg.or(Some(merge_msg)),
        pushed,
        auto_resolved,
        skipped_files: Vec::new(),
        warnings,
        changelog: Box::new(changelog),
    })
}

async fn run_fresh_sync(
    root: &Path,
    branch: String,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    let mut auto_resolved: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 2a. Fetch FIRST before creating any auto-commit so offline/auth errors leave local state untouched!
    let fetch_out = run_git_raw(
        root,
        &["fetch", "origin", "--prune"],
        Some(GIT_NET_TIMEOUT_SECS),
    )
    .await?;
    if !fetch_out.success() {
        let err = redact_url_credentials(fetch_out.stderr.trim());
        bail!(
            "could not reach `origin` ({err}). Local edits were left untouched on disk — check your network or run `gh auth login` / load your SSH key, then retry `autocrank sync`"
        );
    }
    let default_branch = detect_default_branch(root, &branch).await;

    // 2b. Compute ordered merge targets and union remote broken locks across ALL targets so
    // pre-existing remote locks (on either `origin/<branch>` or `origin/<default_branch>`) never
    // virally block unrelated threads.
    let initial_targets = build_merge_targets(
        root,
        &branch,
        &default_branch,
        opts.pull_default_into_branch,
    )
    .await;
    let mut remote_broken =
        collect_remote_broken_locks(root, &default_branch, &initial_targets).await;

    // 2c. Preflight structural check on current working tree BEFORE auto-committing.
    let ev_guard_pre = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    let (hard_errs, local_broken_override_cards) =
        check_structural_gate(root, &remote_broken, opts.allow_broken_lock);
    if !hard_errs.is_empty() {
        bail!(
            "cannot sync due to structural workspace error(s):\n  - {}",
            hard_errs.join("\n  - ")
        );
    }
    let ws_before = Workspace::load(root)?;
    let eval_before = evaluate_workspace(&ws_before);
    let snap_before = snapshot_workspace(&ws_before, &eval_before);

    // 2d. Auto-stage & auto-commit allowlisted local workspace changes.
    let pre_sync_head = head_sha(root).await;
    let wt = scan_working_tree(root).await?;
    ensure_no_staged_blocked(&wt)?;
    if !wt.skipped_tracked.is_empty() {
        let details: Vec<String> = wt
            .skipped_tracked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        bail!(
            "cannot sync with uncommitted edits to tracked excluded file(s): {}. Commit, stash, or revert them manually before running `autocrank sync`.",
            details.join(", ")
        );
    }
    let skipped_files = wt.skipped.clone();
    let mut committed_message = None;
    let mut created_auto_commit = false;
    let mut auto_commit_sha = None;

    if !wt.stage_add.is_empty() || !wt.stage_rm.is_empty() {
        if !wt.stage_add.is_empty() {
            let mut args = vec!["add", "--"];
            args.extend(wt.stage_add.iter().map(String::as_str));
            run_git_ok(root, &args, None).await?;
        }
        if !wt.stage_rm.is_empty() {
            let mut args = vec!["rm", "-f", "--ignore-unmatch", "--"];
            args.extend(wt.stage_rm.iter().map(String::as_str));
            run_git_ok(root, &args, None).await?;
        }
        let msg = generate_math_commit_message(&wt, &local_broken_override_cards);
        // Only commit if something is actually staged (handles chmod/mtime no-ops).
        let diff_staged = run_git_raw(root, &["diff", "--cached", "--quiet"], None).await?;
        if !diff_staged.success() {
            run_git_ok(root, &["commit", "-m", &msg], None).await?;
            committed_message = Some(msg);
            created_auto_commit = true;
            auto_commit_sha = head_sha(root).await;
        }
    }

    if head_sha(root).await.is_none() {
        bail!("repository has no commits yet and no workspace changes to commit");
    }
    drop(ev_guard_pre);

    // 2e. Merge remote updates + push (retry once on push race).
    let ctx = MergePushContext {
        root,
        branch: &branch,
        default_branch: &default_branch,
        opts,
        pull_default_into_branch: opts.pull_default_into_branch,
        allow_broken_lock: opts.allow_broken_lock,
        pre_sync_head,
        created_auto_commit,
        auto_commit_sha,
        skipped_files: skipped_files.clone(),
        evidence_lock,
    };
    let pushed = match merge_targets_and_push(
        &ctx,
        initial_targets,
        &mut remote_broken,
        &mut auto_resolved,
    )
    .await?
    {
        MergePushResult::Paused(outcome) => return Ok(outcome),
        MergePushResult::Done { pushed, .. } => pushed,
    };

    clear_sync_state(root);

    // 2f. Read-only source hydration (never mutates library/index.toml) + math changelog.
    let ws_after = Workspace::load(root)?;
    let eval_after = evaluate_workspace(&ws_after);
    for bl in collect_broken_locks(&eval_after) {
        if remote_broken.contains(&bl) {
            warnings.push(format!(
                "pre-existing remote broken statement lock on `{bl}` (not blocking your sync)"
            ));
        }
    }
    let snap_after = snapshot_workspace(&ws_after, &eval_after);
    let mut changelog = diff_snapshots(&snap_before, &snap_after);
    if !opts.skip_source_fetch {
        hydrate_new_sources_readonly(root, &mut changelog).await;
    }

    Ok(SyncOutcome::Synced {
        branch,
        committed_message,
        pushed,
        auto_resolved,
        skipped_files,
        warnings,
        changelog: Box::new(changelog),
    })
}

/// Execute `autocrank sync`: safe fetch-first, allowlist auto-commit, structured 3-way TOML/evidence
/// merging, structural gate with scoped `--allow-broken-lock`, push (with 1 race retry), read-only
/// source hydration, and a mathematician's changelog.
pub async fn run_sync(root: &Path, opts: &SyncOptions) -> Result<SyncOutcome> {
    run_sync_with_lock(root, opts, None).await
}

/// Like `run_sync`, acquiring `evidence_lock` strictly around local working-tree, merge, and
/// `.evidence/` mutation phases (never across network `git fetch`, `git push`, or source downloads).
pub async fn run_sync_with_lock(
    root: &Path,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank sync` inside an automated cook/swarm worker (`{}=1`): workers must not commit, merge, or push remote sync state",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    let (branch, _) = verify_git_prereqs(root).await?;
    if crate::git::is_git_merge_in_progress(root) {
        resume_sync_merge(root, branch, opts, evidence_lock).await
    } else {
        run_fresh_sync(root, branch, opts, evidence_lock).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CardKind, CheckKind, CheckReceipt, RefereeRecord, RefereeVerdict, StatementAction,
        StatementHistoryEntry, VerificationMode,
    };
    use crate::workspace::{
        add_shared_convention, create_card, init_workspace, lock_card_statement,
    };

    async fn git_sync_test_cmd(dir: &Path, args: &[&str]) {
        let out = run_git_ok(dir, args, None).await.unwrap();
        let _ = out;
    }

    async fn setup_pair_clones() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let bare = root.path().join("origin.git");
        let alice = root.path().join("alice");
        let bob = root.path().join("bob");
        fs::create_dir_all(&bare).unwrap();
        git_sync_test_cmd(&bare, &["init", "--bare", "-b", "main"]).await;

        init_workspace(&alice, "team-math", "main", VerificationMode::Informal).unwrap();
        create_card(&alice, "main", "c1", "Base Lemma", CardKind::Claim).unwrap();
        git_sync_test_cmd(&alice, &["init", "-b", "main"]).await;
        git_sync_test_cmd(&alice, &["config", "user.name", "Alice"]).await;
        git_sync_test_cmd(&alice, &["config", "user.email", "alice@example.com"]).await;
        git_sync_test_cmd(&alice, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
        git_sync_test_cmd(&alice, &["add", "."]).await;
        git_sync_test_cmd(&alice, &["commit", "-m", "init"]).await;
        git_sync_test_cmd(&alice, &["push", "-u", "origin", "main"]).await;

        git_sync_test_cmd(
            root.path(),
            &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
        )
        .await;
        git_sync_test_cmd(&bob, &["config", "user.name", "Bob"]).await;
        git_sync_test_cmd(&bob, &["config", "user.email", "bob@example.com"]).await;
        (root, bare, alice, bob)
    }

    #[test]
    fn sync_auto_merges_adjacent_conventions_skips_secrets_and_computes_changelog() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;

            // Alice adds symbol `alpha` and creates card `alice-lem`
            add_shared_convention(&alice, "alpha", "$\\alpha$", "Alice symbol.", None, None)
                .unwrap();
            create_card(&alice, "main", "alice-lem", "Alice Lemma", CardKind::Claim).unwrap();
            // Alice also drops a secret `.env`, an unignored `secret.key`, and a stray PDF — Sync MUST skip all of them!
            fs::write(alice.join(".env"), "OPENAI_API_KEY=sk-secret\n").unwrap();
            fs::write(alice.join("secret.key"), "PRIVATE KEY\n").unwrap();
            fs::write(alice.join("big-book.pdf"), b"%PDF-1.4\nbook\n").unwrap();

            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            };
            let res_a = run_sync(&alice, &opts).await.unwrap();
            let SyncOutcome::Synced {
                pushed,
                skipped_files,
                ..
            } = res_a
            else {
                panic!("expected clean Alice sync");
            };
            assert!(pushed);
            assert!(skipped_files.iter().any(|(p, _)| p == "secret.key"));
            assert!(skipped_files.iter().any(|(p, _)| p == "big-book.pdf"));

            // Bob concurrently adds adjacent symbol `beta` and card `bob-lem`
            add_shared_convention(&bob, "beta", "$\\beta$", "Bob symbol.", None, None).unwrap();
            create_card(&bob, "main", "bob-lem", "Bob Lemma", CardKind::Claim).unwrap();

            let res_b = run_sync(&bob, &opts).await.unwrap();
            let SyncOutcome::Synced {
                pushed,
                auto_resolved,
                changelog,
                ..
            } = res_b
            else {
                panic!("expected clean Bob sync with auto-merged conventions.toml");
            };
            assert!(pushed);
            assert!(auto_resolved.iter().any(|p| p == "conventions.toml"));
            assert!(
                changelog
                    .added_cards
                    .iter()
                    .any(|c| c.starts_with("main/alice-lem"))
            );
            assert!(
                changelog
                    .added_conventions
                    .iter()
                    .any(|c| c == "shared/alpha")
            );

            // Verify both symbols survived cleanly and `.env` was never pushed to origin!
            let ws_b = Workspace::load(&bob).unwrap();
            assert!(ws_b.conventions.symbols.contains_key("alpha"));
            assert!(ws_b.conventions.symbols.contains_key("beta"));
            assert!(!bob.join(".env").exists());
            assert!(!bob.join("secret.key").exists());
            assert!(!bob.join("big-book.pdf").exists());
        });
    }

    #[test]
    fn sync_handles_card_conflict_resolve_and_abort_cleanly() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            };

            // Both rewrite the same proof line in `c1.md`
            let a_c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Write the proof here", "Alice's cohomology proof"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            let b_c1 = bob.join("threads/main/cards/c1.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Bob's spectral sequence proof"),
            )
            .unwrap();

            // 1. Bob hits conflict -> test clean --abort unwinds synthetic auto-commit!
            let res_conflict = run_sync(&bob, &opts).await.unwrap();
            let SyncOutcome::Conflicts { conflicts, .. } = res_conflict else {
                panic!("expected card conflict");
            };
            assert!(
                conflicts
                    .iter()
                    .any(|c| c.path == "threads/main/cards/c1.md")
            );
            assert!(bob.join(".git/MERGE_HEAD").is_file());

            let (ours_v, theirs_v, _) = read_conflict_versions(&bob, "threads/main/cards/c1.md")
                .await
                .unwrap();
            assert!(ours_v.unwrap().contains("Bob's spectral sequence proof"));
            assert!(theirs_v.unwrap().contains("Alice's cohomology proof"));

            // Touch a file during MERGE_HEAD and prove abort_sync STILL succeeds without exit 128!
            fs::write(bob.join("README.md"), "# touched during merge\n").unwrap();
            abort_sync(&bob).await.unwrap();
            assert!(!bob.join(".git/MERGE_HEAD").exists());
            // Bob's local edit to c1.md is preserved cleanly as unstaged work!
            assert!(
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .contains("Bob's spectral sequence proof")
            );

            // 2. Re-run sync, resolve keeping mine, and complete sync!
            let _ = git_sync_test_cmd(&bob, &["checkout", "--", "README.md"]).await;
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Conflicts { .. }
            ));
            resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
                .await
                .unwrap();
            let res_done = run_sync(&bob, &opts).await.unwrap();
            assert!(matches!(res_done, SyncOutcome::Synced { pushed: true, .. }));
            assert!(!bob.join(".git/MERGE_HEAD").exists());
        });
    }

    #[test]
    fn sync_blocks_broken_lock_by_default_and_annotates_override_without_blocking_others() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let base_opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            };

            // Alice locks c1 and pushes
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "main", "c1", false).unwrap();
            assert!(matches!(
                run_sync(&alice, &base_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice mutates c1 statement -> default sync MUST fail!
            let a_c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("## Statement\n", "## Statement\n\nWeakened statement.\n"),
            )
            .unwrap();
            let lock_err = run_sync(&alice, &base_opts).await.unwrap_err().to_string();
            assert!(
                lock_err.contains("c1") && lock_err.to_ascii_lowercase().contains("lock"),
                "expected broken-lock refusal, got: {lock_err}"
            );

            // With --allow-broken-lock -> succeeds and annotates the commit message!
            let override_opts = SyncOptions {
                allow_broken_lock: true,
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            };
            let SyncOutcome::Synced {
                committed_message,
                pushed,
                ..
            } = run_sync(&alice, &override_opts).await.unwrap()
            else {
                panic!("expected override sync to succeed");
            };
            assert!(pushed);
            assert!(committed_message
                .unwrap()
                .contains("Override: --allow-broken-lock"));

            // Bob edits unrelated card `c2` and runs normal sync WITHOUT --allow-broken-lock -> MUST NOT be deadlocked!
            create_card(&bob, "main", "c2", "Bob Unrelated Card", CardKind::Claim).unwrap();
            let SyncOutcome::Synced {
                pushed, warnings, ..
            } = run_sync(&bob, &base_opts).await.unwrap()
            else {
                panic!("expected Bob's unrelated sync not to be deadlocked by Alice's remote broken lock");
            };
            assert!(pushed);
            assert!(warnings
                .iter()
                .any(|w| w.contains("main/c1") && w.contains("broken statement lock")));
        });
    }

    #[test]
    fn sync_on_shared_feature_branch_merges_origin_branch_and_origin_main() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            };

            // Alice creates feature branch `feat` and pushes it
            git_sync_test_cmd(&alice, &["checkout", "-b", "feat"]).await;
            create_card(&alice, "main", "f1", "Feat 1", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced {
                    branch,
                    pushed: true,
                    ..
                } if branch == "feat"
            ));

            // Bob checks out `feat`, adds `f2`; meanwhile Alice adds `f3` on `feat` AND pushes `m1` on `main`!
            git_sync_test_cmd(&bob, &["fetch", "origin"]).await;
            git_sync_test_cmd(&bob, &["checkout", "-b", "feat", "origin/feat"]).await;
            create_card(&bob, "main", "f2", "Feat 2", CardKind::Claim).unwrap();

            create_card(&alice, "main", "f3", "Feat 3", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            git_sync_test_cmd(&alice, &["checkout", "main"]).await;
            create_card(&alice, "main", "m1", "Main 1", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob syncs on `feat` -> pulls BOTH `origin/feat` (`f3`) AND `origin/main` (`m1`) and pushes `origin/feat`!
            let SyncOutcome::Synced {
                branch,
                pushed,
                changelog,
                ..
            } = run_sync(&bob, &opts).await.unwrap()
            else {
                panic!("expected Bob's shared feature branch sync to succeed");
            };
            assert_eq!(branch, "feat");
            assert!(pushed);
            assert!(
                changelog
                    .added_cards
                    .iter()
                    .any(|c| c.starts_with("main/f3"))
            );
            assert!(
                changelog
                    .added_cards
                    .iter()
                    .any(|c| c.starts_with("main/m1"))
            );
        });
    }

    #[test]
    fn upstream_probe_status_overlap_indicator_and_remote_url_sanitization() {
        assert_eq!(
            display_remote_url("git@github.com:ptem/shimura-cards.git"),
            ("github.com/ptem/shimura-cards".into(), "SSH".into())
        );
        assert_eq!(
            display_remote_url("https://x-access-token:ghp_secret123@github.com/ptem/shimura.git"),
            ("github.com/ptem/shimura".into(), "HTTPS".into())
        );
        assert_eq!(
            display_remote_url("https://alice@uni.edu:ghp_s@cret123@github.com/ptem/shimura.git"),
            ("github.com/ptem/shimura".into(), "HTTPS".into())
        );
        assert_eq!(
            display_remote_url("ssh://alice@uni.edu:p@ss@git.example.org:2222/team/math.git"),
            ("git.example.org:2222/team/math".into(), "SSH".into())
        );
        let scrubbed = redact_url_credentials(
            "fatal: Authentication failed for 'https://alice@uni.edu:ghp_s@cret@github.com/org/repo.git/' (contact alice@uni.edu or https://example.com/@org/notes)",
        );
        assert!(
            !scrubbed.contains("ghp_s@cret"),
            "secret leaked: {scrubbed}"
        );
        assert!(
            scrubbed.contains("'https://github.com/org/repo.git/'"),
            "host/path damaged: {scrubbed}"
        );
        assert!(
            scrubbed.contains("contact alice@uni.edu"),
            "non-URL email should be preserved: {scrubbed}"
        );
        assert!(
            scrubbed.contains("https://example.com/@org/notes"),
            "path @ segment should be preserved: {scrubbed}"
        );
        let (ssh_sum, ssh_hint) =
            classify_fetch_failure("SSH", "git@github.com: Permission denied (publickey).");
        assert!(ssh_sum.contains("SSH"));
        assert!(ssh_hint.unwrap().contains("ssh-add"));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                ..Default::default()
            };

            assert_eq!(
                quick_sync_indicator_async(&bob).await,
                SyncNavIndicator::Clean
            );

            // Alice edits c1 AND adds a convention, then pushes
            let a_c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Proof", "Proof\n\nAlice edit"),
            )
            .unwrap();
            add_shared_convention(&alice, "alpha", "$\\alpha$", "Alice symbol", None, None)
                .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob edits c1 AND adds a disjoint convention locally
            let b_c1 = bob.join("threads/main/cards/c1.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Proof", "Proof\n\nBob edit"),
            )
            .unwrap();
            add_shared_convention(&bob, "beta", "$\\beta$", "Bob symbol", None, None).unwrap();

            // Read-only probe_upstream fetches origin refs cleanly without touching Bob's edits
            let probe = probe_upstream(&bob).await;
            assert!(probe.ok, "expected probe ok, got {:?}", probe);
            assert_eq!(
                quick_sync_indicator_async(&bob).await,
                SyncNavIndicator::Behind(1)
            );

            let st = get_sync_status(&bob).await;
            assert!(st.has_origin);
            assert!(st.has_remote_branch);
            assert_eq!(st.behind_count, 1);
            assert_eq!(st.incoming_commits.len(), 1);
            assert!(
                st.overlap_paths
                    .iter()
                    .any(|p| p == "threads/main/cards/c1.md"),
                "expected overlap on c1.md, got {:?}",
                st.overlap_paths
            );
            assert!(
                !st.overlap_paths.iter().any(|p| p == "conventions.toml"),
                "auto-merged conventions.toml must not trigger conflict overlap warning"
            );

            // Credentialed remote URL must never leak secrets in SyncStatus, probe_upstream, or run_sync errors.
            run_git_ok(
                &bob,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://alice@uni.edu:ghp_topsecret@127.0.0.1:1/org/repo.git",
                ],
                None,
            )
            .await
            .unwrap();
            let st_cred = get_sync_status(&bob).await;
            assert!(
                !st_cred
                    .origin_url
                    .as_deref()
                    .unwrap_or("")
                    .contains("ghp_topsecret")
            );
            assert!(
                !st_cred
                    .origin_display
                    .as_deref()
                    .unwrap_or("")
                    .contains("ghp_topsecret")
            );
            let bad_probe = probe_upstream(&bob).await;
            assert!(!bad_probe.ok);
            assert!(
                !bad_probe
                    .detail
                    .as_deref()
                    .unwrap_or("")
                    .contains("ghp_topsecret"),
                "probe_upstream leaked secret in detail: {:?}",
                bad_probe.detail
            );
            let fetch_err = run_sync(&bob, &opts).await.unwrap_err().to_string();
            assert!(
                !fetch_err.contains("ghp_topsecret"),
                "run_sync leaked secret in fetch error: {fetch_err}"
            );
        });
    }

    #[test]
    fn sync_locked_definition_enforces_broken_lock_and_evidence_parse_errors_fail_closed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                ..Default::default()
            };

            // 1. Alice creates and locks a `definition` card and pushes.
            crate::workspace::create_card(
                &alice,
                "main",
                "def-ring",
                "Admissible ring",
                crate::model::CardKind::Definition,
            )
            .unwrap();
            let ws_a = crate::workspace::Workspace::load(&alice).unwrap();
            crate::workspace::lock_card_statement(&ws_a, "main", "def-ring", false).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob pulls the locked definition, then mutates its body -> sync MUST refuse push
            // (previously broken_locks_in_ref miscomputed Definition hashes and skipped the gate).
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));
            let bob_def = bob.join("threads/main/cards/def-ring.md");
            let orig_def = fs::read_to_string(&bob_def).unwrap();
            fs::write(
                &bob_def,
                orig_def.replace("Give the precise setup", "Quietly altered definition"),
            )
            .unwrap();
            let res_broken = run_sync(&bob, &opts).await;
            assert!(
                res_broken.is_err(),
                "breaking a locked definition must block sync without --allow-broken-lock, got {res_broken:?}"
            );
            let err_msg = format!("{:#}", res_broken.unwrap_err());
            assert!(
                err_msg.contains("def-ring") || err_msg.contains("lock"),
                "expected broken-lock error message, got: {err_msg}"
            );
            fs::write(&bob_def, &orig_def).unwrap();

            // 2. Forward-compatible extra fields on EvidenceFile survive sync, while corrupt JSON
            // yields a Conflict (never `git rm`) and `resolve_sync_conflict(..., Mine)` keeps ours.
            let alice_ev = alice.join(".evidence/main/c1.json");
            fs::create_dir_all(alice_ev.parent().unwrap()).unwrap();
            fs::write(
                &alice_ev,
                "{\n  \"checks\": {},\n  \"referee\": null,\n  \"human_signoff\": null,\n  \"future_history\": [{\"v\": 1}]\n}\n",
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));
            let bob_ev_path = bob.join(".evidence/main/c1.json");
            let bob_ev: EvidenceFile =
                serde_json::from_str(&fs::read_to_string(&bob_ev_path).unwrap()).unwrap();
            assert!(bob_ev.extra.contains_key("future_history"));

            // Now Alice pushes corrupt JSON via raw git while Bob edits locked_statement_hash
            // cleanly -> Bob's sync must conflict instead of deleting, and resolve Mine must
            // preserve Bob's valid JSON.
            fs::write(&alice_ev, "{ invalid json").unwrap();
            run_git_ok(&alice, &["add", ".evidence/main/c1.json"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["commit", "-m", "corrupt evidence"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "main"], None)
                .await
                .unwrap();
            let ws_b = crate::workspace::Workspace::load(&bob).unwrap();
            crate::workspace::lock_card_statement(&ws_b, "main", "c1", false).unwrap();
            let bob_valid = fs::read_to_string(&bob_ev_path).unwrap();
            let res_corrupt = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(res_corrupt, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == ".evidence/main/c1.json")),
                "expected conflict on corrupt remote evidence JSON, got {res_corrupt:?}"
            );
            let msg = resolve_sync_conflict(&bob, ".evidence/main/c1.json", ConflictSide::Mine)
                .await
                .unwrap();
            assert!(
                msg.contains("Kept your version"),
                "expected Mine version kept, got: {msg}"
            );
            assert!(bob_ev_path.is_file());
            assert_eq!(fs::read_to_string(&bob_ev_path).unwrap(), bob_valid);
            // Resuming sync after resolving `.evidence/` conflict must complete instead of looping!
            let res_after = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(res_after, SyncOutcome::Synced { pushed: true, .. }),
                "expected resolved `.evidence/` conflict to complete sync, got {res_after:?}"
            );
            assert!(!bob.join(".git/MERGE_HEAD").exists());
            assert_eq!(fs::read_to_string(&bob_ev_path).unwrap(), bob_valid);
        });
    }

    #[test]
    fn sync_conflict_resume_merges_both_changed_evidence_history() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let bare = dir.path().join("origin.git");
            let alice = dir.path().join("alice");
            let bob = dir.path().join("bob");
            fs::create_dir_all(&bare).unwrap();
            run_git_ok(&bare, &["init", "--bare", "-b", "main"], None)
                .await
                .unwrap();

            init_workspace(&alice, "demo", "main", VerificationMode::Hybrid).unwrap();
            create_card(&alice, "main", "c1", "Card 1", CardKind::Claim).unwrap();
            fs::write(
                alice.join("threads/main/cards/c1.md"),
                "+++\ntitle = \"Card 1\"\n+++\n\n## Statement\n\nOriginal statement.\n\n## Proof\n\nOriginal proof.\n",
            )
            .unwrap();
            let ws_a0 = crate::workspace::Workspace::load(&alice).unwrap();
            let mut base_ev = EvidenceFile::default();
            base_ev.checks.insert(
                "a_chk".into(),
                CheckReceipt {
                    check_id: "a_chk".into(),
                    kind: CheckKind::Sanity,
                    claim_hash: "H0".into(),
                    file_hash: "F0".into(),
                    passed: true,
                    exit_code: 0,
                    duration_ms: 10,
                    ran_at: Utc::now(),
                    stdout_tail: String::new(),
                    stderr_tail: String::new(),
                    lean_axioms: None,
                    lean_signature: None,
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: None,
                },
            );
            ws_a0.save_evidence("main", "c1", &base_ev).unwrap();

            run_git_ok(&alice, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.email", "alice@test"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["add", "."], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "initial"], None)
                .await
                .unwrap();
            run_git_ok(
                &alice,
                &["remote", "add", "origin", bare.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
                .await
                .unwrap();

            run_git_ok(
                dir.path(),
                &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob, &["config", "user.name", "Bob"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["config", "user.email", "bob@test"], None)
                .await
                .unwrap();

            // Both Alice and Bob edit the same line of c1.md (causing a card conflict) AND both
            // update disjoint regions of .evidence/main/c1.json (Alice updates checks.a_chk,
            // Bob appends statement_history) so Git text-merges .evidence/main/c1.json cleanly!
            let alice_card = alice.join("threads/main/cards/c1.md");
            let bob_card = bob.join("threads/main/cards/c1.md");
            fs::write(
                &alice_card,
                fs::read_to_string(&alice_card)
                    .unwrap()
                    .replace("Original proof.", "Alice proof edit."),
            )
            .unwrap();
            let ws_a1 = crate::workspace::Workspace::load(&alice).unwrap();
            let mut ev_a = ws_a1.load_evidence("main", "c1");
            ev_a.checks.get_mut("a_chk").unwrap().duration_ms = 55;
            ev_a.append_referee_history(
                &RefereeRecord {
                    verdict: RefereeVerdict::Gap,
                    claim_hash: "HA".into(),
                    reviewer: "driver:alice-ref".into(),
                    driver: Some("alice-ref".into()),
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "Gaps: Alice gap.".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                },
                Some("SA".into()),
                None,
            );
            ws_a1.save_evidence("main", "c1", &ev_a).unwrap();
            let opts = SyncOptions::default();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            fs::write(
                &bob_card,
                fs::read_to_string(&bob_card)
                    .unwrap()
                    .replace("Original proof.", "Bob proof edit."),
            )
            .unwrap();
            let ws_b1 = crate::workspace::Workspace::load(&bob).unwrap();
            let mut ev_b = ws_b1.load_evidence("main", "c1");
            ev_b.append_statement_history(StatementHistoryEntry {
                from_statement_hash: None,
                to_statement_hash: "SB".into(),
                recorded_at: Utc::now(),
                action: StatementAction::Lock,
                reason: None,
                fidelity: None,
                git_sha: None,
            });
            ws_b1.save_evidence("main", "c1", &ev_b).unwrap();

            // First sync pauses on c1.md conflict.
            let paused = run_sync(&bob, &opts).await.unwrap();
            assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
            assert!(bob.join(".git/MERGE_HEAD").is_file());

            // Resolve c1.md conflict and resume sync -> semantic 3-way evidence merge MUST still
            // run on both_changed `.evidence/main/c1.json`, preserving BOTH Alice's referee_history
            // and Bob's statement_history!
            resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
                .await
                .unwrap();
            let resumed = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { .. }),
                "expected clean resume sync, got {resumed:?}"
            );
            let ws_b2 = crate::workspace::Workspace::load(&bob).unwrap();
            let merged_ev = ws_b2.load_evidence("main", "c1");
            assert_eq!(merged_ev.referee_history.len(), 1);
            assert_eq!(merged_ev.referee_history[0].claim_hash, "HA");
            assert_eq!(merged_ev.statement_history.len(), 1);
            assert_eq!(merged_ev.statement_history[0].to_statement_hash, "SB");
        });
    }

    #[test]
    fn sync_allows_tracked_transcripts_and_skips_non_pdf_hydration() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "sync-nonarxiv", "main", VerificationMode::Informal)
            .unwrap();
        let tr = root.join("library/transcripts/lect1.md");
        fs::create_dir_all(tr.parent().unwrap()).unwrap();
        fs::write(&tr, "=== SLIDE 1 ===\nHello\n").unwrap();
        assert!(
            check_stageable_path(root, "library/transcripts/lect1.md", true).is_ok(),
            "library/transcripts/*.md must be in the sync auto-stage allowlist"
        );

        // ExternalRef with an HTML landing URL and no PDF blob must NOT trigger hydration warnings or missing_local_pdfs
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("stacks-project"),
                kind: crate::model::SourceKind::Reference,
                citation: "The Stacks Project",
                doi: None,
                url: Some("https://stacks.math.columbia.edu"),
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut changelog = SyncChangelog::default();
        rt.block_on(hydrate_new_sources_readonly(root, &mut changelog));
        assert!(changelog.hydrated_sources.is_empty());
        assert!(changelog.hydrate_warnings.is_empty());
        assert!(changelog.missing_local_pdfs.is_empty());
    }

    #[test]
    fn sync_stage0_semantic_toml_conflict_stays_paused_on_blind_resume_and_exposes_diffs() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let origin = tmp.path().join("origin.git");
            let alice = tmp.path().join("alice");
            let bob = tmp.path().join("bob");

            run_git_ok(
                tmp.path(),
                &["init", "--bare", origin.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            crate::workspace::init_workspace(
                &alice,
                "stage0-sync",
                "main",
                VerificationMode::Informal,
            )
            .unwrap();
            run_git_ok(&alice, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.email", "alice@example.org"], None)
                .await
                .unwrap();
            run_git_ok(
                &alice,
                &["remote", "add", "origin", origin.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            crate::library::add_reference_source(
                &alice,
                &crate::library::ManualSourceOpts {
                    id: Some("hart"),
                    kind: crate::model::SourceKind::Book,
                    citation: "Hartshorne (1977)",
                    doi: None,
                    url: Some("https://example.org/h"),
                    identifier: Some("ISBN-1"),
                    ref_note: Some("Initial note"),
                    bibtex: None,
                    unrefereed: false,
                    transcript: None,
                },
            )
            .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "seed"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "HEAD"], None)
                .await
                .unwrap();

            run_git_ok(
                tmp.path(),
                &["clone", origin.to_str().unwrap(), bob.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob, &["config", "user.name", "Bob"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["config", "user.email", "bob@example.org"], None)
                .await
                .unwrap();

            // Alice updates citation & syncs; Bob updates ref_note on same `[sources.hart]` table
            crate::library::edit_library_source(
                &alice,
                "hart",
                &crate::library::EditSourceOpts {
                    citation: Some("Hartshorne, GTM 52 (1977)"),
                    ..Default::default()
                },
            )
            .unwrap();
            let opts = SyncOptions {
                allow_broken_lock: false,
                pull_default_into_branch: false,
                pull_only: false,
                skip_source_fetch: true,
            };
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));

            crate::library::edit_library_source(
                &bob,
                "hart",
                &crate::library::EditSourceOpts {
                    ref_note: Some("Bob updated note"),
                    ..Default::default()
                },
            )
            .unwrap();
            let first = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(first, SyncOutcome::Conflicts { .. }),
                "expected semantic conflict pause, got {first:?}"
            );

            // 1. `/sync` Mine/Theirs reader must fall back to HEAD / MERGE_HEAD for stage-0 conflicts
            let (ours, theirs, _) = read_conflict_versions(&bob, "library/index.toml")
                .await
                .unwrap();
            assert!(
                ours.as_deref()
                    .is_some_and(|s| s.contains("Bob updated note")),
                "expected Mine content via HEAD fallback, got {ours:?}"
            );
            assert!(
                theirs
                    .as_deref()
                    .is_some_and(|s| s.contains("Hartshorne, GTM 52 (1977)")),
                "expected Theirs content via MERGE_HEAD fallback, got {theirs:?}"
            );

            // 2. Blind second `run_sync` without resolving MUST stay paused (never silently commit/push!)
            let second = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(second, SyncOutcome::Conflicts { .. }),
                "blind resume must stay paused on unresolved stage-0 conflict, got {second:?}"
            );
            assert!(bob.join(".git/MERGE_HEAD").is_file());

            // 3. Explicit resolution via `resolve_sync_conflict` clears the pause and completes sync cleanly
            resolve_sync_conflict(&bob, "library/index.toml", ConflictSide::Theirs)
                .await
                .unwrap();
            let third = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(third, SyncOutcome::Synced { .. }),
                "expected clean sync after resolving stage-0 conflict, got {third:?}"
            );
        });
    }

    #[test]
    fn secret_blocklist_is_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for rel in [
            "threads/main/notes/SECRET.KEY",
            "threads/main/notes/CERT.PEM",
            "threads/main/notes/KEYSTORE.P12",
            "threads/main/notes/.ENV",
            "threads/main/notes/.ENV.LOCAL",
            "DRIVERS.TOML",
            "threads/main/notes/BUILD.LOG",
        ] {
            assert!(
                check_stageable_path(root, rel, true).is_err(),
                "expected {rel} to be blocked regardless of case"
            );
        }
    }

    #[test]
    fn sync_refuses_prestaged_secrets_and_skipped_tracked_files() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            };

            // 1. Pre-staged `.env` must block fresh sync before any commit/push.
            fs::write(alice.join(".env"), "API_KEY=super-secret\n").unwrap();
            run_git_ok(&alice, &["add", "-f", ".env"], None)
                .await
                .unwrap();
            let err = run_sync(&alice, &opts).await.unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains(".env") && msg.contains("git reset HEAD --"),
                "expected pre-staged secret refusal, got: {msg}"
            );
            run_git_ok(&alice, &["reset", "HEAD", "--", ".env"], None)
                .await
                .unwrap();
            fs::remove_file(alice.join(".env")).unwrap();

            // 2. Uncommitted edit to a tracked excluded file (`.pem`) must block sync.
            fs::write(alice.join("cert.pem"), "v1\n").unwrap();
            run_git_ok(&alice, &["add", "-f", "cert.pem"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["commit", "-m", "track cert"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "main"], None)
                .await
                .unwrap();
            fs::write(alice.join("cert.pem"), "v2-dirty\n").unwrap();
            let err_tracked = run_sync(&alice, &opts).await.unwrap_err();
            assert!(
                format!("{err_tracked:#}").contains("tracked excluded file"),
                "expected tracked excluded file refusal, got: {err_tracked:#}"
            );
            run_git_ok(&alice, &["checkout", "--", "cert.pem"], None)
                .await
                .unwrap();

            // 3. Pre-staged `.env` during a merge pause must refuse to finalize merge commit.
            let a_c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Write the proof here", "Alice proof v2"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            let b_c1 = bob.join("threads/main/cards/c1.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Bob proof v2"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Conflicts { .. }
            ));
            resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
                .await
                .unwrap();
            fs::write(bob.join(".env"), "SECRET=1\n").unwrap();
            run_git_ok(&bob, &["add", "-f", ".env"], None)
                .await
                .unwrap();
            let err_resume = run_sync(&bob, &opts).await.unwrap_err();
            assert!(
                format!("{err_resume:#}").contains(".env"),
                "expected merge-resume refusal on pre-staged secret, got: {err_resume:#}"
            );
            assert!(bob.join(".git/MERGE_HEAD").is_file());
        });
    }

    #[test]
    fn sync_post_merge_check_resume_stages_working_tree_repairs() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            };

            // Seed a helper card on both clones.
            create_card(&alice, "main", "helper", "Helper lemma", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));

            // Alice adds `c2` depending on `helper` and pushes.
            create_card(&alice, "main", "c2", "Follow-up theorem", CardKind::Claim).unwrap();
            let a_c2 = alice.join("threads/main/cards/c2.md");
            fs::write(
                &a_c2,
                fs::read_to_string(&a_c2)
                    .unwrap()
                    .replace("deps = []", "deps = [\"helper\"]"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob deletes `helper` locally -> merge succeeds in Git but fails post-merge structural check!
            fs::remove_file(bob.join("threads/main/cards/helper.md")).unwrap();
            let paused = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(paused, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == "(post-merge check)")),
                "expected post-merge structural pause, got {paused:?}"
            );
            assert!(bob.join(".git/MERGE_HEAD").is_file());

            // Bob fixes `c2.md` on disk WITHOUT running `git add`, then resumes `run_sync`.
            let b_c2 = bob.join("threads/main/cards/c2.md");
            fs::write(
                &b_c2,
                fs::read_to_string(&b_c2)
                    .unwrap()
                    .replace("deps = [\"helper\"]", "deps = []"),
            )
            .unwrap();
            let resumed = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
                "expected repaired post-merge check to sync cleanly, got {resumed:?}"
            );
            // The committed tree (not just working tree) MUST carry the repaired `deps = []`!
            let committed_c2 = run_git_ok(&bob, &["show", "HEAD:threads/main/cards/c2.md"], None)
                .await
                .unwrap();
            assert!(
                committed_c2.contains("deps = []"),
                "expected repaired c2.md in merge commit, got:\n{committed_c2}"
            );
            let status_after = run_git_ok(&bob, &["status", "--porcelain"], None)
                .await
                .unwrap();
            assert!(
                status_after.trim().is_empty(),
                "expected clean working tree after repair sync, got:\n{status_after}"
            );
        });
    }

    #[test]
    fn sync_binary_and_delete_modify_conflicts_preserve_bytes_and_block_non_conflicts() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let opts = SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            };

            // Seed a compiled binary PDF note and a deletable card on both clones.
            let pdf_rel = "threads/main/notes/paper.pdf";
            let base_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeBASE".to_vec();
            let alice_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeALICE-THEIRS".to_vec();
            let bob_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeBOB-MINE".to_vec();
            fs::create_dir_all(alice.join("threads/main/notes")).unwrap();
            fs::write(alice.join(pdf_rel), &base_bytes).unwrap();
            create_card(&alice, "main", "c-del", "Deletable card", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));

            // Alice updates both the binary PDF and `c-del.md`, then pushes.
            fs::write(alice.join(pdf_rel), &alice_bytes).unwrap();
            let a_del = alice.join("threads/main/cards/c-del.md");
            fs::write(
                &a_del,
                fs::read_to_string(&a_del)
                    .unwrap()
                    .replace("Write the proof here", "Alice edited before delete"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob writes conflicting binary PDF bytes and deletes `c-del.md` (`DU` conflict).
            fs::write(bob.join(pdf_rel), &bob_bytes).unwrap();
            fs::remove_file(bob.join("threads/main/cards/c-del.md")).unwrap();

            let first = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(first, SyncOutcome::Conflicts { .. }),
                "expected binary + DU conflict pause, got {first:?}"
            );

            // `read_conflict_versions` surfaces binary label without panicking.
            let (ours_lbl, theirs_lbl, _) = read_conflict_versions(&bob, pdf_rel).await.unwrap();
            assert!(ours_lbl.unwrap().contains("binary file"));
            assert!(theirs_lbl.unwrap().contains("binary file"));

            // Blind resume WITHOUT resolving MUST stay paused for both binary and DU conflicts!
            let blind = run_sync(&bob, &opts).await.unwrap();
            let SyncOutcome::Conflicts {
                conflicts: blind_c, ..
            } = blind
            else {
                panic!("blind resume must stay paused on binary + DU conflicts");
            };
            assert!(blind_c.iter().any(|c| c.path == pdf_rel));
            assert!(
                blind_c
                    .iter()
                    .any(|c| c.path == "threads/main/cards/c-del.md")
            );

            // `resolve_sync_conflict` MUST reject `.git/config` and unrelated non-conflicted paths!
            let git_err = resolve_sync_conflict(&bob, ".git/config", ConflictSide::Theirs)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                git_err.contains(".git"),
                "expected `.git/` rejection, got: {git_err}"
            );
            let non_conf_err =
                resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Theirs)
                    .await
                    .unwrap_err()
                    .to_string();
            assert!(
                non_conf_err.contains("not an active merge conflict"),
                "expected active-conflict rejection, got: {non_conf_err}"
            );
            assert!(bob.join("threads/main/cards/c1.md").is_file());

            // Resolve binary keeping Theirs -> exact raw bytes preserved (zero UTF-8 mangling!).
            resolve_sync_conflict(&bob, pdf_rel, ConflictSide::Theirs)
                .await
                .unwrap();
            assert_eq!(fs::read(bob.join(pdf_rel)).unwrap(), alice_bytes);

            // Resolve DU conflict keeping Mine (deletion), then resume -> Synced!
            resolve_sync_conflict(&bob, "threads/main/cards/c-del.md", ConflictSide::Mine)
                .await
                .unwrap();
            let done = run_sync(&bob, &opts).await.unwrap();
            assert!(
                matches!(done, SyncOutcome::Synced { pushed: true, .. }),
                "expected clean sync after resolving binary + DU conflicts, got {done:?}"
            );
            let committed_pdf = git_show_bytes_opt(&bob, &format!("HEAD:{pdf_rel}"))
                .await
                .unwrap();
            assert_eq!(committed_pdf, alice_bytes);
            assert!(!bob.join("threads/main/cards/c-del.md").exists());
        });
    }

    #[test]
    fn sync_abort_safety_and_merge_startup_failure_guards() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            let pull_only_opts = SyncOptions {
                skip_source_fetch: true,
                pull_only: true,
                pull_default_into_branch: false,
                ..Default::default()
            };

            // 1. Untracked excluded file colliding with incoming remote file on a diverged 3-way
            // merge causes `git merge --no-commit --no-ff` to fail before creating `MERGE_HEAD`
            // -> MUST bail instead of reporting `Synced`.
            create_card(
                &bob,
                "main",
                "bob-diverge",
                "Bob diverge card",
                CardKind::Claim,
            )
            .unwrap();
            fs::write(alice.join("collision.txt"), "from alice\n").unwrap();
            run_git_ok(&alice, &["add", "collision.txt"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["commit", "-m", "add collision"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "main"], None)
                .await
                .unwrap();

            fs::write(bob.join("collision.txt"), "bob untracked scratch\n").unwrap();
            let err_start = run_sync(&bob, &pull_only_opts).await.unwrap_err();
            assert!(
                format!("{err_start:#}").contains("failed before starting merge"),
                "expected merge startup failure error, got: {err_start:#}"
            );
            assert_eq!(
                fs::read_to_string(bob.join("collision.txt")).unwrap(),
                "bob untracked scratch\n"
            );
            fs::remove_file(bob.join("collision.txt")).unwrap();
            assert!(matches!(
                run_sync(&bob, &pull_only_opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));
            run_git_ok(&bob, &["push", "origin", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["pull", "--ff-only", "origin", "main"], None)
                .await
                .unwrap();

            // 2. Manual `git merge` (no SyncState) with a cleanly merged file edited during
            // MERGE_HEAD causing `git merge --abort` to fail must NEVER run `git reset --hard HEAD`
            // and wipe local edits.
            run_git_ok(&bob, &["checkout", "-b", "manual-br"], None)
                .await
                .unwrap();
            let b_c1 = bob.join("threads/main/cards/c1.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Manual branch proof"),
            )
            .unwrap();
            fs::write(bob.join("collision.txt"), "manual branch edit\n").unwrap();
            run_git_ok(
                &bob,
                &["add", "threads/main/cards/c1.md", "collision.txt"],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob, &["commit", "-m", "manual branch"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["checkout", "main"], None).await.unwrap();
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Main branch proof"),
            )
            .unwrap();
            run_git_ok(&bob, &["add", "threads/main/cards/c1.md"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["commit", "-m", "main branch"], None)
                .await
                .unwrap();
            let _ = run_git_raw(&bob, &["merge", "--no-commit", "manual-br"], None)
                .await
                .unwrap();
            assert!(bob.join(".git/MERGE_HEAD").is_file());
            // Touch the cleanly merged file so `git merge --abort` fails with exit 128.
            fs::write(bob.join("collision.txt"), "precious dirty edit\n").unwrap();
            let abort_err = abort_sync(&bob).await.unwrap_err().to_string();
            assert!(
                abort_err.contains("non-autocrank merge"),
                "expected non-autocrank merge refusal, got: {abort_err}"
            );
            assert_eq!(
                fs::read_to_string(bob.join("collision.txt")).unwrap(),
                "precious dirty edit\n"
            );
            // Clean up manual merge before scenario 3.
            run_git_ok(&bob, &["reset", "--hard", "HEAD"], None)
                .await
                .unwrap();

            // 3. Feature branch sync: `origin/feat` merges cleanly (advancing HEAD past
            // `auto_commit_sha`), then `origin/main` conflicts -> `abort_sync` must NOT rewind
            // HEAD back to `pre_sync_head` (keeping the merged `origin/feat` commit!).
            run_git_ok(&alice, &["checkout", "-b", "feat"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["fetch", "origin"], None).await.unwrap();
            run_git_ok(&bob, &["checkout", "-b", "feat", "origin/feat"], None)
                .await
                .unwrap();

            // Alice adds a card on `feat` and pushes `origin/feat`.
            create_card(&alice, "main", "feat-card", "Feat card", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(
                    &alice,
                    &SyncOptions {
                        skip_source_fetch: true,
                        pull_default_into_branch: false,
                        ..Default::default()
                    }
                )
                .await
                .unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice switches to `main`, edits `c1.md`, and pushes `origin/main`.
            run_git_ok(&alice, &["checkout", "main"], None)
                .await
                .unwrap();
            let a_c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Write the proof here", "Main conflicting edit"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(
                    &alice,
                    &SyncOptions {
                        skip_source_fetch: true,
                        pull_default_into_branch: false,
                        ..Default::default()
                    }
                )
                .await
                .unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Bob on `feat` makes a conflicting edit to `c1.md`, then syncs with
            // `pull_default_into_branch: true` -> merges `origin/feat` cleanly, then conflicts on `origin/main`!
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Bob feat conflicting edit"),
            )
            .unwrap();
            let feat_res = run_sync(
                &bob,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(
                matches!(feat_res, SyncOutcome::Conflicts { .. }),
                "expected conflict on origin/main after clean origin/feat merge, got {feat_res:?}"
            );
            let head_before_abort = head_sha(&bob).await.unwrap();
            abort_sync(&bob).await.unwrap();
            assert!(!bob.join(".git/MERGE_HEAD").exists());
            // HEAD MUST stay at the merged `origin/feat` commit (not rewound to pre_sync_head)!
            assert_eq!(head_sha(&bob).await.unwrap(), head_before_abort);
            assert!(bob.join("threads/main/cards/feat-card.md").is_file());
        });
    }

    #[test]
    fn sync_works_inside_linked_git_worktree_and_refuses_cherry_pick_and_revert() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let origin = tmp.path().join("origin.git");
            let alice = tmp.path().join("alice");
            let bob_main = tmp.path().join("bob-main");
            let bob_wt = tmp.path().join("bob-wt");
            fs::create_dir_all(&origin).unwrap();
            fs::create_dir_all(&alice).unwrap();

            run_git_ok(&origin, &["init", "--bare", "-b", "main"], None)
                .await
                .unwrap();
            init_workspace(&alice, "demo", "main", VerificationMode::Informal).unwrap();
            create_card(&alice, "main", "card-one", "Card One", CardKind::Claim).unwrap();
            run_git_ok(&alice, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.email", "a@example.com"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "init"], None)
                .await
                .unwrap();
            run_git_ok(
                &alice,
                &["remote", "add", "origin", origin.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["checkout", "-b", "feat"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
                .await
                .unwrap();

            // Bob clones `bob-main` and checks out `feat` inside a linked `git worktree` (`bob-wt`).
            run_git_ok(
                tmp.path(),
                &[
                    "clone",
                    origin.to_str().unwrap(),
                    bob_main.to_str().unwrap(),
                ],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob_main, &["config", "user.name", "Bob"], None)
                .await
                .unwrap();
            run_git_ok(&bob_main, &["config", "user.email", "b@example.com"], None)
                .await
                .unwrap();
            run_git_ok(
                &bob_main,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "feat",
                    bob_wt.to_str().unwrap(),
                    "origin/feat",
                ],
                None,
            )
            .await
            .unwrap();
            assert!(bob_wt.join(".git").is_file(), "worktree must use gitfile");

            // 1. Active CHERRY_PICK_HEAD / REVERT_HEAD in linked worktree blocks sync cleanly.
            let wt_dirs = crate::git::resolve_git_dirs(&bob_wt).unwrap();
            fs::write(
                wt_dirs.git_dir.join("CHERRY_PICK_HEAD"),
                "0123456789abcdef\n",
            )
            .unwrap();
            let cp_err = run_sync(
                &bob_wt,
                &SyncOptions {
                    skip_source_fetch: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(cp_err.contains("cherry-pick"), "unexpected error: {cp_err}");
            fs::remove_file(wt_dirs.git_dir.join("CHERRY_PICK_HEAD")).unwrap();

            fs::write(wt_dirs.git_dir.join("REVERT_HEAD"), "0123456789abcdef\n").unwrap();
            let rv_err = run_sync(
                &bob_wt,
                &SyncOptions {
                    skip_source_fetch: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(rv_err.contains("revert"), "unexpected error: {rv_err}");
            fs::remove_file(wt_dirs.git_dir.join("REVERT_HEAD")).unwrap();

            // 2. Alice pushes an edit on `feat`; after fetch, `quick_sync_indicator` in linked worktree reports Behind(1).
            let a_c1 = alice.join("threads/main/cards/card-one.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Write the proof here", "Alice worktree edit"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(
                    &alice,
                    &SyncOptions {
                        skip_source_fetch: true,
                        pull_default_into_branch: false,
                        ..Default::default()
                    }
                )
                .await
                .unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            run_git_ok(&bob_wt, &["fetch", "origin", "--prune"], None)
                .await
                .unwrap();
            assert_eq!(
                quick_sync_indicator_async(&bob_wt).await,
                SyncNavIndicator::Behind(1)
            );

            // 3. Bob makes a conflicting edit inside `bob-wt` -> sync pauses, writes SyncState in `git_dir`,
            // `quick_sync_indicator` reports Conflict, `resolve_sync_conflict` + resume pushes cleanly.
            let b_c1 = bob_wt.join("threads/main/cards/card-one.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Bob worktree edit"),
            )
            .unwrap();
            let paused = run_sync(
                &bob_wt,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
            assert!(wt_dirs.git_dir.join("MERGE_HEAD").is_file());
            assert!(wt_dirs.git_dir.join("autocrank-sync-state.json").is_file());
            assert_eq!(
                quick_sync_indicator_async(&bob_wt).await,
                SyncNavIndicator::Conflict
            );
            let status = get_sync_status(&bob_wt).await;
            assert!(status.in_merge_conflict);

            resolve_sync_conflict(
                &bob_wt,
                "threads/main/cards/card-one.md",
                ConflictSide::Mine,
            )
            .await
            .unwrap();
            let resumed = run_sync(
                &bob_wt,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(matches!(resumed, SyncOutcome::Synced { pushed: true, .. }));
            assert!(!crate::git::is_git_merge_in_progress(&bob_wt));
            assert_eq!(
                quick_sync_indicator_async(&bob_wt).await,
                SyncNavIndicator::Clean
            );

            // 4. `settings::ensure_local_git_exclude` in linked worktree writes to `common_dir/info/exclude`.
            crate::settings::ensure_local_git_exclude(&bob_wt);
            let exclude = fs::read_to_string(bob_main.join(".git/info/exclude")).unwrap();
            assert!(exclude.lines().any(|l| l.trim() == ".autocrank/"));
        });
    }

    #[test]
    fn sync_feature_branch_unions_default_broken_locks_resumes_remaining_targets_and_pauses_on_bad_toml()
     {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let origin = tmp.path().join("origin.git");
            let alice = tmp.path().join("alice");
            let bob = tmp.path().join("bob");
            fs::create_dir_all(&origin).unwrap();
            fs::create_dir_all(&alice).unwrap();

            run_git_ok(&origin, &["init", "--bare", "-b", "main"], None)
                .await
                .unwrap();
            init_workspace(&alice, "demo", "main", VerificationMode::Informal).unwrap();
            create_card(&alice, "main", "card-one", "Card One", CardKind::Claim).unwrap();
            create_card(
                &alice,
                "main",
                "locked-card",
                "Locked Card",
                CardKind::Claim,
            )
            .unwrap();
            let ws_a = Workspace::load(&alice).unwrap();
            crate::workspace::lock_card_statement(&ws_a, "main", "locked-card", false).unwrap();
            run_git_ok(&alice, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.email", "a@example.com"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "init"], None)
                .await
                .unwrap();
            run_git_ok(
                &alice,
                &["remote", "add", "origin", origin.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["checkout", "-b", "feat"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
                .await
                .unwrap();

            // Bob clones and tracks `feat`.
            run_git_ok(
                tmp.path(),
                &["clone", origin.to_str().unwrap(), bob.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob, &["config", "user.name", "Bob"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["config", "user.email", "b@example.com"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["checkout", "-b", "feat", "origin/feat"], None)
                .await
                .unwrap();

            // Alice updates `origin/feat` with an edit to `card-one.md`.
            let a_c1 = alice.join("threads/main/cards/card-one.md");
            fs::write(
                &a_c1,
                fs::read_to_string(&a_c1)
                    .unwrap()
                    .replace("Write the proof here", "Alice feat proof"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(
                    &alice,
                    &SyncOptions {
                        skip_source_fetch: true,
                        pull_default_into_branch: false,
                        ..Default::default()
                    }
                )
                .await
                .unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice switches to `main`, adds `main-only.md` AND introduces a remote broken lock on `locked-card`.
            run_git_ok(&alice, &["checkout", "main"], None)
                .await
                .unwrap();
            create_card(&alice, "main", "main-only", "Main Only", CardKind::Claim).unwrap();
            let a_locked = alice.join("threads/main/cards/locked-card.md");
            fs::write(
                &a_locked,
                fs::read_to_string(&a_locked)
                    .unwrap()
                    .replace("State the claim precisely here.", "Changed remote statement."),
            )
            .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "main update with broken lock"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "main"], None)
                .await
                .unwrap();

            // Bob edits `card-one.md` on `feat` -> conflicts on `origin/feat`, saving `remaining_targets = ["origin/main"]`
            // and `pull_default_into_branch = true`.
            let b_c1 = bob.join("threads/main/cards/card-one.md");
            fs::write(
                &b_c1,
                fs::read_to_string(&b_c1)
                    .unwrap()
                    .replace("Write the proof here", "Bob feat proof"),
            )
            .unwrap();
            let paused = run_sync(
                &bob,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
            let st = load_sync_state(&bob).unwrap();
            assert_eq!(st.target_ref, "origin/feat");
            assert_eq!(st.remaining_targets, vec!["origin/main".to_string()]);
            assert!(st.pull_default_into_branch);

            // Resolve `origin/feat` conflict and resume WITHOUT re-passing `pull_default_into_branch`:
            // resume must STILL merge `origin/main` (carrying `main-only.md`) and accept the pre-existing
            // remote broken lock on `origin/main` without blocking!
            resolve_sync_conflict(&bob, "threads/main/cards/card-one.md", ConflictSide::Mine)
                .await
                .unwrap();
            let resumed = run_sync(
                &bob,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
                "expected clean resume merging origin/main too, got {resumed:?}"
            );
            assert!(
                bob.join("threads/main/cards/main-only.md").is_file(),
                "resumed sync must have merged remaining target `origin/main`"
            );

            // Finally verify malformed TOML in collaborator's `conventions.toml` pauses cleanly with
            // SyncState written (never leaving an orphaned MERGE_HEAD without SyncState).
            run_git_ok(&alice, &["checkout", "feat"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["pull", "--ff-only", "origin", "feat"], None)
                .await
                .unwrap();
            fs::write(
                alice.join("threads/main/conventions.toml"),
                "[conventions\nBROKEN = = =\n",
            )
            .unwrap();
            run_git_ok(&alice, &["add", "threads/main/conventions.toml"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["commit", "-m", "broken toml"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "feat"], None)
                .await
                .unwrap();

            fs::write(
                bob.join("threads/main/conventions.toml"),
                "[conventions.alpha]\nmeaning = \"local\"\n",
            )
            .unwrap();
            let toml_res = run_sync(
                &bob,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(
                matches!(toml_res, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == "threads/main/conventions.toml")),
                "malformed TOML must pause as conflict with SyncState, got {toml_res:?}"
            );
            assert!(crate::git::is_git_merge_in_progress(&bob));
            assert!(load_sync_state(&bob).is_some());
            abort_sync(&bob).await.unwrap();
            assert!(!crate::git::is_git_merge_in_progress(&bob));
        });
    }

    #[test]
    fn sync_resolves_manuscripts_namespace_file_hash_and_checks_manuscript_card_locks() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let bare = tmp.path().join("remote.git");
            let alice = tmp.path().join("alice");
            let bob = tmp.path().join("bob");
            fs::create_dir_all(&bare).unwrap();
            fs::create_dir_all(&alice).unwrap();

            run_git_ok(&bare, &["init", "--bare", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["config", "user.email", "alice@example.test"], None)
                .await
                .unwrap();
            crate::workspace::init_workspace(
                &alice,
                "ms-sync",
                "main",
                crate::model::VerificationMode::Informal,
            )
            .unwrap();
            crate::workspace::create_card(
                &alice,
                "main",
                "manuscript-intro",
                "Manuscript Intro",
                crate::model::CardKind::Claim,
            )
            .unwrap();
            let ws_alice = Workspace::load(&alice).unwrap();
            crate::workspace::lock_card_statement(&ws_alice, "main", "manuscript-intro", false)
                .unwrap();
            let paper = alice.join("threads/main/notes/paper.tex");
            fs::write(&paper, "\\documentclass{article}\n\\begin{document}V1\\end{document}\n")
                .unwrap();
            let h1 = sha256_file(&paper).unwrap();
            let make_rec = |file_hash: &str, reviewer: &str, secs: i64| ManuscriptVerifyReceipt {
                rel_path: "notes/paper.tex".into(),
                file_hash: file_hash.into(),
                verdict: crate::manuscript::ManuscriptVerdict::Pass,
                reviewer: reviewer.into(),
                must_fix: Vec::new(),
                ignorable: Vec::new(),
                summary: format!("Checked by {reviewer}"),
                verified_at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
                extra: BTreeMap::new(),
            };
            crate::manuscript::save_manuscript_receipt(
                &alice,
                "main",
                "notes/paper.tex",
                &make_rec(&h1, "base", 1_700_000_000),
            )
            .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "init"], None)
                .await
                .unwrap();
            run_git_ok(
                &alice,
                &["remote", "add", "origin", bare.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
                .await
                .unwrap();

            run_git_ok(
                tmp.path(),
                &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
                None,
            )
            .await
            .unwrap();
            run_git_ok(&bob, &["config", "user.name", "Bob"], None)
                .await
                .unwrap();
            run_git_ok(&bob, &["config", "user.email", "bob@example.test"], None)
                .await
                .unwrap();

            // Alice updates `paper.tex` to V2 and verifies it at an earlier timestamp (`t=100`).
            fs::write(&paper, "\\documentclass{article}\n\\begin{document}V2\\end{document}\n")
                .unwrap();
            let h2 = sha256_file(&paper).unwrap();
            crate::manuscript::save_manuscript_receipt(
                &alice,
                "main",
                "notes/paper.tex",
                &make_rec(&h2, "alice-current", 1_700_000_100),
            )
            .unwrap();
            run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
            run_git_ok(&alice, &["commit", "-m", "alice v2"], None)
                .await
                .unwrap();
            run_git_ok(&alice, &["push", "origin", "main"], None)
                .await
                .unwrap();

            // Bob re-verifies stale V1 at a LATER timestamp (`t=200`).
            crate::manuscript::save_manuscript_receipt(
                &bob,
                "main",
                "notes/paper.tex",
                &make_rec(&h1, "bob-stale-newer", 1_700_000_200),
            )
            .unwrap();

            let res = run_sync(
                &bob,
                &SyncOptions {
                    skip_source_fetch: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(
                matches!(res, SyncOutcome::Synced { pushed: true, .. }),
                "expected clean manuscript receipt merge, got {res:?}"
            );
            // Because `resolve_deferred_evidence` extracts thread_slug = "main" (not "_manuscripts"),
            // `cur_file_hash` matches `h2`, preferring Alice's receipt over Bob's newer stale V1 receipt!
            let merged =
                crate::manuscript::load_manuscript_receipt(&bob, "main", "notes/paper.tex")
                    .unwrap();
            assert_eq!(merged.file_hash, h2);
            assert_eq!(merged.reviewer, "alice-current");

            // A card literally slugged `manuscript-intro` still gets checked by `broken_locks_in_ref`.
            let card_p = bob.join("threads/main/cards/manuscript-intro.md");
            let card_raw = fs::read_to_string(&card_p).unwrap();
            fs::write(&card_p, card_raw.replace("## Statement", "## Statement\nMutated!")).unwrap();
            run_git_ok(&bob, &["add", "-A"], None).await.unwrap();
            run_git_ok(&bob, &["commit", "-m", "break lock on manuscript-intro"], None)
                .await
                .unwrap();
            let broken = broken_locks_in_ref(&bob, "HEAD").await;
            assert!(
                broken.contains("main/manuscript-intro"),
                "broken_locks_in_ref must detect broken locks on `manuscript-*` cards, got {broken:?}"
            );
        });
    }

    #[test]
    fn check_stageable_path_allows_root_formal_and_git_handles_non_ascii_paths() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            crate::workspace::init_workspace(
                root,
                "FormalUnicode",
                "main",
                crate::model::VerificationMode::Informal,
            )
            .unwrap();
            fs::create_dir_all(root.join("formal/.lake/build")).unwrap();
            fs::write(
                root.join("formal/Lemma.lean"),
                "theorem ok : True := trivial\n",
            )
            .unwrap();
            fs::write(root.join("formal/.lake/build/out.olean"), "bin").unwrap();

            assert!(
                check_stageable_path(root, "formal/Lemma.lean", true).is_ok(),
                "untracked formal/*.lean must be auto-stageable"
            );
            assert!(
                check_stageable_path(root, "formal/.lake/build/out.olean", true).is_err(),
                "formal/.lake caches must remain blocked"
            );

            run_git_ok(root, &["init", "-b", "main"], None)
                .await
                .unwrap();
            run_git_ok(root, &["config", "user.name", "Alice"], None)
                .await
                .unwrap();
            run_git_ok(root, &["config", "user.email", "alice@example.test"], None)
                .await
                .unwrap();
            run_git_ok(root, &["add", "-A"], None).await.unwrap();
            run_git_ok(root, &["commit", "-m", "init"], None)
                .await
                .unwrap();
            let base = run_git_ok(root, &["rev-parse", "HEAD"], None)
                .await
                .unwrap()
                .trim()
                .to_string();

            let accented_rel = "threads/main/notes/Erdős.tex";
            fs::create_dir_all(root.join("threads/main/notes")).unwrap();
            fs::write(root.join(accented_rel), "\\section{Erdős}\n").unwrap();
            run_git_ok(root, &["add", "--", accented_rel], None)
                .await
                .unwrap();
            run_git_ok(root, &["commit", "-m", "add accented note"], None)
                .await
                .unwrap();

            let commits = list_commits_range(root, &format!("{base}..HEAD"), 10).await;
            assert_eq!(commits.len(), 1);
            assert!(
                commits[0].files.iter().any(|f| f == accented_rel),
                "expected unescaped UTF-8 filename `{accented_rel}`, got {:?}",
                commits[0].files
            );

            let diff_names = run_git_ok(root, &["diff", "--name-only", &base, "HEAD"], None)
                .await
                .unwrap();
            assert!(
                diff_names.lines().any(|l| l == accented_rel),
                "diff --name-only must emit unescaped UTF-8 path, got {diff_names:?}"
            );
        });
    }
}
