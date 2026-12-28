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
) -> Result<()> {
    match outcome {
        MergeOutcome::Clean(merged) => {
            let body = serde_json::to_string_pretty(&merged)? + "\n";
            atomic_write_bytes(full, body.as_bytes())?;
            sink.paths_to_add.push(path.to_string());
            sink.auto_resolved.push(path.to_string());
        }
        MergeOutcome::Deleted => {
            let _ = fs::remove_file(full);
            sink.paths_to_rm.push(path.to_string());
            sink.auto_resolved.push(format!("{path} (deleted)"));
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
        let Ok(out) = run_git_raw(
            root,
            &[
                "diff",
                "--name-status",
                "-z",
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
        let mut toks = out.stdout.split('\0').filter(|s| !s.is_empty());
        while let Some(status) = toks.next() {
            if !status.starts_with('R') {
                continue;
            }
            let (Some(old_p), Some(new_p)) = (toks.next(), toks.next()) else {
                break;
            };
            let (Some(old_ev), Some(new_ev)) = (
                card_ev_path_from_card_rel(old_p),
                card_ev_path_from_card_rel(new_p),
            ) else {
                continue;
            };
            if old_ev == new_ev {
                continue;
            }
            // Only pair when post-merge card moved cleanly from `old_p` to `new_p`.
            if root.join(old_p).exists() || !root.join(new_p).exists() {
                continue;
            }
            by_old
                .entry(old_ev.clone())
                .or_default()
                .push(CardEvRename {
                    old_ev,
                    new_ev,
                    ours_renamed,
                });
        }
    }
    by_old
}

enum EvidenceReadSpec {
    StageOids(UnmergedStageOids),
    CardRename(CardEvRename),
    Path(String),
}

fn plan_evidence_work(
    deferred_evidence: &[(String, StructuredFileKind)],
    stage_oids: &BTreeMap<String, UnmergedStageOids>,
    renames_by_old: &BTreeMap<String, Vec<CardEvRename>>,
    sink: &mut JsonMergeSink<'_>,
) -> Vec<(String, StructuredFileKind, EvidenceReadSpec)> {
    let mut skip_old: BTreeSet<String> = BTreeSet::new();
    let mut paired_new: BTreeMap<String, CardEvRename> = BTreeMap::new();

    for (path, kind) in deferred_evidence {
        if *kind != StructuredFileKind::CardEvidenceJson {
            continue;
        }
        let Some(cands) = renames_by_old.get(path) else {
            continue;
        };
        let uniq_targets: BTreeSet<&str> = cands.iter().map(|c| c.new_ev.as_str()).collect();
        if uniq_targets.len() > 1 {
            skip_old.insert(path.clone());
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
        skip_old.insert(path.clone());
        sink.paths_to_rm.push(path.clone());
        // If Git already paired the receipt rename into unmerged index stages on `new_ev`,
        // stage OIDs carry the exact (base, ours, theirs) blobs directly.
        if !stage_oids.contains_key(&rename.new_ev) {
            paired_new
                .entry(rename.new_ev.clone())
                .or_insert_with(|| rename.clone());
        }
    }

    let mut work: Vec<(String, StructuredFileKind, EvidenceReadSpec)> = Vec::new();
    let mut seen_paths: BTreeSet<String> = BTreeSet::new();
    for (path, kind) in deferred_evidence {
        if skip_old.contains(path) || !seen_paths.insert(path.clone()) {
            continue;
        }
        let spec = if let Some(oids) = stage_oids.get(path) {
            EvidenceReadSpec::StageOids(oids.clone())
        } else if let Some(ren) = paired_new.remove(path) {
            EvidenceReadSpec::CardRename(ren)
        } else {
            EvidenceReadSpec::Path(path.clone())
        };
        work.push((path.clone(), *kind, spec));
    }
    for (new_ev, ren) in paired_new {
        if seen_paths.insert(new_ev.clone()) {
            work.push((
                new_ev,
                StructuredFileKind::CardEvidenceJson,
                EvidenceReadSpec::CardRename(ren),
            ));
        }
    }
    work
}

pub(crate) async fn resolve_deferred_evidence(
    root: &Path,
    merge_base: Option<&str>,
    target_ref: &str,
    deferred_evidence: &[(String, StructuredFileKind)],
    auto_resolved: &mut Vec<String>,
    remaining_conflicts: &mut Vec<SyncConflict>,
) -> Result<()> {
    if deferred_evidence.is_empty() {
        return Ok(());
    }
    let stage_oids = unmerged_stage_oids(root).await?;
    let renames_by_old = detect_card_ev_renames(root, merge_base, target_ref).await;
    let mut sink = JsonMergeSink {
        auto_resolved,
        remaining_conflicts,
        paths_to_add: Vec::new(),
        paths_to_rm: Vec::new(),
    };
    let work = plan_evidence_work(deferred_evidence, &stage_oids, &renames_by_old, &mut sink);

    // Batch all 3*M blob reads through one `git cat-file --batch` reader, preferring unmerged
    // index stage OIDs so Git-detected renames never lose either side's receipt.
    let root_buf = root.to_path_buf();
    let mb_opt = merge_base.map(str::to_string);
    let tr_str = target_ref.to_string();
    let read_specs: Vec<(String, StructuredFileKind, EvidenceReadSpec)> = work;
    let (items, triple_blobs) = tokio::task::spawn_blocking(move || {
        let mut reader = crate::git::GitBatchReader::new(&root_buf);
        let mut items = Vec::with_capacity(read_specs.len());
        let mut blobs = Vec::with_capacity(read_specs.len());
        for (path, kind, spec) in read_specs {
            let triple = match spec {
                EvidenceReadSpec::StageOids((s1, s2, s3)) => (
                    s1.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
                    s2.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
                    s3.as_deref().and_then(|oid| reader.read_oid_utf8(oid)),
                ),
                EvidenceReadSpec::CardRename(ren) => {
                    let b = mb_opt
                        .as_deref()
                        .and_then(|mb| reader.read_repo_blob_utf8(mb, &ren.old_ev));
                    let (o, t) = if ren.ours_renamed {
                        (
                            reader.read_repo_blob_utf8("HEAD", &ren.new_ev),
                            reader.read_repo_blob_utf8(&tr_str, &ren.old_ev),
                        )
                    } else {
                        (
                            reader.read_repo_blob_utf8("HEAD", &ren.old_ev),
                            reader.read_repo_blob_utf8(&tr_str, &ren.new_ev),
                        )
                    };
                    (b, o, t)
                }
                EvidenceReadSpec::Path(p) => {
                    let b = mb_opt
                        .as_deref()
                        .and_then(|mb| reader.read_repo_blob_utf8(mb, &p));
                    let o = reader.read_repo_blob_utf8("HEAD", &p);
                    let t = reader.read_repo_blob_utf8(&tr_str, &p);
                    (b, o, t)
                }
            };
            items.push((path, kind));
            blobs.push(triple);
        }
        (items, blobs)
    })
    .await?;

    let ws_post = Workspace::load(root).ok();
    let eval_post = ws_post.as_ref().map(evaluate_workspace_with_all_legacy);

    for ((path, kind), (base_txt, ours_txt, theirs_txt)) in items.iter().zip(triple_blobs) {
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
    let card_deleted = ws.is_some() && card_doc.is_none();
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
