use super::stage::{UnmergedStageOids, unmerged_stage_oids};
use super::{SyncConflict, run_git_ok, run_git_raw};
use crate::library::excerpt_verify_hash;
use crate::manuscript::{
    ManuscriptSlotReceiptsFile, ManuscriptVerifyReceipt, compute_all_slot_fingerprints,
    inspect_manuscript, manuscript_slug_from_slot_receipt_path,
};
use crate::merge::{
    EvidenceMergeCtx, MergeOutcome, StructuredFileKind, merge_evidence_3way,
    merge_excerpt_receipt_3way, merge_manuscript_3way, merge_manuscript_slot_receipts_3way,
};
use crate::merkle::{
    WorkspaceEvaluation, current_check_file_hashes, evaluate_workspace_with_all_legacy, sha256_file,
};
use crate::model::{CheckSpec, EvidenceFile, ExcerptVerifyReceipt};
use crate::workspace::{Workspace, atomic_write_bytes, safe_join};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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

struct JsonMergeSink<'a> {
    auto_resolved: &'a mut Vec<String>,
    remaining_conflicts: &'a mut Vec<SyncConflict>,
    paths_to_add: Vec<String>,
    paths_to_rm: Vec<String>,
}

fn apply_json_merge_outcome<T: serde::Serialize>(
    sink: &mut JsonMergeSink<'_>,
    full: &Path,
    path: &str,
    outcome: MergeOutcome<T>,
    has_ours: bool,
    has_theirs: bool,
    rm_old_on_clean: Option<String>,
) -> Result<()> {
    match outcome {
        MergeOutcome::Clean(merged) => {
            let body = serde_json::to_string_pretty(&merged)? + "\n";
            atomic_write_bytes(full, body.as_bytes())?;
            sink.paths_to_add.push(path.to_string());
            sink.auto_resolved.push(path.to_string());
            if let Some(old_ev) = rm_old_on_clean {
                sink.paths_to_rm.push(old_ev);
            }
        }
        MergeOutcome::Deleted => {
            let _ = fs::remove_file(full);
            sink.paths_to_rm.push(path.to_string());
            sink.auto_resolved.push(format!("{path} (deleted)"));
            if let Some(old_ev) = rm_old_on_clean {
                sink.paths_to_rm.push(old_ev);
            }
        }
        MergeOutcome::Conflict { reasons } => {
            sink.remaining_conflicts.push(SyncConflict {
                path: path.to_string(),
                reason: reasons.join("; "),
                has_ours,
                has_theirs,
            });
        }
    }
    Ok(())
}

fn parse_json_triple<T: serde::de::DeserializeOwned>(
    base_txt: &Option<String>,
    ours_txt: &Option<String>,
    theirs_txt: &Option<String>,
    path: &str,
    sink: &mut JsonMergeSink<'_>,
) -> Option<(Option<T>, Option<T>, Option<T>)> {
    match (
        parse_opt_json::<T>(base_txt, "base", path),
        parse_opt_json::<T>(ours_txt, "ours", path),
        parse_opt_json::<T>(theirs_txt, "theirs", path),
    ) {
        (Ok(b), Ok(o), Ok(t)) => Some((b, o, t)),
        (rb, ro, rt) => {
            let reasons: Vec<String> = [rb.err(), ro.err(), rt.err()]
                .into_iter()
                .flatten()
                .collect();
            sink.remaining_conflicts.push(SyncConflict {
                path: path.to_string(),
                reason: reasons.join("; "),
                has_ours: ours_txt.is_some(),
                has_theirs: theirs_txt.is_some(),
            });
            None
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct CardEvRename {
    pub(super) old_ev: String,
    pub(super) new_ev: String,
    pub(super) ours_renamed: bool,
    /// `true` when the renaming side also created a fresh unrelated card/receipt at `old_ev`.
    pub(super) old_ev_reused: bool,
}

fn extract_evidence_identity_hashes(ev: &EvidenceFile) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut push = |s: &str| {
        if !s.is_empty() {
            ids.insert(s.to_string());
        }
    };
    if let Some(ref r) = ev.referee {
        push(&r.claim_hash);
    }
    for p in &ev.referee_passes {
        push(&p.claim_hash);
    }
    for h in &ev.referee_history {
        push(&h.claim_hash);
    }
    for c in ev.checks.values() {
        push(&c.claim_hash);
    }
    if let Some(ref hs) = ev.human_signoff {
        push(&hs.claim_hash);
    }
    if let Some(ref ls) = ev.locked_statement_hash {
        push(ls);
    }
    if let Some(ref li) = ev.locked_interface_hash {
        push(li);
    }
    ids
}

fn card_ev_path_from_card_rel(card_rel: &str) -> Option<String> {
    let rest = card_rel.strip_prefix("threads/")?;
    let (thread, after_t) = rest.split_once("/cards/")?;
    if thread.is_empty() || thread.contains('/') || after_t.contains('/') {
        return None;
    }
    let card = after_t.strip_suffix(".md")?;
    if card.is_empty() {
        return None;
    }
    Some(format!(".evidence/{thread}/{card}.json"))
}

fn is_card_ev_rel(ev_rel: &str) -> bool {
    let Some(rest) = ev_rel.strip_prefix(".evidence/") else {
        return false;
    };
    let Some((thread, fname)) = rest.split_once('/') else {
        return false;
    };
    !thread.is_empty()
        && !thread.starts_with('_')
        && !fname.contains('/')
        && Path::new(fname)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(super) async fn detect_card_ev_renames(
    root: &Path,
    merge_base: Option<&str>,
    target_ref: &str,
) -> BTreeMap<String, Vec<CardEvRename>> {
    let mut by_old: BTreeMap<String, Vec<CardEvRename>> = BTreeMap::new();
    let Some(mb) = merge_base else {
        return by_old;
    };
    for (side_ref, ours_renamed) in [("HEAD", true), (target_ref, false)] {
        let range = format!("{mb}..{side_ref}");
        // Use `-B -M` so chained moves (`B -> C` + `A -> B`) and swaps (`A <-> B`) are surfaced
        // even when a destination path still exists post-merge.
        let Ok(out) = run_git_raw(
            root,
            &[
                "diff",
                "--name-status",
                "-z",
                "-B",
                "-M",
                "--diff-filter=R",
                &range,
            ],
            None,
        )
        .await
        else {
            continue;
        };
        if !out.success() {
            continue;
        }
        let mut side_from_cards: BTreeMap<String, String> = BTreeMap::new();
        let mut side_from_ev_r100: BTreeMap<String, String> = BTreeMap::new();
        let mut toks = out.stdout.split('\0').filter(|s| !s.is_empty());
        while let Some(status) = toks.next() {
            if !status.starts_with('R') {
                continue;
            }
            let (Some(old_p), Some(new_p)) = (toks.next(), toks.next()) else {
                break;
            };
            if let (Some(old_ev), Some(new_ev)) = (
                card_ev_path_from_card_rel(old_p),
                card_ev_path_from_card_rel(new_p),
            ) {
                if old_ev != new_ev {
                    side_from_cards.insert(old_ev, new_ev);
                }
            } else if status == "R100"
                && is_card_ev_rel(old_p)
                && is_card_ev_rel(new_p)
                && old_p != new_p
            {
                side_from_ev_r100.insert(old_p.to_string(), new_p.to_string());
            }
        }
        let mut matched_old: BTreeSet<String> = BTreeSet::new();
        let mut matched_new: BTreeSet<String> = BTreeSet::new();
        let mut side_reader = crate::git::GitBatchReader::new(root);
        // Priority 1: exact `R100` receipt moves beat fuzzy `R<100` card markdown similarity
        // (preventing boilerplate overlap during chained moves from swapping card receipts).
        for (old_ev, new_ev) in side_from_ev_r100 {
            let old_ev_reused = side_reader.read_repo_blob_utf8(side_ref, &old_ev).is_some();
            matched_old.insert(old_ev.clone());
            matched_new.insert(new_ev.clone());
            by_old
                .entry(old_ev.clone())
                .or_default()
                .push(CardEvRename {
                    old_ev,
                    new_ev,
                    ours_renamed,
                    old_ev_reused,
                });
        }
        // Priority 2: card markdown renames whose source and destination do not collide with
        // an exact `R100` receipt move.
        for (old_ev, new_ev) in side_from_cards {
            if !matched_old.contains(&old_ev) && !matched_new.contains(&new_ev) {
                let old_ev_reused = side_reader.read_repo_blob_utf8(side_ref, &old_ev).is_some();
                matched_old.insert(old_ev.clone());
                matched_new.insert(new_ev.clone());
                by_old
                    .entry(old_ev.clone())
                    .or_default()
                    .push(CardEvRename {
                        old_ev,
                        new_ev,
                        ours_renamed,
                        old_ev_reused,
                    });
            }
        }

        // Priority 3: receipt-identity fallback for move + slug reuse, where Git reports
        // `M` on `old_ev` (new card reusing the old slug) + `A` on `new_ev` (moved card).
        for (old_ev, new_ev, old_ev_reused) in detect_reused_slug_renames_for_side(
            root,
            mb,
            side_ref,
            &range,
            &matched_old,
            &matched_new,
        )
        .await
        {
            if !matched_old.contains(&old_ev) && !matched_new.contains(&new_ev) {
                matched_old.insert(old_ev.clone());
                matched_new.insert(new_ev.clone());
                by_old
                    .entry(old_ev.clone())
                    .or_default()
                    .push(CardEvRename {
                        old_ev,
                        new_ev,
                        ours_renamed,
                        old_ev_reused,
                    });
            }
        }
    }
    by_old
}

async fn detect_reused_slug_renames_for_side(
    root: &Path,
    mb: &str,
    side_ref: &str,
    range: &str,
    matched_old: &BTreeSet<String>,
    matched_new: &BTreeSet<String>,
) -> Vec<(String, String, bool)> {
    let Ok(ev_diff) = run_git_raw(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            range,
            "--",
            ".evidence/",
        ],
        None,
    )
    .await
    else {
        return Vec::new();
    };
    if !ev_diff.success() {
        return Vec::new();
    }
    let mut cand_old: Vec<(String, bool)> = Vec::new();
    let mut cand_new: Vec<String> = Vec::new();
    let mut ev_toks = ev_diff.stdout.split('\0').filter(|s| !s.is_empty());
    while let Some(st) = ev_toks.next() {
        let Some(p) = ev_toks.next() else {
            break;
        };
        if !is_card_ev_rel(p) {
            continue;
        }
        if (st == "M" || st == "D") && !matched_old.contains(p) {
            cand_old.push((p.to_string(), st == "M"));
        } else if st == "A" && !matched_new.contains(p) {
            cand_new.push(p.to_string());
        }
    }
    if cand_old.is_empty() || cand_new.is_empty() {
        return Vec::new();
    }
    let root_buf = root.to_path_buf();
    let mb_str = mb.to_string();
    let side_str = side_ref.to_string();
    tokio::task::spawn_blocking(move || {
        match_evidence_renames_by_identity(&root_buf, &mb_str, &side_str, &cand_old, &cand_new)
    })
    .await
    .unwrap_or_default()
}

fn match_evidence_renames_by_identity(
    root: &Path,
    mb: &str,
    side_ref: &str,
    cand_old: &[(String, bool)],
    cand_new: &[String],
) -> Vec<(String, String, bool)> {
    let mut reader = crate::git::GitBatchReader::new(root);
    let mut new_ids: Vec<(String, BTreeSet<String>)> = Vec::new();
    for np in cand_new {
        if let Some(txt) = reader.read_repo_blob_utf8(side_ref, np)
            && let Ok(ev) = serde_json::from_str::<EvidenceFile>(&txt)
        {
            let ids = extract_evidence_identity_hashes(&ev);
            if !ids.is_empty() {
                new_ids.push((np.clone(), ids));
            }
        }
    }
    let mut proposals: Vec<(String, String, bool)> = Vec::new();
    for (op, side_still_has_old) in cand_old {
        let Some(base_txt) = reader.read_repo_blob_utf8(mb, op) else {
            continue;
        };
        let Ok(base_ev) = serde_json::from_str::<EvidenceFile>(&base_txt) else {
            continue;
        };
        let base_ids = extract_evidence_identity_hashes(&base_ev);
        if base_ids.is_empty() {
            continue;
        }
        if *side_still_has_old
            && let Some(side_old_txt) = reader.read_repo_blob_utf8(side_ref, op)
            && let Ok(side_old_ev) = serde_json::from_str::<EvidenceFile>(&side_old_txt)
            && !extract_evidence_identity_hashes(&side_old_ev).is_disjoint(&base_ids)
        {
            continue;
        }
        let hits: Vec<&str> = new_ids
            .iter()
            .filter(|(_, nids)| !nids.is_disjoint(&base_ids))
            .map(|(np, _)| np.as_str())
            .collect();
        if hits.len() == 1 {
            proposals.push((op.clone(), hits[0].to_string(), *side_still_has_old));
        }
    }
    let mut dst_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (_, np, _) in &proposals {
        *dst_counts.entry(np.clone()).or_insert(0) += 1;
    }
    proposals
        .into_iter()
        .filter(|(_, np, _)| dst_counts.get(np.as_str()).copied() == Some(1))
        .collect()
}

async fn read_merge_base_blob_oids(
    root: &Path,
    merge_base: Option<&str>,
    paths: &[String],
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(mb) = merge_base else {
        return out;
    };
    if paths.is_empty() {
        return out;
    }
    for chunk in paths.chunks(200) {
        let mut args: Vec<&str> = Vec::with_capacity(chunk.len() + 4);
        args.extend(["ls-tree", "-z", mb, "--"]);
        args.extend(chunk.iter().map(String::as_str));
        let Ok(res) = run_git_raw(root, &args, None).await else {
            continue;
        };
        if !res.success() {
            continue;
        }
        for rec in res.stdout.split('\0').filter(|s| !s.is_empty()) {
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split_whitespace();
            let _mode = parts.next();
            let kind = parts.next();
            let Some(oid) = parts.next() else {
                continue;
            };
            if kind == Some("blob") {
                out.insert(path.to_string(), oid.to_string());
            }
        }
    }
    out
}

enum EvidenceReadSpec {
    StageOids(UnmergedStageOids),
    CardRename(CardEvRename),
    BothRenamed {
        old_ev: String,
        new_ev: String,
    },
    /// Both sides moved `old_ev -> new_ev` and at least one side reused `old_ev` for a new card.
    ReusedPathNoBase(String),
    /// Old path reused by a brand-new card on the renaming side while the moved card's receipt
    /// is merged at `new_ev`: keep the reusing side's receipt iff the peer only touched the moved
    /// card's receipt; conflict if both sides created unrelated receipts at `path`.
    KeepReusedOld {
        ours_reused: bool,
        path: String,
    },
    Path(String),
}

struct PlannedEvidenceItem {
    path: String,
    kind: StructuredFileKind,
    spec: EvidenceReadSpec,
    rm_old_on_clean: Option<String>,
}

fn plan_evidence_work(
    deferred_evidence: &[(String, StructuredFileKind)],
    stage_oids: &BTreeMap<String, UnmergedStageOids>,
    renames_by_old: &BTreeMap<String, Vec<CardEvRename>>,
    mb_oids: &BTreeMap<String, String>,
    resolved_evidence: &BTreeSet<String>,
    sink: &mut JsonMergeSink<'_>,
) -> Vec<PlannedEvidenceItem> {
    let all_new_evs: BTreeSet<&str> = renames_by_old
        .values()
        .flat_map(|v| v.iter().map(|c| c.new_ev.as_str()))
        .collect();
    let ours_new_evs: BTreeSet<&str> = renames_by_old
        .values()
        .flat_map(|v| {
            v.iter()
                .filter(|c| c.ours_renamed)
                .map(|c| c.new_ev.as_str())
        })
        .collect();
    let theirs_new_evs: BTreeSet<&str> = renames_by_old
        .values()
        .flat_map(|v| {
            v.iter()
                .filter(|c| !c.ours_renamed)
                .map(|c| c.new_ev.as_str())
        })
        .collect();
    let mut skip_paths: BTreeSet<String> = BTreeSet::new();
    let mut paired_new: BTreeMap<String, (EvidenceReadSpec, Option<String>)> = BTreeMap::new();
    let mut reused_old_work: Vec<PlannedEvidenceItem> = Vec::new();

    for (path, kind) in deferred_evidence {
        if *kind != StructuredFileKind::CardEvidenceJson {
            continue;
        }
        let Some(cands) = renames_by_old.get(path) else {
            continue;
        };
        let uniq_targets: BTreeSet<&str> = cands.iter().map(|c| c.new_ev.as_str()).collect();
        if uniq_targets.len() > 1 {
            skip_paths.insert(path.clone());
            sink.remaining_conflicts.push(SyncConflict {
                path: path.clone(),
                reason: format!(
                    "card moved to multiple destinations concurrently ({})",
                    uniq_targets.into_iter().collect::<Vec<_>>().join(", ")
                ),
                has_ours: true,
                has_theirs: true,
            });
            continue;
        }
        let Some(rename) = cands.first() else {
            continue;
        };
        skip_paths.insert(path.clone());
        if resolved_evidence.contains(&rename.new_ev) {
            continue;
        }
        // Never remove `path` if another moved card is landing on `path` (chained move/swap)
        // or if the renaming side reused `path` for a brand-new card.
        let any_reused = cands.iter().any(|c| c.old_ev_reused);
        let rm_old_on_clean =
            (!all_new_evs.contains(path.as_str()) && !any_reused).then(|| path.clone());
        let both_renamed =
            cands.iter().any(|c| c.ours_renamed) && cands.iter().any(|c| !c.ours_renamed);
        if both_renamed {
            paired_new.insert(
                rename.new_ev.clone(),
                (
                    EvidenceReadSpec::BothRenamed {
                        old_ev: path.clone(),
                        new_ev: rename.new_ev.clone(),
                    },
                    rm_old_on_clean,
                ),
            );
            if any_reused {
                // Both sides moved `path -> new_ev`, and at least one side reused `path` for a
                // fresh card: merge `ours:path` vs `theirs:path` with `base = None` so the moved
                // card's `merge_base` receipt never contaminates or triggers false delete-vs-modify
                // conflicts on the new card at `path`.
                reused_old_work.push(PlannedEvidenceItem {
                    path: path.clone(),
                    kind: StructuredFileKind::CardEvidenceJson,
                    spec: EvidenceReadSpec::ReusedPathNoBase(path.clone()),
                    rm_old_on_clean: None,
                });
            }
            continue;
        }
        if rename.old_ev_reused {
            reused_old_work.push(PlannedEvidenceItem {
                path: path.clone(),
                kind: StructuredFileKind::CardEvidenceJson,
                spec: EvidenceReadSpec::KeepReusedOld {
                    ours_reused: rename.ours_renamed,
                    path: path.clone(),
                },
                rm_old_on_clean: None,
            });
        }
        let cross_side_incoming = if rename.ours_renamed {
            theirs_new_evs.contains(path.as_str())
        } else {
            ours_new_evs.contains(path.as_str())
        };
        let cross_side_outgoing = renames_by_old.get(&rename.new_ev).is_some_and(|dst_cands| {
            dst_cands
                .iter()
                .any(|c| c.ours_renamed != rename.ours_renamed)
        });
        if cross_side_incoming || cross_side_outgoing {
            skip_paths.insert(rename.new_ev.clone());
            sink.remaining_conflicts.push(SyncConflict {
                path: rename.new_ev.clone(),
                reason: format!(
                    "concurrent cross-side card move (`{path}` -> `{}`) overlaps another move on the opposite branch",
                    rename.new_ev
                ),
                has_ours: true,
                has_theirs: true,
            });
            continue;
        }
        if let Some(oids) = stage_oids.get(&rename.new_ev) {
            let base_matches_old =
                oids.0.is_some() && oids.0.as_deref() == mb_oids.get(path).map(String::as_str);
            if base_matches_old && !renames_by_old.contains_key(&rename.new_ev) {
                // Git genuinely paired `path -> rename.new_ev` into unmerged index stages.
                paired_new.insert(
                    rename.new_ev.clone(),
                    (EvidenceReadSpec::StageOids(oids.clone()), rm_old_on_clean),
                );
            } else if renames_by_old.contains_key(&rename.new_ev) {
                // Chained move (`B -> C` + `A -> B`) or swap (`A <-> B`): `stage_oids[B]` holds
                // the outgoing card, so read `A -> B` directly via `CardRename`.
                paired_new.insert(
                    rename.new_ev.clone(),
                    (
                        EvidenceReadSpec::CardRename(rename.clone()),
                        rm_old_on_clean,
                    ),
                );
            } else {
                // Rename/add collision: `new_ev` belongs to a different card, so pause safely
                // without deleting `old_ev` or contaminating either card's history.
                skip_paths.insert(rename.new_ev.clone());
                sink.remaining_conflicts.push(SyncConflict {
                    path: rename.new_ev.clone(),
                    reason: format!(
                        "concurrent card move (`{path}` -> `{}`) collided with an unrelated receipt at `{}`",
                        rename.new_ev, rename.new_ev
                    ),
                    has_ours: true,
                    has_theirs: true,
                });
            }
            continue;
        }
        paired_new.entry(rename.new_ev.clone()).or_insert_with(|| {
            (
                EvidenceReadSpec::CardRename(rename.clone()),
                rm_old_on_clean,
            )
        });
    }

    let mut work: Vec<PlannedEvidenceItem> = Vec::new();
    let mut seen_paths: BTreeSet<String> = BTreeSet::new();
    for (path, kind) in deferred_evidence {
        if skip_paths.contains(path)
            || resolved_evidence.contains(path)
            || !seen_paths.insert(path.clone())
        {
            continue;
        }
        let (spec, rm_old_on_clean) = if let Some((paired_spec, rm_old)) = paired_new.remove(path) {
            (paired_spec, rm_old)
        } else if let Some(oids) = stage_oids.get(path) {
            (EvidenceReadSpec::StageOids(oids.clone()), None)
        } else {
            (EvidenceReadSpec::Path(path.clone()), None)
        };
        work.push(PlannedEvidenceItem {
            path: path.clone(),
            kind: *kind,
            spec,
            rm_old_on_clean,
        });
    }
    for (new_ev, (spec, rm_old_on_clean)) in paired_new {
        if seen_paths.insert(new_ev.clone()) {
            work.push(PlannedEvidenceItem {
                path: new_ev,
                kind: StructuredFileKind::CardEvidenceJson,
                spec,
                rm_old_on_clean,
            });
        }
    }
    for item in reused_old_work {
        if !resolved_evidence.contains(&item.path) && seen_paths.insert(item.path.clone()) {
            work.push(item);
        }
    }
    work
}

fn merge_reused_old_evidence(
    path: &str,
    base: Option<&EvidenceFile>,
    ours: Option<&EvidenceFile>,
    theirs: Option<&EvidenceFile>,
    ours_reused: bool,
) -> MergeOutcome<EvidenceFile> {
    let (reusing, peer) = if ours_reused {
        (ours, theirs)
    } else {
        (theirs, ours)
    };
    let base_ids = base
        .map(extract_evidence_identity_hashes)
        .unwrap_or_default();
    let peer_matches_moved = peer.is_none()
        || (!base_ids.is_empty()
            && peer.is_some_and(|pe| !extract_evidence_identity_hashes(pe).is_disjoint(&base_ids)));
    match (reusing, peer_matches_moved) {
        (Some(reused_ev), true) => MergeOutcome::Clean(reused_ev.clone()),
        (None, true) => MergeOutcome::Deleted,
        _ => MergeOutcome::Conflict {
            reasons: vec![format!(
                "reused slug receipt `{path}` conflicts with an unrelated receipt on the opposite branch"
            )],
        },
    }
}

type PlannedEvidenceRow = (String, StructuredFileKind, Option<String>, Option<bool>);
type EvidenceBlobTriple = (Option<String>, Option<String>, Option<String>);

fn read_planned_evidence_blobs(
    root: &Path,
    mb_opt: Option<&str>,
    target_ref: &str,
    work: Vec<PlannedEvidenceItem>,
) -> (Vec<PlannedEvidenceRow>, Vec<EvidenceBlobTriple>) {
    let mut reader = crate::git::GitBatchReader::new(root);
    let mut items = Vec::with_capacity(work.len());
    let mut blobs = Vec::with_capacity(work.len());
    for w in work {
        let keep_reused_ours = match &w.spec {
            EvidenceReadSpec::KeepReusedOld { ours_reused, .. } => Some(*ours_reused),
            _ => None,
        };
        let triple = match w.spec {
            EvidenceReadSpec::StageOids((s1, s2, s3)) => (
                s1.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
                s2.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
                s3.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
            ),
            EvidenceReadSpec::CardRename(ren) => {
                let b = mb_opt.and_then(|mb| reader.read_repo_blob_utf8(mb, &ren.old_ev));
                let (o, t) = if ren.ours_renamed {
                    (
                        reader.read_repo_blob_utf8("HEAD", &ren.new_ev),
                        reader.read_repo_blob_utf8(target_ref, &ren.old_ev),
                    )
                } else {
                    (
                        reader.read_repo_blob_utf8("HEAD", &ren.old_ev),
                        reader.read_repo_blob_utf8(target_ref, &ren.new_ev),
                    )
                };
                (b, o, t)
            }
            EvidenceReadSpec::BothRenamed { old_ev, new_ev } => (
                mb_opt.and_then(|mb| reader.read_repo_blob_utf8(mb, &old_ev)),
                reader.read_repo_blob_utf8("HEAD", &new_ev),
                reader.read_repo_blob_utf8(target_ref, &new_ev),
            ),
            EvidenceReadSpec::ReusedPathNoBase(p) => {
                let o = reader.read_repo_blob_utf8("HEAD", &p);
                let t = reader.read_repo_blob_utf8(target_ref, &p);
                (None, o, t)
            }
            EvidenceReadSpec::KeepReusedOld { path: p, .. } | EvidenceReadSpec::Path(p) => {
                let b = mb_opt.and_then(|mb| reader.read_repo_blob_utf8(mb, &p));
                let o = reader.read_repo_blob_utf8("HEAD", &p);
                let t = reader.read_repo_blob_utf8(target_ref, &p);
                (b, o, t)
            }
        };
        items.push((w.path, w.kind, w.rm_old_on_clean, keep_reused_ours));
        blobs.push(triple);
    }
    (items, blobs)
}

pub(crate) async fn resolve_deferred_evidence(
    root: &Path,
    merge_base: Option<&str>,
    target_ref: &str,
    deferred_evidence: &[(String, StructuredFileKind)],
    resolved_evidence: &BTreeSet<String>,
    auto_resolved: &mut Vec<String>,
    remaining_conflicts: &mut Vec<SyncConflict>,
) -> Result<()> {
    if deferred_evidence.is_empty() {
        return Ok(());
    }
    let stage_oids = unmerged_stage_oids(root).await?;
    let renames_by_old = detect_card_ev_renames(root, merge_base, target_ref).await;
    let mb_paths: Vec<String> = deferred_evidence
        .iter()
        .filter(|(p, k)| {
            *k == StructuredFileKind::CardEvidenceJson && renames_by_old.contains_key(p)
        })
        .map(|(p, _)| p.clone())
        .collect();
    let mb_oids = read_merge_base_blob_oids(root, merge_base, &mb_paths).await;
    let mut sink = JsonMergeSink {
        auto_resolved,
        remaining_conflicts,
        paths_to_add: Vec::new(),
        paths_to_rm: Vec::new(),
    };
    let work = plan_evidence_work(
        deferred_evidence,
        &stage_oids,
        &renames_by_old,
        &mb_oids,
        resolved_evidence,
        &mut sink,
    );

    // Batch all 3*M blob reads through one `git cat-file --batch` reader, preferring unmerged
    // index stage OIDs so Git-detected renames never lose either side's receipt.
    let root_buf = root.to_path_buf();
    let mb_opt = merge_base.map(str::to_string);
    let tr_str = target_ref.to_string();
    let (items, triple_blobs) = tokio::task::spawn_blocking(move || {
        read_planned_evidence_blobs(&root_buf, mb_opt.as_deref(), &tr_str, work)
    })
    .await?;

    let ws_post = Workspace::load(root).ok();
    let eval_post = ws_post.as_ref().map(evaluate_workspace_with_all_legacy);

    for ((path, kind, rm_old_on_clean, keep_reused_ours), (base_txt, ours_txt, theirs_txt)) in
        items.iter().zip(triple_blobs)
    {
        let full = safe_join(root, path)?;

        match kind {
            StructuredFileKind::CardEvidenceJson => {
                let Some((b, o, t)) = parse_json_triple::<EvidenceFile>(
                    &base_txt,
                    &ours_txt,
                    &theirs_txt,
                    path,
                    &mut sink,
                ) else {
                    continue;
                };

                if let Some(ours_reused) = *keep_reused_ours {
                    let outcome = merge_reused_old_evidence(
                        path,
                        b.as_ref(),
                        o.as_ref(),
                        t.as_ref(),
                        ours_reused,
                    );
                    apply_json_merge_outcome(
                        &mut sink,
                        &full,
                        path,
                        outcome,
                        ours_txt.is_some(),
                        theirs_txt.is_some(),
                        None,
                    )?;
                    continue;
                }

                let h =
                    extract_card_hashes_for_evidence(path, ws_post.as_ref(), eval_post.as_ref());
                let leg_refs: Vec<&str> = h.legacies.iter().map(String::as_str).collect();
                let outcome = merge_evidence_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    &EvidenceMergeCtx {
                        current_merkle_hash: h.merkle.as_deref(),
                        legacy_merkle_hashes: &leg_refs,
                        current_check_hashes: h.checks.as_ref(),
                        current_check_specs: h.specs.as_ref(),
                        card_kind: h.kind,
                        card_deleted: h.card_deleted,
                    },
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                    rm_old_on_clean.clone(),
                )?;
            }
            StructuredFileKind::ManuscriptReceiptJson => {
                let Some((b, o, t)) = parse_json_triple::<ManuscriptVerifyReceipt>(
                    &base_txt,
                    &ours_txt,
                    &theirs_txt,
                    path,
                    &mut sink,
                ) else {
                    continue;
                };

                let rel_ms = o
                    .as_ref()
                    .or(t.as_ref())
                    .or(b.as_ref())
                    .map(|r| r.rel_path.as_str());
                let cur_file_hash = rel_ms
                    .and_then(|rel| {
                        crate::manuscript::model::resolve_manuscript_receipt_source_path(
                            root, path, rel,
                        )
                    })
                    .and_then(|p| sha256_file(&p));
                let outcome = merge_manuscript_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_file_hash.as_deref(),
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                    None,
                )?;
            }
            StructuredFileKind::ManuscriptSlotReceiptJson => {
                let Some((b, o, t)) = parse_json_triple::<ManuscriptSlotReceiptsFile>(
                    &base_txt,
                    &ours_txt,
                    &theirs_txt,
                    path,
                    &mut sink,
                ) else {
                    continue;
                };

                let current_fps = manuscript_slug_from_slot_receipt_path(path)
                    .and_then(|slug| {
                        let ws = ws_post.as_ref()?;
                        let eval = eval_post.as_ref()?;
                        let insp = inspect_manuscript(ws, eval, slug).ok()?;
                        Some(compute_all_slot_fingerprints(ws, eval, &insp))
                    })
                    .unwrap_or_default();

                let outcome = merge_manuscript_slot_receipts_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    &current_fps,
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                    None,
                )?;
            }
            StructuredFileKind::ExcerptReceiptJson => {
                let Some((b, o, t)) = parse_json_triple::<ExcerptVerifyReceipt>(
                    &base_txt,
                    &ours_txt,
                    &theirs_txt,
                    path,
                    &mut sink,
                ) else {
                    continue;
                };
                let cur_body_hash = path
                    .strip_prefix(".evidence/_excerpts/")
                    .and_then(|rest| rest.split_once('/'))
                    .and_then(|(sid, fname)| {
                        let slug = fname.strip_suffix(".json")?;
                        let ex = ws_post.as_ref()?.library.excerpts.get(sid)?.get(slug)?;
                        Some(excerpt_verify_hash(ex))
                    });
                let outcome = merge_excerpt_receipt_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_body_hash.as_deref(),
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                    None,
                )?;
            }
            StructuredFileKind::SpoolPinsJson => {
                let Some((b, o, t)) = parse_json_triple::<crate::model::SpoolPinsFile>(
                    &base_txt,
                    &ours_txt,
                    &theirs_txt,
                    path,
                    &mut sink,
                ) else {
                    continue;
                };
                let expected_sha = path
                    .strip_prefix(".evidence/_spools/")
                    .and_then(|fname| fname.strip_suffix(".json"))
                    .and_then(|mount| {
                        ws_post
                            .as_ref()?
                            .spools
                            .get_mount(mount)
                            .map(|m| m.file_sha256.as_str())
                    });
                let outcome = crate::merge::merge_spool_pins_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    expected_sha,
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                    None,
                )?;
            }
            StructuredFileKind::ConventionsToml
            | StructuredFileKind::SourcesToml
            | StructuredFileKind::RoutesToml
            | StructuredFileKind::ThreadToml
            | StructuredFileKind::SpoolsToml => {}
        }
    }

    // Batch git index staging / removal in chunks to avoid O(M) git spawns and ARG_MAX limits.
    for chunk in sink.paths_to_add.chunks(200) {
        let mut args: Vec<&str> = Vec::with_capacity(chunk.len() + 2);
        args.extend(["add", "--"]);
        args.extend(chunk.iter().map(String::as_str));
        run_git_ok(root, &args, None).await?;
    }
    for chunk in sink.paths_to_rm.chunks(200) {
        let mut args: Vec<&str> = Vec::with_capacity(chunk.len() + 4);
        args.extend(["rm", "-f", "--ignore-unmatch", "--"]);
        args.extend(chunk.iter().map(String::as_str));
        run_git_ok(root, &args, None).await?;
    }
    Ok(())
}

#[derive(Default)]
struct CardEvidenceHashes {
    merkle: Option<String>,
    legacies: Vec<String>,
    checks: Option<BTreeMap<String, String>>,
    specs: Option<BTreeMap<String, CheckSpec>>,
    kind: Option<crate::model::CardKind>,
    card_deleted: bool,
}

fn extract_card_hashes_for_evidence(
    ev_path: &str,
    ws: Option<&Workspace>,
    eval: Option<&WorkspaceEvaluation>,
) -> CardEvidenceHashes {
    let Some((thread, file)) = ev_path
        .strip_prefix(".evidence/")
        .and_then(|r| r.split_once('/'))
        .filter(|(_, f)| !f.contains('/') && f.to_ascii_lowercase().ends_with(".json"))
    else {
        return CardEvidenceHashes::default();
    };
    let card = file.trim_end_matches(".json");
    let st = eval.and_then(|e| e.card(thread, card));
    let merkle = st.map(|s| s.merkle_hash.clone());
    let legacies = st.map_or_else(Vec::new, |s| {
        s.all_legacy_hashes()
            .into_iter()
            .map(String::from)
            .collect()
    });
    let card_doc = ws
        .and_then(|w| w.threads.get(thread))
        .and_then(|td| td.claims.get(card).map(|d| (td, d)));
    let card_rel = format!("threads/{thread}/cards/{card}.md");
    let card_deleted = ws.is_some_and(|w| card_doc.is_none() && !w.root.join(&card_rel).exists());
    let (checks, specs, kind) = card_doc
        .map(|(td, d)| {
            let h = st
                .and_then(|s| s.current_check_file_hashes.clone())
                .unwrap_or_else(|| current_check_file_hashes(td, d));
            let s: BTreeMap<String, CheckSpec> = d
                .frontmatter
                .checks
                .iter()
                .map(|c| (c.id.clone(), c.clone()))
                .collect();
            (Some(h), Some(s), Some(d.frontmatter.kind))
        })
        .unwrap_or((None, None, None));
    CardEvidenceHashes {
        merkle,
        legacies,
        checks,
        specs,
        kind,
        card_deleted,
    }
}
