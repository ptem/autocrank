pub use crate::worktree::{
    CommitWorkspaceOutcome, LandResult, inspect_git_preflight, inspect_targets_env_preflight,
    land_branch_into_workspace, prune_untouched_swarm_worktrees,
};

use crate::cook::{
    CookOptions, CookOutcome, CookPhase, CookPhaseCallback, CookRuntimeHooks, CookWorktreeCallback,
    run_cook_with_runtime_hooks,
};
use crate::drivers::{
    DriverConfig, ProviderFailureKind, ProviderFailureSummary, classify_driver_error,
    format_duration_human, is_driver_runnable, load_drivers, probe_claude_cli_auth,
};
use crate::frontier::{check_card_cookable, compute_card_ancestors, compute_open_upstream_deps};
use crate::merkle::{compute_card_statement_hash, evaluate_workspace};
use crate::model::{EffortLevel, StatementAction};
use crate::workspace::{Workspace, is_valid_slug};
use crate::worktree::{
    PreflightIssue, StatementHistoryCommit, cleanup_worktree_and_branch,
    commit_statement_history_entry, commit_workspace_changes_checked, norm_rel_path, run_git_raw,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast, watch};

#[cfg(test)]
pub async fn commit_workspace_changes_for_swarm(
    ws_root: &Path,
    sync_lock: &AsyncMutex<()>,
    swarm: &SwarmManager,
) -> Result<CommitWorkspaceOutcome> {
    commit_workspace_changes_with_message(ws_root, sync_lock, None, swarm, None).await
}

pub async fn commit_workspace_changes_with_message(
    ws_root: &Path,
    sync_lock: &AsyncMutex<()>,
    evidence_lock: Option<&AsyncMutex<()>>,
    swarm: &SwarmManager,
    custom_message: Option<&str>,
) -> Result<CommitWorkspaceOutcome> {
    let active_wave = swarm.snapshot().filter(|s| s.active).map(|s| s.id);
    commit_workspace_changes_checked(
        ws_root,
        sync_lock,
        evidence_lock,
        active_wave.as_deref(),
        custom_message,
    )
    .await
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SwarmTarget {
    pub thread: String,
    pub card: String,
}

#[derive(Debug, Clone)]
pub struct SwarmConfig {
    pub targets: Vec<SwarmTarget>,
    pub dev_driver: String,
    pub referee_driver: String,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: EffortLevel,
    pub referee_effort: EffortLevel,
    pub second_opinion_driver: Option<String>,
    pub second_opinion_model: Option<String>,
    pub second_opinion_effort: Option<EffortLevel>,
    pub max_steps_per_card: usize,
    pub step_timeout_secs: u64,
    pub concurrency: usize,
    pub auto_land: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmCardPhase {
    Queued,
    Falsifying,
    Developing,
    Checking,
    Refereeing,
    Passed,
    ReviewRequired,
    Landed,
    Gap,
    Abstained,
    Falsified,
    BudgetExhausted,
    Conflict,
    Failed,
    Cancelled,
}

impl SwarmCardPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Passed
                | Self::ReviewRequired
                | Self::Landed
                | Self::Gap
                | Self::Abstained
                | Self::Falsified
                | Self::BudgetExhausted
                | Self::Conflict
                | Self::Failed
                | Self::Cancelled
        )
    }

    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SwarmCardStatus {
    pub key: String,
    pub thread: String,
    pub card: String,
    pub title: String,
    pub phase: SwarmCardPhase,
    pub step: usize,
    pub max_steps: usize,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub summary: String,
    pub can_land: bool,
    pub can_discard: bool,
    pub can_fidelity_check: bool,
    pub fidelity_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_upstream_deps: Vec<String>,
}

#[derive(Debug, Clone)]
struct SwarmFidelityRecord {
    branch_head_sha: String,
    from_statement_hash: String,
    to_statement_hash: String,
    verdict: String,
    summary: String,
    driver: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SwarmRunSnapshot {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub active: bool,
    pub cancelled: bool,
    pub auto_land: bool,
    pub concurrency: usize,
    pub cards: Vec<SwarmCardStatus>,
}

const MAX_SWARM_CARD_LOGS: usize = 500;

struct SwarmCardRuntime {
    thread: String,
    card: String,
    title: String,
    phase: SwarmCardPhase,
    pre_conflict_phase: Option<SwarmCardPhase>,
    step: usize,
    max_steps: usize,
    branch: Option<String>,
    worktree: Option<PathBuf>,
    base_sha: Option<String>,
    op_in_progress: bool,
    fidelity_running: bool,
    fidelity_result: Option<SwarmFidelityRecord>,
    summary: String,
    review_reasons: Vec<String>,
    review_diff: Option<String>,
    open_upstream_deps: Vec<String>,
    logs: Vec<String>,
    log_tx: Option<broadcast::Sender<String>>,
}

impl SwarmCardRuntime {
    fn key(&self) -> String {
        format!("{}/{}", self.thread, self.card)
    }

    fn is_log_stream_done(&self) -> bool {
        self.phase.is_terminal() && !self.fidelity_running
    }

    fn close_log_stream_if_done(&mut self) {
        if self.is_log_stream_done() {
            self.log_tx = None;
        }
    }

    fn snapshot(&self) -> SwarmCardStatus {
        let has_branch = self.branch.is_some();
        let busy = self.op_in_progress || self.fidelity_running;
        let can_land = has_branch
            && !busy
            && matches!(
                self.phase,
                SwarmCardPhase::Passed
                    | SwarmCardPhase::ReviewRequired
                    | SwarmCardPhase::Conflict
                    | SwarmCardPhase::Gap
                    | SwarmCardPhase::Abstained
            );
        let can_discard =
            has_branch && !busy && self.phase.is_terminal() && self.phase != SwarmCardPhase::Landed;
        let can_fidelity_check = has_branch
            && self.base_sha.is_some()
            && self.phase == SwarmCardPhase::ReviewRequired
            && !busy;
        SwarmCardStatus {
            key: self.key(),
            thread: self.thread.clone(),
            card: self.card.clone(),
            title: self.title.clone(),
            phase: self.phase,
            step: self.step,
            max_steps: self.max_steps,
            branch: self.branch.clone(),
            worktree: self
                .worktree
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            summary: self.summary.clone(),
            can_land,
            can_discard,
            can_fidelity_check,
            fidelity_running: self.fidelity_running,
            fidelity_verdict: self.fidelity_result.as_ref().map(|f| f.verdict.clone()),
            fidelity_summary: self.fidelity_result.as_ref().map(|f| f.summary.clone()),
            review_reasons: self.review_reasons.clone(),
            review_diff: self.review_diff.clone(),
            open_upstream_deps: self.open_upstream_deps.clone(),
        }
    }

    fn push_log(&mut self, line: String) {
        if self.logs.len() >= MAX_SWARM_CARD_LOGS {
            let excess = self.logs.len() + 1 - MAX_SWARM_CARD_LOGS;
            self.logs.drain(0..excess);
        }
        self.logs.push(line.clone());
        if let Some(ref tx) = self.log_tx {
            let _ = tx.send(line);
        }
    }
}

struct SwarmRunInternal {
    id: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    active: bool,
    cancelled: bool,
    auto_land: bool,
    concurrency: usize,
    referee_driver: String,
    referee_model: Option<String>,
    referee_effort: EffortLevel,
    allow_api_billing: bool,
    pinned_drivers: Option<crate::drivers::DriversFile>,
    cancel_tx: watch::Sender<bool>,
    cards: Vec<SwarmCardRuntime>,
}

impl SwarmRunInternal {
    fn any_op_in_progress(&self) -> bool {
        self.cards
            .iter()
            .any(|c| c.op_in_progress || c.fidelity_running)
    }
}

impl SwarmRunInternal {
    fn snapshot(&self) -> SwarmRunSnapshot {
        SwarmRunSnapshot {
            id: self.id.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
            active: self.active,
            cancelled: self.cancelled,
            auto_land: self.auto_land,
            concurrency: self.concurrency,
            cards: self.cards.iter().map(SwarmCardRuntime::snapshot).collect(),
        }
    }

    fn find_card_mut(&mut self, thread: &str, card: &str) -> Option<&mut SwarmCardRuntime> {
        self.cards
            .iter_mut()
            .find(|c| c.thread == thread && c.card == card)
    }

    fn find_card(&self, thread: &str, card: &str) -> Option<&SwarmCardRuntime> {
        self.cards
            .iter()
            .find(|c| c.thread == thread && c.card == card)
    }
}

#[derive(Debug, Clone)]
struct ProviderCooldown {
    kind: ProviderFailureKind,
    until: DateTime<Utc>,
    reason: String,
}

fn cooldown_key_matches(requested_model: Option<&str>, stored_key: &str) -> bool {
    if stored_key == "*" {
        return true;
    }
    match requested_model.map(str::trim).filter(|s| !s.is_empty()) {
        None => stored_key.is_empty(),
        Some(m) => {
            if stored_key.is_empty() {
                return false;
            }
            crate::drivers::model_matches_key(m, stored_key)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FidelityOverride {
    pub driver: Option<String>,
    pub model: Option<String>,
    pub effort: Option<EffortLevel>,
}

struct PreparedWaveTarget {
    thread: String,
    card: String,
    title: String,
    open_upstream_deps: Vec<String>,
}

struct WaveCardTask {
    ws_root: PathBuf,
    run_id: String,
    thread: String,
    card: String,
    max_steps: usize,
    allow_api_billing: bool,
    pinned_drivers: crate::drivers::DriversFile,
    pinned_referee_eval: (bool, u8),
    budget: Arc<crate::cook::BudgetLedger>,
    cfg: SwarmConfig,
    sem: Arc<Semaphore>,
    sync_lock: Arc<AsyncMutex<()>>,
    evidence_lock: Arc<AsyncMutex<()>>,
    cancel_rx: watch::Receiver<bool>,
}

pub struct SwarmManager {
    current: Mutex<Option<SwarmRunInternal>>,
    cooldowns: Mutex<BTreeMap<(String, String), ProviderCooldown>>,
    catalog_cache: Mutex<Option<(std::time::Instant, Vec<crate::drivers::DriverCatalogEntry>)>>,
    shutdown_rx: watch::Receiver<bool>,
    bg_tasks: crate::subprocess::ActiveTaskTracker,
}

impl SwarmRunInternal {
    /// Mark the run cancelled, notify workers, transition queued cards to `Cancelled`, and log on active cards.
    fn request_cancel(&mut self, queued_summary: &str, queued_log: &str, active_log: &str) {
        self.cancelled = true;
        let _ = self.cancel_tx.send(true);
        for c in &mut self.cards {
            if c.phase == SwarmCardPhase::Queued {
                c.phase = SwarmCardPhase::Cancelled;
                c.summary = queued_summary.to_string();
                c.push_log(queued_log.to_string());
                c.close_log_stream_if_done();
            } else if c.phase.is_active() {
                c.push_log(active_log.to_string());
            }
        }
    }
}

impl Default for SwarmManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SwarmManager {
    pub fn new() -> Self {
        let (_tx, shutdown_rx) = watch::channel(false);
        Self::with_lifecycle(shutdown_rx, crate::subprocess::ActiveTaskTracker::new())
    }

    pub(crate) fn with_lifecycle(
        shutdown_rx: watch::Receiver<bool>,
        bg_tasks: crate::subprocess::ActiveTaskTracker,
    ) -> Self {
        Self {
            current: Mutex::new(None),
            cooldowns: Mutex::new(BTreeMap::new()),
            catalog_cache: Mutex::new(None),
            shutdown_rx,
            bg_tasks,
        }
    }

    /// Cancel any active swarm wave during graceful server shutdown.
    pub(crate) fn begin_shutdown(&self) {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut run) = *guard else {
            return;
        };
        if !run.active {
            return;
        }
        run.request_cancel(
            "Cancelled by server shutdown",
            "[cook] cancelled by server shutdown.",
            "[cook] server shutting down; halting worker...",
        );
    }

    pub fn cached_driver_catalog(
        &self,
        max_age: std::time::Duration,
    ) -> Option<Vec<crate::drivers::DriverCatalogEntry>> {
        let guard = self.catalog_cache.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .and_then(|(ts, entries)| (ts.elapsed() < max_age).then(|| entries.clone()))
    }

    pub fn store_driver_catalog(&self, entries: Vec<crate::drivers::DriverCatalogEntry>) {
        if let Ok(mut guard) = self.catalog_cache.lock() {
            *guard = Some((std::time::Instant::now(), entries));
        }
    }

    pub fn invalidate_catalog(&self) {
        if let Ok(mut guard) = self.catalog_cache.lock() {
            *guard = None;
        }
    }

    pub fn record_provider_cooldown(
        &self,
        driver: &str,
        requested_model: Option<&str>,
        summary: &ProviderFailureSummary,
    ) {
        if !summary.kind.is_provider_wide() {
            return;
        }
        let secs = summary
            .retry_after_secs
            .unwrap_or(match summary.kind {
                ProviderFailureKind::QuotaExceeded => 15 * 60,
                ProviderFailureKind::AuthError
                | ProviderFailureKind::BillingError
                | ProviderFailureKind::ModelError => 5 * 60,
                ProviderFailureKind::Other => 0,
            })
            .clamp(60, 24 * 3600);
        let until = Utc::now() + chrono::Duration::seconds(secs as i64);
        let entry = ProviderCooldown {
            kind: summary.kind,
            until,
            reason: summary.short_line.clone(),
        };
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        let req_clean = requested_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match summary.kind {
            ProviderFailureKind::AuthError | ProviderFailureKind::BillingError => {
                // Account-wide failure blocks all models on this driver until cleared/expired.
                guard.insert((driver.to_string(), "*".into()), entry);
            }
            ProviderFailureKind::QuotaExceeded | ProviderFailureKind::ModelError => {
                if let Some(ref aff) = summary.affected_model {
                    guard.insert((driver.to_string(), aff.clone()), entry.clone());
                }
                match req_clean {
                    Some(m) => {
                        guard.insert((driver.to_string(), m), entry);
                    }
                    None => {
                        guard.insert((driver.to_string(), String::new()), entry);
                    }
                }
            }
            ProviderFailureKind::Other => {}
        }
    }

    pub fn clear_cooldowns(&self) {
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        if let Ok(mut cguard) = self.catalog_cache.lock() {
            *cguard = None;
        }
    }

    pub fn active_cooldowns_map(&self) -> BTreeMap<(String, String), String> {
        let now = Utc::now();
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, cd| cd.until > now);
        guard
            .iter()
            .map(|(k, cd)| {
                let rem = (cd.until - now).num_seconds().max(1) as u64;
                let msg = format!(
                    "{} (retry in ~{})",
                    cd.kind.label(),
                    format_duration_human(rem)
                );
                (k.clone(), msg)
            })
            .collect()
    }

    pub fn matching_cooldown(&self, driver: &str, model: Option<&str>) -> Option<String> {
        let now = Utc::now();
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, cd| cd.until > now);
        for ((drv, mkey), cd) in guard.iter() {
            if drv == driver && cooldown_key_matches(model, mkey) {
                let rem = (cd.until - now).num_seconds().max(1) as u64;
                return Some(format!(
                    "{} (cooldown ~{} remaining)",
                    cd.reason,
                    format_duration_human(rem)
                ));
            }
        }
        None
    }

    fn halt_wave_on_provider_error(&self, run_id: &str, short_reason: &str) {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut run) = *guard else {
            return;
        };
        if run.id != run_id || run.cancelled {
            return;
        }
        run.request_cancel(
            &format!("Halted: {short_reason}"),
            &format!("[cook] run halted after provider error: {short_reason}"),
            &format!("[cook] halting run after provider error: {short_reason}"),
        );
    }

    pub fn snapshot(&self) -> Option<SwarmRunSnapshot> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(SwarmRunInternal::snapshot)
    }

    pub fn dismiss(&self) -> Result<()> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref run) = *guard {
            if run.active {
                bail!("Cannot dismiss an active Cook run; cancel it first.");
            }
            if run.any_op_in_progress() {
                bail!("Cannot dismiss Cook run while a card action is in progress.");
            }
        }
        *guard = None;
        Ok(())
    }

    pub fn subscribe_card_logs(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Option<(Vec<String>, Option<broadcast::Receiver<String>>, bool)> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard.as_ref()?;
        if run.id != run_id {
            return None;
        }
        let cr = run.find_card(thread, card)?;
        let is_done = cr.is_log_stream_done();
        let rx = if is_done {
            None
        } else {
            cr.log_tx.as_ref().map(broadcast::Sender::subscribe)
        };
        Some((cr.logs.clone(), rx, is_done))
    }

    pub fn cancel(&self, run_id: &str) -> Result<SwarmRunSnapshot> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard
            .as_mut()
            .ok_or_else(|| anyhow!("No active Cook run"))?;
        if run.id != run_id {
            bail!("Cook run `{run_id}` is not the current run");
        }
        run.request_cancel(
            "Cancelled before start",
            "[cook] cancelled before start.",
            "[cook] cancellation requested; halting at next safe boundary...",
        );
        Ok(run.snapshot())
    }

    async fn validate_wave_drivers(
        &self,
        ws_root: &Path,
        cfg: &SwarmConfig,
    ) -> Result<(DriverConfig, crate::drivers::DriversFile, bool, (bool, u8))> {
        let (allow_api_billing, pinned_referee_eval) = Workspace::load(ws_root)
            .map(|ws| {
                let eff = crate::settings::load_effective_settings(&ws);
                let en = eff.referee_eval != crate::settings::RefereeEvalMode::Off
                    && eff.referee_eval_max_rounds > 0;
                (
                    eff.effective_allow_api_billing(false),
                    (en, eff.referee_eval_max_rounds),
                )
            })
            .unwrap_or((false, (false, 0)));
        let drivers = load_drivers(ws_root)?;
        let dev_drv = drivers
            .drivers
            .get(&cfg.dev_driver)
            .ok_or_else(|| anyhow!("Unknown dev driver `{}`", cfg.dev_driver))?;
        if !crate::drivers::is_dev_capable(dev_drv) {
            bail!("Cook dev driver `{}` is not dev-capable", cfg.dev_driver);
        }
        if !is_driver_runnable(dev_drv) {
            bail!(
                "Cook dev driver `{}` is not runnable in this environment (binary missing from PATH or credentials unset).",
                cfg.dev_driver
            );
        }
        crate::drivers::enforce_driver_billing_policy(dev_drv, allow_api_billing)
            .with_context(|| format!("Cook dev driver `{}`", cfg.dev_driver))?;
        let ref_drv = drivers
            .drivers
            .get(&cfg.referee_driver)
            .ok_or_else(|| anyhow!("Unknown referee driver `{}`", cfg.referee_driver))?;
        if !is_driver_runnable(ref_drv) {
            bail!(
                "Cook referee driver `{}` is not runnable in this environment (binary missing from PATH, API key unset, or local endpoint unreachable).",
                cfg.referee_driver
            );
        }
        crate::drivers::enforce_driver_billing_policy(ref_drv, allow_api_billing)
            .with_context(|| format!("Cook referee driver `{}`", cfg.referee_driver))?;
        let so_driver_norm = cfg
            .second_opinion_driver
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let so_model_norm = cfg
            .second_opinion_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if so_driver_norm.is_none()
            && (so_model_norm.is_some() || cfg.second_opinion_effort.is_some())
        {
            bail!("Second-opinion model or effort requires selecting a second-opinion driver.");
        }
        let so_drv_opt: Option<(&str, &DriverConfig)> = if let Some(so_name) = so_driver_norm {
            let so_drv = drivers
                .drivers
                .get(so_name)
                .ok_or_else(|| anyhow!("Unknown second-opinion driver `{so_name}`"))?;
            if !is_driver_runnable(so_drv) {
                bail!(
                    "Cook second-opinion driver `{so_name}` is not runnable in this environment (binary missing from PATH, API key unset, or local endpoint unreachable)."
                );
            }
            crate::drivers::enforce_driver_billing_policy(so_drv, allow_api_billing)
                .with_context(|| format!("Cook second-opinion driver `{so_name}`"))?;
            Some((so_name, so_drv))
        } else {
            None
        };
        let anthropic_key_effective = allow_api_billing
            && std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
        let mut auth_checks: Vec<(&str, &str, &DriverConfig)> = vec![
            ("dev", cfg.dev_driver.as_str(), dev_drv),
            ("referee", cfg.referee_driver.as_str(), ref_drv),
        ];
        if let Some((so_name, so_drv)) = so_drv_opt {
            auth_checks.push(("second-opinion", so_name, so_drv));
        }
        for (role_lbl, drv_name, drv_cfg) in auth_checks {
            if let DriverConfig::Cli { cmd, .. } = drv_cfg
                && let Some(bin) = cmd.first()
                && !anthropic_key_effective
                && let Some(st) = probe_claude_cli_auth(bin, allow_api_billing).await
                && !st.logged_in
            {
                bail!(
                    "Cook {role_lbl} driver `{drv_name}` is not logged in (`claude auth status` reports loggedIn=false{}). Run `claude auth login` or choose another driver.",
                    if allow_api_billing {
                        " and ANTHROPIC_API_KEY is unset"
                    } else {
                        "; Quota-only mode strips ANTHROPIC_API_KEY"
                    }
                );
            }
        }
        if let Some(cd) = self.matching_cooldown(&cfg.dev_driver, cfg.dev_model.as_deref()) {
            bail!(
                "Dev driver `{}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                cfg.dev_driver,
                cfg.dev_model.as_deref().unwrap_or("default model")
            );
        }
        if let Some(cd) = self.matching_cooldown(&cfg.referee_driver, cfg.referee_model.as_deref())
        {
            bail!(
                "Referee driver `{}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                cfg.referee_driver,
                cfg.referee_model.as_deref().unwrap_or("default model")
            );
        }
        if let Some(so_name) = so_driver_norm
            && let Some(cd) = self.matching_cooldown(so_name, so_model_norm)
        {
            bail!(
                "Second-opinion driver `{so_name}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                so_model_norm.unwrap_or("default model")
            );
        }
        Ok((
            dev_drv.clone(),
            drivers,
            allow_api_billing,
            pinned_referee_eval,
        ))
    }

    async fn validate_and_preflight_wave_targets(
        &self,
        ws_root: &Path,
        dev_drv: &DriverConfig,
        cfg: &SwarmConfig,
        grant_unattended_consent: bool,
    ) -> Result<(bool, Vec<PreparedWaveTarget>)> {
        let ws = Workspace::load(ws_root)?;
        let mut persist_unattended_consent = false;
        if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_drv) {
            let eff = crate::settings::load_effective_settings(&ws);
            if !eff.allow_unattended_workers {
                if grant_unattended_consent {
                    persist_unattended_consent = true;
                } else {
                    bail!(
                        "Unattended worker permissions are not enabled for this workspace (driver `{}` requires `{flag_desc}` inside isolated worktrees). Check the consent box in the Cook modal or enable it in Settings.",
                        cfg.dev_driver
                    );
                }
            }
        }
        let ws_eval = evaluate_workspace(&ws);
        let card_ancestors = compute_card_ancestors(&ws);

        let mut dedup_targets: Vec<PreparedWaveTarget> = Vec::new();
        let mut seen = BTreeSet::new();
        for t in &cfg.targets {
            if !is_valid_slug(&t.thread) || !is_valid_slug(&t.card) {
                bail!("Invalid target slug `{}/{}`", t.thread, t.card);
            }
            let key = (t.thread.clone(), t.card.clone());
            if !seen.insert(key) {
                continue;
            }
            if let Err(reason) = check_card_cookable(&ws, &ws_eval, &t.thread, &t.card) {
                bail!("{reason}");
            }
            let doc = ws
                .card(&t.thread, &t.card)
                .ok_or_else(|| anyhow!("Card `{}/{}` not found", t.thread, t.card))?;
            let open_upstream_deps = compute_open_upstream_deps(&ws, &ws_eval, &t.thread, &t.card);
            dedup_targets.push(PreparedWaveTarget {
                thread: t.thread.clone(),
                card: t.card.clone(),
                title: doc.frontmatter.title.clone(),
                open_upstream_deps,
            });
        }

        // Reject any multi-target wave containing both an ancestor and descendant card:
        // landing the ancestor immediately changes the descendant's Merkle hash and stales its receipts.
        for (i, a) in dedup_targets.iter().enumerate() {
            let key_a = format!("{}/{}", a.thread, a.card);
            for (j, b) in dedup_targets.iter().enumerate() {
                if i == j {
                    continue;
                }
                let key_b = format!("{}/{}", b.thread, b.card);
                if card_ancestors
                    .get(&key_a)
                    .is_some_and(|ancs| ancs.binary_search(&key_b).is_ok())
                {
                    let same_thread = a.thread == b.thread;
                    let desc_disp = if same_thread {
                        a.card.as_str()
                    } else {
                        key_a.as_str()
                    };
                    let anc_disp = if same_thread {
                        b.card.as_str()
                    } else {
                        key_b.as_str()
                    };
                    bail!(
                        "`{desc_disp}` depends on `{anc_disp}`: cannot run both in one wave (landing `{anc_disp}` immediately stales `{desc_disp}` receipts)."
                    );
                }
            }
        }

        // Reject any multi-target wave where two targets share the same physical `proof_file`
        // (even with distinct `#label` fragments): concurrent edits to one `.tex`/`.typ` file
        // can conflict or silently mutate shared preamble macros.
        let mut proof_file_owners: BTreeMap<String, String> = BTreeMap::new();
        for t in &dedup_targets {
            if let Some(td) = ws.threads.get(&t.thread)
                && let Some(doc) = td.claims.get(&t.card)
                && let Some(ref pf) = doc.frontmatter.proof_file
            {
                let phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
                let norm = norm_rel_path(&format!("threads/{}/{phys}", t.thread));
                let cur_label = format!("{}/{}", t.thread, t.card);
                if let Some(prev_label) = proof_file_owners.insert(norm.clone(), cur_label.clone())
                {
                    bail!(
                        "`{cur_label}` and `{prev_label}` share physical proof_file `{norm}`: cannot run both in one wave (run them sequentially so edits cannot collide)."
                    );
                }
            }
        }

        // Deterministic environment preflight for all selected targets (runners, scripts, git)
        let target_pairs: Vec<(String, String)> = dedup_targets
            .iter()
            .map(|t| (t.thread.clone(), t.card.clone()))
            .collect();
        let env_pre = inspect_targets_env_preflight(&ws, &target_pairs);
        if !env_pre.ok {
            let details: Vec<String> = env_pre
                .blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("Environment preflight failed: {}", details.join(" | "));
        }

        // Async Git preflight (worktrees branch from HEAD, and auto-land requires a clean workspace)
        let git_pre = inspect_git_preflight(&ws, &target_pairs).await;
        let mut git_blockers: Vec<&PreflightIssue> = git_pre.blockers.iter().collect();
        if cfg.auto_land {
            for b in &git_pre.auto_land_blockers {
                if !git_blockers.iter().any(|e| {
                    e.code == "git_uncommitted_targets" && b.code == "git_uncommitted_autoland"
                }) {
                    git_blockers.push(b);
                }
            }
        }
        if !git_blockers.is_empty() {
            let details: Vec<String> = git_blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("Git preflight failed: {}", details.join(" | "));
        }

        Ok((persist_unattended_consent, dedup_targets))
    }

    async fn handle_passed_wave_card(
        &self,
        task: &WaveCardTask,
        outcome: &CookOutcome,
        cancelled_now: bool,
    ) {
        let tamper_res = crate::cook::detect_unauthorized_evidence_tampering_for_card(
            &outcome.worktree,
            &outcome.base_sha,
            "HEAD",
            Some((&task.thread, &task.card)),
        )
        .await;
        let tamper_findings = match tamper_res {
            Ok(f) => f,
            Err(e) => vec![format!("Failed to audit `.evidence/` integrity: {e}")],
        };
        if !tamper_findings.is_empty() {
            let reason_summary = tamper_findings.join("; ");
            self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                c.phase = SwarmCardPhase::Failed;
                c.summary = format!("Unauthorized .evidence/ tampering: {reason_summary}");
                c.push_log(
                    "[cook] HALT: unauthorized `.evidence/` tampering detected; landing refused:"
                        .into(),
                );
                for r in &tamper_findings {
                    c.push_log(format!("  - {r}"));
                }
            });
            return;
        }
        let drift = crate::cook::detect_card_integrity_drift(
            &outcome.worktree,
            &outcome.base_sha,
            &task.thread,
            &task.card,
        )
        .await
        .unwrap_or_else(|e| crate::cook::CardDriftReport {
            reasons: vec![format!("Failed to inspect branch integrity drift: {e}")],
            diff: None,
        });
        if !drift.reasons.is_empty() {
            let reason_summary = drift.reasons.join("; ");
            self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                c.phase = SwarmCardPhase::ReviewRequired;
                c.review_reasons = drift.reasons.clone();
                c.review_diff = drift.diff.clone();
                c.summary = format!("Review required: {reason_summary}");
                c.push_log(
                    "[cook] card passed referee, but auto-land was blocked for human review:"
                        .into(),
                );
                for r in &drift.reasons {
                    c.push_log(format!("  - {r}"));
                }
                c.push_log(format!(
                    "[cook] inspect diff and click Land or Discard on branch `{}`.",
                    outcome.branch
                ));
            });
            return;
        }

        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
            c.phase = SwarmCardPhase::Passed;
            if c.open_upstream_deps.is_empty() {
                c.summary = outcome.summary.clone();
                c.push_log("[cook] card passed referee.".into());
            } else {
                let up_list = c.open_upstream_deps.join(", ");
                c.summary = format!(
                    "{} (remains DEPS until upstream settles: {up_list})",
                    outcome.summary
                );
                c.push_log(format!(
                    "[cook] card passed referee (remains DEPS until upstream settles: {up_list})."
                ));
            }
        });
        if task.cfg.auto_land && !cancelled_now {
            // Fixed lock order (`sync_lock` -> `evidence_lock`) matches
            // `land_card` and serializes `.evidence/` writes with Workbench.
            let _sync_guard = task.sync_lock.lock().await;
            let _ev_guard = task.evidence_lock.lock().await;
            match land_branch_into_workspace(
                &task.ws_root,
                &outcome.branch,
                Some(&outcome.worktree),
            )
            .await
            {
                Ok(LandResult::Landed(msg)) => {
                    let post_open_up = Workspace::load(&task.ws_root).ok().map(|w| {
                        let ev = evaluate_workspace(&w);
                        compute_open_upstream_deps(&w, &ev, &task.thread, &task.card)
                    });
                    self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                        if let Some(ref up) = post_open_up {
                            c.open_upstream_deps = up.clone();
                        }
                        c.phase = SwarmCardPhase::Landed;
                        c.pre_conflict_phase = None;
                        c.branch = None;
                        c.worktree = None;
                        c.summary = if c.open_upstream_deps.is_empty() {
                            msg.clone()
                        } else {
                            format!(
                                "Referee pass landed (remains DEPS until upstream settles: {})",
                                c.open_upstream_deps.join(", ")
                            )
                        };
                        c.push_log(format!("[cook] landed cleanly: {}", c.summary));
                    });
                }
                Ok(LandResult::Conflict(reason)) => {
                    self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                        if c.phase != SwarmCardPhase::Conflict {
                            c.pre_conflict_phase = Some(c.phase);
                        }
                        c.phase = SwarmCardPhase::Conflict;
                        c.summary = reason.clone();
                        c.push_log(format!(
                            "[cook] auto-land skipped (branch preserved): {reason}"
                        ));
                    });
                }
                Err(e) => {
                    self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                        if c.phase != SwarmCardPhase::Conflict {
                            c.pre_conflict_phase = Some(c.phase);
                        }
                        c.phase = SwarmCardPhase::Conflict;
                        c.summary = format!("Land error: {e}");
                        c.push_log(format!("[cook] land error: {e:#}"));
                    });
                }
            }
        }
    }

    async fn run_wave_card_task(self: Arc<Self>, task: WaveCardTask) {
        let Ok(_permit) = Arc::clone(&task.sem).acquire_owned().await else {
            return;
        };
        if *task.cancel_rx.borrow() {
            self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                if c.phase == SwarmCardPhase::Queued {
                    c.phase = SwarmCardPhase::Cancelled;
                    c.summary = "Cancelled".into();
                    c.push_log("[cook] cancelled before launch.".into());
                }
            });
            return;
        }

        let branch_name = format!("swarm/{}/{}-{}", task.run_id, task.thread, task.card);
        let (cook_tx, mut cook_rx) = broadcast::channel::<String>(512);
        let mgr_log = Arc::clone(&self);
        let rid_log = task.run_id.clone();
        let th_log = task.thread.clone();
        let cd_log = task.card.clone();
        let log_pump = tokio::spawn(async move {
            loop {
                match cook_rx.recv().await {
                    Ok(line) => {
                        mgr_log.update_card(&rid_log, &th_log, &cd_log, |c| {
                            c.push_log(line);
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        mgr_log.update_card(&rid_log, &th_log, &cd_log, |c| {
                            c.push_log(format!("[cook] ... skipped {skipped} log line(s) ..."));
                        });
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let mgr_cb = Arc::clone(&self);
        let rid_cb = task.run_id.clone();
        let th_cb = task.thread.clone();
        let cd_cb = task.card.clone();
        let phase_cb: CookPhaseCallback = Arc::new(move |phase, step, msg| {
            let mapped = match phase {
                CookPhase::Falsifying => SwarmCardPhase::Falsifying,
                CookPhase::Developing => SwarmCardPhase::Developing,
                CookPhase::Checking => SwarmCardPhase::Checking,
                CookPhase::Refereeing => SwarmCardPhase::Refereeing,
                CookPhase::Passed => SwarmCardPhase::Passed,
                CookPhase::Gap => SwarmCardPhase::Gap,
                CookPhase::Abstained => SwarmCardPhase::Abstained,
                CookPhase::Falsified => SwarmCardPhase::Falsified,
                CookPhase::BudgetExhausted => SwarmCardPhase::BudgetExhausted,
                CookPhase::Stopped => SwarmCardPhase::Cancelled,
            };
            mgr_cb.update_card(&rid_cb, &th_cb, &cd_cb, |c| {
                c.phase = mapped;
                c.step = step;
                c.summary = msg.to_string();
            });
        });

        let opts = CookOptions {
            thread: task.thread.clone(),
            claim: Some(task.card.clone()),
            for_target: None,
            max_steps: task.max_steps,
            step_timeout_secs: task.cfg.step_timeout_secs.clamp(30, 3600),
            dev_driver: task.cfg.dev_driver.clone(),
            referee_driver: task.cfg.referee_driver.clone(),
            dev_model: task.cfg.dev_model.clone(),
            referee_model: task.cfg.referee_model.clone(),
            dev_effort: task.cfg.dev_effort,
            referee_effort: task.cfg.referee_effort,
            second_opinion_driver: task.cfg.second_opinion_driver.clone(),
            second_opinion_model: task.cfg.second_opinion_model.clone(),
            second_opinion_effort: task.cfg.second_opinion_effort,
            allow_api_billing: task.allow_api_billing,
            max_tokens: None,
            max_cost_usd: None,
        };

        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
            c.phase = SwarmCardPhase::Checking;
            c.branch = Some(branch_name.clone());
            c.summary = "Starting worktree".into();
        });

        let mgr_wt = Arc::clone(&self);
        let rid_wt = task.run_id.clone();
        let th_wt = task.thread.clone();
        let cd_wt = task.card.clone();
        let worktree_cb: CookWorktreeCallback = Arc::new(move |wt_path, base_sha| {
            mgr_wt.update_card(&rid_wt, &th_wt, &cd_wt, |c| {
                c.worktree = Some(wt_path.to_path_buf());
                c.base_sha = Some(base_sha.to_string());
            });
        });

        let res = run_cook_with_runtime_hooks(
            &task.ws_root,
            opts,
            CookRuntimeHooks {
                branch_override: Some(branch_name.clone()),
                log_tx: Some(cook_tx),
                phase_cb: Some(phase_cb),
                worktree_cb: Some(worktree_cb),
                cancel_rx: Some(task.cancel_rx.clone()),
                sync_lock: Some(Arc::clone(&task.sync_lock)),
                pinned_drivers: Some(task.pinned_drivers.clone()),
                pinned_referee_eval: Some(task.pinned_referee_eval),
                budget: Some(Arc::clone(&task.budget)),
            },
        )
        .await;
        let _ = log_pump.await;

        match res {
            Ok(outcome) => {
                let cancelled_now = *task.cancel_rx.borrow();
                self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                    c.branch = Some(outcome.branch.clone());
                    c.worktree = Some(outcome.worktree.clone());
                    c.base_sha = Some(outcome.base_sha.clone());
                    c.step = outcome.steps_run;
                });
                match outcome.final_phase {
                    CookPhase::Stopped if cancelled_now => {
                        let kept_worktree = outcome.worktree.exists();
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::Cancelled;
                            if !kept_worktree {
                                c.branch = None;
                                c.worktree = None;
                            }
                            c.summary = "Cancelled".into();
                            c.push_log("[cook] cancelled.".into());
                        });
                    }
                    CookPhase::Passed => {
                        self.handle_passed_wave_card(&task, &outcome, cancelled_now)
                            .await;
                    }
                    CookPhase::Falsified => {
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::Falsified;
                            c.summary = outcome.summary.clone();
                            c.push_log(format!(
                                "[cook] falsified (branch `{}` preserved): {}",
                                outcome.branch, outcome.summary
                            ));
                        });
                    }
                    CookPhase::Abstained => {
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::Abstained;
                            c.summary = if outcome.summary.is_empty() {
                                "Referee abstained (human review needed)".into()
                            } else {
                                outcome.summary.clone()
                            };
                            c.push_log(format!(
                                "[cook] referee abstained (branch `{}` preserved; click Land to pull edits for human review): {}",
                                outcome.branch, c.summary
                            ));
                        });
                    }
                    CookPhase::BudgetExhausted => {
                        let kept_worktree = outcome.worktree.exists();
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::BudgetExhausted;
                            if !kept_worktree {
                                c.branch = None;
                                c.worktree = None;
                            }
                            c.summary = if outcome.summary.is_empty() {
                                "Token or cost budget exhausted".into()
                            } else {
                                outcome.summary.clone()
                            };
                            c.push_log(format!("[cook] budget exhausted: {}", c.summary));
                        });
                    }
                    CookPhase::Stopped => {
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::Gap;
                            c.summary = if outcome.summary.is_empty() {
                                "Stopped before referee completed (step limit reached; branch preserved)".into()
                            } else {
                                outcome.summary.clone()
                            };
                            c.push_log(format!(
                                "[cook] stopped before referee completed (branch `{}` preserved): {}",
                                outcome.branch, c.summary
                            ));
                        });
                    }
                    CookPhase::Gap
                    | CookPhase::Falsifying
                    | CookPhase::Developing
                    | CookPhase::Checking
                    | CookPhase::Refereeing => {
                        self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                            c.phase = SwarmCardPhase::Gap;
                            c.summary = if outcome.summary.is_empty() {
                                "Referee GAP (branch preserved)".into()
                            } else {
                                outcome.summary.clone()
                            };
                            c.push_log(format!(
                                "[cook] stopped with gap (branch `{}` preserved): {}",
                                outcome.branch, c.summary
                            ));
                        });
                    }
                }
            }
            Err(e) => {
                let err_raw = format!("{e:#}");
                let branch_exists = run_git_raw(
                    &task.ws_root,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{branch_name}"),
                    ],
                )
                .await
                .is_ok_and(|o| o.code == 0);
                if let Some(dse) = e.downcast_ref::<crate::cook::DriverStepError>() {
                    let classified = classify_driver_error(&err_raw);
                    self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                        c.phase = SwarmCardPhase::Failed;
                        if !branch_exists {
                            c.branch = None;
                            c.worktree = None;
                        }
                        c.summary = classified.short_line.clone();
                        c.push_log(format!("[cook] [error] {err_raw}"));
                    });
                    if classified.kind.is_provider_wide() {
                        self.record_provider_cooldown(
                            dse.driver.as_str(),
                            dse.model.as_deref(),
                            &classified,
                        );
                        self.halt_wave_on_provider_error(&task.run_id, &classified.short_line);
                    }
                } else {
                    // Non-driver errors (git/filesystem/tamper/parse failures) must
                    // NEVER trigger provider cooldowns or halt sibling cards.
                    let concise: String = err_raw
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("Cook step failed")
                        .chars()
                        .take(160)
                        .collect();
                    self.update_card(&task.run_id, &task.thread, &task.card, |c| {
                        c.phase = SwarmCardPhase::Failed;
                        if !branch_exists {
                            c.branch = None;
                            c.worktree = None;
                        }
                        c.summary = concise;
                        c.push_log(format!("[cook] [error] {err_raw}"));
                    });
                }
            }
        }
    }

    /// Launch a single bounded frontier swarm wave. Returns the initial snapshot immediately
    /// while cards run asynchronously in isolated git worktrees.
    pub async fn start_wave(
        self: &Arc<Self>,
        ws_root: PathBuf,
        sync_lock: Arc<AsyncMutex<()>>,
        evidence_lock: Arc<AsyncMutex<()>>,
        cfg: SwarmConfig,
        grant_unattended_consent: bool,
    ) -> Result<SwarmRunSnapshot> {
        if cfg.targets.is_empty() {
            bail!("Select at least one card to cook.");
        }

        let (dev_drv, pinned_drivers, allow_api_billing, pinned_referee_eval) =
            self.validate_wave_drivers(&ws_root, &cfg).await?;
        let (persist_unattended_consent, dedup_targets) = self
            .validate_and_preflight_wave_targets(&ws_root, &dev_drv, &cfg, grant_unattended_consent)
            .await?;

        // Build and preflight ONE shared BudgetLedger across the entire wave so machine-local
        // `max_cook_tokens` / `max_cook_cost_usd` ceilings bound aggregate wave spend.
        let wave_budget = crate::cook::BudgetLedger::load_for_workspace(&ws_root, None, None)?;
        let ref_drv = pinned_drivers
            .drivers
            .get(&cfg.referee_driver)
            .ok_or_else(|| anyhow!("unknown referee driver `{}`", cfg.referee_driver))?;
        let mut budget_participants: Vec<(&str, &DriverConfig, Option<&str>)> = vec![
            ("dev driver", &dev_drv, cfg.dev_model.as_deref()),
            ("referee driver", ref_drv, cfg.referee_model.as_deref()),
        ];
        if let Some(ref so_name) = cfg.second_opinion_driver
            && let Some(so_drv) = pinned_drivers.drivers.get(so_name)
        {
            budget_participants.push((
                "second-opinion driver",
                so_drv,
                cfg.second_opinion_model.as_deref(),
            ));
        }
        wave_budget.preflight_models(&budget_participants)?;

        let concurrency = cfg.concurrency.clamp(1, 4);
        let max_steps = cfg.max_steps_per_card.clamp(1, 12);
        let run_id = format!("swarm-{}", Utc::now().format("%Y%m%d-%H%M%S-%3f"));
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let initial_snap = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            if *self.shutdown_rx.borrow() {
                bail!("Server is shutting down; cannot start a new Cook run.");
            }
            if let Some(ref existing) = *guard {
                if existing.active {
                    bail!("A Cook run (`{}`) is already running.", existing.id);
                }
                if existing.any_op_in_progress() {
                    bail!(
                        "A card action is still running on Cook run `{}`.",
                        existing.id
                    );
                }
            }
            // Persist unattended worker consent ONLY after every validation, preflight, and
            // active-run check has succeeded.
            if persist_unattended_consent {
                crate::settings::grant_repo_unattended_workers(&ws_root)
                    .context("failed saving worker consent")?;
            }
            let cards = dedup_targets
                .iter()
                .map(|t| {
                    let (log_tx, _) = broadcast::channel::<String>(512);
                    SwarmCardRuntime {
                        thread: t.thread.clone(),
                        card: t.card.clone(),
                        title: t.title.clone(),
                        phase: SwarmCardPhase::Queued,
                        pre_conflict_phase: None,
                        step: 0,
                        max_steps,
                        branch: None,
                        worktree: None,
                        base_sha: None,
                        op_in_progress: false,
                        fidelity_running: false,
                        fidelity_result: None,
                        summary: "Queued".into(),
                        review_reasons: Vec::new(),
                        review_diff: None,
                        open_upstream_deps: t.open_upstream_deps.clone(),
                        logs: vec![format!(
                            "[cook] queued `{}/{}` in run `{run_id}`",
                            t.thread, t.card
                        )],
                        log_tx: Some(log_tx),
                    }
                })
                .collect();
            let run = SwarmRunInternal {
                id: run_id.clone(),
                started_at: Utc::now(),
                finished_at: None,
                active: true,
                cancelled: false,
                auto_land: cfg.auto_land,
                concurrency,
                referee_driver: cfg.referee_driver.clone(),
                referee_model: cfg.referee_model.clone(),
                referee_effort: cfg.referee_effort,
                allow_api_billing,
                pinned_drivers: Some(pinned_drivers.clone()),
                cancel_tx,
                cards,
            };
            let snap = run.snapshot();
            *guard = Some(run);
            snap
        };

        let mgr = Arc::clone(self);
        let sem = Arc::new(Semaphore::new(concurrency));
        let run_id_bg = run_id.clone();
        let wave_bg_guard = self.bg_tasks.track();

        tokio::spawn(async move {
            let _wave_bg_guard = wave_bg_guard;
            // Safely sweep any previously orphaned zero-commit, clean swarm worktrees under
            // `sync_lock` before launching workers so pruning never races with merges or setup.
            {
                let _sync_guard = sync_lock.lock().await;
                let _ = prune_untouched_swarm_worktrees(&ws_root).await;
            }
            let mut handles = Vec::new();
            for target in dedup_targets {
                let handle_thread = target.thread.clone();
                let handle_card = target.card.clone();
                let task = WaveCardTask {
                    ws_root: ws_root.clone(),
                    run_id: run_id_bg.clone(),
                    thread: target.thread,
                    card: target.card,
                    max_steps,
                    allow_api_billing,
                    pinned_drivers: pinned_drivers.clone(),
                    pinned_referee_eval,
                    budget: Arc::clone(&wave_budget),
                    cfg: cfg.clone(),
                    sem: Arc::clone(&sem),
                    sync_lock: Arc::clone(&sync_lock),
                    evidence_lock: Arc::clone(&evidence_lock),
                    cancel_rx: cancel_rx.clone(),
                };
                let h = tokio::spawn(Arc::clone(&mgr).run_wave_card_task(task));
                handles.push((handle_thread, handle_card, h));
            }

            for (thread, card, h) in handles {
                if let Err(join_err) = h.await {
                    let panic_msg = format!("Worker task panicked: {join_err}");
                    mgr.update_card(&run_id_bg, &thread, &card, |c| {
                        c.phase = SwarmCardPhase::Failed;
                        c.summary = "Worker task panicked".into();
                        c.push_log(format!("[cook] [error] {panic_msg}"));
                    });
                }
            }
            let mut guard = mgr.current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut run) = *guard
                && run.id == run_id_bg
            {
                for c in &mut run.cards {
                    if c.phase.is_active() {
                        c.phase = if run.cancelled {
                            SwarmCardPhase::Cancelled
                        } else {
                            SwarmCardPhase::Failed
                        };
                        if c.summary.is_empty()
                            || c.summary == "Queued"
                            || c.summary == "Starting worktree"
                        {
                            c.summary = if run.cancelled {
                                "Cancelled".into()
                            } else {
                                "Worker exited unexpectedly".into()
                            };
                        }
                    }
                    c.close_log_stream_if_done();
                }
                run.active = false;
                run.finished_at = Some(Utc::now());
            }
        });

        Ok(initial_snap)
    }

    pub async fn check_card_fidelity(
        self: &Arc<Self>,
        ws_root: &Path,
        run_id: &str,
        thread: &str,
        card: &str,
        overrides: FidelityOverride,
    ) -> Result<SwarmRunSnapshot> {
        let FidelityOverride {
            driver: driver_override,
            model: model_override,
            effort: effort_override,
        } = overrides;
        let (
            branch,
            worktree,
            base_sha,
            wave_drv,
            wave_model,
            wave_eff,
            wave_allow_api_billing,
            wave_drivers,
        ) = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard.as_mut().ok_or_else(|| anyhow!("No Cook run found"))?;
            if run.id != run_id {
                bail!("Cook run `{run_id}` not found");
            }
            let wave_drv = run.referee_driver.clone();
            let wave_model = run.referee_model.clone();
            let wave_eff = run.referee_effort;
            let wave_allow_api_billing = run.allow_api_billing;
            let wave_drivers = run.pinned_drivers.clone();
            let c = run
                .find_card_mut(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in Cook run"))?;
            if c.phase != SwarmCardPhase::ReviewRequired {
                bail!(
                    "Card `{thread}/{card}` is not paused in ReviewRequired (phase={:?})",
                    c.phase
                );
            }
            if c.fidelity_running || c.op_in_progress {
                bail!("Another action is already running for `{thread}/{card}`");
            }
            let branch = c
                .branch
                .clone()
                .ok_or_else(|| anyhow!("No held branch for `{thread}/{card}`"))?;
            let base_sha = c
                .base_sha
                .clone()
                .ok_or_else(|| anyhow!("No base commit recorded for `{thread}/{card}`"))?;
            c.op_in_progress = true;
            c.fidelity_running = true;
            c.log_tx
                .get_or_insert_with(|| broadcast::channel::<String>(512).0);
            c.push_log(format!(
                "[fidelity] starting blind statement-fidelity check for branch `{branch}`..."
            ));
            (
                branch,
                c.worktree.clone(),
                base_sha,
                wave_drv,
                wave_model,
                wave_eff,
                wave_allow_api_billing,
                wave_drivers,
            )
        };

        let _reset_guard = CardOpGuard::new(self, run_id, thread, card, true);

        let head_out = run_git_raw(
            ws_root,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .await?;
        if !head_out.success() {
            bail!(
                "held Cook branch `{branch}` no longer exists: {}",
                head_out.stderr.trim()
            );
        }
        let branch_head_sha = head_out.stdout.trim().to_string();

        // Warn if worktree has uncommitted edits that `Land` will ignore.
        if let Some(ref wt) = worktree
            && wt.is_dir()
        {
            let card_rel = format!("threads/{thread}/cards/{card}.md");
            let thread_conv = format!("threads/{thread}/conventions.toml");
            if let Ok(st) = run_git_raw(
                wt,
                &[
                    "status",
                    "--porcelain",
                    "--",
                    &card_rel,
                    "conventions.toml",
                    &thread_conv,
                ],
            )
            .await
                && st.success()
                && !st.stdout.trim().is_empty()
            {
                self.update_card(run_id, thread, card, |c| {
                    c.push_log(format!(
                        "[fidelity:warn] worktree has uncommitted edits that Land ignores; auditing committed branch tip {}",
                        &branch_head_sha[..7.min(branch_head_sha.len())]
                    ));
                });
            }
        }

        let ws_root_buf = ws_root.to_path_buf();
        let thread_s = thread.to_string();
        let card_s = card.to_string();
        let base_s = base_sha.clone();
        let head_s = branch_head_sha.clone();
        let label = format!(
            "swarm:{}..{}",
            &base_sha[..7.min(base_sha.len())],
            &branch_head_sha[..7.min(branch_head_sha.len())]
        );
        let prepared = tokio::task::spawn_blocking(move || {
            let ws = Workspace::load(&ws_root_buf)?;
            let target = crate::referee::FidelityTarget::GitPair {
                base_oid: base_s,
                head_oid: head_s,
                label,
            };
            crate::referee::prepare_fidelity_pass(&ws, &thread_s, &card_s, &target, 1)
        })
        .await
        .map_err(|e| anyhow!("fidelity preparation task panicked: {e}"))??;

        let ws_cfg = Workspace::load(ws_root)?;
        let eff_settings = crate::settings::load_effective_settings(&ws_cfg);
        let live_allow_api_billing = eff_settings.effective_allow_api_billing(false);
        let driver_name = driver_override
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if wave_drv.trim().is_empty() {
                    None
                } else {
                    Some(wave_drv)
                }
            })
            .or(eff_settings.default_referee_driver)
            .unwrap_or_else(|| "claude-code".into());
        let model = model_override
            .filter(|s| !s.trim().is_empty())
            .or(wave_model);
        let effort = effort_override.unwrap_or(wave_eff);
        let drivers = match wave_drivers {
            Some(d) => d,
            None => crate::drivers::load_drivers(ws_root)?,
        };
        let drv = drivers
            .drivers
            .get(&driver_name)
            .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?
            .clone();

        let (fid_tx, mut fid_rx) = broadcast::channel::<String>(128);
        let mgr_stream = Arc::clone(self);
        let run_id_st = run_id.to_string();
        let thread_st = thread.to_string();
        let card_st = card.to_string();
        let pump = tokio::spawn(async move {
            loop {
                match fid_rx.recv().await {
                    Ok(line) => {
                        mgr_stream.update_card(&run_id_st, &thread_st, &card_st, |c| {
                            c.push_log(line);
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let exec_opts = crate::referee::FidelityExecOptions {
            ws_root,
            ledger_root: ws_root,
            driver_name: &driver_name,
            driver: &drv,
            model,
            effort,
            step_timeout: Some(std::time::Duration::from_secs(300)),
            log_tx: Some(&fid_tx),
            cancel_rx: Some(self.shutdown_rx.clone()),
            evidence_lock: None,
            persist_evidence: false,
            // Prevent mid-wave escalation (false -> true) while honoring human revocation (true -> false).
            allow_api_billing: wave_allow_api_billing && live_allow_api_billing,
        };
        let res = crate::referee::execute_fidelity_pass(&prepared, &exec_opts).await;
        drop(fid_tx);
        let _ = pump.await;

        let crate::referee::FidelityExecResult::Completed(out) = res? else {
            bail!("statement-fidelity check cancelled");
        };

        let verdict_str = out.verdict.as_str().to_string();
        let verdict_upper = out.verdict.as_upper().to_string();
        let summary_clean: String = out
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect();
        let rec = SwarmFidelityRecord {
            branch_head_sha: branch_head_sha.clone(),
            from_statement_hash: out.baseline.from_statement_hash.clone(),
            to_statement_hash: out.baseline.to_statement_hash.clone(),
            verdict: verdict_str,
            summary: summary_clean.clone(),
            driver: driver_name,
        };
        self.update_card(run_id, thread, card, |c| {
            if c.branch.as_deref() == Some(branch.as_str()) {
                c.fidelity_result = Some(rec);
                c.push_log(format!(
                    "[fidelity] verdict={verdict_upper} — {summary_clean}"
                ));
            }
        });
        drop(_reset_guard);

        self.snapshot()
            .ok_or_else(|| anyhow!("Cook run disappeared"))
    }

    fn begin_card_op<T>(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
        landed_msg_suffix: &str,
        extract: impl FnOnce(&SwarmCardRuntime) -> Result<T>,
    ) -> Result<(T, CardOpGuard<'_>)> {
        let extracted = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard.as_mut().ok_or_else(|| anyhow!("No Cook run found"))?;
            if run.id != run_id {
                bail!("Cook run `{run_id}` not found");
            }
            let c = run
                .find_card_mut(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in Cook run"))?;
            if c.phase.is_active() {
                bail!("Card `{thread}/{card}` is still running");
            }
            if c.phase == SwarmCardPhase::Landed {
                bail!("Card `{thread}/{card}` is already landed{landed_msg_suffix}");
            }
            if c.fidelity_running || c.op_in_progress {
                bail!("Another action is still running for `{thread}/{card}`");
            }
            let val = extract(c)?;
            c.op_in_progress = true;
            val
        };
        // Construct CardOpGuard only after dropping the `self.current` mutex guard, since
        // `CardOpGuard::drop` re-locks `self.current`.
        Ok((
            extracted,
            CardOpGuard::new(self, run_id, thread, card, false),
        ))
    }

    pub async fn land_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        evidence_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let ((branch, worktree, cached_fidelity, prev_phase, pre_conflict_phase), op_guard) = self
            .begin_card_op(run_id, thread, card, "", |c| {
                let branch = c
                    .branch
                    .clone()
                    .ok_or_else(|| anyhow!("No branch remaining to land for `{thread}/{card}`"))?;
                Ok((
                    branch,
                    c.worktree.clone(),
                    c.fidelity_result.clone(),
                    c.phase,
                    c.pre_conflict_phase,
                ))
            })?;

        // Fixed lock order (`sync_lock` -> `evidence_lock` -> `worktree_lock()`) prevents
        // deadlocks and closes races with Workbench evidence writers.
        let _sync_guard = sync_lock.lock().await;
        let _ev_guard = evidence_lock.lock().await;
        let branch_ref = format!("refs/heads/{branch}");
        let mb_out = run_git_raw(ws_root, &["merge-base", "HEAD", &branch_ref]).await?;
        if mb_out.success() && !mb_out.stdout.trim().is_empty() {
            let merge_base = mb_out.stdout.trim();
            let tamper_findings = crate::cook::detect_unauthorized_evidence_tampering_for_card(
                ws_root,
                merge_base,
                &branch_ref,
                Some((thread, card)),
            )
            .await?;
            if !tamper_findings.is_empty() {
                bail!(
                    "Refusing to land branch `{branch}` due to unauthorized `.evidence/` tampering:\n  - {}",
                    tamper_findings.join("\n  - ")
                );
            }
        }
        let landed_branch_sha = run_git_raw(ws_root, &["rev-parse", "--verify", &branch_ref])
            .await
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty());

        let pre_sh = Workspace::load(ws_root).ok().and_then(|ws| {
            ws.card(thread, card)
                .map(|d| compute_card_statement_hash(d.frontmatter.kind, &d.statement_section))
        });
        match land_branch_into_workspace(ws_root, &branch, worktree.as_deref()).await? {
            LandResult::Landed(msg) => {
                // Transition to `Landed` immediately once the branch is merged onto HEAD so a
                // failure in the secondary statement-history commit can never leave `ReviewRequired`
                // with `can_land = true` pointing at an already-deleted branch.
                let post_open_up = Workspace::load(ws_root).ok().map(|w| {
                    let ev = evaluate_workspace(&w);
                    compute_open_upstream_deps(&w, &ev, thread, card)
                });
                let effective_prev = if prev_phase == SwarmCardPhase::Conflict {
                    pre_conflict_phase.unwrap_or(prev_phase)
                } else {
                    prev_phase
                };
                let passed_like = matches!(
                    effective_prev,
                    SwarmCardPhase::Passed | SwarmCardPhase::ReviewRequired
                );
                self.update_card(run_id, thread, card, |c| {
                    if let Some(ref up) = post_open_up {
                        c.open_upstream_deps = up.clone();
                    }
                    c.phase = SwarmCardPhase::Landed;
                    c.pre_conflict_phase = None;
                    c.branch = None;
                    c.worktree = None;
                    c.summary = if passed_like && !c.open_upstream_deps.is_empty() {
                        format!(
                            "Referee pass landed (remains DEPS until upstream settles: {})",
                            c.open_upstream_deps.join(", ")
                        )
                    } else {
                        msg.clone()
                    };
                    c.push_log(format!("[cook] landed: {}", c.summary));
                });

                if let Ok(ws_post) = Workspace::load(ws_root)
                    && let Some(doc_post) = ws_post.card(thread, card)
                {
                    let post_sh = compute_card_statement_hash(
                        doc_post.frontmatter.kind,
                        &doc_post.statement_section,
                    );
                    let matched_fid = cached_fidelity.as_ref().filter(|f| {
                        landed_branch_sha.as_deref() == Some(f.branch_head_sha.as_str())
                            && f.to_statement_hash == post_sh
                    });
                    let history_spec = if pre_sh.is_some()
                        && pre_sh.as_deref() != Some(post_sh.as_str())
                    {
                        let fid_for_accept = matched_fid
                            .filter(|f| Some(f.from_statement_hash.as_str()) == pre_sh.as_deref())
                            .map(|f| f.verdict.clone());
                        Some((
                            pre_sh,
                            post_sh,
                            StatementAction::AcceptedRevision,
                            format!("Cook branch `{branch}` landed after review"),
                            fid_for_accept,
                            format!("Record accepted statement revision for {thread}/{card}"),
                        ))
                    } else {
                        matched_fid.map(|fid| {
                            // Convention-only or Definition-dep ReviewRequired drift: preserve the
                            // blind fidelity check record in `.evidence/` even though statement text
                            // stayed identical (`pre_sh == post_sh`).
                            (
                                Some(fid.from_statement_hash.clone()),
                                post_sh,
                                StatementAction::FidelityCheck,
                                format!(
                                    "[cook branch `{branch}` via {}] {}",
                                    fid.driver, fid.summary
                                ),
                                Some(fid.verdict.clone()),
                                format!("Record statement fidelity check for {thread}/{card}"),
                            )
                        })
                    };
                    if let Some((from_sh, to_sh, action, reason, fidelity, commit_msg)) =
                        history_spec
                        && let Err(e) = commit_statement_history_entry(
                            &ws_post,
                            ws_root,
                            thread,
                            card,
                            StatementHistoryCommit {
                                from_statement_hash: from_sh,
                                to_statement_hash: to_sh,
                                action,
                                reason,
                                fidelity,
                                commit_msg: &commit_msg,
                            },
                        )
                        .await
                    {
                        self.update_card(run_id, thread, card, |c| {
                            c.push_log(format!(
                                "[cook] [warn] branch landed on main, but recording statement history failed: {e}"
                            ));
                        });
                        bail!(
                            "branch `{branch}` landed on main, but recording statement history failed: {e}"
                        );
                    }
                }
            }
            LandResult::Conflict(reason) => {
                self.update_card(run_id, thread, card, |c| {
                    if c.phase != SwarmCardPhase::Conflict {
                        c.pre_conflict_phase = Some(c.phase);
                    }
                    c.phase = SwarmCardPhase::Conflict;
                    c.summary = reason.clone();
                    c.push_log(format!("[cook] cannot land yet: {reason}"));
                });
                bail!("{reason}");
            }
        }
        drop(op_guard);
        self.snapshot()
            .ok_or_else(|| anyhow!("Cook run disappeared"))
    }

    pub async fn discard_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let ((branch, worktree), op_guard) =
            self.begin_card_op(run_id, thread, card, " and cannot be discarded", |c| {
                Ok((c.branch.clone(), c.worktree.clone()))
            })?;

        let _guard = sync_lock.lock().await;
        cleanup_worktree_and_branch(ws_root, branch.as_deref(), worktree.as_deref()).await?;

        self.update_card(run_id, thread, card, |c| {
            c.branch = None;
            c.worktree = None;
            c.summary = "Branch discarded".into();
            c.push_log("[cook] worktree and branch discarded.".into());
        });
        drop(op_guard);
        self.snapshot()
            .ok_or_else(|| anyhow!("Cook run disappeared"))
    }

    fn update_card<F: FnOnce(&mut SwarmCardRuntime)>(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
        f: F,
    ) {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut run) = *guard
            && run.id == run_id
            && let Some(c) = run.find_card_mut(thread, card)
        {
            f(c);
            c.close_log_stream_if_done();
        }
    }
}

struct CardOpGuard<'a> {
    mgr: &'a SwarmManager,
    run_id: String,
    thread: String,
    card: String,
    clear_fidelity: bool,
}

impl<'a> CardOpGuard<'a> {
    fn new(
        mgr: &'a SwarmManager,
        run_id: &str,
        thread: &str,
        card: &str,
        clear_fidelity: bool,
    ) -> Self {
        Self {
            mgr,
            run_id: run_id.to_string(),
            thread: thread.to_string(),
            card: card.to_string(),
            clear_fidelity,
        }
    }
}

impl Drop for CardOpGuard<'_> {
    fn drop(&mut self) {
        self.mgr
            .update_card(&self.run_id, &self.thread, &self.card, |c| {
                c.op_in_progress = false;
                if self.clear_fidelity {
                    c.fidelity_running = false;
                }
            });
    }
}

#[cfg(test)]
mod tests;
