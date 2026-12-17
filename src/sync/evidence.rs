use super::{SyncConflict, git_show_opt, run_git_ok};
use crate::library::excerpt_body_hash;
use crate::manuscript::{
    ManuscriptSlotReceiptsFile, ManuscriptVerifyReceipt, compute_all_slot_fingerprints,
    inspect_manuscript, manuscript_slug_from_slot_receipt_path,
};
use crate::merge::{
    MergeOutcome, StructuredFileKind, merge_evidence_3way, merge_excerpt_receipt_3way,
    merge_manuscript_3way, merge_manuscript_slot_receipts_3way,
};
use crate::merkle::{
    WorkspaceEvaluation, current_check_file_hashes, evaluate_workspace_with_all_legacy, sha256_file,
};
use crate::model::{EvidenceFile, ExcerptVerifyReceipt};
use crate::workspace::{Workspace, atomic_write_bytes, safe_join};
use anyhow::Result;
use std::collections::BTreeMap;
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
    root: &'a Path,
    auto_resolved: &'a mut Vec<String>,
    remaining_conflicts: &'a mut Vec<SyncConflict>,
}

async fn apply_json_merge_outcome<T: serde::Serialize>(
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
            run_git_ok(sink.root, &["add", "--", path], None).await?;
            sink.auto_resolved.push(path.to_string());
        }
        MergeOutcome::Deleted => {
            let _ = fs::remove_file(full);
            run_git_ok(
                sink.root,
                &["rm", "-f", "--ignore-unmatch", "--", path],
                None,
            )
            .await?;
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
    let eval_post = ws_post.as_ref().map(evaluate_workspace_with_all_legacy);
    let mut sink = JsonMergeSink {
        root,
        auto_resolved,
        remaining_conflicts,
    };

    for (path, kind) in deferred_evidence {
        let base_txt = git_show_opt(root, &format!("{merge_base}:{path}")).await;
        let ours_txt = git_show_opt(root, &format!("HEAD:{path}")).await;
        let theirs_txt = git_show_opt(root, &format!("{target_ref}:{path}")).await;
        let full = safe_join(root, path)?;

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
                        sink.remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                        continue;
                    }
                };

                let (cur_merkle, cur_legacies, cur_checks, cur_kind) =
                    extract_card_hashes_for_evidence(path, ws_post.as_ref(), eval_post.as_ref());
                let leg_refs: Vec<&str> = cur_legacies.iter().map(String::as_str).collect();
                let outcome = merge_evidence_3way(
                    b.as_ref(),
                    o.as_ref(),
                    t.as_ref(),
                    cur_merkle.as_deref(),
                    &leg_refs,
                    &cur_checks,
                    cur_kind,
                );
                apply_json_merge_outcome(
                    &mut sink,
                    &full,
                    path,
                    outcome,
                    ours_txt.is_some(),
                    theirs_txt.is_some(),
                )
                .await?;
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
                        sink.remaining_conflicts.push(SyncConflict {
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
                )
                .await?;
            }
            StructuredFileKind::ManuscriptSlotReceiptJson => {
                let (b, o, t) = match (
                    parse_opt_json::<ManuscriptSlotReceiptsFile>(&base_txt, "base", path),
                    parse_opt_json::<ManuscriptSlotReceiptsFile>(&ours_txt, "ours", path),
                    parse_opt_json::<ManuscriptSlotReceiptsFile>(&theirs_txt, "theirs", path),
                ) {
                    (Ok(b), Ok(o), Ok(t)) => (b, o, t),
                    (rb, ro, rt) => {
                        let reasons: Vec<String> = [rb.err(), ro.err(), rt.err()]
                            .into_iter()
                            .flatten()
                            .collect();
                        sink.remaining_conflicts.push(SyncConflict {
                            path: path.clone(),
                            reason: reasons.join("; "),
                            has_ours: ours_txt.is_some(),
                            has_theirs: theirs_txt.is_some(),
                        });
                        continue;
                    }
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
                )
                .await?;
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
                        sink.remaining_conflicts.push(SyncConflict {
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
                )
                .await?;
            }
            StructuredFileKind::ConventionsToml
            | StructuredFileKind::SourcesToml
            | StructuredFileKind::RoutesToml
            | StructuredFileKind::ThreadToml => {}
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
    Vec<String>,
    BTreeMap<String, String>,
    Option<crate::model::CardKind>,
) {
    let Some((thread, file)) = ev_path
        .strip_prefix(".evidence/")
        .and_then(|r| r.split_once('/'))
        .filter(|(_, f)| !f.contains('/') && f.to_ascii_lowercase().ends_with(".json"))
    else {
        return (None, Vec::new(), BTreeMap::new(), None);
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
    let (checks, kind) = ws
        .and_then(|w| w.threads.get(thread))
        .and_then(|td| {
            td.claims
                .get(card)
                .map(|d| (current_check_file_hashes(td, d), Some(d.frontmatter.kind)))
        })
        .unwrap_or_default();
    (merkle, legacies, checks, kind)
}
