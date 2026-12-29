use crate::drivers::DriverInvocation;
use crate::library::parse_source_ref;
use crate::merkle::WorkspaceEvaluation;
use crate::model::{
    CardKind, CheckKind, ClaimDoc, DerivedClaimState, EpistemicState, EvidenceFile, Lifecycle,
    RouteStatus, VerificationMode,
};
use crate::workspace::{ThreadData, Workspace};
use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const LEDGER_SCHEMA_VERSION: u32 = 1;

static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn new_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = Utc::now().timestamp_millis();
    format!("{}-{seq}-{}", std::process::id(), ms % 1_000_000)
}

pub use crate::model::RunLedgerEntry;

#[derive(Debug, Clone, Copy)]
pub struct LedgerEntryInput<'a> {
    pub task_type: &'a str,
    pub role: &'a str,
    pub thread: &'a str,
    pub card: Option<&'a str>,
    pub claim_hash_before: Option<&'a str>,
    pub claim_hash_after: Option<&'a str>,
    pub driver: &'a str,
    pub effort: Option<&'a str>,
    pub raw_outcome: &'a str,
}

pub fn build_ledger_entry(input: LedgerEntryInput<'_>, inv: &DriverInvocation) -> RunLedgerEntry {
    RunLedgerEntry {
        schema_version: LEDGER_SCHEMA_VERSION,
        run_id: new_run_id(),
        recorded_at: Utc::now(),
        task_type: input.task_type.to_string(),
        role: input.role.to_string(),
        thread: input.thread.to_string(),
        card: input.card.map(|s| s.to_string()),
        claim_hash_before: input.claim_hash_before.map(|s| s.to_string()),
        claim_hash_after: input.claim_hash_after.map(|s| s.to_string()),
        driver: input.driver.to_string(),
        model: inv.model.clone(),
        effort: input.effort.map(|s| s.to_string()),
        harness: inv.harness.clone(),
        requests: inv.requests.clone(),
        wall_ms: inv.wall_ms,
        raw_outcome: input.raw_outcome.to_string(),
        policy_flags: inv.policy_flags.clone(),
        cook_run_id: None,
        step: None,
        stop_reason: None,
        estimated_cost_usd: None,
    }
}

/// Ensures `.ledger/` is listed in the repo's local git `info/exclude` (including linked worktrees
/// and workspace subdirectories) so `.ledger/runs/*.json` never pollutes `git status`.
pub fn ensure_ledger_git_exclude(ws_root: &Path) {
    crate::git::ensure_git_info_exclude_entry(ws_root, ".ledger/");
}

pub fn write_run_ledger_entry(ws_root: &Path, entry: &RunLedgerEntry) -> Result<PathBuf> {
    let dir = crate::fsutil::verify_anchored_dir_chain(ws_root, ".ledger/runs")?;
    fs::create_dir_all(&dir)?;
    ensure_ledger_git_exclude(ws_root);
    let ts = entry.recorded_at.format("%Y%m%dT%H%M%SZ");
    let fname = format!("{ts}-{}.json", entry.run_id);
    let dest = dir.join(&fname);
    if fs::symlink_metadata(&dest).is_ok_and(|md| md.file_type().is_symlink() || !md.is_file()) {
        anyhow::bail!(
            "refusing symlink or non-regular ledger file {}",
            dest.display()
        );
    }
    let body = serde_json::to_string_pretty(entry)?;
    crate::workspace::atomic_write_bytes(&dest, body.as_bytes())?;
    Ok(dest)
}

/// Best-effort ledger write: never fails a math verification command because local telemetry could not write.
pub fn record_run_ledger_best_effort(ws_root: &Path, entry: &RunLedgerEntry) {
    let _ = write_run_ledger_entry(ws_root, entry);
}

pub fn load_run_ledger(ws_root: &Path, thread_filter: Option<&str>) -> Vec<RunLedgerEntry> {
    const MAX_LEDGER_ENTRY_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(dir) = crate::fsutil::verify_anchored_dir_chain(ws_root, ".ledger/runs") else {
        return Vec::new();
    };
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let p = item.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = crate::fsutil::read_regular_file_bounded(&p, MAX_LEDGER_ENTRY_BYTES) else {
            continue;
        };
        let Ok(raw) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<RunLedgerEntry>(&raw) else {
            continue;
        };
        if thread_filter.is_some_and(|tf| entry.thread != tf) {
            continue;
        }
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.recorded_at);
    entries
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsBucket {
    pub task_type: String,
    pub model: String,
    pub effort: String,
    pub runs: usize,
    pub requests: usize,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_wall_ms: u64,
    pub outcomes: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerSummary {
    pub total_runs: usize,
    pub total_requests: usize,
    pub total_input_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_output_tokens: u64,
    pub total_reasoning_tokens: u64,
    pub total_wall_ms: u64,
    pub buckets: Vec<StatsBucket>,
}

pub fn summarize_ledger(entries: &[RunLedgerEntry]) -> LedgerSummary {
    let mut map: BTreeMap<(String, String, String), StatsBucket> = BTreeMap::new();
    let mut total_requests = 0usize;
    let mut total_input = 0u64;
    let mut total_cache_w = 0u64;
    let mut total_cache_r = 0u64;
    let mut total_output = 0u64;
    let mut total_reasoning = 0u64;
    let mut total_wall_ms = 0u64;

    for e in entries {
        let model_lbl = e
            .model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("driver:{}", e.driver));
        let effort_lbl = e
            .effort
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("default")
            .to_string();
        let key = (e.task_type.clone(), model_lbl.clone(), effort_lbl.clone());
        let bucket = map.entry(key).or_insert_with(|| StatsBucket {
            task_type: e.task_type.clone(),
            model: model_lbl,
            effort: effort_lbl,
            runs: 0,
            requests: 0,
            input_tokens: 0,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            total_wall_ms: 0,
            outcomes: BTreeMap::new(),
        });
        bucket.runs += 1;
        bucket.requests += e.requests.len();
        bucket.total_wall_ms += e.wall_ms;
        *bucket.outcomes.entry(e.raw_outcome.clone()).or_insert(0) += 1;

        total_requests += e.requests.len();
        total_wall_ms += e.wall_ms;
        for req in &e.requests {
            bucket.input_tokens += req.input_tokens;
            bucket.cache_write_tokens += req.cache_write_tokens;
            bucket.cache_read_tokens += req.cache_read_tokens;
            bucket.output_tokens += req.output_tokens;
            bucket.reasoning_tokens += req.reasoning_tokens;
            total_input += req.input_tokens;
            total_cache_w += req.cache_write_tokens;
            total_cache_r += req.cache_read_tokens;
            total_output += req.output_tokens;
            total_reasoning += req.reasoning_tokens;
        }
    }

    LedgerSummary {
        total_runs: entries.len(),
        total_requests,
        total_input_tokens: total_input,
        total_cache_write_tokens: total_cache_w,
        total_cache_read_tokens: total_cache_r,
        total_output_tokens: total_output,
        total_reasoning_tokens: total_reasoning,
        total_wall_ms,
        buckets: map.into_values().collect(),
    }
}

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms >= 3_600_000 {
        let secs = ms / 1000;
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        format!("{hrs}h {mins}m")
    } else if ms >= 60_000 {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    } else if ms >= 1000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

fn percentile_sorted(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn mode_label(mode: VerificationMode) -> &'static str {
    match mode {
        VerificationMode::Informal => "informal",
        VerificationMode::Hybrid => "hybrid",
        VerificationMode::Formal => "formal",
    }
}

/// Bound and passing check counts broken down by check scope (`formal_proof`, `falsification`, `sanity`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct CheckKindCounts {
    pub formal_passing: usize,
    pub formal_bound: usize,
    pub falsification_passing: usize,
    pub falsification_bound: usize,
    pub sanity_passing: usize,
    pub sanity_bound: usize,
}

/// Per-thread verification and token-spend rollup.
#[derive(Debug, Clone, Serialize)]
pub struct ThreadProgressRow {
    pub thread: String,
    pub mode: String,
    pub active_cards: usize,
    pub claims: usize,
    pub clean_green: usize,
    pub passed_tainted: usize,
    pub referee_gap: usize,
    pub falsified: usize,
    pub passing_checks: usize,
    pub bound_checks: usize,
    pub ledger_runs: usize,
    pub total_tokens: u64,
}

/// Sanitized, zero-path epistemic progress snapshot computed from live workspace state.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WorkspaceProgressStats {
    pub threads: usize,
    pub active_cards: usize,
    pub claims: usize,
    pub definitions: usize,
    pub examples: usize,
    pub dead_ends: usize,
    pub clean_green: usize,
    pub passed_tainted: usize,
    pub refereed_pass: usize,
    pub human_verified: usize,
    pub formal_proved: usize,
    pub referee_gap: usize,
    pub referee_abstain: usize,
    pub waived_gaps: usize,
    pub falsified: usize,
    pub stale: usize,
    pub untested: usize,
    pub needs_referee: usize,
    pub locked_statements: usize,
    pub broken_locks: usize,
    pub bound_checks: usize,
    pub passing_checks: usize,
    pub checks_by_kind: CheckKindCounts,
    pub multi_pass_refereed: usize,
    pub total_current_referee_passes: usize,
    pub stale_check_after_referee: usize,
    pub conventions_shared: usize,
    pub conventions_thread: usize,
    pub routes_active: usize,
    pub routes_succeeded: usize,
    pub routes_parked: usize,
    pub routes_dead_end: usize,
    pub sources_count: usize,
    pub excerpts_verified: usize,
    pub excerpts_unverified: usize,
    pub excerpts_suspect: usize,
    pub per_thread: Vec<ThreadProgressRow>,
}

#[derive(Default)]
struct ReferencedLibrary {
    sources: BTreeSet<String>,
    excerpts: BTreeSet<(String, String)>,
}

fn index_ledger_runs_by_thread(entries: &[RunLedgerEntry]) -> BTreeMap<&str, (usize, u64)> {
    // Pre-index ledger runs and total tokens per thread for per-thread rollup rows.
    let mut runs_by_thread: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for e in entries {
        let slot = runs_by_thread.entry(e.thread.as_str()).or_insert((0, 0));
        slot.0 += 1;
        for req in &e.requests {
            slot.1 += req.input_tokens
                + req.cache_write_tokens
                + req.cache_read_tokens
                + req.output_tokens;
        }
    }
    runs_by_thread
}

impl WorkspaceProgressStats {
    fn tally_claim_state(
        &mut self,
        tr: &mut ThreadProgressRow,
        st: &DerivedClaimState,
        ev_opt: Option<&EvidenceFile>,
    ) {
        if st.is_clean_green {
            self.clean_green += 1;
            tr.clean_green += 1;
        }
        if st.referee_gap_waived {
            self.waived_gaps += 1;
        }
        let is_passed_state = matches!(
            st.state,
            EpistemicState::RefereedPass
                | EpistemicState::HumanVerified
                | EpistemicState::FormalProved
        );
        if is_passed_state && (!st.taints.is_empty() || st.has_failed_check) {
            self.passed_tainted += 1;
            tr.passed_tainted += 1;
        }
        match st.state {
            EpistemicState::RefereedPass => self.refereed_pass += 1,
            EpistemicState::HumanVerified => self.human_verified += 1,
            EpistemicState::FormalProved => self.formal_proved += 1,
            EpistemicState::RefereeGap => {
                self.referee_gap += 1;
                tr.referee_gap += 1;
            }
            EpistemicState::RefereeAbstain => {
                self.referee_abstain += 1;
            }
            EpistemicState::Falsified | EpistemicState::Cycle => {
                self.falsified += 1;
                tr.falsified += 1;
            }
            EpistemicState::Stale => self.stale += 1,
            EpistemicState::NeedsReferee => self.needs_referee += 1,
            EpistemicState::Untested => self.untested += 1,
            EpistemicState::Definition | EpistemicState::Example | EpistemicState::DeadEnd => {}
        }
        if let Some(ev) = ev_opt {
            let cur_passes = ev
                .all_referee_passes()
                .into_iter()
                .filter(|p| st.matches_receipt_hash(&p.claim_hash) && !p.is_precheck())
                .count();
            self.total_current_referee_passes += cur_passes;
            if cur_passes >= 2 {
                self.multi_pass_refereed += 1;
            }
        }
    }

    fn tally_bound_checks(
        &mut self,
        tr: &mut ThreadProgressRow,
        td: &ThreadData,
        doc: &ClaimDoc,
        st: &DerivedClaimState,
        ev_opt: Option<&EvidenceFile>,
    ) {
        for ch in &doc.frontmatter.checks {
            self.bound_checks += 1;
            tr.bound_checks += 1;
            let passed = ev_opt
                .and_then(|e| e.checks.get(&ch.id))
                .is_some_and(|rec| {
                    rec.passed && crate::merkle::is_check_receipt_current_cached(td, ch, rec, st)
                });
            if passed {
                self.passing_checks += 1;
                tr.passing_checks += 1;
            }
            match ch.kind {
                CheckKind::FormalProof => {
                    self.checks_by_kind.formal_bound += 1;
                    if passed {
                        self.checks_by_kind.formal_passing += 1;
                    }
                }
                CheckKind::Falsification => {
                    self.checks_by_kind.falsification_bound += 1;
                    if passed {
                        self.checks_by_kind.falsification_passing += 1;
                    }
                }
                CheckKind::Sanity => {
                    self.checks_by_kind.sanity_bound += 1;
                    if passed {
                        self.checks_by_kind.sanity_passing += 1;
                    }
                }
            }
        }
    }

    fn tally_excerpt_provenance(
        &mut self,
        ws: &Workspace,
        src_id: &str,
        ex_slug: &str,
        suspect: bool,
    ) {
        if suspect {
            self.excerpts_suspect += 1;
        }
        if ws.library.is_excerpt_verified(src_id, ex_slug) {
            self.excerpts_verified += 1;
        } else {
            self.excerpts_unverified += 1;
        }
    }

    fn tally_library_provenance(
        &mut self,
        ws: &Workspace,
        thread_filter: Option<&str>,
        referenced: &ReferencedLibrary,
    ) {
        // Library provenance counts: whole library for all-threads scope, referenced entries for thread scope.
        if thread_filter.is_none() {
            self.sources_count = ws.library.index.sources.len();
            for (src_id, ex_map) in &ws.library.excerpts {
                for (ex_slug, ex) in ex_map {
                    self.tally_excerpt_provenance(ws, src_id, ex_slug, ex.frontmatter.suspect);
                }
            }
            return;
        }
        self.sources_count = referenced
            .sources
            .iter()
            .filter(|id| ws.library.index.sources.contains_key(*id))
            .count();
        for (src_id, ex_slug) in &referenced.excerpts {
            if let Some(ex) = ws.library.excerpts.get(src_id).and_then(|m| m.get(ex_slug)) {
                self.tally_excerpt_provenance(ws, src_id, ex_slug, ex.frontmatter.suspect);
            }
        }
    }

    fn tally_thread_card(
        &mut self,
        tr: &mut ThreadProgressRow,
        td: &ThreadData,
        cid: &str,
        doc: &ClaimDoc,
        st_opt: Option<&DerivedClaimState>,
        referenced: &mut ReferencedLibrary,
    ) {
        if doc.frontmatter.lifecycle != Lifecycle::Active {
            return;
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            self.dead_ends += 1;
            self.routes_dead_end += 1;
            return;
        }
        self.active_cards += 1;
        tr.active_cards += 1;
        match doc.frontmatter.kind {
            CardKind::Claim => {
                self.claims += 1;
                tr.claims += 1;
            }
            CardKind::Definition => self.definitions += 1,
            CardKind::Example => self.examples += 1,
            CardKind::DeadEnd => unreachable!(),
        }
        for src_ref in &doc.frontmatter.sources {
            let (src_id, ex_opt) = parse_source_ref(src_ref);
            if !src_id.is_empty() {
                referenced.sources.insert(src_id.to_string());
                if let Some(ex) = ex_opt {
                    referenced
                        .excerpts
                        .insert((src_id.to_string(), ex.to_string()));
                }
            }
        }
        let Some(st) = st_opt else {
            return;
        };
        if st.statement_locked {
            self.locked_statements += 1;
        }
        if st.statement_lock_broken {
            self.broken_locks += 1;
        }
        if st.check_modified_since_referee {
            self.stale_check_after_referee += 1;
        }
        let ev_opt = td.evidence.get(cid);
        if doc.frontmatter.kind == CardKind::Claim {
            self.tally_claim_state(tr, st, ev_opt);
        }
        self.tally_bound_checks(tr, td, doc, st, ev_opt);
    }

    pub fn compute(
        ws: &Workspace,
        eval: &WorkspaceEvaluation,
        thread_filter: Option<&str>,
        entries: &[RunLedgerEntry],
    ) -> Self {
        let mut s = Self {
            conventions_shared: ws.conventions.symbols.len(),
            ..Self::default()
        };
        let runs_by_thread = index_ledger_runs_by_thread(entries);
        let mut referenced = ReferencedLibrary::default();

        for (slug, td) in &ws.threads {
            if thread_filter.is_some_and(|tf| tf != slug) {
                continue;
            }
            s.threads += 1;
            s.conventions_thread += td.conventions.symbols.len();
            for route in td.routes.routes.values() {
                match route.status {
                    RouteStatus::Active => s.routes_active += 1,
                    RouteStatus::Succeeded => s.routes_succeeded += 1,
                    RouteStatus::Parked => s.routes_parked += 1,
                    RouteStatus::DeadEnd => s.routes_dead_end += 1,
                }
            }

            let mut tr = ThreadProgressRow {
                thread: slug.clone(),
                mode: mode_label(td.config.mode).to_string(),
                active_cards: 0,
                claims: 0,
                clean_green: 0,
                passed_tainted: 0,
                referee_gap: 0,
                falsified: 0,
                passing_checks: 0,
                bound_checks: 0,
                ledger_runs: runs_by_thread.get(slug.as_str()).map(|x| x.0).unwrap_or(0),
                total_tokens: runs_by_thread.get(slug.as_str()).map(|x| x.1).unwrap_or(0),
            };

            if let Some(te) = eval.threads.get(slug) {
                for (cid, doc) in &td.claims {
                    s.tally_thread_card(&mut tr, td, cid, doc, te.states.get(cid), &mut referenced);
                }
            }
            s.per_thread.push(tr);
        }

        s.tally_library_provenance(ws, thread_filter, &referenced);
        s
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LatencyStats {
    pub total_wall_ms: u64,
    pub avg_wall_ms: u64,
    pub p50_wall_ms: u64,
    pub p95_wall_ms: u64,
    pub max_wall_ms: u64,
}

impl LatencyStats {
    pub fn from_durations(mut durations: Vec<u64>) -> Self {
        if durations.is_empty() {
            return Self::default();
        }
        durations.sort_unstable();
        let total: u64 = durations.iter().copied().sum();
        let n = durations.len() as u64;
        Self {
            total_wall_ms: total,
            avg_wall_ms: total / n,
            p50_wall_ms: percentile_sorted(&durations, 50.0),
            p95_wall_ms: percentile_sorted(&durations, 95.0),
            max_wall_ms: *durations.last().unwrap_or(&0),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskEfficiencyRow {
    pub task_type: String,
    pub runs: usize,
    pub requests: usize,
    pub multi_request_runs: usize,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_pct: f64,
    pub latency: LatencyStats,
    pub outcomes: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CardHotspotRow {
    pub target: String,
    pub runs: usize,
    pub referee_runs: usize,
    pub dev_runs: usize,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub total_wall_ms: u64,
    pub outcomes: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DailyActivityRow {
    pub date_utc: String,
    pub runs: usize,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_wall_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AdvancedLedgerStats {
    pub latency: LatencyStats,
    pub referee_runs: usize,
    pub referee_pass: usize,
    pub referee_gap: usize,
    pub referee_abstain: usize,
    pub referee_fail: usize,
    pub referee_other: usize,
    pub referee_retries: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_per_clean_claim: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub non_cached_tokens_per_clean_claim: Option<u64>,
    pub by_task: Vec<TaskEfficiencyRow>,
    pub card_hotspots: Vec<CardHotspotRow>,
    pub daily: Vec<DailyActivityRow>,
}

pub fn compute_advanced_ledger_stats(
    entries: &[RunLedgerEntry],
    summary: &LedgerSummary,
    ws_stats: &WorkspaceProgressStats,
) -> AdvancedLedgerStats {
    if entries.is_empty() {
        return AdvancedLedgerStats::default();
    }

    let all_walls: Vec<u64> = entries.iter().map(|e| e.wall_ms).collect();
    let latency = LatencyStats::from_durations(all_walls);

    let mut referee_runs = 0usize;
    let mut referee_pass = 0usize;
    let mut referee_gap = 0usize;
    let mut referee_abstain = 0usize;
    let mut referee_fail = 0usize;
    let mut referee_other = 0usize;
    let mut referee_retries = 0usize;

    struct TaskAcc {
        runs: usize,
        requests: usize,
        multi_request_runs: usize,
        input_tokens: u64,
        cache_write_tokens: u64,
        cache_read_tokens: u64,
        output_tokens: u64,
        walls: Vec<u64>,
        outcomes: BTreeMap<String, usize>,
    }
    let mut task_map: BTreeMap<String, TaskAcc> = BTreeMap::new();
    let mut card_map: BTreeMap<String, CardHotspotRow> = BTreeMap::new();
    let mut day_map: BTreeMap<String, DailyActivityRow> = BTreeMap::new();

    for e in entries {
        let mut inp = 0u64;
        let mut cw = 0u64;
        let mut cr = 0u64;
        let mut out = 0u64;
        for req in &e.requests {
            inp += req.input_tokens;
            cw += req.cache_write_tokens;
            cr += req.cache_read_tokens;
            out += req.output_tokens;
        }
        let is_ref = e.task_type.eq_ignore_ascii_case("referee");
        if is_ref {
            referee_runs += 1;
            if e.requests.len() > 1 {
                referee_retries += 1;
            }
            match e.raw_outcome.to_ascii_uppercase().as_str() {
                "PASS" => referee_pass += 1,
                "GAP" => referee_gap += 1,
                "ABSTAIN" | "UNVERIFIABLE" => referee_abstain += 1,
                "FAIL" => referee_fail += 1,
                _ => referee_other += 1,
            }
        }

        let tacc = task_map
            .entry(e.task_type.clone())
            .or_insert_with(|| TaskAcc {
                runs: 0,
                requests: 0,
                multi_request_runs: 0,
                input_tokens: 0,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 0,
                walls: Vec::new(),
                outcomes: BTreeMap::new(),
            });
        tacc.runs += 1;
        tacc.requests += e.requests.len();
        if e.requests.len() > 1 {
            tacc.multi_request_runs += 1;
        }
        tacc.input_tokens += inp;
        tacc.cache_write_tokens += cw;
        tacc.cache_read_tokens += cr;
        tacc.output_tokens += out;
        tacc.walls.push(e.wall_ms);
        *tacc.outcomes.entry(e.raw_outcome.clone()).or_insert(0) += 1;

        let target = match e.card.as_deref() {
            Some(c) if !c.trim().is_empty() => format!("{}/{c}", e.thread),
            _ => e.thread.clone(),
        };
        let crow = card_map
            .entry(target.clone())
            .or_insert_with(|| CardHotspotRow {
                target,
                runs: 0,
                referee_runs: 0,
                dev_runs: 0,
                input_tokens: 0,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                total_wall_ms: 0,
                outcomes: BTreeMap::new(),
            });
        crow.runs += 1;
        let is_audit_role = is_ref
            || e.role.eq_ignore_ascii_case("referee")
            || e.role.eq_ignore_ascii_case("fidelity");
        if is_audit_role {
            crow.referee_runs += 1;
        } else {
            crow.dev_runs += 1;
        }
        crow.input_tokens += inp;
        crow.cache_write_tokens += cw;
        crow.cache_read_tokens += cr;
        crow.output_tokens += out;
        crow.total_tokens += inp + cw + cr + out;
        crow.total_wall_ms += e.wall_ms;
        *crow.outcomes.entry(e.raw_outcome.clone()).or_insert(0) += 1;

        let date_utc = e.recorded_at.format("%Y-%m-%d").to_string();
        let drow = day_map
            .entry(date_utc.clone())
            .or_insert_with(|| DailyActivityRow {
                date_utc,
                runs: 0,
                input_tokens: 0,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 0,
                total_wall_ms: 0,
            });
        drow.runs += 1;
        drow.input_tokens += inp;
        drow.cache_write_tokens += cw;
        drow.cache_read_tokens += cr;
        drow.output_tokens += out;
        drow.total_wall_ms += e.wall_ms;
    }

    let by_task: Vec<TaskEfficiencyRow> = task_map
        .into_iter()
        .map(|(task_type, a)| {
            let denom = a.input_tokens + a.cache_read_tokens;
            let cache_read_pct = if denom > 0 {
                ((a.cache_read_tokens as f64 * 1000.0) / denom as f64).round() / 10.0
            } else {
                0.0
            };
            TaskEfficiencyRow {
                task_type,
                runs: a.runs,
                requests: a.requests,
                multi_request_runs: a.multi_request_runs,
                input_tokens: a.input_tokens,
                cache_write_tokens: a.cache_write_tokens,
                cache_read_tokens: a.cache_read_tokens,
                output_tokens: a.output_tokens,
                cache_read_pct,
                latency: LatencyStats::from_durations(a.walls),
                outcomes: a.outcomes,
            }
        })
        .collect();

    let mut card_hotspots: Vec<CardHotspotRow> = card_map.into_values().collect();
    card_hotspots.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| a.target.cmp(&b.target))
    });

    let daily: Vec<DailyActivityRow> = day_map.into_values().collect();

    let (tokens_per_clean_claim, non_cached_tokens_per_clean_claim) = if ws_stats.clean_green > 0 {
        let cg = ws_stats.clean_green as u64;
        let all_tok = summary.total_input_tokens
            + summary.total_cache_write_tokens
            + summary.total_cache_read_tokens
            + summary.total_output_tokens;
        let nc_tok = summary.total_input_tokens + summary.total_output_tokens;
        (Some(all_tok / cg), Some(nc_tok / cg))
    } else {
        (None, None)
    };

    AdvancedLedgerStats {
        latency,
        referee_runs,
        referee_pass,
        referee_gap,
        referee_abstain,
        referee_fail,
        referee_other,
        referee_retries,
        tokens_per_clean_claim,
        non_cached_tokens_per_clean_claim,
        by_task,
        card_hotspots,
        daily,
    }
}

/// Sanitized shareable JSON bundle (zero filesystem paths, zero raw prompts).
/// Always includes full workspace progress, ledger summary, and advanced efficiency/rigor metrics.
#[derive(Debug, Clone, Serialize)]
pub struct StatsShareSnapshot {
    pub schema_version: u32,
    pub project: String,
    pub scope: String,
    pub generated_at: String,
    pub workspace: WorkspaceProgressStats,
    pub ledger: LedgerSummary,
    pub advanced: AdvancedLedgerStats,
}

/// Render a full, zero-PII Markdown report (always including advanced verification rigor,
/// per-thread rollup, latency percentiles, referee signal, and hotspot cards) ready to paste
/// into GitHub, Discord, or project notes.
pub fn render_stats_markdown(
    project_name: &str,
    scope_label: &str,
    ws_stats: &WorkspaceProgressStats,
    summary: &LedgerSummary,
    advanced: &AdvancedLedgerStats,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "### `{project_name}` — {scope_label} (autocrank)\n\n"
    ));
    let clean_pct = if ws_stats.claims > 0 {
        (ws_stats.clean_green as f64 * 100.0) / ws_stats.claims as f64
    } else {
        0.0
    };
    let suspect_note = if ws_stats.excerpts_suspect > 0 {
        format!(", {} suspect SRC excerpt(s)", ws_stats.excerpts_suspect)
    } else {
        String::new()
    };
    out.push_str(&format!(
        "- **Workspace:** {} active cards ({} claims, {} defs, {} examples{suspect_note}) — **{} / {}** ({clean_pct:.0}%) claims clean green, {} passed (flagged), {} gap, {} falsified, {} pending verification\n",
        ws_stats.active_cards,
        ws_stats.claims,
        ws_stats.definitions,
        ws_stats.examples,
        ws_stats.clean_green,
        ws_stats.claims,
        ws_stats.passed_tainted,
        ws_stats.referee_gap + ws_stats.referee_abstain,
        ws_stats.falsified,
        ws_stats.stale + ws_stats.untested + ws_stats.needs_referee,
    ));
    out.push_str(&format!(
        "- **Verification rigor:** {} formal proved · {} human verified · {} refereed pass · {} waived gaps · {} multi-pass (2+ referees, {} current passes) · {} locked statements ({} broken)\n",
        ws_stats.formal_proved,
        ws_stats.human_verified,
        ws_stats.refereed_pass,
        ws_stats.waived_gaps,
        ws_stats.multi_pass_refereed,
        ws_stats.total_current_referee_passes,
        ws_stats.locked_statements,
        ws_stats.broken_locks,
    ));
    let ck = &ws_stats.checks_by_kind;
    out.push_str(&format!(
        "- **Checks ({}/{} passing):** formal (Lean) {}/{} · falsification {}/{} · sanity {}/{}{}\n",
        ws_stats.passing_checks,
        ws_stats.bound_checks,
        ck.formal_passing,
        ck.formal_bound,
        ck.falsification_passing,
        ck.falsification_bound,
        ck.sanity_passing,
        ck.sanity_bound,
        if ws_stats.stale_check_after_referee > 0 {
            format!(
                " · {} modified since referee",
                ws_stats.stale_check_after_referee
            )
        } else {
            String::new()
        },
    ));
    let legacy_routes_note =
        if ws_stats.routes_active + ws_stats.routes_succeeded + ws_stats.routes_parked > 0 {
            format!(
                " · legacy routes {} active / {} succeeded / {} parked",
                ws_stats.routes_active, ws_stats.routes_succeeded, ws_stats.routes_parked
            )
        } else {
            String::new()
        };
    let dead_note = if ws_stats.dead_ends > 0 {
        format!(" ({} DEAD cards)", ws_stats.dead_ends)
    } else {
        String::new()
    };
    out.push_str(&format!(
        "- **Provenance & research state:** {} shared + {} thread conventions · {} dead ends{dead_note}{legacy_routes_note} · library {} sources ({} verified / {} unverified excerpts)\n",
        ws_stats.conventions_shared,
        ws_stats.conventions_thread,
        ws_stats.routes_dead_end,
        ws_stats.sources_count,
        ws_stats.excerpts_verified,
        ws_stats.excerpts_unverified,
    ));

    if ws_stats.per_thread.len() > 1 {
        out.push_str(
            "\n#### Per-thread breakdown\n\n\
             | Thread | Mode | Cards | Clean green | Flagged | Gaps | Checks | Runs | Tokens |\n\
             | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
        );
        for tr in &ws_stats.per_thread {
            out.push_str(&format!(
                "| `{}` | {} | {} | {}/{} | {} | {} | {}/{} | {} | {} |\n",
                tr.thread,
                tr.mode,
                tr.active_cards,
                tr.clean_green,
                tr.claims,
                tr.passed_tainted,
                tr.referee_gap,
                tr.passing_checks,
                tr.bound_checks,
                tr.ledger_runs,
                format_tokens(tr.total_tokens),
            ));
        }
    }

    if summary.total_runs == 0 {
        out.push_str("\n- **Local driver ledger:** no runs recorded in `.ledger/runs/` yet.\n");
        return out;
    }

    let cache_denom = summary.total_input_tokens + summary.total_cache_read_tokens;
    let cache_note = if summary.total_cache_read_tokens > 0 && cache_denom > 0 {
        let pct = (summary.total_cache_read_tokens as f64 * 100.0) / cache_denom as f64;
        format!(" ({pct:.0}% cache read)")
    } else {
        String::new()
    };
    out.push_str(&format!(
        "\n- **Driver ledger:** {} runs ({} reqs) · input {} · cache write {} · cache read {}{} · output {}\n",
        summary.total_runs,
        summary.total_requests,
        format_tokens(summary.total_input_tokens),
        format_tokens(summary.total_cache_write_tokens),
        format_tokens(summary.total_cache_read_tokens),
        cache_note,
        format_tokens(summary.total_output_tokens),
    ));
    out.push_str(&format!(
        "- **Wall time:** total {} · avg {} · p50 {} · p95 {} · max {}\n",
        format_duration_ms(advanced.latency.total_wall_ms),
        format_duration_ms(advanced.latency.avg_wall_ms),
        format_duration_ms(advanced.latency.p50_wall_ms),
        format_duration_ms(advanced.latency.p95_wall_ms),
        format_duration_ms(advanced.latency.max_wall_ms),
    ));
    if advanced.referee_runs > 0 {
        let rr = advanced.referee_runs as f64;
        out.push_str(&format!(
            "- **Referee signal ({} runs):** {} PASS ({:.0}%) · {} GAP ({:.0}%){} · {} FAIL ({:.0}%){} · {} retries\n",
            advanced.referee_runs,
            advanced.referee_pass,
            (advanced.referee_pass as f64 * 100.0) / rr,
            advanced.referee_gap,
            (advanced.referee_gap as f64 * 100.0) / rr,
            if advanced.referee_abstain > 0 {
                format!(
                    " · {} ABSTAIN ({:.0}%)",
                    advanced.referee_abstain,
                    (advanced.referee_abstain as f64 * 100.0) / rr
                )
            } else {
                String::new()
            },
            advanced.referee_fail,
            (advanced.referee_fail as f64 * 100.0) / rr,
            if advanced.referee_other > 0 {
                format!(" · {} other", advanced.referee_other)
            } else {
                String::new()
            },
            advanced.referee_retries,
        ));
    }
    if let (Some(all_per), Some(nc_per)) = (
        advanced.tokens_per_clean_claim,
        advanced.non_cached_tokens_per_clean_claim,
    ) {
        out.push_str(&format!(
            "- **Efficiency:** {} total tokens / clean claim ({} non-cached input+output / clean claim)\n",
            format_tokens(all_per),
            format_tokens(nc_per),
        ));
    }

    out.push_str(
        "\n#### By task, model, and effort\n\n\
         | Task | Model | Effort | Runs | Reqs | Input | Cache W | Cache R | Output | Avg | Outcomes |\n\
         | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |\n",
    );
    for b in &summary.buckets {
        let b_avg = if b.runs > 0 {
            b.total_wall_ms / b.runs as u64
        } else {
            0
        };
        let outcomes = b
            .outcomes
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| {} | `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            b.task_type,
            b.model,
            b.effort,
            b.runs,
            b.requests,
            format_tokens(b.input_tokens),
            format_tokens(b.cache_write_tokens),
            format_tokens(b.cache_read_tokens),
            format_tokens(b.output_tokens),
            format_duration_ms(b_avg),
            outcomes,
        ));
    }

    if !advanced.by_task.is_empty() {
        out.push_str(
            "\n#### Task efficiency & latency\n\n\
             | Task | Runs | Reqs | Multi-req | Cache hit | Total | p50 | p95 | Input | Output |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
        );
        for t in &advanced.by_task {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {:.1}% | {} | {} | {} | {} | {} |\n",
                t.task_type,
                t.runs,
                t.requests,
                t.multi_request_runs,
                t.cache_read_pct,
                format_duration_ms(t.latency.total_wall_ms),
                format_duration_ms(t.latency.p50_wall_ms),
                format_duration_ms(t.latency.p95_wall_ms),
                format_tokens(t.input_tokens),
                format_tokens(t.output_tokens),
            ));
        }
    }

    if !advanced.card_hotspots.is_empty() {
        out.push_str(
            "\n#### Top card hotspots\n\n\
             | Target | Runs | Ref / Dev | Input | Cache R | Output | Total tokens | Wall | Outcomes |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |\n",
        );
        for c in advanced.card_hotspots.iter().take(10) {
            let outcomes = c
                .outcomes
                .iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "| `{}` | {} | {} / {} | {} | {} | {} | {} | {} | {} |\n",
                c.target,
                c.runs,
                c.referee_runs,
                c.dev_runs,
                format_tokens(c.input_tokens),
                format_tokens(c.cache_read_tokens),
                format_tokens(c.output_tokens),
                format_tokens(c.total_tokens),
                format_duration_ms(c.total_wall_ms),
                outcomes,
            ));
        }
    }

    if advanced.daily.len() > 1 {
        out.push_str(
            "\n#### Daily activity (UTC)\n\n\
             | Date | Runs | Input | Cache W | Cache R | Output | Wall |\n\
             | --- | ---: | ---: | ---: | ---: | ---: | ---: |\n",
        );
        for d in &advanced.daily {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                d.date_utc,
                d.runs,
                format_tokens(d.input_tokens),
                format_tokens(d.cache_write_tokens),
                format_tokens(d.cache_read_tokens),
                format_tokens(d.output_tokens),
                format_duration_ms(d.total_wall_ms),
            ));
        }
    }

    out
}

pub fn render_stats_table(summary: &LedgerSummary, thread_filter: Option<&str>) -> String {
    if summary.total_runs == 0 {
        return match thread_filter {
            Some(t) => {
                format!("No local run ledger entries found for thread `{t}` in `.ledger/runs/`.\n")
            }
            None => "No local run ledger entries found in `.ledger/runs/` yet.\n".to_string(),
        };
    }

    let mut out = String::new();
    match thread_filter {
        Some(t) => out.push_str(&format!("== Local run stats (thread `{t}`) ==\n")),
        None => out.push_str("== Local run stats (.ledger/runs/) ==\n"),
    }
    out.push_str(&format!(
        "{:<18} {:<24} {:<8} {:>4} {:>4} {:>8} {:>8} {:>8} {:>8} {:>7}  {}\n",
        "TASK",
        "MODEL",
        "EFFORT",
        "RUNS",
        "REQS",
        "INPUT",
        "CACHE_W",
        "CACHE_R",
        "OUTPUT",
        "AVG_MS",
        "OUTCOMES"
    ));
    for b in &summary.buckets {
        let avg_ms = if b.runs > 0 {
            b.total_wall_ms / b.runs as u64
        } else {
            0
        };
        let outcomes = b
            .outcomes
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str(&format!(
            "{:<18} {:<24} {:<8} {:>4} {:>4} {:>8} {:>8} {:>8} {:>8} {:>7}  {}\n",
            b.task_type,
            b.model,
            b.effort,
            b.runs,
            b.requests,
            format_tokens(b.input_tokens),
            format_tokens(b.cache_write_tokens),
            format_tokens(b.cache_read_tokens),
            format_tokens(b.output_tokens),
            avg_ms,
            outcomes
        ));
    }
    let avg_total_ms = if summary.total_runs > 0 {
        summary.total_wall_ms / summary.total_runs as u64
    } else {
        0
    };
    out.push_str(&format!(
        "Total: {} run(s), {} request(s), input={}, cache_write={}, cache_read={}, output={}, avg={}ms\n",
        summary.total_runs,
        summary.total_requests,
        format_tokens(summary.total_input_tokens),
        format_tokens(summary.total_cache_write_tokens),
        format_tokens(summary.total_cache_read_tokens),
        format_tokens(summary.total_output_tokens),
        avg_total_ms
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CheckReceipt, EvidenceFile, HumanSignoff, RefereeRecord, RefereeVerdict, TokenUsage,
    };
    use tempfile::tempdir;

    #[test]
    fn writes_loads_and_summarizes_local_run_ledger() {
        let dir = tempdir().unwrap();
        let git_info = dir.path().join(".git/info");
        fs::create_dir_all(&git_info).unwrap();

        let inv1 = DriverInvocation {
            text: String::new(),
            requests: vec![TokenUsage {
                input_tokens: 1800,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 420,
                reasoning_tokens: 0,
            }],
            model: Some("claude-opus-4-6".into()),
            harness: "cli:claude".into(),
            wall_ms: 4200,
            warnings: Vec::new(),
            policy_flags: vec![
                "locked_down_referee".into(),
                "disable_prompt_caching".into(),
            ],
            finish_reason: None,
            executed_tool_calls: Vec::new(),
            denied_tool_calls: Vec::new(),
            reasoning_text: None,
            raw_stdout: None,
        };
        let e1 = build_ledger_entry(
            LedgerEntryInput {
                task_type: "referee",
                role: "referee",
                thread: "t1",
                card: Some("c1"),
                claim_hash_before: Some("h1"),
                claim_hash_after: Some("h1"),
                driver: "claude-code",
                effort: Some("high"),
                raw_outcome: "PASS",
            },
            &inv1,
        );
        let p1 = write_run_ledger_entry(dir.path(), &e1).unwrap();
        assert!(p1.is_file());

        // .git/info/exclude must contain .ledger/ automatically
        let exclude = fs::read_to_string(git_info.join("exclude")).unwrap();
        assert!(exclude.lines().any(|l| l.trim() == ".ledger/"));

        let inv2 = DriverInvocation {
            text: String::new(),
            requests: vec![
                TokenUsage {
                    input_tokens: 2000,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 300,
                    reasoning_tokens: 0,
                },
                TokenUsage {
                    input_tokens: 500,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 100,
                    reasoning_tokens: 0,
                },
            ],
            model: Some("claude-opus-4-6".into()),
            harness: "cli:claude".into(),
            wall_ms: 5800,
            warnings: Vec::new(),
            policy_flags: vec!["parse_retry".into()],
            finish_reason: None,
            executed_tool_calls: Vec::new(),
            denied_tool_calls: Vec::new(),
            reasoning_text: None,
            raw_stdout: None,
        };
        let e2 = build_ledger_entry(
            LedgerEntryInput {
                task_type: "referee",
                role: "referee",
                thread: "t2",
                card: Some("c2"),
                claim_hash_before: Some("h2"),
                claim_hash_after: Some("h2"),
                driver: "claude-code",
                effort: Some("high"),
                raw_outcome: "GAP",
            },
            &inv2,
        );
        write_run_ledger_entry(dir.path(), &e2).unwrap();

        let all = load_run_ledger(dir.path(), None);
        assert_eq!(all.len(), 2);
        let sum = summarize_ledger(&all);
        assert_eq!(sum.total_runs, 2);
        assert_eq!(sum.total_requests, 3);
        assert_eq!(sum.total_input_tokens, 4300);
        assert_eq!(sum.total_output_tokens, 820);
        assert_eq!(sum.buckets.len(), 1);
        assert_eq!(sum.buckets[0].outcomes.get("PASS"), Some(&1));
        assert_eq!(sum.buckets[0].outcomes.get("GAP"), Some(&1));

        let table = render_stats_table(&sum, None);
        assert!(table.contains("claude-opus-4-6"));
        assert!(table.contains("PASS:1"));
        assert!(table.contains("GAP:1"));
        assert!(
            !table.contains('$'),
            "stats table must be token-first, no dollar costs"
        );

        let t1_only = load_run_ledger(dir.path(), Some("t1"));
        assert_eq!(t1_only.len(), 1);
        assert_eq!(t1_only[0].card.as_deref(), Some("c1"));

        let ws_stats = WorkspaceProgressStats {
            threads: 2,
            active_cards: 6,
            claims: 4,
            definitions: 1,
            examples: 1,
            clean_green: 2,
            passed_tainted: 1,
            referee_gap: 1,
            stale: 0,
            locked_statements: 2,
            bound_checks: 3,
            passing_checks: 3,
            checks_by_kind: CheckKindCounts {
                formal_passing: 1,
                formal_bound: 1,
                falsification_passing: 2,
                falsification_bound: 2,
                sanity_passing: 0,
                sanity_bound: 0,
            },
            multi_pass_refereed: 1,
            total_current_referee_passes: 3,
            ..Default::default()
        };
        let adv = compute_advanced_ledger_stats(&all, &sum, &ws_stats);
        assert_eq!(adv.referee_runs, 2);
        assert_eq!(adv.referee_pass, 1);
        assert_eq!(adv.referee_gap, 1);
        assert_eq!(adv.referee_retries, 1);
        assert_eq!(adv.latency.p50_wall_ms, 4200);
        assert_eq!(adv.latency.p95_wall_ms, 5800);
        assert_eq!(adv.latency.total_wall_ms, 10000);
        assert_eq!(adv.card_hotspots.len(), 2);
        assert_eq!(adv.card_hotspots[0].target, "t2/c2");
        assert!(adv.tokens_per_clean_claim.is_some());

        let md = render_stats_markdown("demo-math", "All threads (2)", &ws_stats, &sum, &adv);
        assert!(md.contains("### `demo-math` — All threads (2) (autocrank)"));
        assert!(md.contains("**2 / 4** (50%) claims clean green"));
        assert!(md.contains("formal (Lean) 1/1 · falsification 2/2"));
        assert!(md.contains("**Wall time:** total 10.0s · avg 5.0s · p50 4.2s · p95 5.8s"));
        assert!(md.contains("**Referee signal (2 runs):** 1 PASS (50%) · 1 GAP (50%)"));
        assert!(md.contains("1 retries"));
        assert!(md.contains("| referee | `claude-opus-4-6` | high | 2 | 3 |"));
        assert!(md.contains("#### Task efficiency & latency"));
        assert!(md.contains("#### Top card hotspots"));
        assert!(md.contains("| `t2/c2` |"));
        assert!(!md.contains('$'), "markdown stats must stay token-first");
    }

    #[test]
    fn git_info_exclude_handles_concurrent_writers_and_linked_worktrees() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.name", "Test"],
            vec!["config", "user.email", "test@example.com"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(&args)
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::write(root.join("README.md"), "hi\n").unwrap();
        for args in [vec!["add", "-A"], vec!["commit", "-m", "init"]] {
            assert!(
                std::process::Command::new("git")
                    .args(&args)
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let wt_dir = root.join(".wt-linked");
        assert!(
            std::process::Command::new("git")
                .args([
                    "worktree",
                    "add",
                    "-b",
                    "wt-test",
                    wt_dir.to_str().unwrap(),
                    "HEAD",
                ])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );

        let mut threads = Vec::new();
        for i in 0..8 {
            let p = if i % 2 == 0 {
                wt_dir.clone()
            } else {
                root.to_path_buf()
            };
            threads.push(std::thread::spawn(move || {
                ensure_ledger_git_exclude(&p);
                crate::git::ensure_git_info_exclude_entry(&p, ".autocrank/");
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let exclude = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
        assert_eq!(
            exclude.lines().filter(|l| l.trim() == ".ledger/").count(),
            1
        );
        assert_eq!(
            exclude
                .lines()
                .filter(|l| l.trim() == ".autocrank/")
                .count(),
            1
        );
    }

    #[test]
    fn workspace_progress_stats_compute_separates_falsified_from_broken_locks_and_covers_ledger_edges()
     {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "stats-compute", "t1", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_thread(root, "t2", "T2", "Q2", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_card(root, "t1", "def1", "Def 1", CardKind::Definition).unwrap();
        crate::workspace::create_card(root, "t1", "ex1", "Ex 1", CardKind::Example).unwrap();
        crate::workspace::create_card(root, "t1", "dead1", "Dead 1", CardKind::DeadEnd).unwrap();
        crate::workspace::create_card(root, "t1", "c-fail", "Failed Claim", CardKind::Claim)
            .unwrap();
        crate::workspace::create_card(root, "t2", "c-waived", "Waived Claim", CardKind::Claim)
            .unwrap();

        // Bind checks on c-fail (falsification fail) and c-waived (sanity pass) + break locks on
        // BOTH def1 (Definition) and c-fail (Falsified Claim) to verify zero double-counting!
        fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        fs::write(root.join("threads/t1/checks/fail.py"), "exit(1)\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/c-fail.md"),
            "+++\ntitle = \"Failed Claim\"\nkind = \"claim\"\n\n[[checks]]\nid = \"f1\"\nkind = \"falsification\"\npath = \"checks/fail.py\"\n+++\n\n## Statement\n\nInitial statement.\n\n## Proof\n\nDraft proof.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws0, "t1", "def1", false).unwrap();
        crate::workspace_ops::lock_card_statement(&ws0, "t1", "c-fail", false).unwrap();
        // Break BOTH locks!
        fs::write(
            root.join("threads/t1/cards/def1.md"),
            "+++\ntitle = \"Def 1\"\nkind = \"definition\"\n+++\n\n## Definition\n\nMutated def.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c-fail.md"),
            "+++\ntitle = \"Failed Claim\"\nkind = \"claim\"\n\n[[checks]]\nid = \"f1\"\nkind = \"falsification\"\npath = \"checks/fail.py\"\n+++\n\n## Statement\n\nMutated statement.\n\n## Proof\n\nDraft proof.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = crate::merkle::evaluate_workspace(&ws1);
        let fail_hash = eval1.card("t1", "c-fail").unwrap().merkle_hash.clone();
        let fail_spec = &ws1.card("t1", "c-fail").unwrap().frontmatter.checks[0];
        let fail_fh =
            crate::lean::compute_check_file_hash(&ws1.root, &ws1.threads["t1"].dir, fail_spec)
                .unwrap();
        let mut fail_ev = ws1.threads["t1"].evidence["c-fail"].clone();
        fail_ev.checks.insert(
            "f1".into(),
            CheckReceipt {
                check_id: "f1".into(),
                kind: CheckKind::Falsification,
                claim_hash: fail_hash,
                file_hash: fail_fh,
                spec_hash: Some(fail_spec.spec_hash()),
                failure_kind: None,
                passed: false,
                exit_code: 1,
                duration_ms: 5,
                ran_at: Utc::now(),
                stdout_tail: "cx".into(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                lean_import_hashes: Default::default(),
            },
        );
        ws1.save_evidence("t1", "c-fail", &fail_ev).unwrap();

        // Waived GAP + multi-pass referee on t2/c-waived.
        let waived_hash = eval1.card("t2", "c-waived").unwrap().merkle_hash.clone();
        let gap_rec = RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: waived_hash.clone(),
            reviewer: "r1".into(),
            driver: Some("d1".into()),
            model: Some("m1".into()),
            model_family: Some("claude".into()),
            effort: None,
            notes: "minor gap".into(),
            recorded_at: Utc::now(),
            check_file_hashes: Default::default(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let gap_fh = gap_rec.finding_hash();
        let pass_rec = RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: waived_hash.clone(),
            reviewer: "r2".into(),
            driver: Some("d2".into()),
            model: Some("m2".into()),
            model_family: Some("codex".into()),
            effort: None,
            notes: "ok".into(),
            recorded_at: Utc::now(),
            check_file_hashes: Default::default(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let mut w_ev = EvidenceFile::default();
        w_ev.record_referee_pass(gap_rec);
        w_ev.record_referee_pass(pass_rec);
        w_ev.human_signoff = Some(HumanSignoff {
            claim_hash: waived_hash,
            note: "accepted gap".into(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: Some(gap_fh),
            waived_referee_gap_hashes: Vec::new(),
        });
        ws1.save_evidence("t2", "c-waived", &w_ev).unwrap();

        // Write corrupt JSON + `.tmp` leftover under `.ledger/runs/` alongside real ABSTAIN/FAIL runs.
        let ledger_dir = root.join(".ledger/runs");
        fs::create_dir_all(&ledger_dir).unwrap();
        fs::write(ledger_dir.join("corrupt.json"), "{broken").unwrap();
        fs::write(ledger_dir.join("partial.json.tmp"), "{}").unwrap();
        for (idx, (th, outc)) in [("t1", "FAIL"), ("t2", "ABSTAIN")].into_iter().enumerate() {
            let inv = DriverInvocation {
                text: String::new(),
                requests: vec![TokenUsage {
                    input_tokens: 500,
                    cache_write_tokens: 0,
                    cache_read_tokens: 100,
                    output_tokens: 200,
                    reasoning_tokens: 0,
                }],
                model: Some("gpt-5.4".into()),
                harness: "cli:codex".into(),
                wall_ms: 1500 + (idx as u64) * 500,
                warnings: Vec::new(),
                policy_flags: Vec::new(),
                finish_reason: None,
                executed_tool_calls: Vec::new(),
                denied_tool_calls: Vec::new(),
                reasoning_text: None,
                raw_stdout: None,
            };
            let e = build_ledger_entry(
                LedgerEntryInput {
                    task_type: "referee",
                    role: "referee",
                    thread: th,
                    card: Some(if th == "t1" { "c-fail" } else { "c-waived" }),
                    claim_hash_before: Some("h"),
                    claim_hash_after: Some("h"),
                    driver: "codex-cli",
                    effort: Some("high"),
                    raw_outcome: outc,
                },
                &inv,
            );
            write_run_ledger_entry(root, &e).unwrap();
        }

        let ws2 = Workspace::load(root).unwrap();
        let eval2 = crate::merkle::evaluate_workspace(&ws2);
        let entries = load_run_ledger(root, None);
        assert_eq!(entries.len(), 2, "corrupt and .tmp files must be skipped");

        let all_stats = WorkspaceProgressStats::compute(&ws2, &eval2, None, &entries);
        assert_eq!(all_stats.threads, 2);
        assert_eq!(all_stats.claims, 2);
        assert_eq!(all_stats.definitions, 1);
        assert_eq!(all_stats.examples, 1);
        assert_eq!(all_stats.dead_ends, 1);
        assert_eq!(all_stats.falsified, 1);
        assert_eq!(all_stats.broken_locks, 2);
        assert_eq!(all_stats.waived_gaps, 1);
        assert_eq!(all_stats.multi_pass_refereed, 1);
        assert_eq!(all_stats.total_current_referee_passes, 2);
        assert_eq!(all_stats.checks_by_kind.falsification_bound, 1);
        assert_eq!(all_stats.checks_by_kind.falsification_passing, 0);

        // Thread-filtered rollup scopes cleanly to t1.
        let t1_stats = WorkspaceProgressStats::compute(&ws2, &eval2, Some("t1"), &entries);
        assert_eq!(t1_stats.threads, 1);
        assert_eq!(t1_stats.claims, 1);
        assert_eq!(t1_stats.falsified, 1);
        assert_eq!(t1_stats.broken_locks, 2);

        // Markdown stats must report `1 falsified` (NOT `3 falsified/broken`) alongside `2 locked statements (2 broken)`.
        let sum = summarize_ledger(&entries);
        let adv = compute_advanced_ledger_stats(&entries, &sum, &t1_stats);
        assert_eq!(adv.referee_fail, 1);
        assert_eq!(adv.referee_abstain, 1);
        assert!(adv.tokens_per_clean_claim.is_none());
        let md = render_stats_markdown("stats-compute", "t1", &t1_stats, &sum, &adv);
        assert!(md.contains("1 falsified,"), "{md}");
        assert!(!md.contains("3 falsified"), "{md}");
        assert!(md.contains("2 locked statements (2 broken)"), "{md}");

        // Empty table + formatter boundary checks.
        let empty_sum = summarize_ledger(&[]);
        assert!(render_stats_table(&empty_sum, None).contains("No local run ledger entries"));
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(5_800), "5.8k");
        assert_eq!(format_tokens(12_500), "12.5k");
        assert_eq!(format_tokens(2_500_000), "2.50M");
        assert_eq!(format_duration_ms(450), "450ms");
        assert_eq!(format_duration_ms(2_500), "2.5s");
        assert_eq!(format_duration_ms(125_000), "2m 5s");
        assert_eq!(format_duration_ms(3_720_000), "1h 2m");
    }

    #[test]
    fn stats_excludes_dead_ends_from_active_claims_while_preserving_ledger_telemetry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "dead-stats", "t1", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim)
            .unwrap();
        crate::workspace::create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim)
            .unwrap();
        crate::workspace::create_dead_end_card(
            root,
            "t1",
            crate::workspace::DeadEndCardSpec {
                title: "Branching Naive Bound",
                approach: "Direct bound.",
                obstruction: "Fails at n=2.",
                targets: vec!["main-thm".into()],
                explicit_slug: Some("dead-branch"),
                ..Default::default()
            },
        )
        .unwrap();
        crate::workspace::create_dead_end_card(
            root,
            "t1",
            crate::workspace::DeadEndCardSpec {
                title: "Thread-Wide Dead Idea",
                approach: "Global Fourier.",
                obstruction: "Non-abelian.",
                explicit_slug: Some("dead-global"),
                ..Default::default()
            },
        )
        .unwrap();
        write_run_ledger_entry(
            root,
            &RunLedgerEntry {
                schema_version: LEDGER_SCHEMA_VERSION,
                run_id: "run-dead-1".into(),
                recorded_at: chrono::Utc::now(),
                task_type: "referee".into(),
                role: "referee".into(),
                thread: "t1".into(),
                card: Some("dead-branch".into()),
                claim_hash_before: None,
                claim_hash_after: None,
                driver: "mock".into(),
                model: Some("mock-m".into()),
                effort: None,
                harness: "mock".into(),
                wall_ms: 420,
                raw_outcome: "FAIL".into(),
                policy_flags: vec![],
                cook_run_id: None,
                step: None,
                stop_reason: None,
                estimated_cost_usd: None,
                requests: vec![TokenUsage {
                    input_tokens: 1000,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 250,
                    reasoning_tokens: 0,
                }],
            },
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = crate::merkle::evaluate_workspace(&ws);
        let entries = load_run_ledger(root, Some("t1"));
        let stats = WorkspaceProgressStats::compute(&ws, &eval, Some("t1"), &entries);
        assert_eq!(stats.claims, 2);
        assert_eq!(stats.active_cards, 2);
        assert_eq!(stats.dead_ends, 2);
        let summary = summarize_ledger(&entries);
        assert_eq!(summary.total_runs, 1);
        assert_eq!(summary.total_input_tokens, 1000);
    }

    #[cfg(unix)]
    #[test]
    fn ledger_rejects_symlinked_runs_dir_and_leaf_files() {
        use std::os::unix::fs::symlink;
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let entry = RunLedgerEntry {
            schema_version: LEDGER_SCHEMA_VERSION,
            run_id: "sym-run-1".into(),
            recorded_at: chrono::Utc::now(),
            task_type: "referee".into(),
            role: "referee".into(),
            thread: "t1".into(),
            card: Some("c1".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "mock".into(),
            model: Some("mock-m".into()),
            effort: None,
            harness: "mock".into(),
            wall_ms: 10,
            raw_outcome: "PASS".into(),
            policy_flags: vec![],
            requests: vec![],
            cook_run_id: None,
            step: None,
            stop_reason: None,
            estimated_cost_usd: None,
        };

        // Symlinked `.ledger` directory must fail closed on write and return empty on load.
        symlink(outside.path(), ws.path().join(".ledger")).unwrap();
        assert!(
            write_run_ledger_entry(ws.path(), &entry).is_err(),
            "symlinked .ledger must be rejected"
        );
        assert!(
            !outside.path().join("runs").exists(),
            "must not create dirs outside workspace"
        );
        assert!(load_run_ledger(ws.path(), None).is_empty());

        // Real `.ledger/runs` with a symlinked leaf JSON file must skip the symlinked entry.
        fs::remove_file(ws.path().join(".ledger")).unwrap();
        let written = write_run_ledger_entry(ws.path(), &entry).unwrap();
        let outside_json = outside.path().join("injected.json");
        fs::write(&outside_json, fs::read(&written).unwrap()).unwrap();
        symlink(
            &outside_json,
            ws.path().join(".ledger/runs/injected-link.json"),
        )
        .unwrap();
        let loaded = load_run_ledger(ws.path(), None);
        assert_eq!(loaded.len(), 1, "symlinked leaf JSON must be ignored");
    }
}
