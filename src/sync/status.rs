use super::{
    CommitBrief, GIT_PROBE_TIMEOUT_SECS, SyncConflict, SyncNavIndicator, SyncStatus, UpstreamProbe,
    load_sync_state, run_git_ok, scan_working_tree, unmerged_paths_with_stages,
};
use crate::git::run_git_raw;
use crate::merge::classify_structured_path;
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

pub(super) async fn detect_default_branch(root: &Path, current_branch: &str) -> String {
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
    for prefix in ["refs/remotes/origin/", "refs/heads/"] {
        for cand in ["main", "master"] {
            if ref_exists(root, &format!("{prefix}{cand}")).await {
                return cand.to_string();
            }
        }
    }
    current_branch.to_string()
}

pub(super) async fn ref_exists(root: &Path, full_ref: &str) -> bool {
    run_git_raw(root, &["show-ref", "--verify", "--quiet", full_ref], None)
        .await
        .is_ok_and(|o| o.success())
}

pub(super) async fn head_sha(root: &Path) -> Option<String> {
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

pub(crate) enum QuickSyncRefState {
    Resolved(SyncNavIndicator),
    NeedRevList {
        local_sha: String,
        remote_sha: String,
        remote_ref: String,
    },
}

pub(crate) fn quick_sync_check_refs(root: &Path) -> QuickSyncRefState {
    let Some(dirs) = crate::git::resolve_git_dirs(root) else {
        return QuickSyncRefState::Resolved(SyncNavIndicator::Clean);
    };
    if dirs.git_dir.join("MERGE_HEAD").is_file() {
        return QuickSyncRefState::Resolved(SyncNavIndicator::Conflict);
    }
    let Ok(head_raw) = fs::read_to_string(dirs.git_dir.join("HEAD")) else {
        return QuickSyncRefState::Resolved(SyncNavIndicator::Clean);
    };
    let Some(branch) = head_raw.trim().strip_prefix("ref: refs/heads/") else {
        return QuickSyncRefState::Resolved(SyncNavIndicator::Clean);
    };
    let local_sha =
        crate::git::read_ref_sha_fast(&dirs.common_dir, &format!("refs/heads/{branch}"));
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let remote_sha = crate::git::read_ref_sha_fast(&dirs.common_dir, &remote_ref);
    if let (Some(l), Some(r)) = (local_sha, remote_sha)
        && l != r
    {
        return QuickSyncRefState::NeedRevList {
            local_sha: l,
            remote_sha: r,
            remote_ref,
        };
    }
    QuickSyncRefState::Resolved(SyncNavIndicator::Clean)
}

pub(crate) async fn count_behind_remote_ref_async(
    root: &Path,
    remote_ref: &str,
) -> SyncNavIndicator {
    match crate::git::count_behind_ref_async(root, remote_ref).await {
        Some(n) if n > 0 => SyncNavIndicator::Behind(n),
        _ => SyncNavIndicator::Clean,
    }
}

#[cfg(test)]
pub(super) async fn quick_sync_indicator_async(root: &Path) -> SyncNavIndicator {
    match quick_sync_check_refs(root) {
        QuickSyncRefState::Resolved(ind) => ind,
        QuickSyncRefState::NeedRevList { remote_ref, .. } => {
            count_behind_remote_ref_async(root, &remote_ref).await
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

pub(super) async fn rev_list_ahead_behind(root: &Path, left: &str, right: &str) -> (usize, usize) {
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

pub(super) async fn list_commits_range(root: &Path, range: &str, limit: usize) -> Vec<CommitBrief> {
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

pub(super) async fn latest_commit_on(root: &Path, rev: &str) -> Option<CommitBrief> {
    list_commits_range(root, rev, 1).await.into_iter().next()
}

pub(super) fn compute_overlap_paths(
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
    let git_probe = run_git_raw(root, &["rev-parse", "--is-inside-work-tree"], None).await;
    let git_missing = match &git_probe {
        Err(e) => e.chain().any(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::NotFound)
        }),
        Ok(_) => false,
    };
    let is_git = git_probe.is_ok_and(|o| o.success() && o.stdout.trim() == "true");
    if !is_git {
        return SyncStatus {
            git_missing,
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
            paused_pull_only: false,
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
    let paused_pull_only = in_merge && saved.as_ref().is_some_and(|s| s.pull_only);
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
        git_missing: false,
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
        paused_pull_only,
        conflicts,
        dirty_paths,
        skipped_paths: wt.skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{git_ok, init_git_repo_and_commit};
    use tempfile::tempdir;

    #[tokio::test]
    async fn detect_default_branch_prefers_origin_master_over_local_main() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("README.md"), "hi\n").unwrap();
        init_git_repo_and_commit(root, "init");
        let sha = git_ok(root, &["rev-parse", "HEAD"]).trim().to_string();
        git_ok(root, &["update-ref", "refs/remotes/origin/master", &sha]);
        assert_eq!(detect_default_branch(root, "feature").await, "master");
    }
}
