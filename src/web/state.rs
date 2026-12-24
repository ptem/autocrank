use super::types::{AccessMode, ActiveJobInfo, PageChrome, SwarmStripSummary, SyncWebReport};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, OnceCell, broadcast, watch};

pub(crate) const MAX_JOBS_RETAINED: usize = 50;
pub(crate) const MAX_JOB_LOG_LINES: usize = 4_000;
pub(crate) const MAX_JOB_LOG_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_PDF_PAGE_CACHE_ENTRIES: usize = 256;
pub(crate) const MAX_SPOOL_READER_CACHE_ENTRIES: usize = 16;
const MAX_CONNS_PER_SPOOL: usize = 4;
static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

struct CancelSlot {
    cancelled: bool,
    handles: Vec<(u64, rusqlite::InterruptHandle)>,
    next_id: u64,
}

/// Shared cancellation handle passed from an Axum async handler into `spawn_blocking` SQLite
/// workers. Dropping the owning `RequestCancelGuard` interrupts every registered SQLite query.
#[derive(Clone)]
pub(crate) struct RequestCancelToken(Arc<Mutex<CancelSlot>>);

impl RequestCancelToken {
    pub(crate) fn new() -> (Self, RequestCancelGuard) {
        let token = Self(Arc::new(Mutex::new(CancelSlot {
            cancelled: false,
            handles: Vec::new(),
            next_id: 1,
        })));
        let guard = RequestCancelGuard {
            token: token.clone(),
            armed: true,
        };
        (token, guard)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled
    }

    pub(crate) fn register(&self, handle: rusqlite::InterruptHandle) -> Option<ActiveSqlGuard> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.cancelled {
            return None;
        }
        let id = slot.next_id;
        slot.next_id = slot.next_id.wrapping_add(1);
        slot.handles.push((id, handle));
        Some(ActiveSqlGuard {
            token: self.clone(),
            id,
        })
    }
}

/// Armed on the async request future; if Axum drops the future (browser abort/disconnect),
/// immediately calls `sqlite3_interrupt` on every active connection for this request.
pub(crate) struct RequestCancelGuard {
    token: RequestCancelToken,
    armed: bool,
}

impl RequestCancelGuard {
    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RequestCancelGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let handles = {
            let mut slot = self.token.0.lock().unwrap_or_else(|e| e.into_inner());
            slot.cancelled = true;
            std::mem::take(&mut slot.handles)
        };
        for (_, h) in handles {
            h.interrupt();
        }
    }
}

/// RAII guard unregistering a connection's `InterruptHandle` before the connection returns to
/// the pool, eliminating any race where a late drop could interrupt the next borrower.
pub(crate) struct ActiveSqlGuard {
    token: RequestCancelToken,
    id: u64,
}

impl Drop for ActiveSqlGuard {
    fn drop(&mut self) {
        let mut slot = self.token.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.handles.retain(|(hid, _)| *hid != self.id);
    }
}

/// Per-spool pool of lazy read-only SQLite connections sharing one `Arc<SpoolShared>` cache.
pub(crate) struct SpoolConnPool {
    blob_path: PathBuf,
    shared: Arc<crate::spool::SpoolShared>,
    idle: Mutex<Vec<crate::spool::SpoolReader>>,
    conns_sem: Arc<tokio::sync::Semaphore>,
    facets_sem: Arc<tokio::sync::Semaphore>,
}

/// Checked-out read-only SQLite connection; returns itself to `SpoolConnPool::idle` on drop.
pub(crate) struct PooledSpoolReader {
    pool: Arc<SpoolConnPool>,
    reader: Option<crate::spool::SpoolReader>,
    _conn_permit: Option<tokio::sync::OwnedSemaphorePermit>,
    _facets_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl std::ops::Deref for PooledSpoolReader {
    type Target = crate::spool::SpoolReader;

    fn deref(&self) -> &Self::Target {
        self.reader
            .as_ref()
            .unwrap_or_else(|| unreachable!("PooledSpoolReader reader always present until drop"))
    }
}

impl Drop for PooledSpoolReader {
    fn drop(&mut self) {
        if let Some(r) = self.reader.take() {
            let mut idle = self.pool.idle.lock().unwrap_or_else(|e| e.into_inner());
            if idle.len() < MAX_CONNS_PER_SPOOL {
                idle.push(r);
            }
        }
    }
}

impl SpoolConnPool {
    fn new(blob_path: PathBuf, first: crate::spool::SpoolReader) -> Self {
        let shared = first.shared();
        Self {
            blob_path,
            shared,
            idle: Mutex::new(vec![first]),
            conns_sem: Arc::new(tokio::sync::Semaphore::new(MAX_CONNS_PER_SPOOL)),
            facets_sem: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    pub(crate) async fn checkout(
        self: &Arc<Self>,
        is_facets: bool,
    ) -> anyhow::Result<PooledSpoolReader> {
        let facets_permit = if is_facets {
            Some(
                Arc::clone(&self.facets_sem)
                    .acquire_owned()
                    .await
                    .map_err(|_| anyhow::anyhow!("spool facets semaphore closed"))?,
            )
        } else {
            None
        };
        let conn_permit = Arc::clone(&self.conns_sem)
            .acquire_owned()
            .await
            .map_err(|_| anyhow::anyhow!("spool connection semaphore closed"))?;
        let popped = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let reader = match popped {
            Some(r) => r,
            None => {
                let path = self.blob_path.clone();
                let shared = Arc::clone(&self.shared);
                tokio::task::spawn_blocking(move || {
                    crate::spool::SpoolReader::open_with_shared(&path, shared)
                })
                .await
                .map_err(|e| anyhow::anyhow!("open pooled spool reader task failed: {e}"))??
            }
        };
        Ok(PooledSpoolReader {
            pool: Arc::clone(self),
            reader: Some(reader),
            _conn_permit: Some(conn_permit),
            _facets_permit: facets_permit,
        })
    }

    pub(crate) fn checkout_blocking(self: &Arc<Self>) -> anyhow::Result<PooledSpoolReader> {
        let popped = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let reader = match popped {
            Some(r) => r,
            None => crate::spool::SpoolReader::open_with_shared(
                &self.blob_path,
                Arc::clone(&self.shared),
            )?,
        };
        Ok(PooledSpoolReader {
            pool: Arc::clone(self),
            reader: Some(reader),
            _conn_permit: None,
            _facets_permit: None,
        })
    }
}

struct SpoolReaderCacheInner {
    map: HashMap<String, Arc<SpoolConnPool>>,
    lru: VecDeque<String>,
}

/// Bounded LRU cache of per-spool read-only SQLite connection pools keyed by `file_sha256`.
pub(crate) struct SpoolReaderCache {
    max_entries: usize,
    inner: Mutex<SpoolReaderCacheInner>,
}

impl SpoolReaderCache {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            inner: Mutex::new(SpoolReaderCacheInner {
                map: HashMap::new(),
                lru: VecDeque::new(),
            }),
        }
    }

    pub(crate) fn get_or_open_pool(
        &self,
        sha256: &str,
        blob_path: &std::path::Path,
    ) -> anyhow::Result<Arc<SpoolConnPool>> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.map.get(sha256).cloned() {
                if let Some(pos) = guard.lru.iter().position(|k| k == sha256) {
                    guard.lru.remove(pos);
                }
                guard.lru.push_back(sha256.to_string());
                return Ok(existing);
            }
        }
        let first = crate::spool::SpoolReader::open(blob_path)?;
        let pool = Arc::new(SpoolConnPool::new(blob_path.to_path_buf(), first));
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.map.get(sha256).cloned() {
            return Ok(existing);
        }
        guard.map.insert(sha256.to_string(), Arc::clone(&pool));
        guard.lru.push_back(sha256.to_string());
        while guard.lru.len() > self.max_entries {
            if let Some(evicted) = guard.lru.pop_front() {
                guard.map.remove(&evicted);
            }
        }
        Ok(pool)
    }

    pub(crate) fn pool_for_mounted(
        &self,
        spools: &crate::model::SpoolWorkspaceState,
        mount: &str,
    ) -> anyhow::Result<Option<Arc<SpoolConnPool>>> {
        let Some(m) = spools.get_mount(mount) else {
            return Ok(None);
        };
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.map.get(&m.file_sha256).cloned() {
                if let Some(pos) = guard.lru.iter().position(|k| k == &m.file_sha256) {
                    guard.lru.remove(pos);
                }
                guard.lru.push_back(m.file_sha256.clone());
                return Ok(Some(existing));
            }
        }
        let Some(blob) = crate::spool::find_hydrated_spool_blob(&m.file_sha256) else {
            return Ok(None);
        };
        self.get_or_open_pool(&m.file_sha256, &blob).map(Some)
    }

    pub(crate) fn open_mounted(
        &self,
        spools: &crate::model::SpoolWorkspaceState,
        mount: &str,
    ) -> anyhow::Result<Option<PooledSpoolReader>> {
        let Some(pool) = self.pool_for_mounted(spools, mount)? else {
            return Ok(None);
        };
        pool.checkout_blocking().map(Some)
    }
}

struct SpoolStateCacheEntry {
    fp: u64,
    state: Arc<crate::model::SpoolWorkspaceState>,
}

fn spools_state_fingerprint(root: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let hash_meta = |hasher: &mut std::collections::hash_map::DefaultHasher,
                     p: &std::path::Path| {
        if let Ok(md) = std::fs::symlink_metadata(p) {
            true.hash(hasher);
            md.len().hash(hasher);
            if let Ok(mt) = md.modified()
                && let Ok(dur) = mt.duration_since(std::time::UNIX_EPOCH)
            {
                dur.as_secs().hash(hasher);
                dur.subsec_nanos().hash(hasher);
            }
        } else {
            false.hash(hasher);
        }
    };
    hash_meta(&mut h, &root.join("spools.toml"));
    let pins_dir = root.join(".evidence").join("_spools");
    if let Ok(rd) = std::fs::read_dir(&pins_dir) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| {
                std::path::Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        names.sort();
        for name in names {
            name.hash(&mut h);
            hash_meta(&mut h, &pins_dir.join(&name));
        }
    }
    h.finish()
}

struct PdfPageCacheInner {
    dir: Option<tempfile::TempDir>,
    lru: VecDeque<String>,
}

/// Per-server owner-only (`0o700`) temporary cache for rendered PDF page PNGs with bounded LRU
/// eviction. Deleted automatically when `AppState` drops on server exit.
pub(crate) struct PdfPageCache {
    max_entries: usize,
    inner: Mutex<PdfPageCacheInner>,
}

impl PdfPageCache {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            inner: Mutex::new(PdfPageCacheInner {
                dir: None,
                lru: VecDeque::new(),
            }),
        }
    }

    fn create_private_tempdir() -> std::io::Result<tempfile::TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("autocrank-pdf-pages-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder.tempdir()
    }

    pub(crate) fn ensure_dir(&self) -> std::io::Result<PathBuf> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref td) = guard.dir {
            return Ok(td.path().to_path_buf());
        }
        let td = Self::create_private_tempdir()?;
        let path = td.path().to_path_buf();
        guard.dir = Some(td);
        Ok(path)
    }

    /// Open a cached PNG under the cache lock so concurrent LRU eviction unlinking the path
    /// cannot race an active reader on Unix.
    pub(crate) fn open_cached(&self, key: &str) -> Option<std::fs::File> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let dir = guard.dir.as_ref()?.path().to_path_buf();
        let path = dir.join(format!("{key}.png"));
        let md = std::fs::symlink_metadata(&path).ok()?;
        if md.file_type().is_symlink() || !md.is_file() {
            return None;
        }
        let file = std::fs::File::open(&path).ok()?;
        if let Some(pos) = guard.lru.iter().position(|k| k == key) {
            guard.lru.remove(pos);
        }
        guard.lru.push_back(key.to_string());
        Some(file)
    }

    /// Atomically publish a freshly rendered `tmp_png` into the cache and evict oldest entries
    /// past `max_entries`.
    pub(crate) fn commit_rendered(
        &self,
        key: &str,
        tmp_png: &std::path::Path,
    ) -> std::io::Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.dir.is_none() {
            guard.dir = Some(Self::create_private_tempdir()?);
        }
        let Some(ref td) = guard.dir else {
            return Err(std::io::Error::other("missing pdf page cache dir"));
        };
        let dir = td.path().to_path_buf();
        let dest = dir.join(format!("{key}.png"));
        std::fs::rename(tmp_png, &dest)?;
        if let Some(pos) = guard.lru.iter().position(|k| k == key) {
            guard.lru.remove(pos);
        }
        guard.lru.push_back(key.to_string());
        while guard.lru.len() > self.max_entries {
            if let Some(evicted) = guard.lru.pop_front() {
                let _ = std::fs::remove_file(dir.join(format!("{evicted}.png")));
            }
        }
        Ok(())
    }
}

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

pub(crate) struct ActiveRefGuard {
    state: Arc<AppState>,
    key: String,
    job_id: String,
}

impl Drop for ActiveRefGuard {
    fn drop(&mut self) {
        let mut guard = self
            .state
            .active_referees
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.get(&self.key).map(|j| j.job_id.as_str()) == Some(self.job_id.as_str()) {
            guard.remove(&self.key);
        }
    }
}

pub(crate) enum ActiveDedupGuard {
    Job { _guard: ActiveJobKeyGuard },
    Referee { _guard: ActiveRefGuard },
}

pub(crate) enum JobSlot {
    Generic {
        key: String,
    },
    Referee {
        key: String,
        stage_code: String,
        model_raw: String,
    },
}

pub(crate) struct JobRunCtx {
    pub state: Arc<AppState>,
    pub job_id: String,
    pub cancel_rx: Option<watch::Receiver<bool>>,
}

impl JobRunCtx {
    pub(crate) fn log(&self, line: impl Into<String>) {
        append_job_line(&self.state, &self.job_id, line.into());
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
    }
}

pub(crate) enum DedupLaunch {
    Started(String),
    AlreadyRunning(String),
}

impl DedupLaunch {
    pub(crate) fn into_parts(self) -> (String, bool) {
        match self {
            Self::Started(id) => (id, false),
            Self::AlreadyRunning(id) => (id, true),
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
    eval: OnceCell<Arc<crate::merkle::WorkspaceEvaluation>>,
    drivers: OnceCell<Arc<crate::drivers::DriversFile>>,
    library_snapshots: Mutex<LibrarySnapshotCache>,
    source_details: Mutex<SourceDetailCache>,
    fidelity_auto_labels: Mutex<FidelityAutoLabelCache>,
}

impl CachedWorkspace {
    fn new(fingerprint: u64, ws: crate::workspace::Workspace) -> Self {
        Self {
            fingerprint,
            ws: Arc::new(ws),
            eval: OnceCell::new(),
            drivers: OnceCell::new(),
            library_snapshots: Mutex::new(HashMap::new()),
            source_details: Mutex::new(HashMap::new()),
            fidelity_auto_labels: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn eval(&self) -> Arc<crate::merkle::WorkspaceEvaluation> {
        let ws = Arc::clone(&self.ws);
        Arc::clone(
            self.eval
                .get_or_init(|| async move {
                    let ws_bg = Arc::clone(&ws);
                    match tokio::task::spawn_blocking(move || {
                        Arc::new(crate::merkle::evaluate_workspace(&ws_bg))
                    })
                    .await
                    {
                        Ok(ev) => ev,
                        Err(_) => Arc::new(crate::merkle::evaluate_workspace(&ws)),
                    }
                })
                .await,
        )
    }

    pub(crate) async fn drivers(&self) -> Arc<crate::drivers::DriversFile> {
        let root = self.ws.root.clone();
        Arc::clone(
            self.drivers
                .get_or_init(|| async move {
                    let root_bg = root.clone();
                    match tokio::task::spawn_blocking(move || {
                        Arc::new(crate::drivers::load_drivers(&root_bg).unwrap_or_default())
                    })
                    .await
                    {
                        Ok(d) => d,
                        Err(_) => Arc::new(crate::drivers::load_drivers(&root).unwrap_or_default()),
                    }
                })
                .await,
        )
    }

    async fn library_snapshot_entry(
        &self,
        thread_slug: &str,
        mode: AccessMode,
    ) -> Option<LibrarySnapshotEntry> {
        let key = (thread_slug.to_string(), mode.is_read_only());
        if let Some(hit) = self
            .library_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return Some(hit);
        }
        let eval = self.eval().await;
        let ws = Arc::clone(&self.ws);
        let slug_owned = thread_slug.to_string();
        let built = tokio::task::spawn_blocking(move || {
            let td = ws.threads.get(&slug_owned)?;
            let snap = Arc::new(crate::web::views::build_library_snapshot_with_eval(
                &ws, &eval, td, mode, 0,
            ));
            let etag = format!("\"{}\"", snap.version_etag);
            let json: Arc<[u8]> = serde_json::to_vec(snap.as_ref())
                .unwrap_or_else(|_| b"{}".to_vec())
                .into();
            Some((snap, etag, json))
        })
        .await
        .ok()
        .flatten()?;
        self.library_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, built.clone());
        Some(built)
    }

    pub(crate) async fn library_snapshot(
        &self,
        thread_slug: &str,
        mode: AccessMode,
    ) -> Option<Arc<crate::web::views::LibraryWorkspaceSnapshot>> {
        self.library_snapshot_entry(thread_slug, mode)
            .await
            .map(|(snap, _, _)| snap)
    }

    pub(crate) async fn library_snapshot_json(
        &self,
        thread_slug: &str,
        mode: AccessMode,
    ) -> Option<(String, Arc<[u8]>)> {
        self.library_snapshot_entry(thread_slug, mode)
            .await
            .map(|(_, etag, json)| (etag, json))
    }

    pub(crate) async fn source_detail(
        &self,
        thread_slug: &str,
        sid: &str,
        mode: AccessMode,
    ) -> Option<Arc<crate::web::views::SourceDetailPayload>> {
        let key = (
            sid.to_string(),
            thread_slug.to_string(),
            mode.is_read_only(),
        );
        if let Some(hit) = self
            .source_details
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let ws = Arc::clone(&self.ws);
        let slug_owned = thread_slug.to_string();
        let sid_owned = sid.to_string();
        let built = tokio::task::spawn_blocking(move || {
            let td = ws.threads.get(&slug_owned)?;
            crate::web::views::build_source_detail(&ws, td, &sid_owned, mode, 0).map(Arc::new)
        })
        .await
        .ok()
        .flatten();
        self.source_details
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, built.clone());
        built
    }

    pub(crate) async fn fidelity_auto_label(&self, thread: &str, card: &str) -> Option<String> {
        let root_oid = self.ws.root.clone();
        let head_oid =
            tokio::task::spawn_blocking(move || crate::git::read_head_oid_fast(&root_oid))
                .await
                .ok()
                .flatten();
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
        let ws = Arc::clone(&self.ws);
        let thread_owned = thread.to_string();
        let card_owned = card.to_string();
        let computed = tokio::task::spawn_blocking(move || {
            crate::referee::resolve_fidelity_auto_label(&ws, &thread_owned, &card_owned, 15)
        })
        .await
        .ok()
        .flatten();
        self.fidelity_auto_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, computed.clone());
        computed
    }
}

struct WorkspaceCacheState {
    epoch: u64,
    entry: Option<Arc<CachedWorkspace>>,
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
    pub(crate) pdf_page_cache: PdfPageCache,
    pub(crate) spool_readers: SpoolReaderCache,
    spool_state_cache: Mutex<Option<SpoolStateCacheEntry>>,
    shutdown_tx: watch::Sender<bool>,
    bg_tasks: crate::subprocess::ActiveTaskTracker,
    workspace_cache: Mutex<WorkspaceCacheState>,
    workspace_load_lock: AsyncMutex<()>,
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
            pdf_page_cache: PdfPageCache::new(MAX_PDF_PAGE_CACHE_ENTRIES),
            spool_readers: SpoolReaderCache::new(MAX_SPOOL_READER_CACHE_ENTRIES),
            spool_state_cache: Mutex::new(None),
            shutdown_tx,
            bg_tasks,
            workspace_cache: Mutex::new(WorkspaceCacheState {
                epoch: 0,
                entry: None,
            }),
            workspace_load_lock: AsyncMutex::new(()),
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
        let mut cache = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.epoch = cache.epoch.wrapping_add(1);
        cache.entry = None;
        *self
            .spool_state_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Lightweight spool-only workspace state cache (`spools.toml` + `.evidence/_spools/*.json`
    /// `lstat` fingerprint only, bypassing full workspace directory walks on every search keystroke).
    pub(crate) fn cached_spools_state(&self) -> Arc<crate::model::SpoolWorkspaceState> {
        let fp = spools_state_fingerprint(&self.root);
        {
            let guard = self
                .spool_state_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.as_ref()
                && entry.fp == fp
            {
                return Arc::clone(&entry.state);
            }
        }
        let loaded = Arc::new(crate::spool::load_spools_workspace_state(&self.root));
        let mut guard = self
            .spool_state_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(SpoolStateCacheEntry {
            fp,
            state: Arc::clone(&loaded),
        });
        loaded
    }

    pub(crate) async fn cached_workspace(&self) -> anyhow::Result<Arc<CachedWorkspace>> {
        let root_fp = self.root.clone();
        let fp = tokio::task::spawn_blocking(move || {
            super::fingerprint::workspace_fingerprint(&root_fp)
        })
        .await
        .map_err(|e| anyhow::anyhow!("workspace fingerprint task failed: {e}"))?;
        if let Some(hit) = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry
            .as_ref()
            .filter(|c| c.fingerprint == fp)
            .cloned()
        {
            return Ok(hit);
        }

        let _load_guard = self.workspace_load_lock.lock().await;
        let epoch_before = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .epoch;
        let root_recheck = self.root.clone();
        let fp_before = tokio::task::spawn_blocking(move || {
            super::fingerprint::workspace_fingerprint(&root_recheck)
        })
        .await
        .map_err(|e| anyhow::anyhow!("workspace fingerprint task failed: {e}"))?;
        if let Some(hit) = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry
            .as_ref()
            .filter(|c| c.fingerprint == fp_before)
            .cloned()
        {
            return Ok(hit);
        }

        let root_load = self.root.clone();
        let (ws, fp_after) = tokio::task::spawn_blocking(move || {
            let ws = crate::workspace::Workspace::load(&root_load)?;
            let fp_after = super::fingerprint::workspace_fingerprint(&root_load);
            Ok::<_, anyhow::Error>((ws, fp_after))
        })
        .await
        .map_err(|e| anyhow::anyhow!("workspace load task failed: {e}"))??;

        let entry = Arc::new(CachedWorkspace::new(fp_before, ws));
        let mut cache = self
            .workspace_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.epoch == epoch_before && fp_before == fp_after {
            cache.entry = Some(Arc::clone(&entry));
        }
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

pub(crate) fn claim_active_slot(
    state: &Arc<AppState>,
    slot: JobSlot,
    new_job_id: &str,
) -> Result<ActiveDedupGuard, String> {
    match slot {
        JobSlot::Generic { key } => try_claim_active_job(state, key, new_job_id)
            .map(|g| ActiveDedupGuard::Job { _guard: g }),
        JobSlot::Referee {
            key,
            stage_code,
            model_raw,
        } => {
            let mut active = state
                .active_referees
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = active.get(&key) {
                return Err(existing.job_id.clone());
            }
            active.insert(
                key.clone(),
                ActiveJobInfo::new(new_job_id.to_string(), stage_code, model_raw),
            );
            Ok(ActiveDedupGuard::Referee {
                _guard: ActiveRefGuard {
                    state: Arc::clone(state),
                    key,
                    job_id: new_job_id.to_string(),
                },
            })
        }
    }
}

pub(crate) fn spawn_registered_job<F, Fut>(
    state: &Arc<AppState>,
    job_id: String,
    active_guard: ActiveDedupGuard,
    cancellable: bool,
    initial_line: Option<String>,
    run: F,
) where
    F: FnOnce(JobRunCtx) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (finish_guard, cancel_rx) = if cancellable {
        let (g, rx) = register_cancellable_job(state, job_id.clone());
        (g, Some(rx))
    } else {
        (register_job(state, job_id.clone()), None)
    };
    if let Some(line) = initial_line {
        append_job_line(state, &job_id, line);
    }
    let ctx = JobRunCtx {
        state: Arc::clone(state),
        job_id,
        cancel_rx,
    };
    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _finish_guard = finish_guard;
        if ctx.is_cancelled() {
            ctx.log("[done] cancelled");
            return;
        }
        run(ctx).await;
    });
}

pub(crate) fn spawn_dedup_job<F, Fut>(
    state: &Arc<AppState>,
    prefix: &str,
    slot: JobSlot,
    cancellable: bool,
    initial_line: Option<String>,
    run: F,
) -> DedupLaunch
where
    F: FnOnce(JobRunCtx) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let job_id = next_job_id(prefix);
    let active_guard = match claim_active_slot(state, slot, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => return DedupLaunch::AlreadyRunning(existing_job_id),
    };
    spawn_registered_job(
        state,
        job_id.clone(),
        active_guard,
        cancellable,
        initial_line,
        run,
    );
    DedupLaunch::Started(job_id)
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

    #[cfg(unix)]
    #[tokio::test]
    async fn pdf_page_cache_is_private_lru_safe_and_serve_pdf_streams_and_rejects_symlinks() {
        use http_body_util::BodyExt;
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;

        let cache = PdfPageCache::new(2);
        let dir = cache.ensure_dir().unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "PDF page cache dir must be owner-only 0o700");

        let write_tmp = |name: &str, body: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        cache
            .commit_rendered("k1", &write_tmp("t1.png", b"png-one"))
            .unwrap();
        cache
            .commit_rendered("k2", &write_tmp("t2.png", b"png-two"))
            .unwrap();
        // Open k1 under lock, then touch k2 and insert k3 to evict k1 from disk.
        let mut opened_k1 = cache.open_cached("k1").expect("k1 hit");
        let _ = cache.open_cached("k2").expect("k2 hit");
        cache
            .commit_rendered("k3", &write_tmp("t3.png", b"png-three"))
            .unwrap();
        assert!(
            cache.open_cached("k1").is_none(),
            "k1 should be evicted when max_entries=2"
        );
        // Existing open fd for k1 must still read cleanly even though path was unlinked.
        let mut buf = Vec::new();
        opened_k1.read_to_end(&mut buf).unwrap();
        assert_eq!(buf, b"png-one");
        // Duplicate commit of k2 must not duplicate LRU slot or prematurely evict k3.
        cache
            .commit_rendered("k2", &write_tmp("t2b.png", b"png-two-b"))
            .unwrap();
        assert!(cache.open_cached("k3").is_some());
        drop(cache);
        assert!(!dir.exists(), "TempDir cache must clean up on drop");

        // Streaming serve_pdf_file returns exact bytes + Content-Length, honors 304, rejects symlinks.
        let pdf_dir = tempfile::tempdir().unwrap();
        let pdf_path = pdf_dir.path().join("sample.pdf");
        let payload = vec![b'P'; 150_000];
        std::fs::write(&pdf_path, &payload).unwrap();
        let resp =
            crate::web::http::serve_pdf_file(&pdf_path, &axum::http::HeaderMap::new(), true).await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("150000")
        );
        let etag = resp
            .headers()
            .get(axum::http::header::ETAG)
            .unwrap()
            .clone();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body.len(), payload.len());

        let mut cond = axum::http::HeaderMap::new();
        cond.insert(axum::http::header::IF_NONE_MATCH, etag);
        let resp_304 = crate::web::http::serve_pdf_file(&pdf_path, &cond, true).await;
        assert_eq!(resp_304.status(), axum::http::StatusCode::NOT_MODIFIED);

        let link_pdf = pdf_dir.path().join("link.pdf");
        std::os::unix::fs::symlink(&pdf_path, &link_pdf).unwrap();
        let resp_link =
            crate::web::http::serve_pdf_file(&link_pdf, &axum::http::HeaderMap::new(), true).await;
        assert_eq!(resp_link.status(), axum::http::StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn cached_workspace_offloads_async_eval_and_invalidates_across_epochs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "async-cache",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Claim 1", crate::model::CardKind::Claim)
            .unwrap();
        let state = Arc::new(AppState::new(
            root.to_path_buf(),
            AccessMode::LocalEdit,
            "tok".into(),
            vec!["127.0.0.1".into()],
        ));

        let (cw1, cw2) = tokio::join!(state.cached_workspace(), state.cached_workspace());
        let cw1 = cw1.unwrap();
        let cw2 = cw2.unwrap();
        assert!(
            Arc::ptr_eq(&cw1, &cw2),
            "concurrent cold loads should coalesce onto one CachedWorkspace"
        );
        let ev1 = cw1.eval().await;
        let ev2 = cw1.eval().await;
        assert!(Arc::ptr_eq(&ev1, &ev2));
        assert!(ev1.card("t1", "c1").is_some());

        // Invalidate cache and confirm next load allocates a fresh CachedWorkspace.
        state.invalidate_workspace_cache();
        let cw3 = state.cached_workspace().await.unwrap();
        assert!(
            !Arc::ptr_eq(&cw1, &cw3),
            "invalidate_workspace_cache must bump epoch and force fresh load"
        );
    }
}
