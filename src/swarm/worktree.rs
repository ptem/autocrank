use super::preflight::{norm_rel_path, summarize_paths};
use crate::cook::worktree_lock;
use crate::merge::{StructuredFileKind, classify_structured_path_in_repo};
use crate::model::{StatementAction, StatementHistoryEntry};
use crate::workspace::Workspace;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub(super) struct StatementHistoryCommit<'a> {
    pub from_statement_hash: Option<String>,
    pub to_statement_hash: String,
    pub action: StatementAction,
    pub reason: String,
    pub fidelity: Option<String>,
    pub commit_msg: &'a str,
}

pub(super) async fn commit_statement_history_entry(
    ws_post: &Workspace,
    ws_root: &Path,
    thread: &str,
    card: &str,
    spec: StatementHistoryCommit<'_>,
) -> Result<()> {
    let StatementHistoryCommit {
        from_statement_hash,
        to_statement_hash,
        action,
        reason,
        fidelity,
        commit_msg,
    } = spec;
    let landed_sha = run_git_raw(ws_root, &["rev-parse", "HEAD"])
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());
    ws_post.update_evidence_strict(thread, card, |ev| {
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash,
            to_statement_hash,
            recorded_at: Utc::now(),
            action,
            reason: Some(reason),
            fidelity,
            git_sha: landed_sha,
        });
        Ok(())
    })?;
    let ev_rel = format!(".evidence/{thread}/{card}.json");
    let add_out = run_git_raw(ws_root, &["add", "--", &ev_rel]).await?;
    if !add_out.success() {
        bail!("failed to stage `{ev_rel}`: {}", add_out.stderr.trim());
    }
    let commit_out = run_git_raw(ws_root, &["commit", "-m", commit_msg]).await?;
    if !commit_out.success() {
        bail!("{}", commit_out.stderr.trim());
    }
    Ok(())
}

#[derive(Debug)]
pub enum LandResult {
    Landed(String),
    Conflict(String),
}

pub(super) struct GitOut {
    pub(super) code: i32,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

impl GitOut {
    pub(super) fn success(&self) -> bool {
        self.code == 0
    }
}

pub(super) async fn run_git_raw(dir: &Path, args: &[&str]) -> Result<GitOut> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    Ok(GitOut {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

async fn list_worktrees(ws_root: &Path) -> Result<Vec<(PathBuf, Option<String>)>> {
    let out = run_git_raw(ws_root, &["worktree", "list", "--porcelain"]).await?;
    if !out.success() {
        bail!("git worktree list failed: {}", out.stderr.trim());
    }
    let mut entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_branch: Option<String> = None;
    for line in out.stdout.lines() {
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
    if let Some(p) = cur_path.take() {
        entries.push((p, cur_branch.take()));
    }
    Ok(entries)
}

/// Returns true iff `candidate` resolves strictly inside `ws_root/.autocrank-worktrees/`
/// (preventing any caller from ever removing `ws_root` or an external directory).
pub(crate) fn is_strictly_inside_autocrank_worktrees(ws_root: &Path, candidate: &Path) -> bool {
    let wt_base = ws_root.join(".autocrank-worktrees");
    let Ok(canon_base) = std::fs::canonicalize(&wt_base) else {
        return false;
    };
    let Ok(canon_cand) = std::fs::canonicalize(candidate) else {
        return false;
    };
    canon_cand.starts_with(&canon_base) && canon_cand != canon_base
}

pub(super) async fn cleanup_worktree_and_branch(
    ws_root: &Path,
    branch: Option<&str>,
    worktree: Option<&Path>,
) -> Result<()> {
    let _wt_guard = worktree_lock().lock().await;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(wt) = worktree {
        candidates.push(wt.to_path_buf());
    }
    if let Some(br) = branch
        && !br.trim().is_empty()
        && !br.starts_with('-')
        && let Ok(wts) = list_worktrees(ws_root).await
    {
        for (wt_path, wt_br) in wts {
            if wt_br.as_deref() == Some(br) && !candidates.contains(&wt_path) {
                candidates.push(wt_path);
            }
        }
    }

    for wt in &candidates {
        if is_strictly_inside_autocrank_worktrees(ws_root, wt) {
            if let Some(wt_str) = wt.to_str() {
                let _ =
                    run_git_raw(ws_root, &["worktree", "remove", "--force", "--", wt_str]).await;
            }
            if wt.exists() && is_strictly_inside_autocrank_worktrees(ws_root, wt) {
                let _ = tokio::fs::remove_dir_all(wt).await;
            }
        }
    }
    let _ = run_git_raw(ws_root, &["worktree", "prune"]).await;
    if let Some(br) = branch
        && !br.trim().is_empty()
        && !br.starts_with('-')
    {
        let del = run_git_raw(ws_root, &["branch", "-D", "--", br]).await?;
        if !del.success() {
            let still_exists = run_git_raw(
                ws_root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{br}"),
                ],
            )
            .await
            .is_ok_and(|o| o.success());
            if still_exists {
                bail!("failed to delete branch `{br}`: {}", del.stderr.trim());
            }
        }
    }
    Ok(())
}

/// Remove orphaned `.autocrank-worktrees/swarm-*` worktrees (and their `swarm/*` branches)
/// ONLY when they have zero commits ahead of `HEAD` and a completely clean working tree.
pub async fn prune_untouched_swarm_worktrees(ws_root: &Path) -> usize {
    let Ok(entries) = list_worktrees(ws_root).await else {
        return 0;
    };

    let mut pruned = 0usize;
    for (wt_path, branch_opt) in entries {
        if !is_strictly_inside_autocrank_worktrees(ws_root, &wt_path) {
            continue;
        }
        let Some(branch) = branch_opt.filter(|b| b.starts_with("swarm/")) else {
            continue;
        };
        let ahead = run_git_raw(
            ws_root,
            &["rev-list", "--count", &format!("HEAD..{branch}")],
        )
        .await
        .ok()
        .filter(|o| o.code == 0)
        .and_then(|o| o.stdout.trim().parse::<u64>().ok());
        if ahead != Some(0) {
            continue;
        }
        let clean = run_git_raw(&wt_path, &["status", "--porcelain", "-uall"])
            .await
            .ok()
            .is_some_and(|o| o.code == 0 && o.stdout.trim().is_empty());
        if !clean {
            continue;
        }
        if cleanup_worktree_and_branch(ws_root, Some(&branch), Some(&wt_path))
            .await
            .is_ok()
        {
            pruned += 1;
        }
    }
    pruned
}

/// Safely land a swarm card branch into the main working tree:
/// 1. Refuses if the main working tree has uncommitted changes (leaves branch intact).
/// 2. Attempts `git merge --no-edit <branch>`.
/// 3. If conflicts are strictly confined to structured registry TOMLs (`conventions.toml`,
///    `routes.toml`, `sources.toml`, `library/index.toml`) or `.evidence/<t>/<card>.json`,
///    resolves them deterministically via `crate::merge`.
/// 4. On any unresolvable conflict, runs `git merge --abort` so the working tree stays spotless
///    and preserves the swarm branch for manual inspection or later landing.
pub async fn land_branch_into_workspace(
    ws_root: &Path,
    branch: &str,
    worktree: Option<&Path>,
) -> Result<LandResult> {
    land_branch_into_workspace_with_options(ws_root, branch, worktree, false).await
}

async fn check_linked_worktree_before_cleanup(
    worktree: Option<&Path>,
    ahead_is_zero: bool,
) -> Result<Option<String>> {
    let Some(wt_dir) = worktree else {
        return Ok(None);
    };
    if !wt_dir.is_dir() {
        return Ok(None);
    }
    if ahead_is_zero {
        let st = run_git_raw(wt_dir, &["status", "--porcelain", "-uall", "-z"]).await?;
        if !st.success() {
            return Ok(Some(format!(
                "Failed to inspect linked worktree status before cleanup: {}",
                st.stderr.trim()
            )));
        }
        if !st.stdout.is_empty() {
            return Ok(Some(
                "Linked worktree has uncommitted changes with zero commits ahead of HEAD; inspect or discard manually.".into(),
            ));
        }
        return Ok(None);
    }

    // For `ahead > 0`, refuse to discard any uncommitted tracked/staged edits OR untracked
    // workspace/evidence files, while still tolerating intentional root scratch helpers (e.g.
    // `rewrite.py`) left unstaged by `stage_and_commit_worker_changes`.
    let tracked_st = run_git_raw(
        wt_dir,
        &["status", "--porcelain", "--untracked-files=no", "-z"],
    )
    .await?;
    if !tracked_st.success() {
        return Ok(Some(format!(
            "Failed to inspect linked worktree status before landing: {}",
            tracked_st.stderr.trim()
        )));
    }
    if !tracked_st.stdout.is_empty() {
        return Ok(Some(
            "Linked worktree has uncommitted tracked/staged changes; inspect or commit before landing."
                .into(),
        ));
    }

    let all_st = run_git_raw(wt_dir, &["status", "--porcelain", "-uall", "-z"]).await?;
    if !all_st.success() {
        return Ok(Some(format!(
            "Failed to inspect linked worktree untracked files before landing: {}",
            all_st.stderr.trim()
        )));
    }
    let mut dirty_ws_untracked: Vec<String> = Vec::new();
    let entries: Vec<&str> = all_st
        .stdout
        .split('\0')
        .filter(|s| !s.is_empty())
        .collect();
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
        if xy == "??" {
            let norm = norm_rel_path(path);
            let is_ws_path = norm.starts_with(".evidence/")
                || norm.starts_with("threads/")
                || norm.starts_with("library/")
                || norm.starts_with("manuscripts/")
                || matches!(
                    norm.as_str(),
                    "project.toml"
                        | "conventions.toml"
                        | "drivers.toml"
                        | "lakefile.toml"
                        | "lakefile.lean"
                        | "lean-toolchain"
                );
            if is_ws_path {
                dirty_ws_untracked.push(norm);
            }
        }
    }
    if !dirty_ws_untracked.is_empty() {
        return Ok(Some(format!(
            "Linked worktree has uncommitted workspace/evidence file(s) ({}); inspect before landing.",
            summarize_paths(&dirty_ws_untracked, 3)
        )));
    }
    Ok(None)
}

pub async fn land_branch_into_workspace_with_options(
    ws_root: &Path,
    branch: &str,
    worktree: Option<&Path>,
    keep_branch: bool,
) -> Result<LandResult> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        bail!("invalid branch name `{branch}`");
    }
    let branch_ref = format!("refs/heads/{branch}");
    let verify = run_git_raw(ws_root, &["rev-parse", "--verify", &branch_ref]).await?;
    if !verify.success() {
        bail!("unknown local branch `{branch}`");
    }

    let wt = crate::sync::scan_working_tree(ws_root).await?;
    if !wt.stage_add.is_empty()
        || !wt.stage_rm.is_empty()
        || !wt.skipped_tracked.is_empty()
        || !wt.staged_blocked.is_empty()
    {
        return Ok(LandResult::Conflict(
            "Main working tree has uncommitted changes; commit or stash before landing.".into(),
        ));
    }

    let delete_branch_opt = if keep_branch { None } else { Some(branch) };

    let ahead = run_git_raw(
        ws_root,
        &["rev-list", "--count", &format!("HEAD..{branch_ref}")],
    )
    .await?;
    if ahead.success() && ahead.stdout.trim() == "0" {
        if let Some(reason) = check_linked_worktree_before_cleanup(worktree, true).await? {
            return Ok(LandResult::Conflict(reason));
        }
        let mut msg = "Already up to date".to_string();
        if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await {
            msg = format!("{msg} (cleanup warning: {e})");
        }
        return Ok(LandResult::Landed(msg));
    }
    if let Some(reason) = check_linked_worktree_before_cleanup(worktree, false).await? {
        return Ok(LandResult::Conflict(reason));
    }

    let mb_out = run_git_raw(ws_root, &["merge-base", "HEAD", &branch_ref]).await?;
    if !mb_out.success() || mb_out.stdout.trim().is_empty() {
        return Ok(LandResult::Conflict(format!(
            "Branch `{branch}` shares no common ancestor with HEAD"
        )));
    }
    let merge_base = mb_out.stdout.trim().to_string();

    let ours_changed: BTreeSet<String> = run_git_raw(
        ws_root,
        &["diff", "--name-only", "-z", &format!("{merge_base}..HEAD")],
    )
    .await?
    .stdout
    .split('\0')
    .filter(|s| !s.is_empty())
    .map(String::from)
    .collect();
    if ours_changed.is_empty() {
        let ff = run_git_raw(ws_root, &["merge", "--ff-only", &branch_ref]).await?;
        if ff.success() {
            let mut msg = "Merged cleanly".to_string();
            if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await
            {
                msg = format!("{msg} (cleanup warning: {e})");
            }
            return Ok(LandResult::Landed(msg));
        }
    }

    let theirs_changed: BTreeSet<String> = run_git_raw(
        ws_root,
        &[
            "diff",
            "--name-only",
            "-z",
            &format!("{merge_base}..{branch_ref}"),
        ],
    )
    .await?
    .stdout
    .split('\0')
    .filter(|s| !s.is_empty())
    .map(String::from)
    .collect();
    let both_changed: BTreeSet<String> = ours_changed
        .intersection(&theirs_changed)
        .cloned()
        .collect();

    // Run 3-way merge without committing yet so structured registries and `.evidence/` JSON files
    // always go through semantic 3-way merging whenever modified on BOTH sides (even if Git's
    // text merger exited 0 on disjoint hunks). Wrap the entire post-merge body so ANY conflict or
    // `?` error runs `git merge --abort` once in one place.
    let merge = run_git_raw(ws_root, &["merge", "--no-commit", "--no-ff", &branch_ref]).await?;
    let merge_res: Result<LandResult> = async {
        let unmerged_out =
            run_git_raw(ws_root, &["diff", "--name-only", "--diff-filter=U", "-z"]).await?;
        let unmerged: Vec<String> = unmerged_out
            .stdout
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        if !merge.success() && unmerged.is_empty() {
            let msg = if merge.stderr.trim().is_empty() {
                merge.stdout.trim().to_string()
            } else {
                merge.stderr.trim().to_string()
            };
            return Ok(LandResult::Conflict(format!("Merge failed: {msg}")));
        }

        let mut structured_candidates: BTreeSet<String> = unmerged.iter().cloned().collect();
        for rel in &both_changed {
            if classify_structured_path_in_repo(ws_root, rel).is_some() {
                structured_candidates.insert(rel.clone());
            }
        }

        let mut toml_paths = Vec::new();
        let mut deferred_evidence = Vec::new();
        let mut non_structured = Vec::new();
        for rel in &unmerged {
            if classify_structured_path_in_repo(ws_root, rel).is_none() {
                non_structured.push(rel.clone());
            }
        }
        for rel in &structured_candidates {
            let Some(kind) = classify_structured_path_in_repo(ws_root, rel) else {
                continue;
            };
            match kind {
                StructuredFileKind::ConventionsToml
                | StructuredFileKind::SourcesToml
                | StructuredFileKind::RoutesToml
                | StructuredFileKind::ThreadToml => toml_paths.push((rel.clone(), kind)),
                StructuredFileKind::CardEvidenceJson
                | StructuredFileKind::ManuscriptReceiptJson
                | StructuredFileKind::ManuscriptSlotReceiptJson
                | StructuredFileKind::ExcerptReceiptJson => {
                    deferred_evidence.push((rel.clone(), kind));
                }
            }
        }

        if !non_structured.is_empty() {
            return Ok(LandResult::Conflict(format!(
                "Merge conflict in {}",
                non_structured.join(", ")
            )));
        }

        let mut auto_resolved = Vec::new();
        let mut conflicts = Vec::new();

        // Resolve TOML registry files first so post-merge Merkle hashes include merged conventions.
        for (rel, kind) in &toml_paths {
            crate::sync::resolve_structured_toml_path(
                ws_root,
                &merge_base,
                &branch_ref,
                rel,
                *kind,
                &mut auto_resolved,
                &mut conflicts,
            )
            .await?;
            if let Some(c) = conflicts.first() {
                return Ok(LandResult::Conflict(format!(
                    "Conflict in {}: {}",
                    c.path, c.reason
                )));
            }
        }

        // Resolve card, manuscript, and excerpt evidence JSON files using post-merge workspace hashes.
        crate::sync::resolve_deferred_evidence(
            ws_root,
            Some(&merge_base),
            &branch_ref,
            &deferred_evidence,
            &mut auto_resolved,
            &mut conflicts,
        )
        .await?;
        if let Some(c) = conflicts.first() {
            return Ok(LandResult::Conflict(format!(
                "Conflict in {}: {}",
                c.path, c.reason
            )));
        }

        let commit = run_git_raw(ws_root, &["commit", "--no-edit"]).await?;
        if !commit.success() {
            return Ok(LandResult::Conflict(format!(
                "Merge commit failed: {}",
                commit.stderr.trim()
            )));
        }

        if auto_resolved.is_empty() {
            Ok(LandResult::Landed("Merged cleanly".into()))
        } else {
            Ok(LandResult::Landed(format!(
                "Merged cleanly (auto-merged {})",
                auto_resolved.join(", ")
            )))
        }
    }
    .await;

    let mut landed_msg = match merge_res {
        Ok(LandResult::Landed(msg)) => msg,
        Ok(LandResult::Conflict(mut reason)) => {
            if let Some(warn) = abort_merge_best_effort(ws_root).await {
                reason = format!("{reason} ({warn})");
            }
            return Ok(LandResult::Conflict(reason));
        }
        Err(e) => {
            if let Some(warn) = abort_merge_best_effort(ws_root).await {
                return Err(e.context(warn));
            }
            return Err(e);
        }
    };

    if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await {
        landed_msg = format!("{landed_msg} (cleanup warning: {e})");
    }
    Ok(LandResult::Landed(landed_msg))
}

/// Abort a failed in-progress merge cleanly even when structured TOML/evidence resolution
/// already modified tracked files (where `git merge --abort` exits 128).
async fn abort_merge_best_effort(ws_root: &Path) -> Option<String> {
    if !crate::git::is_git_merge_in_progress(ws_root) {
        return None;
    }
    if let Ok(r) = run_git_raw(ws_root, &["merge", "--abort"]).await
        && r.success()
        && !crate::git::is_git_merge_in_progress(ws_root)
    {
        return None;
    }
    if let Ok(r) = run_git_raw(ws_root, &["reset", "--merge"]).await
        && r.success()
        && !crate::git::is_git_merge_in_progress(ws_root)
    {
        return None;
    }
    if let Ok(r) = run_git_raw(ws_root, &["reset", "--hard", "HEAD"]).await
        && r.success()
        && !crate::git::is_git_merge_in_progress(ws_root)
    {
        return None;
    }
    Some("warning: MERGE_HEAD could not be cleared automatically; run `git merge --abort` or `git reset --hard HEAD`".into())
}
