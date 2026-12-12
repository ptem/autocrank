use crate::drivers::{DriversFile, resolve_record_model_family};
use crate::library::{parse_source_ref, resolve_excerpt_context_ref};
use crate::merge::scan_workspace_conflict_markers;
use crate::merkle::{
    CardKey, WorkspaceEvaluation, build_reverse_adjacency, collect_downstream_cards,
    current_check_file_hashes, is_check_receipt_current_for_state, parse_card_ref, sha256_file,
};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace, normalize_repo_rel_path, safe_join};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::process::Command;

pub const AUDIT_SCHEMA_VERSION: u32 = 1;

const STANDARD_LEAN_AXIOMS: &[&str] = &["propext", "Quot.sound", "Classical.choice"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FamilyCoverage {
    CrossFamily { families: Vec<String> },
    SingleFamily { family: String },
    UnknownFamily,
    None,
}

impl FamilyCoverage {
    pub fn short_label(&self) -> String {
        match self {
            FamilyCoverage::CrossFamily { families } => {
                format!("cross-family ({})", families.join(", "))
            }
            FamilyCoverage::SingleFamily { family } => format!("single-family ({family})"),
            FamilyCoverage::UnknownFamily => "family unknown".to_string(),
            FamilyCoverage::None => "none".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardRefereeAuditSummary {
    pub attempt_count: usize,
    pub prior_non_pass_count: usize,
    pub prior_gap_count: usize,
    pub prior_fail_count: usize,
    pub prior_abstain_count: usize,
    pub current_pass_count: usize,
    pub has_unanchored_current_pass: bool,
    pub family_coverage: FamilyCoverage,
}

/// Shared referee-audit summary for both Workbench `Audit` and `autocrank audit`.
/// Filters current passing receipts by matching `check_file_hashes` so post-merge stale-check
/// passes never fabricate a false `cross-family` badge.
pub fn summarize_card_referee_audit(
    ev: &EvidenceFile,
    st: &DerivedClaimState,
    cur_check_hashes: &BTreeMap<String, String>,
    drivers: &DriversFile,
) -> CardRefereeAuditSummary {
    let hist = ev.effective_referee_history();
    let attempt_count = hist.len();
    let mut prior_gap_count = 0usize;
    let mut prior_fail_count = 0usize;
    let mut prior_abstain_count = 0usize;
    for h in &hist {
        match h.verdict {
            RefereeVerdict::Gap => prior_gap_count += 1,
            RefereeVerdict::Fail => prior_fail_count += 1,
            RefereeVerdict::Abstain => prior_abstain_count += 1,
            RefereeVerdict::Pass => {}
        }
    }
    let prior_non_pass_count = prior_gap_count + prior_fail_count + prior_abstain_count;

    let current_passes = ev.all_referee_passes();
    let has_unanchored_current_pass = current_passes
        .iter()
        .any(|p| !p.is_precheck() && st.matches_receipt_hash(&p.claim_hash) && p.unanchored_quote);

    let governing_pass = st.referee_current
        && ev
            .referee
            .as_ref()
            .is_some_and(|r| r.verdict == RefereeVerdict::Pass && !r.is_precheck());

    let mut current_pass_count = 0usize;
    let mut families: BTreeSet<String> = BTreeSet::new();
    if governing_pass {
        for p in &current_passes {
            if p.is_precheck()
                || p.verdict != RefereeVerdict::Pass
                || !st.matches_receipt_hash(&p.claim_hash)
            {
                continue;
            }
            if !cur_check_hashes.is_empty()
                && !p.check_file_hashes.is_empty()
                && &p.check_file_hashes != cur_check_hashes
            {
                continue;
            }
            current_pass_count += 1;
            if let Some(fam) = resolve_record_model_family(
                p.model_family.as_deref(),
                p.driver.as_deref(),
                p.model.as_deref(),
                drivers,
            ) {
                families.insert(fam);
            }
        }
    }

    let family_coverage = if current_pass_count == 0 {
        FamilyCoverage::None
    } else if families.len() >= 2 {
        FamilyCoverage::CrossFamily {
            families: families.into_iter().collect(),
        }
    } else if let Some(only) = families.into_iter().next() {
        FamilyCoverage::SingleFamily { family: only }
    } else {
        FamilyCoverage::UnknownFamily
    };

    CardRefereeAuditSummary {
        attempt_count,
        prior_non_pass_count,
        prior_gap_count,
        prior_fail_count,
        prior_abstain_count,
        current_pass_count,
        has_unanchored_current_pass,
        family_coverage,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitAuditInfo {
    pub in_git_repo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_commit: Option<String>,
    pub unborn: bool,
    pub dirty: bool,
    pub dirty_in_cone: bool,
    pub dirty_paths: Vec<String>,
    pub dirty_in_cone_paths: Vec<String>,
    pub summary: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HumanVerifiedBreakdown {
    pub formal_and_human: usize,
    pub human_and_referee: usize,
    pub human_gap_waived: usize,
    pub human_override: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaimTierCounts {
    pub total_active_claims: usize,
    pub active_definitions: usize,
    pub active_examples: usize,
    #[serde(default)]
    pub active_dead_ends: usize,
    pub tier_0_blocked_or_open: usize,
    pub tier_1_passed_with_caveats: usize,
    pub tier_2_clean_human_verified: usize,
    pub tier_3_clean_formal_proved: usize,
    pub tier_4_clean_refereed_pass: usize,
    pub human_signed_with_flags: usize,
    pub human_breakdown: HumanVerifiedBreakdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionZeroBlockerItem {
    pub card: String,
    pub title: String,
    pub state: String,
    pub reason: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatementRevisionItem {
    pub card: String,
    pub title: String,
    pub kind: String,
    pub transitions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcerptAuditRow {
    pub source_id: String,
    pub excerpt_slug: String,
    pub title: String,
    pub status: String,
    pub provenance_tag: String,
    pub blast_radius: usize,
    pub affected_cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BareSourceAuditRow {
    pub source_id: String,
    pub provenance: String,
    pub citation: String,
    pub blast_radius: usize,
    pub affected_cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefereeScrutinyItem {
    pub card: String,
    pub title: String,
    pub state: String,
    pub attempts: usize,
    pub prior_gaps: usize,
    pub prior_fails: usize,
    pub prior_abstains: usize,
    pub family_coverage: FamilyCoverage,
    pub unanchored_quote: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaivedGapItem {
    pub card: String,
    pub title: String,
    pub finding_hash_short: String,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RefereeScrutinySummary {
    pub clean_first_try_count: usize,
    pub hard_won_passes: Vec<RefereeScrutinyItem>,
    pub single_or_unknown_family_passes: Vec<RefereeScrutinyItem>,
    pub unanchored_current_passes: Vec<RefereeScrutinyItem>,
    pub waived_gaps: Vec<WaivedGapItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CheckKindCounts {
    pub bound: usize,
    pub passing_current: usize,
    pub failing_current: usize,
    pub stale_or_unrun: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditCheckFailureItem {
    pub card: String,
    pub check_id: String,
    pub kind: String,
    pub exit_code: i32,
    pub ran_at: String,
    pub same_statement: bool,
    pub excerpt: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuditChecksSummary {
    pub formal: CheckKindCounts,
    pub falsification: CheckKindCounts,
    pub sanity: CheckKindCounts,
    pub claims_without_checks: Vec<String>,
    pub non_standard_lean_axioms: Vec<String>,
    #[serde(default)]
    pub recorded_failure_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub historical_failures: Vec<AuditCheckFailureItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    pub schema_version: u32,
    pub project: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub math_merkle_root: String,
    pub short_math_root: String,
    pub git: GitAuditInfo,
    pub strict_failed: bool,
    pub banner: String,
    pub counts: ClaimTierCounts,
    pub integrity_errors: Vec<String>,
    pub open_blockers: Vec<SectionZeroBlockerItem>,
    pub statement_revisions: Vec<StatementRevisionItem>,
    pub excerpts: Vec<ExcerptAuditRow>,
    pub bare_sources: Vec<BareSourceAuditRow>,
    pub referee_scrutiny: RefereeScrutinySummary,
    pub checks_summary: AuditChecksSummary,
}

fn sanitize_audit_text(ws_root: &Path, raw: &str) -> String {
    let root_str = ws_root.display().to_string();
    let with_slash = if root_str.ends_with('/') {
        root_str.clone()
    } else {
        format!("{root_str}/")
    };
    let mut out = raw.replace(&with_slash, "").replace(&root_str, ".");
    if let Ok(canon) = ws_root.canonicalize() {
        let canon_str = canon.display().to_string();
        if canon_str != root_str {
            let canon_slash = if canon_str.ends_with('/') {
                canon_str.clone()
            } else {
                format!("{canon_str}/")
            };
            out = out.replace(&canon_slash, "").replace(&canon_str, ".");
        }
    }
    out
}

fn is_local_only_ignored_path(rel: &str) -> bool {
    let norm = rel.trim_start_matches("./");
    const PREFIXES: &[&str] = &[
        ".ledger/",
        ".autocrank/",
        ".autocrank-worktrees/",
        ".direnv/",
        ".lake/",
        "library/blobs/",
        "library/cache/",
        "site/",
        "target/",
    ];
    const EXACT: &[&str] = &[".ledger", ".autocrank", "drivers.toml", ".DS_Store"];
    EXACT.contains(&norm) || PREFIXES.iter().any(|p| norm.starts_with(p))
}

fn parse_porcelain_z_paths(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        let end = bytes[idx..]
            .iter()
            .position(|&b| b == 0)
            .map_or(bytes.len(), |off| idx + off);
        let rec = &bytes[idx..end];
        idx = end + 1;
        if rec.len() < 4 {
            continue;
        }
        let x = rec[0] as char;
        let y = rec[1] as char;
        let path1 = String::from_utf8_lossy(&rec[3..]).to_string();
        if !path1.is_empty() {
            out.push(path1);
        }
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            // Skip or record the original path in rename/copy pairs
            if idx < bytes.len() {
                let end2 = bytes[idx..]
                    .iter()
                    .position(|&b| b == 0)
                    .map_or(bytes.len(), |off| idx + off);
                let orig = String::from_utf8_lossy(&bytes[idx..end2]).to_string();
                if !orig.is_empty() {
                    out.push(orig);
                }
                idx = end2 + 1;
            }
        }
    }
    out
}

fn is_path_in_thread_cone(
    rel: &str,
    thread_slug: &str,
    cone_threads: &BTreeSet<String>,
    cone_paths: &BTreeSet<String>,
) -> bool {
    let norm = rel.trim_start_matches("./");
    if matches!(
        norm,
        "project.toml"
            | "conventions.toml"
            | "library/index.toml"
            | "lakefile.toml"
            | "lakefile.lean"
            | "lean-toolchain"
    ) {
        return true;
    }
    if norm.starts_with(&format!("threads/{thread_slug}/"))
        || norm.starts_with(&format!(".evidence/{thread_slug}/"))
        || norm.starts_with(".evidence/_excerpts/")
    {
        return true;
    }
    if cone_paths.contains(norm) {
        return true;
    }
    for ct in cone_threads {
        if norm == format!("threads/{ct}/thread.toml")
            || norm == format!("threads/{ct}/conventions.toml")
            || norm == format!("threads/{ct}/sources.toml")
        {
            return true;
        }
    }
    false
}

fn probe_git_audit_info(
    ws: &Workspace,
    thread_filter: Option<&str>,
    cone_threads: &BTreeSet<String>,
    cone_paths: &BTreeSet<String>,
) -> GitAuditInfo {
    let inside = Command::new("git")
        .arg("-C")
        .arg(&ws.root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output();
    let in_git = inside
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true");
    if !in_git {
        return GitAuditInfo {
            in_git_repo: false,
            commit: None,
            short_commit: None,
            unborn: false,
            dirty: false,
            dirty_in_cone: false,
            dirty_paths: Vec::new(),
            dirty_in_cone_paths: Vec::new(),
            summary: "no git repository".to_string(),
        };
    }

    let head = Command::new("git")
        .arg("-C")
        .arg(&ws.root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    let unborn = head.is_none();
    let short_commit = head.as_deref().map(|s| s[..7.min(s.len())].to_string());

    let prefix = Command::new("git")
        .arg("-C")
        .arg(&ws.root)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let status_bytes = Command::new("git")
        .arg("-C")
        .arg(&ws.root)
        .args(["status", "--porcelain=v1", "-z", "-uall", "--", "."])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| o.stdout)
        .unwrap_or_default();

    let mut dirty_set = BTreeSet::new();
    for raw in parse_porcelain_z_paths(&status_bytes) {
        let rel = if !prefix.is_empty() {
            raw.strip_prefix(&prefix).unwrap_or(&raw)
        } else {
            &raw
        };
        let clean = rel.trim_start_matches("./");
        if !clean.is_empty() && !is_local_only_ignored_path(clean) {
            dirty_set.insert(clean.to_string());
        }
    }
    let dirty_paths: Vec<String> = dirty_set.into_iter().collect();
    let dirty = !dirty_paths.is_empty();

    let dirty_in_cone_paths: Vec<String> = match thread_filter {
        Some(tf) => dirty_paths
            .iter()
            .filter(|p| is_path_in_thread_cone(p, tf, cone_threads, cone_paths))
            .cloned()
            .collect(),
        None => dirty_paths.clone(),
    };
    let dirty_in_cone = !dirty_in_cone_paths.is_empty();

    let summary = if unborn {
        if dirty {
            format!("unborn (dirty: {} path(s))", dirty_paths.len())
        } else {
            "unborn (clean)".to_string()
        }
    } else {
        let short = short_commit.as_deref().unwrap_or("unknown");
        if !dirty {
            format!("{short} (clean)")
        } else if thread_filter.is_some() && !dirty_in_cone {
            format!("{short} (dirty; clean in thread cone)")
        } else {
            format!("{short} (dirty: {} path(s))", dirty_in_cone_paths.len())
        }
    };

    GitAuditInfo {
        in_git_repo: true,
        commit: head,
        short_commit,
        unborn,
        dirty,
        dirty_in_cone,
        dirty_paths,
        dirty_in_cone_paths,
        summary,
    }
}

enum ClaimTier {
    SectionZero { reason: String, detail: String },
    PassedWithCaveats,
    CleanHumanVerified,
    CleanFormalProved,
    CleanRefereedPass,
}

fn classify_active_claim(
    td: &ThreadData,
    st: &DerivedClaimState,
    ev_opt: Option<&EvidenceFile>,
) -> ClaimTier {
    if st.statement_lock_broken {
        return ClaimTier::SectionZero {
            reason: "LOCK! statement lock broken".into(),
            detail: "Statement edited after lock; unlock or restore statement.".into(),
        };
    }
    if st.state == EpistemicState::Cycle {
        return ClaimTier::SectionZero {
            reason: "Dependency cycle".into(),
            detail: st.taints.join("; "),
        };
    }
    if st.state == EpistemicState::Falsified {
        let detail = ev_opt
            .and_then(|e| e.referee.as_ref())
            .filter(|r| r.verdict == RefereeVerdict::Fail && st.matches_receipt_hash(&r.claim_hash))
            .and_then(|r| r.lead_finding(140))
            .unwrap_or_else(|| "Bound check failed or referee returned FAIL.".into());
        return ClaimTier::SectionZero {
            reason: "Falsified".into(),
            detail,
        };
    }
    if st.has_failed_check {
        return ClaimTier::SectionZero {
            reason: "Failed bound check".into(),
            detail: "One or more bound checks failed on current hash.".into(),
        };
    }
    if st.check_modified_since_referee {
        return ClaimTier::SectionZero {
            reason: "Check script modified since referee".into(),
            detail: "Re-run bound checks and blind referee audit.".into(),
        };
    }
    if st.state == EpistemicState::RefereeGap || st.has_direct_unwaived_gap() {
        let detail = ev_opt
            .and_then(|e| e.referee.as_ref())
            .filter(|r| st.matches_receipt_hash(&r.claim_hash))
            .and_then(|r| r.lead_finding(140))
            .unwrap_or_else(|| "Open referee GAP on current hash.".into());
        return ClaimTier::SectionZero {
            reason: "Open referee GAP".into(),
            detail,
        };
    }
    if st.state == EpistemicState::RefereeAbstain {
        let detail = ev_opt
            .and_then(|e| e.referee.as_ref())
            .filter(|r| st.matches_receipt_hash(&r.claim_hash))
            .and_then(|r| r.lead_finding(140))
            .unwrap_or_else(|| "Referee abstained; requires human inspection.".into());
        return ClaimTier::SectionZero {
            reason: "Referee ABSTAIN".into(),
            detail,
        };
    }
    if st.has_blocking_taint() {
        let detail = st
            .taint_entries
            .iter()
            .filter(|t| {
                matches!(
                    t.category,
                    TaintCategory::Structural | TaintCategory::SuspectSource
                )
            })
            .map(|t| t.message.clone())
            .collect::<Vec<_>>()
            .join("; ");
        return ClaimTier::SectionZero {
            reason: if st.has_suspect_taint() {
                "Suspect external excerpt".into()
            } else {
                "Structural blocker".into()
            },
            detail,
        };
    }
    if td.config.mode == VerificationMode::Formal && !st.has_passed_formal {
        return ClaimTier::SectionZero {
            reason: "Missing formal proof".into(),
            detail: "Formal thread requires a passing formal_proof check.".into(),
        };
    }
    match st.state {
        EpistemicState::Stale => ClaimTier::SectionZero {
            reason: "Stale".into(),
            detail: "Card or upstream dependency changed since last check/referee.".into(),
        },
        EpistemicState::NeedsReferee => ClaimTier::SectionZero {
            reason: "Awaiting blind referee".into(),
            detail: "Checks pass; blind referee audit not yet recorded on current hash.".into(),
        },
        EpistemicState::Untested => ClaimTier::SectionZero {
            reason: "Untested".into(),
            detail: "No passing bound checks or referee audit recorded.".into(),
        },
        EpistemicState::HumanVerified => {
            if !st.diagnostics.is_empty() {
                ClaimTier::SectionZero {
                    reason: "Diagnostic error".into(),
                    detail: st.diagnostics.join("; "),
                }
            } else if st.taint_entries.is_empty() {
                ClaimTier::CleanHumanVerified
            } else {
                ClaimTier::PassedWithCaveats
            }
        }
        EpistemicState::FormalProved => {
            if !st.diagnostics.is_empty() {
                ClaimTier::SectionZero {
                    reason: "Diagnostic error".into(),
                    detail: st.diagnostics.join("; "),
                }
            } else if st.taint_entries.is_empty() {
                ClaimTier::CleanFormalProved
            } else {
                ClaimTier::PassedWithCaveats
            }
        }
        EpistemicState::RefereedPass => {
            if !st.diagnostics.is_empty() {
                ClaimTier::SectionZero {
                    reason: "Diagnostic error".into(),
                    detail: st.diagnostics.join("; "),
                }
            } else if st.taint_entries.is_empty() {
                ClaimTier::CleanRefereedPass
            } else {
                ClaimTier::PassedWithCaveats
            }
        }
        _ => ClaimTier::SectionZero {
            reason: st.label.clone(),
            detail: st.taints.join("; "),
        },
    }
}

fn short_h(h: &str) -> &str {
    &h[..7.min(h.len())]
}

type RevEventKey = (String, String, String, Option<String>, Option<String>);

fn collect_statement_revisions(st: &DerivedClaimState, ev: &EvidenceFile) -> Vec<String> {
    let mut transitions = Vec::new();
    let mut seen_events: BTreeSet<RevEventKey> = BTreeSet::new();

    // 1. Explicit statement_history entries (ignoring pure initial Lock with from == None,
    //    and omitting clean unchanged-hash H -> H fidelity=equivalent observations).
    let mut sh_entries = ev.statement_history.clone();
    sort_and_dedup_statement_history(&mut sh_entries);
    let mut last_hash: Option<String> = None;
    for entry in &sh_entries {
        if entry.action == StatementAction::Lock && entry.from_statement_hash.is_none() {
            last_hash = Some(entry.to_statement_hash.clone());
            continue;
        }
        let from_s = entry
            .from_statement_hash
            .as_deref()
            .map(short_h)
            .unwrap_or("none");
        let to_s = short_h(&entry.to_statement_hash);
        if entry.action == StatementAction::FidelityCheck
            && entry.from_statement_hash.as_deref() == Some(entry.to_statement_hash.as_str())
            && entry
                .fidelity
                .as_deref()
                .is_some_and(|f| f.trim().eq_ignore_ascii_case("equivalent"))
        {
            continue;
        }
        let action_s = match entry.action {
            StatementAction::Lock => "lock",
            StatementAction::Relock => "relock",
            StatementAction::Unlock => "unlock",
            StatementAction::AcceptedRevision => "accepted_revision",
            StatementAction::FidelityCheck => "fidelity_check",
        };
        let key = if entry.action == StatementAction::FidelityCheck {
            (
                from_s.to_string(),
                to_s.to_string(),
                action_s.to_string(),
                entry.git_sha.as_deref().map(|s| short_h(s).to_string()),
                entry
                    .fidelity
                    .as_deref()
                    .map(|f| f.trim().to_ascii_lowercase()),
            )
        } else {
            (
                from_s.to_string(),
                to_s.to_string(),
                action_s.to_string(),
                None,
                None,
            )
        };
        if seen_events.insert(key) {
            let mut line = format!("{from_s} -> {to_s} ({action_s}");
            if let Some(ref fid) = entry.fidelity
                && !fid.trim().is_empty()
            {
                line.push_str(&format!(", fidelity={}", fid.trim()));
            }
            if let Some(ref sha) = entry.git_sha {
                line.push_str(&format!(", git {}", short_h(sha)));
            }
            line.push(')');
            if let Some(ref rsn) = entry.reason
                && !rsn.trim().is_empty()
            {
                line.push_str(&format!(": {}", rsn.trim()));
            }
            transitions.push(line);
        }
        // Only canonical state transitions advance `last_hash`; observational FidelityCheck
        // entries must not mask unrecorded statement drift in Step 3.
        if entry.action != StatementAction::FidelityCheck {
            last_hash = Some(entry.to_statement_hash.clone());
        }
    }

    // 2. Distinct statement_hash transitions observed across referee_history (skipping legacy None).
    let mut prev_ref_sh: Option<String> = None;
    for h in ev.effective_referee_history() {
        let Some(ref cur_sh) = h.statement_hash else {
            continue;
        };
        if let Some(ref prev) = prev_ref_sh
            && prev != cur_sh
        {
            let from_s = short_h(prev);
            let to_s = short_h(cur_sh);
            let already_recorded = seen_events
                .iter()
                .any(|(f, t, a, _, _)| f == from_s && t == to_s && a != "fidelity_check");
            if !already_recorded
                && seen_events.insert((
                    from_s.to_string(),
                    to_s.to_string(),
                    "referee_observed".to_string(),
                    None,
                    None,
                ))
            {
                let mut line = format!("{from_s} -> {to_s} (observed across referee passes");
                if let Some(ref sha) = h.git_sha {
                    line.push_str(&format!(", git {}", short_h(sha)));
                }
                line.push(')');
                transitions.push(line);
            }
        }
        prev_ref_sh = Some(cur_sh.clone());
    }

    // 3. Current statement hash differs from the latest recorded statement hash (in either history).
    let latest_recorded = prev_ref_sh.or(last_hash);
    if let Some(prev) = latest_recorded
        && prev != st.statement_hash
    {
        let from_s = short_h(&prev);
        let to_s = short_h(&st.statement_hash);
        let already_recorded = seen_events
            .iter()
            .any(|(f, t, a, _, _)| f == from_s && t == to_s && a != "fidelity_check");
        if !already_recorded {
            transitions.push(format!("{from_s} -> {to_s} (current working statement)"));
        }
    }

    transitions
}

fn compute_math_merkle_root(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    cone_threads: &BTreeSet<String>,
    cone_cards: &BTreeSet<CardKey>,
    sanitized_parse_errors: &[String],
) -> String {
    let mut h = Sha256::new();
    h.update(b"autocrank-math-root-v1\n");
    match thread_filter {
        Some(t) => h.update(format!("SCOPE:thread:{t}\n").as_bytes()),
        None => h.update(b"SCOPE:all\n"),
    }
    for t_slug in cone_threads {
        if let Some(td) = ws.threads.get(t_slug) {
            h.update(format!("THREAD:{t_slug}|MODE:{}\n", td.config.mode).as_bytes());
        }
    }
    let mut has_formal_check = false;
    for key in cone_cards {
        let Some(td) = ws.threads.get(&key.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            continue;
        };
        let Some(st) = eval.card(&key.thread, &key.card) else {
            continue;
        };
        h.update(
            format!(
                "CARD:{key}|KIND:{}|LIFE:{}|HASH:{}|STMT:{}\n",
                doc.frontmatter.kind.label(),
                doc.frontmatter.lifecycle,
                st.merkle_hash,
                st.statement_hash,
            )
            .as_bytes(),
        );
        let mut checks: Vec<&CheckSpec> = doc.frontmatter.checks.iter().collect();
        checks.sort_by(|a, b| {
            a.id.cmp(&b.id)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.kind.label().cmp(b.kind.label()))
                .then_with(|| a.runner.cmp(&b.runner))
                .then_with(|| a.target.cmp(&b.target))
                .then_with(|| a.fresh_checker.cmp(&b.fresh_checker))
        });
        for spec in checks {
            if spec.kind == CheckKind::FormalProof {
                has_formal_check = true;
            }
            let sha = crate::lean::compute_check_file_hash(&ws.root, &td.dir, spec)
                .unwrap_or_else(|| "MISSING".to_string());
            h.update(
                format!(
                    "CHK:{}|KIND:{}|PATH:{}|RUNNER:{}|TARGET:{}|FRESH:{}|SHA:{sha}\n",
                    spec.id,
                    spec.kind.label(),
                    spec.path,
                    spec.runner.as_deref().unwrap_or(""),
                    spec.target.as_deref().unwrap_or(""),
                    spec.fresh_checker,
                )
                .as_bytes(),
            );
        }
    }
    if has_formal_check {
        for cfg_name in ["lakefile.toml", "lakefile.lean", "lean-toolchain"] {
            let p = ws.root.join(cfg_name);
            if let Some(sha) = sha256_file(&p) {
                h.update(format!("LEAN_CFG:{cfg_name}|{sha}\n").as_bytes());
            }
            for t_slug in cone_threads {
                if let Some(td) = ws.threads.get(t_slug) {
                    let tp = td.dir.join(cfg_name);
                    if let Some(sha) = sha256_file(&tp) {
                        h.update(
                            format!("LEAN_CFG:threads/{t_slug}/{cfg_name}|{sha}\n").as_bytes(),
                        );
                    }
                }
            }
        }
    }
    for pe in sanitized_parse_errors {
        h.update(format!("PARSE_ERR:{pe}\n").as_bytes());
        if let Some((path_part, _)) = pe.split_once(':') {
            let trimmed = path_part.trim();
            if let Ok(p) = safe_join(&ws.root, trimmed)
                && let Some(sha) = sha256_file(&p)
            {
                h.update(format!("PARSE_ERR_FILE:{trimmed}|{sha}\n").as_bytes());
            }
        }
    }
    hex::encode(h.finalize())
}

/// Build the complete deterministic hand-off audit report for either the whole workspace or a
/// single validated thread slug.
#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
pub fn build_audit_report(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    thread_filter: Option<&str>,
) -> Result<AuditReport> {
    if let Some(tf) = thread_filter
        && !ws.threads.contains_key(tf)
    {
        bail!("unknown thread `{tf}`");
    }

    let in_scope_threads: BTreeSet<String> = match thread_filter {
        Some(tf) => [tf.to_string()].into_iter().collect(),
        None => ws.threads.keys().cloned().collect(),
    };

    // 1. Collect all active in-scope cards + transitive upstream cone (including cross-thread deps).
    let mut in_scope_active: BTreeSet<CardKey> = BTreeSet::new();
    for t_slug in &in_scope_threads {
        if let Some(td) = ws.threads.get(t_slug) {
            for (c_id, doc) in &td.claims {
                if doc.frontmatter.lifecycle == Lifecycle::Active {
                    in_scope_active.insert(CardKey::new(t_slug, c_id));
                }
            }
        }
    }

    let mut cone_cards: BTreeSet<CardKey> = BTreeSet::new();
    let mut cone_threads: BTreeSet<String> = in_scope_threads.clone();
    let mut cone_paths: BTreeSet<String> = BTreeSet::new();
    let mut q: VecDeque<CardKey> = in_scope_active.iter().cloned().collect();
    while let Some(key) = q.pop_front() {
        if !cone_cards.insert(key.clone()) {
            continue;
        }
        cone_threads.insert(key.thread.clone());
        cone_paths.insert(format!("threads/{}/cards/{}.md", key.thread, key.card));
        cone_paths.insert(format!(".evidence/{}/{}.json", key.thread, key.card));
        let Some(td) = ws.threads.get(&key.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            continue;
        };
        if let Some(ref pf) = doc.frontmatter.proof_file {
            let pf_phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, pf_phys) {
                cone_paths.insert(rel);
            }
        }
        if let Some(ref lf) = doc.frontmatter.lean_file {
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, lf) {
                cone_paths.insert(rel);
            }
            if let Ok(abs) = safe_join(&td.dir, lf) {
                let cl = crate::lean::resolve_local_lean_imports(&ws.root, &td.dir, &abs, None);
                for imp_rel in cl.imports.keys() {
                    cone_paths.insert(imp_rel.clone());
                }
            }
        }
        for spec in &doc.frontmatter.checks {
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, &spec.path) {
                cone_paths.insert(rel);
            }
            if spec.kind == CheckKind::FormalProof
                && let Ok(abs) = safe_join(&td.dir, &spec.path)
            {
                let cl = crate::lean::resolve_local_lean_imports(
                    &ws.root,
                    &td.dir,
                    &abs,
                    spec.module.as_deref(),
                );
                for imp_rel in cl.imports.keys() {
                    cone_paths.insert(imp_rel.clone());
                }
                for cfg_name in ["lakefile.toml", "lakefile.lean", "lean-toolchain"] {
                    cone_paths.insert(format!("threads/{}/{cfg_name}", key.thread));
                }
            }
        }
        if doc.frontmatter.kind != CardKind::DeadEnd {
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(&key.thread, raw_dep);
                if ws.card(dt, dc).is_some() {
                    q.push_back(CardKey::new(dt, dc));
                }
            }
        }
        // Track transitive excerpt files and cited source transcripts in cone_paths for accurate
        // thread-cone git dirty and conflict-marker checks.
        let mut ex_q: VecDeque<(String, String)> = VecDeque::new();
        let mut seen_ex: BTreeSet<(String, String)> = BTreeSet::new();
        let mut cited_sids: BTreeSet<String> = BTreeSet::new();
        if let Some(ref ae) = doc.frontmatter.audited_excerpt {
            let (ae_sid, ae_ex) = parse_source_ref(ae);
            cited_sids.insert(ae_sid.to_string());
            if let Some(ae_slug) = ae_ex {
                seen_ex.insert((ae_sid.to_string(), ae_slug.to_string()));
            }
        }
        for raw_src in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw_src);
            cited_sids.insert(sid.to_string());
            if let Some(ex_slug) = ex_opt
                && seen_ex.insert((sid.to_string(), ex_slug.to_string()))
            {
                ex_q.push_back((sid.to_string(), ex_slug.to_string()));
            }
        }
        while let Some((sid, slug)) = ex_q.pop_front() {
            cited_sids.insert(sid.clone());
            cone_paths.insert(format!("library/excerpts/{sid}/{slug}.md"));
            cone_paths.insert(format!(".evidence/_excerpts/{sid}/{slug}.json"));
            if let Some(ex) = ws.library.excerpts.get(&sid).and_then(|m| m.get(&slug)) {
                for raw_ctx in &ex.frontmatter.context {
                    let (csid, cex) = resolve_excerpt_context_ref(&sid, raw_ctx);
                    if seen_ex.insert((csid.to_string(), cex.to_string())) {
                        ex_q.push_back((csid.to_string(), cex.to_string()));
                    }
                }
            }
        }
        for sid in cited_sids {
            let default_rel = format!("transcripts/{sid}.md");
            let tr_rel = ws
                .library
                .index
                .sources
                .get(&sid)
                .and_then(|s| s.transcript.as_deref())
                .unwrap_or(&default_rel);
            let tr_norm = tr_rel.trim().trim_start_matches("./");
            if !tr_norm.is_empty() && !tr_norm.contains("..") {
                let rel_path = format!("library/{tr_norm}");
                if ws.root.join(&rel_path).is_file()
                    || ws
                        .library
                        .index
                        .sources
                        .get(&sid)
                        .is_some_and(|s| s.transcript.is_some())
                {
                    cone_paths.insert(rel_path);
                }
            }
        }
    }

    // 2. Structural & workspace integrity errors (top of Section 0).
    let mut integrity_set: BTreeSet<String> = BTreeSet::new();
    let mut parse_err_set: BTreeSet<String> = BTreeSet::new();

    for conflict_path in scan_workspace_conflict_markers(&ws.root) {
        let in_scope = match thread_filter {
            Some(tf) => is_path_in_thread_cone(&conflict_path, tf, &cone_threads, &cone_paths),
            None => true,
        };
        if in_scope {
            integrity_set.insert(format!(
                "Unresolved Git conflict markers in `{}`",
                sanitize_audit_text(&ws.root, &conflict_path)
            ));
        }
    }

    for err in ws.parse_errors.iter().chain(ws.library.parse_errors.iter()) {
        let clean = sanitize_audit_text(&ws.root, err);
        parse_err_set.insert(clean.clone());
        integrity_set.insert(format!("Parse error: {clean}"));
    }
    for t_slug in &cone_threads {
        if let Some(td) = ws.threads.get(t_slug) {
            for err in &td.parse_errors {
                let clean = sanitize_audit_text(&ws.root, err);
                parse_err_set.insert(clean.clone());
                integrity_set.insert(format!("Parse error (`{t_slug}`): {clean}"));
            }
        }
    }

    // Active cards depending on Parked/Superseded/Abandoned cards, plus broken Definitions/Examples.
    for key in &in_scope_active {
        let td = &ws.threads[&key.thread];
        let doc = &td.claims[&key.card];
        let st = &eval.threads[&key.thread].states[&key.card];

        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&key.thread, raw_dep);
            if let Some(dep_doc) = ws.card(dt, dc)
                && dep_doc.frontmatter.lifecycle != Lifecycle::Active
            {
                integrity_set.insert(format!(
                    "Active card `{key}` depends on {} card `{dt}/{dc}`",
                    dep_doc.frontmatter.lifecycle
                ));
            }
        }

        if doc.frontmatter.kind != CardKind::Claim {
            if st.statement_lock_broken {
                integrity_set.insert(format!(
                    "{} `{key}` has a broken statement lock (`LOCK!`)",
                    doc.frontmatter.kind.label()
                ));
            }
            if st.state == EpistemicState::Cycle {
                integrity_set.insert(format!(
                    "{} `{key}` is in a dependency cycle",
                    doc.frontmatter.kind.label()
                ));
            }
            if st.state == EpistemicState::Falsified || st.has_failed_check {
                integrity_set.insert(format!(
                    "{} `{key}` has a failing check",
                    doc.frontmatter.kind.label()
                ));
            }
            let blocking_msgs: Vec<String> = st
                .taint_entries
                .iter()
                .filter(|t| {
                    if !matches!(
                        t.category,
                        TaintCategory::Structural | TaintCategory::SuspectSource
                    ) {
                        return false;
                    }
                    if t.direct {
                        return true;
                    }
                    // Suppress duplicate noise when the upstream origin is an in-scope active
                    // claim already reported under Open / blocked claims, or a direct inactive
                    // dependency already reported at the loop above.
                    let in_scope_origin_claim = t.origin.as_deref().is_some_and(|orig| {
                        let (ot, oc) = parse_card_ref(&key.thread, orig);
                        let ok = CardKey::new(ot, oc);
                        in_scope_active.contains(&ok)
                            && ws
                                .card(ot, oc)
                                .is_some_and(|d| d.frontmatter.kind == CardKind::Claim)
                    });
                    let direct_inactive_origin = t.origin.as_deref().is_some_and(|orig| {
                        let (ot, oc) = parse_card_ref(&key.thread, orig);
                        doc.frontmatter.deps.iter().any(|raw| {
                            let (dt, dc) = parse_card_ref(&key.thread, raw);
                            dt == ot && dc == oc
                        }) && ws
                            .card(ot, oc)
                            .is_some_and(|d| d.frontmatter.lifecycle != Lifecycle::Active)
                    });
                    !in_scope_origin_claim && !direct_inactive_origin
                })
                .map(|t| sanitize_audit_text(&ws.root, &t.message))
                .collect();
            if !blocking_msgs.is_empty() {
                integrity_set.insert(format!(
                    "{} `{key}` has blocking taint: {}",
                    doc.frontmatter.kind.label(),
                    blocking_msgs.join("; ")
                ));
            }
            for diag in &st.diagnostics {
                integrity_set.insert(format!(
                    "{} `{key}` diagnostic: {}",
                    doc.frontmatter.kind.label(),
                    sanitize_audit_text(&ws.root, diag)
                ));
            }
        } else {
            for diag in &st.diagnostics {
                integrity_set.insert(format!(
                    "Claim `{key}` diagnostic: {}",
                    sanitize_audit_text(&ws.root, diag)
                ));
            }
        }
    }

    let sanitized_parse_errors: Vec<String> = parse_err_set.into_iter().collect();
    let integrity_errors: Vec<String> = integrity_set.into_iter().collect();

    // 3. Deterministic math_merkle_root and Git audit status.
    let math_merkle_root = compute_math_merkle_root(
        ws,
        eval,
        thread_filter,
        &cone_threads,
        &cone_cards,
        &sanitized_parse_errors,
    );
    let short_math_root = math_merkle_root[..12.min(math_merkle_root.len())].to_string();
    let git = probe_git_audit_info(ws, thread_filter, &cone_threads, &cone_paths);

    // 4. Classify every active in-scope card into mutually exclusive tiers, collect revisions,
    //    referee scrutiny, and check rigor summary.
    let mut counts = ClaimTierCounts::default();
    let mut open_blockers = Vec::new();
    let mut statement_revisions = Vec::new();
    let mut referee_scrutiny = RefereeScrutinySummary::default();
    let mut checks_summary = AuditChecksSummary::default();

    for key in &in_scope_active {
        let td = &ws.threads[&key.thread];
        let doc = &td.claims[&key.card];
        let st = &eval.threads[&key.thread].states[&key.card];
        let ev_opt = td.evidence.get(&key.card);

        if let Some(ev) = ev_opt {
            let transitions = collect_statement_revisions(st, ev);
            if !transitions.is_empty() {
                statement_revisions.push(StatementRevisionItem {
                    card: key.to_string(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind.label().to_string(),
                    transitions,
                });
            }
        }

        // Check rigor accounting across all active cards with bound checks.
        for spec in &doc.frontmatter.checks {
            let bucket = match spec.kind {
                CheckKind::FormalProof => &mut checks_summary.formal,
                CheckKind::Falsification => &mut checks_summary.falsification,
                CheckKind::Sanity => &mut checks_summary.sanity,
            };
            bucket.bound += 1;
            match ev_opt.and_then(|e| e.checks.get(&spec.id)) {
                Some(rec) if is_check_receipt_current_for_state(td, spec, rec, st) => {
                    if rec.passed {
                        bucket.passing_current += 1;
                    } else {
                        bucket.failing_current += 1;
                    }
                    if spec.kind == CheckKind::FormalProof
                        && let Some(ref axioms) = rec.lean_axioms
                    {
                        let non_std: Vec<&str> = axioms
                            .iter()
                            .map(String::as_str)
                            .filter(|a| !STANDARD_LEAN_AXIOMS.contains(a))
                            .collect();
                        if !non_std.is_empty() {
                            checks_summary.non_standard_lean_axioms.push(format!(
                                "`{key}` ({}): {}",
                                spec.id,
                                non_std.join(", ")
                            ));
                        }
                    }
                }
                _ => {
                    bucket.stale_or_unrun += 1;
                }
            }
        }

        // Preserve check failure / counterexample memory across all active cards (including
        // definitions, examples, and prior claim failures on dead ends).
        if let Some(ev) = ev_opt
            && !ev.check_failure_history.is_empty()
        {
            checks_summary.recorded_failure_count += ev.check_failure_history.len();
            for entry in ev.check_failure_history.iter().rev() {
                let mut raw_excerpt = if !entry.stderr_tail.trim().is_empty() {
                    entry.stderr_tail.trim().to_string()
                } else if !entry.stdout_tail.trim().is_empty() {
                    entry.stdout_tail.trim().to_string()
                } else {
                    String::new()
                };
                if let Some(ref axioms) = entry.lean_axioms {
                    let non_std: Vec<&str> = axioms
                        .iter()
                        .map(String::as_str)
                        .filter(|a| !STANDARD_LEAN_AXIOMS.contains(a))
                        .collect();
                    if !non_std.is_empty() {
                        let ax_note = format!("non-standard axioms: {}", non_std.join(", "));
                        if raw_excerpt.is_empty() {
                            raw_excerpt = ax_note;
                        } else {
                            raw_excerpt = format!("{ax_note}; {raw_excerpt}");
                        }
                    }
                }
                let sanitized = sanitize_audit_text(&ws.root, &raw_excerpt);
                let single_line = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
                let excerpt = if single_line.is_empty() {
                    "(no output)".to_string()
                } else {
                    crate::model::truncate_finding_text(&single_line, 160)
                };
                checks_summary
                    .historical_failures
                    .push(AuditCheckFailureItem {
                        card: key.to_string(),
                        check_id: entry.check_id.clone(),
                        kind: entry.kind.label().to_string(),
                        exit_code: entry.exit_code,
                        ran_at: entry.ran_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                        same_statement: entry.statement_hash.as_deref()
                            == Some(st.statement_hash.as_str()),
                        excerpt,
                    });
            }
        }

        match doc.frontmatter.kind {
            CardKind::Definition => {
                counts.active_definitions += 1;
                continue;
            }
            CardKind::Example => {
                counts.active_examples += 1;
                continue;
            }
            CardKind::DeadEnd => {
                counts.active_dead_ends += 1;
                continue;
            }
            CardKind::Claim => {
                counts.total_active_claims += 1;
            }
        }

        if doc.frontmatter.checks.is_empty() {
            checks_summary.claims_without_checks.push(key.to_string());
        }

        let tier = classify_active_claim(td, st, ev_opt);
        let is_passing_tier = !matches!(tier, ClaimTier::SectionZero { .. });
        match tier {
            ClaimTier::SectionZero { reason, detail } => {
                counts.tier_0_blocked_or_open += 1;
                if st.human_current {
                    counts.human_signed_with_flags += 1;
                }
                open_blockers.push(SectionZeroBlockerItem {
                    card: key.to_string(),
                    title: doc.frontmatter.title.clone(),
                    state: st.label.clone(),
                    reason,
                    detail: sanitize_audit_text(&ws.root, &detail),
                });
            }
            ClaimTier::PassedWithCaveats => {
                counts.tier_1_passed_with_caveats += 1;
                if st.human_current {
                    counts.human_signed_with_flags += 1;
                }
            }
            ClaimTier::CleanHumanVerified => {
                counts.tier_2_clean_human_verified += 1;
                if st.has_passed_formal {
                    counts.human_breakdown.formal_and_human += 1;
                } else if st.referee_gap_waived {
                    counts.human_breakdown.human_gap_waived += 1;
                } else if st.referee_current
                    && ev_opt
                        .and_then(|e| e.referee.as_ref())
                        .is_some_and(|r| r.verdict == RefereeVerdict::Pass && !r.is_precheck())
                {
                    counts.human_breakdown.human_and_referee += 1;
                } else {
                    counts.human_breakdown.human_override += 1;
                }
            }
            ClaimTier::CleanFormalProved => {
                counts.tier_3_clean_formal_proved += 1;
            }
            ClaimTier::CleanRefereedPass => {
                counts.tier_4_clean_refereed_pass += 1;
            }
        }

        if let Some(ev) = ev_opt {
            let cur_check_hashes = current_check_file_hashes(td, doc);
            let ref_sum = summarize_card_referee_audit(ev, st, &cur_check_hashes, drivers);

            if st.referee_gap_waived
                && let Some(ref hs) = ev.human_signoff
            {
                let fp_short = hs
                    .waived_referee_gap_hash
                    .as_deref()
                    .map(short_h)
                    .unwrap_or("unknown")
                    .to_string();
                referee_scrutiny.waived_gaps.push(WaivedGapItem {
                    card: key.to_string(),
                    title: doc.frontmatter.title.clone(),
                    finding_hash_short: fp_short,
                    note: hs.note.trim().to_string(),
                    signed_by: hs.signed_by.clone(),
                });
            }

            let scrutiny_item = RefereeScrutinyItem {
                card: key.to_string(),
                title: doc.frontmatter.title.clone(),
                state: st.label.clone(),
                attempts: ref_sum.attempt_count,
                prior_gaps: ref_sum.prior_gap_count,
                prior_fails: ref_sum.prior_fail_count,
                prior_abstains: ref_sum.prior_abstain_count,
                family_coverage: ref_sum.family_coverage.clone(),
                unanchored_quote: ref_sum.has_unanchored_current_pass,
            };

            if ref_sum.has_unanchored_current_pass {
                referee_scrutiny
                    .unanchored_current_passes
                    .push(scrutiny_item.clone());
            }

            if is_passing_tier && ref_sum.current_pass_count > 0 {
                if ref_sum.prior_non_pass_count > 0 {
                    referee_scrutiny.hard_won_passes.push(scrutiny_item.clone());
                } else if ref_sum.attempt_count == 1 && st.taint_entries.is_empty() {
                    referee_scrutiny.clean_first_try_count += 1;
                }
                if matches!(
                    ref_sum.family_coverage,
                    FamilyCoverage::SingleFamily { .. } | FamilyCoverage::UnknownFamily
                ) {
                    referee_scrutiny
                        .single_or_unknown_family_passes
                        .push(scrutiny_item);
                }
            }
        }
    }

    // 5. Transitive excerpt & bare-source blast radius (1 multi-source BFS per excerpt, zero diamond double-counting).
    let rev_adj = build_reverse_adjacency(ws);
    let mut excerpt_seeds: BTreeMap<(String, String), BTreeSet<CardKey>> = BTreeMap::new();
    let mut bare_source_seeds: BTreeMap<String, (String, String, BTreeSet<CardKey>)> =
        BTreeMap::new();

    for key in &cone_cards {
        let Some(td) = ws.threads.get(&key.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            continue;
        };
        if doc.frontmatter.lifecycle != Lifecycle::Active
            || doc.frontmatter.kind == CardKind::DeadEnd
        {
            continue;
        }
        let mut ex_q: VecDeque<(String, String)> = VecDeque::new();
        let mut seen_ex: BTreeSet<(String, String)> = BTreeSet::new();
        if let Some(ref ae) = doc.frontmatter.audited_excerpt {
            let (ae_sid, ae_ex) = parse_source_ref(ae);
            if let Some(ae_slug) = ae_ex {
                seen_ex.insert((ae_sid.to_string(), ae_slug.to_string()));
            }
        }
        for raw_src in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw_src);
            if let Some(ex_slug) = ex_opt {
                if seen_ex.insert((sid.to_string(), ex_slug.to_string())) {
                    ex_q.push_back((sid.to_string(), ex_slug.to_string()));
                }
            } else {
                let (prov, cit) = if let Some(s) = td.sources.sources.get(sid) {
                    (s.provenance.label().to_string(), s.citation.clone())
                } else if let Some(ls) = ws.library.index.sources.get(sid) {
                    (ls.provenance.label().to_string(), ls.citation.clone())
                } else {
                    ("missing".to_string(), "[unregistered source]".to_string())
                };
                bare_source_seeds
                    .entry(sid.to_string())
                    .or_insert_with(|| (prov, cit, BTreeSet::new()))
                    .2
                    .insert(key.clone());
            }
        }
        while let Some((sid, slug)) = ex_q.pop_front() {
            excerpt_seeds
                .entry((sid.clone(), slug.clone()))
                .or_default()
                .insert(key.clone());
            if let Some(ex) = ws.library.excerpts.get(&sid).and_then(|m| m.get(&slug)) {
                for raw_ctx in &ex.frontmatter.context {
                    let (csid, cex) = resolve_excerpt_context_ref(&sid, raw_ctx);
                    if seen_ex.insert((csid.to_string(), cex.to_string())) {
                        ex_q.push_back((csid.to_string(), cex.to_string()));
                    }
                }
            }
        }
    }

    let mut excerpts = Vec::new();
    for ((sid, slug), seeds) in excerpt_seeds {
        let mut affected = collect_downstream_cards(&rev_adj, seeds.iter().cloned());
        affected.extend(seeds);
        let in_scope_affected: Vec<String> = affected
            .into_iter()
            .filter(|k| in_scope_active.contains(k))
            .map(|k| k.to_string())
            .collect();
        if in_scope_affected.is_empty() {
            continue;
        }
        let (title, status, provenance_tag) =
            match ws.library.excerpts.get(&sid).and_then(|m| m.get(&slug)) {
                None => (
                    "[missing excerpt]".to_string(),
                    "missing".to_string(),
                    "missing".to_string(),
                ),
                Some(ex) => {
                    let title = ex.frontmatter.title.clone();
                    if ex.frontmatter.suspect {
                        (title, "suspect".to_string(), "suspect".to_string())
                    } else if ws.library.has_invalid_excerpt_receipt(&sid, &slug) {
                        (
                            title,
                            "corrupt_receipt".to_string(),
                            "corrupt_receipt".to_string(),
                        )
                    } else if ws.library.is_excerpt_receipt_stale(&sid, &slug) {
                        (
                            title,
                            "modified_after_verify".to_string(),
                            "modified_after_verify".to_string(),
                        )
                    } else if ws.library.has_missing_excerpt_receipt(&sid, &slug) {
                        (
                            title,
                            "missing_receipt".to_string(),
                            "missing_receipt".to_string(),
                        )
                    } else if ws.library.is_excerpt_verified(&sid, &slug) {
                        let prov = match ws
                            .library
                            .excerpt_receipts
                            .get(&sid)
                            .and_then(|m| m.get(&slug))
                        {
                            Some(rec) => match rec.method {
                                ExcerptVerifyMethod::HumanVerified => {
                                    match rec.signed_by.as_deref().filter(|s| !s.trim().is_empty())
                                    {
                                        Some(who) => format!("verified (human: {})", who.trim()),
                                        None => "verified (human)".to_string(),
                                    }
                                }
                                ExcerptVerifyMethod::OpenedTexExact => {
                                    "verified (opened_tex)".to_string()
                                }
                            },
                            None => "missing_receipt".to_string(),
                        };
                        (title, "verified".to_string(), prov)
                    } else {
                        let lbl = ex.frontmatter.status.label().to_string();
                        (title, lbl.clone(), lbl)
                    }
                }
            };
        excerpts.push(ExcerptAuditRow {
            source_id: sid,
            excerpt_slug: slug,
            title,
            status,
            provenance_tag,
            blast_radius: in_scope_affected.len(),
            affected_cards: in_scope_affected,
        });
    }
    let excerpt_rank = |status: &str| -> u8 {
        match status {
            "missing" => 0,
            "suspect" => 1,
            "corrupt_receipt" => 2,
            "modified_after_verify" => 3,
            "ocr_unverified" => 4,
            "draft" => 5,
            _ => 6,
        }
    };
    excerpts.sort_by(|a, b| {
        excerpt_rank(&a.status)
            .cmp(&excerpt_rank(&b.status))
            .then_with(|| b.blast_radius.cmp(&a.blast_radius))
            .then_with(|| a.source_id.cmp(&b.source_id))
            .then_with(|| a.excerpt_slug.cmp(&b.excerpt_slug))
    });

    let mut bare_sources = Vec::new();
    for (sid, (provenance, citation, seeds)) in bare_source_seeds {
        let mut affected = collect_downstream_cards(&rev_adj, seeds.iter().cloned());
        affected.extend(seeds);
        let in_scope_affected: Vec<String> = affected
            .into_iter()
            .filter(|k| in_scope_active.contains(k))
            .map(|k| k.to_string())
            .collect();
        if in_scope_affected.is_empty() {
            continue;
        }
        bare_sources.push(BareSourceAuditRow {
            source_id: sid,
            provenance,
            citation,
            blast_radius: in_scope_affected.len(),
            affected_cards: in_scope_affected,
        });
    }
    bare_sources.sort_by(|a, b| {
        b.blast_radius
            .cmp(&a.blast_radius)
            .then_with(|| a.source_id.cmp(&b.source_id))
    });

    let strict_failed = !integrity_errors.is_empty() || !open_blockers.is_empty();

    let scope = match thread_filter {
        Some(t) => format!("thread:{t}"),
        None => "all".to_string(),
    };

    let signed_extra = if counts.human_signed_with_flags > 0 {
        format!(
            " (+{} human-signed with open blockers/flags)",
            counts.human_signed_with_flags
        )
    } else {
        String::new()
    };
    let banner = format!(
        "{}/{} human-verified{} · {} formal · {} refereed · {} caveat-flagged · {} open/blocked · commit {} · math root {}",
        counts.tier_2_clean_human_verified,
        counts.total_active_claims,
        signed_extra,
        counts.tier_3_clean_formal_proved,
        counts.tier_4_clean_refereed_pass,
        counts.tier_1_passed_with_caveats,
        counts.tier_0_blocked_or_open,
        git.summary,
        short_math_root,
    );

    Ok(AuditReport {
        schema_version: AUDIT_SCHEMA_VERSION,
        project: ws.config.name.clone(),
        scope,
        thread: thread_filter.map(str::to_string),
        math_merkle_root,
        short_math_root,
        git,
        strict_failed,
        banner,
        counts,
        integrity_errors,
        open_blockers,
        statement_revisions,
        excerpts,
        bare_sources,
        referee_scrutiny,
        checks_summary,
    })
}

/// Render a human-readable, Merkle-bound Markdown hand-off audit dossier.
pub fn render_audit_markdown(report: &AuditReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Audit Dossier: `{}` ({})\n\n",
        report.project, report.scope
    ));
    out.push_str(&format!("- **Status:** {}\n", report.banner));
    out.push_str(&format!(
        "- **Math Merkle root:** `{}`\n",
        report.math_merkle_root
    ));
    out.push_str(&format!("- **Git revision:** {}\n", report.git.summary));
    if !report.git.dirty_in_cone_paths.is_empty() {
        let shown: Vec<&str> = report
            .git
            .dirty_in_cone_paths
            .iter()
            .take(10)
            .map(String::as_str)
            .collect();
        let extra = report
            .git
            .dirty_in_cone_paths
            .len()
            .saturating_sub(shown.len());
        let suffix = if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "- **Dirty paths in scope:** `{}`{suffix}\n",
            shown.join("`, `")
        ));
    }
    let c = &report.counts;
    let dead_suffix = if c.active_dead_ends > 0 {
        format!(" · {} pruned dead ends", c.active_dead_ends)
    } else {
        String::new()
    };
    out.push_str(&format!(
        "- **Active cards:** {} claims ({} clean human-verified [{} formal+human, {} human+referee, {} gap-waived, {} override], {} clean formal, {} clean refereed, {} passed with caveats, {} blocked/open) · {} definitions · {} examples{dead_suffix}\n",
        c.total_active_claims,
        c.tier_2_clean_human_verified,
        c.human_breakdown.formal_and_human,
        c.human_breakdown.human_and_referee,
        c.human_breakdown.human_gap_waived,
        c.human_breakdown.human_override,
        c.tier_3_clean_formal_proved,
        c.tier_4_clean_refereed_pass,
        c.tier_1_passed_with_caveats,
        c.tier_0_blocked_or_open,
        c.active_definitions,
        c.active_examples,
    ));

    // Section (0): Structural integrity & open blockers
    out.push_str("\n## 0. Integrity & Open Blockers\n\n");
    if report.integrity_errors.is_empty() && report.open_blockers.is_empty() {
        out.push_str("None. Zero structural errors and zero open claim blockers.\n");
    } else {
        if !report.integrity_errors.is_empty() {
            out.push_str("### Structural & integrity errors\n");
            for err in &report.integrity_errors {
                out.push_str(&format!("- {err}\n"));
            }
            out.push('\n');
        }
        if !report.open_blockers.is_empty() {
            out.push_str("### Open / blocked claims\n");
            for b in &report.open_blockers {
                if b.detail.trim().is_empty() {
                    out.push_str(&format!(
                        "- `{}` ({}) — **{}**: {}\n",
                        b.card, b.title, b.reason, b.state
                    ));
                } else {
                    out.push_str(&format!(
                        "- `{}` ({}) — **{}**: {}\n",
                        b.card, b.title, b.reason, b.detail
                    ));
                }
            }
        }
    }

    // Section (1): Statement revisions
    out.push_str("\n## 1. Statement Revisions\n\n");
    if report.statement_revisions.is_empty() {
        out.push_str("No recorded statement revisions across active cards.\n");
    } else {
        for rev in &report.statement_revisions {
            out.push_str(&format!(
                "- `{}` ({}, {}): {}\n",
                rev.card,
                rev.title,
                rev.kind,
                rev.transitions.join(" ; ")
            ));
        }
    }

    // Section (2): External excerpts & cited sources by blast radius
    out.push_str("\n## 2. Cited Excerpts & Sources (by Blast Radius)\n\n");
    if report.excerpts.is_empty() && report.bare_sources.is_empty() {
        out.push_str("No external sources or excerpts cited in scope.\n");
    } else {
        if !report.excerpts.is_empty() {
            out.push_str("| Excerpt | Status | Blast radius | Affected cards |\n| --- | --- | ---: | --- |\n");
            for ex in &report.excerpts {
                let cards_preview: Vec<String> = ex
                    .affected_cards
                    .iter()
                    .take(5)
                    .map(|c| format!("`{c}`"))
                    .collect();
                let extra = ex.affected_cards.len().saturating_sub(cards_preview.len());
                let suffix = if extra > 0 {
                    format!(" (+{extra})")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "| `{}#{}` ({}) | {} | {} | {}{} |\n",
                    ex.source_id,
                    ex.excerpt_slug,
                    ex.title,
                    ex.provenance_tag,
                    ex.blast_radius,
                    cards_preview.join(", "),
                    suffix
                ));
            }
        }
        if !report.bare_sources.is_empty() {
            out.push_str("\n### Unpinned bare sources\n");
            for bs in &report.bare_sources {
                out.push_str(&format!(
                    "- `{}` [{}] ({}) — affects {} card(s): `{}`\n",
                    bs.source_id,
                    bs.provenance,
                    bs.citation,
                    bs.blast_radius,
                    bs.affected_cards.join("`, `")
                ));
            }
        }
    }

    // Section (3): Referee scrutiny
    out.push_str("\n## 3. Referee Scrutiny & Family Independence\n\n");
    let rs = &report.referee_scrutiny;
    out.push_str(&format!(
        "- **Clean first-try PASSes:** {}\n",
        rs.clean_first_try_count
    ));
    if !rs.hard_won_passes.is_empty() {
        out.push_str("\n### Hard-won PASSes (prior GAP/FAIL/ABSTAIN)\n");
        for item in &rs.hard_won_passes {
            out.push_str(&format!(
                "- `{}` ({}) — {} attempt(s), {} prior GAP / {} FAIL / {} ABSTAIN · {}\n",
                item.card,
                item.title,
                item.attempts,
                item.prior_gaps,
                item.prior_fails,
                item.prior_abstains,
                item.family_coverage.short_label(),
            ));
        }
    }
    if !rs.single_or_unknown_family_passes.is_empty() {
        out.push_str("\n### Single-family or unknown-family PASSes\n");
        for item in &rs.single_or_unknown_family_passes {
            out.push_str(&format!(
                "- `{}` ({}) — {} · {} attempt(s)\n",
                item.card,
                item.title,
                item.family_coverage.short_label(),
                item.attempts,
            ));
        }
    }
    if !rs.unanchored_current_passes.is_empty() {
        out.push_str("\n### Unanchored referee findings\n");
        for item in &rs.unanchored_current_passes {
            out.push_str(&format!(
                "- `{}` ({}) — current verdict flagged `unanchored_quote`\n",
                item.card, item.title
            ));
        }
    }
    if !rs.waived_gaps.is_empty() {
        out.push_str("\n### Human-waived GAPs\n");
        for wg in &rs.waived_gaps {
            let by_s = wg
                .signed_by
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" by {}", s.trim()))
                .unwrap_or_default();
            out.push_str(&format!(
                "- `{}` ({}) — waived finding `{}`{by_s}: {}\n",
                wg.card, wg.title, wg.finding_hash_short, wg.note
            ));
        }
    }

    // Section (4): Check rigor
    out.push_str("\n## 4. Bound Check Rigor\n\n");
    let ck = &report.checks_summary;
    out.push_str(&format!(
        "- **Formal (`formal_proof`):** {}/{} current-passing ({} failing, {} stale/unrun)\n\
         - **Falsification (`falsification`):** {}/{} current-passing ({} failing, {} stale/unrun)\n\
         - **Sanity (`sanity`):** {}/{} current-passing ({} failing, {} stale/unrun)\n",
        ck.formal.passing_current,
        ck.formal.bound,
        ck.formal.failing_current,
        ck.formal.stale_or_unrun,
        ck.falsification.passing_current,
        ck.falsification.bound,
        ck.falsification.failing_current,
        ck.falsification.stale_or_unrun,
        ck.sanity.passing_current,
        ck.sanity.bound,
        ck.sanity.failing_current,
        ck.sanity.stale_or_unrun,
    ));
    if !ck.non_standard_lean_axioms.is_empty() {
        out.push_str(&format!(
            "- **Non-standard Lean axioms:** {}\n",
            ck.non_standard_lean_axioms.join("; ")
        ));
    }
    if !ck.claims_without_checks.is_empty() {
        out.push_str(&format!(
            "- **Claims with zero bound checks ({}):** `{}`\n",
            ck.claims_without_checks.len(),
            ck.claims_without_checks.join("`, `")
        ));
    }
    if ck.recorded_failure_count > 0 {
        out.push_str(&format!(
            "- **Recorded check failures / counterexamples ({}):**\n",
            ck.recorded_failure_count
        ));
        for item in ck.historical_failures.iter().take(10) {
            let stmt_tag = if item.same_statement {
                "current stmt"
            } else {
                "prior stmt"
            };
            out.push_str(&format!(
                "  - `{}` · `{}` ({}, exit {}, {}, {}): {}\n",
                item.card,
                item.check_id,
                item.kind,
                item.exit_code,
                item.ran_at,
                stmt_tag,
                item.excerpt
            ));
        }
        if ck.historical_failures.len() > 10 {
            out.push_str(&format!(
                "  - ... (+{} more in JSON)\n",
                ck.historical_failures.len() - 10
            ));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merkle::evaluate_workspace;
    use crate::workspace::{create_thread, init_workspace, lock_card_statement};
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    fn run_git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn audit_tiers_are_mutually_exclusive_root_is_deterministic_and_paths_sanitized() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "audit-demo", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t2", "T2", "Q2", VerificationMode::Informal).unwrap();

        // Shared upstream def in t2 citing a library excerpt with context
        let pdf_path = root.join("src.pdf");
        fs::write(&pdf_path, b"%PDF-1.4\n%%EOF\n").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf_path,
            Some("Paper 2025"),
            Some("paper25"),
            false,
        ))
        .unwrap();
        let (ctx_slug, _) = crate::library::create_excerpt_with_meta(
            root,
            "paper25",
            "Standing Notation",
            Some("1"),
            Some(1),
            None,
            ExcerptStatus::Draft,
            Some("Notation body."),
            &[],
            &[],
        )
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt_with_meta(
            root,
            "paper25",
            "Main Theorem",
            Some("2"),
            Some(2),
            None,
            ExcerptStatus::Draft,
            Some("Main theorem body."),
            &[ctx_slug],
            &[],
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/def1.md"),
            format!(
                "+++\ntitle = \"Shared Def\"\nkind = \"definition\"\nsources = [\"paper25#{ex_slug}\"]\n+++\n\n## Definition\n\nA shared setup.\n"
            ),
        )
        .unwrap();
        fs::write(root.join("threads/t1/checks/ok.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        // c1: diamond top depending on t2/def1; will get clean human-verified + referee pass + statement revision
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\ndeps = [\"t2/def1\"]\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nStatement one.\n\n## Proof\n\nProof one.\n",
        )
        .unwrap();
        // c2 & c3 form a diamond below c1 -> blast radius of paper25#ex_slug in t1 must count {c1, c2, c3, c4} = 4 without double-counting c4!
        fs::write(
            root.join("threads/t1/cards/c2.md"),
            "+++\ntitle = \"Claim Two\"\ndeps = [\"c1\"]\n+++\n\n## Statement\n\nStatement two.\n\n## Proof\n\nProof two.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c3.md"),
            "+++\ntitle = \"Claim Three\"\ndeps = [\"c1\"]\n+++\n\n## Statement\n\nStatement three.\n\n## Proof\n\nProof three.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c4.md"),
            "+++\ntitle = \"Diamond Leaf\"\ndeps = [\"c2\", \"c3\"]\n+++\n\n## Statement\n\nDiamond leaf.\n\n## Proof\n\nDiamond proof.\n",
        )
        .unwrap();

        run_git(root, &["init", "-b", "main"]);
        run_git(root, &["config", "user.email", "test@example.com"]);
        run_git(root, &["config", "user.name", "Test"]);
        run_git(root, &["add", "-A"]);
        run_git(root, &["commit", "-m", "initial"]);

        // Run check + lock + referee pass + prior gap on c1
        let ws0 = Workspace::load(root).unwrap();
        rt.block_on(crate::runners::run_bound_check(&ws0, "t1", "c1", "ok"))
            .unwrap();
        lock_card_statement(&ws0, "t1", "c1", false).unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let st1 = eval1.card("t1", "c1").unwrap();
        let cur_chk =
            current_check_file_hashes(&ws1.threads["t1"], &ws1.threads["t1"].claims["c1"]);
        let mut ev1 = ws1.load_evidence("t1", "c1");
        let t0 = Utc::now();
        ev1.record_referee_pass_with_context(
            RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: "old-hash".into(),
                reviewer: "driver:claude-code".into(),
                driver: Some("claude-code".into()),
                model: Some("claude-opus-4-6".into()),
                model_family: Some("anthropic".into()),
                effort: Some("high".into()),
                notes: "Gaps: old gap.".into(),
                recorded_at: t0 - chrono::Duration::seconds(30),
                check_file_hashes: cur_chk.clone(),
                unanchored_quote: false,
            },
            None,
            Some("oldstmt0000".into()),
            None,
        );
        ev1.record_referee_pass_with_context(
            RefereeRecord {
                verdict: RefereeVerdict::Pass,
                claim_hash: st1.merkle_hash.clone(),
                reviewer: "driver:claude-code".into(),
                driver: Some("claude-code".into()),
                model: Some("claude-opus-4-6".into()),
                model_family: Some("anthropic".into()),
                effort: Some("high".into()),
                notes: "Clean pass.".into(),
                recorded_at: t0,
                check_file_hashes: cur_chk,
                unanchored_quote: false,
            },
            st1.legacy_merkle_hash.as_deref(),
            Some(st1.statement_hash.clone()),
            None,
        );
        ws1.save_evidence("t1", "c1", &ev1).unwrap();
        run_git(root, &["add", "-A"]);
        run_git(root, &["commit", "-m", "record c1 evidence"]);

        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let drivers = DriversFile::default();
        let rep_t1 = build_audit_report(&ws2, &eval2, &drivers, Some("t1")).unwrap();

        // Tier arithmetic invariant: total == sum of all 5 mutually exclusive tiers
        let c = &rep_t1.counts;
        assert_eq!(c.total_active_claims, 4);
        assert_eq!(
            c.tier_0_blocked_or_open
                + c.tier_1_passed_with_caveats
                + c.tier_2_clean_human_verified
                + c.tier_3_clean_formal_proved
                + c.tier_4_clean_refereed_pass,
            c.total_active_claims
        );
        // c1 passed with draft excerpt caveat -> Tier 1; c2, c3, c4 untested -> Tier 0
        assert_eq!(c.tier_1_passed_with_caveats, 1);
        assert_eq!(c.tier_0_blocked_or_open, 3);
        assert!(rep_t1.strict_failed);

        // Transitive excerpt blast radius walks cross-thread t2/def1 and context excerpt without diamond double-counting!
        assert_eq!(rep_t1.excerpts.len(), 2);
        for ex_row in &rep_t1.excerpts {
            assert_eq!(ex_row.blast_radius, 4, "diamond must count 4 unique cards");
            assert_eq!(ex_row.status, "draft");
        }

        // Statement revision captured oldstmt0000 -> current, while ignoring initial Lock(None -> S)
        assert_eq!(rep_t1.statement_revisions.len(), 1);
        assert!(rep_t1.statement_revisions[0].transitions[0].contains("oldstmt ->"));

        // Hard-won single-family PASS surfaced in Section 3
        assert_eq!(rep_t1.referee_scrutiny.hard_won_passes.len(), 1);
        assert_eq!(
            rep_t1
                .referee_scrutiny
                .single_or_unknown_family_passes
                .len(),
            1
        );

        // Math Merkle root is deterministic under unhashed ## Notes edit and local .ledger/ writes!
        let root_before = rep_t1.math_merkle_root.clone();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            format!(
                "{}\n## Notes\n\nUnhashed working note.\n",
                fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap()
            ),
        )
        .unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let eval3 = evaluate_workspace(&ws3);
        let rep_after_notes = build_audit_report(&ws3, &eval3, &drivers, Some("t1")).unwrap();
        assert_eq!(rep_after_notes.math_merkle_root, root_before);

        // Dirty file strictly outside t1's cone shows `(dirty; clean in thread cone)`
        run_git(root, &["checkout", "--", "threads/t1/cards/c1.md"]);
        fs::write(
            root.join("threads/t2/cards/unrelated.md"),
            "+++\ntitle = \"Unrelated\"\n+++\n\n## Statement\n\nX.\n\n## Proof\n\nY.\n",
        )
        .unwrap();
        let ws4 = Workspace::load(root).unwrap();
        let eval4 = evaluate_workspace(&ws4);
        let rep_dirty_out = build_audit_report(&ws4, &eval4, &drivers, Some("t1")).unwrap();
        assert!(rep_dirty_out.git.dirty);
        assert!(!rep_dirty_out.git.dirty_in_cone);
        assert!(
            rep_dirty_out
                .git
                .summary
                .contains("(dirty; clean in thread cone)")
        );

        // Markdown rendering never leaks host root path
        let md = render_audit_markdown(&rep_dirty_out);
        assert!(!md.contains(&root.display().to_string()));
        assert!(md.contains("## 0. Integrity & Open Blockers"));
        assert!(md.contains("## 1. Statement Revisions"));
        assert!(md.contains("## 2. Cited Excerpts & Sources"));
        assert!(md.contains("## 3. Referee Scrutiny & Family Independence"));
        assert!(md.contains("## 4. Bound Check Rigor"));

        // Unknown thread slug errors cleanly
        assert!(build_audit_report(&ws4, &eval4, &drivers, Some("no-such-thread")).is_err());
    }

    #[test]
    fn summarize_card_referee_audit_rejects_stale_check_hash_for_cross_family_coverage() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"C1\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\n$1=1$.\n\n## Proof\n\nDirect.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let st = eval.card("t1", "c1").unwrap();
        let cur_chk = current_check_file_hashes(&ws.threads["t1"], &ws.threads["t1"].claims["c1"]);
        let stale_chk = BTreeMap::from([("ok".to_string(), "deadbeef".to_string())]);

        // Simulate post-merge `referee_passes` containing one current-check anthropic PASS and one
        // stale-check openai PASS on the same claim_hash: stale pass MUST NOT elevate to CrossFamily!
        let pass_cur = RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: st.merkle_hash.clone(),
            reviewer: "driver:claude-code".into(),
            driver: Some("claude-code".into()),
            model: Some("claude-opus-4-6".into()),
            model_family: Some("anthropic".into()),
            effort: Some("high".into()),
            notes: "Clean.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: cur_chk.clone(),
            unanchored_quote: false,
        };
        let pass_stale = RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: st.merkle_hash.clone(),
            reviewer: "driver:codex-cli".into(),
            driver: Some("codex-cli".into()),
            model: Some("o3".into()),
            model_family: Some("openai".into()),
            effort: Some("high".into()),
            notes: "Stale check pass.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: stale_chk,
            unanchored_quote: false,
        };
        let ev = EvidenceFile {
            referee: Some(pass_cur.clone()),
            referee_passes: vec![pass_cur, pass_stale],
            ..Default::default()
        };
        ws.save_evidence("t1", "c1", &ev).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let st2 = eval2.card("t1", "c1").unwrap();
        let sum = summarize_card_referee_audit(&ev, st2, &cur_chk, &DriversFile::default());
        assert_eq!(
            sum.family_coverage,
            FamilyCoverage::SingleFamily {
                family: "anthropic".into()
            }
        );
        assert_eq!(sum.current_pass_count, 1);
    }

    #[test]
    fn audit_git_probe_handles_unborn_head_and_non_git_and_worktree_exclude() {
        // 1. Non-git directory
        let d_nogit = tempdir().unwrap();
        init_workspace(d_nogit.path(), "nogit", "t1", VerificationMode::Informal).unwrap();
        let ws0 = Workspace::load(d_nogit.path()).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        let rep0 = build_audit_report(&ws0, &ev0, &DriversFile::default(), None).unwrap();
        assert!(!rep0.git.in_git_repo);
        assert_eq!(rep0.git.summary, "no git repository");

        // 2. Unborn HEAD (git init without any commit)
        run_git(d_nogit.path(), &["init", "-b", "main"]);
        let rep_unborn = build_audit_report(&ws0, &ev0, &DriversFile::default(), None).unwrap();
        assert!(rep_unborn.git.in_git_repo);
        assert!(rep_unborn.git.unborn);
        assert!(rep_unborn.git.summary.starts_with("unborn (dirty:"));

        // 3. Linked git worktree: ensure_ledger_git_exclude writes into git common info/exclude
        run_git(d_nogit.path(), &["config", "user.email", "t@example.com"]);
        run_git(d_nogit.path(), &["config", "user.name", "T"]);
        run_git(d_nogit.path(), &["add", "-A"]);
        run_git(d_nogit.path(), &["commit", "-m", "init"]);
        let wt_parent = tempdir().unwrap();
        let wt_dir = wt_parent.path().join("wt1");
        run_git(
            d_nogit.path(),
            &[
                "worktree",
                "add",
                "-b",
                "wt-branch",
                &wt_dir.display().to_string(),
            ],
        );
        crate::ledger::ensure_ledger_git_exclude(&wt_dir);
        fs::create_dir_all(wt_dir.join(".ledger/runs")).unwrap();
        fs::write(wt_dir.join(".ledger/runs/test.json"), "{}").unwrap();
        let ws_wt = Workspace::load(&wt_dir).unwrap();
        let ev_wt = evaluate_workspace(&ws_wt);
        let rep_wt = build_audit_report(&ws_wt, &ev_wt, &DriversFile::default(), None).unwrap();
        assert!(rep_wt.git.in_git_repo);
        assert!(
            !rep_wt.git.dirty,
            "worktree .ledger/ must not trigger dirty"
        );
        assert!(rep_wt.git.summary.ends_with("(clean)"));
    }

    #[test]
    fn statement_revisions_preserves_multiple_fidelity_verdicts_and_does_not_mask_drift() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "rev-test", "t1", VerificationMode::Hybrid).unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nVersion two statement.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let st = eval.card("t1", "c1").unwrap();
        let s2 = st.statement_hash.clone();
        let s1 = "1111111111111111111111111111111111111111111111111111111111111111".to_string();

        let mut ev = EvidenceFile::default();
        let t0 = chrono::Utc::now();
        // Initial Lock at S1
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: None,
            to_statement_hash: s1.clone(),
            recorded_at: t0,
            action: StatementAction::Lock,
            reason: None,
            fidelity: None,
            git_sha: None,
        });
        // Two fidelity checks on the same (S1 -> S2) pair with different verdicts:
        // earlier EQUIVALENT, later WEAKENED — BOTH must be retained!
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: Some(s1.clone()),
            to_statement_hash: s2.clone(),
            recorded_at: t0 + chrono::Duration::seconds(10),
            action: StatementAction::FidelityCheck,
            reason: Some("first pass".into()),
            fidelity: Some("equivalent".into()),
            git_sha: None,
        });
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: Some(s1.clone()),
            to_statement_hash: s2.clone(),
            recorded_at: t0 + chrono::Duration::seconds(20),
            action: StatementAction::FidelityCheck,
            reason: Some("stronger model caught gap".into()),
            fidelity: Some("weakened".into()),
            git_sha: None,
        });
        // Clean unchanged-hash H -> H (fidelity=equivalent) must be omitted
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: Some(s2.clone()),
            to_statement_hash: s2.clone(),
            recorded_at: t0 + chrono::Duration::seconds(30),
            action: StatementAction::FidelityCheck,
            reason: Some("clean check".into()),
            fidelity: Some("equivalent".into()),
            git_sha: None,
        });

        let lines = collect_statement_revisions(st, &ev);
        assert!(
            lines.iter().any(|l| l.contains("fidelity=equivalent")),
            "expected first fidelity=equivalent entry: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("fidelity=weakened")),
            "expected newer fidelity=weakened entry not to be dropped: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("current working statement")),
            "observational FidelityCheck must NOT mask unrecorded S1 -> S2 drift: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("clean check")),
            "clean unchanged-hash H -> H (fidelity=equivalent) should be omitted: {lines:?}"
        );
    }

    #[test]
    fn audit_report_records_sanitized_single_line_check_failure_history_across_card_kinds() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "audit-cx", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(
            root.join("threads/t1/cards/ex1.md"),
            "+++\ntitle = \"Worked Example\"\nkind = \"example\"\n+++\n\n## Example\n\nToy case.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let mut ev = EvidenceFile::default();
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let abs_leak = format!(
            "{}/threads/t1/checks/toy.py:42\n## Injected Heading\ncounterexample n=3",
            root.display()
        );
        ev.record_check_receipt(
            CheckReceipt {
                check_id: "toy".into(),
                kind: CheckKind::Falsification,
                claim_hash: "H1".into(),
                file_hash: "F1".into(),
                passed: false,
                exit_code: 1,
                duration_ms: 4,
                ran_at: t0,
                stdout_tail: abs_leak,
                stderr_tail: String::new(),
                lean_axioms: Some(vec!["propext".into(), "sorryAx".into()]),
                lean_signature: None,
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
            },
            CardKind::Example,
            Some("OLD_STMT".into()),
            None,
        );
        ws0.save_evidence("t1", "ex1", &ev).unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let drivers = crate::drivers::DriversFile::default();
        let report = build_audit_report(&ws, &eval, &drivers, Some("t1")).unwrap();
        assert_eq!(report.checks_summary.recorded_failure_count, 1);
        assert_eq!(report.checks_summary.historical_failures.len(), 1);
        let item = &report.checks_summary.historical_failures[0];
        assert_eq!(item.card, "t1/ex1");
        assert!(!item.same_statement);
        assert!(
            !item.excerpt.contains(&root.display().to_string()),
            "workspace path leaked into audit excerpt: {}",
            item.excerpt
        );
        assert!(
            !item.excerpt.contains('\n'),
            "multiline excerpt must be collapsed: {}",
            item.excerpt
        );
        assert!(
            item.excerpt.contains("sorryAx") && item.excerpt.contains("counterexample n=3"),
            "expected axiom + stdout fallback in excerpt: {}",
            item.excerpt
        );

        let md = render_audit_markdown(&report);
        assert!(md.contains("Recorded check failures / counterexamples (1)"));
        assert!(!md.contains("\n## Injected Heading"));
    }

    #[test]
    fn audit_excludes_dead_ends_from_blast_radius_and_tracks_cited_transcript_conflicts() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "audit-tr", "t1", VerificationMode::Informal).unwrap();
        let tr_src = root.join("lec1.md");
        fs::write(
            &tr_src,
            "# Lecture 1\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> main\n",
        )
        .unwrap();
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("lec1"),
                kind: SourceKind::Notes,
                citation: "Lecture 1 Notes",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: Some(tr_src.as_path()),
            },
        )
        .unwrap();
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("dead-only-src"),
                kind: SourceKind::Book,
                citation: "Only Cited By Dead End",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Active Claim\"\nsources = [\"lec1\"]\n+++\n\n## Statement\n\nUses lecture 1.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/de1.md"),
            "+++\ntitle = \"Pruned Dead End\"\nkind = \"dead_end\"\ndeps = [\"c1\"]\nsources = [\"dead-only-src\"]\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nFailed.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let drivers = crate::drivers::DriversFile::default();
        let rep = build_audit_report(&ws, &eval, &drivers, Some("t1")).unwrap();
        assert_eq!(rep.counts.active_dead_ends, 1);
        assert!(
            !rep.bare_sources
                .iter()
                .any(|b| b.source_id == "dead-only-src"),
            "dead_end-only source must not appear in audit bare_sources: {:?}",
            rep.bare_sources
        );
        let lec_row = rep
            .bare_sources
            .iter()
            .find(|b| b.source_id == "lec1")
            .unwrap();
        assert_eq!(
            lec_row.blast_radius, 1,
            "dead_end must not inflate blast_radius on lec1: {:?}",
            lec_row.affected_cards
        );
        assert!(
            rep.integrity_errors
                .iter()
                .any(|e| e.contains("library/transcripts/lec1.md")),
            "thread-scoped audit must surface conflict markers in cited tracked transcript: {:?}",
            rep.integrity_errors
        );
    }
}
