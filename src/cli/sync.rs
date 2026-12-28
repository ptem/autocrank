use crate::cli::resolve_root;
use crate::sync;
use anyhow::{Result, anyhow, bail};
use std::path::PathBuf;

pub(crate) struct SyncCliArgs {
    pub status: bool,
    pub abort: bool,
    pub resolve: Option<String>,
    pub keep: Option<String>,
    pub allow_broken_lock: bool,
    pub pull_only: bool,
    pub no_pull_main: bool,
    pub no_fetch_sources: bool,
}

fn print_sync_status(st: &sync::SyncStatus) -> Result<()> {
    if st.git_missing {
        bail!("`git` executable not found on PATH. Install Git to use `autocrank sync`.");
    }
    if !st.is_git_repo {
        println!("Not a Git repository.");
        return Ok(());
    }
    println!(
        "Branch: {} (default: {}, origin: {})",
        st.branch.as_deref().unwrap_or("(detached)"),
        st.default_branch.as_deref().unwrap_or("unknown"),
        st.origin_display.as_deref().unwrap_or("missing")
    );
    if st.has_remote_branch {
        println!(
            "Upstream (cached): {} ahead, {} behind",
            st.ahead_count, st.behind_count
        );
    }
    if !st.overlap_paths.is_empty() {
        println!(
            "Potential conflict overlap: {}",
            st.overlap_paths.join(", ")
        );
    }
    if st.in_merge_conflict {
        println!("Sync status: PAUSED ({} conflict(s))", st.conflicts.len());
        for c in &st.conflicts {
            println!("  [CONFLICT] {}: {}", c.path, c.reason);
        }
        println!(
            "Resolve via `autocrank sync --resolve <path> --keep mine|theirs` (or edit/ask your agent), then run `autocrank sync` (or `autocrank sync --abort`)."
        );
    } else {
        println!(
            "Local workspace changes ready to sync: {}",
            st.dirty_paths.len()
        );
        for p in st.dirty_paths.iter().take(15) {
            println!("  ~ {p}");
        }
        if st.dirty_paths.len() > 15 {
            println!("  ... (+{} more)", st.dirty_paths.len() - 15);
        }
    }
    if !st.skipped_paths.is_empty() {
        println!("Skipped (not auto-staged): {}", st.skipped_paths.len());
        for (p, why) in st.skipped_paths.iter().take(10) {
            println!("  - {p} ({why})");
        }
    }
    Ok(())
}

pub(crate) async fn run_sync_command(cli_root: Option<PathBuf>, args: SyncCliArgs) -> Result<()> {
    let root = resolve_root(cli_root)?;
    if args.status {
        let st = sync::get_sync_status(&root).await;
        return print_sync_status(&st);
    }
    if args.abort {
        let msg = sync::abort_sync(&root).await?;
        println!("{msg}");
        return Ok(());
    }
    if let Some(ref rel_path) = args.resolve {
        let side_str = args.keep.as_deref().ok_or_else(|| {
            anyhow!("`--resolve <path>` requires `--keep mine` or `--keep theirs`")
        })?;
        let side = match side_str.trim().to_ascii_lowercase().as_str() {
            "mine" | "ours" => sync::ConflictSide::Mine,
            "theirs" | "remote" => sync::ConflictSide::Theirs,
            other => {
                bail!("invalid `--keep` value `{other}` (expected `mine` or `theirs`)")
            }
        };
        let msg = sync::resolve_sync_conflict(&root, rel_path, side).await?;
        println!("{msg}");
        println!("Run `autocrank sync` once all conflicts are resolved to complete sync.");
        return Ok(());
    }

    let opts = sync::SyncOptions {
        allow_broken_lock: args.allow_broken_lock,
        pull_default_into_branch: !args.no_pull_main,
        pull_only: args.pull_only,
        skip_source_fetch: args.no_fetch_sources,
    };
    match sync::run_sync(&root, &opts).await? {
        sync::SyncOutcome::Synced {
            branch,
            committed_message,
            pushed,
            auto_resolved,
            skipped_files,
            warnings,
            changelog,
        } => {
            println!(
                "Synced branch `{branch}` ({}).",
                if pushed {
                    "pushed to origin"
                } else {
                    "local merge only"
                }
            );
            if let Some(msg) = committed_message {
                println!("  Committed: {}", msg.lines().next().unwrap_or(&msg));
            }
            if !auto_resolved.is_empty() {
                println!("  Auto-merged: {}", auto_resolved.join(", "));
            }
            for w in &warnings {
                println!("  [warn] {w}");
            }
            if !skipped_files.is_empty() {
                println!("  Skipped (not auto-staged):");
                for (p, why) in skipped_files.iter().take(8) {
                    println!("    - {p} ({why})");
                }
            }
            if changelog.is_empty() {
                println!("  Incoming changes: up to date.");
            } else {
                println!("  Incoming math changelog:");
                for c in &changelog.added_cards {
                    println!("    + card {c}");
                }
                for c in &changelog.removed_cards {
                    println!("    - card {c}");
                }
                for c in &changelog.newly_stale {
                    println!("    ! STALE {c}");
                }
                for c in &changelog.state_changes {
                    println!("    ~ {c}");
                }
                for c in &changelog.added_conventions {
                    println!("    + convention {c}");
                }
                for s in &changelog.added_sources {
                    println!("    + source {s}");
                }
                for s in &changelog.hydrated_sources {
                    println!("    [fetched] {s}");
                }
                for w in &changelog.hydrate_warnings {
                    println!("    [warn] {w}");
                }
                if !changelog.missing_local_pdfs.is_empty() {
                    println!(
                        "    Missing local PDF(s) (run `autocrank source fetch --from <dir>`):"
                    );
                    for m in &changelog.missing_local_pdfs {
                        println!("      - {m}");
                    }
                }
            }
        }
        sync::SyncOutcome::Conflicts {
            branch,
            auto_resolved,
            conflicts,
            skipped_files,
        } => {
            println!(
                "Sync paused on `{branch}`: {} conflict(s) need resolution (nothing was pushed).",
                conflicts.len()
            );
            if !auto_resolved.is_empty() {
                println!("  Auto-merged cleanly: {}", auto_resolved.join(", "));
            }
            for c in &conflicts {
                println!("  [CONFLICT] {}: {}", c.path, c.reason);
            }
            if !skipped_files.is_empty() {
                println!(
                    "  Skipped (not auto-staged): {} file(s)",
                    skipped_files.len()
                );
            }
            println!("\nNext steps:");
            println!(
                "  1. Resolve each file (edit in browser/editor, ask Claude/Codex to combine them, or run:"
            );
            println!("       autocrank sync --resolve <path> --keep mine|theirs");
            let finish_hint = if opts.pull_only {
                "finish the pull"
            } else {
                "finish and push"
            };
            println!(
                "  2. Run `autocrank sync` again to {finish_hint} (or `autocrank sync --abort` to cancel)."
            );
            bail!("sync paused due to {} conflict(s)", conflicts.len());
        }
    }
    Ok(())
}
