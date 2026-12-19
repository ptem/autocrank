use crate::library::parse_source_ref;
use crate::merkle::{CardKey, WorkspaceEvaluation, parse_card_ref};
use crate::model::*;
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

// ---------- Deterministic Bottom-Up Frontier Queue (`autocrank next`) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontierReason {
    /// Failed check, falsified verdict, cycle, missing upstream dep, or broken statement lock.
    Broken,
    /// Unblocked active claim with an open blind-referee GAP.
    RefereeGap,
    /// Unblocked active claim staled by an edit or upstream change.
    Stale,
    /// Unblocked active claim with passing checks awaiting a blind referee pass.
    NeedsReferee,
    /// Unblocked active claim with no checks or referee pass yet.
    Untested,
}

impl FrontierReason {
    pub fn label(self) -> &'static str {
        match self {
            FrontierReason::Broken => "broken",
            FrontierReason::RefereeGap => "referee_gap",
            FrontierReason::Stale => "stale",
            FrontierReason::NeedsReferee => "needs_referee",
            FrontierReason::Untested => "untested",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontierItem {
    pub thread: String,
    pub card: String,
    pub title: String,
    pub kind: CardKind,
    /// Effective steering priority (`high` inherits upward from active downstream dependents;
    /// `low` stays direct so a `normal` dependent does not erase explicit `low`).
    #[serde(default)]
    pub priority: crate::model::CardPriority,
    pub reason: FrontierReason,
    pub state: EpistemicState,
    pub label: String,
    pub short_hash: String,
    /// Number of unique active downstream cards that transitively depend on this card
    /// (in-cone count when scoped by `--for <card>`, workspace-wide otherwise).
    pub unblocks_count: usize,
    pub detail: String,
    pub suggested_action: String,
}

/// Collect the upstream dependency cone of `target` (inclusive of `target`), cycle-safe and
/// cross-thread aware. Returns an empty cone when `target` itself is inactive or a `dead_end`,
/// and stops traversal at inactive (`parked`/`superseded`/`abandoned`) or `dead_end` cards so
/// broken active dependents are surfaced without surfacing parked or pruned subtrees.
pub fn collect_upstream_cone(ws: &Workspace, target: &CardKey) -> BTreeSet<CardKey> {
    let mut cone = BTreeSet::new();
    let Some(target_doc) = ws.card(&target.thread, &target.card) else {
        return cone;
    };
    if target_doc.frontmatter.lifecycle != Lifecycle::Active
        || target_doc.frontmatter.kind == CardKind::DeadEnd
    {
        return cone;
    }
    let mut q = VecDeque::new();
    if cone.insert(target.clone()) {
        q.push_back(target.clone());
    }
    while let Some(cur) = q.pop_front() {
        let Some(doc) = ws.card(&cur.thread, &cur.card) else {
            continue;
        };
        if cur != *target
            && (doc.frontmatter.lifecycle != Lifecycle::Active
                || doc.frontmatter.kind == CardKind::DeadEnd)
        {
            continue;
        }
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&cur.thread, raw_dep);
            let dk = CardKey::new(dt, dc);
            if cone.insert(dk.clone()) {
                q.push_back(dk);
            }
        }
    }
    cone
}

/// Count `(direct_citers, total_affected_cards)` across direct citers and their transitive
/// downstream `deps` cone for a Library source `source_id`, plus whether any affected card
/// currently holds check, referee, or human sign-off receipts that would stale on a `citation`
/// change. Includes inactive (`parked`/`superseded`/`abandoned`) citers because `compute_hash`
/// still hashes upstream `deps` regardless of lifecycle.
fn blast_radius_for_direct(
    ws: &Workspace,
    rev_all: &BTreeMap<CardKey, Vec<CardKey>>,
    direct: &BTreeSet<CardKey>,
) -> (usize, usize, bool) {
    let mut all = direct.clone();
    all.extend(collect_downstream_cards(rev_all, direct.iter().cloned()));
    let has_receipts = all.iter().any(|k| {
        ws.threads
            .get(&k.thread)
            .and_then(|td| td.evidence.get(&k.card))
            .is_some_and(|ev| {
                !ev.checks.is_empty() || ev.referee.is_some() || ev.human_signoff.is_some()
            })
    });
    (direct.len(), all.len(), has_receipts)
}

/// Precompute `(direct_citers, total_downstream_affected, any_has_receipts)` for every cited
/// source in one single $O(V + E)$ reverse-adjacency pass (instead of rebuilding `rev_all` per source).
pub fn precompute_source_blast_radii(ws: &Workspace) -> BTreeMap<String, (usize, usize, bool)> {
    let mut rev_all: BTreeMap<CardKey, Vec<CardKey>> = BTreeMap::new();
    let mut direct_by_src: BTreeMap<String, BTreeSet<CardKey>> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.kind == CardKind::DeadEnd {
                continue;
            }
            let me = CardKey::new(t_slug, c_id);
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw_dep);
                rev_all
                    .entry(CardKey::new(dt, dc))
                    .or_default()
                    .push(me.clone());
            }
            for raw in &doc.frontmatter.sources {
                let (sid, _) = parse_source_ref(raw);
                direct_by_src
                    .entry(sid.to_string())
                    .or_default()
                    .insert(me.clone());
            }
        }
    }
    direct_by_src
        .into_iter()
        .map(|(sid, direct)| (sid, blast_radius_for_direct(ws, &rev_all, &direct)))
        .collect()
}

pub fn source_citation_blast_radius(ws: &Workspace, source_id: &str) -> (usize, usize, bool) {
    precompute_source_blast_radii(ws)
        .remove(source_id)
        .unwrap_or((0, 0, false))
}

/// Build workspace-wide reverse dependency adjacency map (`upstream -> [active non-dead-end downstream cards]`).
pub fn build_reverse_adjacency(ws: &Workspace) -> BTreeMap<CardKey, Vec<CardKey>> {
    let mut rev_adj: BTreeMap<CardKey, Vec<CardKey>> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active
                || doc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let me = CardKey::new(t_slug, c_id);
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw_dep);
                rev_adj
                    .entry(CardKey::new(dt, dc))
                    .or_default()
                    .push(me.clone());
            }
        }
    }
    rev_adj
}

/// Collect every unique active downstream card transitively reachable from `seeds` via `rev_adj`
/// (excluding the seeds themselves unless reachable via a cycle).
pub fn collect_downstream_cards(
    rev_adj: &BTreeMap<CardKey, Vec<CardKey>>,
    seeds: impl IntoIterator<Item = CardKey>,
) -> BTreeSet<CardKey> {
    let mut seen = BTreeSet::new();
    let mut q = VecDeque::new();
    for start in seeds {
        if let Some(nbrs) = rev_adj.get(&start) {
            for n in nbrs {
                if seen.insert(n.clone()) {
                    q.push_back(n.clone());
                }
            }
        }
    }
    while let Some(cur) = q.pop_front() {
        if let Some(nbrs) = rev_adj.get(&cur) {
            for n in nbrs {
                if seen.insert(n.clone()) {
                    q.push_back(n.clone());
                }
            }
        }
    }
    seen
}

/// Compute the deterministic bottom-up actionable frontier across the workspace (or a single thread).
/// Priority: Broken > Unblocked RefereeGap > Unblocked Stale > Unblocked NeedsReferee > Unblocked Untested.
/// Ties break by effective priority (`High` inherits upward from active dependents; `Low` stays direct),
/// then transitive downstream `unblocks_count` descending, then `(thread, card)` ascending.
pub fn compute_next_frontier(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
) -> Vec<FrontierItem> {
    compute_next_frontier_for(ws, eval, thread_filter, None)
}

/// Compute effective priority (`High` inherits upward from active `Claim` dependents; `Low` stays
/// direct) for a single card given a prebuilt reverse adjacency map and optional cone filter.
fn effective_priority_with_rev(
    ws: &Workspace,
    rev_adj: &BTreeMap<CardKey, Vec<CardKey>>,
    cone: Option<&BTreeSet<CardKey>>,
    key: &CardKey,
    own: crate::model::CardPriority,
) -> crate::model::CardPriority {
    if own == crate::model::CardPriority::High {
        return crate::model::CardPriority::High;
    }
    let ds = collect_downstream_cards(rev_adj, [key.clone()]);
    let inherited_high = ds.iter().any(|dk| {
        if let Some(c) = cone
            && !c.contains(dk)
        {
            return false;
        }
        ws.card(&dk.thread, &dk.card).is_some_and(|d| {
            d.frontmatter.lifecycle == Lifecycle::Active
                && d.frontmatter.kind == CardKind::Claim
                && d.frontmatter.priority == crate::model::CardPriority::High
        })
    });
    if inherited_high {
        crate::model::CardPriority::High
    } else {
        own
    }
}

/// Workspace-wide effective priority map for every active non-`DeadEnd` card (`High` inherits
/// upward across threads from active downstream `Claim` dependents; `Low` stays direct).
pub fn compute_effective_priorities(
    ws: &Workspace,
    cone: Option<&BTreeSet<CardKey>>,
) -> BTreeMap<CardKey, crate::model::CardPriority> {
    let rev_adj = build_reverse_adjacency(ws);
    let mut out = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active
                || doc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let key = CardKey::new(t_slug, c_id);
            let eff =
                effective_priority_with_rev(ws, &rev_adj, cone, &key, doc.frontmatter.priority);
            out.insert(key, eff);
        }
    }
    out
}

/// Helper: is an upstream card (and its own ancestors) ready so downstream claims are unblocked?
fn is_upstream_tree_ready(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    key: &CardKey,
    memo: &mut BTreeMap<CardKey, bool>,
    visiting: &mut BTreeSet<CardKey>,
) -> bool {
    if let Some(&res) = memo.get(key) {
        return res;
    }
    if !visiting.insert(key.clone()) {
        return false;
    }
    let Some(td) = ws.threads.get(&key.thread) else {
        visiting.remove(key);
        return false;
    };
    let Some(doc) = td.claims.get(&key.card) else {
        visiting.remove(key);
        return false;
    };
    if doc.frontmatter.lifecycle != Lifecycle::Active {
        visiting.remove(key);
        memo.insert(key.clone(), false);
        return false;
    }
    let Some(st) = eval.card(&key.thread, &key.card) else {
        visiting.remove(key);
        return false;
    };

    let self_ok = st.is_ready();

    let deps_ok = self_ok
        && doc.frontmatter.deps.iter().all(|raw| {
            let (dt, dc) = parse_card_ref(&key.thread, raw);
            is_upstream_tree_ready(ws, eval, &CardKey::new(dt, dc), memo, visiting)
        });

    visiting.remove(key);
    memo.insert(key.clone(), deps_ok);
    deps_ok
}

/// Cone-aware variant of `compute_next_frontier`. When `target` is `Some`, restricts the frontier
/// to `collect_upstream_cone(ws, target)` across threads (ignoring `thread_filter` so cross-thread
/// upstream blockers are never hidden) and ranks ties by in-cone downstream count.
pub fn compute_next_frontier_for(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    target: Option<&CardKey>,
) -> Vec<FrontierItem> {
    // 1. Build reverse adjacency across the whole workspace for downstream counts and High inheritance.
    let rev_adj = build_reverse_adjacency(ws);
    let cone: Option<BTreeSet<CardKey>> = target.map(|t| collect_upstream_cone(ws, t));

    let mut ready_memo = BTreeMap::new();
    let mut items = Vec::new();

    for (t_slug, td) in &ws.threads {
        if cone.is_none() {
            if let Some(tf) = thread_filter {
                if t_slug != tf {
                    continue;
                }
            } else if td.config.status == ThreadStatus::Parked {
                // Default workspace-wide frontier skips parked threads unless explicitly queried.
                continue;
            }
        }
        let settled_default_skip =
            cone.is_none() && thread_filter.is_none() && td.config.status == ThreadStatus::Settled;
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active
                || doc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let key = CardKey::new(t_slug, c_id);
            if let Some(ref c) = cone
                && !c.contains(&key)
            {
                continue;
            }
            let Some(st) = eval.card(t_slug, c_id) else {
                continue;
            };
            // Compute downstream cone lazily ONLY when an item is actually emitted (avoiding
            // wasted full-DAG BFS traversals on definitions and skipped settled foundation cards).
            let make_item = |reason: FrontierReason, detail: String, suggested_action: String| {
                let ds = collect_downstream_cards(&rev_adj, [key.clone()]);
                let unblocks_count = match cone {
                    Some(ref c) => ds.iter().filter(|k| c.contains(*k)).count(),
                    None => ds.len(),
                };
                let priority = if doc.frontmatter.priority == crate::model::CardPriority::High
                    || ds.iter().any(|dk| {
                        cone.as_ref().is_none_or(|c| c.contains(dk))
                            && ws.card(&dk.thread, &dk.card).is_some_and(|d| {
                                d.frontmatter.lifecycle == Lifecycle::Active
                                    && d.frontmatter.kind == CardKind::Claim
                                    && d.frontmatter.priority == crate::model::CardPriority::High
                            })
                    }) {
                    crate::model::CardPriority::High
                } else {
                    doc.frontmatter.priority
                };
                FrontierItem {
                    thread: t_slug.clone(),
                    card: c_id.clone(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind,
                    priority,
                    reason,
                    state: st.state,
                    label: st.label.clone(),
                    short_hash: st.short_hash.clone(),
                    unblocks_count,
                    detail,
                    suggested_action,
                }
            };

            // Check broken conditions first (apply to ALL CardKinds including Definition & Example)
            let missing_dep = doc.frontmatter.deps.iter().find_map(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let exists = ws
                    .threads
                    .get(dt)
                    .is_some_and(|t| t.claims.contains_key(dc));
                if exists {
                    None
                } else {
                    Some(CardKey::new(dt, dc).display_for(t_slug))
                }
            });
            let dead_dep = doc.frontmatter.deps.iter().find_map(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let is_dead = ws
                    .card(dt, dc)
                    .is_some_and(|d| d.frontmatter.kind == CardKind::DeadEnd);
                if is_dead {
                    Some(CardKey::new(dt, dc).display_for(t_slug))
                } else {
                    None
                }
            });
            let inactive_dep = doc.frontmatter.deps.iter().find_map(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                ws.card(dt, dc).and_then(|d| {
                    (d.frontmatter.kind != CardKind::DeadEnd
                        && d.frontmatter.lifecycle != Lifecycle::Active)
                        .then(|| {
                            (
                                CardKey::new(dt, dc).display_for(t_slug),
                                d.frontmatter.lifecycle,
                            )
                        })
                })
            });

            if st.statement_lock_broken {
                items.push(make_item(
                    FrontierReason::Broken,
                    "statement edited while locked".into(),
                    format!(
                        "revert statement edit or run `autocrank lock-statement {t_slug} {c_id} --unlock`"
                    ),
                ));
                continue;
            }
            if st.state == EpistemicState::Cycle {
                items.push(make_item(
                    FrontierReason::Broken,
                    "circular dependency in `deps`".into(),
                    "break the cycle in card frontmatter `deps`".into(),
                ));
                continue;
            }
            if st.state == EpistemicState::Falsified || st.has_failed_check {
                items.push(make_item(
                    FrontierReason::Broken,
                    "failed check or falsified referee verdict".into(),
                    format!(
                        "inspect failure (`autocrank context {t_slug} {c_id}`) and fix or park"
                    ),
                ));
                continue;
            }
            if let Some(mdep) = missing_dep {
                items.push(make_item(
                    FrontierReason::Broken,
                    format!("missing upstream dependency `{mdep}`"),
                    format!("create `{mdep}` or fix `deps` on `{t_slug}/{c_id}`"),
                ));
                continue;
            }
            if let Some(ddep) = dead_dep {
                items.push(make_item(
                    FrontierReason::Broken,
                    format!("depends on DEAD card `{ddep}`"),
                    format!("replace or remove `{ddep}` from `deps` on `{t_slug}/{c_id}`"),
                ));
                continue;
            }
            if let Some((idep, ilc)) = inactive_dep {
                items.push(make_item(
                    FrontierReason::Broken,
                    format!("depends on {ilc} card `{idep}`"),
                    format!("re-activate `{idep}` or unlink it from `deps` on `{t_slug}/{c_id}`"),
                ));
                continue;
            }
            // Check direct broken references or corrupt evidence on ALL CardKinds (including DEF/EX)
            // so a broken Definition or Example never deadlocks downstream claims out of `next`.
            if let Some(direct_broken) = st.taint_entries.iter().find(|t| {
                t.is_direct_broken_ref()
                    || (t.direct
                        && t.category == TaintCategory::Structural
                        && t.kind == TaintKind::CorruptEvidence)
            }) {
                items.push(make_item(
                    FrontierReason::Broken,
                    direct_broken.message.clone(),
                    format!("resolve `{}` on `{t_slug}/{c_id}`", direct_broken.message),
                ));
                continue;
            }

            // Definitions and Examples do not require proof or referee work once structurally healthy.
            if doc.frontmatter.kind != CardKind::Claim {
                continue;
            }

            // Default workspace-wide frontier skips non-broken claims in settled threads unless
            // explicitly targeted with `--thread` or `--for`.
            if settled_default_skip {
                continue;
            }

            // Active suspect SRC excerpt pauses this claim and its downstream cone from Frontier/Swarm
            // until a human resolves or clears `suspect` in Sign-off.
            if st.has_suspect_taint() {
                continue;
            }

            // Already passed/verified claims need agent work ONLY if they carry a direct agent-actionable
            // structural taint (never `AbstainSignoffNoteRequired`, which belongs in human Sign-off).
            if matches!(
                st.state,
                EpistemicState::RefereedPass
                    | EpistemicState::FormalProved
                    | EpistemicState::HumanVerified
            ) {
                if let Some(direct_struct) = st.taint_entries.iter().find(|t| {
                    t.category == TaintCategory::Structural
                        && t.direct
                        && t.kind != TaintKind::AbstainSignoffNoteRequired
                }) {
                    let reason = match direct_struct.kind {
                        TaintKind::BrokenProofFile
                        | TaintKind::BrokenReference
                        | TaintKind::DeadDep
                        | TaintKind::CorruptEvidence
                        | TaintKind::DuplicateCheckId => FrontierReason::Broken,
                        TaintKind::OpenRefereeGap => FrontierReason::RefereeGap,
                        _ => FrontierReason::Stale,
                    };
                    items.push(make_item(
                        reason,
                        direct_struct.message.clone(),
                        format!(
                            "resolve `{}` on `{t_slug}/{c_id}` and re-verify",
                            direct_struct.message
                        ),
                    ));
                } else if st.check_modified_since_referee && !st.has_direct_abstain_note_taint() {
                    items.push(make_item(
                        FrontierReason::Stale,
                        "bound check script modified since last referee pass".into(),
                        format!("re-run checks and blind referee on `{t_slug}/{c_id}`"),
                    ));
                }
                continue;
            }

            // Bottom-up rule: only include open claims whose upstream dependencies are ALL ready.
            let unblocked = doc.frontmatter.deps.iter().all(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let mut visiting = BTreeSet::new();
                is_upstream_tree_ready(
                    ws,
                    eval,
                    &CardKey::new(dt, dc),
                    &mut ready_memo,
                    &mut visiting,
                )
            });
            if !unblocked {
                continue;
            }

            let (reason, detail, suggested_action) = match st.state {
                EpistemicState::RefereeGap => {
                    let ref_rec = td.evidence.get(c_id).and_then(|e| e.referee.as_ref());
                    let detail = match ref_rec {
                        Some(r) if r.is_precheck() => r
                            .lead_finding(110)
                            .map(|l| format!("pre-check blocked: {l}"))
                            .unwrap_or_else(|| "pre-check blocked".into()),
                        Some(r) => r
                            .lead_finding(110)
                            .map(|l| format!("referee gap: {l}"))
                            .unwrap_or_else(|| "open blind-referee gap".into()),
                        None => "open blind-referee gap".into(),
                    };
                    (
                        FrontierReason::RefereeGap,
                        detail,
                        format!(
                            "expand proof, split helper lemma, or pin verified #excerpt in `{t_slug}/{c_id}`, then re-run checks & blind referee"
                        ),
                    )
                }
                EpistemicState::Stale => (
                    FrontierReason::Stale,
                    "evidence staled by edit or upstream change".into(),
                    format!("re-run `autocrank run-check {t_slug} {c_id}` and blind referee"),
                ),
                EpistemicState::NeedsReferee => (
                    FrontierReason::NeedsReferee,
                    "checks passed; awaiting blind referee".into(),
                    format!("run `autocrank prompt referee {t_slug} {c_id}` with a blind reviewer"),
                ),
                EpistemicState::Untested => (
                    FrontierReason::Untested,
                    "unblocked leaf with no checks or referee pass yet".into(),
                    format!("add/run check (`autocrank run-check {t_slug} {c_id}`) and proof"),
                ),
                _ => continue,
            };

            items.push(make_item(reason, detail, suggested_action));
        }
    }

    items.sort_by(|a, b| {
        a.reason
            .cmp(&b.reason)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| b.unblocks_count.cmp(&a.unblocks_count))
            .then_with(|| a.thread.cmp(&b.thread))
            .then_with(|| a.card.cmp(&b.card))
    });
    items
}

/// Single eligibility predicate used identically by `SwarmManager::start_wave`,
/// `/api/swarm/preflight`, Board modal checklists, and `BoardNodeMeta`.
/// Returns `Ok(())` when `thread/card` is an active Claim card with direct work an automated
/// cook + blind-referee pass can resolve (including non-frontier claims with open upstream deps).
pub fn check_card_cookable(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread: &str,
    card: &str,
) -> Result<(), String> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| format!("Thread `{thread}` not found"))?;
    match td.config.status {
        ThreadStatus::Settled => {
            return Err(format!(
                "Thread `{thread}` is settled; reopen it (`autocrank thread reopen {thread}`) before cooking"
            ));
        }
        ThreadStatus::Parked => {
            return Err(format!(
                "Thread `{thread}` is parked; unpark it (`autocrank thread unpark {thread}`) before cooking"
            ));
        }
        ThreadStatus::Active => {}
    }
    let doc = td
        .claims
        .get(card)
        .ok_or_else(|| format!("Card `{thread}/{card}` not found"))?;
    let st = eval
        .card(thread, card)
        .ok_or_else(|| format!("Card `{thread}/{card}` not found in evaluation"))?;
    if doc.frontmatter.lifecycle != Lifecycle::Active {
        return Err(format!(
            "Card `{thread}/{card}` is inactive ({:?}); only active Claim cards can be cooked",
            doc.frontmatter.lifecycle
        ));
    }
    if doc.frontmatter.kind != CardKind::Claim {
        return Err(format!(
            "Card `{thread}/{card}` is a {} card; only Claim cards can be cooked",
            doc.frontmatter.kind
        ));
    }
    if ws
        .threads
        .get(thread)
        .is_some_and(|td| td.invalid_evidence.contains_key(card))
    {
        return Err(format!(
            "Card `{thread}/{card}` has a corrupt `.evidence/` receipt; repair or inspect it before cooking"
        ));
    }
    if st.statement_lock_broken {
        return Err(format!(
            "Card `{thread}/{card}` has a broken statement lock; revert or unlock before cooking"
        ));
    }
    if st.state == EpistemicState::Cycle {
        return Err(format!(
            "Card `{thread}/{card}` is in a dependency cycle; break the cycle in `deps` first"
        ));
    }
    if let Some(mdep) = doc.frontmatter.deps.iter().find_map(|raw| {
        let (dt, dc) = parse_card_ref(thread, raw);
        ws.card(dt, dc)
            .is_none()
            .then(|| CardKey::new(dt, dc).display_for(thread))
    }) {
        return Err(format!(
            "Card `{thread}/{card}` has missing upstream dependency `{mdep}`"
        ));
    }
    if let Some(ddep) = doc.frontmatter.deps.iter().find_map(|raw| {
        let (dt, dc) = parse_card_ref(thread, raw);
        ws.card(dt, dc)
            .is_some_and(|d| d.frontmatter.kind == CardKind::DeadEnd)
            .then(|| CardKey::new(dt, dc).display_for(thread))
    }) {
        return Err(format!(
            "Card `{thread}/{card}` depends on DEAD card `{ddep}`; unlink or revive it before cooking"
        ));
    }
    if st.has_direct_broken_ref() {
        return Err(format!(
            "Card `{thread}/{card}` has a broken proof_file, convention, source, or check reference; resolve it before cooking"
        ));
    }
    if st.has_suspect_taint() {
        return Err(format!(
            "Card `{thread}/{card}` is paused on a suspect source excerpt; resolve in Sign-off first"
        ));
    }
    if st.state == EpistemicState::RefereeAbstain || st.has_direct_abstain_note_taint() {
        return Err(format!(
            "Card `{thread}/{card}` is paused on RefereeAbstain; resolve in human review first"
        ));
    }
    if !st.needs_direct_cook_work() {
        return Err(format!(
            "Card `{thread}/{card}` is already refereed ({})",
            st.label
        ));
    }
    Ok(())
}

/// Workspace-wide, card-only transitive ancestor map derived directly from raw `doc.frontmatter.deps`
/// across ALL cards regardless of `lifecycle` (matching `compute_hash` so an inactive intermediate
/// card cannot bypass same-wave ancestor/descendant rejection).
/// Keys and values are canonical `"thread/card"` strings.
pub fn compute_card_ancestors(ws: &Workspace) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let start = CardKey::new(t_slug, c_id);
            let mut visited: BTreeSet<CardKey> = BTreeSet::new();
            let mut stack: Vec<CardKey> = vec![start.clone()];
            visited.insert(start.clone());
            let mut ancs: BTreeSet<String> = BTreeSet::new();
            while let Some(cur) = stack.pop() {
                let Some(doc) = ws.card(&cur.thread, &cur.card) else {
                    continue;
                };
                for raw in &doc.frontmatter.deps {
                    let (dt, dc) = parse_card_ref(&cur.thread, raw);
                    let dk = CardKey::new(dt, dc);
                    if ws.card(dt, dc).is_some() && visited.insert(dk.clone()) {
                        ancs.insert(dk.to_string());
                        stack.push(dk);
                    }
                }
            }
            out.insert(start.to_string(), ancs.into_iter().collect());
        }
    }
    out
}

fn is_card_directly_unsettled(st: &DerivedClaimState) -> bool {
    !matches!(
        st.state,
        EpistemicState::RefereedPass
            | EpistemicState::FormalProved
            | EpistemicState::HumanVerified
            | EpistemicState::Definition
            | EpistemicState::Example
    ) || st.statement_lock_broken
        || st.has_failed_check
        || st.taint_entries.iter().any(|t| {
            t.direct
                && matches!(
                    t.category,
                    TaintCategory::Structural | TaintCategory::SuspectSource
                )
        })
}

/// Compute the sorted display names of unsettled upstream ancestor cards (relative to `thread`)
/// that keep `thread/card` from turning clean green even if its own checks and blind referee pass.
pub fn compute_open_upstream_deps(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread: &str,
    card: &str,
) -> Vec<String> {
    let start = CardKey::new(thread, card);
    let mut visited: BTreeSet<CardKey> = BTreeSet::new();
    visited.insert(start.clone());
    let mut stack: Vec<CardKey> = vec![start];
    let mut blockers: BTreeSet<String> = BTreeSet::new();

    while let Some(cur) = stack.pop() {
        let Some(doc) = ws.card(&cur.thread, &cur.card) else {
            continue;
        };
        for raw in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&cur.thread, raw);
            let dk = CardKey::new(dt, dc);
            if !visited.insert(dk.clone()) {
                continue;
            }
            match eval.card(dt, dc) {
                Some(up_st) => {
                    let is_inactive = ws
                        .card(dt, dc)
                        .is_some_and(|d| d.frontmatter.lifecycle != Lifecycle::Active);
                    if is_inactive || is_card_directly_unsettled(up_st) {
                        blockers.insert(dk.display_for(thread));
                    }
                    stack.push(dk);
                }
                None => {
                    blockers.insert(dk.display_for(thread));
                }
            }
        }
    }

    if blockers.is_empty()
        && let Some(st) = eval.card(thread, card)
        && st.has_upstream_structural_taint()
        && let Some(doc) = ws.card(thread, card)
    {
        for raw in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(thread, raw);
            blockers.insert(CardKey::new(dt, dc).display_for(thread));
        }
    }

    blockers.into_iter().collect()
}

/// Root card awaiting human sign-off (direct draft/OCR/tampered excerpts, scanned PDF source,
/// or a cited `SRC` excerpt flagged `suspect`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignoffItem {
    pub thread: String,
    pub card: String,
    pub title: String,
    pub kind: CardKind,
    pub is_suspect: bool,
    #[serde(default)]
    pub is_abstained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstain_reason: Option<String>,
    pub suspect_excerpts: Vec<(String, String)>,
    pub direct_excerpts: Vec<(String, String)>,
    pub direct_count: usize,
    /// Number of unique active downstream cards transitively tainted by this root card.
    pub blast_radius: usize,
}

/// Compute the deterministic human sign-off queue: root active cards introducing direct
/// `HumanSignoff` or `SuspectSource` taints, sorted by `is_suspect` first then transitive
/// `blast_radius` descending.
pub fn compute_signoff_queue(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
) -> Vec<SignoffItem> {
    compute_signoff_queue_for(ws, eval, thread_filter, None)
}

/// Cone-aware variant of `compute_signoff_queue` (used by `autocrank next --for <card>`).
pub fn compute_signoff_queue_for(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
    target: Option<&CardKey>,
) -> Vec<SignoffItem> {
    let rev_adj = build_reverse_adjacency(ws);
    let cone: Option<BTreeSet<CardKey>> = target.map(|t| collect_upstream_cone(ws, t));
    let count_downstream = |start: &CardKey| -> usize {
        let ds = collect_downstream_cards(&rev_adj, [start.clone()]);
        match cone {
            Some(ref c) => ds.iter().filter(|k| c.contains(*k)).count(),
            None => ds.len(),
        }
    };

    let mut items = Vec::new();
    for (t_slug, td) in &ws.threads {
        if cone.is_none() {
            if let Some(tf) = thread_filter {
                if t_slug != tf {
                    continue;
                }
            } else if td.config.status == ThreadStatus::Parked {
                continue;
            }
        }
        for (c_id, doc) in &td.claims {
            if !doc.is_active_work_card() {
                continue;
            }
            let key = CardKey::new(t_slug, c_id);
            if let Some(ref c) = cone
                && !c.contains(&key)
            {
                continue;
            }
            let Some(st) = eval.card(t_slug, c_id) else {
                continue;
            };
            let mut suspect_excerpts: Vec<(String, String)> = st
                .taint_entries
                .iter()
                .filter(|t| t.category == TaintCategory::SuspectSource && t.direct)
                .filter_map(|t| t.excerpt_ref.clone())
                .collect();
            suspect_excerpts.sort();
            suspect_excerpts.dedup();
            let mut direct_excerpts: Vec<(String, String)> = st
                .taint_entries
                .iter()
                .filter(|t| t.category == TaintCategory::HumanSignoff && t.direct)
                .filter_map(|t| t.excerpt_ref.clone())
                .collect();
            direct_excerpts.sort();
            direct_excerpts.dedup();
            let direct_count = st.direct_human_signoff_count();
            let is_suspect = !suspect_excerpts.is_empty();
            let is_abstained =
                st.state == EpistemicState::RefereeAbstain || st.has_direct_abstain_note_taint();
            let abstain_reason = if is_abstained {
                td.evidence
                    .get(c_id)
                    .and_then(|e| e.referee.as_ref())
                    .and_then(|r| r.lead_finding(160))
            } else {
                None
            };
            if !is_suspect && !is_abstained && direct_count == 0 {
                continue;
            }
            let key = CardKey::new(t_slug, c_id);
            items.push(SignoffItem {
                thread: t_slug.clone(),
                card: c_id.clone(),
                title: doc.frontmatter.title.clone(),
                kind: doc.frontmatter.kind,
                is_suspect,
                is_abstained,
                abstain_reason,
                suspect_excerpts,
                direct_excerpts,
                direct_count,
                blast_radius: count_downstream(&key),
            });
        }
    }

    items.sort_by(|a, b| {
        (b.is_suspect || b.is_abstained)
            .cmp(&(a.is_suspect || a.is_abstained))
            .then_with(|| b.is_suspect.cmp(&a.is_suspect))
            .then_with(|| b.blast_radius.cmp(&a.blast_radius))
            .then_with(|| b.direct_count.cmp(&a.direct_count))
            .then_with(|| a.thread.cmp(&b.thread))
            .then_with(|| a.card.cmp(&b.card))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merkle::evaluate_workspace;
    use crate::workspace::{create_card, create_thread, init_workspace};
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn next_frontier_orders_bottom_up_by_priority_and_unblocks_count() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        // leaf-big unblocks mid -> top (2 downstream)
        // leaf-small unblocks nothing (0 downstream)
        create_card(dir.path(), "t1", "leaf-big", "Big Leaf", CardKind::Claim).unwrap();
        create_card(
            dir.path(),
            "t1",
            "leaf-small",
            "Small Leaf",
            CardKind::Claim,
        )
        .unwrap();
        create_card(dir.path(), "t1", "mid", "Mid Lemma", CardKind::Claim).unwrap();
        create_card(dir.path(), "t1", "top", "Top Theorem", CardKind::Claim).unwrap();

        let mid_p = dir.path().join("threads/t1/cards/mid.md");
        fs::write(
            &mid_p,
            fs::read_to_string(&mid_p)
                .unwrap()
                .replace("deps = []", "deps = [\"leaf-big\"]"),
        )
        .unwrap();
        let top_p = dir.path().join("threads/t1/cards/top.md");
        fs::write(
            &top_p,
            fs::read_to_string(&top_p)
                .unwrap()
                .replace("deps = []", "deps = [\"mid\"]"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let ev = evaluate_workspace(&ws);
        let f = compute_next_frontier(&ws, &ev, Some("t1"));
        // Only the two leaves should appear; mid and top are blocked!
        assert_eq!(f.len(), 2);
        // leaf-big comes first because unblocks_count = 2 > 0!
        assert_eq!(f[0].card, "leaf-big");
        assert_eq!(f[0].unblocks_count, 2);
        assert_eq!(f[1].card, "leaf-small");
        assert_eq!(f[1].unblocks_count, 0);
    }

    #[test]
    fn cone_frontier_high_inheritance_in_cone_unblocks_and_citation_blast_radius() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "cone-prio", "t1", VerificationMode::Informal).unwrap();
        create_thread(
            root,
            "t2",
            "Thread Two",
            "Cone goal",
            VerificationMode::Informal,
        )
        .unwrap();

        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("serre"),
                kind: SourceKind::Book,
                citation: "J.-P. Serre, FAC (1955)",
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
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Thm 1",
            crate::library::CreateExcerptOpts {
                locator: Some("§1"),
                body: Some("Serre statement."),
                ..Default::default()
            },
        )
        .unwrap();

        fs::write(
            root.join("threads/t1/cards/root-a.md"),
            "+++\ntitle = \"Root A\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nRoot A.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-a.md"),
            "+++\ntitle = \"Mid A\"\ndeps = [\"root-a\"]\n+++\n\n## Statement\n\nMid A.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/root-b.md"),
            "+++\ntitle = \"Root B\"\n+++\n\n## Statement\n\nRoot B.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-b1.md"),
            "+++\ntitle = \"Mid B1\"\ndeps = [\"root-b\"]\n+++\n\n## Statement\n\nMid B1.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-b2.md"),
            "+++\ntitle = \"Mid B2\"\ndeps = [\"root-b\"]\n+++\n\n## Statement\n\nMid B2.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/goal.md"),
            "+++\ntitle = \"Main Goal\"\npriority = \"high\"\ndeps = [\"t1/mid-a\", \"t1/mid-b1\", \"t1/mid-b2\"]\n+++\n\n## Statement\n\nGoal.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/side1.md"),
            "+++\ntitle = \"Side 1\"\ndeps = [\"t1/root-a\"]\n+++\n\n## Statement\n\nSide 1.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/side2.md"),
            "+++\ntitle = \"Side 2\"\ndeps = [\"t1/root-a\"]\n+++\n\n## Statement\n\nSide 2.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/off-cone.md"),
            "+++\ntitle = \"Off Cone\"\npriority = \"high\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nOff cone.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/low-leaf.md"),
            "+++\ntitle = \"Low Leaf\"\npriority = \"low\"\n+++\n\n## Statement\n\nLow leaf.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/normal-parent.md"),
            "+++\ntitle = \"Normal Parent\"\ndeps = [\"low-leaf\"]\n+++\n\n## Statement\n\nParent.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        let ws_frontier = compute_next_frontier(&ws, &eval, None);
        let root_a_ws = ws_frontier.iter().find(|f| f.card == "root-a").unwrap();
        let root_b_ws = ws_frontier.iter().find(|f| f.card == "root-b").unwrap();
        let low_ws = ws_frontier.iter().find(|f| f.card == "low-leaf").unwrap();
        assert_eq!(root_a_ws.priority, CardPriority::High);
        assert_eq!(root_b_ws.priority, CardPriority::High);
        assert_eq!(root_a_ws.unblocks_count, 4);
        assert_eq!(root_b_ws.unblocks_count, 3);
        assert_eq!(
            low_ws.priority,
            CardPriority::Low,
            "Normal dependent must not erase explicit Low priority"
        );
        let pos_a_ws = ws_frontier.iter().position(|f| f.card == "root-a").unwrap();
        let pos_b_ws = ws_frontier.iter().position(|f| f.card == "root-b").unwrap();
        let pos_low_ws = ws_frontier
            .iter()
            .position(|f| f.card == "low-leaf")
            .unwrap();
        assert!(pos_a_ws < pos_b_ws && pos_b_ws < pos_low_ws);

        let target = CardKey::new("t2", "goal");
        let cone_frontier = compute_next_frontier_for(&ws, &eval, Some("t2"), Some(&target));
        let cone_ids: Vec<&str> = cone_frontier.iter().map(|f| f.card.as_str()).collect();
        assert_eq!(cone_ids, vec!["root-b", "root-a"]);
        assert_eq!(cone_frontier[0].unblocks_count, 3);
        assert_eq!(cone_frontier[1].unblocks_count, 2);

        let cone_signoff = compute_signoff_queue_for(&ws, &eval, Some("t2"), Some(&target));
        assert!(cone_signoff.iter().any(|s| s.card == "root-a"));
        assert!(!cone_signoff.iter().any(|s| s.card == "off-cone"));

        let (direct, total, has_receipts) = source_citation_blast_radius(&ws, "serre");
        assert_eq!((direct, total, has_receipts), (2, 6, false));

        fs::write(
            root.join("threads/t1/cards/dead-hi.md"),
            "+++\ntitle = \"Dead High\"\nkind = \"dead_end\"\npriority = \"high\"\ndeps = [\"low-leaf\"]\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nFailed.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/parked-citer.md"),
            "+++\ntitle = \"Parked Citer\"\nlifecycle = \"parked\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nParked.\n\n## Proof\n\nParked.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let ev_p = EvidenceFile {
            referee: Some(RefereeRecord {
                claim_hash: "H".into(),
                verdict: RefereeVerdict::Pass,
                reviewer: "r".into(),
                driver: Some("d".into()),
                model: None,
                model_family: None,
                effort: None,
                recorded_at: Utc::now(),
                notes: "ok".into(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
            }),
            ..Default::default()
        };
        ws2.save_evidence("t1", "parked-citer", &ev_p).unwrap();

        let ws3 = Workspace::load(root).unwrap();
        let eval3 = evaluate_workspace(&ws3);
        let ws3_frontier = compute_next_frontier(&ws3, &eval3, None);
        let low3 = ws3_frontier.iter().find(|f| f.card == "low-leaf").unwrap();
        assert_eq!(
            low3.priority,
            CardPriority::Low,
            "DeadEnd with high priority must not boost upstream leaf"
        );
        assert_eq!(
            low3.unblocks_count, 1,
            "DeadEnd must not inflate unblocks_count"
        );
        let dead_cone =
            compute_next_frontier_for(&ws3, &eval3, None, Some(&CardKey::new("t1", "dead-hi")));
        assert!(
            dead_cone.is_empty(),
            "next --for <dead_end> must return empty cone"
        );
        let (dir_p, tot_p, has_rec_p) = source_citation_blast_radius(&ws3, "serre");
        assert_eq!(
            (dir_p, tot_p, has_rec_p),
            (3, 7, true),
            "parked citer with receipt must count in source_citation_blast_radius"
        );
    }
}
