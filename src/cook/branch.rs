use super::{
    detect_card_integrity_drift_between, detect_out_of_scope_branch_paths,
    parse_diff_name_status_z, run_git, run_git_raw_stdout,
};
use crate::drivers::is_cook_worker_env;
use crate::merge::{StructuredFileKind, classify_structured_path_in_repo};
use crate::merkle::compute_card_statement_hash;
use crate::model::*;
use crate::workspace::Workspace;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, serde::Serialize)]
pub struct CookBranchInfo {
    pub branch: String,
    pub branch_ref: String,
    pub branch_sha: String,
    pub merge_base: String,
    pub commits_ahead: usize,
    /// Linked worktree path eligible for cleanup (ONLY when strictly inside `.autocrank-worktrees/`).
    pub linked_worktree: Option<PathBuf>,
    /// True if ANY linked worktree checked out on `branch` (inside or outside `.autocrank-worktrees/`) has uncommitted changes.
    pub linked_worktree_dirty: bool,
    pub dirty_worktree_path: Option<PathBuf>,
    pub touched_cards: Vec<(String, String)>,
    pub touched_threads: Vec<String>,
    pub changed_paths: Vec<(String, String)>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CookBranchCardSummary {
    pub thread: String,
    pub card: String,
    pub deleted: bool,
    pub statement_changed: bool,
    pub referee_summary: Option<String>,
    pub checks_summary: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CookBranchInspection {
    pub info: CookBranchInfo,
    pub drift_reasons: Vec<String>,
    pub evidence_tampering: Vec<String>,
    pub card_summaries: Vec<CookBranchCardSummary>,
    pub diff_stat: String,
    pub full_diff: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CookMergeOutcome {
    pub message: String,
    pub accepted_revisions: Vec<(String, String)>,
    pub kept_branch: bool,
}

fn parse_card_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("threads/")?;
    let (thread, tail) = rest.split_once("/cards/")?;
    if thread.is_empty() || thread.contains('/') || tail.contains('/') {
        return None;
    }
    let card = tail.strip_suffix(".md")?;
    if card.is_empty() {
        return None;
    }
    Some((thread.to_string(), card.to_string()))
}

fn parse_thread_from_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("threads/")?;
    let (thread, _) = rest.split_once('/')?;
    if thread.is_empty() {
        None
    } else {
        Some(thread.to_string())
    }
}

/// Validate a local branch target and collect commits, worktree status, and touched cards/paths
/// via `git diff --name-status <merge_base>..refs/heads/<branch>`.
pub async fn validate_cook_branch_target(ws_root: &Path, branch: &str) -> Result<CookBranchInfo> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        bail!("invalid branch name `{branch}`");
    }
    if let Ok(cur_branch) = run_git(ws_root, &["symbolic-ref", "--short", "HEAD"]).await
        && cur_branch == branch
    {
        bail!(
            "branch `{branch}` is currently checked out as HEAD; switch to your main branch before diffing/merging it"
        );
    }

    let branch_ref = format!("refs/heads/{branch}");
    let branch_sha = run_git(ws_root, &["rev-parse", "--verify", &branch_ref])
        .await
        .with_context(|| format!("unknown local branch `{branch}`"))?;
    let merge_base = run_git(ws_root, &["merge-base", "HEAD", &branch_ref])
        .await
        .with_context(|| format!("branch `{branch}` shares no common ancestor with HEAD"))?;
    let commits_ahead = run_git(
        ws_root,
        &["rev-list", "--count", &format!("HEAD..{branch_ref}")],
    )
    .await
    .ok()
    .and_then(|s| s.trim().parse::<usize>().ok())
    .unwrap_or(0);

    // Inspect linked worktrees safely using canonical path containment (never match `ws_root`).
    let canon_root = std::fs::canonicalize(ws_root).ok();
    let mut linked_worktree: Option<PathBuf> = None;
    let mut linked_worktree_dirty = false;
    let mut dirty_worktree_path: Option<PathBuf> = None;
    if let Ok(porcelain) = run_git_raw_stdout(ws_root, &["worktree", "list", "--porcelain"]).await {
        let mut cur_path: Option<PathBuf> = None;
        let mut cur_branch: Option<String> = None;
        let flush = |p: PathBuf, br: Option<String>, out: &mut Vec<PathBuf>| {
            if br.as_deref() == Some(branch_ref.as_str()) {
                let is_main_root = canon_root
                    .as_ref()
                    .zip(std::fs::canonicalize(&p).ok().as_ref())
                    .is_some_and(|(a, b)| a == b);
                if !is_main_root {
                    out.push(p);
                }
            }
        };
        let mut matching_wts: Vec<PathBuf> = Vec::new();
        for line in porcelain.lines() {
            if line.trim().is_empty() {
                if let Some(p) = cur_path.take() {
                    flush(p, cur_branch.take(), &mut matching_wts);
                }
            } else if let Some(rest) = line.strip_prefix("worktree ") {
                cur_path = Some(PathBuf::from(rest.trim()));
            } else if let Some(rest) = line.strip_prefix("branch ") {
                cur_branch = Some(rest.trim().to_string());
            }
        }
        if let Some(p) = cur_path.take() {
            flush(p, cur_branch.take(), &mut matching_wts);
        }

        for wt_p in matching_wts {
            let is_dirty = run_git_raw_stdout(&wt_p, &["status", "--porcelain", "-uall"])
                .await
                .ok()
                .is_some_and(|s| !s.trim().is_empty());
            if is_dirty {
                linked_worktree_dirty = true;
                if dirty_worktree_path.is_none() {
                    dirty_worktree_path = Some(wt_p.clone());
                }
            }
            if linked_worktree.is_none()
                && crate::worktree::is_strictly_inside_autocrank_worktrees(ws_root, &wt_p)
            {
                linked_worktree = Some(wt_p);
            }
        }
    }

    let ns_raw = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--name-status",
            "-z",
            &format!("{merge_base}..{branch_ref}"),
        ],
    )
    .await
    .context("git diff --name-status failed while inspecting cook branch")?;
    let mut touched_cards_set: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut touched_threads_set: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut changed_paths: Vec<(String, String)> = Vec::new();

    for (status, path1, path2) in parse_diff_name_status_z(&ns_raw) {
        let primary = path2.as_deref().unwrap_or(path1.as_str());
        changed_paths.push((status, primary.to_string()));
        for p in [Some(path1.as_str()), path2.as_deref()]
            .into_iter()
            .flatten()
        {
            if let Some(tc) = parse_card_path(p) {
                touched_threads_set.insert(tc.0.clone());
                touched_cards_set.insert(tc);
            } else if let Some(th) = parse_thread_from_path(p) {
                touched_threads_set.insert(th);
            }
        }
    }

    Ok(CookBranchInfo {
        branch: branch.to_string(),
        branch_ref,
        branch_sha,
        merge_base,
        commits_ahead,
        linked_worktree,
        linked_worktree_dirty,
        dirty_worktree_path,
        touched_cards: touched_cards_set.into_iter().collect(),
        touched_threads: touched_threads_set.into_iter().collect(),
        changed_paths,
    })
}

fn human_only_statement_history(ev: &EvidenceFile) -> Vec<&StatementHistoryEntry> {
    ev.statement_history
        .iter()
        .filter(|e| {
            matches!(
                e.action,
                StatementAction::Lock
                    | StatementAction::Relock
                    | StatementAction::Unlock
                    | StatementAction::AcceptedRevision
            )
        })
        .collect()
}

/// Detect unauthorized mutations to human-only `.evidence/` fields (`human_signoff`,
/// `waived_referee_gap_hash`, `locked_statement_hash`, human `statement_history` actions,
/// or non-`OpenedTexExact` excerpt verification receipts) on `merge_base..branch_ref`.
pub async fn detect_unauthorized_evidence_tampering(
    ws_root: &Path,
    merge_base: &str,
    branch_ref: &str,
) -> Result<Vec<String>> {
    detect_unauthorized_evidence_tampering_for_card(ws_root, merge_base, branch_ref, None).await
}

/// Audit `.evidence/` diffs in `merge_base..branch_ref` for unauthorized mutations:
/// human sign-offs, statement locks, human-only statement history, `check_failure_history` or
/// `referee_history` erasure, manuscript receipts, unauthorized excerpt receipts, and (when
/// `allowed_card` is set for single-card Swarm landing) any evidence file outside that card.
pub async fn detect_unauthorized_evidence_tampering_for_card(
    ws_root: &Path,
    merge_base: &str,
    branch_ref: &str,
    allowed_card: Option<(&str, &str)>,
) -> Result<Vec<String>> {
    let mut findings = Vec::new();
    let ns_raw = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "-z",
            &format!("{merge_base}..{branch_ref}"),
            "--",
            ".evidence",
        ],
    )
    .await
    .context("git diff --name-status failed while auditing `.evidence/`")?;

    for (status, path1, path2) in parse_diff_name_status_z(&ns_raw) {
        let path1 = path1.as_str();
        let rel = path2.as_deref().unwrap_or(path1);

        if status.starts_with('D') {
            findings.push(format!("Evidence file `{path1}` was deleted on branch"));
            continue;
        }
        if status.starts_with('R') {
            findings.push(format!(
                "Evidence file `{path1}` was renamed/deleted on branch (moved to `{rel}`)"
            ));
        }
        let kind =
            if allowed_card.is_some_and(|(th, cid)| rel == format!(".evidence/{th}/{cid}.json")) {
                Some(StructuredFileKind::CardEvidenceJson)
            } else {
                classify_structured_path_in_repo(ws_root, rel)
            };
        match kind {
            Some(StructuredFileKind::ExcerptReceiptJson) => {
                let base_raw =
                    run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{rel}")])
                        .await
                        .ok();
                let branch_raw =
                    run_git_raw_stdout(ws_root, &["show", &format!("{branch_ref}:{rel}")])
                        .await
                        .ok();
                let base_rec = base_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<ExcerptVerifyReceipt>(s).ok());
                let branch_rec = match branch_raw.as_deref() {
                    None => {
                        findings.push(format!("Excerpt receipt `{rel}` is missing on branch"));
                        continue;
                    }
                    Some(s) => match serde_json::from_str::<ExcerptVerifyReceipt>(s) {
                        Ok(r) => r,
                        Err(e) => {
                            findings.push(format!("Unparseable excerpt receipt `{rel}`: {e}"));
                            continue;
                        }
                    },
                };
                let unchanged = base_rec.as_ref().is_some_and(|b| b == &branch_rec);
                if !unchanged {
                    findings.push(format!(
                        "Unauthorized change to excerpt verification receipt `{rel}` on worker branch"
                    ));
                }
            }
            Some(
                StructuredFileKind::ManuscriptReceiptJson
                | StructuredFileKind::ManuscriptSlotReceiptJson
                | StructuredFileKind::SpoolPinsJson,
            ) => {
                findings.push(format!(
                    "Unauthorized change to verification/spool receipt `{rel}` on branch"
                ));
            }
            Some(StructuredFileKind::CardEvidenceJson) => {
                check_card_evidence_tampering(
                    ws_root,
                    merge_base,
                    branch_ref,
                    rel,
                    allowed_card,
                    &mut findings,
                )
                .await;
            }
            _ => {
                findings.push(format!(
                    "Unauthorized file `{rel}` under `.evidence/` on branch"
                ));
            }
        }
    }

    Ok(findings)
}

async fn check_card_evidence_tampering(
    ws_root: &Path,
    merge_base: &str,
    branch_ref: &str,
    rel: &str,
    allowed_card: Option<(&str, &str)>,
    findings: &mut Vec<String>,
) {
    if let Some((allowed_th, allowed_cid)) = allowed_card {
        let expected_rel = format!(".evidence/{allowed_th}/{allowed_cid}.json");
        if rel != expected_rel {
            findings.push(format!(
                "Unauthorized `.evidence/` modification outside target card `{allowed_th}/{allowed_cid}`: `{rel}`"
            ));
            return;
        }
    }
    let rest = rel.strip_prefix(".evidence/").unwrap_or(rel);
    let base_raw = run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{rel}")])
        .await
        .ok();
    let base_ev: EvidenceFile = match base_raw.as_deref() {
        None => EvidenceFile::default(),
        Some(s) => match serde_json::from_str(s) {
            Ok(e) => e,
            Err(err) => {
                findings.push(format!(
                    "Baseline card evidence `{rel}` at `{merge_base}` is unparseable ({err}); refusing automated landing"
                ));
                return;
            }
        },
    };
    let branch_raw = run_git_raw_stdout(ws_root, &["show", &format!("{branch_ref}:{rel}")])
        .await
        .ok();
    let branch_ev: EvidenceFile = match branch_raw.as_deref() {
        None => {
            findings.push(format!("Card evidence `{rel}` is missing on branch"));
            return;
        }
        Some(s) => match serde_json::from_str(s) {
            Ok(e) => e,
            Err(err) => {
                findings.push(format!("Unparseable card evidence `{rel}`: {err}"));
                return;
            }
        },
    };
    if base_ev.human_signoff != branch_ev.human_signoff {
        findings.push(format!(
            "Unauthorized change to `human_signoff` (or `waived_referee_gap_hash`) in `{rel}`"
        ));
    }
    if base_ev.locked_statement_hash != branch_ev.locked_statement_hash
        || base_ev.locked_interface_hash != branch_ev.locked_interface_hash
        || base_ev.locked_lean_signatures != branch_ev.locked_lean_signatures
    {
        findings.push(format!(
            "Unauthorized change to statement lock (`locked_statement_hash` / `locked_interface_hash` / `locked_lean_signatures`) in `{rel}`"
        ));
    }
    if human_only_statement_history(&base_ev) != human_only_statement_history(&branch_ev) {
        findings.push(format!(
            "Unauthorized change to human-only `statement_history` actions in `{rel}`"
        ));
    }
    // Workers and cook branches can only produce automated blind-referee (`IsolatedCli`) PASS
    // verdicts (never newly fabricated `Manual` or `DeterministicPrecheck` PASS verdicts).
    let base_passes = base_ev.all_referee_passes();
    for pass in branch_ev.all_referee_passes() {
        if pass.verdict == crate::model::RefereeVerdict::Pass
            && pass.effective_provenance() != crate::model::RefereeProvenance::IsolatedCli
            && !base_passes.iter().any(|bp| bp == &pass)
        {
            findings.push(format!(
                "Unauthorized non-isolated referee `PASS` verdict (`{}`) introduced in `{rel}` on worker branch",
                pass.reviewer
            ));
        }
    }
    let erased_referee_history = base_ev
        .referee_history
        .iter()
        .any(|be| !branch_ev.referee_history.iter().any(|ce| ce == be));
    if erased_referee_history {
        findings.push(format!(
            "Unauthorized removal or modification of `referee_history` entries in `{rel}`"
        ));
    }
    if let Some(ref base_ref_rec) = base_ev.referee
        && !base_ref_rec.is_precheck()
    {
        let kept_current = branch_ev.referee.as_ref() == Some(base_ref_rec);
        let kept_in_history = branch_ev.referee_history.iter().any(|h| {
            h.claim_hash == base_ref_rec.claim_hash
                && h.verdict == base_ref_rec.verdict
                && h.reviewer == base_ref_rec.reviewer
                && h.recorded_at == base_ref_rec.recorded_at
        });
        if !kept_current && !kept_in_history {
            findings.push(format!(
                "Unauthorized erasure of prior referee record in `{rel}` without preserving it in `referee_history`"
            ));
        }
    }
    let erased_check_failure = base_ev.check_failure_history.iter().any(|be| {
        !branch_ev
            .check_failure_history
            .iter()
            .any(|ce| ce.same_failure_payload(be))
    });
    if erased_check_failure {
        findings.push(format!(
            "Unauthorized removal of `check_failure_history` entries in `{rel}`"
        ));
    }
    if base_ev.checks.values().any(|r| !r.passed) {
        let resolved_base_kind = match rest
            .strip_suffix(".json")
            .and_then(|s| s.split_once('/'))
            .map(|(th, cid)| format!("threads/{th}/cards/{cid}.md"))
        {
            Some(card_rel) => {
                run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{card_rel}")])
                    .await
                    .ok()
                    .and_then(|raw| crate::workspace::split_frontmatter(&raw).ok())
                    .map(|(fm, _)| fm.kind)
            }
            None => None,
        };
        for (cid, base_rec) in &base_ev.checks {
            if base_rec.passed
                || resolved_base_kind
                    .is_some_and(|k| crate::model::is_dead_end_cx_witness_receipt(k, base_rec))
            {
                continue;
            }
            let base_entry = CheckFailureEntry::from_receipt(base_rec, None, None);
            let kept_in_checks = branch_ev
                .checks
                .get(cid)
                .is_some_and(|br| !br.passed && base_entry.matches_receipt(br));
            let kept_in_history = branch_ev
                .check_failure_history
                .iter()
                .any(|e| e.matches_receipt(base_rec));
            if !kept_in_checks && !kept_in_history {
                findings.push(format!(
                    "Unauthorized removal of failing check receipt `{cid}` in `{rel}` without preserving it in `check_failure_history`"
                ));
            }
        }
    }
}

/// Inspect a cook/swarm branch without mutating the workspace: touched cards, verdicts/checks,
/// integrity drift, `.evidence/` tampering, diffstat, and optional unified diff.
pub async fn inspect_cook_branch(
    ws_root: &Path,
    branch: &str,
    include_full_diff: bool,
) -> Result<CookBranchInspection> {
    let info = validate_cook_branch_target(ws_root, branch).await?;
    let mut evidence_tampering =
        detect_unauthorized_evidence_tampering(ws_root, &info.merge_base, &info.branch_ref).await?;
    if let Some(branch_thread) = branch
        .strip_prefix("cook/")
        .and_then(|rest| rest.split('/').next())
        .filter(|t| !t.is_empty())
    {
        let expected_prefix = format!(".evidence/{branch_thread}/");
        for (_st, p) in &info.changed_paths {
            if p.starts_with(".evidence/")
                && !p.starts_with(&expected_prefix)
                && !p.starts_with(".evidence/_")
            {
                evidence_tampering.push(format!(
                    "Unauthorized `.evidence/` modification outside cook target thread `{branch_thread}`: `{p}`"
                ));
            }
        }
    }

    let mut drift_reasons: Vec<String> = Vec::new();
    let mut seen_reasons: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut push_reason = |prefix: Option<&str>, r: String| {
        let formatted = match prefix {
            Some(p) => format!("[{p}] {r}"),
            None => r,
        };
        if seen_reasons.insert(formatted.clone()) {
            drift_reasons.push(formatted);
        }
    };

    let multi_card = info.touched_cards.len() > 1;
    let mut threads_checked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (th, cid) in &info.touched_cards {
        threads_checked.insert(th.clone());
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            th,
            cid,
        )
        .await?;
        let pref = if multi_card {
            Some(format!("{th}/{cid}"))
        } else {
            None
        };
        for r in rep.reasons {
            push_reason(pref.as_deref(), r);
        }
    }
    // Also audit threads touched without card edits (e.g., convention/check/source-only branches)
    for th in &info.touched_threads {
        if threads_checked.contains(th) {
            continue;
        }
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            th,
            "__thread_only__",
        )
        .await?;
        for r in rep.reasons {
            push_reason(None, r);
        }
    }
    // Also audit root-only branches (e.g., only `conventions.toml` or `library/excerpts/` changed)
    if info.touched_cards.is_empty()
        && info.touched_threads.is_empty()
        && !info.changed_paths.is_empty()
    {
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            "__root__",
            "__root__",
        )
        .await?;
        for r in rep.reasons {
            push_reason(None, r);
        }
    }

    // Branch-level out-of-scope audit: allow legitimate multi-card `Claim`/`DeadEnd` cook targets
    // while flagging edits to upstream `Definition`/`Example` cards, `project.toml`, `thread.toml`,
    // agent hooks, or stray files.
    let mut allowed_branch_cards: Vec<(String, String)> = Vec::new();
    for (th, cid) in &info.touched_cards {
        let rel = format!("threads/{th}/cards/{cid}.md");
        let raw_opt =
            match run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.merge_base)])
                .await
            {
                Ok(raw) => Some(raw),
                Err(_) => {
                    run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.branch_ref)])
                        .await
                        .ok()
                }
            };
        let kind_opt = raw_opt.and_then(|raw| {
            crate::workspace::split_frontmatter(&raw)
                .ok()
                .map(|(fm, _)| fm.kind)
        });
        if matches!(kind_opt, Some(CardKind::Claim | CardKind::DeadEnd)) {
            allowed_branch_cards.push((th.clone(), cid.clone()));
        }
    }
    let (oos_reasons, _) = detect_out_of_scope_branch_paths(
        ws_root,
        &info.merge_base,
        &info.branch_ref,
        &allowed_branch_cards,
    )
    .await?;
    for r in oos_reasons {
        push_reason(None, r);
    }

    // Build per-card summaries on the branch
    let mut card_summaries = Vec::new();
    for (th, cid) in &info.touched_cards {
        let rel = format!("threads/{th}/cards/{cid}.md");
        let old_raw = run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.merge_base)])
            .await
            .ok();
        let now_raw = run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.branch_ref)])
            .await
            .ok();
        let deleted = old_raw.is_some() && now_raw.is_none();
        let statement_changed = match (old_raw.as_deref(), now_raw.as_deref()) {
            (Some(o), Some(n)) => {
                match (
                    crate::workspace::split_frontmatter(o),
                    crate::workspace::split_frontmatter(n),
                ) {
                    (Ok((ofm, ob)), Ok((nfm, nb))) => {
                        let (os, _, _) =
                            crate::workspace::split_body_sections_for_kind(&ob, ofm.kind);
                        let (ns, _, _) =
                            crate::workspace::split_body_sections_for_kind(&nb, nfm.kind);
                        compute_card_statement_hash(ofm.kind, &os)
                            != compute_card_statement_hash(nfm.kind, &ns)
                    }
                    _ => true,
                }
            }
            _ => false,
        };
        let ev_rel = format!(".evidence/{th}/{cid}.json");
        let branch_ev: Option<EvidenceFile> =
            run_git_raw_stdout(ws_root, &["show", &format!("{}:{ev_rel}", info.branch_ref)])
                .await
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
        let referee_summary = branch_ev
            .as_ref()
            .and_then(|e| e.referee.as_ref())
            .map(|r| {
                format!(
                    "{} ({}, hash {})",
                    r.verdict,
                    r.reviewer,
                    &r.claim_hash[..7.min(r.claim_hash.len())]
                )
            });
        let checks_summary = branch_ev
            .as_ref()
            .filter(|e| !e.checks.is_empty())
            .map(|e| {
                let total = e.checks.len();
                let passed = e.checks.values().filter(|c| c.passed).count();
                format!("{passed}/{total} checks passed")
            });
        card_summaries.push(CookBranchCardSummary {
            thread: th.clone(),
            card: cid.clone(),
            deleted,
            statement_changed,
            referee_summary,
            checks_summary,
        });
    }

    let diff_stat = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--no-ext-diff",
            "--stat",
            "--no-color",
            &format!("{}..{}", info.merge_base, info.branch_ref),
        ],
    )
    .await
    .unwrap_or_default();

    let full_diff = if include_full_diff {
        run_git_raw_stdout(
            ws_root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-color",
                &format!("{}..{}", info.merge_base, info.branch_ref),
                "--",
                ".",
                ":(exclude).evidence",
            ],
        )
        .await
        .ok()
    } else {
        None
    };

    Ok(CookBranchInspection {
        info,
        drift_reasons,
        evidence_tampering,
        card_summaries,
        diff_stat,
        full_diff,
    })
}

/// Format a human-readable `autocrank cook diff <branch>` report.
pub fn format_cook_diff_report(insp: &CookBranchInspection) -> String {
    let mut out = String::new();
    let short_sha = &insp.info.branch_sha[..7.min(insp.info.branch_sha.len())];
    let short_mb = &insp.info.merge_base[..7.min(insp.info.merge_base.len())];
    out.push_str(&format!(
        "== Cook branch `{}` ({short_sha}, {} commit(s) ahead of HEAD, merge-base {short_mb}) ==\n",
        insp.info.branch, insp.info.commits_ahead
    ));
    if let Some(ref wt) = insp.info.linked_worktree {
        out.push_str(&format!(
            "Worktree: {} ({})\n",
            wt.display(),
            if insp.info.linked_worktree_dirty {
                "DIRTY"
            } else {
                "clean"
            }
        ));
    } else if insp.info.linked_worktree_dirty
        && let Some(ref dwt) = insp.info.dirty_worktree_path
    {
        out.push_str(&format!("External worktree: {} (DIRTY)\n", dwt.display()));
    }

    if !insp.card_summaries.is_empty() {
        out.push_str("\nTouched cards:\n");
        for cs in &insp.card_summaries {
            let mut tags = Vec::new();
            if cs.deleted {
                tags.push("DELETED".to_string());
            }
            if cs.statement_changed {
                tags.push("statement changed".to_string());
            }
            if let Some(ref r) = cs.referee_summary {
                tags.push(format!("referee: {r}"));
            }
            if let Some(ref c) = cs.checks_summary {
                tags.push(c.clone());
            }
            let detail = if tags.is_empty() {
                "no receipts on branch".to_string()
            } else {
                tags.join(" | ")
            };
            out.push_str(&format!("  - {}/{}: {detail}\n", cs.thread, cs.card));
        }
    }

    if !insp.evidence_tampering.is_empty() {
        out.push_str("\n[BLOCKED] Unauthorized `.evidence/` tampering detected:\n");
        for t in &insp.evidence_tampering {
            out.push_str(&format!("  ! {t}\n"));
        }
    }
    if !insp.drift_reasons.is_empty() {
        out.push_str("\n[DRIFT] Integrity drift findings (requires `--accept-drift` to merge):\n");
        for r in &insp.drift_reasons {
            out.push_str(&format!("  - {r}\n"));
        }
    } else if insp.evidence_tampering.is_empty() {
        out.push_str(
            "\nIntegrity check: clean (no statement, convention, source, or check drift).\n",
        );
    }

    if !insp.diff_stat.trim().is_empty() {
        out.push_str("\nDiffstat:\n");
        out.push_str(insp.diff_stat.trim_end());
        out.push('\n');
    }
    if let Some(ref patch) = insp.full_diff
        && !patch.trim().is_empty()
    {
        out.push_str("\nPatch (excluding `.evidence/`):\n");
        out.push_str(patch.trim_end());
        out.push('\n');
    }
    out
}

/// Safely merge a cook/swarm branch into the current workspace with full worker-env,
/// dirty-worktree, tamper, drift, and `AcceptedRevision` provenance gates.
pub async fn merge_cook_branch(
    ws_root: &Path,
    branch: &str,
    accept_drift: bool,
    keep_branch: bool,
) -> Result<CookMergeOutcome> {
    if is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank cook merge` inside an automated cook worker (`{}=1`)",
            crate::drivers::COOK_WORKER_ENV
        );
    }

    let insp = inspect_cook_branch(ws_root, branch, false).await?;
    if insp.info.linked_worktree_dirty {
        let wt_desc = insp
            .info
            .dirty_worktree_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| branch.to_string());
        bail!(
            "linked worktree `{wt_desc}` for branch `{branch}` has uncommitted changes; commit or discard them before merging"
        );
    }
    if !insp.evidence_tampering.is_empty() {
        let details = insp.evidence_tampering.join("; ");
        bail!(
            "refusing to merge `{branch}` due to unauthorized `.evidence/` tampering (cannot be overridden with `--accept-drift`): {details}"
        );
    }
    if !insp.drift_reasons.is_empty() && !accept_drift {
        let details = insp
            .drift_reasons
            .iter()
            .map(|r| format!("  - {r}"))
            .collect::<Vec<_>>()
            .join("\n");
        bail!(
            "refusing to merge `{branch}` due to {} integrity drift finding(s):\n{details}\nInspect with `autocrank cook diff {branch}` and re-run with `--accept-drift` to confirm.",
            insp.drift_reasons.len()
        );
    }

    // Snapshot pre-land statement hashes on touched cards so any accepted statement revision
    // is recorded in `.evidence/<thread>/<card>.json` after landing.
    let mut pre_sh_map: BTreeMap<(String, String), String> = BTreeMap::new();
    if let Ok(ws_pre) = Workspace::load(ws_root) {
        for (th, cid) in &insp.info.touched_cards {
            if let Some(doc) = ws_pre.card(th, cid) {
                pre_sh_map.insert(
                    (th.clone(), cid.clone()),
                    compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section),
                );
            }
        }
    }

    let landed_msg = match crate::worktree::land_branch_into_workspace_with_options(
        ws_root,
        &insp.info.branch,
        insp.info.linked_worktree.as_deref(),
        keep_branch,
    )
    .await?
    {
        crate::worktree::LandResult::Landed(msg) => msg,
        crate::worktree::LandResult::Conflict(reason) => {
            bail!(
                "merge conflict (workspace left clean, branch `{}` preserved): {reason}",
                insp.info.branch
            );
        }
    };

    let mut accepted_revisions = Vec::new();
    if !pre_sh_map.is_empty()
        && let Ok(ws_post) = Workspace::load(ws_root)
    {
        let landed_sha = run_git(ws_root, &["rev-parse", "HEAD"]).await.ok();
        let mut updated_ev_paths = Vec::new();
        for ((th, cid), pre_sh) in pre_sh_map {
            if let Some(doc_post) = ws_post.card(&th, &cid) {
                let post_sh = compute_card_statement_hash(
                    doc_post.frontmatter.kind,
                    &doc_post.statement_section,
                );
                if post_sh != pre_sh {
                    ws_post.update_evidence_strict(&th, &cid, |ev| {
                        ev.append_statement_history(StatementHistoryEntry {
                            from_statement_hash: Some(pre_sh),
                            to_statement_hash: post_sh,
                            recorded_at: chrono::Utc::now(),
                            action: StatementAction::AcceptedRevision,
                            reason: Some(format!(
                                "Branch `{}` merged via `autocrank cook merge --accept-drift`",
                                insp.info.branch
                            )),
                            fidelity: None,
                            git_sha: landed_sha.clone(),
                        });
                        Ok(())
                    })?;
                    updated_ev_paths.push(format!(".evidence/{th}/{cid}.json"));
                    accepted_revisions.push((th, cid));
                }
            }
        }
        if !updated_ev_paths.is_empty() {
            let mut add_args: Vec<&str> = vec!["add", "--"];
            for p in &updated_ev_paths {
                add_args.push(p.as_str());
            }
            run_git(ws_root, &add_args).await?;
            let cards_lbl: Vec<String> = accepted_revisions
                .iter()
                .map(|(t, c)| format!("{t}/{c}"))
                .collect();
            let commit_msg = format!(
                "Record accepted statement revision(s) for {} from `{}`",
                cards_lbl.join(", "),
                insp.info.branch
            );
            run_git(ws_root, &["commit", "-m", &commit_msg]).await?;
        }
    }

    Ok(CookMergeOutcome {
        message: landed_msg,
        accepted_revisions,
        kept_branch: keep_branch,
    })
}
