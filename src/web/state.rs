use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

pub(crate) const MAX_JOBS_RETAINED: usize = 50;
pub(crate) const MAX_JOB_LOG_LINES: usize = 4_000;
pub(crate) const MAX_JOB_LOG_BYTES: usize = 2 * 1024 * 1024;
static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_job_id(prefix: &str) -> String {
    let seq = JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", chrono::Utc::now().timestamp_millis())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    LocalEdit,
    ReadOnly,
    StaticExport { include_pdfs: bool },
}

impl AccessMode {
    pub fn is_read_only(self) -> bool {
        matches!(self, AccessMode::ReadOnly | AccessMode::StaticExport { .. })
    }

    pub fn is_static_export(self) -> bool {
        matches!(self, AccessMode::StaticExport { .. })
    }

    pub fn static_omits_library_pdfs(self) -> bool {
        matches!(
            self,
            AccessMode::StaticExport {
                include_pdfs: false
            }
        )
    }
}

/// Compact SSR summary for the global `#swarm-strip` bar so active or undismissed cook/swarm
/// waves render pre-paint without shifting the workspace down after an async status fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmStripSummary {
    pub tone: &'static str,
    pub churning: bool,
    pub title: String,
    pub meta: String,
}

impl SwarmStripSummary {
    pub fn from_snapshot(run: &crate::swarm::SwarmRunSnapshot) -> Option<Self> {
        use crate::swarm::SwarmCardPhase as P;
        if run.cards.is_empty() {
            return None;
        }
        let total = run.cards.len();
        let (mut active_ct, mut done_ct, mut landed_ct, mut passed_ct, mut review_ct) =
            (0, 0, 0, 0, 0);
        let (
            mut gap_ct,
            mut abstained_ct,
            mut conflict_ct,
            mut falsified_ct,
            mut failed_ct,
            mut cancelled_ct,
        ) = (0, 0, 0, 0, 0, 0);
        for c in &run.cards {
            if c.phase.is_active() {
                active_ct += 1;
            } else {
                done_ct += 1;
                match c.phase {
                    P::Landed => landed_ct += 1,
                    P::Passed => passed_ct += 1,
                    P::ReviewRequired => review_ct += 1,
                    P::Gap => gap_ct += 1,
                    P::Abstained => abstained_ct += 1,
                    P::Conflict => conflict_ct += 1,
                    P::Falsified => falsified_ct += 1,
                    P::Failed => failed_ct += 1,
                    P::Cancelled => cancelled_ct += 1,
                    _ => {}
                }
            }
        }
        let is_single = total == 1;
        let single_card = if is_single {
            if !run.cards[0].card.is_empty() {
                run.cards[0].card.as_str()
            } else if !run.cards[0].key.is_empty() {
                run.cards[0].key.as_str()
            } else {
                "card"
            }
        } else {
            ""
        };
        let single_open_up = is_single && !run.cards[0].open_upstream_deps.is_empty();
        if run.active {
            return Some(Self {
                tone: "live",
                churning: true,
                title: if is_single {
                    format!("Cooking {single_card}")
                } else {
                    "Cooking frontier".to_string()
                },
                meta: format!("{active_ct} active \u{00b7} {done_ct}/{total} done"),
            });
        }
        let ok_ct = landed_ct + passed_ct;
        if ok_ct == total {
            let meta = if landed_ct == total {
                if single_open_up {
                    "landed (DEPS)".to_string()
                } else {
                    format!("{landed_ct}/{total} landed")
                }
            } else if passed_ct == total {
                if single_open_up {
                    "passed (DEPS)".to_string()
                } else {
                    format!("{passed_ct}/{total} passed")
                }
            } else {
                format!("{landed_ct} landed \u{00b7} {passed_ct} passed")
            };
            return Some(Self {
                tone: "success",
                churning: false,
                title: if is_single {
                    format!("Cook complete \u{00b7} {single_card}")
                } else {
                    "Cook complete".to_string()
                },
                meta,
            });
        }
        let mut summary = Vec::new();
        for (n, lbl) in [
            (landed_ct, "landed"),
            (passed_ct, "passed"),
            (review_ct, "review"),
            (falsified_ct, "falsified"),
            (failed_ct, "failed"),
            (gap_ct, "gap"),
            (abstained_ct, "abstained"),
            (conflict_ct, "conflict"),
        ] {
            if n > 0 {
                summary.push(format!("{n} {lbl}"));
            }
        }
        if cancelled_ct > 0 && cancelled_ct < total {
            summary.push(format!("{cancelled_ct} cancelled"));
        }
        if failed_ct > 0 || falsified_ct > 0 {
            return Some(Self {
                tone: "error",
                churning: false,
                title: if is_single {
                    format!("Cook failed \u{00b7} {single_card}")
                } else {
                    "Cook failed".to_string()
                },
                meta: summary.join(" \u{00b7} "),
            });
        }
        if review_ct > 0 || gap_ct > 0 || abstained_ct > 0 || conflict_ct > 0 {
            let title = if review_ct > 0 {
                "Cook finished \u{00b7} review required"
            } else {
                "Cook finished \u{00b7} needs attention"
            };
            return Some(Self {
                tone: "warning",
                churning: false,
                title: title.to_string(),
                meta: summary.join(" \u{00b7} "),
            });
        }
        Some(Self {
            tone: "muted",
            churning: false,
            title: if is_single {
                format!("Cook cancelled \u{00b7} {single_card}")
            } else {
                "Cook cancelled".to_string()
            },
            meta: format!("{ok_ct}/{total} completed"),
        })
    }
}

/// Per-request shell chrome passed into full-page SSR renderers so `page_shell`
/// stays pure with zero blocking Git subprocesses on Tokio worker threads.
#[derive(Debug, Clone)]
pub struct PageChrome<'a> {
    pub mode: AccessMode,
    pub csrf_token: &'a str,
    pub sync_indicator: crate::sync::SyncNavIndicator,
    pub swarm_strip: Option<SwarmStripSummary>,
}

impl<'a> PageChrome<'a> {
    pub const fn new(
        mode: AccessMode,
        csrf_token: &'a str,
        sync_indicator: crate::sync::SyncNavIndicator,
    ) -> Self {
        Self {
            mode,
            csrf_token,
            sync_indicator,
            swarm_strip: None,
        }
    }

    pub fn with_swarm_strip(mut self, swarm_strip: Option<SwarmStripSummary>) -> Self {
        self.swarm_strip = swarm_strip;
        self
    }

    pub const fn local_edit(
        csrf_token: &'a str,
        sync_indicator: crate::sync::SyncNavIndicator,
    ) -> Self {
        Self::new(AccessMode::LocalEdit, csrf_token, sync_indicator)
    }

    pub const fn static_export(include_pdfs: bool) -> Self {
        Self::new(
            AccessMode::StaticExport { include_pdfs },
            "",
            crate::sync::SyncNavIndicator::Clean,
        )
    }
}

#[derive(Debug, Clone)]
pub struct SyncWebReport {
    pub ok: bool,
    pub headline: String,
    pub committed_message: Option<String>,
    pub auto_resolved: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped_files: Vec<(String, String)>,
    pub changelog: crate::sync::SyncChangelog,
}

pub(crate) struct JobRecord {
    pub lines: Vec<String>,
    pub bytes: usize,
    pub truncated: bool,
    pub tx: Option<broadcast::Sender<String>>,
    pub cancel_tx: Option<watch::Sender<bool>>,
}
pub(crate) type JobStore = (VecDeque<String>, HashMap<String, JobRecord>);

pub(crate) struct JobFinishGuard {
    state: Arc<AppState>,
    job_id: String,
}

impl Drop for JobFinishGuard {
    fn drop(&mut self) {
        let mut guard = lock_jobs(&self.state);
        if let Some(rec) = guard.1.get_mut(&self.job_id) {
            rec.tx = None;
            rec.cancel_tx = None;
        }
    }
}

pub(crate) struct ActiveJobKeyGuard {
    state: Arc<AppState>,
    key: String,
    job_id: String,
}

impl Drop for ActiveJobKeyGuard {
    fn drop(&mut self) {
        let mut active = self
            .state
            .active_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active.get(&self.key).is_some_and(|id| id == &self.job_id) {
            active.remove(&self.key);
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ActiveJobInfo {
    pub job_id: String,
    /// Mono stage code (e.g. `"REF"`, `"REF 2"`, `"CHK"`).
    pub stage_code: String,
    /// Raw driver or model identifier (formatted short vs full at view time).
    pub model_raw: String,
    /// Unix epoch milliseconds when the job started.
    pub started_ms: i64,
}

impl ActiveJobInfo {
    pub fn new(job_id: String, stage_code: String, model_raw: String) -> Self {
        Self {
            job_id,
            stage_code,
            model_raw,
            started_ms: chrono::Utc::now().timestamp_millis(),
        }
    }
}

impl From<String> for ActiveJobInfo {
    fn from(job_id: String) -> Self {
        Self::new(job_id, "REF".to_string(), "referee".to_string())
    }
}

impl From<&str> for ActiveJobInfo {
    fn from(job_id: &str) -> Self {
        Self::from(job_id.to_string())
    }
}

type LibrarySnapshotEntry = (
    Arc<crate::web::views::LibraryWorkspaceSnapshot>,
    String,
    Arc<[u8]>,
);
type LibrarySnapshotCache = HashMap<(String, bool), LibrarySnapshotEntry>;
type SourceDetailCache =
    HashMap<(String, String, bool), Option<Arc<crate::web::views::SourceDetailPayload>>>;
type FidelityAutoLabelCache = HashMap<(String, String, Option<String>), Option<String>>;

/// Cached parsed workspace + lazily computed Merkle evaluation, drivers, library snapshots,
/// source details, and per-card fidelity auto-labels, keyed by `workspace_fingerprint(&root)`.
pub(crate) struct CachedWorkspace {
    pub fingerprint: u64,
    pub ws: Arc<crate::workspace::Workspace>,
    eval: OnceLock<Arc<crate::merkle::WorkspaceEvaluation>>,
    drivers: OnceLock<Arc<crate::drivers::DriversFile>>,
    library_snapshots: Mutex<LibrarySnapshotCache>,
    source_details: Mutex<SourceDetailCache>,
    fidelity_auto_labels: Mutex<FidelityAutoLabelCache>,
}

impl CachedWorkspace {
    fn new(fingerprint: u64, ws: crate::workspace::Workspace) -> Self {
        Self {
            fingerprint,
            ws: Arc::new(ws),
            eval: OnceLock::new(),
            drivers: OnceLock::new(),
            library_snapshots: Mutex::new(HashMap::new()),
            source_details: Mutex::new(HashMap::new()),
            fidelity_auto_labels: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn eval(&self) -> Arc<crate::merkle::WorkspaceEvaluation> {
        Arc::clone(
            self.eval
                .get_or_init(|| Arc::new(crate::merkle::evaluate_workspace(&self.ws))),
        )
    }

    pub(crate) fn drivers(&self) -> Arc<crate::drivers::DriversFile> {
        Arc::clone(self.drivers.get_or_init(|| {
            Arc::new(crate::drivers::load_drivers(&self.ws.root).unwrap_or_default())
        }))
    }

    fn library_snapshot_entry(
        &self,
        td: &crate::workspace::ThreadData,
        mode: AccessMode,
    ) -> LibrarySnapshotEntry {
        let key = (td.slug.clone(), mode.is_read_only());
        if let Some(hit) = self
            .library_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let eval = self.eval();
        let snap = Arc::new(crate::web::views::build_library_snapshot_with_eval(
            &self.ws, &eval, td, mode, 0,
        ));
        let etag = format!("\"{}\"", snap.version_etag);
        let json: Arc<[u8]> = serde_json::to_vec(snap.as_ref())
            .unwrap_or_else(|_| b"{}".to_vec())
            .into();
        let entry = (snap, etag, json);
        self.library_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, entry.clone());
        entry
    }

    pub(crate) fn library_snapshot(
        &self,
        td: &crate::workspace::ThreadData,
        mode: AccessMode,
    ) -> Arc<crate::web::views::LibraryWorkspaceSnapshot> {
        self.library_snapshot_entry(td, mode).0
    }

    pub(crate) fn library_snapshot_json(
        &self,
        td: &crate::workspace::ThreadData,
        mode: AccessMode,
    ) -> (String, Arc<[u8]>) {
        let (_, etag, json) = self.library_snapshot_entry(td, mode);
        (etag, json)
    }

    pub(crate) fn source_detail(
        &self,
        td: &crate::workspace::ThreadData,
        sid: &str,
        mode: AccessMode,
    ) -> Option<Arc<crate::web::views::SourceDetailPayload>> {
        let key = (sid.to_string(), td.slug.clone(), mode.is_read_only());
        if let Some(hit) = self
            .source_details
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let built =
            crate::web::views::build_source_detail(&self.ws, td, sid, mode, 0).map(Arc::new);
        self.source_details
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, built.clone());
        built
    }

    pub(crate) fn fidelity_auto_label(&self, thread: &str, card: &str) -> Option<String> {
        let head_oid = crate::git::read_head_oid_fast(&self.ws.root);
        let key = (thread.to_string(), card.to_string(), head_oid);
        if let Some(hit) = self
            .fidelity_auto_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let computed = crate::referee::resolve_fidelity_auto_label(&self.ws, thread, card, 15);
        self.fidelity_auto_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, computed.clone());
        computed
    }
}

pub struct AppState {
    pub root: PathBuf,
    pub mode: AccessMode,
    pub csrf_token: String,
    pub allowed_hosts: Vec<String>,
    /// Serializes writes to `.evidence/` across concurrent async checks and web actions.
    pub evidence_lock: Arc<AsyncMutex<()>>,
    /// Serializes Git sync and Swarm landing operations independently from `.evidence/` check runs.
    pub sync_lock: Arc<AsyncMutex<()>>,
    /// Serializes manuscript file mutations and Undo/Redo snapshots per server instance.
    pub manuscript_lock: Arc<AsyncMutex<()>>,
    pub manuscript_history: Mutex<crate::manuscript::ManuscriptHistoryStore>,
    pub jobs: Mutex<JobStore>,
    /// Active non-referee background jobs (`"check:..."`, `"manuscript:..."` -> `job_id`) for dedup.
    pub active_jobs: Mutex<HashMap<String, String>>,
    /// Active background referee passes (`"thread/card" -> ActiveJobInfo`) for live Board/Workbench sweeps.
    pub active_referees: Mutex<HashMap<String, ActiveJobInfo>>,
    /// Single-wave "Swarm the Frontier" runtime state.
    pub swarm: Arc<crate::swarm::SwarmManager>,
    pub last_sync: Mutex<Option<SyncWebReport>>,
    pub last_probe: Mutex<Option<crate::sync::UpstreamProbe>>,
    workspace_cache: Mutex<Option<Arc<CachedWorkspace>>>,
    sync_indicator_cache: Mutex<Option<(String, String, crate::sync::SyncNavIndicator)>>,
}

impl AppState {
    pub fn new(
        root: PathBuf,
        mode: AccessMode,
        csrf_token: String,
        allowed_hosts: Vec<String>,
    ) -> Self {
        Self {
            root,
            mode,
            csrf_token,
            allowed_hosts,
            evidence_lock: Arc::new(AsyncMutex::new(())),
            sync_lock: Arc::new(AsyncMutex::new(())),
            manuscript_lock: Arc::new(AsyncMutex::new(())),
            manuscript_history: Mutex::new(crate::manuscript::ManuscriptHistoryStore::default()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            active_jobs: Mutex::new(HashMap::new()),
            active_referees: Mutex::new(HashMap::new()),
            swarm: Arc::new(crate::swarm::SwarmManager::new()),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
            workspace_cache: Mutex::new(None),
            sync_indicator_cache: Mutex::new(None),
        }
    }

    pub(crate) fn invalidate_workspace_cache(&self) {
        *self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn cached_workspace(&self) -> anyhow::Result<Arc<CachedWorkspace>> {
        let fp = crate::web::workspace_fingerprint(&self.root);
        if let Some(hit) = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.fingerprint == fp)
            .cloned()
        {
            return Ok(hit);
        }
        let ws = crate::workspace::Workspace::load(&self.root)?;
        let entry = Arc::new(CachedWorkspace::new(fp, ws));
        *self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&entry));
        Ok(entry)
    }

    pub async fn sync_indicator(&self) -> crate::sync::SyncNavIndicator {
        if self.mode.is_read_only() {
            return crate::sync::SyncNavIndicator::Clean;
        }
        match crate::sync::quick_sync_check_refs(&self.root) {
            crate::sync::QuickSyncRefState::Resolved(ind) => ind,
            crate::sync::QuickSyncRefState::NeedRevList {
                local_sha,
                remote_sha,
                remote_ref,
            } => {
                if let Some(cached) = self
                    .sync_indicator_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .filter(|(l, r, _)| l == &local_sha && r == &remote_sha)
                    .map(|(_, _, ind)| *ind)
                {
                    return cached;
                }
                let ind = crate::sync::count_behind_remote_ref_async(&self.root, &remote_ref).await;
                *self
                    .sync_indicator_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((local_sha, remote_sha, ind));
                ind
            }
        }
    }

    pub fn swarm_strip_summary(&self) -> Option<SwarmStripSummary> {
        if self.mode.is_read_only() {
            return None;
        }
        self.swarm
            .snapshot()
            .as_ref()
            .and_then(SwarmStripSummary::from_snapshot)
    }

    pub async fn page_chrome(&self) -> PageChrome<'_> {
        let sync_indicator = self.sync_indicator().await;
        PageChrome::new(self.mode, &self.csrf_token, sync_indicator)
            .with_swarm_strip(self.swarm_strip_summary())
    }

    pub fn manuscript_history_summary(
        &self,
        slug: &str,
    ) -> crate::manuscript::ManuscriptHistorySummary {
        if self.mode.is_read_only() {
            return crate::manuscript::ManuscriptHistorySummary::default();
        }
        self.manuscript_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary(slug)
    }
}

pub(crate) fn snapshot_active_referees(state: &AppState) -> BTreeMap<String, String> {
    let guard = state
        .active_referees
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .filter(|(k, _)| !k.starts_with("fidelity:"))
        .map(|(k, v)| (k.clone(), v.job_id.clone()))
        .collect()
}

pub(crate) fn snapshot_active_referee_details(state: &AppState) -> BTreeMap<String, ActiveJobInfo> {
    let guard = state
        .active_referees
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .filter(|(k, _)| !k.starts_with("fidelity:"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub(crate) fn lock_jobs(state: &AppState) -> std::sync::MutexGuard<'_, JobStore> {
    state.jobs.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn try_claim_active_job(
    state: &Arc<AppState>,
    key: String,
    new_job_id: &str,
) -> Result<ActiveJobKeyGuard, String> {
    let mut active = state.active_jobs.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = active.get(&key) {
        return Err(existing.clone());
    }
    active.insert(key.clone(), new_job_id.to_string());
    Ok(ActiveJobKeyGuard {
        state: Arc::clone(state),
        key,
        job_id: new_job_id.to_string(),
    })
}

pub(crate) fn is_job_running(state: &AppState, job_id: &str) -> bool {
    lock_jobs(state)
        .1
        .get(job_id)
        .is_some_and(|rec| rec.tx.is_some())
}

pub(crate) fn is_job_cancellable(state: &AppState, job_id: &str) -> bool {
    lock_jobs(state)
        .1
        .get(job_id)
        .is_some_and(|rec| rec.tx.is_some() && rec.cancel_tx.is_some())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobCancelOutcome {
    Signalled,
    AlreadyCancelled,
    NotRunning,
    NotCancellable,
    NotFound,
}

pub(crate) fn cancel_job(state: &AppState, job_id: &str) -> JobCancelOutcome {
    let outcome = {
        let guard = lock_jobs(state);
        match guard.1.get(job_id) {
            None => JobCancelOutcome::NotFound,
            Some(rec) if rec.tx.is_none() => JobCancelOutcome::NotRunning,
            Some(rec) => match rec.cancel_tx.as_ref() {
                None => JobCancelOutcome::NotCancellable,
                Some(cancel_tx) => {
                    if *cancel_tx.borrow() {
                        JobCancelOutcome::AlreadyCancelled
                    } else {
                        let _ = cancel_tx.send(true);
                        JobCancelOutcome::Signalled
                    }
                }
            },
        }
    };
    if outcome == JobCancelOutcome::Signalled {
        append_job_line(
            state,
            job_id,
            "[autocrank] cancellation requested ...".to_string(),
        );
    }
    outcome
}

fn insert_job_record(
    state: &Arc<AppState>,
    job_id: String,
    cancel_tx: Option<watch::Sender<bool>>,
) -> JobFinishGuard {
    let (tx, _) = broadcast::channel::<String>(256);
    {
        let mut guard = lock_jobs(state);
        let (ref mut order, ref mut map) = *guard;
        while order.len() >= MAX_JOBS_RETAINED {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
        order.push_back(job_id.clone());
        map.insert(
            job_id.clone(),
            JobRecord {
                lines: Vec::new(),
                bytes: 0,
                truncated: false,
                tx: Some(tx),
                cancel_tx,
            },
        );
    }
    JobFinishGuard {
        state: Arc::clone(state),
        job_id,
    }
}

pub(crate) fn register_job(state: &Arc<AppState>, job_id: String) -> JobFinishGuard {
    insert_job_record(state, job_id, None)
}

pub(crate) fn register_cancellable_job(
    state: &Arc<AppState>,
    job_id: String,
) -> (JobFinishGuard, watch::Receiver<bool>) {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let guard = insert_job_record(state, job_id, Some(cancel_tx));
    (guard, cancel_rx)
}

pub(crate) fn append_job_line(state: &AppState, job_id: &str, line: String) {
    let mut guard = lock_jobs(state);
    if let Some(rec) = guard.1.get_mut(job_id) {
        let is_terminal = line.starts_with("[done]") || line.starts_with("[error]");
        let at_cap = rec.lines.len() >= MAX_JOB_LOG_LINES
            || rec.bytes.saturating_add(line.len()) > MAX_JOB_LOG_BYTES;
        if is_terminal || !at_cap {
            rec.bytes = rec.bytes.saturating_add(line.len());
            rec.lines.push(line.clone());
        } else if !rec.truncated {
            rec.truncated = true;
            let notice = "[autocrank] ... buffered log output capped ...".to_string();
            rec.bytes = rec.bytes.saturating_add(notice.len());
            rec.lines.push(notice);
        }
        if let Some(ref tx) = rec.tx {
            let _ = tx.send(line);
        }
    }
}

pub(crate) fn spawn_job_stream_pump(
    state: Arc<AppState>,
    job_id: String,
) -> (broadcast::Sender<String>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = broadcast::channel::<String>(256);
    let handle = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(line) => append_job_line(&state, &job_id, line),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    (tx, handle)
}

pub(crate) fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn generate_csrf_token() -> String {
    let mut buf = [0u8; 24];
    #[expect(
        clippy::expect_used,
        reason = "cannot safely mint CSRF tokens if OS CSPRNG fails"
    )]
    getrandom::fill(&mut buf).expect("OS RNG failed");
    hex::encode(buf)
}

/// Escape serialized JSON for safe embedding inside `<script>` elements (blocking `</script>`,
/// `<!--`, and ES5 line-separator syntax breaks).
pub(crate) fn escape_json_for_script(raw: &str) -> String {
    raw.replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Serialize `value` as JSON safe for direct embedding inside `<script>` tags.
pub(crate) fn json_for_script<T: serde::Serialize>(value: &T) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    escape_json_for_script(&raw)
}
