mod dependents;
mod workspace_lanes;
pub use workspace_lanes::WorkspaceViewOpts;

/// External 1-hop cross-thread neighbor count above which `/t/<slug>/graph` collapses
/// off-thread neighbors into grouped per-thread summary stub pills by default.
pub const EXTERNAL_NEIGHBOR_COLLAPSE_THRESHOLD: usize = 12;

use crate::frontier::{compute_effective_priorities, compute_next_frontier, compute_signoff_queue};
use crate::library::{EffectiveExcerptStatus, parse_source_ref};
use crate::merkle::{CardKey, WorkspaceEvaluation, parse_card_ref};
use crate::model::*;
use crate::workspace::Workspace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const CARD_W: f64 = 248.0;
pub const CARD_H: f64 = 92.0;
pub const SRC_W: f64 = 224.0;
pub const SRC_H: f64 = 68.0;
const COL_STEP: f64 = 332.0;
const ROW_STEP: f64 = 122.0;
const LANE_PAD_X: f64 = 22.0;
const LANE_PAD_TOP: f64 = 40.0;
const LANE_PAD_BOT: f64 = 22.0;
const LANE_GAP: f64 = 32.0;
const SRC_X: f64 = -304.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardStatusGlyph {
    /// `"ok" | "warn" | "err" | "mute"`
    pub tone: &'static str,
    /// Quiet-when-clean card code (`""` on clean, `"✓"` on human-verified, mono code on attention/error).
    pub quiet_code: &'static str,
    /// Full mono instrument code for open headers & footers.
    pub header_code: &'static str,
    pub human_verified: bool,
}

fn flagged_status_glyph(st: &DerivedClaimState) -> CardStatusGlyph {
    if st.has_direct_missing_formal() {
        CardStatusGlyph {
            tone: "warn",
            quiet_code: "LEAN?",
            header_code: "LEAN?",
            human_verified: false,
        }
    } else if st.has_upstream_structural_taint() || st.has_structural_taint() {
        CardStatusGlyph {
            tone: "warn",
            quiet_code: "DEPS",
            header_code: "DEPS",
            human_verified: false,
        }
    } else {
        CardStatusGlyph {
            tone: "warn",
            quiet_code: "SRC?",
            header_code: "SRC?",
            human_verified: false,
        }
    }
}

pub fn card_status_glyph(st: &DerivedClaimState) -> CardStatusGlyph {
    if st.state == EpistemicState::DeadEnd {
        if st.has_failed_check {
            return CardStatusGlyph {
                tone: "err",
                quiet_code: "ERR",
                header_code: "ERR",
                human_verified: false,
            };
        }
        return CardStatusGlyph {
            tone: "mute",
            quiet_code: if st.has_cx_witness { "cx" } else { "" },
            header_code: "DEAD",
            human_verified: false,
        };
    }
    if let Some(issue) = st.primary_issue() {
        let (tone, code) = match issue {
            PrimaryIssue::StatementLockBroken => ("err", "LOCK!"),
            PrimaryIssue::Cycle => ("err", "CYCLE"),
            PrimaryIssue::Falsified | PrimaryIssue::FailedCheck => ("err", "FAIL"),
            PrimaryIssue::CorruptEvidence => ("err", "ERR"),
            PrimaryIssue::RefereeGap => ("err", "GAP"),
            PrimaryIssue::BrokenReference => ("err", "LINK"),
            PrimaryIssue::SuspectSource => ("err", "SUSP"),
            PrimaryIssue::RefereeAbstain | PrimaryIssue::RefereeAbstainNote => ("warn", "ABST"),
            PrimaryIssue::CheckModifiedSinceReferee => ("warn", "STALE"),
        };
        return CardStatusGlyph {
            tone,
            quiet_code: code,
            header_code: code,
            human_verified: false,
        };
    }
    if st.state == EpistemicState::Stale {
        return CardStatusGlyph {
            tone: "warn",
            quiet_code: "STALE",
            header_code: "STALE",
            human_verified: false,
        };
    }
    match st.state {
        EpistemicState::HumanVerified => {
            if st.taints.is_empty() {
                CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "✓",
                    header_code: "VER",
                    human_verified: true,
                }
            } else {
                flagged_status_glyph(st)
            }
        }
        EpistemicState::FormalProved => {
            if st.taints.is_empty() {
                CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "",
                    header_code: "FORMAL",
                    human_verified: false,
                }
            } else {
                flagged_status_glyph(st)
            }
        }
        EpistemicState::RefereedPass => {
            if st.taints.is_empty() {
                CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "",
                    header_code: "PASS",
                    human_verified: false,
                }
            } else {
                flagged_status_glyph(st)
            }
        }
        EpistemicState::NeedsReferee => CardStatusGlyph {
            tone: "warn",
            quiet_code: "UNREF",
            header_code: "UNREF",
            human_verified: false,
        },
        EpistemicState::Definition => {
            if st.taints.is_empty() {
                CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "",
                    header_code: "OK",
                    human_verified: false,
                }
            } else {
                flagged_status_glyph(st)
            }
        }
        EpistemicState::Example => {
            if !st.taints.is_empty() {
                flagged_status_glyph(st)
            } else if st.has_any_passed_check {
                CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "",
                    header_code: "OK",
                    human_verified: false,
                }
            } else {
                CardStatusGlyph {
                    tone: "mute",
                    quiet_code: "UNCK",
                    header_code: "UNCK",
                    human_verified: false,
                }
            }
        }
        EpistemicState::Untested => CardStatusGlyph {
            tone: "mute",
            quiet_code: "DRAFT",
            header_code: "DRAFT",
            human_verified: false,
        },
        EpistemicState::RefereeGap
        | EpistemicState::RefereeAbstain
        | EpistemicState::Falsified
        | EpistemicState::Stale
        | EpistemicState::Cycle
        | EpistemicState::DeadEnd => unreachable!(),
    }
}

pub fn excerpt_status_glyph(
    lib: &crate::library::LibraryData,
    sid: &str,
    ex: &str,
    ex_doc: &ExcerptDoc,
) -> CardStatusGlyph {
    if ex_doc.frontmatter.suspect {
        return CardStatusGlyph {
            tone: "err",
            quiet_code: "SUSP",
            header_code: "SUSP",
            human_verified: false,
        };
    }
    if ex_doc.frontmatter.has_erratum() {
        return CardStatusGlyph {
            tone: "mute",
            quiet_code: "ERRATUM",
            header_code: "ERRATUM",
            human_verified: false,
        };
    }
    match lib.effective_excerpt_status(sid, ex) {
        EffectiveExcerptStatus::UnreadableReceipt => CardStatusGlyph {
            tone: "err",
            quiet_code: "ERR",
            header_code: "ERR",
            human_verified: false,
        },
        EffectiveExcerptStatus::ModifiedAfterVerify => CardStatusGlyph {
            tone: "warn",
            quiet_code: "MOD",
            header_code: "MOD",
            human_verified: false,
        },
        EffectiveExcerptStatus::MissingReceipt => CardStatusGlyph {
            tone: "warn",
            quiet_code: "UNV",
            header_code: "UNV",
            human_verified: false,
        },
        EffectiveExcerptStatus::Verified => CardStatusGlyph {
            tone: "ok",
            quiet_code: "",
            header_code: "VER",
            human_verified: false,
        },
        EffectiveExcerptStatus::OcrUnverified => CardStatusGlyph {
            tone: "warn",
            quiet_code: "OCR",
            header_code: "OCR",
            human_verified: false,
        },
        EffectiveExcerptStatus::Draft | EffectiveExcerptStatus::Missing => CardStatusGlyph {
            tone: "warn",
            quiet_code: "DRAFT",
            header_code: "DRAFT",
            human_verified: false,
        },
    }
}

/// Lists active non-`DeadEnd` workspace cards (`"thread/card"`) that directly depend on `target_thread/target_card`.
pub fn direct_card_uses(ws: &Workspace, target_thread: &str, target_card: &str) -> Vec<String> {
    let mut uses = Vec::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            if !doc.is_active_work_card() {
                continue;
            }
            if doc.frontmatter.deps.iter().any(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                dt == target_thread && dc == target_card
            }) {
                uses.push(format!("{t_slug}/{c_id}"));
            }
        }
    }
    uses
}

/// Counts active workspace cards that directly depend on `thread/card`.
pub fn count_direct_card_uses(ws: &Workspace, target_thread: &str, target_card: &str) -> usize {
    direct_card_uses(ws, target_thread, target_card).len()
}

pub(crate) fn precompute_direct_uses(ws: &Workspace) -> BTreeMap<CardKey, usize> {
    let mut counts: BTreeMap<CardKey, usize> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for doc in td.claims.values() {
            if !doc.is_active_work_card() {
                continue;
            }
            let mut seen_for_card = BTreeSet::new();
            for raw in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let target = CardKey::new(dt, dc);
                if seen_for_card.insert(target.clone()) {
                    *counts.entry(target).or_insert(0) += 1;
                }
            }
        }
    }
    counts
}

/// Computes compact bottom-slot telemetry (`left`, `right`, `left_is_err`, `right_tone`) for a workspace card.
pub fn card_slot_telemetry(
    td: &crate::workspace::ThreadData,
    doc: &ClaimDoc,
    st: &DerivedClaimState,
    ev: Option<&EvidenceFile>,
    direct_uses: usize,
    blocker_count: usize,
) -> (String, String, bool, &'static str) {
    let checks_total = doc.frontmatter.checks.len();
    let mut checks_passing = 0usize;
    let mut checks_failed = false;
    if let Some(e) = ev {
        for ck in &doc.frontmatter.checks {
            if let Some(rec) = e.checks.get(&ck.id)
                && crate::merkle::is_check_receipt_current_cached(td, ck, rec, st)
            {
                if rec.passed {
                    checks_passing += 1;
                } else {
                    checks_failed = true;
                }
            }
        }
    }
    let pass_count = ev
        .map(|e| {
            e.all_referee_passes()
                .into_iter()
                .filter(|p| {
                    st.matches_receipt_hash(&p.claim_hash) && p.verdict == RefereeVerdict::Pass
                })
                .count()
        })
        .unwrap_or(0);
    let card_dep_count = doc
        .frontmatter
        .deps
        .iter()
        .filter(|d| crate::identifiers::parse_spool_ref(d).is_none())
        .count();
    let spool_dep_count = doc.frontmatter.deps.len() - card_dep_count;
    let src_count = doc.frontmatter.sources.len();

    let foot_left = match doc.frontmatter.kind {
        CardKind::Definition => {
            let u = if direct_uses == 1 {
                "1 use".to_string()
            } else {
                format!("{direct_uses} uses")
            };
            if src_count > 0 {
                format!("{u} · {src_count} src")
            } else {
                u
            }
        }
        CardKind::Example => {
            let mut parts = Vec::new();
            if checks_total > 0 {
                parts.push(format!("{checks_passing}/{checks_total} chk"));
            } else {
                parts.push("no checks".to_string());
            }
            if direct_uses > 0 {
                parts.push(if direct_uses == 1 {
                    "1 use".to_string()
                } else {
                    format!("{direct_uses} uses")
                });
            } else if src_count > 0 {
                parts.push(format!("{src_count} src"));
            }
            parts.join(" · ")
        }
        CardKind::DeadEnd => {
            if st.has_cx_witness {
                "cx witness".to_string()
            } else if checks_total > 0 {
                "check bound".to_string()
            } else {
                "pruned".to_string()
            }
        }
        CardKind::Claim => {
            let mut parts = Vec::new();
            if checks_total > 0 {
                parts.push(format!("{checks_passing}/{checks_total} chk"));
            }
            if pass_count > 0 {
                parts.push(if pass_count == 1 {
                    "1 pass".to_string()
                } else {
                    format!("{pass_count} passes")
                });
            } else if card_dep_count > 0 {
                parts.push(if card_dep_count == 1 {
                    "1 dep".to_string()
                } else {
                    format!("{card_dep_count} deps")
                });
            } else if spool_dep_count > 0 {
                parts.push(if spool_dep_count == 1 {
                    "1 spool".to_string()
                } else {
                    format!("{spool_dep_count} spools")
                });
            } else if src_count > 0 {
                parts.push(format!("{src_count} src"));
            } else if checks_total == 0 {
                parts.push("no checks".to_string());
            }
            parts.join(" · ")
        }
    };

    let direct_sgn = st.direct_human_signoff_count();
    let inh_sgn = st.inherited_human_signoff_count();
    let direct_cav = st.direct_caveat_count();
    let inh_cav = st.inherited_caveat_count();
    let (foot_right, foot_right_tone) = if blocker_count > 0 {
        (format!("{blocker_count} blocked"), "t-err")
    } else if direct_sgn > 0 {
        (format!("{direct_sgn} sign-off"), "t-warn")
    } else if inh_sgn > 0 {
        (format!("{inh_sgn} upstream"), "t-sub")
    } else if direct_cav > 0 {
        (
            format!(
                "{direct_cav} {}",
                if direct_cav == 1 { "caveat" } else { "caveats" }
            ),
            "t-warn",
        )
    } else if inh_cav > 0 {
        (format!("{inh_cav} upstream"), "t-sub")
    } else {
        (String::new(), "t-sub")
    };

    (
        foot_left,
        foot_right,
        checks_failed || st.has_failed_check,
        foot_right_tone,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphScope<'a> {
    Thread(&'a str),
    Workspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeSeverity {
    /// Active blocker: Falsified, RefereeGap, Cycle, broken statement lock, failed check, or tainted/missing source.
    Blocker,
    /// Clean verified claim, healthy Definition, checked Example, or verified/clean source.
    Clean,
    /// Stale, NeedsReferee, or tainted-pass card.
    Warn,
    /// Untested claim or unchecked example.
    Muted,
}

impl EdgeSeverity {
    pub fn css_class(self) -> &'static str {
        match self {
            EdgeSeverity::Blocker => "edge-blocker",
            EdgeSeverity::Clean => "edge-clean",
            EdgeSeverity::Warn => "edge-warn",
            EdgeSeverity::Muted => "edge-muted",
        }
    }
}

/// Exact Workbench rail filter booleans for the Board Cards drawer.
pub fn card_drawer_flags(st: &DerivedClaimState) -> (bool, bool, bool) {
    let is_todo = matches!(
        st.state,
        EpistemicState::Untested
            | EpistemicState::NeedsReferee
            | EpistemicState::RefereeGap
            | EpistemicState::RefereeAbstain
            | EpistemicState::Stale
            | EpistemicState::Falsified
    );
    let is_clean = st.is_clean_green;
    let is_signoff = st.direct_human_signoff_count() > 0
        || st.has_direct_suspect_taint()
        || st.state == EpistemicState::RefereeAbstain
        || st.has_direct_abstain_note_taint();
    (is_todo, is_clean, is_signoff)
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphNode {
    pub id: String,
    /// `"card"` or `"source"`
    pub node_kind: String,
    pub thread: String,
    pub slug: String,
    pub title: String,
    pub card_kind: Option<CardKind>,
    pub state_label: String,
    pub tone: BadgeTone,
    pub short_hash: String,
    pub href: String,
    pub is_external: bool,
    pub thread_settled: bool,
    pub statement_locked: bool,
    pub statement_lock_broken: bool,
    pub check_modified_since_referee: bool,
    /// True when the current unchanged revision already has a GAP or FAIL referee verdict.
    pub has_unchanged_ref_block: bool,
    /// True when this is a Layer -1 `SRC` excerpt explicitly flagged `suspect = true`.
    pub is_suspect: bool,
    /// True when this card still needs agent proof/referee work (not already refereed/clean).
    pub needs_proof_work: bool,
    pub is_todo: bool,
    pub is_clean: bool,
    pub is_signoff: bool,
    pub frontier_rank: Option<usize>,
    pub frontier_action: Option<String>,
    pub raw_priority: CardPriority,
    pub effective_priority: CardPriority,
    pub signoff_rank: Option<usize>,
    pub direct_signoff_count: usize,
    pub inherited_signoff_count: usize,
    /// Structural / proof / suspect blockers ONLY (excludes passive human sign-off excerpts & caveats).
    pub blockers: Vec<String>,
    /// Unified status grammar fields (`"ok" | "warn" | "err" | "mute"`, quiet code, header code).
    pub status_tone: String,
    pub quiet_code: String,
    pub header_code: String,
    pub human_verified: bool,
    pub foot_left: String,
    pub foot_left_err: bool,
    pub foot_right: String,
    pub foot_right_tone: String,
    /// Layer -1 source grouping metadata (populated on `"source"` nodes).
    pub source_id: Option<String>,
    pub excerpt_slug: Option<String>,
    pub source_citation: Option<String>,
    pub source_pages: Option<String>,
    pub source_blob: Option<String>,
    pub cite_count: usize,
    pub layer: i32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub severity: EdgeSeverity,
    pub is_cross_thread: bool,
    pub is_cycle: bool,
    pub is_source: bool,
    pub is_suspect_source: bool,
    pub path_d: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThreadLane {
    pub slug: String,
    pub title: String,
    pub mode: String,
    pub status: crate::model::ThreadStatus,
    pub collapsed: bool,
    pub default_collapsed: bool,
    pub total_cards: usize,
    pub progress_label: String,
    pub unsettled_upstreams: Vec<String>,
    pub card_count: usize,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone)]
pub struct DagLayout {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub lanes: Vec<ThreadLane>,
    /// Transitive dependent card count per node ID (`card:*` descendants only).
    pub dependent_cards: BTreeMap<String, usize>,
    pub card_count: usize,
    pub source_count: usize,
    pub suspect_source_count: usize,
    pub edge_count: usize,
    pub blocker_count: usize,
    pub frontier_count: usize,
    pub signoff_count: usize,
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

fn card_node_id(thread: &str, card: &str) -> String {
    format!("card:{thread}/{card}")
}

fn source_node_id(raw_ref: &str) -> String {
    format!("src:{raw_ref}")
}

fn card_severity(st: &DerivedClaimState) -> EdgeSeverity {
    if card_status_glyph(st).tone == "err" {
        EdgeSeverity::Blocker
    } else if st.check_modified_since_referee {
        EdgeSeverity::Warn
    } else if st.is_clean_green
        || (st.state == EpistemicState::RefereedPass && st.taints.is_empty())
        || (st.state == EpistemicState::Definition && st.taints.is_empty())
        || (st.state == EpistemicState::Example && st.taints.is_empty() && st.has_any_passed_check)
    {
        EdgeSeverity::Clean
    } else if matches!(
        st.state,
        EpistemicState::Stale | EpistemicState::NeedsReferee | EpistemicState::RefereeAbstain
    ) || !st.taints.is_empty()
    {
        EdgeSeverity::Warn
    } else {
        EdgeSeverity::Muted
    }
}

fn kind_sort_rank(k: CardKind) -> u8 {
    match k {
        CardKind::Definition => 0,
        CardKind::Claim => 1,
        CardKind::Example => 2,
        CardKind::DeadEnd => 3,
    }
}

fn bezier_path(from: &GraphNode, to: &GraphNode, is_cycle: bool) -> String {
    let x1 = from.x + from.w;
    let y1 = from.y + from.h * 0.5;
    let x2 = to.x;
    let y2 = to.y + to.h * 0.5;

    if is_cycle || x2 <= x1 + 8.0 {
        // Arc cleanly over the top for back-edges / cycles so they never slice across card text.
        let top_y = y1.min(y2) - 56.0;
        let cx1 = x1 + 48.0;
        let cx2 = x2 - 48.0;
        format!("M {x1:.1} {y1:.1} C {cx1:.1} {top_y:.1}, {cx2:.1} {top_y:.1}, {x2:.1} {y2:.1}")
    } else {
        let dx = (x2 - x1).max(40.0) * 0.45;
        let cx1 = x1 + dx;
        let cx2 = x2 - dx;
        format!("M {x1:.1} {y1:.1} C {cx1:.1} {y1:.1}, {cx2:.1} {y2:.1}, {x2:.1} {y2:.1}")
    }
}

#[cfg(test)]
pub fn card_blockers(st: &DerivedClaimState, ev: Option<&EvidenceFile>) -> Vec<String> {
    card_blockers_bounded(st, ev, usize::MAX).0
}

/// Returns `(up to max_items blocker messages, exact total blocker count)` in O(K) without
/// allocating strings beyond `max_items`.
pub fn card_blockers_bounded(
    st: &DerivedClaimState,
    ev: Option<&EvidenceFile>,
    max_items: usize,
) -> (Vec<String>, usize) {
    let ref_rec = ev.and_then(|e| e.referee.as_ref());
    let mut fixed: Vec<String> = Vec::new();
    if st.statement_lock_broken {
        fixed.push("Statement lock broken".into());
    }
    if st.state == EpistemicState::Falsified {
        if st.referee_current
            && let Some(r) = ref_rec
            && r.verdict == RefereeVerdict::Fail
            && let Some(lead) = r.lead_finding(140)
        {
            fixed.push(format!("Referee FAIL: {lead}"));
        } else {
            fixed.push("Falsified (failed check or FAIL verdict)".into());
        }
    } else if st.has_failed_check {
        fixed.push("Bound check failed".into());
    }
    if st.state == EpistemicState::Cycle {
        fixed.push("Circular dependency".into());
    }
    if st.state == EpistemicState::RefereeGap {
        match ref_rec {
            Some(r) if r.is_precheck() => {
                let msg = r
                    .lead_finding(140)
                    .map(|l| format!("Pre-check blocked: {l}"))
                    .unwrap_or_else(|| "Pre-check blocked".into());
                fixed.push(msg);
            }
            Some(r) => {
                let msg = r
                    .lead_finding(140)
                    .map(|l| format!("Referee gap: {l}"))
                    .unwrap_or_else(|| "Open blind-referee gap".into());
                fixed.push(msg);
            }
            None => fixed.push("Open blind-referee gap".into()),
        }
    }
    if st.state == EpistemicState::RefereeAbstain {
        let msg = ref_rec
            .and_then(|r| r.lead_finding(140))
            .map(|l| format!("Referee ABSTAIN: {l}"))
            .unwrap_or_else(|| "Referee abstained (human review needed)".into());
        fixed.push(msg);
    }
    if st.check_modified_since_referee {
        fixed.push("Check script modified since last referee pass".into());
    }
    // Only Structural and SuspectSource taints count as red blockers; passive HumanSignoff
    // (draft/ocr excerpts, scanned PDF) and Caveats are surfaced cleanly via Sign-off.
    let mut seen: HashSet<&str> = HashSet::with_capacity(fixed.len() + st.taint_entries.len());
    for s in &fixed {
        seen.insert(s.as_str());
    }
    let mut total = fixed.len();
    let mut extra: Vec<&str> = Vec::new();
    for te in &st.taint_entries {
        let already_summarized = matches!(te.kind, TaintKind::StatementLockBroken)
            || (te.kind == TaintKind::DependencyCycle && st.state == EpistemicState::Cycle)
            || (matches!(
                te.kind,
                TaintKind::FormalCheckModified | TaintKind::CheckModifiedSinceReferee
            ) && st.check_modified_since_referee)
            || (te.kind == TaintKind::OpenRefereeGap && st.state == EpistemicState::RefereeGap)
            || (te.kind == TaintKind::AbstainSignoffNoteRequired
                && st.state == EpistemicState::RefereeAbstain);
        if matches!(
            te.category,
            TaintCategory::Structural | TaintCategory::SuspectSource
        ) && !already_summarized
            && seen.insert(te.message.as_str())
        {
            total += 1;
            if fixed.len() + extra.len() < max_items {
                extra.push(te.message.as_str());
            }
        }
    }
    let mut blockers = if max_items == 0 {
        Vec::new()
    } else {
        fixed.truncate(max_items);
        fixed.extend(extra.into_iter().map(str::to_string));
        fixed
    };
    blockers.truncate(max_items);
    (blockers, total)
}

struct CardGeometry {
    layer_of: BTreeMap<CardKey, i32>,
    pos_of: BTreeMap<CardKey, (f64, f64)>,
    lanes: Vec<ThreadLane>,
    raw_card_edges: Vec<(CardKey, CardKey)>,
    back_edges: BTreeSet<(CardKey, CardKey)>,
}

struct ScopeCardsSelection {
    primary_cards: BTreeSet<CardKey>,
    external_cards: BTreeSet<CardKey>,
    collapsed_externals: BTreeSet<CardKey>,
    all_cards: BTreeSet<CardKey>,
}

/// Collect active in-scope card keys (in `Thread` scope, include up to
/// `EXTERNAL_NEIGHBOR_COLLAPSE_THRESHOLD` 1-hop cross-thread neighbors as individual external
/// portal cards; above the threshold, collapse them into per-thread summary stub pills unless
/// `ws_opts.expand_external` is set).
fn collect_scope_cards(
    ws: &Workspace,
    scope: GraphScope<'_>,
    tg: &crate::workspace_ops::ThreadGraph,
    ws_opts: &WorkspaceViewOpts,
) -> ScopeCardsSelection {
    let mut primary_cards: BTreeSet<CardKey> = BTreeSet::new();
    let mut external_cards: BTreeSet<CardKey> = BTreeSet::new();

    match scope {
        GraphScope::Workspace => {
            workspace_lanes::collect_workspace_scope_cards(ws, tg, ws_opts, &mut primary_cards);
        }
        GraphScope::Thread(slug) => {
            if let Some(td) = ws.threads.get(slug) {
                for (cid, doc) in &td.claims {
                    if doc.is_active_work_card() {
                        primary_cards.insert(CardKey::new(slug, cid));
                    }
                }
                for cid in primary_cards
                    .iter()
                    .map(|k| k.card.clone())
                    .collect::<Vec<_>>()
                {
                    if let Some(doc) = td.claims.get(&cid) {
                        for raw_dep in &doc.frontmatter.deps {
                            let (dt, dc) = parse_card_ref(slug, raw_dep);
                            let dk = CardKey::new(dt, dc);
                            if dt != slug
                                && ws.card(dt, dc).is_some_and(ClaimDoc::is_active_work_card)
                            {
                                external_cards.insert(dk);
                            }
                        }
                    }
                }
                for (ot_slug, otd) in &ws.threads {
                    if ot_slug == slug {
                        continue;
                    }
                    for (ocid, odoc) in &otd.claims {
                        if !odoc.is_active_work_card() {
                            continue;
                        }
                        if odoc.frontmatter.deps.iter().any(|raw| {
                            let (dt, dc) = parse_card_ref(ot_slug, raw);
                            dt == slug && primary_cards.contains(&CardKey::new(dt, dc))
                        }) {
                            external_cards.insert(CardKey::new(ot_slug, ocid));
                        }
                    }
                }
            }
        }
    }

    let collapse_ext = matches!(scope, GraphScope::Thread(_))
        && !ws_opts.expand_external
        && external_cards.len() > EXTERNAL_NEIGHBOR_COLLAPSE_THRESHOLD;
    let (external_cards, collapsed_externals) = if collapse_ext {
        (BTreeSet::new(), external_cards)
    } else {
        (external_cards, BTreeSet::new())
    };
    let mut all_cards: BTreeSet<CardKey> = primary_cards.clone();
    all_cards.extend(external_cards.iter().cloned());
    ScopeCardsSelection {
        primary_cards,
        external_cards,
        collapsed_externals,
        all_cards,
    }
}

/// Phases 3-5: build directed card edges, compute cycle-safe Kahn topological order + longest-path
/// layers, and assign 2D canvas or per-thread swimlane coordinates with 3 barycenter sweeps.
fn assign_layers_and_positions(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    tg: &crate::workspace_ops::ThreadGraph,
    ws_opts: &WorkspaceViewOpts,
    all_cards: &BTreeSet<CardKey>,
    external_cards: &BTreeSet<CardKey>,
) -> CardGeometry {
    let mut preds: BTreeMap<CardKey, BTreeSet<CardKey>> = BTreeMap::new();
    let mut succs: BTreeMap<CardKey, BTreeSet<CardKey>> = BTreeMap::new();
    for k in all_cards {
        preds.entry(k.clone()).or_default();
        succs.entry(k.clone()).or_default();
    }
    let mut raw_card_edges: Vec<(CardKey, CardKey)> = Vec::new();
    for k in all_cards {
        if let Some(doc) = ws.card(&k.thread, &k.card) {
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(&k.thread, raw_dep);
                let u = CardKey::new(dt, dc);
                if all_cards.contains(&u)
                    && u != *k
                    && preds.entry(k.clone()).or_default().insert(u.clone())
                {
                    succs.entry(u.clone()).or_default().insert(k.clone());
                    raw_card_edges.push((u, k.clone()));
                }
            }
        }
    }

    let mut indeg: BTreeMap<CardKey, usize> = all_cards
        .iter()
        .map(|k| (k.clone(), preds[k].len()))
        .collect();
    let mut topo: Vec<CardKey> = Vec::with_capacity(all_cards.len());
    let mut placed: BTreeSet<CardKey> = BTreeSet::new();
    let mut back_edges: BTreeSet<(CardKey, CardKey)> = BTreeSet::new();

    let mut ready: BTreeSet<CardKey> = indeg
        .iter()
        .filter(|&(_, &d)| d == 0)
        .map(|(k, _)| k.clone())
        .collect();
    while topo.len() < all_cards.len() {
        let next_key = if let Some(k) = ready.pop_first() {
            k
        } else {
            let remaining: BTreeSet<CardKey> = all_cards
                .iter()
                .filter(|k| !placed.contains(*k))
                .cloned()
                .collect();
            let Some(break_key) = crate::dag::pick_source_scc_break_node(&remaining, |k| {
                succs
                    .get(k)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default()
            }) else {
                break;
            };
            for u in &preds[&break_key] {
                if !placed.contains(u) {
                    back_edges.insert((u.clone(), break_key.clone()));
                }
            }
            break_key
        };
        placed.insert(next_key.clone());
        topo.push(next_key.clone());
        for v in &succs[&next_key] {
            if let Some(d) = indeg.get_mut(v)
                && *d > 0
            {
                *d -= 1;
                if *d == 0 && !placed.contains(v) {
                    ready.insert(v.clone());
                }
            }
        }
    }

    let mut layer_of: BTreeMap<CardKey, i32> = BTreeMap::new();
    for k in &topo {
        let mut l = 0i32;
        for u in &preds[k] {
            if back_edges.contains(&(u.clone(), k.clone())) {
                continue;
            }
            if let Some(&ul) = layer_of.get(u) {
                l = l.max(ul + 1);
            }
        }
        layer_of.insert(k.clone(), l);
    }

    let max_layer = layer_of.values().copied().max().unwrap_or(0);
    let mut pos_of: BTreeMap<CardKey, (f64, f64)> = BTreeMap::new();
    let mut lanes: Vec<ThreadLane> = Vec::new();

    match scope {
        GraphScope::Thread(_) => {
            let mut cols: BTreeMap<i32, Vec<CardKey>> = BTreeMap::new();
            for k in all_cards {
                cols.entry(layer_of[k]).or_default().push(k.clone());
            }
            for vec in cols.values_mut() {
                vec.sort_by(|a, b| {
                    let ext_a = external_cards.contains(a);
                    let ext_b = external_cards.contains(b);
                    let ka = ws
                        .card(&a.thread, &a.card)
                        .map_or(1, |d| kind_sort_rank(d.frontmatter.kind));
                    let kb = ws
                        .card(&b.thread, &b.card)
                        .map_or(1, |d| kind_sort_rank(d.frontmatter.kind));
                    ext_a
                        .cmp(&ext_b)
                        .then_with(|| ka.cmp(&kb))
                        .then_with(|| a.cmp(b))
                });
            }
            barycenter_order(&mut cols, &preds, &succs, &back_edges, 3);

            let max_rows = cols.values().map(|v| v.len()).max().unwrap_or(1);
            let total_h = (max_rows as f64) * ROW_STEP;
            for (l, keys) in &cols {
                let col_h = (keys.len() as f64) * ROW_STEP;
                let y_offset = (total_h - col_h) * 0.5;
                let x = (*l as f64) * COL_STEP;
                for (row_idx, k) in keys.iter().enumerate() {
                    let y = y_offset + (row_idx as f64) * ROW_STEP;
                    pos_of.insert(k.clone(), (x, y));
                }
            }
        }
        GraphScope::Workspace => {
            let lctx = workspace_lanes::WorkspaceLaneLayoutCtx {
                ws,
                ws_eval,
                tg,
                ws_opts,
                all_cards,
                layer_of: &layer_of,
                preds: &preds,
                succs: &succs,
                back_edges: &back_edges,
                max_layer,
            };
            workspace_lanes::layout_workspace_lanes(&lctx, &mut pos_of, &mut lanes);
        }
    }

    CardGeometry {
        layer_of,
        pos_of,
        lanes,
        raw_card_edges,
        back_edges,
    }
}

struct CardRankingContext {
    frontier_map: BTreeMap<CardKey, (usize, String)>,
    signoff_map: BTreeMap<CardKey, usize>,
    eff_prio_map: BTreeMap<CardKey, CardPriority>,
    direct_uses: BTreeMap<CardKey, usize>,
}

/// Materialize card `GraphNode`s with precomputed $O(V + E)$ direct-use counts.
fn build_card_nodes(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    all_cards: &BTreeSet<CardKey>,
    external_cards: &BTreeSet<CardKey>,
    geom: &CardGeometry,
    ranks: &CardRankingContext,
) -> (Vec<GraphNode>, BTreeMap<String, usize>, usize) {
    let mut nodes: Vec<GraphNode> = Vec::new();
    let mut node_index: BTreeMap<String, usize> = BTreeMap::new();
    let mut blocker_count = 0usize;

    for k in all_cards {
        let Some(td) = ws.threads.get(&k.thread) else {
            continue;
        };
        let Some(doc) = td.claims.get(&k.card) else {
            continue;
        };
        let Some(st) = ws_eval.card(&k.thread, &k.card) else {
            continue;
        };
        let (x, y) = geom.pos_of.get(k).copied().unwrap_or((0.0, 0.0));
        let (w, h) = (CARD_W, CARD_H);
        let has_unchanged_ref_block = st.referee_current
            && !st.check_modified_since_referee
            && matches!(
                st.state,
                EpistemicState::RefereeGap
                    | EpistemicState::RefereeAbstain
                    | EpistemicState::Falsified
            );
        let (blockers, card_blocker_ct) = card_blockers_bounded(st, td.evidence.get(&k.card), 3);
        if card_blocker_ct > 0 && !external_cards.contains(k) {
            blocker_count += 1;
        }

        let direct_signoff_count = st.direct_human_signoff_count();
        let inherited_signoff_count = st.inherited_human_signoff_count();
        let needs_proof_work = doc.frontmatter.kind == CardKind::Claim
            && !st.has_direct_abstain_note_taint()
            && (st.needs_direct_cook_work()
                || st.state == EpistemicState::Cycle
                || st.statement_lock_broken
                || st.has_direct_broken_ref()
                || st.has_direct_corrupt_evidence());

        let (frontier_rank, frontier_action) = ranks
            .frontier_map
            .get(k)
            .map_or((None, None), |(r, a)| (Some(*r), Some(a.clone())));
        let signoff_rank = ranks.signoff_map.get(k).copied();

        let id = card_node_id(&k.thread, &k.card);
        let (is_todo, is_clean, is_signoff) = card_drawer_flags(st);
        let glyph = card_status_glyph(st);
        let direct_uses = ranks.direct_uses.get(k).copied().unwrap_or(0);
        let (foot_left, foot_right, foot_left_err, foot_right_tone) = card_slot_telemetry(
            td,
            doc,
            st,
            td.evidence.get(&k.card),
            direct_uses,
            card_blocker_ct,
        );
        node_index.insert(id.clone(), nodes.len());
        nodes.push(GraphNode {
            id,
            node_kind: "card".into(),
            thread: k.thread.clone(),
            slug: k.card.clone(),
            title: doc.frontmatter.title.clone(),
            card_kind: Some(doc.frontmatter.kind),
            state_label: st.label.clone(),
            tone: st.tone,
            short_hash: st.short_hash.clone(),
            href: format!("/t/{}/c/{}", k.thread, k.card),
            is_external: external_cards.contains(k),
            thread_settled: ws
                .threads
                .get(&k.thread)
                .is_some_and(|td| td.config.status == crate::model::ThreadStatus::Settled),
            statement_locked: st.statement_locked,
            statement_lock_broken: st.statement_lock_broken,
            check_modified_since_referee: st.check_modified_since_referee,
            has_unchanged_ref_block,
            is_suspect: false,
            needs_proof_work,
            is_todo,
            is_clean,
            is_signoff,
            frontier_rank,
            frontier_action,
            raw_priority: doc.frontmatter.priority,
            effective_priority: ranks
                .eff_prio_map
                .get(k)
                .copied()
                .unwrap_or(doc.frontmatter.priority),
            signoff_rank,
            direct_signoff_count,
            inherited_signoff_count,
            blockers,
            status_tone: glyph.tone.to_string(),
            quiet_code: glyph.quiet_code.to_string(),
            header_code: glyph.header_code.to_string(),
            human_verified: glyph.human_verified,
            foot_left,
            foot_left_err,
            foot_right,
            foot_right_tone: foot_right_tone.to_string(),
            source_id: None,
            excerpt_slug: None,
            source_citation: None,
            source_pages: None,
            source_blob: None,
            cite_count: direct_uses,
            layer: geom.layer_of.get(k).copied().unwrap_or(0),
            x,
            y,
            w,
            h,
        });
    }

    (nodes, node_index, blocker_count)
}

fn source_entry_blob_badge(s: &LibrarySource, sid: &str) -> String {
    if s.tex_dir.is_some() {
        "TeX".to_string()
    } else if s.effective_pdf_blob(sid).is_some() {
        "PDF".to_string()
    } else if s.transcript.is_some() {
        "TXT".to_string()
    } else {
        s.effective_kind().short_badge().to_string()
    }
}

struct RawSourceEdge {
    from_node_id: String,
    to_card: CardKey,
    severity: EdgeSeverity,
    is_suspect_source: bool,
}

struct SourceNodesOutput {
    source_count: usize,
    suspect_source_count: usize,
    source_edges: Vec<RawSourceEdge>,
}

struct SourceNodeClassification {
    title: String,
    state_label: String,
    tone: BadgeTone,
    severity: EdgeSeverity,
    href: String,
    blockers: Vec<String>,
    is_suspect: bool,
}

fn classify_spool_node(ws: &Workspace, mount: &str, item_id: &str) -> SourceNodeClassification {
    let href = format!("/library/@{mount}/{item_id}");
    let Some(m) = ws.spools.get_mount(mount) else {
        return SourceNodeClassification {
            title: format!("@{mount}/{item_id}"),
            state_label: "unmounted spool".into(),
            tone: BadgeTone::Error,
            severity: EdgeSeverity::Blocker,
            href: "/library/spools".into(),
            blockers: vec![format!("Spool `@{mount}` is not mounted in `spools.toml`")],
            is_suspect: false,
        };
    };
    let suspect = ws.spools.get_suspect(mount, item_id).is_some();
    let pin = ws.spools.get_pin(mount, item_id);
    let title = pin
        .map(|p| p.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("@{mount}/{item_id}"));
    let mut blockers = Vec::new();
    if suspect {
        blockers.push("Flagged as suspect: pauses downstream Frontier and Cook".into());
    }
    if pin.is_none() {
        blockers.push(format!("Unpinned spool reference `@{mount}/{item_id}`"));
    }
    let is_adopted = m.trust == crate::model::SpoolTrust::Adopted;
    if is_adopted {
        blockers.push("Adopted spool trust (adds adopted caveat)".into());
    }
    let (state_label, tone, severity) = if suspect {
        ("suspect".into(), BadgeTone::Error, EdgeSeverity::Blocker)
    } else if pin.is_none() {
        ("unpinned".into(), BadgeTone::Error, EdgeSeverity::Blocker)
    } else if is_adopted {
        ("adopted".into(), BadgeTone::Warning, EdgeSeverity::Warn)
    } else {
        ("trusted".into(), BadgeTone::Success, EdgeSeverity::Clean)
    };
    SourceNodeClassification {
        title,
        state_label,
        tone,
        severity,
        href,
        blockers,
        is_suspect: suspect,
    }
}

fn classify_source_node(
    ws: &Workspace,
    sid: &str,
    ex_opt: Option<&str>,
    raw_ref: &str,
    first_thread: &str,
) -> SourceNodeClassification {
    if let Some(ex) = ex_opt {
        if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
            let eff_status = ws.library.effective_excerpt_status(sid, ex);
            let has_erratum = ex_doc.frontmatter.has_erratum();
            let suspect = ex_doc.frontmatter.suspect || has_erratum;
            let src_caveat = ws
                .library
                .index
                .sources
                .get(sid)
                .is_some_and(|s| s.provenance.is_caveat_source());
            let has_pdf = ws
                .library
                .index
                .sources
                .get(sid)
                .is_some_and(|s| s.expects_pdf_blob());
            let target_lbl = if has_pdf { "PDF" } else { "source" };
            let mut blockers = Vec::new();
            if ex_doc.frontmatter.suspect {
                blockers.push("Flagged as suspect — pauses downstream Frontier/Cook".into());
            } else if let Some(note) = ex_doc.frontmatter.erratum_note() {
                let mut msg = format!("Confirmed erratum: {note}");
                if let Some(rep) = ex_doc.frontmatter.superseded_by_card() {
                    msg.push_str(&format!(" (rewire to {rep})"));
                }
                blockers.push(msg);
            }
            match eff_status {
                EffectiveExcerptStatus::UnreadableReceipt => {
                    blockers.push(format!(
                        "Unreadable verification receipt — re-verify against {target_lbl}"
                    ));
                }
                EffectiveExcerptStatus::ModifiedAfterVerify => {
                    blockers.push(format!(
                        "Modified after verification — re-verify against {target_lbl}"
                    ));
                }
                EffectiveExcerptStatus::MissingReceipt => {
                    blockers.push(format!(
                        "Marked verified without receipt — re-verify against {target_lbl}"
                    ));
                }
                EffectiveExcerptStatus::Draft | EffectiveExcerptStatus::OcrUnverified => {
                    blockers.push(format!(
                        "{} excerpt (verify against {target_lbl})",
                        eff_status.short_label()
                    ));
                }
                EffectiveExcerptStatus::Verified | EffectiveExcerptStatus::Missing => {}
            }
            if src_caveat {
                blockers.push("Caveat source provenance".into());
            }
            let (state_label, tone, severity) = if suspect {
                (
                    "suspect".to_string(),
                    BadgeTone::Error,
                    EdgeSeverity::Blocker,
                )
            } else {
                match eff_status {
                    EffectiveExcerptStatus::UnreadableReceipt => (
                        eff_status.short_label().to_string(),
                        BadgeTone::Error,
                        EdgeSeverity::Blocker,
                    ),
                    EffectiveExcerptStatus::ModifiedAfterVerify
                    | EffectiveExcerptStatus::MissingReceipt
                    | EffectiveExcerptStatus::Draft
                    | EffectiveExcerptStatus::OcrUnverified
                    | EffectiveExcerptStatus::Missing => (
                        eff_status.short_label().to_string(),
                        BadgeTone::Warning,
                        EdgeSeverity::Warn,
                    ),
                    EffectiveExcerptStatus::Verified if src_caveat => (
                        eff_status.short_label().to_string(),
                        BadgeTone::Warning,
                        EdgeSeverity::Warn,
                    ),
                    EffectiveExcerptStatus::Verified => (
                        eff_status.short_label().to_string(),
                        BadgeTone::Success,
                        EdgeSeverity::Clean,
                    ),
                }
            };
            return SourceNodeClassification {
                title: format!("{sid}: {}", ex_doc.frontmatter.title),
                state_label,
                tone,
                severity,
                href: format!("/library/{sid}/e/{ex}"),
                blockers,
                is_suspect: suspect,
            };
        }
        return SourceNodeClassification {
            title: raw_ref.to_string(),
            state_label: "missing excerpt".into(),
            tone: BadgeTone::Error,
            severity: EdgeSeverity::Blocker,
            href: "/library".into(),
            blockers: vec![format!("Missing library excerpt `{raw_ref}`")],
            is_suspect: false,
        };
    }

    if let Some(resolved) = ws.resolve_source(first_thread, sid) {
        let (tone, severity, blockers) = if resolved.provenance().is_tainted() {
            (
                BadgeTone::Warning,
                EdgeSeverity::Warn,
                vec![format!("{} source", resolved.provenance().label())],
            )
        } else {
            (BadgeTone::Muted, EdgeSeverity::Clean, vec![])
        };
        let href = match resolved {
            crate::workspace::ResolvedSource::ThreadLocal(_) => {
                format!("/t/{first_thread}/ledger")
            }
            crate::workspace::ResolvedSource::Library(_) => format!("/library/{sid}"),
        };
        return SourceNodeClassification {
            title: resolved.citation().to_string(),
            state_label: resolved.provenance().label().to_string(),
            tone,
            severity,
            href,
            blockers,
            is_suspect: false,
        };
    }

    SourceNodeClassification {
        title: raw_ref.to_string(),
        state_label: "undefined source".into(),
        tone: BadgeTone::Error,
        severity: EdgeSeverity::Blocker,
        href: "/library".into(),
        blockers: vec![format!("Undefined source `{raw_ref}`")],
        is_suspect: false,
    }
}

/// Collect cited sources and excerpts keyed by `(local_thread, canonical_ref)` to citing cards.
fn collect_source_citers(
    ws: &Workspace,
    all_cards: &BTreeSet<CardKey>,
) -> BTreeMap<(Option<String>, String), Vec<CardKey>> {
    let mut source_citers: BTreeMap<(Option<String>, String), Vec<CardKey>> = BTreeMap::new();
    for k in all_cards {
        let Some(doc) = ws.card(&k.thread, &k.card) else {
            continue;
        };
        let mut seen_card_refs = BTreeSet::new();
        for raw_ref in doc
            .frontmatter
            .deps
            .iter()
            .chain(doc.frontmatter.sources.iter())
        {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_ref) {
                let key = (None, format!("@{mount}/{item_id}"));
                if seen_card_refs.insert(key.clone()) {
                    let citers = source_citers.entry(key).or_default();
                    if !citers.contains(k) {
                        citers.push(k.clone());
                    }
                }
            }
        }
        for raw_ref in &doc.frontmatter.sources {
            if crate::identifiers::parse_spool_ref(raw_ref).is_some() {
                continue;
            }
            let (sid, ex_opt) = parse_source_ref(raw_ref);
            let canonical_ref = match ex_opt {
                Some(ex) => format!("{sid}#{ex}"),
                None => sid.to_string(),
            };
            let local_thread = if ex_opt.is_none()
                && matches!(
                    ws.resolve_source(&k.thread, sid),
                    Some(crate::workspace::ResolvedSource::ThreadLocal(_))
                ) {
                Some(k.thread.clone())
            } else {
                None
            };
            let key = (local_thread, canonical_ref);
            if !seen_card_refs.insert(key.clone()) {
                continue;
            }
            let citers = source_citers.entry(key).or_default();
            if !citers.contains(k) {
                citers.push(k.clone());
            }
        }
    }
    source_citers
}

fn spool_node_display_info(
    ws: &Workspace,
    mount: &str,
    id: &str,
    cls: &SourceNodeClassification,
) -> (CardStatusGlyph, Option<String>, String) {
    let pin = ws.spools.get_pin(mount, id);
    let g = match cls.tone {
        BadgeTone::Error => CardStatusGlyph {
            tone: "err",
            quiet_code: if cls.is_suspect { "SUSP" } else { "MISS" },
            header_code: if cls.is_suspect { "SUSP" } else { "MISS" },
            human_verified: false,
        },
        BadgeTone::Warning => CardStatusGlyph {
            tone: "warn",
            quiet_code: "ADOPT",
            header_code: "ADOPT",
            human_verified: false,
        },
        _ => CardStatusGlyph {
            tone: "ok",
            quiet_code: "",
            header_code: "SPOOL",
            human_verified: false,
        },
    };
    let pg = pin
        .map(|p| p.locator.clone())
        .filter(|l| !l.trim().is_empty() && l.trim() != cls.title.trim());
    (g, pg, cls.title.clone())
}

/// Place cited sources and excerpts into the left source column (`x = src_x`), centered near their
/// citing cards without vertical overlap.
fn append_source_nodes(
    ws: &Workspace,
    all_cards: &BTreeSet<CardKey>,
    pos_of: &BTreeMap<CardKey, (f64, f64)>,
    src_x: f64,
    nodes: &mut Vec<GraphNode>,
    node_index: &mut BTreeMap<String, usize>,
) -> SourceNodesOutput {
    let source_citers = collect_source_citers(ws, all_cards);

    let mut src_items: Vec<(Option<String>, String, f64, Vec<CardKey>)> = source_citers
        .into_iter()
        .map(|((local_thread, raw_ref), citers)| {
            let avg_y = if citers.is_empty() {
                0.0
            } else {
                let sum: f64 = citers
                    .iter()
                    .filter_map(|ck| pos_of.get(ck).map(|(_, y)| *y + CARD_H * 0.5))
                    .sum();
                sum / (citers.len() as f64) - SRC_H * 0.5
            };
            (local_thread, raw_ref, avg_y, citers)
        })
        .collect();
    src_items.sort_by(|a, b| {
        a.2.partial_cmp(&b.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut prev_bottom = f64::NEG_INFINITY;
    let mut source_edges: Vec<RawSourceEdge> = Vec::new();
    let source_count = src_items.len();
    let mut suspect_source_count = 0usize;

    for (local_thread, raw_ref, desired_y, citers) in src_items {
        let y = if desired_y < prev_bottom + 14.0 {
            prev_bottom + 14.0
        } else {
            desired_y
        };
        prev_bottom = y + SRC_H;

        let spool_parsed = crate::identifiers::parse_spool_ref(&raw_ref);
        let (sid, ex_opt) = if let Some((m, id)) = spool_parsed {
            (m, Some(id))
        } else {
            parse_source_ref(&raw_ref)
        };
        let first_thread = local_thread
            .as_deref()
            .or_else(|| citers.first().map(|c| c.thread.as_str()))
            .unwrap_or("");
        let cls = if let Some((m, id)) = spool_parsed {
            classify_spool_node(ws, m, id)
        } else {
            classify_source_node(ws, sid, ex_opt, &raw_ref, first_thread)
        };
        if cls.is_suspect {
            suspect_source_count += 1;
        }

        let nid = match local_thread.as_deref() {
            Some(lt) => source_node_id(&format!("{lt}/{raw_ref}")),
            None => source_node_id(&raw_ref),
        };
        let cite_count = citers.len();
        let (source_citation, source_blob) = if let Some((m, _)) = spool_parsed {
            let cit = ws
                .spools
                .get_mount(m)
                .map(|sm| {
                    if sm.pack_name.eq_ignore_ascii_case(m) {
                        format!("@{m}")
                    } else {
                        format!("@{m} ({})", sm.pack_name)
                    }
                })
                .unwrap_or_else(|| format!("@{m}"));
            (cit, Some("spool".to_string()))
        } else if ex_opt.is_some() {
            let src_entry = ws.library.index.sources.get(sid);
            let cit = src_entry
                .map(|s| s.citation.clone())
                .unwrap_or_else(|| sid.to_string());
            let blob = src_entry.map(|s| source_entry_blob_badge(s, sid));
            (cit, blob)
        } else {
            match ws.resolve_source(first_thread, sid) {
                Some(crate::workspace::ResolvedSource::ThreadLocal(ts)) => {
                    (ts.citation.clone(), None)
                }
                Some(crate::workspace::ResolvedSource::Library(s)) => {
                    (s.citation.clone(), Some(source_entry_blob_badge(s, sid)))
                }
                None => (sid.to_string(), None),
            }
        };
        let (src_glyph, source_pages, display_title) = if let Some((m, id)) = spool_parsed {
            spool_node_display_info(ws, m, id, &cls)
        } else if let Some(ex) = ex_opt {
            if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                let g = excerpt_status_glyph(&ws.library, sid, ex, ex_doc);
                let pg = ex_doc.frontmatter.display_locator();
                (g, pg, ex_doc.frontmatter.title.clone())
            } else {
                (
                    CardStatusGlyph {
                        tone: "err",
                        quiet_code: "MISS",
                        header_code: "MISS",
                        human_verified: false,
                    },
                    None,
                    cls.title.clone(),
                )
            }
        } else {
            let g = match cls.tone {
                BadgeTone::Error => CardStatusGlyph {
                    tone: "err",
                    quiet_code: "MISS",
                    header_code: "MISS",
                    human_verified: false,
                },
                BadgeTone::Warning => CardStatusGlyph {
                    tone: "warn",
                    quiet_code: "SRC",
                    header_code: "SRC",
                    human_verified: false,
                },
                _ => CardStatusGlyph {
                    tone: "ok",
                    quiet_code: "",
                    header_code: "OK",
                    human_verified: false,
                },
            };
            (g, None, cls.title.clone())
        };
        let src_foot_left = if cls.is_suspect {
            "blocks frontier".to_string()
        } else if let Some((m, _)) = spool_parsed {
            format!("@{m}")
        } else {
            sid.to_string()
        };
        let src_foot_right = if cite_count == 1 {
            "1 use".to_string()
        } else {
            format!("{cite_count} uses")
        };

        node_index.insert(nid.clone(), nodes.len());
        let stack_source_id = match local_thread.as_deref() {
            Some(lt) => format!("{lt}/{sid}"),
            None => sid.to_string(),
        };
        nodes.push(GraphNode {
            id: nid.clone(),
            node_kind: "source".into(),
            thread: local_thread.unwrap_or_default(),
            slug: raw_ref.clone(),
            title: display_title,
            card_kind: None,
            state_label: cls.state_label,
            tone: cls.tone,
            short_hash: "src".into(),
            href: cls.href,
            is_external: false,
            thread_settled: false,
            statement_locked: false,
            statement_lock_broken: false,
            check_modified_since_referee: false,
            has_unchanged_ref_block: false,
            is_suspect: cls.is_suspect,
            needs_proof_work: false,
            is_todo: false,
            is_clean: false,
            is_signoff: false,
            frontier_rank: None,
            frontier_action: None,
            raw_priority: CardPriority::Normal,
            effective_priority: CardPriority::Normal,
            signoff_rank: None,
            direct_signoff_count: 0,
            inherited_signoff_count: 0,
            blockers: cls.blockers,
            status_tone: src_glyph.tone.to_string(),
            quiet_code: src_glyph.quiet_code.to_string(),
            header_code: src_glyph.header_code.to_string(),
            human_verified: false,
            foot_left: src_foot_left,
            foot_left_err: cls.is_suspect || src_glyph.tone == "err",
            foot_right: src_foot_right,
            foot_right_tone: if cls.is_suspect || src_glyph.tone == "err" {
                "t-err".to_string()
            } else {
                "t-sub".to_string()
            },
            source_id: Some(stack_source_id),
            excerpt_slug: ex_opt.map(str::to_string),
            source_citation: Some(source_citation),
            source_pages,
            source_blob,
            cite_count,
            layer: -1,
            x: src_x,
            y,
            w: SRC_W,
            h: SRC_H,
        });

        for ck in citers {
            source_edges.push(RawSourceEdge {
                from_node_id: nid.clone(),
                to_card: ck,
                severity: cls.severity,
                is_suspect_source: cls.is_suspect,
            });
        }
    }

    SourceNodesOutput {
        source_count,
        suspect_source_count,
        source_edges,
    }
}

struct EdgesAndDependentsOutput {
    edges: Vec<GraphEdge>,
    card_edge_count: usize,
    dependent_cards: BTreeMap<String, usize>,
}

struct RawStubEdge {
    from_node_id: String,
    to_node_id: String,
    severity: EdgeSeverity,
}

fn severity_rank(s: EdgeSeverity) -> u8 {
    match s {
        EdgeSeverity::Blocker => 3,
        EdgeSeverity::Warn => 2,
        EdgeSeverity::Muted => 1,
        EdgeSeverity::Clean => 0,
    }
}

fn worst_severity(a: EdgeSeverity, b: EdgeSeverity) -> EdgeSeverity {
    if severity_rank(b) > severity_rank(a) {
        b
    } else {
        a
    }
}

struct ExternalStubColumnCtx<'a> {
    ws: &'a Workspace,
    ws_eval: &'a WorkspaceEvaluation,
    geom: &'a CardGeometry,
    is_upstream: bool,
    max_layer: i32,
}

fn place_external_stub_column(
    ctx: &ExternalStubColumnCtx<'_>,
    groups: BTreeMap<String, BTreeSet<String>>,
    links: &BTreeMap<String, BTreeSet<CardKey>>,
    nodes: &mut Vec<GraphNode>,
    node_index: &mut BTreeMap<String, usize>,
    stub_edges: &mut Vec<RawStubEdge>,
) {
    let x = if ctx.is_upstream {
        -COL_STEP
    } else {
        ((ctx.max_layer + 1) as f64) * COL_STEP
    };
    let layer = if ctx.is_upstream {
        -1
    } else {
        ctx.max_layer + 1
    };
    let mut items: Vec<(String, BTreeSet<String>, f64)> = groups
        .into_iter()
        .map(|(th, cids)| {
            let avg_y = links
                .get(&th)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let sum: f64 = s
                        .iter()
                        .filter_map(|pk| ctx.geom.pos_of.get(pk).map(|(_, y)| *y))
                        .sum();
                    sum / (s.len() as f64)
                })
                .unwrap_or(0.0);
            (th, cids, avg_y)
        })
        .collect();
    items.sort_by(|a, b| {
        a.2.partial_cmp(&b.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut prev_bottom = f64::NEG_INFINITY;
    for (other_th, cids, desired_y) in items {
        let y = if desired_y < prev_bottom + 24.0 {
            prev_bottom + 24.0
        } else {
            desired_y
        };
        prev_bottom = y + CARD_H;

        let count = cids.len();
        let mut sev = EdgeSeverity::Clean;
        let mut blocked_ct = 0usize;
        for cid in &cids {
            if let Some(st) = ctx.ws_eval.card(&other_th, cid) {
                sev = worst_severity(sev, card_severity(st));
                if st.is_blocked() {
                    blocked_ct += 1;
                }
            }
        }
        let (status_tone, tone, quiet_code, header_code) = match sev {
            EdgeSeverity::Blocker => ("err", BadgeTone::Error, "DEPS", "BLOCK"),
            EdgeSeverity::Warn => ("warn", BadgeTone::Warning, "DEPS", "OPEN"),
            EdgeSeverity::Clean => ("ok", BadgeTone::Success, "", "OK"),
            EdgeSeverity::Muted => ("mute", BadgeTone::Muted, "", "EXT"),
        };
        let settled = ctx
            .ws
            .threads
            .get(&other_th)
            .is_some_and(|td| td.config.status == ThreadStatus::Settled);
        let nid = if ctx.is_upstream {
            format!("ext-stub:up:{other_th}")
        } else {
            format!("ext-stub:down:{other_th}")
        };
        let dir_word = if ctx.is_upstream {
            "upstream"
        } else {
            "downstream"
        };
        let card_word = if count == 1 { "card" } else { "cards" };
        let foot_right = if blocked_ct > 0 {
            format!("{blocked_ct} blocked")
        } else {
            "open thread".to_string()
        };
        let foot_right_tone = if blocked_ct > 0 { "t-err" } else { "t-sub" };
        node_index.insert(nid.clone(), nodes.len());
        nodes.push(GraphNode {
            id: nid.clone(),
            node_kind: "ext_stub".into(),
            thread: other_th.clone(),
            slug: if ctx.is_upstream {
                format!("ext-up-{other_th}")
            } else {
                format!("ext-down-{other_th}")
            },
            title: format!("{count} {dir_word} {card_word} in {other_th}"),
            card_kind: None,
            state_label: format!("{count} {dir_word} {card_word}"),
            tone,
            short_hash: "ext".into(),
            href: format!("/t/{other_th}/graph"),
            is_external: true,
            thread_settled: settled,
            statement_locked: false,
            statement_lock_broken: false,
            check_modified_since_referee: false,
            has_unchanged_ref_block: false,
            is_suspect: false,
            needs_proof_work: false,
            is_todo: false,
            is_clean: sev == EdgeSeverity::Clean,
            is_signoff: false,
            frontier_rank: None,
            frontier_action: None,
            raw_priority: CardPriority::Normal,
            effective_priority: CardPriority::Normal,
            signoff_rank: None,
            direct_signoff_count: 0,
            inherited_signoff_count: 0,
            blockers: Vec::new(),
            status_tone: status_tone.to_string(),
            quiet_code: quiet_code.to_string(),
            header_code: header_code.to_string(),
            human_verified: false,
            foot_left: format!("{count} {card_word} collapsed"),
            foot_left_err: false,
            foot_right,
            foot_right_tone: foot_right_tone.to_string(),
            source_id: None,
            excerpt_slug: None,
            source_citation: None,
            source_pages: None,
            source_blob: None,
            cite_count: count,
            layer,
            x,
            y,
            w: CARD_W,
            h: CARD_H,
        });

        if let Some(linked_keys) = links.get(&other_th) {
            for pk in linked_keys {
                let pid = card_node_id(&pk.thread, &pk.card);
                if ctx.is_upstream {
                    stub_edges.push(RawStubEdge {
                        from_node_id: nid.clone(),
                        to_node_id: pid,
                        severity: sev,
                    });
                } else {
                    let p_sev = ctx
                        .ws_eval
                        .card(&pk.thread, &pk.card)
                        .map_or(EdgeSeverity::Muted, card_severity);
                    stub_edges.push(RawStubEdge {
                        from_node_id: pid,
                        to_node_id: nid.clone(),
                        severity: p_sev,
                    });
                }
            }
        }
    }
}

struct ExternalThreadStubsCtx<'a> {
    ws: &'a Workspace,
    ws_eval: &'a WorkspaceEvaluation,
    focus_thread: &'a str,
    primary_cards: &'a BTreeSet<CardKey>,
    collapsed_externals: &'a BTreeSet<CardKey>,
    geom: &'a CardGeometry,
}

/// Collapse large 1-hop cross-thread neighborhoods on `/t/<slug>/graph` into grouped per-thread
/// summary stub pills (one upstream stub on the left and/or one downstream stub on the right per
/// neighbor thread) with deduplicated cross-thread wires.
fn append_external_thread_stubs(
    ctx: &ExternalThreadStubsCtx<'_>,
    nodes: &mut Vec<GraphNode>,
    node_index: &mut BTreeMap<String, usize>,
) -> Vec<RawStubEdge> {
    let ws = ctx.ws;
    let ws_eval = ctx.ws_eval;
    let focus_thread = ctx.focus_thread;
    let primary_cards = ctx.primary_cards;
    let collapsed_externals = ctx.collapsed_externals;
    let geom = ctx.geom;
    if collapsed_externals.is_empty() {
        return Vec::new();
    }
    let mut up_cards: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut up_targets: BTreeMap<String, BTreeSet<CardKey>> = BTreeMap::new();
    for p in primary_cards {
        if let Some(doc) = ws.card(&p.thread, &p.card) {
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(&p.thread, raw_dep);
                let dk = CardKey::new(dt, dc);
                if dt != focus_thread && collapsed_externals.contains(&dk) {
                    up_cards
                        .entry(dt.to_string())
                        .or_default()
                        .insert(dc.to_string());
                    up_targets
                        .entry(dt.to_string())
                        .or_default()
                        .insert(p.clone());
                }
            }
        }
    }

    let mut down_cards: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut down_sources: BTreeMap<String, BTreeSet<CardKey>> = BTreeMap::new();
    for ek in collapsed_externals {
        if let Some(odoc) = ws.card(&ek.thread, &ek.card) {
            for raw_dep in &odoc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(&ek.thread, raw_dep);
                let pk = CardKey::new(dt, dc);
                if dt == focus_thread && primary_cards.contains(&pk) {
                    down_cards
                        .entry(ek.thread.clone())
                        .or_default()
                        .insert(ek.card.clone());
                    down_sources
                        .entry(ek.thread.clone())
                        .or_default()
                        .insert(pk);
                }
            }
        }
    }

    let max_layer = geom.layer_of.values().copied().max().unwrap_or(0);
    let mut stub_edges: Vec<RawStubEdge> = Vec::new();
    place_external_stub_column(
        &ExternalStubColumnCtx {
            ws,
            ws_eval,
            geom,
            is_upstream: true,
            max_layer,
        },
        up_cards,
        &up_targets,
        nodes,
        node_index,
        &mut stub_edges,
    );
    place_external_stub_column(
        &ExternalStubColumnCtx {
            ws,
            ws_eval,
            geom,
            is_upstream: false,
            max_layer,
        },
        down_cards,
        &down_sources,
        nodes,
        node_index,
        &mut stub_edges,
    );
    stub_edges
}

/// Build SVG edges and cycle-safe dense-bitset dependent card counts.
fn build_edges_and_dependents(
    ws_eval: &WorkspaceEvaluation,
    nodes: &[GraphNode],
    node_index: &BTreeMap<String, usize>,
    raw_card_edges: &[(CardKey, CardKey)],
    back_edges: &BTreeSet<(CardKey, CardKey)>,
    stub_edges: Vec<RawStubEdge>,
    source_edges: Vec<RawSourceEdge>,
) -> EdgesAndDependentsOutput {
    let n = nodes.len();
    let mut edges: Vec<GraphEdge> =
        Vec::with_capacity(raw_card_edges.len() + stub_edges.len() + source_edges.len());
    let mut fwd: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];

    for (u, v) in raw_card_edges {
        let uid = card_node_id(&u.thread, &u.card);
        let vid = card_node_id(&v.thread, &v.card);
        let (Some(&ui), Some(&vi)) = (node_index.get(&uid), node_index.get(&vid)) else {
            continue;
        };
        let u_is_cycle = ws_eval
            .card(&u.thread, &u.card)
            .is_some_and(|st| st.state == EpistemicState::Cycle);
        let v_is_cycle = ws_eval
            .card(&v.thread, &v.card)
            .is_some_and(|st| st.state == EpistemicState::Cycle);
        let is_cycle = back_edges.contains(&(u.clone(), v.clone())) || (u_is_cycle && v_is_cycle);
        let sev = if is_cycle {
            EdgeSeverity::Blocker
        } else {
            ws_eval
                .card(&u.thread, &u.card)
                .map_or(EdgeSeverity::Muted, card_severity)
        };
        let path_d = bezier_path(&nodes[ui], &nodes[vi], is_cycle);
        edges.push(GraphEdge {
            from: uid,
            to: vid,
            severity: sev,
            is_cross_thread: u.thread != v.thread,
            is_cycle,
            is_source: false,
            is_suspect_source: false,
            path_d,
        });
        fwd[ui].push(vi);
        indeg[vi] += 1;
    }

    for se in stub_edges {
        let (Some(&ui), Some(&vi)) = (
            node_index.get(&se.from_node_id),
            node_index.get(&se.to_node_id),
        ) else {
            continue;
        };
        let path_d = bezier_path(&nodes[ui], &nodes[vi], false);
        edges.push(GraphEdge {
            from: se.from_node_id,
            to: se.to_node_id,
            severity: se.severity,
            is_cross_thread: true,
            is_cycle: false,
            is_source: false,
            is_suspect_source: false,
            path_d,
        });
        fwd[ui].push(vi);
        indeg[vi] += 1;
    }

    let card_edge_count = edges.len();

    for raw in source_edges {
        let src_nid = raw.from_node_id;
        let vid = card_node_id(&raw.to_card.thread, &raw.to_card.card);
        let (Some(&ui), Some(&vi)) = (node_index.get(&src_nid), node_index.get(&vid)) else {
            continue;
        };
        let path_d = bezier_path(&nodes[ui], &nodes[vi], false);
        edges.push(GraphEdge {
            from: src_nid,
            to: vid,
            severity: raw.severity,
            is_cross_thread: false,
            is_cycle: false,
            is_source: true,
            is_suspect_source: raw.is_suspect_source,
            path_d,
        });
        fwd[ui].push(vi);
        indeg[vi] += 1;
    }

    let dependent_cards = dependents::compute_dependent_cards(nodes, &fwd, indeg);
    EdgesAndDependentsOutput {
        edges,
        card_edge_count,
        dependent_cards,
    }
}

#[cfg(test)]
pub fn build_dag_layout(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
) -> DagLayout {
    build_dag_layout_with_opts(ws, ws_eval, scope, &WorkspaceViewOpts::default())
}

pub fn build_dag_layout_with_opts(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    ws_opts: &WorkspaceViewOpts,
) -> DagLayout {
    let tg = crate::workspace_ops::compute_thread_graph(ws);
    let ScopeCardsSelection {
        primary_cards,
        external_cards,
        collapsed_externals,
        all_cards,
    } = collect_scope_cards(ws, scope, &tg, ws_opts);

    let thread_filter = match scope {
        GraphScope::Thread(slug) => Some(slug),
        GraphScope::Workspace => None,
    };
    let frontier = compute_next_frontier(ws, ws_eval, thread_filter);
    let mut frontier_map: BTreeMap<CardKey, (usize, String)> = BTreeMap::new();
    for (idx, item) in frontier.iter().enumerate() {
        frontier_map.insert(
            CardKey::new(&item.thread, &item.card),
            (idx + 1, item.suggested_action.clone()),
        );
    }
    let signoff = compute_signoff_queue(ws, ws_eval, thread_filter);
    let mut signoff_map: BTreeMap<CardKey, usize> = BTreeMap::new();
    for (idx, item) in signoff.iter().enumerate() {
        signoff_map.insert(CardKey::new(&item.thread, &item.card), idx + 1);
    }
    let ranks = CardRankingContext {
        frontier_map,
        signoff_map,
        eff_prio_map: compute_effective_priorities(ws),
        direct_uses: precompute_direct_uses(ws),
    };

    let geom = assign_layers_and_positions(
        ws,
        ws_eval,
        scope,
        &tg,
        ws_opts,
        &all_cards,
        &external_cards,
    );
    let (mut nodes, mut node_index, blocker_count) =
        build_card_nodes(ws, ws_eval, &all_cards, &external_cards, &geom, &ranks);
    let stub_edges = match scope {
        GraphScope::Thread(slug) => append_external_thread_stubs(
            &ExternalThreadStubsCtx {
                ws,
                ws_eval,
                focus_thread: slug,
                primary_cards: &primary_cards,
                collapsed_externals: &collapsed_externals,
                geom: &geom,
            },
            &mut nodes,
            &mut node_index,
        ),
        GraphScope::Workspace => Vec::new(),
    };
    let min_card_x = nodes.iter().map(|n| n.x).fold(0.0_f64, |acc, x| acc.min(x));
    let src_x = (min_card_x - SRC_W - 80.0).min(SRC_X);
    let SourceNodesOutput {
        source_count,
        suspect_source_count,
        source_edges,
    } = append_source_nodes(
        ws,
        &all_cards,
        &geom.pos_of,
        src_x,
        &mut nodes,
        &mut node_index,
    );
    let EdgesAndDependentsOutput {
        edges,
        card_edge_count,
        dependent_cards,
    } = build_edges_and_dependents(
        ws_eval,
        &nodes,
        &node_index,
        &geom.raw_card_edges,
        &geom.back_edges,
        stub_edges,
        source_edges,
    );

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for n in nodes
        .iter()
        .filter(|n| n.node_kind == "card" || n.node_kind == "ext_stub" || n.is_suspect)
    {
        min_x = min_x.min(n.x);
        min_y = min_y.min(n.y);
        max_x = max_x.max(n.x + n.w);
        max_y = max_y.max(n.y + n.h);
    }
    for lane in &geom.lanes {
        min_x = min_x.min(lane.x);
        min_y = min_y.min(lane.y);
        max_x = max_x.max(lane.x + lane.w);
        max_y = max_y.max(lane.y + lane.h);
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 640.0;
        max_y = 320.0;
    }

    DagLayout {
        card_count: primary_cards.len(),
        source_count,
        suspect_source_count,
        edge_count: card_edge_count,
        blocker_count,
        frontier_count: frontier.len(),
        signoff_count: signoff.len(),
        nodes,
        edges,
        lanes: geom.lanes,
        dependent_cards,
        min_x,
        min_y,
        max_x,
        max_y,
    }
}

/// 3-pass barycenter crossing reduction across layers (forward + backward sweeps).
fn barycenter_order(
    cols: &mut BTreeMap<i32, Vec<CardKey>>,
    preds: &BTreeMap<CardKey, BTreeSet<CardKey>>,
    succs: &BTreeMap<CardKey, BTreeSet<CardKey>>,
    back_edges: &BTreeSet<(CardKey, CardKey)>,
    passes: usize,
) {
    let layer_keys: Vec<i32> = cols.keys().copied().collect();
    if layer_keys.len() <= 1 {
        return;
    }
    let build_ranks = |c: &BTreeMap<i32, Vec<CardKey>>| -> BTreeMap<CardKey, f64> {
        let mut r = BTreeMap::new();
        for vec in c.values() {
            for (i, k) in vec.iter().enumerate() {
                r.insert(k.clone(), i as f64);
            }
        }
        r
    };
    let sort_layer = |vec: &mut Vec<CardKey>,
                      adj: &BTreeMap<CardKey, BTreeSet<CardKey>>,
                      ranks: &BTreeMap<CardKey, f64>,
                      is_forward: bool| {
        let mut scored: Vec<(f64, CardKey)> = vec
            .drain(..)
            .enumerate()
            .map(|(i, k)| {
                let mut sum = 0.0f64;
                let mut cnt = 0usize;
                if let Some(nbrs) = adj.get(&k) {
                    for nbr in nbrs {
                        let is_back = if is_forward {
                            back_edges.contains(&(nbr.clone(), k.clone()))
                        } else {
                            back_edges.contains(&(k.clone(), nbr.clone()))
                        };
                        if !is_back && let Some(&rk) = ranks.get(nbr) {
                            sum += rk;
                            cnt += 1;
                        }
                    }
                }
                let score = if cnt == 0 {
                    i as f64
                } else {
                    sum / (cnt as f64)
                };
                (score, k)
            })
            .collect();
        scored.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        vec.extend(scored.into_iter().map(|(_, k)| k));
    };

    for _ in 0..passes {
        let ranks = build_ranks(cols);
        for &l in layer_keys.iter().skip(1) {
            if let Some(vec) = cols.get_mut(&l) {
                sort_layer(vec, preds, &ranks, true);
            }
        }
        let ranks = build_ranks(cols);
        for &l in layer_keys.iter().rev().skip(1) {
            if let Some(vec) = cols.get_mut(&l) {
                sort_layer(vec, succs, &ranks, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merkle::evaluate_workspace;
    use crate::workspace::{create_card, create_thread, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn deterministic_layered_layout_handles_cross_thread_and_cycles_without_looping() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "graph-demo", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(
            dir.path(),
            "t2",
            "Thread Two",
            "Q2",
            VerificationMode::Hybrid,
        )
        .unwrap();

        create_card(dir.path(), "t1", "def-a", "Setup Def", CardKind::Definition).unwrap();
        create_card(dir.path(), "t1", "lem-b", "Lemma B", CardKind::Claim).unwrap();
        create_card(dir.path(), "t2", "thm-c", "Main Theorem", CardKind::Claim).unwrap();

        let b_p = dir.path().join("threads/t1/cards/lem-b.md");
        fs::write(
            &b_p,
            fs::read_to_string(&b_p)
                .unwrap()
                .replace("deps = []", "deps = [\"def-a\"]"),
        )
        .unwrap();
        let c_p = dir.path().join("threads/t2/cards/thm-c.md");
        fs::write(
            &c_p,
            fs::read_to_string(&c_p)
                .unwrap()
                .replace("deps = []", "deps = [\"t1/lem-b\"]"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let eval = evaluate_workspace(&ws);

        // Workspace scope: 2 thread swimlanes, strictly increasing layers 0 -> 1 -> 2
        let layout1 = build_dag_layout(&ws, &eval, GraphScope::Workspace);
        let layout2 = build_dag_layout(&ws, &eval, GraphScope::Workspace);
        assert_eq!(layout1.lanes.len(), 2);
        assert_eq!(layout1.card_count, 3);
        assert_eq!(layout1.edge_count, 2);

        let pos = |l: &DagLayout, id: &str| {
            let n = l.nodes.iter().find(|n| n.id == id).unwrap();
            (n.layer, n.x, n.y)
        };
        assert_eq!(pos(&layout1, "card:t1/def-a").0, 0);
        assert_eq!(pos(&layout1, "card:t1/lem-b").0, 1);
        assert_eq!(pos(&layout1, "card:t2/thm-c").0, 2);
        // Full determinism across repeated invocations
        assert_eq!(
            pos(&layout1, "card:t2/thm-c"),
            pos(&layout2, "card:t2/thm-c")
        );

        // Dependents of def-a include BOTH lem-b and cross-thread thm-c!
        assert_eq!(layout1.dependent_cards["card:t1/def-a"], 2);
        assert!(
            layout1
                .edges
                .iter()
                .any(|e| e.from == "card:t1/def-a" && e.to == "card:t1/lem-b")
        );

        // Cross-thread edge is flagged as cross-thread
        assert!(
            layout1
                .edges
                .iter()
                .any(|e| e.from == "card:t1/lem-b" && e.to == "card:t2/thm-c" && e.is_cross_thread)
        );

        // Thread scope on t1 still shows t2/thm-c as an external downstream portal card!
        let t1_layout = build_dag_layout(&ws, &eval, GraphScope::Thread("t1"));
        assert!(
            t1_layout
                .nodes
                .iter()
                .any(|n| n.id == "card:t2/thm-c" && n.is_external)
        );

        // Introduce a cycle: def-a -> thm-c -> lem-b -> def-a; layout terminates cleanly with cycle edge!
        let a_p = dir.path().join("threads/t1/cards/def-a.md");
        fs::write(
            &a_p,
            fs::read_to_string(&a_p)
                .unwrap()
                .replace("deps = []", "deps = [\"t2/thm-c\"]"),
        )
        .unwrap();
        let ws_cyc = Workspace::load(dir.path()).unwrap();
        let eval_cyc = evaluate_workspace(&ws_cyc);
        let cyc_layout = build_dag_layout(&ws_cyc, &eval_cyc, GraphScope::Workspace);
        assert!(
            cyc_layout
                .edges
                .iter()
                .any(|e| e.is_cycle && e.severity == EdgeSeverity::Blocker)
        );
    }

    #[test]
    fn card_slot_telemetry_reads_check_receipt_by_id() {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "chk-tel", "t1", VerificationMode::Hybrid).unwrap();
        let td_root = dir.path().join("threads/t1");
        fs::create_dir_all(td_root.join("checks")).unwrap();
        fs::write(td_root.join("checks/verify.py"), "assert True\n").unwrap();
        fs::write(
            td_root.join("cards/lem-a.md"),
            "+++\ntitle = \"Lemma A\"\n[[checks]]\nid = \"chk-1\"\nkind = \"falsification\"\npath = \"checks/verify.py\"\n+++\n\n## Statement\n$1=1$.\n\n## Proof\nDone.\n",
        )
        .unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let eval = evaluate_workspace(&ws);
        let st = &eval.threads["t1"].states["lem-a"];
        let td = &ws.threads["t1"];
        let doc = &td.claims["lem-a"];
        let file_hash = crate::merkle::sha256_file(&td_root.join("checks/verify.py")).unwrap();

        let mut ev = EvidenceFile::default();
        ev.checks.insert(
            "chk-1".to_string(),
            CheckReceipt {
                check_id: "chk-1".to_string(),
                kind: CheckKind::Falsification,
                claim_hash: st.merkle_hash.clone(),
                file_hash,
                passed: true,
                exit_code: 0,
                ran_at: chrono::Utc::now(),
                duration_ms: 5,
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        let (foot_left, _, left_err, _) = card_slot_telemetry(td, doc, st, Some(&ev), 0, 0);
        assert_eq!(foot_left, "1/1 chk");
        assert!(!left_err);

        ev.checks.get_mut("chk-1").unwrap().passed = false;
        let (foot_left_fail, _, left_err_fail, _) =
            card_slot_telemetry(td, doc, st, Some(&ev), 0, 1);
        assert_eq!(foot_left_fail, "0/1 chk");
        assert!(left_err_fail);
    }

    #[test]
    fn actionable_status_glyphs_and_wire_severity_cover_all_flag_causes() {
        let base_state = |state: EpistemicState, kind: CardKind, entries: Vec<TaintEntry>| {
            let taints = entries.iter().map(|e| e.message.clone()).collect();
            DerivedClaimState {
                merkle_hash: "abcdef1234567".into(),
                legacy_merkle_hash: None,
                extra_legacy_hashes: Vec::new(),
                short_hash: "abcdef1".into(),
                statement_hash: "1111111".into(),
                interface_hash: "2222222".into(),
                kind,
                state,
                label: String::new(),
                tone: BadgeTone::Warning,
                is_clean_green: false,
                taints,
                taint_entries: entries,
                diagnostics: vec![],
                referee_current: true,
                referee_stale: false,
                human_current: state == EpistemicState::HumanVerified,
                human_stale: false,
                referee_gap_waived: false,
                has_passed_falsification: false,
                has_passed_formal: state == EpistemicState::FormalProved,
                has_any_passed_check: false,
                has_cx_witness: false,
                has_failed_check: false,
                statement_locked: false,
                statement_lock_broken: false,
                check_modified_since_referee: false,
                current_check_file_hashes: None,
            }
        };

        let mk_entry =
            |category: TaintCategory, kind: TaintKind, msg: &str, direct: bool| TaintEntry {
                category,
                kind,
                message: msg.into(),
                direct,
                origin: (!direct).then(|| "t1/up".into()),
                excerpt_ref: None,
            };

        // 1. Direct unwaived gap on HumanVerified -> red GAP + Blocker wire (even if check modified!)
        let mut st_gap = base_state(
            EpistemicState::HumanVerified,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::Structural,
                TaintKind::OpenRefereeGap,
                "open referee gap on current hash",
                true,
            )],
        );
        st_gap.check_modified_since_referee = true;
        let g_gap = card_status_glyph(&st_gap);
        assert_eq!((g_gap.tone, g_gap.header_code), ("err", "GAP"));
        assert_eq!(card_severity(&st_gap), EdgeSeverity::Blocker);

        // 2. Direct broken ref on Definition -> red LINK + Blocker wire
        let st_link = base_state(
            EpistemicState::Definition,
            CardKind::Definition,
            vec![mk_entry(
                TaintCategory::Structural,
                TaintKind::BrokenReference,
                "undefined convention: foo",
                true,
            )],
        );
        let g_link = card_status_glyph(&st_link);
        assert_eq!((g_link.tone, g_link.header_code), ("err", "LINK"));
        assert_eq!(card_severity(&st_link), EdgeSeverity::Blocker);

        // 3. Direct missing Lean check in formal thread -> amber LEAN?
        let st_lean = base_state(
            EpistemicState::HumanVerified,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::Structural,
                TaintKind::MissingFormalCheck,
                "formal thread missing passing formal_proof check",
                true,
            )],
        );
        let g_lean = card_status_glyph(&st_lean);
        assert_eq!((g_lean.tone, g_lean.header_code), ("warn", "LEAN?"));
        assert_eq!(card_severity(&st_lean), EdgeSeverity::Warn);

        // 4. Inherited upstream structural -> amber DEPS
        let st_deps = base_state(
            EpistemicState::RefereedPass,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::Structural,
                TaintKind::UpstreamStatus,
                "upstream lem-a (stale)",
                false,
            )],
        );
        let g_deps = card_status_glyph(&st_deps);
        assert_eq!((g_deps.tone, g_deps.header_code), ("warn", "DEPS"));

        // 5. HumanSignoff on FormalProved, Definition, Example -> amber SRC? (never TAINT!)
        for (state, kind) in [
            (EpistemicState::FormalProved, CardKind::Claim),
            (EpistemicState::Definition, CardKind::Definition),
            (EpistemicState::Example, CardKind::Example),
        ] {
            let st_sgn = base_state(
                state,
                kind,
                vec![mk_entry(
                    TaintCategory::HumanSignoff,
                    TaintKind::UnverifiedExcerpt,
                    "draft excerpt: kott5#lem-1",
                    true,
                )],
            );
            let g_sgn = card_status_glyph(&st_sgn);
            assert_eq!((g_sgn.tone, g_sgn.header_code), ("warn", "SRC?"));
        }

        // 6. SuspectSource -> red SUSP + Blocker wire
        let st_susp = base_state(
            EpistemicState::Untested,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::SuspectSource,
                TaintKind::SuspectSource,
                "suspect source: kott5#lem-1",
                true,
            )],
        );
        let g_susp = card_status_glyph(&st_susp);
        assert_eq!((g_susp.tone, g_susp.header_code), ("err", "SUSP"));
        assert_eq!(card_severity(&st_susp), EdgeSeverity::Blocker);

        // 7. Direct & inherited Caveat -> amber SRC? + non-empty footer slot (1 cav / 1 inh)
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "cav-tel", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/lem-c.md"),
            "+++\ntitle = \"Lemma C\"\n+++\n\n## Statement\nOk.\n\n## Proof\nOk.\n",
        )
        .unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let td = &ws.threads["t1"];
        let doc = &td.claims["lem-c"];

        let st_cav_dir = base_state(
            EpistemicState::RefereedPass,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::Caveat,
                TaintKind::SourceCaveat,
                "abstract_only source: p1",
                true,
            )],
        );
        assert_eq!(card_status_glyph(&st_cav_dir).header_code, "SRC?");
        let (_, r_dir, _, t_dir) = card_slot_telemetry(td, doc, &st_cav_dir, None, 0, 0);
        assert_eq!((r_dir.as_str(), t_dir), ("1 caveat", "t-warn"));

        let st_cav_inh = base_state(
            EpistemicState::RefereedPass,
            CardKind::Claim,
            vec![mk_entry(
                TaintCategory::Caveat,
                TaintKind::SourceCaveat,
                "abstract_only source: p1",
                false,
            )],
        );
        assert_eq!(card_status_glyph(&st_cav_inh).header_code, "SRC?");
        let (_, r_inh, _, t_inh) = card_slot_telemetry(td, doc, &st_cav_inh, None, 0, 0);
        assert_eq!((r_inh.as_str(), t_inh), ("1 upstream", "t-sub"));
    }

    #[test]
    fn real_workspace_broken_proof_file_dead_dep_abstain_note_and_corrupt_excerpt_classify_cleanly()
    {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "typed-taint", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/paper.tex"),
            "\\begin{theorem}\\label{thm:ok}Ok.\\end{theorem}\n\\begin{proof}\\end{proof}\n",
        )
        .unwrap();
        // Definition with broken `#label` fragment (ProofFileError::MissingLabel, starts with "label ")
        fs::write(
            dir.path().join("threads/t1/cards/def-broken.md"),
            "+++\ntitle = \"Broken Def\"\nkind = \"definition\"\nproof_file = \"notes/paper.tex#thm:missing\"\n+++\n\n## Definition\nBroken label def.\n",
        )
        .unwrap();
        // Claim depending on a DEAD card
        fs::write(
            dir.path().join("threads/t1/cards/dead-a.md"),
            "+++\ntitle = \"Dead Route\"\nkind = \"dead_end\"\n+++\n\n## Approach\nTried.\n\n## Obstruction\nFailed.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/uses-dead.md"),
            "+++\ntitle = \"Uses Dead\"\ndeps = [\"dead-a\"]\n+++\n\n## Statement\nClaim.\n\n## Proof\nProof.\n",
        )
        .unwrap();
        // Claim with empty-note HumanVerified + RefereeAbstain (reached via pass -> verify -> second-opinion abstain)
        fs::write(
            dir.path().join("threads/t1/cards/abst-empty.md"),
            "+++\ntitle = \"Abstain Empty Note\"\n+++\n\n## Statement\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\nSince $n \\ge 1$, $n(n-1) \\ge 0$.\n",
        )
        .unwrap();
        // Excerpt with corrupt `.evidence/_excerpts/` JSON
        fs::write(
            dir.path().join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("library/excerpts/p1")).unwrap();
        fs::write(
            dir.path().join("library/excerpts/p1/thm1.md"),
            "+++\ntitle = \"Theorem 1\"\nstatus = \"verified\"\n+++\n\nStatement.\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join(".evidence/_excerpts/p1")).unwrap();
        fs::write(
            dir.path().join(".evidence/_excerpts/p1/thm1.json"),
            "{not valid json",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/cites-corrupt.md"),
            "+++\ntitle = \"Cites Corrupt\"\nsources = [\"p1#thm1\"]\n+++\n\n## Statement\nUses p1.\n\n## Proof\nBy p1.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(dir.path()).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let hash_abst = eval0.card("t1", "abst-empty").unwrap().merkle_hash.clone();
        let ev_abst = EvidenceFile {
            referee: Some(RefereeRecord {
                claim_hash: hash_abst.clone(),
                verdict: RefereeVerdict::Abstain,
                reviewer: "ref-2".into(),
                notes: "Cannot decide.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: BTreeMap::new(),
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
            human_signoff: Some(HumanSignoff {
                claim_hash: hash_abst,
                note: String::new(),
                signed_at: chrono::Utc::now(),
                signed_by: None,
                had_override_warnings: vec![],
                waived_referee_gap_hash: None,
                waived_referee_gap_hashes: Vec::new(),
            }),
            ..Default::default()
        };
        ws0.save_evidence("t1", "abst-empty", &ev_abst).unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let eval = evaluate_workspace(&ws);

        // 1. Definition with broken `#label`: direct broken ref, red LINK, Blocker wire, surfaces in Frontier!
        let st_def = eval.card("t1", "def-broken").unwrap();
        assert!(st_def.has_direct_broken_ref());
        assert_eq!(st_def.label, "Definition (broken ref)");
        let g_def = card_status_glyph(st_def);
        assert_eq!((g_def.tone, g_def.header_code), ("err", "LINK"));
        assert_eq!(card_severity(st_def), EdgeSeverity::Blocker);
        assert!(crate::frontier::check_card_cookable(&ws, &eval, "t1", "def-broken").is_err());
        let frontier = compute_next_frontier(&ws, &eval, Some("t1"));
        assert!(
            frontier
                .iter()
                .any(|f| f.card == "def-broken"
                    && f.reason == crate::frontier::FrontierReason::Broken),
            "broken `#label` Definition must surface on Frontier as Broken: {frontier:?}"
        );

        // 2. Claim depending on DEAD card: direct broken ref, red LINK, "broken ref" label
        let st_dead = eval.card("t1", "uses-dead").unwrap();
        assert!(st_dead.has_direct_broken_ref());
        let g_dead = card_status_glyph(st_dead);
        assert_eq!((g_dead.tone, g_dead.header_code), ("err", "LINK"));

        // 3. Empty-note HumanVerified + RefereeAbstain: ABST glyph, excluded from Frontier, included in Signoff!
        let st_abst = eval.card("t1", "abst-empty").unwrap();
        assert!(st_abst.has_direct_abstain_note_taint());
        assert_eq!(st_abst.label, "Verified (abstain note)");
        let g_abst = card_status_glyph(st_abst);
        assert_eq!((g_abst.tone, g_abst.header_code), ("warn", "ABST"));
        assert!(
            !frontier.iter().any(|f| f.card == "abst-empty"),
            "empty-note HumanVerified+Abstain must NOT enter agent Frontier"
        );
        let signoff = compute_signoff_queue(&ws, &eval, Some("t1"));
        assert!(
            signoff
                .iter()
                .any(|s| s.card == "abst-empty" && s.is_abstained),
            "empty-note HumanVerified+Abstain must appear in Sign-off queue: {signoff:?}"
        );

        // 4. Corrupt excerpt receipt: Board Layer -1 node + excerpt_status_glyph show error/invalid receipt, never "verified"
        let ex_doc = &ws.library.excerpts["p1"]["thm1"];
        let eg = excerpt_status_glyph(&ws.library, "p1", "thm1", ex_doc);
        assert_eq!((eg.tone, eg.header_code), ("err", "ERR"));
        let layout = build_dag_layout(&ws, &eval, GraphScope::Thread("t1"));
        let src_node = layout
            .nodes
            .iter()
            .find(|n| n.node_kind == "source" && n.source_id.as_deref() == Some("p1"))
            .expect("source node for p1#thm1");
        assert_eq!(src_node.state_label, "invalid receipt");
        assert_eq!(src_node.tone, BadgeTone::Error);
        assert!(
            src_node
                .blockers
                .iter()
                .any(|b| b.contains("Unreadable verification receipt")),
            "expected unreadable receipt blocker: {:?}",
            src_node.blockers
        );
    }

    #[test]
    fn graph_layout_excludes_dead_portals_normalizes_sources_handles_crossing_dag_and_modified_check()
     {
        // 1. Empty workspace layout produces finite bounds and zero nodes/edges
        let empty_dir = tempfile::tempdir().unwrap();
        crate::workspace::init_workspace(
            empty_dir.path(),
            "EmptyGraph",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        let ws_empty = Workspace::load(empty_dir.path()).unwrap();
        let eval_empty = evaluate_workspace(&ws_empty);
        let empty_layout = build_dag_layout(&ws_empty, &eval_empty, GraphScope::Workspace);
        assert!(empty_layout.nodes.is_empty());
        assert!(empty_layout.edges.is_empty());
        assert!(empty_layout.min_x.is_finite() && empty_layout.max_x.is_finite());
        assert!(empty_layout.min_y.is_finite() && empty_layout.max_y.is_finite());

        // 2. Multi-thread crossing DAG + Layer -1 source dedup + portal exclusions + modified check severity
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "GraphSuite",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        crate::workspace::create_thread(
            root,
            "t2",
            "T2",
            "Other thread",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();

        std::fs::write(
            root.join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        std::fs::write(
            root.join("library/excerpts/p1/e1.md"),
            "+++\ntitle = \"Thm 1\"\nstatus = \"draft\"\n+++\n\nStatement.\n",
        )
        .unwrap();

        std::fs::write(root.join("threads/t1/checks/ok.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        // t2 cross-thread cards: 1 active upstream, 1 active downstream, 1 dead upstream, 1 dead downstream, 1 parked upstream
        std::fs::write(
            root.join("threads/t2/cards/active-up.md"),
            "+++\ntitle = \"Active Up\"\nkind = \"definition\"\n+++\n\n## Definition\nD.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/dead-up.md"),
            "+++\ntitle = \"Dead Up\"\nkind = \"dead_end\"\n+++\n\n## Approach\nA.\n\n## Obstruction\nO.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/parked-up.md"),
            "+++\ntitle = \"Parked Up\"\nlifecycle = \"parked\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/active-down.md"),
            "+++\ntitle = \"Active Down\"\ndeps = [\"t1/v1\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/dead-down.md"),
            "+++\ntitle = \"Dead Down\"\nkind = \"dead_end\"\ndeps = [\"t1/v1\"]\n+++\n\n## Approach\nA.\n\n## Obstruction\nO.\n",
        )
        .unwrap();

        // t1 2-layer crossing DAG + whitespace-variant source citation + example + modified-check card
        std::fs::write(
            root.join("threads/t1/cards/u1.md"),
            "+++\ntitle = \"U1\"\ndeps = [\"t2/active-up\"]\nsources = [\"p1#e1\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/u2.md"),
            "+++\ntitle = \"U2\"\nkind = \"example\"\nsources = [\" p1 # e1 \"]\n+++\n\n## Example\nEx.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/v1.md"),
            "+++\ntitle = \"V1\"\ndeps = [\"u2\", \"u1\", \"t2/dead-up\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/v2.md"),
            "+++\ntitle = \"V2\"\ndeps = [\"u1\", \"u2\", \"t2/parked-up\"]\n\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\nrunner = \"sh\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_v2 = eval0.card("t1", "v2").unwrap().merkle_hash.clone();
        let old_h = crate::merkle::sha256_file(&root.join("threads/t1/checks/ok.sh")).unwrap();
        let mut rmap = BTreeMap::new();
        rmap.insert("c1".into(), old_h.clone());
        ws0.save_evidence(
            "t1",
            "v2",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "c1".into(),
                    CheckReceipt {
                        check_id: "c1".into(),
                        kind: CheckKind::Falsification,
                        claim_hash: h_v2.clone(),
                        file_hash: old_h,
                        passed: true,
                        exit_code: 0,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: String::new(),
                        lean_axioms: None,
                        lean_signature: None,
                        ran_at: chrono::Utc::now(),
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: None,
                        failure_kind: None,
                    },
                )]),
                referee: Some(RefereeRecord {
                    claim_hash: h_v2.clone(),
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "ok".into(),
                    recorded_at: chrono::Utc::now(),
                    check_file_hashes: rmap,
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
                human_signoff: Some(HumanSignoff {
                    claim_hash: h_v2,
                    note: "signed".into(),
                    signed_at: chrono::Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        // Modify check script to trigger check_modified_since_referee
        std::fs::write(
            root.join("threads/t1/checks/ok.sh"),
            "#!/bin/sh\n# mod\nexit 0\n",
        )
        .unwrap();
        // Also make a clean standalone modified-check card without parked dep so is_clean_green == true
        std::fs::write(
            root.join("threads/t1/cards/clean-mod.md"),
            "+++\ntitle = \"Clean Mod\"\n\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\nrunner = \"sh\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let h_cm = eval1.card("t1", "clean-mod").unwrap().merkle_hash.clone();
        let mut rmap2 = BTreeMap::new();
        rmap2.insert("c1".into(), "stale_hash".into());
        ws1.save_evidence(
            "t1",
            "clean-mod",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    claim_hash: h_cm.clone(),
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "ok".into(),
                    recorded_at: chrono::Utc::now(),
                    check_file_hashes: rmap2,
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
                human_signoff: Some(HumanSignoff {
                    claim_hash: h_cm,
                    note: "signed".into(),
                    signed_at: chrono::Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        // Modified-check HumanVerified card emits EdgeSeverity::Warn, is not clean green / ready, and needs_proof_work == true
        let st_cm = eval.card("t1", "clean-mod").unwrap();
        assert!(!st_cm.is_clean_green && !st_cm.is_ready() && st_cm.check_modified_since_referee);
        assert_eq!(card_severity(st_cm), EdgeSeverity::Warn);

        let layout = build_dag_layout(&ws, &eval, GraphScope::Thread("t1"));
        let card_slugs: BTreeSet<String> = layout
            .nodes
            .iter()
            .filter(|n| n.node_kind == "card")
            .map(|n| format!("{}/{}", n.thread, n.slug))
            .collect();
        assert!(card_slugs.contains("t2/active-up"));
        assert!(card_slugs.contains("t2/active-down"));
        assert!(
            !card_slugs.contains("t2/dead-up"),
            "DeadEnd upstream portal must be excluded: {card_slugs:?}"
        );
        assert!(
            !card_slugs.contains("t2/dead-down"),
            "DeadEnd downstream portal must be excluded: {card_slugs:?}"
        );
        assert!(
            !card_slugs.contains("t2/parked-up"),
            "Parked upstream portal must be excluded: {card_slugs:?}"
        );

        let cm_node = layout
            .nodes
            .iter()
            .find(|n| n.slug == "clean-mod")
            .expect("clean-mod node");
        assert!(
            cm_node.needs_proof_work,
            "modified check card must have needs_proof_work = true"
        );

        // Layer -1 source dedup: `"p1#e1"` and `" p1 # e1 "` collapse to 1 source node with cite_count == 2
        let src_nodes: Vec<&GraphNode> = layout
            .nodes
            .iter()
            .filter(|n| n.node_kind == "source")
            .collect();
        assert_eq!(
            src_nodes.len(),
            1,
            "whitespace-variant source refs must collapse to 1 node: {src_nodes:?}"
        );
        assert_eq!(src_nodes[0].cite_count, 2);

        // Verify all node coordinates are finite and pairwise non-overlapping
        for (i, a) in layout.nodes.iter().enumerate() {
            assert!(a.x.is_finite() && a.y.is_finite() && a.w > 0.0 && a.h > 0.0);
            for b in &layout.nodes[i + 1..] {
                let overlap_x = a.x < b.x + b.w && b.x < a.x + a.w;
                let overlap_y = a.y < b.y + b.h && b.y < a.y + a.h;
                assert!(
                    !(overlap_x && overlap_y),
                    "overlapping layout nodes {} and {}",
                    a.id,
                    b.id
                );
            }
        }
    }

    #[test]
    fn card_blockers_deduplicates_and_matches_across_edge_cases() {
        let base = || DerivedClaimState {
            merkle_hash: "h".into(),
            legacy_merkle_hash: None,
            extra_legacy_hashes: Vec::new(),
            short_hash: "h".into(),
            statement_hash: "s".into(),
            interface_hash: "i".into(),
            kind: CardKind::Claim,
            state: EpistemicState::Untested,
            label: "Untested".into(),
            tone: BadgeTone::Muted,
            is_clean_green: false,
            taints: vec![],
            taint_entries: vec![],
            diagnostics: vec![],
            referee_current: false,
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

        // 1. Formal claim with modified check since referee: deduplicates FormalCheckModified taint.
        let mut st1 = base();
        st1.check_modified_since_referee = true;
        st1.taint_entries.push(TaintEntry {
            kind: TaintKind::FormalCheckModified,
            category: TaintCategory::Structural,
            direct: true,
            origin: None,
            excerpt_ref: None,
            message: "formal check added or modified since last referee pass".into(),
        });
        assert_eq!(card_blockers(&st1, None).len(), 1);

        // 2. Non-formal claim with modified check since referee (no taint entry): 1 blocker.
        let mut st2 = base();
        st2.check_modified_since_referee = true;
        assert_eq!(card_blockers(&st2, None).len(), 1);

        // 3. Cycle with DependencyCycle taint: deduplicates to 1 blocker.
        let mut st3 = base();
        st3.state = EpistemicState::Cycle;
        st3.taint_entries.push(TaintEntry {
            kind: TaintKind::DependencyCycle,
            category: TaintCategory::Structural,
            direct: true,
            origin: None,
            excerpt_ref: None,
            message: "dependency cycle".into(),
        });
        assert_eq!(card_blockers(&st3, None).len(), 1);

        // 4. Direct/inherited Structural + SuspectSource taints without direct state flags.
        let mut st4 = base();
        st4.taint_entries.push(TaintEntry {
            kind: TaintKind::SuspectSource,
            category: TaintCategory::SuspectSource,
            direct: true,
            origin: None,
            excerpt_ref: Some(("p1".into(), "e1".into())),
            message: "suspect source p1#e1".into(),
        });
        st4.taint_entries.push(TaintEntry {
            kind: TaintKind::BrokenReference,
            category: TaintCategory::Structural,
            direct: false,
            origin: Some("t1/up".into()),
            excerpt_ref: None,
            message: "missing dep `ghost`".into(),
        });
        assert_eq!(card_blockers(&st4, None).len(), 2);

        // 5. Failed Sanity check + RefereeGap (with OpenRefereeGap taint): 2 distinct blockers.
        let mut st5 = base();
        st5.has_failed_check = true;
        st5.state = EpistemicState::RefereeGap;
        st5.taint_entries.push(TaintEntry {
            kind: TaintKind::OpenRefereeGap,
            category: TaintCategory::Structural,
            direct: true,
            origin: None,
            excerpt_ref: None,
            message: "open referee gap".into(),
        });
        assert_eq!(card_blockers(&st5, None).len(), 2);
    }

    #[test]
    fn thread_local_sources_shadow_library_and_stay_distinct_across_threads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_thread(root, "t2", "Thread 2", "", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Card 1", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t2", "c2", "Card 2", CardKind::Claim).unwrap();

        // Register a library source `shared_paper` AND distinct thread-local `sources.toml` entries
        // under the same key in `t1` (shadowing library) and `t2` (distinct local source `local_only`).
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("shared_paper"),
                citation: "Library Shared Paper (2024)",
                kind: SourceKind::Book,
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
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.shared_paper]\ncitation = \"T1 Local Override (2020)\"\nprovenance = \"local_pdf\"\n\n[sources.local_only]\ncitation = \"T1 Local Only\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/sources.toml"),
            "[sources.local_only]\ncitation = \"T2 Local Only\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Card 1\"\nkind = \"claim\"\nsources = [\"shared_paper\", \"shared_paper\", \"local_only\"]\n+++\n\n## Statement\n\nSee [[shared_paper]].\n\n## Proof\n\nDone.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/c2.md"),
            "+++\ntitle = \"Card 2\"\nkind = \"claim\"\nsources = [\"shared_paper\", \"local_only\"]\n+++\n\n## Statement\n\nSee [[shared_paper]].\n\n## Proof\n\nDone.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        // Precedence matches merkle.rs across resolve_source, markdown wikilinks, and context.
        assert_eq!(
            ws.resolve_source("t1", "shared_paper").unwrap().citation(),
            "T1 Local Override (2020)"
        );
        assert_eq!(
            ws.resolve_source("t2", "shared_paper").unwrap().citation(),
            "Library Shared Paper (2024)"
        );
        let t1_html =
            crate::markdown::render_markdown_in_workspace("See [[shared_paper]].", &ws, "t1");
        assert!(
            t1_html.contains("/t/t1/ledger") && t1_html.contains("T1 Local Override (2020)"),
            "expected t1 wikilink to follow thread-local override, got: {t1_html}"
        );
        let t1_ctx = crate::workspace_ops::render_thread_context(&ws, "t1", Some("c1")).unwrap();
        assert!(t1_ctx.contains("T1 Local Override (2020)"));
        assert!(!t1_ctx.contains("Library Shared Paper (2024)"));

        // Global board builds distinct source nodes for t1/shared_paper, library shared_paper,
        // t1/local_only, and t2/local_only, and deduplicates c1's duplicate `shared_paper` entry.
        let eval = crate::merkle::evaluate_workspace(&ws);
        let layout = build_dag_layout(&ws, &eval, GraphScope::Workspace);
        let src_nodes: Vec<&GraphNode> = layout
            .nodes
            .iter()
            .filter(|n| n.node_kind == "source")
            .collect();
        assert_eq!(src_nodes.len(), 4, "nodes: {src_nodes:#?}");
        let titles: Vec<&str> = src_nodes.iter().map(|n| n.title.as_str()).collect();
        assert!(titles.contains(&"T1 Local Override (2020)"));
        assert!(titles.contains(&"Library Shared Paper (2024)"));
        assert!(titles.contains(&"T1 Local Only"));
        assert!(titles.contains(&"T2 Local Only"));
        // c1 cited `shared_paper` twice, so it must still produce only 1 edge to t1/shared_paper.
        let t1_shared_edges = layout
            .edges
            .iter()
            .filter(|e| {
                e.is_source
                    && e.to == card_node_id("t1", "c1")
                    && e.from == source_node_id("t1/shared_paper")
            })
            .count();
        assert_eq!(t1_shared_edges, 1);
    }

    #[test]
    fn scc_cycle_breaking_preserves_acyclic_downstream_layer_and_edge_styling() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        // Cycle {b, c} feeds acyclic downstream consumer `a` (alphabetically before `b`, `c`).
        crate::workspace::create_card(root, "t1", "a", "Downstream A", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "b", "Cycle B", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "c", "Cycle C", CardKind::Claim).unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "b",
            crate::workspace::CardLinkField::Deps,
            "c",
            true,
        )
        .unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "c",
            crate::workspace::CardLinkField::Deps,
            "b",
            true,
        )
        .unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "a",
            crate::workspace::CardLinkField::Deps,
            "b",
            true,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = crate::merkle::evaluate_workspace(&ws);
        let layout = build_dag_layout(&ws, &eval, GraphScope::Thread("t1"));
        let layer = |slug: &str| layout.nodes.iter().find(|n| n.slug == slug).unwrap().layer;
        assert!(
            layer("a") > layer("b"),
            "acyclic downstream `a` must sit after cycle node `b` (layers: a={}, b={}, c={})",
            layer("a"),
            layer("b"),
            layer("c")
        );
        let b_to_a = layout
            .edges
            .iter()
            .find(|e| e.from == card_node_id("t1", "b") && e.to == card_node_id("t1", "a"))
            .expect("edge b -> a must exist");
        assert!(
            !b_to_a.is_cycle,
            "edge leaving cycle `{}` -> acyclic `{}` must not be marked is_cycle",
            b_to_a.from, b_to_a.to
        );
    }

    #[test]
    fn large_workspace_auto_collapses_lanes_and_single_thread_collapses_external_stubs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "scale-board", "hub", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_thread(root, "ext1", "Ext 1", "", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_thread(root, "ext2", "Ext 2", "", VerificationMode::Informal)
            .unwrap();

        // 16 external cards in ext1/ext2 (> EXTERNAL_NEIGHBOR_COLLAPSE_THRESHOLD = 12) feeding `hub/h0`.
        let mut hub_deps = Vec::new();
        for i in 0..10usize {
            let slug = format!("e1_{i:02}");
            std::fs::write(
                root.join(format!("threads/ext1/cards/{slug}.md")),
                format!("+++\ntitle = \"E1 {i}\"\n+++\n\n## Statement\nS.\n"),
            )
            .unwrap();
            hub_deps.push(format!("\"ext1/{slug}\""));
        }
        for i in 0..6usize {
            let slug = format!("e2_{i:02}");
            std::fs::write(
                root.join(format!("threads/ext2/cards/{slug}.md")),
                format!("+++\ntitle = \"E2 {i}\"\n+++\n\n## Statement\nS.\n"),
            )
            .unwrap();
            hub_deps.push(format!("\"ext2/{slug}\""));
        }
        std::fs::write(
            root.join("threads/hub/cards/h0.md"),
            format!(
                "+++\ntitle = \"Hub\"\ndeps = [{}]\n+++\n\n## Statement\nH.\n",
                hub_deps.join(", ")
            ),
        )
        .unwrap();
        // Add 245 more cards in `ext2` so total active workspace cards = 262 > 250.
        for i in 6..251usize {
            std::fs::write(
                root.join(format!("threads/ext2/cards/e2_{i:03}.md")),
                format!("+++\ntitle = \"E2 {i}\"\n+++\n\n## Statement\nS.\n"),
            )
            .unwrap();
        }

        let ws = Workspace::load(root).unwrap();
        let eval = crate::merkle::evaluate_workspace(&ws);

        // 1. `/graph` defaults to thread-summary mode above 250 active cards (0 card nodes, 3 collapsed lanes).
        let ws_layout = build_dag_layout(&ws, &eval, GraphScope::Workspace);
        assert_eq!(ws_layout.lanes.len(), 3);
        assert!(
            ws_layout
                .lanes
                .iter()
                .all(|l| l.collapsed && l.default_collapsed)
        );
        assert_eq!(ws_layout.card_count, 0);

        // Clicking one thread (`?expand=hub`) expands only that lane; `?expand=all` expands all.
        let mut one_opts = WorkspaceViewOpts::default();
        one_opts.expand_threads.insert("hub".into());
        let one_layout = build_dag_layout_with_opts(&ws, &eval, GraphScope::Workspace, &one_opts);
        assert_eq!(one_layout.card_count, 1);

        let all_opts = WorkspaceViewOpts {
            expand_all: true,
            ..Default::default()
        };
        let all_layout = build_dag_layout_with_opts(&ws, &eval, GraphScope::Workspace, &all_opts);
        assert_eq!(all_layout.card_count, 262);

        // 2. `/t/hub/graph` collapses 16 external neighbors into 2 per-thread `ext_stub` pills.
        let hub_layout = build_dag_layout(&ws, &eval, GraphScope::Thread("hub"));
        let stubs: Vec<&GraphNode> = hub_layout
            .nodes
            .iter()
            .filter(|n| n.node_kind == "ext_stub")
            .collect();
        assert_eq!(
            stubs.len(),
            2,
            "expected 2 grouped thread stubs: {stubs:#?}"
        );
        assert_eq!(hub_layout.card_count, 1);
        assert_eq!(hub_layout.edge_count, 2);

        // Explicit `expand_external` expands all 16 individual external portals.
        let ext_opts = WorkspaceViewOpts {
            expand_external: true,
            ..Default::default()
        };
        let hub_exp = build_dag_layout_with_opts(&ws, &eval, GraphScope::Thread("hub"), &ext_opts);
        assert_eq!(hub_exp.nodes.iter().filter(|n| n.is_external).count(), 16);
    }
}
