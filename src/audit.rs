use crate::drivers::{DriversFile, resolve_record_model_family};
use crate::frontier::{build_reverse_adjacency, collect_dependent_cards};
use crate::library::{EffectiveExcerptStatus, parse_source_ref};
use crate::merge::scan_workspace_conflict_markers;
use crate::merkle::{
    CardKey, WorkspaceEvaluation, is_check_receipt_current_cached, parse_card_ref, sha256_file,
};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace, safe_join};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::lean::STANDARD_LEAN_AXIOMS;

pub const AUDIT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FamilyCoverage {
    CrossFamily { families: Vec<String> },
    SingleFamily { family: String },
    Manual,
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
            FamilyCoverage::Manual => "manual".to_string(),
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
    let mut all_current_passes_manual = true;
    let mut families: BTreeSet<String> = BTreeSet::new();
    if governing_pass {
        let matching_passes: Vec<&RefereeRecord> = current_passes
            .iter()
            .copied()
            .filter(|p| {
                !p.is_precheck()
                    && p.verdict == RefereeVerdict::Pass
                    && st.matches_receipt_hash(&p.claim_hash)
            })
            .collect();
        let any_pass_has_check_hashes = matching_passes
            .iter()
            .any(|p| !p.check_file_hashes.is_empty());
        for p in matching_passes {
            if !p.check_file_hashes.is_empty() && &p.check_file_hashes != cur_check_hashes {
                continue;
            }
            if p.check_file_hashes.is_empty()
                && !cur_check_hashes.is_empty()
                && any_pass_has_check_hashes
            {
                continue;
            }
            current_pass_count += 1;
            if p.effective_provenance() != RefereeProvenance::Manual {
                all_current_passes_manual = false;
            }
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
    } else if all_current_passes_manual {
        FamilyCoverage::Manual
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAuditInfo {
    pub in_git_repo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_commit: Option<String>,
    pub unborn: bool,
    pub dirty: bool,
    pub dirty_in_prereqs: bool,
    pub dirty_paths: Vec<String>,
    pub dirty_in_prereq_paths: Vec<String>,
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

pub const DEFAULT_AUDIT_AFFECTED_CAP: usize = 50;

fn is_false_flag(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcerptAuditRow {
    pub source_id: String,
    pub excerpt_slug: String,
    pub title: String,
    pub status: String,
    pub provenance_tag: String,
    pub dependent_count: usize,
    pub affected_cards: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false_flag")]
    pub affected_cards_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BareSourceAuditRow {
    pub source_id: String,
    pub provenance: String,
    pub citation: String,
    pub dependent_count: usize,
    pub affected_cards: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false_flag")]
    pub affected_cards_truncated: bool,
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
pub struct AuditCardHashItem {
    pub card: String,
    pub kind: String,
    pub lifecycle: String,
    pub interface_hash: String,
    pub merkle_hash: String,
    pub statement_hash: String,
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
    #[serde(default)]
    pub cards: Vec<AuditCardHashItem>,
}

fn sanitize_audit_text(ws: &Workspace, raw: &str) -> String {
    let mut candidates: Vec<String> = Vec::new();
    let mut push_root = |p: &Path| {
        let s = p.display().to_string();
        let trimmed = s.trim_end_matches('/');
        if !trimmed.is_empty() && !candidates.iter().any(|c| c == trimmed) {
            candidates.push(trimmed.to_string());
        }
    };
    push_root(&ws.root);
    if let Some(alias) = &ws.root_alias {
        push_root(alias);
    }
    // On macOS, `/var`, `/tmp`, and `/etc` symlink under `/private/...`, so subprocesses may
    // emit the unprefixed spelling even when `ws.root` was opened via its canonical path.
    let root_str = ws.root.display().to_string();
    if let Some(rest) = root_str.strip_prefix("/private/") {
        let unprefixed = PathBuf::from(format!("/{rest}"));
        if unprefixed.canonicalize().ok().as_deref() == Some(ws.root.as_path()) {
            push_root(&unprefixed);
        }
    }
    // Redact longest paths first so `/private/var/x` is stripped before `/var/x`.
    candidates.sort_by_key(|c| std::cmp::Reverse(c.len()));
    let mut out = raw.to_string();
    for root_prefix in &candidates {
        let with_slash = format!("{root_prefix}/");
        out = out.replace(&with_slash, "").replace(root_prefix, ".");
    }
    out
}

fn is_local_only_ignored_path(rel: &str) -> bool {
    let norm = rel.trim_start_matches("./");
    const PREFIXES: &[&str] = &[
        ".ledger/",
        ".autocrank/",
        ".autocrank-tx-",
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

fn is_path_in_thread_prereqs(
    rel: &str,
    thread_slug: &str,
    prereq_threads: &BTreeSet<String>,
    prereq_paths: &BTreeSet<String>,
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
        || norm.starts_with(&format!(".evidence/_manuscripts/{thread_slug}/"))
        || norm.starts_with(".evidence/_excerpts/")
    {
        return true;
    }
    if prereq_paths.contains(norm) {
        return true;
    }
    for ct in prereq_threads {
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
    prereq_threads: &BTreeSet<String>,
    prereq_paths: &BTreeSet<String>,
) -> GitAuditInfo {
    let inside = crate::git::git_readonly_cmd(&ws.root)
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
            dirty_in_prereqs: false,
            dirty_paths: Vec::new(),
            dirty_in_prereq_paths: Vec::new(),
            summary: "no git repository".to_string(),
        };
    }

    let head = crate::git::git_readonly_cmd(&ws.root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    let unborn = head.is_none();
    let short_commit = head.as_deref().map(|s| s[..7.min(s.len())].to_string());

    let prefix = crate::git::git_readonly_cmd(&ws.root)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let status_out = crate::git::git_readonly_cmd(&ws.root)
        .args(["status", "--porcelain=v1", "-z", "-uall", "--", "."])
        .output()
        .ok()
        .filter(|o| o.status.success());
    let mut dirty_set = BTreeSet::new();
    if let Some(out) = status_out {
        for entry in crate::git::parse_porcelain_z(&out.stdout) {
            for raw in std::iter::once(entry.path).chain(entry.orig_path) {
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
        }
    } else {
        dirty_set.insert("<git status failed>".to_string());
    }
    let dirty_paths: Vec<String> = dirty_set.into_iter().collect();
    let dirty = !dirty_paths.is_empty();

    let dirty_in_prereq_paths: Vec<String> = match thread_filter {
        Some(tf) => dirty_paths
            .iter()
            .filter(|p| is_path_in_thread_prereqs(p, tf, prereq_threads, prereq_paths))
            .cloned()
            .collect(),
        None => dirty_paths.clone(),
    };
    let dirty_in_prereqs = !dirty_in_prereq_paths.is_empty();

    let summary = if unborn {
        if dirty {
            format!(
                "unborn (dirty: {} {})",
                dirty_paths.len(),
                if dirty_paths.len() == 1 {
                    "path"
                } else {
                    "paths"
                }
            )
        } else {
            "unborn (clean)".to_string()
        }
    } else {
        let short = short_commit.as_deref().unwrap_or("unknown");
        if !dirty {
            format!("{short} (clean)")
        } else if thread_filter.is_some() && !dirty_in_prereqs {
            format!("{short} (dirty; clean in thread prerequisites)")
        } else {
            format!(
                "{short} (dirty: {} {})",
                dirty_in_prereq_paths.len(),
                if dirty_in_prereq_paths.len() == 1 {
                    "path"
                } else {
                    "paths"
                }
            )
        }
    };

    GitAuditInfo {
        in_git_repo: true,
        commit: head,
        short_commit,
        unborn,
        dirty,
        dirty_in_prereqs,
        dirty_paths,
        dirty_in_prereq_paths,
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
    match st.primary_issue() {
        Some(PrimaryIssue::StatementLockBroken) => {
            return ClaimTier::SectionZero {
                reason: "LOCK! statement lock broken".into(),
                detail: "Statement edited after lock; unlock or restore statement.".into(),
            };
        }
        Some(PrimaryIssue::Cycle) => {
            return ClaimTier::SectionZero {
                reason: "Dependency cycle".into(),
                detail: crate::merkle::format_flags_compact(&st.taints, 6),
            };
        }
        Some(PrimaryIssue::Falsified) => {
            let detail = ev_opt
                .and_then(|e| e.referee.as_ref())
                .filter(|r| {
                    r.verdict == RefereeVerdict::Fail && st.matches_receipt_hash(&r.claim_hash)
                })
                .and_then(|r| r.lead_finding(140))
                .unwrap_or_else(|| "Bound check failed or referee returned FAIL.".into());
            return ClaimTier::SectionZero {
                reason: "Falsified".into(),
                detail,
            };
        }
        Some(PrimaryIssue::FailedCheck) => {
            return ClaimTier::SectionZero {
                reason: "Failed bound check".into(),
                detail: "One or more bound checks failed on current hash.".into(),
            };
        }
        Some(PrimaryIssue::RefereeGap) => {
            let human = ev_opt.and_then(|e| e.human_signoff.as_ref());
            let detail = ev_opt
                .and_then(|e| {
                    e.all_referee_passes()
                        .into_iter()
                        .find(|r| {
                            r.verdict == RefereeVerdict::Gap
                                && st.matches_receipt_hash(&r.claim_hash)
                                && !human.is_some_and(|h| {
                                    st.matches_receipt_hash(&h.claim_hash)
                                        && !h.note.trim().is_empty()
                                        && h.waives_gap_hash(&r.finding_hash())
                                })
                        })
                        .or_else(|| {
                            e.referee
                                .as_ref()
                                .filter(|r| st.matches_receipt_hash(&r.claim_hash))
                        })
                })
                .and_then(|r| r.lead_finding(140))
                .unwrap_or_else(|| "Open referee GAP on current hash.".into());
            return ClaimTier::SectionZero {
                reason: "Open referee GAP".into(),
                detail,
            };
        }
        Some(PrimaryIssue::RefereeAbstain) => {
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
        Some(PrimaryIssue::CheckModifiedSinceReferee) => {
            return ClaimTier::SectionZero {
                reason: "Check script modified since referee".into(),
                detail: "Re-run bound checks and blind referee audit.".into(),
            };
        }
        _ => {}
    }
    if st.check_modified_since_referee {
        return ClaimTier::SectionZero {
            reason: "Check script modified since referee".into(),
            detail: "Re-run bound checks and blind referee audit.".into(),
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
            detail: crate::merkle::format_flags_compact(&st.taints, 6),
        },
    }
}

fn short_h(h: &str) -> &str {
    &h[..7.min(h.len())]
}

type RevEventKey = (String, String, String, Option<String>, Option<String>);

fn md_inline_cell(s: &str, escape_pipe: bool) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if escape_pipe {
        collapsed.replace('|', "\\|")
    } else {
        collapsed
    }
}

fn collect_statement_revisions(st: &DerivedClaimState, ev: &EvidenceFile) -> Vec<String> {
    let mut transitions = Vec::new();
    let mut seen_events: BTreeSet<RevEventKey> = BTreeSet::new();

    let mut sh_entries = ev.statement_history.clone();
    sort_and_dedup_statement_history(&mut sh_entries);

    enum TimelineEvent<'a> {
        Statement(&'a crate::model::StatementHistoryEntry),
        Referee(&'a crate::model::RefereeHistoryEntry),
    }

    let ref_hist = ev.effective_referee_history();
    let mut timeline: Vec<(chrono::DateTime<chrono::Utc>, u8, usize, TimelineEvent<'_>)> =
        Vec::new();
    for (idx, entry) in sh_entries.iter().enumerate() {
        timeline.push((entry.recorded_at, 0, idx, TimelineEvent::Statement(entry)));
    }
    for (idx, h) in ref_hist.iter().enumerate() {
        if h.statement_hash.is_some() {
            timeline.push((h.recorded_at, 1, idx, TimelineEvent::Referee(h)));
        }
    }
    // Sort chronologically; on equal timestamps process explicit statement_history first.
    timeline.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut latest_hash: Option<String> = None;
    for (_, _, _, ev_item) in timeline {
        match ev_item {
            TimelineEvent::Statement(entry) => {
                if entry.action == StatementAction::Lock && entry.from_statement_hash.is_none() {
                    if let Some(ref prev) = latest_hash
                        && prev != &entry.to_statement_hash
                    {
                        let from_s = short_h(prev);
                        let to_s = short_h(&entry.to_statement_hash);
                        let key = (
                            from_s.to_string(),
                            to_s.to_string(),
                            "lock".to_string(),
                            None,
                            None,
                        );
                        if seen_events.insert(key) {
                            let mut line = format!("{from_s} -> {to_s} (lock");
                            if let Some(ref sha) = entry.git_sha {
                                line.push_str(&format!(", git {}", short_h(sha)));
                            }
                            line.push(')');
                            transitions.push(line);
                        }
                    }
                    latest_hash = Some(entry.to_statement_hash.clone());
                    continue;
                }
                let from_s = entry
                    .from_statement_hash
                    .as_deref()
                    .map(short_h)
                    .unwrap_or("none");
                let to_s = short_h(&entry.to_statement_hash);
                if entry.action == StatementAction::FidelityCheck
                    && entry.from_statement_hash.as_deref()
                        == Some(entry.to_statement_hash.as_str())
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
                        line.push_str(&format!(": {}", md_inline_cell(rsn, false)));
                    }
                    transitions.push(line);
                }
                // Only canonical state transitions advance `latest_hash`; observational
                // FidelityCheck entries must not mask unrecorded statement drift in Step 3.
                if entry.action != StatementAction::FidelityCheck {
                    latest_hash = Some(entry.to_statement_hash.clone());
                }
            }
            TimelineEvent::Referee(h) => {
                let Some(ref cur_sh) = h.statement_hash else {
                    continue;
                };
                if let Some(ref prev) = latest_hash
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
                        let mut line =
                            format!("{from_s} -> {to_s} (observed across referee passes");
                        if let Some(ref sha) = h.git_sha {
                            line.push_str(&format!(", git {}", short_h(sha)));
                        }
                        line.push(')');
                        transitions.push(line);
                    }
                }
                latest_hash = Some(cur_sh.clone());
            }
        }
    }

    // 3. Current statement hash differs from the latest recorded statement hash.
    if let Some(prev) = latest_hash
        && prev != st.statement_hash
    {
        let from_s = short_h(&prev);
        let to_s = short_h(&st.statement_hash);
        transitions.push(format!("{from_s} -> {to_s} (current working statement)"));
    }

    transitions
}

fn compute_math_merkle_root(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    prereq_threads: &BTreeSet<String>,
    prereq_cards: &BTreeSet<CardKey>,
    sanitized_parse_errors: &[String],
) -> String {
    let mut h = Sha256::new();
    h.update(b"autocrank-math-root-v1\n");
    match thread_filter {
        Some(t) => h.update(format!("SCOPE:thread:{t}\n").as_bytes()),
        None => h.update(b"SCOPE:all\n"),
    }
    for t_slug in prereq_threads {
        if let Some(td) = ws.threads.get(t_slug) {
            h.update(format!("THREAD:{t_slug}|MODE:{}\n", td.config.mode).as_bytes());
        }
    }
    let mut lean_cfg_rels: BTreeSet<String> = BTreeSet::new();
    for key in prereq_cards {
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
                .then_with(|| a.module.cmp(&b.module))
                .then_with(|| a.fresh_checker.cmp(&b.fresh_checker))
        });
        for spec in checks {
            if spec.kind == CheckKind::FormalProof
                && let Ok(abs) = safe_join(&td.dir, &spec.path)
            {
                lean_cfg_rels.extend(crate::lean::collect_lean_config_rel_paths(
                    &ws.root, &td.dir, &abs,
                ));
            }
            let sha = crate::lean::compute_check_file_hash(&ws.root, &td.dir, spec)
                .unwrap_or_else(|| "MISSING".to_string());
            let mod_part = spec
                .module
                .as_deref()
                .map(|m| format!("|MOD:{m}"))
                .unwrap_or_default();
            h.update(
                format!(
                    "CHK:{}|KIND:{}|PATH:{}|RUNNER:{}|TARGET:{}|FRESH:{}{mod_part}|SHA:{sha}\n",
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
    for cfg_rel in lean_cfg_rels {
        if let Ok(p) = safe_join(&ws.root, &cfg_rel)
            && let Some(sha) = sha256_file(&p)
        {
            h.update(format!("LEAN_CFG:{cfg_rel}|{sha}\n").as_bytes());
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

struct ClaimAuditSummaries {
    counts: ClaimTierCounts,
    open_blockers: Vec<SectionZeroBlockerItem>,
    statement_revisions: Vec<StatementRevisionItem>,
    referee_scrutiny: RefereeScrutinySummary,
    checks_summary: AuditChecksSummary,
}

fn collect_integrity_and_parse_errors(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    in_scope_active: &BTreeSet<CardKey>,
    prereq_cards: &BTreeSet<CardKey>,
    prereq_threads: &BTreeSet<String>,
    prereq_paths: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut integrity_set: BTreeSet<String> = BTreeSet::new();
    let mut parse_err_set: BTreeSet<String> = BTreeSet::new();

    for conflict_path in scan_workspace_conflict_markers(&ws.root) {
        let in_scope = match thread_filter {
            Some(tf) => is_path_in_thread_prereqs(&conflict_path, tf, prereq_threads, prereq_paths),
            None => true,
        };
        if in_scope {
            integrity_set.insert(format!(
                "Unresolved Git conflict markers in `{}`",
                sanitize_audit_text(ws, &conflict_path)
            ));
        }
    }

    for err in ws.parse_errors.iter().chain(ws.library.parse_errors.iter()) {
        let clean = sanitize_audit_text(ws, err);
        parse_err_set.insert(clean.clone());
        integrity_set.insert(format!("Parse error: {clean}"));
    }
    for t_slug in prereq_threads {
        if let Some(td) = ws.threads.get(t_slug) {
            for err in &td.parse_errors {
                let clean = sanitize_audit_text(ws, err);
                parse_err_set.insert(clean.clone());
                integrity_set.insert(format!("Parse error (`{t_slug}`): {clean}"));
            }
        }
    }
    for err in crate::workspace_ops::validate_thread_configs(ws, thread_filter).0 {
        integrity_set.insert(sanitize_audit_text(ws, &err));
    }
    if thread_filter.is_none() {
        for err in crate::manuscript::validate_workspace_manuscripts(&ws.root) {
            integrity_set.insert(sanitize_audit_text(ws, &err));
        }
    }

    // Active cards depending on Parked/Superseded/Abandoned cards, plus broken Definitions/Examples.
    for key in in_scope_active {
        let td = &ws.threads[&key.thread];
        let doc = &td.claims[&key.card];
        let st = &eval.threads[&key.thread].states[&key.card];

        if doc.frontmatter.kind != CardKind::DeadEnd {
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
                .map(|t| sanitize_audit_text(ws, &t.message))
                .collect();
            if !blocking_msgs.is_empty() {
                integrity_set.insert(format!(
                    "{} `{key}` has blocking flag: {}",
                    doc.frontmatter.kind.label(),
                    blocking_msgs.join("; ")
                ));
            }
            for diag in &st.diagnostics {
                integrity_set.insert(format!(
                    "{} `{key}` diagnostic: {}",
                    doc.frontmatter.kind.label(),
                    sanitize_audit_text(ws, diag)
                ));
            }
        } else {
            for diag in &st.diagnostics {
                integrity_set.insert(format!(
                    "Claim `{key}` diagnostic: {}",
                    sanitize_audit_text(ws, diag)
                ));
            }
        }
    }

    // Surface prerequisite cross-thread diagnostics and modified check scripts that live outside
    // `in_scope_active` (in `prereq_cards \ in_scope_active`) so `audit <thread> --strict`
    // cannot pass when a prerequisite premise has structural diagnostics or unreviewed check edits.
    for key in prereq_cards.difference(in_scope_active) {
        let Some(td) = ws.threads.get(&key.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            continue;
        };
        if doc.frontmatter.kind == CardKind::DeadEnd {
            continue;
        }
        let Some(st) = eval.card(&key.thread, &key.card) else {
            continue;
        };
        for diag in &st.diagnostics {
            integrity_set.insert(format!(
                "Upstream {} `{key}` diagnostic: {}",
                doc.frontmatter.kind.label(),
                sanitize_audit_text(ws, diag)
            ));
        }
        if st.check_modified_since_referee {
            integrity_set.insert(format!(
                "Upstream {} `{key}` has a check script modified since its last referee pass",
                doc.frontmatter.kind.label()
            ));
        }
    }

    (
        parse_err_set.into_iter().collect(),
        integrity_set.into_iter().collect(),
    )
}

fn non_standard_lean_axioms(axioms: &[String]) -> Vec<&str> {
    axioms
        .iter()
        .map(String::as_str)
        .filter(|a| !STANDARD_LEAN_AXIOMS.contains(a))
        .collect()
}

struct AuditCardCtx<'a> {
    ws: &'a Workspace,
    td: &'a crate::workspace::ThreadData,
    key: &'a CardKey,
    doc: &'a ClaimDoc,
    st: &'a DerivedClaimState,
    ev_opt: Option<&'a EvidenceFile>,
}

fn record_card_checks_and_failures(
    ctx: &AuditCardCtx<'_>,
    checks_summary: &mut AuditChecksSummary,
) {
    let AuditCardCtx {
        ws,
        td,
        key,
        doc,
        st,
        ev_opt,
    } = *ctx;
    // Check rigor accounting across all active cards with bound checks.
    // Counterexample witness scripts on `DeadEnd` cards intentionally fail (non-zero exit),
    // so exclude them from active falsification failure counts (matching `merkle.rs`).
    for spec in &doc.frontmatter.checks {
        let cur_rec = ev_opt
            .and_then(|e| e.checks.get(&spec.id))
            .filter(|rec| is_check_receipt_current_cached(td, spec, rec, st));
        if crate::model::is_dead_end_cx_witness(doc.frontmatter.kind, spec.kind)
            && !cur_rec.is_some_and(|r| r.is_runner_error())
        {
            continue;
        }
        let bucket = match spec.kind {
            CheckKind::FormalProof => &mut checks_summary.formal,
            CheckKind::Falsification => &mut checks_summary.falsification,
            CheckKind::Sanity => &mut checks_summary.sanity,
        };
        bucket.bound += 1;
        match cur_rec {
            Some(rec) => {
                if rec.passed {
                    bucket.passing_current += 1;
                } else {
                    bucket.failing_current += 1;
                }
                if spec.kind == CheckKind::FormalProof
                    && let Some(ref axioms) = rec.lean_axioms
                {
                    let non_std = non_standard_lean_axioms(axioms);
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

    // Preserve check failure / counterexample memory across all active cards.
    let Some(ev) = ev_opt else {
        return;
    };
    if ev.check_failure_history.is_empty() {
        return;
    }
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
            let non_std = non_standard_lean_axioms(axioms);
            if !non_std.is_empty() {
                let ax_note = format!("non-standard axioms: {}", non_std.join(", "));
                raw_excerpt = if raw_excerpt.is_empty() {
                    ax_note
                } else {
                    format!("{ax_note}; {raw_excerpt}")
                };
            }
        }
        let sanitized = sanitize_audit_text(ws, &raw_excerpt);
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
                same_statement: entry.statement_hash.as_deref() == Some(st.statement_hash.as_str()),
                excerpt,
            });
    }
}

fn record_claim_tier_and_scrutiny(
    ctx: &AuditCardCtx<'_>,
    drivers: &DriversFile,
    out: &mut ClaimAuditSummaries,
) {
    let AuditCardCtx {
        ws,
        td,
        key,
        doc,
        st,
        ev_opt,
    } = *ctx;
    let tier = classify_active_claim(td, st, ev_opt);
    let is_passing_tier = !matches!(tier, ClaimTier::SectionZero { .. });
    match tier {
        ClaimTier::SectionZero { reason, detail } => {
            out.counts.tier_0_blocked_or_open += 1;
            if st.human_current {
                out.counts.human_signed_with_flags += 1;
            }
            out.open_blockers.push(SectionZeroBlockerItem {
                card: key.to_string(),
                title: doc.frontmatter.title.clone(),
                state: st.label.clone(),
                reason,
                detail: sanitize_audit_text(ws, &detail),
            });
        }
        ClaimTier::PassedWithCaveats => {
            out.counts.tier_1_passed_with_caveats += 1;
            if st.human_current {
                out.counts.human_signed_with_flags += 1;
            }
        }
        ClaimTier::CleanHumanVerified => {
            out.counts.tier_2_clean_human_verified += 1;
            if st.has_passed_formal {
                out.counts.human_breakdown.formal_and_human += 1;
            } else if st.referee_gap_waived {
                out.counts.human_breakdown.human_gap_waived += 1;
            } else if st.referee_current
                && ev_opt
                    .and_then(|e| e.referee.as_ref())
                    .is_some_and(|r| r.verdict == RefereeVerdict::Pass && !r.is_precheck())
            {
                out.counts.human_breakdown.human_and_referee += 1;
            } else {
                out.counts.human_breakdown.human_override += 1;
            }
        }
        ClaimTier::CleanFormalProved => out.counts.tier_3_clean_formal_proved += 1,
        ClaimTier::CleanRefereedPass => out.counts.tier_4_clean_refereed_pass += 1,
    }

    let Some(ev) = ev_opt else {
        return;
    };
    let empty_hashes = BTreeMap::new();
    let cur_hashes = st
        .current_check_file_hashes
        .as_ref()
        .unwrap_or(&empty_hashes);
    let ref_sum = summarize_card_referee_audit(ev, st, cur_hashes, drivers);

    if st.referee_gap_waived
        && let Some(ref hs) = ev.human_signoff
    {
        let fp_short = hs
            .waived_referee_gap_hash
            .as_deref()
            .map(short_h)
            .unwrap_or("unknown")
            .to_string();
        out.referee_scrutiny.waived_gaps.push(WaivedGapItem {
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
        out.referee_scrutiny
            .unanchored_current_passes
            .push(scrutiny_item.clone());
    }

    if is_passing_tier && ref_sum.current_pass_count > 0 {
        if ref_sum.prior_non_pass_count > 0 {
            out.referee_scrutiny
                .hard_won_passes
                .push(scrutiny_item.clone());
        } else if st.taint_entries.is_empty() {
            out.referee_scrutiny.clean_first_try_count += 1;
        }
        if matches!(
            ref_sum.family_coverage,
            FamilyCoverage::SingleFamily { .. }
                | FamilyCoverage::UnknownFamily
                | FamilyCoverage::Manual
        ) {
            out.referee_scrutiny
                .single_or_unknown_family_passes
                .push(scrutiny_item);
        }
    }
}

fn collect_claim_audit_summaries(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    in_scope_active: &BTreeSet<CardKey>,
) -> ClaimAuditSummaries {
    let mut out = ClaimAuditSummaries {
        counts: ClaimTierCounts::default(),
        open_blockers: Vec::new(),
        statement_revisions: Vec::new(),
        referee_scrutiny: RefereeScrutinySummary::default(),
        checks_summary: AuditChecksSummary::default(),
    };

    for key in in_scope_active {
        let td = &ws.threads[&key.thread];
        let doc = &td.claims[&key.card];
        let st = &eval.threads[&key.thread].states[&key.card];
        let ev_opt = td.evidence.get(&key.card);

        if let Some(ev) = ev_opt {
            let transitions = collect_statement_revisions(st, ev);
            if !transitions.is_empty() {
                out.statement_revisions.push(StatementRevisionItem {
                    card: key.to_string(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind.label().to_string(),
                    transitions,
                });
            }
        }

        let ctx = AuditCardCtx {
            ws,
            td,
            key,
            doc,
            st,
            ev_opt,
        };
        record_card_checks_and_failures(&ctx, &mut out.checks_summary);

        match doc.frontmatter.kind {
            CardKind::Definition => {
                out.counts.active_definitions += 1;
                continue;
            }
            CardKind::Example => {
                out.counts.active_examples += 1;
                continue;
            }
            CardKind::DeadEnd => {
                out.counts.active_dead_ends += 1;
                continue;
            }
            CardKind::Claim => {
                out.counts.total_active_claims += 1;
            }
        }

        if doc.frontmatter.checks.is_empty() {
            out.checks_summary
                .claims_without_checks
                .push(key.to_string());
        }
        record_claim_tier_and_scrutiny(&ctx, drivers, &mut out);
    }

    out
}

fn describe_excerpt_audit_status(
    ws: &Workspace,
    sid: &str,
    slug: &str,
) -> (String, String, String) {
    let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(slug)) else {
        return (
            "[missing excerpt]".to_string(),
            "missing".to_string(),
            "missing".to_string(),
        );
    };
    let title = ex.frontmatter.title.clone();
    if ex.frontmatter.suspect {
        return (title, "suspect".to_string(), "suspect".to_string());
    }
    if ex.frontmatter.has_erratum() {
        return (title, "erratum".to_string(), "erratum".to_string());
    }
    match ws.library.effective_excerpt_status(sid, slug) {
        EffectiveExcerptStatus::Verified => {
            let prov = match ws
                .library
                .excerpt_receipts
                .get(sid)
                .and_then(|m| m.get(slug))
            {
                Some(rec) => match rec.method {
                    ExcerptVerifyMethod::HumanVerified => rec
                        .signed_by
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|who| format!("verified (human: {})", who.trim()))
                        .unwrap_or_else(|| "verified (human)".to_string()),
                    ExcerptVerifyMethod::OpenedTexExact => "verified (opened_tex)".to_string(),
                },
                None => "missing_receipt".to_string(),
            };
            (title, "verified".to_string(), prov)
        }
        eff => {
            let tag = eff.prompt_tag().to_string();
            (title, tag.clone(), tag)
        }
    }
}

fn collect_source_dependents(
    ws: &Workspace,
    in_scope_active: &BTreeSet<CardKey>,
    prereq_cards: &BTreeSet<CardKey>,
    affected_cap: Option<usize>,
) -> (Vec<ExcerptAuditRow>, Vec<BareSourceAuditRow>) {
    let rev_adj = build_reverse_adjacency(ws);
    let mut excerpt_seeds: BTreeMap<(String, String), BTreeSet<CardKey>> = BTreeMap::new();
    let mut bare_source_seeds: BTreeMap<String, (String, String, BTreeSet<CardKey>)> =
        BTreeMap::new();

    for key in prereq_cards {
        let Some(td) = ws.threads.get(&key.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            continue;
        };
        if !doc.is_active_work_card() {
            continue;
        }
        let skip_ae = doc.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
            let (ae_sid, ae_ex) = parse_source_ref(ae);
            ae_ex.map(|ae_slug| (ae_sid, ae_slug))
        });
        let mut direct_seeds: Vec<(String, String)> = Vec::new();
        for raw_src in &doc.frontmatter.sources {
            if crate::identifiers::parse_spool_ref(raw_src).is_some() {
                continue;
            }
            let (sid, ex_opt) = parse_source_ref(raw_src);
            if let Some(ex_slug) = ex_opt {
                direct_seeds.push((sid.to_string(), ex_slug.to_string()));
            } else {
                let (prov, cit) = match ws.resolve_source(&td.slug, sid) {
                    Some(resolved) => (
                        resolved.provenance().label().to_string(),
                        resolved.citation().to_string(),
                    ),
                    None => ("missing".to_string(), "[unregistered source]".to_string()),
                };
                bare_source_seeds
                    .entry(sid.to_string())
                    .or_insert_with(|| (prov, cit, BTreeSet::new()))
                    .2
                    .insert(key.clone());
            }
        }
        for v in ws.library.walk_excerpt_bfs(direct_seeds, skip_ae) {
            excerpt_seeds
                .entry((v.source_id, v.excerpt_slug))
                .or_default()
                .insert(key.clone());
        }
    }

    let mut excerpts = Vec::new();
    for ((sid, slug), seeds) in excerpt_seeds {
        let mut affected = collect_dependent_cards(&rev_adj, seeds.iter().cloned());
        affected.extend(seeds);
        let mut in_scope_affected: Vec<String> = affected
            .into_iter()
            .filter(|k| in_scope_active.contains(k))
            .map(|k| k.to_string())
            .collect();
        if in_scope_affected.is_empty() {
            continue;
        }
        let dependent_count = in_scope_affected.len();
        let affected_cards_truncated = affected_cap.is_some_and(|cap| dependent_count > cap);
        if let Some(cap) = affected_cap {
            in_scope_affected.truncate(cap);
        }
        let (title, status, provenance_tag) = describe_excerpt_audit_status(ws, &sid, &slug);
        excerpts.push(ExcerptAuditRow {
            source_id: sid,
            excerpt_slug: slug,
            title,
            status,
            provenance_tag,
            dependent_count,
            affected_cards: in_scope_affected,
            affected_cards_truncated,
        });
    }
    let excerpt_rank = |status: &str| -> u8 {
        match status {
            "missing" => 0,
            "suspect" => 1,
            "erratum" => 2,
            "corrupt_receipt" => 3,
            "modified_after_verify" => 4,
            "ocr_unverified" => 5,
            "draft" => 6,
            _ => 7,
        }
    };
    excerpts.sort_by(|a, b| {
        excerpt_rank(&a.status)
            .cmp(&excerpt_rank(&b.status))
            .then_with(|| b.dependent_count.cmp(&a.dependent_count))
            .then_with(|| a.source_id.cmp(&b.source_id))
            .then_with(|| a.excerpt_slug.cmp(&b.excerpt_slug))
    });

    let mut bare_sources = Vec::new();
    for (sid, (provenance, citation, seeds)) in bare_source_seeds {
        let mut affected = collect_dependent_cards(&rev_adj, seeds.iter().cloned());
        affected.extend(seeds);
        let mut in_scope_affected: Vec<String> = affected
            .into_iter()
            .filter(|k| in_scope_active.contains(k))
            .map(|k| k.to_string())
            .collect();
        if in_scope_affected.is_empty() {
            continue;
        }
        let dependent_count = in_scope_affected.len();
        let affected_cards_truncated = affected_cap.is_some_and(|cap| dependent_count > cap);
        if let Some(cap) = affected_cap {
            in_scope_affected.truncate(cap);
        }
        bare_sources.push(BareSourceAuditRow {
            source_id: sid,
            provenance,
            citation,
            dependent_count,
            affected_cards: in_scope_affected,
            affected_cards_truncated,
        });
    }
    bare_sources.sort_by(|a, b| {
        b.dependent_count
            .cmp(&a.dependent_count)
            .then_with(|| a.source_id.cmp(&b.source_id))
    });

    (excerpts, bare_sources)
}

fn format_audit_banner(
    counts: &ClaimTierCounts,
    git_summary: &str,
    short_math_root: &str,
) -> String {
    let signed_extra = if counts.human_signed_with_flags > 0 {
        format!(
            " (+{} human-signed with open blockers/flags)",
            counts.human_signed_with_flags
        )
    } else {
        String::new()
    };
    format!(
        "{}/{} human-verified{} · {} formal · {} refereed · {} caveat-flagged · {} open/blocked · commit {} · math root {}",
        counts.tier_2_clean_human_verified,
        counts.total_active_claims,
        signed_extra,
        counts.tier_3_clean_formal_proved,
        counts.tier_4_clean_refereed_pass,
        counts.tier_1_passed_with_caveats,
        counts.tier_0_blocked_or_open,
        git_summary,
        short_math_root,
    )
}

/// Cached workspace-derived audit report plus the prerequisite scope sets needed to refresh
/// live Git status (`HEAD`, dirty paths, worktree/subdir state) without recomputing card/receipt
/// audit summaries when the workspace fingerprint has not changed.
#[derive(Clone)]
pub(crate) struct CachedAuditBundle {
    pub(crate) report: std::sync::Arc<AuditReport>,
    prereq_threads: BTreeSet<String>,
    prereq_paths: BTreeSet<String>,
}

impl CachedAuditBundle {
    /// Re-probe live Git status and update `git`/`banner` only if Git state changed.
    pub(crate) fn refresh_git(
        &self,
        ws: &Workspace,
        thread_filter: Option<&str>,
    ) -> std::sync::Arc<AuditReport> {
        let fresh_git =
            probe_git_audit_info(ws, thread_filter, &self.prereq_threads, &self.prereq_paths);
        if fresh_git == self.report.git {
            return std::sync::Arc::clone(&self.report);
        }
        let mut updated = (*self.report).clone();
        updated.banner = format_audit_banner(
            &updated.counts,
            &fresh_git.summary,
            &updated.short_math_root,
        );
        updated.git = fresh_git;
        std::sync::Arc::new(updated)
    }
}

/// Build the complete deterministic hand-off audit report for either the whole workspace or a
/// single validated thread slug.
#[cfg(test)]
pub fn build_audit_report(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    thread_filter: Option<&str>,
) -> Result<AuditReport> {
    build_audit_report_with_affected_cap(
        ws,
        eval,
        drivers,
        thread_filter,
        Some(DEFAULT_AUDIT_AFFECTED_CAP),
    )
}

pub fn build_audit_report_with_affected_cap(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    thread_filter: Option<&str>,
    affected_cap: Option<usize>,
) -> Result<AuditReport> {
    let bundle = build_audit_bundle_with_cap(ws, eval, drivers, thread_filter, affected_cap)?;
    Ok(std::sync::Arc::unwrap_or_clone(bundle.report))
}

pub(crate) fn build_audit_bundle(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    thread_filter: Option<&str>,
) -> Result<CachedAuditBundle> {
    build_audit_bundle_with_cap(
        ws,
        eval,
        drivers,
        thread_filter,
        Some(DEFAULT_AUDIT_AFFECTED_CAP),
    )
}

fn build_audit_bundle_with_cap(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    thread_filter: Option<&str>,
    affected_cap: Option<usize>,
) -> Result<CachedAuditBundle> {
    if let Some(tf) = thread_filter
        && !ws.threads.contains_key(tf)
    {
        bail!("unknown thread `{tf}`");
    }

    let in_scope_threads = thread_filter.map_or_else(
        || crate::workspace_ops::non_parked_thread_slugs(ws),
        |tf| [tf.to_string()].into_iter().collect(),
    );

    // 1. Collect all active in-scope cards + transitive prerequisites (including cross-thread deps).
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

    let prereqs = crate::workspace_ops::collect_card_prereq_paths(
        ws,
        in_scope_active.iter().cloned(),
        crate::workspace_ops::PrereqPathOptions {
            include_formal_thread_configs: true,
            include_evidence: true,
            include_transcripts: true,
            skip_dead_end_expansion: true,
            only_existing_deps: true,
            skip_audited_excerpt: true,
            ..crate::workspace_ops::PrereqPathOptions::default()
        },
    );
    let (prereq_cards, prereq_paths) = (prereqs.cards, prereqs.paths);
    let mut prereq_threads = in_scope_threads.clone();
    prereq_threads.extend(prereqs.threads);

    // 2. Structural & workspace integrity errors (top of Section 0).
    let (sanitized_parse_errors, integrity_errors) = collect_integrity_and_parse_errors(
        ws,
        eval,
        thread_filter,
        &in_scope_active,
        &prereq_cards,
        &prereq_threads,
        &prereq_paths,
    );

    // 3. Deterministic math_merkle_root and Git audit status.
    let math_merkle_root = compute_math_merkle_root(
        ws,
        eval,
        thread_filter,
        &prereq_threads,
        &prereq_cards,
        &sanitized_parse_errors,
    );
    let short_math_root = math_merkle_root[..12.min(math_merkle_root.len())].to_string();
    let git = probe_git_audit_info(ws, thread_filter, &prereq_threads, &prereq_paths);

    // 4. Classify active claims, revisions, referee scrutiny, and check rigor summary.
    let ClaimAuditSummaries {
        counts,
        open_blockers,
        statement_revisions,
        referee_scrutiny,
        checks_summary,
    } = collect_claim_audit_summaries(ws, eval, drivers, &in_scope_active);

    // 5. Transitive excerpt & bare-source dependent counts.
    let (excerpts, bare_sources) =
        collect_source_dependents(ws, &in_scope_active, &prereq_cards, affected_cap);

    let strict_failed = !integrity_errors.is_empty() || !open_blockers.is_empty();

    let scope = thread_filter.map_or_else(|| "all".to_string(), |t| format!("thread:{t}"));

    let banner = format_audit_banner(&counts, &git.summary, &short_math_root);

    let cards: Vec<AuditCardHashItem> = prereq_cards
        .iter()
        .filter_map(|key| {
            let td = ws.threads.get(&key.thread)?;
            let doc = td.claims.get(&key.card)?;
            let st = eval.card(&key.thread, &key.card)?;
            Some(AuditCardHashItem {
                card: key.to_string(),
                kind: doc.frontmatter.kind.label().to_string(),
                lifecycle: doc.frontmatter.lifecycle.to_string(),
                interface_hash: st.interface_hash.clone(),
                merkle_hash: st.merkle_hash.clone(),
                statement_hash: st.statement_hash.clone(),
            })
        })
        .collect();

    Ok(CachedAuditBundle {
        report: std::sync::Arc::new(AuditReport {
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
            cards,
        }),
        prereq_threads,
        prereq_paths,
    })
}

/// Render a human-readable, Merkle-bound Markdown hand-off audit dossier.
pub fn render_audit_markdown(report: &AuditReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "# Audit Report: `{}` ({})\n\n",
        report.project, report.scope
    ));
    out.push_str(&format!("- **Status:** {}\n", report.banner));
    out.push_str(&format!(
        "- **Math Merkle root:** `{}`\n",
        report.math_merkle_root
    ));
    out.push_str(&format!("- **Git revision:** {}\n", report.git.summary));
    if !report.git.dirty_in_prereq_paths.is_empty() {
        let shown: Vec<&str> = report
            .git
            .dirty_in_prereq_paths
            .iter()
            .take(10)
            .map(String::as_str)
            .collect();
        let extra = report
            .git
            .dirty_in_prereq_paths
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
                        "- `{}` ({}): **{}**, {}\n",
                        b.card, b.title, b.reason, b.state
                    ));
                } else {
                    out.push_str(&format!(
                        "- `{}` ({}): **{}**, {}\n",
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

    // Section (2): External excerpts & cited sources by dependent cards
    out.push_str("\n## 2. Cited Excerpts & Sources (by Dependent Cards)\n\n");
    if report.excerpts.is_empty() && report.bare_sources.is_empty() {
        out.push_str("No external sources or excerpts cited in scope.\n");
    } else {
        if !report.excerpts.is_empty() {
            out.push_str(
                "| Excerpt | Status | Dependents | Affected cards |\n| --- | --- | ---: | --- |\n",
            );
            for ex in &report.excerpts {
                let cards_preview: Vec<String> = ex
                    .affected_cards
                    .iter()
                    .take(5)
                    .map(|c| format!("`{c}`"))
                    .collect();
                let extra = ex.dependent_count.saturating_sub(cards_preview.len());
                let suffix = if extra > 0 {
                    format!(" (+{extra})")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "| `{}#{}` ({}) | {} | {} | {}{} |\n",
                    ex.source_id,
                    ex.excerpt_slug,
                    md_inline_cell(&ex.title, true),
                    md_inline_cell(&ex.provenance_tag, true),
                    ex.dependent_count,
                    cards_preview.join(", "),
                    suffix
                ));
            }
        }
        if !report.bare_sources.is_empty() {
            out.push_str("\n### Unpinned bare sources\n");
            for bs in &report.bare_sources {
                let preview: Vec<&str> = bs
                    .affected_cards
                    .iter()
                    .take(5)
                    .map(String::as_str)
                    .collect();
                let extra = bs.dependent_count.saturating_sub(preview.len());
                let suffix = if extra > 0 {
                    format!(" (+{extra})")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- `{}` [{}] ({}): affects {} card(s): `{}`{suffix}\n",
                    bs.source_id,
                    bs.provenance,
                    bs.citation,
                    bs.dependent_count,
                    preview.join("`, `")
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
        out.push_str("\n### Passes after prior revisions (prior GAP/FAIL/ABSTAIN)\n");
        for item in &rs.hard_won_passes {
            out.push_str(&format!(
                "- `{}` ({}): {} attempt(s), {} prior GAP / {} FAIL / {} ABSTAIN · {}\n",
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
                "- `{}` ({}): {} · {} attempt(s)\n",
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
                "- `{}` ({}): current verdict flagged `unanchored_quote`\n",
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
                "- `{}` ({}): waived finding `{}`{by_s}: {}\n",
                wg.card,
                md_inline_cell(&wg.title, false),
                wg.finding_hash_short,
                md_inline_cell(&wg.note, false)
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
    use crate::merkle::{current_check_file_hashes, evaluate_workspace};
    use crate::test_support::{git_ok, init_git_repo, init_git_repo_and_commit};
    use crate::workspace::{create_thread, init_workspace};
    use crate::workspace_ops::lock_card_statement;
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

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
            crate::library::CreateExcerptOpts {
                pages: Some("1"),
                page_start: Some(1),
                body: Some("Notation body."),
                ..Default::default()
            },
        )
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt_with_meta(
            root,
            "paper25",
            "Main Theorem",
            crate::library::CreateExcerptOpts {
                pages: Some("2"),
                page_start: Some(2),
                body: Some("Main theorem body."),
                context: &[ctx_slug],
                ..Default::default()
            },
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
        // c2 & c3 form a diamond below c1 -> dependents of paper25#ex_slug in t1 must count {c1, c2, c3, c4} = 4 without double-counting c4!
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

        init_git_repo_and_commit(root, "initial");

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
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            },
            &[],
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
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            },
            &st1.all_legacy_hashes(),
            Some(st1.statement_hash.clone()),
            None,
        );
        ws1.save_evidence("t1", "c1", &ev1).unwrap();
        git_ok(root, &["add", "-A"]);
        git_ok(root, &["commit", "-m", "record c1 evidence"]);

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

        // Transitive excerpt dependent count walks cross-thread t2/def1 and context excerpt without diamond double-counting!
        assert_eq!(rep_t1.excerpts.len(), 2);
        for ex_row in &rep_t1.excerpts {
            assert_eq!(
                ex_row.dependent_count, 4,
                "diamond must count 4 unique cards"
            );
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

        // Dirty file strictly outside t1's prerequisites shows `(dirty; clean in thread prerequisites)`
        git_ok(root, &["checkout", "--", "threads/t1/cards/c1.md"]);
        fs::write(
            root.join("threads/t2/cards/unrelated.md"),
            "+++\ntitle = \"Unrelated\"\n+++\n\n## Statement\n\nX.\n\n## Proof\n\nY.\n",
        )
        .unwrap();
        let ws4 = Workspace::load(root).unwrap();
        let eval4 = evaluate_workspace(&ws4);
        let rep_dirty_out = build_audit_report(&ws4, &eval4, &drivers, Some("t1")).unwrap();
        assert!(rep_dirty_out.git.dirty);
        assert!(!rep_dirty_out.git.dirty_in_prereqs);
        assert!(
            rep_dirty_out
                .git
                .summary
                .contains("(dirty; clean in thread prerequisites)")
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
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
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
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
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
        init_git_repo(d_nogit.path());
        let rep_unborn = build_audit_report(&ws0, &ev0, &DriversFile::default(), None).unwrap();
        assert!(rep_unborn.git.in_git_repo);
        assert!(rep_unborn.git.unborn);
        assert!(rep_unborn.git.summary.starts_with("unborn (dirty:"));

        // 3. Linked git worktree: ensure_ledger_git_exclude writes into git common info/exclude
        git_ok(d_nogit.path(), &["add", "-A"]);
        git_ok(d_nogit.path(), &["commit", "-m", "init"]);
        let wt_parent = tempdir().unwrap();
        let wt_dir = wt_parent.path().join("wt1");
        git_ok(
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
                failure_kind: None,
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

    #[cfg(unix)]
    #[test]
    fn sanitize_audit_text_redacts_symlinked_and_canonical_workspace_roots() {
        let tmp = tempdir().unwrap();
        let real_ws = tmp.path().join("real-workspace");
        init_workspace(&real_ws, "sym-audit", "t1", VerificationMode::Informal).unwrap();
        let sym_ws = tmp.path().join("sym");
        std::os::unix::fs::symlink(&real_ws, &sym_ws).unwrap();

        let ws = Workspace::load(&sym_ws).unwrap();
        assert_eq!(ws.root, real_ws.canonicalize().unwrap());
        assert_eq!(ws.root_alias.as_deref(), Some(sym_ws.as_path()));

        let raw = format!(
            "alias={}/threads/t1/a.py real={}/threads/t1/b.py bare={}",
            sym_ws.display(),
            ws.root.display(),
            sym_ws.display()
        );
        let cleaned = sanitize_audit_text(&ws, &raw);
        assert_eq!(cleaned, "alias=threads/t1/a.py real=threads/t1/b.py bare=.");
    }

    #[test]
    fn audit_excludes_dead_ends_from_dependents_and_tracks_cited_transcript_conflicts() {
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
            lec_row.dependent_count, 1,
            "dead_end must not inflate dependent_count on lec1: {:?}",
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

    #[test]
    fn audit_cross_thread_catches_upstream_formal_prose_and_check_drift() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "audit-formal", "up_t", VerificationMode::Formal).unwrap();
        crate::workspace::create_thread(
            root,
            "down_t",
            "Downstream",
            "Depends on up_t",
            VerificationMode::Formal,
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/up_t/checks")).unwrap();
        fs::write(root.join("threads/up_t/checks/f.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::create_dir_all(root.join("threads/down_t/formal")).unwrap();
        fs::write(
            root.join("threads/down_t/formal/Down.lean"),
            "theorem Down.main : True := trivial\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/up_t/cards/up.md"),
            "+++\ntitle = \"Upstream Formal\"\n[[checks]]\nid = \"f\"\nkind = \"falsification\"\npath = \"checks/f.sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/down_t/cards/down.md"),
            "+++\ntitle = \"Downstream Formal\"\ndeps = [\"up_t/up\"]\n[[checks]]\nid = \"lean_d\"\nkind = \"formal_proof\"\npath = \"formal/Down.lean\"\ntarget = \"Down.main\"\n+++\n\n## Statement\nD.\n\n## Proof\nBy up.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_up = eval0.card("up_t", "up").unwrap().merkle_hash.clone();
        let h_down = eval0.card("down_t", "down").unwrap().merkle_hash.clone();
        let down_spec = ws0.card("down_t", "down").unwrap().frontmatter.checks[0].clone();
        let down_lean_hash =
            crate::merkle::sha256_file(&root.join("threads/down_t/formal/Down.lean")).unwrap();

        // Upstream holds prose-only PASS with stale check_file_hashes (modified check script)
        ws0.save_evidence(
            "up_t",
            "up",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    claim_hash: h_up,
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::from([("f".into(), "oldhash".into())]),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        ws0.save_evidence(
            "down_t",
            "down",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "lean_d".into(),
                    CheckReceipt {
                        check_id: "lean_d".into(),
                        kind: CheckKind::FormalProof,
                        claim_hash: h_down.clone(),
                        file_hash: down_lean_hash.clone(),
                        passed: true,
                        exit_code: 0,
                        duration_ms: 5,
                        stdout_tail: String::new(),
                        stderr_tail: String::new(),
                        lean_axioms: Some(vec!["propext".into()]),
                        lean_signature: Some("@Down.main : True".into()),
                        ran_at: Utc::now(),
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: Some(down_spec.spec_hash()),
                        failure_kind: None,
                    },
                )]),
                referee: Some(RefereeRecord {
                    claim_hash: h_down,
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::from([("lean_d".into(), down_lean_hash)]),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let drivers = crate::drivers::DriversFile::default();
        let rep = build_audit_report(&ws1, &eval1, &drivers, Some("down_t")).unwrap();
        assert!(
            rep.strict_failed,
            "downstream audit --strict must fail when upstream Formal claim lacks formal_proof or has modified checks"
        );
        assert!(
            !rep.open_blockers.is_empty(),
            "downstream FormalProved claim must be blocked by upstream MissingFormalCheck: {rep:?}"
        );
        assert!(
            rep.integrity_errors
                .iter()
                .any(|e| e.contains("Upstream claim `up_t/up`")
                    && e.contains("check script modified")),
            "upstream check drift must surface in integrity_errors: {:?}",
            rep.integrity_errors
        );
    }

    #[test]
    fn audit_statement_timeline_dead_end_cx_module_root_check_removal_and_md_escaping() {
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let t1 = t0 + chrono::Duration::seconds(10);
        let t2 = t0 + chrono::Duration::seconds(20);
        let mk_ref_hist = |sh: &str, at: chrono::DateTime<Utc>| crate::model::RefereeHistoryEntry {
            claim_hash: "h".into(),
            statement_hash: Some(sh.into()),
            verdict: RefereeVerdict::Pass,
            reviewer: "r".into(),
            recorded_at: at,
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            git_sha: None,
            unanchored_quote: false,
            summary: String::new(),
            notes: None,
            check_file_hashes: BTreeMap::new(),
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
        };
        let mk_st = |sh: &str| DerivedClaimState {
            merkle_hash: "h".into(),
            legacy_merkle_hash: None,
            extra_legacy_hashes: Vec::new(),
            short_hash: "h".into(),
            statement_hash: sh.into(),
            interface_hash: "i".into(),
            kind: CardKind::Claim,
            state: EpistemicState::RefereedPass,
            label: "Refereed pass".into(),
            tone: BadgeTone::Primary,
            is_clean_green: false,
            taints: vec![],
            taint_entries: vec![],
            diagnostics: vec![],
            referee_current: true,
            referee_stale: false,
            human_current: false,
            human_stale: false,
            referee_gap_waived: false,
            has_passed_falsification: false,
            has_passed_formal: false,
            has_any_passed_check: false,
            has_cx_witness: false,
            has_failed_check: false,
            statement_locked: false,
            statement_lock_broken: false,
            check_modified_since_referee: false,
            current_check_file_hashes: None,
        };

        // 1a. Lock(None -> S0) then Referee(S1) captures S0 -> S1
        let ev_a = EvidenceFile {
            statement_history: vec![crate::model::StatementHistoryEntry {
                action: StatementAction::Lock,
                from_statement_hash: None,
                to_statement_hash: "aaaaaaa1".into(),
                recorded_at: t0,
                reason: None,
                git_sha: None,
                fidelity: None,
            }],
            referee_history: vec![mk_ref_hist("bbbbbbb2", t1)],
            ..Default::default()
        };
        let rev_a = collect_statement_revisions(&mk_st("bbbbbbb2"), &ev_a);
        assert!(
            rev_a.iter().any(|l| l.contains("aaaaaaa -> bbbbbbb")),
            "Lock(S0) -> Referee(S1) must record S0 -> S1: {rev_a:?}"
        );

        // 1b. Referee(S1) -> Relock(S1->S2) -> Relock(S2->S3) working=S3: NO phantom S1->S3!
        let ev_b = EvidenceFile {
            referee_history: vec![mk_ref_hist("1111111a", t0)],
            statement_history: vec![
                crate::model::StatementHistoryEntry {
                    action: StatementAction::Relock,
                    from_statement_hash: Some("1111111a".into()),
                    to_statement_hash: "2222222b".into(),
                    recorded_at: t1,
                    reason: None,
                    git_sha: None,
                    fidelity: None,
                },
                crate::model::StatementHistoryEntry {
                    action: StatementAction::Relock,
                    from_statement_hash: Some("2222222b".into()),
                    to_statement_hash: "3333333c".into(),
                    recorded_at: t2,
                    reason: None,
                    git_sha: None,
                    fidelity: None,
                },
            ],
            ..Default::default()
        };
        let rev_b = collect_statement_revisions(&mk_st("3333333c"), &ev_b);
        assert!(
            !rev_b.iter().any(|l| l.contains("1111111 -> 3333333")),
            "post-referee relocks must NOT emit bogus S1 -> S3: {rev_b:?}"
        );

        // 1c. Referee(S1) -> Relock(S1->S2) -> silent revert to S1: MUST capture S2 -> S1!
        let ev_c = EvidenceFile {
            referee_history: vec![mk_ref_hist("1111111a", t0)],
            statement_history: vec![crate::model::StatementHistoryEntry {
                action: StatementAction::Relock,
                from_statement_hash: Some("1111111a".into()),
                to_statement_hash: "2222222b".into(),
                recorded_at: t1,
                reason: None,
                git_sha: None,
                fidelity: None,
            }],
            ..Default::default()
        };
        let rev_c = collect_statement_revisions(&mk_st("1111111a"), &ev_c);
        assert!(
            rev_c.iter().any(|l| l.contains("2222222 -> 1111111")),
            "silent revert after relock must capture S2 -> S1: {rev_c:?}"
        );

        // 2. summarize_card_referee_audit rejects check-removal and check-addition mismatches
        let drivers = DriversFile::default();
        let st_h = mk_st("stmt");
        let mk_pass = |fam: &str, chks: BTreeMap<String, String>| RefereeRecord {
            claim_hash: "h".into(),
            verdict: RefereeVerdict::Pass,
            reviewer: format!("r-{fam}"),
            notes: "ok".into(),
            recorded_at: t0,
            check_file_hashes: chks,
            driver: None,
            model: None,
            model_family: Some(fam.into()),
            effort: None,
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let chks_one = BTreeMap::from([("c1".into(), "sha1".into())]);
        let ev_removed = EvidenceFile {
            referee: Some(mk_pass("anthropic", chks_one.clone())),
            referee_passes: vec![
                mk_pass("anthropic", chks_one.clone()),
                mk_pass("openai", BTreeMap::new()),
            ],
            ..Default::default()
        };
        // Check removed (`cur_check_hashes` is empty): pass with non-empty `chks_one` is rejected!
        let sum_rem = summarize_card_referee_audit(&ev_removed, &st_h, &BTreeMap::new(), &drivers);
        assert_eq!(sum_rem.current_pass_count, 1);
        assert!(matches!(
            sum_rem.family_coverage,
            FamilyCoverage::SingleFamily { ref family } if family == "openai"
        ));
        // Check added (`cur_check_hashes` has `c1`): pass with empty map is rejected when another pass has check hashes!
        let sum_add = summarize_card_referee_audit(&ev_removed, &st_h, &chks_one, &drivers);
        assert_eq!(sum_add.current_pass_count, 1);
        assert!(matches!(
            sum_add.family_coverage,
            FamilyCoverage::SingleFamily { ref family } if family == "anthropic"
        ));
    }

    #[test]
    fn audit_dead_end_cx_module_root_second_opinion_and_md_escaping() {
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let t1 = t0 + chrono::Duration::seconds(10);
        let drivers = DriversFile::default();

        // Full audit: DeadEnd citing Parked + failing CX script passes strict & doesn't inflate failing_current;
        // 2nd-opinion clean PASS counts as clean_first_try; spec.module changes math_merkle_root;
        // pipe/newlines escaped in Markdown output.
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "AuditFixTest", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        fs::write(
            root.join("library/excerpts/p1/thm1.md"),
            "+++\ntitle = \"Order $|G|$ bound\"\nstatus = \"draft\"\n+++\n\nStatement.\n",
        )
        .unwrap();
        crate::library::set_excerpt_status(root, "p1", "thm1", ExcerptStatus::Verified).unwrap();

        fs::write(root.join("threads/t1/checks/cx.sh"), "#!/bin/sh\nexit 1\n").unwrap();
        fs::write(
            root.join("threads/t1/checks/Mod.lean"),
            "theorem t : True := trivial\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/parked-premise.md"),
            "+++\ntitle = \"Parked\"\nlifecycle = \"parked\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/dead-cx.md"),
            "+++\ntitle = \"Dead CX\"\nkind = \"dead_end\"\ndeps = [\"parked-premise\"]\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\nrunner = \"sh\"\npath = \"checks/cx.sh\"\n+++\n\n## Approach\nA.\n\n## Obstruction\nO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/clean-so.md"),
            "+++\ntitle = \"Clean Second Opinion\"\nsources = [\"p1#thm1\"]\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\nrunner = \"lean\"\npath = \"checks/Mod.lean\"\ntarget = \"t\"\nmodule = \"ModA\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_dead = eval0.card("t1", "dead-cx").unwrap().merkle_hash.clone();
        let cx_sha = sha256_file(&root.join("threads/t1/checks/cx.sh")).unwrap();
        ws0.save_evidence(
            "t1",
            "dead-cx",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "cx".into(),
                    CheckReceipt {
                        check_id: "cx".into(),
                        kind: CheckKind::Falsification,
                        claim_hash: h_dead,
                        file_hash: cx_sha,
                        passed: false,
                        exit_code: 1,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: "cx found".into(),
                        lean_axioms: None,
                        lean_signature: None,
                        ran_at: t0,
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: None,
                        failure_kind: None,
                    },
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let h_so = eval0.card("t1", "clean-so").unwrap().merkle_hash.clone();
        let lean_spec = &ws0.threads["t1"].claims["clean-so"].frontmatter.checks[0];
        let lean_sha = sha256_file(&root.join("threads/t1/checks/Mod.lean")).unwrap();
        let mut so_chks = BTreeMap::new();
        so_chks.insert("lean1".into(), lean_sha.clone());
        let p_anth = RefereeRecord {
            claim_hash: h_so.clone(),
            verdict: RefereeVerdict::Pass,
            reviewer: "r1".into(),
            notes: "ok".into(),
            recorded_at: t0,
            check_file_hashes: so_chks.clone(),
            driver: None,
            model: None,
            model_family: Some("anthropic".into()),
            effort: None,
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let p_oai = RefereeRecord {
            reviewer: "r2".into(),
            recorded_at: t1,
            model_family: Some("openai".into()),
            ..p_anth.clone()
        };
        ws0.save_evidence(
            "t1",
            "clean-so",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "lean1".into(),
                    CheckReceipt {
                        check_id: "lean1".into(),
                        kind: CheckKind::FormalProof,
                        claim_hash: h_so,
                        file_hash: lean_sha,
                        passed: true,
                        exit_code: 0,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: String::new(),
                        lean_axioms: Some(vec!["propext".into()]),
                        lean_signature: None,
                        ran_at: t0,
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: Some(lean_spec.spec_hash()),
                        failure_kind: None,
                    },
                )]),
                referee: Some(p_oai.clone()),
                referee_passes: vec![p_anth, p_oai],
                ..Default::default()
            },
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let rep1 = build_audit_report(&ws1, &eval1, &drivers, Some("t1")).unwrap();
        assert!(
            !rep1.strict_failed,
            "DeadEnd citing Parked + failing CX witness must not fail strict audit: errors={:?} blockers={:?}",
            rep1.integrity_errors, rep1.open_blockers
        );
        assert_eq!(
            rep1.checks_summary.falsification.failing_current, 0,
            "DeadEnd CX witness must not increment failing_current"
        );
        assert_eq!(
            rep1.referee_scrutiny.clean_first_try_count, 1,
            "clean cross-family second opinion (attempt_count=2, prior_non_pass=0) must count as clean_first_try"
        );
        let md = render_audit_markdown(&rep1);
        assert!(
            md.contains("Order $\\|G\\|$ bound"),
            "pipes inside Markdown excerpt table cell must be escaped:\n{md}"
        );

        // Changing CheckSpec.module must change math_merkle_root
        let card_txt = fs::read_to_string(root.join("threads/t1/cards/clean-so.md")).unwrap();
        fs::write(
            root.join("threads/t1/cards/clean-so.md"),
            card_txt.replace("module = \"ModA\"", "module = \"ModB\""),
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let rep2 = build_audit_report(&ws2, &eval2, &drivers, Some("t1")).unwrap();
        assert_ne!(
            rep1.math_merkle_root, rep2.math_merkle_root,
            "changing CheckSpec.module must change math_merkle_root"
        );
    }

    #[test]
    fn audit_affected_cards_respects_default_cap_and_all_affected_override() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "aud-cap", "t1", VerificationMode::Informal).unwrap();
        fs::create_dir_all(root.join("library/excerpts/s1")).unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.s1]\ncitation = \"S1\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/s1/thm.md"),
            "+++\ntitle = \"Thm\"\nlocator = \"Thm 1\"\nstatus = \"draft\"\n+++\n\nStatement.\n",
        )
        .unwrap();
        for i in 0..60 {
            let deps = if i == 0 {
                String::new()
            } else {
                format!("\"c{}\"", i - 1)
            };
            let srcs = if i == 0 { "\"s1#thm\"" } else { "" };
            fs::write(
                root.join(format!("threads/t1/cards/c{i}.md")),
                format!(
                    "+++\ntitle = \"Claim {i}\"\nkind = \"claim\"\ndeps = [{deps}]\nsources = [{srcs}]\n+++\n\n## Statement\nS{i}.\n"
                ),
            )
            .unwrap();
        }
        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let drivers = DriversFile::default();

        let capped = build_audit_report(&ws, &eval, &drivers, Some("t1")).unwrap();
        assert_eq!(capped.excerpts.len(), 1);
        assert_eq!(capped.excerpts[0].dependent_count, 60);
        assert_eq!(
            capped.excerpts[0].affected_cards.len(),
            DEFAULT_AUDIT_AFFECTED_CAP
        );
        assert!(capped.excerpts[0].affected_cards_truncated);
        let md = render_audit_markdown(&capped);
        assert!(
            md.contains("(+55)"),
            "markdown preview must compute (+extra) from dependent_count (60 - 5 = 55):\n{md}"
        );

        let full =
            build_audit_report_with_affected_cap(&ws, &eval, &drivers, Some("t1"), None).unwrap();
        assert_eq!(full.excerpts[0].dependent_count, 60);
        assert_eq!(full.excerpts[0].affected_cards.len(), 60);
        assert!(!full.excerpts[0].affected_cards_truncated);
    }
}
