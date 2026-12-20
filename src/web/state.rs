use super::types::{AccessMode, ActiveJobInfo, PageChrome, SwarmStripSummary, SyncWebReport};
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
    _bg_guard: crate::subprocess::BgTaskGuard,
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
    /// Serializes Research Lab note saves, trail spawns, figure reverts, and crystallize applies.
    pub notes_lock: Arc<AsyncMutex<()>>,
    /// Caps concurrent exploratory `notes/scripts/*` executions from Research Lab to 2.
    pub lab_script_sem: Arc<tokio::sync::Semaphore>,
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
    shutdown_tx: watch::Sender<bool>,
    bg_tasks: crate::subprocess::ActiveTaskTracker,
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
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let bg_tasks = crate::subprocess::ActiveTaskTracker::new();
        Self {
            root,
            mode,
            csrf_token,
            allowed_hosts,
            evidence_lock: Arc::new(AsyncMutex::new(())),
            sync_lock: Arc::new(AsyncMutex::new(())),
            manuscript_lock: Arc::new(AsyncMutex::new(())),
            notes_lock: Arc::new(AsyncMutex::new(())),
            lab_script_sem: Arc::new(tokio::sync::Semaphore::new(2)),
            manuscript_history: Mutex::new(crate::manuscript::ManuscriptHistoryStore::default()),
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            active_jobs: Mutex::new(HashMap::new()),
            active_referees: Mutex::new(HashMap::new()),
            swarm: Arc::new(crate::swarm::SwarmManager::with_lifecycle(
                shutdown_rx,
                bg_tasks.clone(),
            )),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
            shutdown_tx,
            bg_tasks,
            workspace_cache: Mutex::new(None),
            sync_indicator_cache: Mutex::new(None),
        }
    }

    pub(crate) fn shutdown_rx(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Initiate graceful server shutdown: close all SSE streams, signal all cancellable jobs,
    /// and cancel any active swarm wave.
    pub(crate) fn begin_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        {
            let guard = lock_jobs(self);
            for id in &guard.0 {
                if let Some(rec) = guard.1.get(id)
                    && rec.tx.is_some()
                    && let Some(ref cancel_tx) = rec.cancel_tx
                {
                    let _ = cancel_tx.send(true);
                }
            }
        }
        self.swarm.begin_shutdown();
    }

    pub(crate) async fn wait_for_bg_tasks(&self, timeout: std::time::Duration) -> bool {
        self.bg_tasks.wait_zero(timeout).await
    }

    /// Run an async mutation on a detached, shutdown-tracked Tokio task so client disconnects
    /// never drop held `sync_lock`/`evidence_lock` guards while Git or disk writes are in flight.
    pub(crate) async fn run_detached<T, Fut>(&self, fut: Fut) -> Result<T, tokio::task::JoinError>
    where
        T: Send + 'static,
        Fut: std::future::Future<Output = T> + Send + 'static,
    {
        let bg_guard = self.bg_tasks.track();
        tokio::spawn(async move {
            let _bg_guard = bg_guard;
            fut.await
        })
        .await
    }

    /// Run a blocking `.evidence/` or card/excerpt mutation inside a detached task that owns
    /// `evidence_lock` across the entire `spawn_blocking` call.
    pub(crate) async fn run_evidence_blocking<T, F>(
        &self,
        f: F,
    ) -> Result<T, tokio::task::JoinError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let ev_lock = Arc::clone(&self.evidence_lock);
        self.run_detached(async move {
            let _ev_guard = ev_lock.lock().await;
            tokio::task::spawn_blocking(f).await
        })
        .await?
    }

    pub(crate) fn invalidate_workspace_cache(&self) {
        *self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn cached_workspace(&self) -> anyhow::Result<Arc<CachedWorkspace>> {
        let fp = super::fingerprint::workspace_fingerprint(&self.root);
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

#[cfg(test)]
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
    let bg_guard = state.bg_tasks.track();
    {
        let mut guard = lock_jobs(state);
        if *state.shutdown_tx.borrow()
            && let Some(ref ctx) = cancel_tx
        {
            let _ = ctx.send(true);
        }
        let (ref mut order, ref mut map) = *guard;
        while order.len() >= MAX_JOBS_RETAINED {
            if let Some(pos) = order
                .iter()
                .position(|id| map.get(id).is_none_or(|rec| rec.tx.is_none()))
            {
                if let Some(old) = order.remove(pos) {
                    map.remove(&old);
                }
            } else {
                break;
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
        _bg_guard: bg_guard,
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

pub fn generate_csrf_token() -> String {
    let mut buf = [0u8; 24];
    #[expect(
        clippy::expect_used,
        reason = "cannot safely mint CSRF tokens if OS CSPRNG fails"
    )]
    getrandom::fill(&mut buf).expect("OS RNG failed");
    hex::encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_job_record_evicts_finished_jobs_before_active_ones() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(AppState::new(
            dir.path().to_path_buf(),
            AccessMode::LocalEdit,
            "tok".into(),
            vec!["127.0.0.1".into()],
        ));
        let (_active_guard, _rx) = register_cancellable_job(&state, "active-job".into());
        for i in 0..(MAX_JOBS_RETAINED + 5) {
            let guard = register_job(&state, format!("done-{i}"));
            drop(guard);
        }
        let guard = lock_jobs(&state);
        assert!(
            guard.1.contains_key("active-job"),
            "active job must not be evicted while finished jobs exist"
        );
        assert!(guard.1["active-job"].cancel_tx.is_some());
    }

    #[tokio::test]
    async fn shutdown_cancels_jobs_terminates_backpressured_sse_and_detached_locks_survive_drop() {
        use http_body_util::BodyExt;
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(AppState::new(
            dir.path().to_path_buf(),
            AccessMode::LocalEdit,
            "tok".into(),
            vec!["127.0.0.1".into()],
        ));

        // 1. Detached lock survives client future cancellation until inner work completes.
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let st_det = Arc::clone(&state);
        let req_fut = tokio::spawn(async move {
            st_det
                .run_evidence_blocking(move || {
                    let _ = started_tx.send(());
                    let _ = release_rx.blocking_recv();
                })
                .await
        });
        started_rx.await.unwrap();
        // Simulate HTTP client disconnect by aborting the outer request future.
        req_fut.abort();
        let _ = req_fut.await;
        // `evidence_lock` MUST still be held by the detached blocking task!
        assert!(
            state.evidence_lock.try_lock().is_err(),
            "evidence_lock must remain held after caller future drops"
        );
        let _ = release_tx.send(());
        assert!(
            state
                .wait_for_bg_tasks(std::time::Duration::from_secs(2))
                .await,
            "detached task must finish cleanly once released"
        );
        assert!(state.evidence_lock.try_lock().is_ok());

        // 2. Backpressured SSE stream (>256 lines unread) terminates promptly on begin_shutdown().
        let (_job_guard, rx_before) = register_cancellable_job(&state, "live-1".into());
        let (btx, brx) = broadcast::channel::<String>(16);
        let history: Vec<String> = (0..400).map(|i| format!("line-{i}")).collect();
        let resp = crate::web::handlers::jobs::stream_broadcast_logs(
            history,
            Some(brx),
            false,
            state.shutdown_rx(),
        );
        // Yield so the SSE producer fills the 256-slot mpsc buffer and blocks on send().
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        state.begin_shutdown();
        assert!(
            *rx_before.borrow(),
            "begin_shutdown must cancel active jobs"
        );
        drop(btx);
        // Drain the response body and confirm EOF arrives promptly (never hangs).
        let collected = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            resp.into_body().collect(),
        )
        .await
        .expect("backpressured SSE stream must close promptly on shutdown")
        .unwrap();
        assert!(!collected.to_bytes().is_empty());

        // 3. Post-shutdown TOCTOU guard: jobs registered after begin_shutdown start pre-cancelled.
        let (_post_guard, rx_after) = register_cancellable_job(&state, "post-shutdown".into());
        assert!(
            *rx_after.borrow(),
            "jobs registered after begin_shutdown must start pre-cancelled"
        );
    }
}
