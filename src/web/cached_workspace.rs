use super::types::AccessMode;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

const MAX_DAG_LAYOUT_CACHE_ENTRIES: usize = 32;
const MAX_SOURCE_DETAIL_CACHE_ENTRIES: usize = 256;
const MAX_FIDELITY_LABEL_CACHE_ENTRIES: usize = 256;

type LibrarySnapshotEntry = (
    Arc<crate::web::views::LibraryWorkspaceSnapshot>,
    String,
    Arc<[u8]>,
    Arc<str>,
);
type LibrarySnapshotCache = HashMap<(String, bool), LibrarySnapshotEntry>;
type SourceDetailCache =
    HashMap<(String, String, bool), Option<Arc<crate::web::views::SourceDetailPayload>>>;
type FidelityAutoLabelCache = HashMap<(String, String, Option<String>), Option<String>>;
type AuditReportCache = HashMap<Option<String>, crate::audit::CachedAuditBundle>;
type DagLayoutCache =
    HashMap<(Option<String>, crate::graph::WorkspaceViewOpts), Arc<crate::graph::DagLayout>>;
type ManuscriptInspectionCache = HashMap<String, Arc<crate::manuscript::ManuscriptInspection>>;
type OpenUpstreamPreviewsMap = BTreeMap<crate::merkle::CardKey, (Vec<String>, usize)>;
type CardDirectDepsMap = BTreeMap<String, Vec<String>>;

/// Cached parsed workspace + lazily computed Merkle evaluation, drivers, library snapshots,
/// source details, per-card fidelity auto-labels, audit reports, DAG layouts, open-upstream
/// previews, direct card dependency maps, and manuscript inspections, keyed by
/// `workspace_fingerprint(&root)`.
pub(crate) struct CachedWorkspace {
    pub fingerprint: u64,
    pub ws: Arc<crate::workspace::Workspace>,
    eval: OnceCell<Arc<crate::merkle::WorkspaceEvaluation>>,
    drivers: OnceCell<Arc<crate::drivers::DriversFile>>,
    open_upstream_previews: OnceCell<Arc<OpenUpstreamPreviewsMap>>,
    card_direct_deps: OnceCell<Arc<CardDirectDepsMap>>,
    library_snapshots: Mutex<LibrarySnapshotCache>,
    source_details: Mutex<SourceDetailCache>,
    fidelity_auto_labels: Mutex<FidelityAutoLabelCache>,
    audit_reports: Mutex<AuditReportCache>,
    dag_layouts: Mutex<DagLayoutCache>,
    manuscript_inspections: Mutex<ManuscriptInspectionCache>,
}

impl CachedWorkspace {
    pub(crate) fn new(fingerprint: u64, ws: crate::workspace::Workspace) -> Self {
        Self {
            fingerprint,
            ws: Arc::new(ws),
            eval: OnceCell::new(),
            drivers: OnceCell::new(),
            open_upstream_previews: OnceCell::new(),
            card_direct_deps: OnceCell::new(),
            library_snapshots: Mutex::new(HashMap::new()),
            source_details: Mutex::new(HashMap::new()),
            fidelity_auto_labels: Mutex::new(HashMap::new()),
            audit_reports: Mutex::new(HashMap::new()),
            dag_layouts: Mutex::new(HashMap::new()),
            manuscript_inspections: Mutex::new(HashMap::new()),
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
            let raw_str = serde_json::to_string(snap.as_ref()).unwrap_or_else(|_| "{}".to_string());
            let escaped: Arc<str> = crate::web::types::escape_json_for_script(&raw_str).into();
            let json: Arc<[u8]> = raw_str.into_bytes().into();
            Some((snap, etag, json, escaped))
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

    pub(crate) async fn library_snapshot_with_escaped(
        &self,
        thread_slug: &str,
        mode: AccessMode,
    ) -> Option<(Arc<crate::web::views::LibraryWorkspaceSnapshot>, Arc<str>)> {
        self.library_snapshot_entry(thread_slug, mode)
            .await
            .map(|(snap, _, _, escaped)| (snap, escaped))
    }

    pub(crate) async fn library_snapshot_json(
        &self,
        thread_slug: &str,
        mode: AccessMode,
    ) -> Option<(String, Arc<[u8]>)> {
        self.library_snapshot_entry(thread_slug, mode)
            .await
            .map(|(_, etag, json, _)| (etag, json))
    }

    pub(crate) async fn source_detail(
        &self,
        thread_slug: &str,
        sid: &str,
        mode: AccessMode,
    ) -> Option<Arc<crate::web::views::SourceDetailPayload>> {
        if !self.ws.library.index.sources.contains_key(sid)
            || !self.ws.threads.contains_key(thread_slug)
        {
            return None;
        }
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
        let Ok(built) = tokio::task::spawn_blocking(move || {
            let td = ws.threads.get(&slug_owned)?;
            crate::web::views::build_source_detail(&ws, td, &sid_owned, mode, 0).map(Arc::new)
        })
        .await
        else {
            return None;
        };
        let mut guard = self
            .source_details
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_SOURCE_DETAIL_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, built.clone());
        built
    }

    pub(crate) async fn audit_report(
        &self,
        thread_filter: Option<String>,
    ) -> anyhow::Result<Arc<crate::audit::AuditReport>> {
        let cached_bundle = self
            .audit_reports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&thread_filter)
            .cloned();
        if let Some(bundle) = cached_bundle {
            let ws = Arc::clone(&self.ws);
            let tf = thread_filter.clone();
            let refreshed =
                tokio::task::spawn_blocking(move || bundle.refresh_git(&ws, tf.as_deref()))
                    .await
                    .map_err(|e| anyhow::anyhow!("audit git refresh task failed: {e}"))?;
            let mut guard = self.audit_reports.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(&thread_filter)
                && !Arc::ptr_eq(&entry.report, &refreshed)
            {
                entry.report = Arc::clone(&refreshed);
            }
            return Ok(refreshed);
        }
        let ws = Arc::clone(&self.ws);
        let ws_eval = self.eval().await;
        let drivers = self.drivers().await;
        let tf = thread_filter.clone();
        let built = tokio::task::spawn_blocking(move || {
            crate::audit::build_audit_bundle(&ws, &ws_eval, &drivers, tf.as_deref())
        })
        .await
        .map_err(|e| anyhow::anyhow!("audit report task failed: {e}"))??;
        let report = Arc::clone(&built.report);
        self.audit_reports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread_filter, built);
        Ok(report)
    }

    pub(crate) async fn open_upstream_previews(&self) -> Arc<OpenUpstreamPreviewsMap> {
        let ws = Arc::clone(&self.ws);
        let eval = self.eval().await;
        Arc::clone(
            self.open_upstream_previews
                .get_or_init(|| async move {
                    let ws_bg = Arc::clone(&ws);
                    let eval_bg = Arc::clone(&eval);
                    match tokio::task::spawn_blocking(move || {
                        Arc::new(crate::frontier::compute_open_upstream_previews(
                            &ws_bg, &eval_bg, 3,
                        ))
                    })
                    .await
                    {
                        Ok(m) => m,
                        Err(_) => Arc::new(crate::frontier::compute_open_upstream_previews(
                            &ws, &eval, 3,
                        )),
                    }
                })
                .await,
        )
    }

    pub(crate) async fn card_direct_deps(&self) -> Arc<CardDirectDepsMap> {
        let ws = Arc::clone(&self.ws);
        Arc::clone(
            self.card_direct_deps
                .get_or_init(|| async move {
                    let ws_bg = Arc::clone(&ws);
                    match tokio::task::spawn_blocking(move || {
                        Arc::new(crate::frontier::compute_card_direct_deps(&ws_bg))
                    })
                    .await
                    {
                        Ok(m) => m,
                        Err(_) => Arc::new(crate::frontier::compute_card_direct_deps(&ws)),
                    }
                })
                .await,
        )
    }

    pub(crate) async fn dag_layout(
        &self,
        thread: Option<&str>,
        ws_opts: &crate::graph::WorkspaceViewOpts,
    ) -> Arc<crate::graph::DagLayout> {
        let key = (thread.map(str::to_string), ws_opts.clone());
        if let Some(hit) = self
            .dag_layouts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return hit;
        }
        let ws = Arc::clone(&self.ws);
        let ws_eval = self.eval().await;
        let th_owned = thread.map(str::to_string);
        let opts_owned = ws_opts.clone();
        let built = tokio::task::spawn_blocking(move || {
            let scope = match th_owned.as_deref() {
                Some(t) => crate::graph::GraphScope::Thread(t),
                None => crate::graph::GraphScope::Workspace,
            };
            Arc::new(crate::graph::build_dag_layout_with_opts(
                &ws,
                &ws_eval,
                scope,
                &opts_owned,
            ))
        })
        .await
        .unwrap_or_else(|_| {
            let scope = match thread {
                Some(t) => crate::graph::GraphScope::Thread(t),
                None => crate::graph::GraphScope::Workspace,
            };
            Arc::new(crate::graph::build_dag_layout_with_opts(
                &self.ws,
                &self
                    .eval
                    .get()
                    .cloned()
                    .unwrap_or_else(|| Arc::new(crate::merkle::evaluate_workspace(&self.ws))),
                scope,
                ws_opts,
            ))
        });
        let mut guard = self.dag_layouts.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_DAG_LAYOUT_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&built));
        built
    }

    pub(crate) async fn manuscript_inspection(
        &self,
        slug: &str,
    ) -> anyhow::Result<Arc<crate::manuscript::ManuscriptInspection>> {
        if let Some(hit) = self
            .manuscript_inspections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(slug)
            .cloned()
        {
            return Ok(hit);
        }
        let ws = Arc::clone(&self.ws);
        let ws_eval = self.eval().await;
        let slug_owned = slug.to_string();
        let built = tokio::task::spawn_blocking(move || {
            crate::manuscript::inspect_manuscript(&ws, &ws_eval, &slug_owned).map(Arc::new)
        })
        .await
        .map_err(|e| anyhow::anyhow!("manuscript inspect task failed: {e}"))??;
        self.manuscript_inspections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(slug.to_string(), Arc::clone(&built));
        Ok(built)
    }

    pub(crate) async fn fidelity_auto_label(&self, thread: &str, card: &str) -> Option<String> {
        self.ws.card(thread, card)?;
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
        let Ok(computed) = tokio::task::spawn_blocking(move || {
            crate::referee::resolve_fidelity_auto_label(&ws, &thread_owned, &card_owned, 15)
        })
        .await
        else {
            return None;
        };
        let mut guard = self
            .fidelity_auto_labels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_FIDELITY_LABEL_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, computed.clone());
        computed
    }
}
