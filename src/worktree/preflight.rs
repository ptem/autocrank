use super::ops::run_git_raw;
use crate::fsutil::resolve_executable_in_dirs;
use crate::merkle::CardKey;
use crate::model::CheckKind;
use crate::workspace::{Workspace, find_executable, safe_join};
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Serialize)]
pub struct PreflightIssue {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunnerPreflight {
    pub key: String,
    pub binary: String,
    pub found: bool,
    pub cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvPreflightReport {
    pub ok: bool,
    pub flake_present: bool,
    pub nix_present: bool,
    pub direnv_present: bool,
    pub runners: Vec<RunnerPreflight>,
    pub blockers: Vec<PreflightIssue>,
    pub warnings: Vec<PreflightIssue>,
}

fn nix_pkg_for_binary(bin: &str) -> Option<&'static str> {
    let base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin);
    match base {
        "python3" | "python" => Some("nixpkgs#python3"),
        "pdftoppm" | "pdftotext" => Some("nixpkgs#poppler-utils"),
        "lean" | "lake" => Some("nixpkgs#lean4"),
        "gp" => Some("nixpkgs#pari"),
        "sage" => Some("nixpkgs#sage"),
        "pdflatex" | "xelatex" | "lualatex" => Some("nixpkgs#texliveMedium"),
        "typst" => Some("nixpkgs#typst"),
        "git" => Some("nixpkgs#git"),
        _ => None,
    }
}

fn missing_binary_fix_hint(
    missing_bins: &[String],
    flake_present: bool,
    nix_present: bool,
    direnv_present: bool,
) -> String {
    if flake_present && nix_present {
        if direnv_present {
            "This repo has `flake.nix`. Run `direnv allow` and restart via `direnv exec . autocrank serve` (or `nix develop --command autocrank serve`).".into()
        } else {
            "This repo has `flake.nix`. Restart via `nix develop --command autocrank serve`.".into()
        }
    } else if nix_present {
        let mut pkgs: Vec<&str> = missing_bins
            .iter()
            .filter_map(|b| nix_pkg_for_binary(b))
            .collect();
        pkgs.sort();
        pkgs.dedup();
        if !pkgs.is_empty() {
            format!(
                "Restart inside `nix shell {} --command autocrank serve` (or add a `flake.nix` using `mkResearchShell`).",
                pkgs.join(" ")
            )
        } else {
            format!(
                "Provide `{}` on PATH before running `autocrank serve`, or update `[runners]` in `project.toml`.",
                missing_bins.join(", ")
            )
        }
    } else {
        format!(
            "Install `{}` on PATH or update `[runners]` in `project.toml`.",
            missing_bins.join(", ")
        )
    }
}

/// Deterministically verify that the host environment has every check runner binary, script file,
/// and core tool needed to execute `cook`/`swarm` on `targets`. Zero LLM tokens are spent.
pub fn inspect_targets_env_preflight(
    ws: &Workspace,
    targets: &[(String, String)],
) -> EnvPreflightReport {
    let flake_present = ws.root.join("flake.nix").is_file();
    let nix_present = find_executable("nix").is_some();
    let direnv_present = find_executable("direnv").is_some();
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if find_executable("git").is_none() {
        blockers.push(PreflightIssue {
            code: "missing_git".into(),
            message: "`git` is not on PATH (required for isolated worktrees).".into(),
            fix_hint: Some(missing_binary_fix_hint(
                &["git".into()],
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards: Vec::new(),
        });
    }

    // Track (runner_key, binary) -> set of card keys requiring it
    let mut runner_cards: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut runner_card_dirs: BTreeMap<(String, String, String), Vec<PathBuf>> = BTreeMap::new();
    let mut unconfigured_runners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut missing_files: Vec<(String, String)> = Vec::new();

    for (th_slug, card_id) in targets {
        let Some(td) = ws.threads.get(th_slug) else {
            continue;
        };
        let Some(doc) = td.claims.get(card_id) else {
            continue;
        };
        let card_key = format!("{th_slug}/{card_id}");
        for spec in &doc.frontmatter.checks {
            let check_path = match safe_join(&td.dir, &spec.path) {
                Ok(p) => p,
                Err(_) => {
                    missing_files.push((card_key.clone(), spec.path.clone()));
                    continue;
                }
            };
            if !check_path.is_file() {
                missing_files.push((card_key.clone(), spec.path.clone()));
            }
            match spec.kind {
                CheckKind::FormalProof => {
                    let key = spec.runner.clone().unwrap_or_else(|| "lean".into());
                    let cmd = match ws.resolve_runner(td, &key) {
                        Some(c) => Some(c),
                        None if spec.runner.is_none() || key == "lean" => {
                            Some(vec!["lake".into(), "env".into(), "lean".into()])
                        }
                        None => None,
                    };
                    if let Some(bin) = cmd
                        .as_ref()
                        .and_then(|c| c.first())
                        .filter(|b| !b.trim().is_empty())
                    {
                        let lean_wd =
                            crate::lean::resolve_lean_workdir(&ws.root, &td.dir, &check_path);
                        runner_card_dirs
                            .entry((key.clone(), bin.clone(), card_key.clone()))
                            .or_default()
                            .push(lean_wd);
                        runner_cards
                            .entry((key, bin.clone()))
                            .or_default()
                            .insert(card_key.clone());
                    } else {
                        unconfigured_runners
                            .entry(key)
                            .or_default()
                            .insert(card_key.clone());
                    }
                }
                CheckKind::Falsification | CheckKind::Sanity => {
                    let key = spec.runner.clone().unwrap_or_else(|| {
                        check_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("sh")
                            .to_string()
                    });
                    if let Some(cmd) = ws.resolve_runner(td, &key)
                        && let Some(bin) = cmd.first().filter(|b| !b.trim().is_empty())
                    {
                        runner_cards
                            .entry((key, bin.clone()))
                            .or_default()
                            .insert(card_key.clone());
                    } else {
                        unconfigured_runners
                            .entry(key)
                            .or_default()
                            .insert(card_key.clone());
                    }
                }
            }
        }
    }

    let mut runners = Vec::new();
    let mut missing_bins_by_bin: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((key, bin), cards_set) in runner_cards {
        let found = cards_set.iter().all(|ck| {
            let mut dirs: Vec<&Path> = Vec::new();
            if let Some(extra) = runner_card_dirs.get(&(key.clone(), bin.clone(), ck.clone())) {
                dirs.extend(extra.iter().map(PathBuf::as_path));
            }
            if let Some(td_dir) = ck
                .split_once('/')
                .and_then(|(t, _)| ws.threads.get(t))
                .map(|td| td.dir.as_path())
            {
                dirs.push(td_dir);
            }
            dirs.push(ws.root.as_path());
            resolve_executable_in_dirs(&bin, &dirs).is_some()
        });
        let cards: Vec<String> = cards_set.iter().cloned().collect();
        if !found {
            missing_bins_by_bin
                .entry(bin.clone())
                .or_default()
                .extend(cards_set);
        }
        runners.push(RunnerPreflight {
            key,
            binary: bin,
            found,
            cards,
        });
    }

    for (bin, cards_set) in &missing_bins_by_bin {
        let cards: Vec<String> = cards_set.iter().cloned().collect();
        let mut all_missing: Vec<String> = missing_bins_by_bin.keys().cloned().collect();
        if ws
            .library
            .index
            .sources
            .values()
            .any(|s| s.expects_pdf_blob())
            && find_executable("pdftoppm").is_none()
        {
            all_missing.push("pdftoppm".into());
        }
        blockers.push(PreflightIssue {
            code: format!("missing_runner:{bin}"),
            message: format!(
                "Check runner `{bin}` is not on PATH (required by {}).",
                cards.join(", ")
            ),
            fix_hint: Some(missing_binary_fix_hint(
                &all_missing,
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards,
        });
    }

    for (key, cards_set) in unconfigured_runners {
        let cards: Vec<String> = cards_set.into_iter().collect();
        blockers.push(PreflightIssue {
            code: format!("unconfigured_runner:{key}"),
            message: format!(
                "No runner configured for `.{key}` in `project.toml` or `thread.toml` (required by {}).",
                cards.join(", ")
            ),
            fix_hint: Some(format!(
                "Add `{key} = [\"...\"]` under `[runners]` in `project.toml`."
            )),
            cards,
        });
    }

    for (card_key, rel_path) in missing_files {
        blockers.push(PreflightIssue {
            code: "missing_check_file".into(),
            message: format!(
                "Declared check script `{rel_path}` on `{card_key}` does not exist on disk."
            ),
            fix_hint: Some("Fix the path in card frontmatter or create the missing script.".into()),
            cards: vec![card_key],
        });
    }

    if ws
        .library
        .index
        .sources
        .values()
        .any(|s| s.expects_pdf_blob())
        && find_executable("pdftoppm").is_none()
    {
        warnings.push(PreflightIssue {
            code: "missing_pdftoppm".into(),
            message: "`pdftoppm` is not on PATH — workers cannot inspect PDF pages via `autocrank source render-page`.".into(),
            fix_hint: Some(missing_binary_fix_hint(
                &["pdftoppm".into()],
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards: Vec::new(),
        });
    }

    EnvPreflightReport {
        ok: blockers.is_empty(),
        flake_present,
        nix_present,
        direnv_present,
        runners,
        blockers,
        warnings,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GitPreflightReport {
    pub is_git_repo: bool,
    pub has_head: bool,
    pub in_git_operation: Option<String>,
    pub identity_configured: bool,
    pub stageable_paths: Vec<String>,
    pub target_dirty_paths: Vec<String>,
    pub target_dirty_cards: Vec<String>,
    pub target_dirty_by_card: BTreeMap<String, Vec<String>>,
    pub skipped_tracked: Vec<(String, String)>,
    pub staged_blocked: Vec<(String, String)>,
    pub untracked_ignored_count: usize,
    pub can_one_click_commit: bool,
    pub blockers: Vec<PreflightIssue>,
    pub auto_land_blockers: Vec<PreflightIssue>,
    pub warnings: Vec<PreflightIssue>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitWorkspaceOutcome {
    pub committed: bool,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub files_committed: Vec<String>,
    pub skipped_tracked: Vec<(String, String)>,
}

pub(crate) fn norm_rel_path(path: &str) -> String {
    crate::fsutil::normalize_rel_path_lexical(path)
}

pub(super) fn summarize_paths(paths: &[String], max_show: usize) -> String {
    if paths.len() <= max_show {
        paths.join(", ")
    } else {
        format!(
            "{} (+{} more)",
            paths[..max_show].join(", "),
            paths.len() - max_show
        )
    }
}

async fn git_identity_configured(root: &Path) -> bool {
    let env_nonempty = |k: &str| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty());
    let cfg_name = run_git_raw(root, &["config", "user.name"])
        .await
        .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty());
    let cfg_email = run_git_raw(root, &["config", "user.email"])
        .await
        .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty());
    let author_ok = (cfg_name || env_nonempty("GIT_AUTHOR_NAME"))
        && (cfg_email || env_nonempty("GIT_AUTHOR_EMAIL") || env_nonempty("EMAIL"));
    let committer_ok = (cfg_name || env_nonempty("GIT_COMMITTER_NAME"))
        && (cfg_email || env_nonempty("GIT_COMMITTER_EMAIL") || env_nonempty("EMAIL"));
    author_ok && committer_ok
}

fn collect_target_relevant_paths(ws: &Workspace, th_slug: &str, card_id: &str) -> BTreeSet<String> {
    crate::workspace_ops::collect_card_prereq_paths(
        ws,
        [CardKey::new(th_slug, card_id)],
        crate::workspace_ops::PrereqPathOptions {
            include_global_configs: true,
            include_thread_configs: true,
            include_evidence: true,
            include_routes: true,
            ..crate::workspace_ops::PrereqPathOptions::default()
        },
    )
    .paths
}

/// Async Git readiness preflight for Swarm and Cook worktrees.
/// Kept separate from `inspect_targets_env_preflight` so server startup stays quiet and non-blocking.
pub async fn inspect_git_preflight(
    ws: &Workspace,
    targets: &[(String, String)],
) -> GitPreflightReport {
    let mut blockers = Vec::new();
    let mut auto_land_blockers = Vec::new();
    let mut warnings = Vec::new();

    let Some(git_dirs) = crate::git::resolve_git_dirs(&ws.root) else {
        blockers.push(PreflightIssue {
            code: "missing_git_repo".into(),
            message: "This workspace is not a Git repository (Cook requires Git worktrees).".into(),
            fix_hint: Some(
                "Run `git init -b main && git add -A && git commit -m init` in the workspace root."
                    .into(),
            ),
            cards: Vec::new(),
        });
        return GitPreflightReport {
            is_git_repo: false,
            has_head: false,
            in_git_operation: None,
            identity_configured: false,
            stageable_paths: Vec::new(),
            target_dirty_paths: Vec::new(),
            target_dirty_cards: Vec::new(),
            target_dirty_by_card: BTreeMap::new(),
            skipped_tracked: Vec::new(),
            staged_blocked: Vec::new(),
            untracked_ignored_count: 0,
            can_one_click_commit: false,
            blockers,
            auto_land_blockers,
            warnings,
        };
    };

    if let Some(op) = crate::git::detect_in_progress_git_op(&git_dirs.git_dir) {
        blockers.push(PreflightIssue {
            code: "git_operation_in_progress".into(),
            message: format!("A Git {op} is currently in progress in this workspace."),
            fix_hint: Some(format!(
                "Finish or abort the active {op} (or open the Sync tab) before cooking or committing."
            )),
            cards: Vec::new(),
        });
        return GitPreflightReport {
            is_git_repo: true,
            has_head: run_git_raw(&ws.root, &["rev-parse", "--verify", "HEAD"])
                .await
                .is_ok_and(|o| o.success()),
            in_git_operation: Some(op),
            identity_configured: git_identity_configured(&ws.root).await,
            stageable_paths: Vec::new(),
            target_dirty_paths: Vec::new(),
            target_dirty_cards: Vec::new(),
            target_dirty_by_card: BTreeMap::new(),
            skipped_tracked: Vec::new(),
            staged_blocked: Vec::new(),
            untracked_ignored_count: 0,
            can_one_click_commit: false,
            blockers,
            auto_land_blockers,
            warnings,
        };
    }

    let has_head = run_git_raw(&ws.root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_ok_and(|o| o.success());
    let identity_configured = git_identity_configured(&ws.root).await;

    let wt = match crate::sync::scan_working_tree(&ws.root).await {
        Ok(w) => w,
        Err(e) => {
            blockers.push(PreflightIssue {
                code: "git_status_failed".into(),
                message: format!("Failed to inspect Git working tree: {e}"),
                fix_hint: Some("Check `git status` in the workspace root.".into()),
                cards: Vec::new(),
            });
            return GitPreflightReport {
                is_git_repo: true,
                has_head,
                in_git_operation: None,
                identity_configured,
                stageable_paths: Vec::new(),
                target_dirty_paths: Vec::new(),
                target_dirty_cards: Vec::new(),
                target_dirty_by_card: BTreeMap::new(),
                skipped_tracked: Vec::new(),
                staged_blocked: Vec::new(),
                untracked_ignored_count: 0,
                can_one_click_commit: false,
                blockers,
                auto_land_blockers,
                warnings,
            };
        }
    };

    let mut stageable_set: BTreeSet<String> = BTreeSet::new();
    for p in &wt.stage_add {
        stageable_set.insert(norm_rel_path(p));
    }
    for p in &wt.stage_rm {
        stageable_set.insert(norm_rel_path(p));
    }
    let stageable_paths: Vec<String> = stageable_set.into_iter().collect();
    let skipped_tracked = wt.skipped_tracked;
    let staged_blocked = wt.staged_blocked;
    let untracked_ignored_count = wt.skipped.len().saturating_sub(skipped_tracked.len());

    let can_one_click_commit =
        identity_configured && staged_blocked.is_empty() && !stageable_paths.is_empty();

    if !identity_configured {
        blockers.push(PreflightIssue {
            code: "git_missing_identity".into(),
            message: "Git author/committer identity (`user.name` and `user.email`) is not configured (required for worktree commits).".into(),
            fix_hint: Some(
                "Run `git config --global user.name \"Your Name\"` and `git config --global user.email \"you@example.com\"`."
                    .into(),
            ),
            cards: Vec::new(),
        });
    }

    if !staged_blocked.is_empty() {
        let names: Vec<String> = staged_blocked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        let reset_paths: Vec<&str> = staged_blocked.iter().map(|(p, _)| p.as_str()).collect();
        blockers.push(PreflightIssue {
            code: "git_staged_blocked".into(),
            message: format!(
                "Blocked file(s) are staged in the Git index: {}.",
                names.join(", ")
            ),
            fix_hint: Some(format!(
                "Unstage them with `git reset HEAD -- {}` before committing or launching.",
                reset_paths.join(" ")
            )),
            cards: Vec::new(),
        });
    }

    if !skipped_tracked.is_empty() {
        let names: Vec<String> = skipped_tracked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        blockers.push(PreflightIssue {
            code: "git_skipped_tracked".into(),
            message: format!(
                "Modified tracked file(s) excluded from auto-commit: {}.",
                names.join(", ")
            ),
            fix_hint: Some(
                "Commit, revert, or untrack these files manually in Git before launching.".into(),
            ),
            cards: Vec::new(),
        });
    }

    let mut target_dirty_paths: Vec<String> = Vec::new();
    let mut target_dirty_cards: Vec<String> = Vec::new();
    let mut target_dirty_by_card: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if !has_head {
        let n = stageable_paths.len();
        let file_w = if n == 1 { "file" } else { "files" };
        let hint = if can_one_click_commit {
            format!(
                "Click \"Commit workspace ({n})\" to create the initial commit ({n} {file_w}), or run `git add -A && git commit -m init`."
            )
        } else if !identity_configured {
            "Configure Git identity (`git config --global user.name \"Your Name\"` and `user.email`), then create an initial commit.".into()
        } else {
            "Run `git add -A && git commit -m init` in the workspace root.".into()
        };
        blockers.push(PreflightIssue {
            code: "git_no_commits".into(),
            message: "Git repository has no commits yet (worktrees require at least one commit)."
                .into(),
            fix_hint: Some(hint),
            cards: Vec::new(),
        });
    } else {
        let mut all_dirty: BTreeSet<String> = stageable_paths.iter().cloned().collect();
        for (p, _) in &skipped_tracked {
            all_dirty.insert(norm_rel_path(p));
        }

        let mut target_dirty_set: BTreeSet<String> = BTreeSet::new();
        let mut affected_cards_set: BTreeSet<String> = BTreeSet::new();
        for (th_slug, card_id) in targets {
            let rel_set = collect_target_relevant_paths(ws, th_slug, card_id);
            let mut card_paths: Vec<String> = Vec::new();
            for dp in &all_dirty {
                if rel_set.contains(dp) {
                    target_dirty_set.insert(dp.clone());
                    card_paths.push(dp.clone());
                }
            }
            if !card_paths.is_empty() {
                let ck = format!("{th_slug}/{card_id}");
                affected_cards_set.insert(ck.clone());
                target_dirty_by_card.insert(ck, card_paths);
            }
        }
        target_dirty_paths = target_dirty_set.iter().cloned().collect();
        target_dirty_cards = affected_cards_set.into_iter().collect();

        if !target_dirty_paths.is_empty() {
            let n = stageable_paths.len();
            let file_w = if n == 1 { "file" } else { "files" };
            let hint = if can_one_click_commit {
                format!(
                    "Click \"Commit workspace ({n})\" to commit {n} workspace {file_w}, or commit manually in Git."
                )
            } else if !identity_configured {
                "Configure Git identity (`git config --global user.name \"Your Name\"` and `user.email`), then commit your changes.".into()
            } else {
                "Commit or stash your uncommitted changes before launching.".into()
            };
            blockers.push(PreflightIssue {
                code: "git_uncommitted_targets".into(),
                message: format!(
                    "Uncommitted changes affect selected target(s) ({}): isolated worktrees branch from HEAD and would miss them.",
                    summarize_paths(&target_dirty_paths, 3)
                ),
                fix_hint: Some(hint),
                cards: target_dirty_cards.clone(),
            });
        }

        if !stageable_paths.is_empty() {
            let n = stageable_paths.len();
            let file_w = if n == 1 { "file" } else { "files" };
            let autoland_hint = if can_one_click_commit {
                format!(
                    "Click \"Commit workspace ({n})\" ({n} {file_w}), commit manually, or uncheck Auto-land."
                )
            } else if !identity_configured {
                "Configure Git identity and commit manually, or uncheck Auto-land.".into()
            } else {
                "Commit or stash changes manually, or uncheck Auto-land.".into()
            };
            auto_land_blockers.push(PreflightIssue {
                code: "git_uncommitted_autoland".into(),
                message: format!(
                    "Uncommitted workspace changes ({}) will block auto-landing into main.",
                    summarize_paths(&stageable_paths, 3)
                ),
                fix_hint: Some(autoland_hint),
                cards: Vec::new(),
            });

            let other_dirty: Vec<String> = stageable_paths
                .iter()
                .filter(|p| !target_dirty_set.contains(*p))
                .cloned()
                .collect();
            if !other_dirty.is_empty() {
                let n_other = other_dirty.len();
                let other_w = if n_other == 1 { "file" } else { "files" };
                warnings.push(PreflightIssue {
                    code: "git_uncommitted_other".into(),
                    message: format!(
                        "Working tree has {n_other} unrelated uncommitted workspace {other_w} ({}); isolated worktrees run from HEAD.",
                        summarize_paths(&other_dirty, 3)
                    ),
                    fix_hint: Some(
                        "Commit workspace changes if you want worktrees to include them.".into(),
                    ),
                    cards: Vec::new(),
                });
            }
        }
    }

    GitPreflightReport {
        is_git_repo: true,
        has_head,
        in_git_operation: None,
        identity_configured,
        stageable_paths,
        target_dirty_paths,
        target_dirty_cards,
        target_dirty_by_card,
        skipped_tracked,
        staged_blocked,
        untracked_ignored_count,
        can_one_click_commit,
        blockers,
        auto_land_blockers,
        warnings,
    }
}

/// Safely commit allowlisted workspace changes (never sweeping pre-staged blocked files,
/// never finalizing an in-progress merge, and enforcing structural + identity checks).
pub async fn commit_workspace_changes_checked(
    ws_root: &Path,
    sync_lock: &AsyncMutex<()>,
    evidence_lock: Option<&AsyncMutex<()>>,
    active_swarm_wave_id: Option<&str>,
    custom_message: Option<&str>,
) -> Result<CommitWorkspaceOutcome> {
    let _guard = sync_lock.lock().await;
    let _ev_guard = match evidence_lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };

    if let Some(wave_id) = active_swarm_wave_id {
        bail!("Cannot commit workspace changes while Cook run `{wave_id}` is running.");
    }

    let Some(git_dirs) = crate::git::resolve_git_dirs(ws_root) else {
        bail!("This workspace is not a Git repository.");
    };
    if let Some(op) = crate::git::detect_in_progress_git_op(&git_dirs.git_dir) {
        bail!("A Git {op} is currently in progress; finish or abort it before committing.");
    }
    if !git_identity_configured(ws_root).await {
        bail!(
            "Git author identity is not configured. Run:\n  git config --global user.name \"Your Name\"\n  git config --global user.email \"you@example.com\""
        );
    }

    let (hard_errs, _) =
        crate::sync::check_structural_gate(ws_root, &crate::sync::RemoteBrokenLocks::new(), false);
    if !hard_errs.is_empty() {
        bail!(
            "Cannot commit due to workspace structural error(s):\n  - {}",
            hard_errs.join("\n  - ")
        );
    }

    let wt = crate::sync::scan_working_tree(ws_root).await?;
    if !wt.staged_blocked.is_empty() {
        let names: Vec<String> = wt
            .staged_blocked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        bail!(
            "Blocked file(s) are staged in the Git index: {}. Unstage them with `git reset HEAD -- ...` first.",
            names.join(", ")
        );
    }

    if wt.stage_add.is_empty() && wt.stage_rm.is_empty() {
        return Ok(CommitWorkspaceOutcome {
            committed: false,
            commit_sha: None,
            commit_message: None,
            files_committed: Vec::new(),
            skipped_tracked: wt.skipped_tracked,
        });
    }

    let has_head = run_git_raw(ws_root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_ok_and(|o| o.success());

    if !wt.stage_add.is_empty() {
        let mut add_args = vec!["add", "--"];
        add_args.extend(wt.stage_add.iter().map(String::as_str));
        let out = run_git_raw(ws_root, &add_args).await?;
        if !out.success() {
            bail!("git add failed: {}", out.stderr.trim());
        }
    }
    if !wt.stage_rm.is_empty() {
        let mut rm_args = vec!["rm", "-f", "--ignore-unmatch", "--"];
        rm_args.extend(wt.stage_rm.iter().map(String::as_str));
        let out = run_git_raw(ws_root, &rm_args).await?;
        if !out.success() {
            bail!("git rm failed: {}", out.stderr.trim());
        }
    }

    let custom_msg = custom_message.map(str::trim).filter(|s| !s.is_empty());
    let msg = if let Some(m) = custom_msg {
        m.to_string()
    } else {
        let raw_msg = crate::sync::generate_math_commit_message(&wt, &[]);
        if !has_head {
            raw_msg
                .strip_prefix("sync: ")
                .map(|rest| format!("init: {rest}"))
                .unwrap_or_else(|| "init: initial autocrank workspace".into())
        } else {
            raw_msg
                .strip_prefix("sync: ")
                .map(|rest| format!("workspace: {rest}"))
                .unwrap_or(raw_msg)
        }
    };

    let mut all_paths: Vec<String> = wt
        .stage_add
        .iter()
        .chain(wt.stage_rm.iter())
        .cloned()
        .collect();
    all_paths.sort();
    all_paths.dedup();

    let commit_out = if has_head {
        // `--only -- <paths>` guarantees pre-staged files outside the allowlist are never swept in.
        let mut cargs = vec!["commit", "-m", msg.as_str(), "--only", "--"];
        cargs.extend(all_paths.iter().map(String::as_str));
        run_git_raw(ws_root, &cargs).await?
    } else {
        run_git_raw(ws_root, &["commit", "-m", msg.as_str()]).await?
    };

    if !commit_out.success() {
        let combined = format!("{}\n{}", commit_out.stdout, commit_out.stderr);
        if combined.to_ascii_lowercase().contains("nothing to commit") {
            return Ok(CommitWorkspaceOutcome {
                committed: false,
                commit_sha: None,
                commit_message: None,
                files_committed: Vec::new(),
                skipped_tracked: wt.skipped_tracked,
            });
        }
        let detail = if commit_out.stderr.trim().is_empty() {
            commit_out.stdout.trim()
        } else {
            commit_out.stderr.trim()
        };
        bail!("git commit failed: {detail}");
    }

    let sha = run_git_raw(ws_root, &["rev-parse", "--short", "HEAD"])
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string());

    Ok(CommitWorkspaceOutcome {
        committed: true,
        commit_sha: sha,
        commit_message: Some(msg),
        files_committed: all_paths,
        skipped_tracked: wt.skipped_tracked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, VerificationMode};
    use crate::test_support::{git_ok, init_git_repo};
    use crate::workspace::{create_card, init_workspace};
    use std::fs;

    #[test]
    fn env_preflight_reports_missing_check_script_and_missing_runner_binary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "pf-env", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        fs::write(
            root.join("project.toml"),
            "name = \"pf-env\"\n\n[runners]\nfake = [\"autocrank_nonexistent_runner_xyz\"]\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"missing-script\"\nkind = \"falsification\"\npath = \"checks/does_not_exist.fake\"\nrunner = \"fake\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let report = inspect_targets_env_preflight(&ws, &[("t1".into(), "c1".into())]);
        let codes: Vec<&str> = report.blockers.iter().map(|b| b.code.as_str()).collect();
        assert!(
            codes.contains(&"missing_check_file"),
            "expected missing_check_file blocker, got {codes:?}"
        );
        assert!(
            codes.contains(&"missing_runner:autocrank_nonexistent_runner_xyz"),
            "expected missing_runner blocker, got {codes:?}"
        );
    }

    #[test]
    fn env_preflight_passes_when_check_script_and_runner_exist() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "pf-ok", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        fs::write(
            root.join("project.toml"),
            "name = \"pf-ok\"\n\n[runners]\nsh = [\"sh\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        fs::write(root.join("threads/t1/checks/ok.sh"), "exit 0\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"ok-sh\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let report = inspect_targets_env_preflight(&ws, &[("t1".into(), "c1".into())]);
        assert!(
            report.blockers.is_empty(),
            "expected zero blockers, got {:?}",
            report.blockers
        );
    }

    #[tokio::test]
    async fn git_preflight_counts_ignored_untracked_files_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "pf-ign", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        init_git_repo(root);
        fs::write(root.join(".gitignore"), "*.scratch\n").unwrap();
        git_ok(root, &["add", "."]);
        git_ok(root, &["commit", "-m", "init"]);

        // Create both an ignored scratch file and an allowlisted untracked file.
        fs::write(root.join("temp.scratch"), "ignored").unwrap();
        let ws = Workspace::load(root).unwrap();
        let report = inspect_git_preflight(&ws, &[("t1".into(), "c1".into())]).await;
        assert!(
            report.blockers.is_empty(),
            "ignored untracked files must not block preflight: {:?}",
            report.blockers
        );
        assert_eq!(report.untracked_ignored_count, 0);

        // Now create a non-gitignored file outside allowlisted workspace paths (e.g. stray.tmp).
        fs::write(root.join("stray.tmp"), "untracked").unwrap();
        let report2 = inspect_git_preflight(&ws, &[("t1".into(), "c1".into())]).await;
        assert!(report2.blockers.is_empty());
        assert_eq!(
            report2.untracked_ignored_count, 1,
            "stray non-allowlisted untracked file should be counted as untracked_ignored_count"
        );
    }
}
