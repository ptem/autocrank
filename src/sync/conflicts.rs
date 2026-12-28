use super::{
    ConflictSide, SyncConflict, SyncState, clear_sync_state, detect_default_branch,
    disk_state_fingerprint, format_conflict_bytes_for_display, head_sha,
    is_evidence_structured_kind, is_git_dir_path, is_valid_structured_json, load_sync_state,
    run_git_ok, save_sync_state, unmerged_paths_with_stages,
};
use crate::git::{git_show_bytes_opt, run_git_raw};
use crate::merge::{StructuredFileKind, classify_structured_path_in_repo, has_conflict_markers};
use crate::workspace::{atomic_write_bytes, safe_join};
use anyhow::{Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Read the `ours` and `theirs` contents for a currently conflicted path (for browser side-by-side UI).
pub async fn read_conflict_versions(
    root: &Path,
    rel_path: &str,
) -> Result<(Option<String>, Option<String>, Option<String>)> {
    if is_git_dir_path(rel_path) {
        bail!("refusing to read `.git/` path `{rel_path}`");
    }
    let full = safe_join(root, rel_path)?;
    let current = fs::read(&full).ok().map(format_conflict_bytes_for_display);
    let is_evidence =
        classify_structured_path_in_repo(root, rel_path).is_some_and(is_evidence_structured_kind);
    if is_evidence && crate::git::is_git_merge_in_progress(root) {
        let saved = load_sync_state(root);
        let unmerged = unmerged_paths_with_stages(root).await.unwrap_or_default();
        if let Some(ren) =
            resolve_renamed_evidence_sides(root, rel_path, saved.as_ref(), &unmerged).await
        {
            return Ok((
                ren.ours_bytes.map(format_conflict_bytes_for_display),
                ren.theirs_bytes.map(format_conflict_bytes_for_display),
                current,
            ));
        }
    }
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
    Ok((ours, theirs, current))
}

fn old_card_exists_for_ev(root: &Path, ev_rel: &str) -> bool {
    let Some(rest) = ev_rel.strip_prefix(".evidence/") else {
        return false;
    };
    let Some((thread, file)) = rest.split_once('/') else {
        return false;
    };
    let Some(slug) = file.strip_suffix(".json") else {
        return false;
    };
    root.join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{slug}.md"))
        .exists()
}

struct RenamedEvidenceSides {
    ours_bytes: Option<Vec<u8>>,
    theirs_bytes: Option<Vec<u8>>,
    rm_old_ev: Option<String>,
}

async fn resolve_renamed_evidence_sides(
    root: &Path,
    rel_path: &str,
    saved: Option<&SyncState>,
    unmerged: &BTreeMap<String, (bool, bool, bool)>,
) -> Option<RenamedEvidenceSides> {
    if let Some(st) = saved
        && st.conflicts.iter().any(|c| {
            c.path == rel_path
                && (c.reason.contains("collided with an unrelated receipt")
                    || c.reason
                        .contains("overlaps another move on the opposite branch"))
        })
    {
        return None;
    }
    let out = run_git_raw(root, &["merge-base", "--all", "HEAD", "MERGE_HEAD"], None)
        .await
        .ok()?;
    if !out.success() {
        return None;
    }
    let bases: Vec<&str> = out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if bases.len() != 1 {
        return None;
    }
    let renames = super::evidence::detect_card_ev_renames(root, Some(bases[0]), "MERGE_HEAD").await;
    // If `rel_path` has an `AA` (stage 2 & 3, no stage 1) conflict and is NOT an outgoing card in a
    // chain/swap, it is a rename/add collision whose index stages already hold the two sides.
    if let Some(&(has_base, has_ours, has_theirs)) = unmerged.get(rel_path)
        && !has_base
        && has_ours
        && has_theirs
        && !renames.contains_key(rel_path)
    {
        return None;
    }
    let all_new: BTreeSet<&str> = renames
        .values()
        .flat_map(|v| v.iter().map(|c| c.new_ev.as_str()))
        .collect();
    let ours_new: BTreeSet<&str> = renames
        .values()
        .flat_map(|v| {
            v.iter()
                .filter(|c| c.ours_renamed)
                .map(|c| c.new_ev.as_str())
        })
        .collect();
    let theirs_new: BTreeSet<&str> = renames
        .values()
        .flat_map(|v| {
            v.iter()
                .filter(|c| !c.ours_renamed)
                .map(|c| c.new_ev.as_str())
        })
        .collect();

    let matching: Vec<(&String, &Vec<super::evidence::CardEvRename>)> = renames
        .iter()
        .filter(|(_, cands)| cands.iter().any(|c| c.new_ev == rel_path))
        .collect();
    if matching.len() != 1 {
        return None;
    }
    let (old_ev, cands) = matching[0];
    let uniq_targets: BTreeSet<&str> = cands.iter().map(|c| c.new_ev.as_str()).collect();
    if uniq_targets.len() != 1 {
        return None;
    }
    let both_renamed =
        cands.iter().any(|c| c.ours_renamed) && cands.iter().any(|c| !c.ours_renamed);
    let rm_old_ev = (!all_new.contains(old_ev.as_str()) && !old_card_exists_for_ev(root, old_ev))
        .then(|| old_ev.clone());
    if both_renamed {
        let ours_bytes = git_show_bytes_opt(root, &format!("HEAD:{rel_path}")).await;
        let theirs_bytes = git_show_bytes_opt(root, &format!("MERGE_HEAD:{rel_path}")).await;
        return Some(RenamedEvidenceSides {
            ours_bytes,
            theirs_bytes,
            rm_old_ev,
        });
    }
    let ren = cands.first()?;
    let cross_side_incoming = if ren.ours_renamed {
        theirs_new.contains(old_ev.as_str())
    } else {
        ours_new.contains(old_ev.as_str())
    };
    let cross_side_outgoing = renames
        .get(rel_path)
        .is_some_and(|dst_cands| dst_cands.iter().any(|c| c.ours_renamed != ren.ours_renamed));
    if cross_side_incoming || cross_side_outgoing {
        return None;
    }
    let (ours_bytes, theirs_bytes) = if ren.ours_renamed {
        (
            git_show_bytes_opt(root, &format!("HEAD:{rel_path}")).await,
            git_show_bytes_opt(root, &format!("MERGE_HEAD:{old_ev}")).await,
        )
    } else {
        (
            git_show_bytes_opt(root, &format!("HEAD:{old_ev}")).await,
            git_show_bytes_opt(root, &format!("MERGE_HEAD:{rel_path}")).await,
        )
    };
    Some(RenamedEvidenceSides {
        ours_bytes,
        theirs_bytes,
        rm_old_ev,
    })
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
            "refusing to run `autocrank sync --resolve` inside an automated cook worker (`{}=1`): workers must not mutate sync state",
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
    let is_evidence =
        classify_structured_path_in_repo(root, rel_path).is_some_and(is_evidence_structured_kind);
    let (content_opt, rm_old_ev) = if is_evidence
        && let Some(ren) =
            resolve_renamed_evidence_sides(root, rel_path, saved.as_ref(), &unmerged).await
    {
        let bytes = match side {
            ConflictSide::Mine => ren.ours_bytes,
            ConflictSide::Theirs => ren.theirs_bytes,
        };
        (bytes, ren.rm_old_ev)
    } else {
        let bytes = match git_show_bytes_opt(root, &format!(":{stage}:{rel_path}")).await {
            Some(bytes) => Some(bytes),
            // Deferred structured conflicts (e.g. `both_changed` evidence files merged to stage 0
            // by git before semantic/parse checks rejected them) lack `:2:`/`:3:` index entries.
            None => git_show_bytes_opt(root, &format!("{fallback_ref}:{rel_path}")).await,
        };
        (bytes, None)
    };
    let action = match content_opt {
        Some(bytes) => {
            atomic_write_bytes(&full, &bytes)?;
            run_git_ok(root, &["add", "--", rel_path], None).await?;
            if let Some(old_ev) = rm_old_ev.as_deref() {
                let _ = fs::remove_file(root.join(old_ev));
                run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", old_ev], None).await?;
            }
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
                pull_only: false,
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
            "refusing to run `autocrank sync --abort` inside an automated cook worker (`{}=1`): workers must not mutate sync state",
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

pub(super) struct ResumeConflictScan {
    pub(super) still_conflicted: Vec<SyncConflict>,
    pub(super) ready_to_stage: Vec<String>,
    pub(super) deferred_evidence: Vec<(String, StructuredFileKind)>,
    pub(super) resolved_evidence: BTreeSet<String>,
}

/// Evaluate whether an edited `.evidence/` conflict file is now ready to stage or still broken.
/// Returns `true` if the path changed on disk relative to `paused_hashes` and was handled.
fn handle_edited_evidence_conflict(
    full: &Path,
    path: &str,
    kind: StructuredFileKind,
    has_ours: bool,
    has_theirs: bool,
    paused_hashes: Option<&BTreeMap<String, String>>,
    scan: &mut ResumeConflictScan,
) -> bool {
    let Some(paused_h) = paused_hashes.and_then(|m| m.get(path)) else {
        return false;
    };
    if disk_state_fingerprint(full) == *paused_h {
        return false;
    }
    if !full.exists() {
        scan.ready_to_stage.push(path.to_string());
        scan.resolved_evidence.insert(path.to_string());
    } else if let Ok(txt) = fs::read_to_string(full)
        && !has_conflict_markers(&txt)
        && is_valid_structured_json(kind, &txt)
    {
        scan.ready_to_stage.push(path.to_string());
        scan.resolved_evidence.insert(path.to_string());
    } else {
        scan.still_conflicted.push(SyncConflict {
            path: path.to_string(),
            reason: "edited evidence JSON still fails to parse cleanly".into(),
            has_ours,
            has_theirs,
        });
    }
    true
}

fn classify_unmerged_path(
    root: &Path,
    saved: Option<&SyncState>,
    path: &str,
    has_ours: bool,
    has_theirs: bool,
    scan: &mut ResumeConflictScan,
) {
    let full = root.join(path);
    let paused_hashes = saved.map(|s| &s.paused_hashes);
    if let Some(kind) = classify_structured_path_in_repo(root, path)
        && is_evidence_structured_kind(kind)
    {
        if handle_edited_evidence_conflict(
            &full,
            path,
            kind,
            has_ours,
            has_theirs,
            paused_hashes,
            scan,
        ) {
            return;
        }
        if !scan.resolved_evidence.contains(path) {
            scan.deferred_evidence.push((path.to_string(), kind));
        }
        return;
    }
    // Delete/modify (`DU`/`UD`) and delete/delete (`DD`) conflicts contain no `<<<<<<<`
    // markers on disk; keep paused until explicitly resolved (`--resolve` or `git add/rm`).
    if !(has_ours && has_theirs) {
        scan.still_conflicted.push(SyncConflict {
            path: path.to_string(),
            reason: "delete/modify conflict — resolve with Keep mine or Keep theirs".into(),
            has_ours,
            has_theirs,
        });
        return;
    }
    if !full.is_file() {
        scan.still_conflicted.push(SyncConflict {
            path: path.to_string(),
            reason: "conflicted file missing on disk — resolve with Keep mine or Keep theirs"
                .into(),
            has_ours,
            has_theirs,
        });
        return;
    }
    let Ok(bytes) = fs::read(&full) else {
        scan.still_conflicted.push(SyncConflict {
            path: path.to_string(),
            reason: "unreadable conflicted file on disk".into(),
            has_ours,
            has_theirs,
        });
        return;
    };
    let is_binary = bytes.contains(&0) || std::str::from_utf8(&bytes).is_err();
    if is_binary {
        let cur_fp = disk_state_fingerprint(&full);
        let changed = paused_hashes
            .and_then(|m| m.get(path))
            .is_some_and(|h| h != &cur_fp);
        if changed {
            scan.ready_to_stage.push(path.to_string());
        } else {
            scan.still_conflicted.push(SyncConflict {
                path: path.to_string(),
                reason: "binary conflict — resolve with Keep mine or Keep theirs".into(),
                has_ours,
                has_theirs,
            });
        }
        return;
    }
    if let Ok(txt) = std::str::from_utf8(&bytes)
        && has_conflict_markers(txt)
    {
        scan.still_conflicted.push(SyncConflict {
            path: path.to_string(),
            reason: "still contains unresolved `<<<<<<<` conflict markers".into(),
            has_ours,
            has_theirs,
        });
        return;
    }
    scan.ready_to_stage.push(path.to_string());
}

fn classify_saved_semantic_conflict(
    root: &Path,
    st: &SyncState,
    sc: &SyncConflict,
    scan: &mut ResumeConflictScan,
) {
    let full = root.join(&sc.path);
    if let Some(kind) = classify_structured_path_in_repo(root, &sc.path)
        && is_evidence_structured_kind(kind)
    {
        if scan.resolved_evidence.contains(&sc.path) {
            return;
        }
        if handle_edited_evidence_conflict(
            &full,
            &sc.path,
            kind,
            sc.has_ours,
            sc.has_theirs,
            Some(&st.paused_hashes),
            scan,
        ) {
            return;
        }
        if !scan.deferred_evidence.iter().any(|(p, _)| p == &sc.path) {
            scan.deferred_evidence.push((sc.path.clone(), kind));
        }
        return;
    }
    let cur_fp = disk_state_fingerprint(&full);
    let unchanged = st
        .paused_hashes
        .get(&sc.path)
        .is_none_or(|paused_h| cur_fp == *paused_h);
    let Some(txt) = full
        .is_file()
        .then(|| fs::read_to_string(&full).ok())
        .flatten()
    else {
        if unchanged {
            scan.still_conflicted.push(sc.clone());
        } else {
            scan.ready_to_stage.push(sc.path.clone());
        }
        return;
    };
    if has_conflict_markers(&txt) {
        scan.still_conflicted.push(SyncConflict {
            path: sc.path.clone(),
            reason: "still contains unresolved `<<<<<<<` conflict markers".into(),
            has_ours: sc.has_ours,
            has_theirs: sc.has_theirs,
        });
        return;
    }
    if unchanged {
        scan.still_conflicted.push(sc.clone());
        return;
    }
    if Path::new(&sc.path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        && toml::from_str::<toml::Value>(&txt).is_err()
    {
        scan.still_conflicted.push(SyncConflict {
            path: sc.path.clone(),
            reason: "edited TOML still fails to parse cleanly".into(),
            has_ours: sc.has_ours,
            has_theirs: sc.has_theirs,
        });
        return;
    }
    scan.ready_to_stage.push(sc.path.clone());
}

pub(super) fn collect_resume_conflicts(
    root: &Path,
    saved: Option<&SyncState>,
    unmerged: &BTreeMap<String, (bool, bool, bool)>,
) -> ResumeConflictScan {
    let mut scan = ResumeConflictScan {
        still_conflicted: Vec::new(),
        ready_to_stage: Vec::new(),
        deferred_evidence: Vec::new(),
        resolved_evidence: saved
            .map(|s| s.resolved_evidence.clone())
            .unwrap_or_default(),
    };
    for (path, (_, has_ours, has_theirs)) in unmerged {
        classify_unmerged_path(root, saved, path, *has_ours, *has_theirs, &mut scan);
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
            classify_saved_semantic_conflict(root, st, sc, &mut scan);
        }
    }
    scan
}
