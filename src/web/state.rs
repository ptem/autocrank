use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, broadcast};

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

/// Per-request shell chrome passed into full-page SSR renderers so `page_shell`
/// stays pure with zero blocking Git subprocesses on Tokio worker threads.
#[derive(Debug, Clone, Copy)]
pub struct PageChrome<'a> {
    pub mode: AccessMode,
    pub csrf_token: &'a str,
    pub sync_indicator: crate::sync::SyncNavIndicator,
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
        }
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

pub struct AppState {
    pub root: PathBuf,
    pub mode: AccessMode,
    pub csrf_token: String,
    pub allowed_hosts: Vec<String>,
    /// Serializes writes to `.evidence/` across concurrent async checks and web actions.
    pub evidence_lock: Arc<AsyncMutex<()>>,
    /// Serializes Git sync and Swarm landing operations independently from `.evidence/` check runs.
    pub sync_lock: Arc<AsyncMutex<()>>,
    pub jobs: Mutex<JobStore>,
    /// Active non-referee background jobs (`"check:..."`, `"manuscript:..."` -> `job_id`) for dedup.
    pub active_jobs: Mutex<HashMap<String, String>>,
    /// Active background referee passes (`"thread/card" -> ActiveJobInfo`) for live Board/Workbench sweeps.
    pub active_referees: Mutex<HashMap<String, ActiveJobInfo>>,
    /// Single-wave "Swarm the Frontier" runtime state.
    pub swarm: Arc<crate::swarm::SwarmManager>,
    pub last_sync: Mutex<Option<SyncWebReport>>,
    pub last_probe: Mutex<Option<crate::sync::UpstreamProbe>>,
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
            jobs: Mutex::new((VecDeque::new(), HashMap::new())),
            active_jobs: Mutex::new(HashMap::new()),
            active_referees: Mutex::new(HashMap::new()),
            swarm: Arc::new(crate::swarm::SwarmManager::new()),
            last_sync: Mutex::new(None),
            last_probe: Mutex::new(None),
        }
    }

    pub async fn sync_indicator(&self) -> crate::sync::SyncNavIndicator {
        if self.mode.is_read_only() {
            crate::sync::SyncNavIndicator::Clean
        } else {
            crate::sync::quick_sync_indicator_async(&self.root).await
        }
    }

    pub async fn page_chrome(&self) -> PageChrome<'_> {
        let sync_indicator = self.sync_indicator().await;
        PageChrome::new(self.mode, &self.csrf_token, sync_indicator)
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

pub(crate) fn register_job(state: &Arc<AppState>, job_id: String) -> JobFinishGuard {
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
            },
        );
    }
    JobFinishGuard {
        state: Arc::clone(state),
        job_id,
    }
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
