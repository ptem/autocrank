use super::{MAX_AUTO_STAGE_BYTES, run_git_ok};
use crate::git::{parse_porcelain_z, run_git_raw};
use anyhow::{Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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
                    | "out"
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
        p.starts_with(".autocrank-tx-")
            || matches!(
                *p,
                ".direnv"
                    | ".autocrank"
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
                let is_compiled =
                    (parts.len() >= 4 && parts[0] == "threads" && parts[2] == "notes")
                        || (parts.len() >= 3 && parts[0] == "manuscripts");
                if !is_compiled {
                    return Err(
                        "raw PDF outside threads/*/notes/ or manuscripts/ — use `autocrank source add <file>` instead"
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
                | "spools.toml"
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
            || norm.starts_with("manuscripts/")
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
    for entry in parse_porcelain_z(out.as_bytes()) {
        let xy = entry.xy;
        let path = entry.path.as_str();
        let rename_old = if xy[0] == b'R' || xy[1] == b'R' {
            entry.orig_path.as_deref()
        } else {
            None
        };
        let is_untracked = entry.untracked;
        let is_staged = xy[0] != b' ' && xy[0] != b'?';
        let is_deleted = xy[1] == b'D' || (xy == *b"D " && !root.join(path).exists());
        match check_stageable_path(root, path, is_untracked) {
            Ok(()) => {
                if is_deleted {
                    res.stage_rm.push(entry.path);
                } else {
                    res.stage_add.push(entry.path);
                }
                if let Some(old_p) = rename_old
                    && !root.join(old_p).exists()
                {
                    res.stage_rm.push(old_p.to_string());
                }
            }
            Err(reason) => {
                if !is_untracked {
                    res.skipped_tracked
                        .push((entry.path.clone(), reason.clone()));
                }
                if is_staged {
                    res.staged_blocked
                        .push((entry.path.clone(), reason.clone()));
                }
                res.skipped.push((entry.path, reason));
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

pub(super) async fn ensure_no_local_staged_blocked_during_merge(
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

pub(super) async fn stage_unstaged_allowlisted_repairs(root: &Path) -> Result<()> {
    let out = run_git_ok(root, &["status", "--porcelain=v1", "-z", "-uall"], None).await?;
    let mut stage_add: Vec<String> = Vec::new();
    let mut stage_rm: Vec<String> = Vec::new();
    for entry in parse_porcelain_z(out.as_bytes()) {
        let xy = entry.xy;
        // Skip unmerged entries and cleanly staged merge entries with no working-tree edits.
        if xy.contains(&b'U') || xy == *b"AA" || xy == *b"DD" {
            continue;
        }
        let is_untracked = entry.untracked;
        let has_worktree_change = is_untracked || xy[1] != b' ';
        if !has_worktree_change {
            continue;
        }
        let path = entry.path.as_str();
        if check_stageable_path(root, path, is_untracked).is_ok() {
            let is_deleted = xy[1] == b'D' || !root.join(path).exists();
            if is_deleted {
                stage_rm.push(entry.path);
            } else {
                stage_add.push(entry.path);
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

pub(super) type UnmergedStageOids = (Option<String>, Option<String>, Option<String>);

pub(super) async fn unmerged_stage_oids(
    root: &Path,
) -> Result<BTreeMap<String, UnmergedStageOids>> {
    let out = run_git_ok(root, &["ls-files", "-u", "-z"], None).await?;
    let mut map: BTreeMap<String, UnmergedStageOids> = BTreeMap::new();
    for item in out.split('\0').filter(|s| !s.is_empty()) {
        let Some((meta, path)) = item.split_once('\t') else {
            continue;
        };
        let mut parts = meta.split_whitespace();
        let _mode = parts.next();
        let Some(oid) = parts.next() else {
            continue;
        };
        let Some(stage) = parts.next().and_then(|s| s.parse::<u8>().ok()) else {
            continue;
        };
        let entry = map.entry(path.to_string()).or_insert((None, None, None));
        match stage {
            1 => entry.0 = Some(oid.to_string()),
            2 => entry.1 = Some(oid.to_string()),
            3 => entry.2 = Some(oid.to_string()),
            _ => {}
        }
    }
    Ok(map)
}

pub(super) async fn unmerged_paths_with_stages(
    root: &Path,
) -> Result<BTreeMap<String, (bool, bool, bool)>> {
    Ok(unmerged_stage_oids(root)
        .await?
        .into_iter()
        .map(|(p, (s1, s2, s3))| (p, (s1.is_some(), s2.is_some(), s3.is_some())))
        .collect())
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
