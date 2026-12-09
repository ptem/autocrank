use crate::cook::{CookOptions, CookPhase, CookPhaseCallback, run_cook_with_hooks};
use crate::drivers::{DriverConfig, load_drivers};
use crate::library::excerpt_body_hash;
use crate::merge::{
    MergeOutcome, StructuredFileKind, classify_structured_path, merge_evidence_3way,
    merge_excerpt_receipt_3way, merge_toml_table_3way,
};
use crate::merkle::{compute_next_frontier, current_check_file_hashes, evaluate_workspace};
use crate::model::{CardKind, EffortLevel, EvidenceFile, ExcerptVerifyReceipt};
use crate::workspace::{Workspace, is_valid_slug};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast, watch};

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
    Landed,
    Gap,
    Falsified,
    Conflict,
    Failed,
    Cancelled,
}

impl SwarmCardPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Passed
                | Self::Landed
                | Self::Gap
                | Self::Falsified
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

struct SwarmCardRuntime {
    thread: String,
    card: String,
    title: String,
    phase: SwarmCardPhase,
    step: usize,
    max_steps: usize,
    branch: Option<String>,
    worktree: Option<PathBuf>,
    summary: String,
    logs: Vec<String>,
    log_tx: broadcast::Sender<String>,
}

impl SwarmCardRuntime {
    fn key(&self) -> String {
        format!("{}/{}", self.thread, self.card)
    }

    fn snapshot(&self) -> SwarmCardStatus {
        let has_branch = self.branch.is_some();
        let can_land = has_branch
            && matches!(
                self.phase,
                SwarmCardPhase::Passed | SwarmCardPhase::Conflict | SwarmCardPhase::Gap
            );
        let can_discard =
            has_branch && self.phase.is_terminal() && self.phase != SwarmCardPhase::Landed;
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
        }
    }

    fn push_log(&mut self, line: String) {
        self.logs.push(line.clone());
        let _ = self.log_tx.send(line);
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
    cancel_tx: watch::Sender<bool>,
    cards: Vec<SwarmCardRuntime>,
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

pub struct SwarmManager {
    current: Mutex<Option<SwarmRunInternal>>,
}

impl Default for SwarmManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SwarmManager {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> Option<SwarmRunSnapshot> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(SwarmRunInternal::snapshot)
    }

    pub fn dismiss(&self) -> Result<()> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref run) = *guard
            && run.active
        {
            bail!("Cannot dismiss an active swarm wave; cancel it first.");
        }
        *guard = None;
        Ok(())
    }

    pub fn subscribe_card_logs(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Option<(Vec<String>, broadcast::Receiver<String>, bool)> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard.as_ref()?;
        if run.id != run_id {
            return None;
        }
        let cr = run.find_card(thread, card)?;
        Some((
            cr.logs.clone(),
            cr.log_tx.subscribe(),
            cr.phase.is_terminal(),
        ))
    }

    pub fn cancel(&self, run_id: &str) -> Result<SwarmRunSnapshot> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard
            .as_mut()
            .ok_or_else(|| anyhow!("No active swarm run"))?;
        if run.id != run_id {
            bail!("Swarm run `{run_id}` is not the current wave");
        }
        run.cancelled = true;
        let _ = run.cancel_tx.send(true);
        for c in &mut run.cards {
            if c.phase == SwarmCardPhase::Queued {
                c.phase = SwarmCardPhase::Cancelled;
                c.summary = "Cancelled before start".into();
                c.push_log("[swarm] cancelled before start.".into());
            } else if c.phase.is_active() {
                c.push_log(
                    "[swarm] cancellation requested; halting at next safe boundary...".into(),
                );
            }
        }
        Ok(run.snapshot())
    }

    /// Launch a single bounded frontier swarm wave. Returns the initial snapshot immediately
    /// while cards run asynchronously in isolated git worktrees.
    pub async fn start_wave(
        self: &Arc<Self>,
        ws_root: PathBuf,
        sync_lock: Arc<AsyncMutex<()>>,
        cfg: SwarmConfig,
    ) -> Result<SwarmRunSnapshot> {
        if cfg.targets.is_empty() {
            bail!("Select at least one frontier card to swarm.");
        }

        // Validate drivers
        let drivers = load_drivers(&ws_root)?;
        let dev_drv = drivers
            .drivers
            .get(&cfg.dev_driver)
            .ok_or_else(|| anyhow!("Unknown dev driver `{}`", cfg.dev_driver))?;
        if !matches!(dev_drv, DriverConfig::Cli { .. }) {
            bail!(
                "Swarm dev driver `{}` must be a runnable CLI driver",
                cfg.dev_driver
            );
        }
        if !drivers.drivers.contains_key(&cfg.referee_driver) {
            bail!("Unknown referee driver `{}`", cfg.referee_driver);
        }

        // Verify git repo with HEAD
        let head_out = run_git_raw(&ws_root, &["rev-parse", "--verify", "HEAD"]).await?;
        if !head_out.success() {
            bail!("Swarm requires a git repository with at least one commit.");
        }

        // Load workspace and validate every target is an unblocked Claim on the current frontier
        let ws = Workspace::load(&ws_root)?;
        let ws_eval = evaluate_workspace(&ws);
        let frontier = compute_next_frontier(&ws, &ws_eval, None);
        let frontier_set: BTreeSet<(String, String)> = frontier
            .iter()
            .filter(|f| f.kind == CardKind::Claim)
            .map(|f| (f.thread.clone(), f.card.clone()))
            .collect();

        let mut dedup_targets: Vec<(String, String, String)> = Vec::new();
        let mut seen = BTreeSet::new();
        for t in &cfg.targets {
            if !is_valid_slug(&t.thread) || !is_valid_slug(&t.card) {
                bail!("Invalid target slug `{}/{}`", t.thread, t.card);
            }
            let key = (t.thread.clone(), t.card.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let doc = ws
                .card(&t.thread, &t.card)
                .ok_or_else(|| anyhow!("Card `{}/{}` not found", t.thread, t.card))?;
            if doc.frontmatter.kind != CardKind::Claim {
                bail!(
                    "Card `{}/{}` is a {} card; only Claim cards can be swarmed",
                    t.thread,
                    t.card,
                    doc.frontmatter.kind
                );
            }
            if !frontier_set.contains(&key) {
                bail!(
                    "Card `{}/{}` is not on the current unblocked frontier",
                    t.thread,
                    t.card
                );
            }
            dedup_targets.push((
                t.thread.clone(),
                t.card.clone(),
                doc.frontmatter.title.clone(),
            ));
        }

        let concurrency = cfg.concurrency.clamp(1, 4);
        let max_steps = cfg.max_steps_per_card.clamp(1, 12);
        let run_id = format!("swarm-{}", Utc::now().format("%Y%m%d-%H%M%S-%3f"));
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let initial_snap = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref existing) = *guard
                && existing.active
            {
                bail!("A swarm wave (`{}`) is already running.", existing.id);
            }
            let cards = dedup_targets
                .iter()
                .map(|(th, c, title)| {
                    let (log_tx, _) = broadcast::channel::<String>(256);
                    SwarmCardRuntime {
                        thread: th.clone(),
                        card: c.clone(),
                        title: title.clone(),
                        phase: SwarmCardPhase::Queued,
                        step: 0,
                        max_steps,
                        branch: None,
                        worktree: None,
                        summary: "Queued".into(),
                        logs: vec![format!("[swarm] queued `{th}/{c}` in wave `{run_id}`")],
                        log_tx,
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

        tokio::spawn(async move {
            let mut handles = Vec::new();
            for (thread, card, _title) in dedup_targets {
                let mgr_c = Arc::clone(&mgr);
                let sem_c = Arc::clone(&sem);
                let sync_c = Arc::clone(&sync_lock);
                let ws_root_c = ws_root.clone();
                let run_id_c = run_id_bg.clone();
                let cancel_rx_c = cancel_rx.clone();
                let cfg_c = cfg.clone();

                let h = tokio::spawn(async move {
                    let Ok(_permit) = sem_c.acquire_owned().await else {
                        return;
                    };
                    if *cancel_rx_c.borrow() {
                        mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                            if c.phase == SwarmCardPhase::Queued {
                                c.phase = SwarmCardPhase::Cancelled;
                                c.summary = "Cancelled".into();
                                c.push_log("[swarm] cancelled before launch.".into());
                            }
                        });
                        return;
                    }

                    let branch_name = format!("swarm/{run_id_c}/{thread}-{card}");
                    let (cook_tx, mut cook_rx) = broadcast::channel::<String>(256);
                    let mgr_log = Arc::clone(&mgr_c);
                    let rid_log = run_id_c.clone();
                    let th_log = thread.clone();
                    let cd_log = card.clone();
                    let log_pump = tokio::spawn(async move {
                        while let Ok(line) = cook_rx.recv().await {
                            mgr_log.update_card(&rid_log, &th_log, &cd_log, |c| {
                                c.push_log(line);
                            });
                        }
                    });

                    let mgr_cb = Arc::clone(&mgr_c);
                    let rid_cb = run_id_c.clone();
                    let th_cb = thread.clone();
                    let cd_cb = card.clone();
                    let phase_cb: CookPhaseCallback = Arc::new(move |phase, step, msg| {
                        let mapped = match phase {
                            CookPhase::Falsifying => SwarmCardPhase::Falsifying,
                            CookPhase::Developing => SwarmCardPhase::Developing,
                            CookPhase::Checking => SwarmCardPhase::Checking,
                            CookPhase::Refereeing => SwarmCardPhase::Refereeing,
                            CookPhase::Passed => SwarmCardPhase::Passed,
                            CookPhase::Gap => SwarmCardPhase::Gap,
                            CookPhase::Falsified => SwarmCardPhase::Falsified,
                            CookPhase::Stopped => SwarmCardPhase::Cancelled,
                        };
                        mgr_cb.update_card(&rid_cb, &th_cb, &cd_cb, |c| {
                            c.phase = mapped;
                            c.step = step;
                            c.summary = msg.to_string();
                        });
                    });

                    let opts = CookOptions {
                        thread: thread.clone(),
                        claim: Some(card.clone()),
                        max_steps,
                        step_timeout_secs: cfg_c.step_timeout_secs.clamp(30, 3600),
                        dev_driver: cfg_c.dev_driver.clone(),
                        referee_driver: cfg_c.referee_driver.clone(),
                        dev_model: cfg_c.dev_model.clone(),
                        referee_model: cfg_c.referee_model.clone(),
                        dev_effort: cfg_c.dev_effort,
                        referee_effort: cfg_c.referee_effort,
                    };

                    mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                        c.phase = SwarmCardPhase::Checking;
                        c.branch = Some(branch_name.clone());
                        c.summary = "Starting worktree".into();
                    });

                    let res = run_cook_with_hooks(
                        &ws_root_c,
                        opts,
                        Some(branch_name.clone()),
                        Some(cook_tx),
                        Some(phase_cb),
                        Some(cancel_rx_c.clone()),
                    )
                    .await;
                    let _ = log_pump.await;

                    match res {
                        Ok(outcome) => {
                            let cancelled_now = *cancel_rx_c.borrow();
                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                c.branch = Some(outcome.branch.clone());
                                c.worktree = Some(outcome.worktree.clone());
                                c.step = outcome.steps_run;
                            });
                            if cancelled_now && outcome.final_phase == CookPhase::Stopped {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Cancelled;
                                    c.summary = "Cancelled".into();
                                    c.push_log("[swarm] cancelled.".into());
                                });
                            } else if outcome.final_phase == CookPhase::Passed {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Passed;
                                    c.summary = outcome.summary.clone();
                                    c.push_log("[swarm] card passed referee.".into());
                                });
                                if cfg_c.auto_land && !cancelled_now {
                                    let _guard = sync_c.lock().await;
                                    match land_branch_into_workspace(
                                        &ws_root_c,
                                        &outcome.branch,
                                        Some(&outcome.worktree),
                                    )
                                    .await
                                    {
                                        Ok(LandResult::Landed(msg)) => {
                                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                c.phase = SwarmCardPhase::Landed;
                                                c.branch = None;
                                                c.worktree = None;
                                                c.summary = msg.clone();
                                                c.push_log(format!(
                                                    "[swarm] landed cleanly: {msg}"
                                                ));
                                            });
                                        }
                                        Ok(LandResult::Conflict(reason)) => {
                                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                c.phase = SwarmCardPhase::Conflict;
                                                c.summary = reason.clone();
                                                c.push_log(format!(
                                                    "[swarm] auto-land skipped (branch preserved): {reason}"
                                                ));
                                            });
                                        }
                                        Err(e) => {
                                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                c.phase = SwarmCardPhase::Conflict;
                                                c.summary = format!("Land error: {e}");
                                                c.push_log(format!("[swarm] land error: {e:#}"));
                                            });
                                        }
                                    }
                                }
                            } else if outcome.final_phase == CookPhase::Falsified {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Falsified;
                                    c.summary = outcome.summary.clone();
                                    c.push_log(format!(
                                        "[swarm] falsified (branch `{}` preserved): {}",
                                        outcome.branch, outcome.summary
                                    ));
                                });
                            } else {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Gap;
                                    c.summary = if outcome.summary.is_empty() {
                                        "Referee GAP (branch preserved)".into()
                                    } else {
                                        outcome.summary.clone()
                                    };
                                    c.push_log(format!(
                                        "[swarm] stopped with gap (branch `{}` preserved): {}",
                                        outcome.branch, c.summary
                                    ));
                                });
                            }
                        }
                        Err(e) => {
                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                c.phase = SwarmCardPhase::Failed;
                                c.summary = format!("{e}");
                                c.push_log(format!("[swarm] [error] {e:#}"));
                            });
                        }
                    }
                });
                handles.push(h);
            }

            for h in handles {
                let _ = h.await;
            }
            let mut guard = mgr.current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut run) = *guard
                && run.id == run_id_bg
            {
                run.active = false;
                run.finished_at = Some(Utc::now());
            }
        });

        Ok(initial_snap)
    }

    pub async fn land_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let (branch, worktree) = {
            let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard
                .as_ref()
                .ok_or_else(|| anyhow!("No swarm wave found"))?;
            if run.id != run_id {
                bail!("Swarm wave `{run_id}` not found");
            }
            let c = run
                .find_card(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in swarm wave"))?;
            if c.phase.is_active() {
                bail!("Card `{thread}/{card}` is still running");
            }
            let branch = c
                .branch
                .clone()
                .ok_or_else(|| anyhow!("No branch remaining to land for `{thread}/{card}`"))?;
            (branch, c.worktree.clone())
        };

        let _guard = sync_lock.lock().await;
        match land_branch_into_workspace(ws_root, &branch, worktree.as_deref()).await? {
            LandResult::Landed(msg) => {
                self.update_card(run_id, thread, card, |c| {
                    c.phase = SwarmCardPhase::Landed;
                    c.branch = None;
                    c.worktree = None;
                    c.summary = msg.clone();
                    c.push_log(format!("[swarm] landed: {msg}"));
                });
            }
            LandResult::Conflict(reason) => {
                self.update_card(run_id, thread, card, |c| {
                    c.phase = SwarmCardPhase::Conflict;
                    c.summary = reason.clone();
                    c.push_log(format!("[swarm] cannot land yet: {reason}"));
                });
                bail!("{reason}");
            }
        }
        self.snapshot()
            .ok_or_else(|| anyhow!("Swarm wave disappeared"))
    }

    pub async fn discard_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let (branch, worktree) = {
            let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard
                .as_ref()
                .ok_or_else(|| anyhow!("No swarm wave found"))?;
            if run.id != run_id {
                bail!("Swarm wave `{run_id}` not found");
            }
            let c = run
                .find_card(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in swarm wave"))?;
            if c.phase.is_active() {
                bail!("Card `{thread}/{card}` is still running");
            }
            (c.branch.clone(), c.worktree.clone())
        };

        let _guard = sync_lock.lock().await;
        cleanup_worktree_and_branch(ws_root, branch.as_deref(), worktree.as_deref()).await;

        self.update_card(run_id, thread, card, |c| {
            c.branch = None;
            c.worktree = None;
            c.summary = "Branch discarded".into();
            c.push_log("[swarm] worktree and branch discarded.".into());
        });
        self.snapshot()
            .ok_or_else(|| anyhow!("Swarm wave disappeared"))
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
        }
    }
}

#[derive(Debug)]
pub enum LandResult {
    Landed(String),
    Conflict(String),
}

struct GitOut {
    code: i32,
    stdout: String,
    stderr: String,
}

impl GitOut {
    fn success(&self) -> bool {
        self.code == 0
    }
}

async fn run_git_raw(dir: &Path, args: &[&str]) -> Result<GitOut> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    Ok(GitOut {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

async fn git_show_stage(dir: &Path, stage: u8, rel: &str) -> Option<String> {
    let spec = format!(":{stage}:{rel}");
    let out = run_git_raw(dir, &["show", &spec]).await.ok()?;
    if out.success() {
        Some(out.stdout)
    } else {
        None
    }
}

async fn cleanup_worktree_and_branch(
    ws_root: &Path,
    branch: Option<&str>,
    worktree: Option<&Path>,
) {
    if let Some(wt) = worktree {
        if let Some(wt_str) = wt.to_str() {
            let _ = run_git_raw(ws_root, &["worktree", "remove", "--force", wt_str]).await;
        }
        if wt.exists() {
            let _ = tokio::fs::remove_dir_all(wt).await;
        }
    }
    let _ = run_git_raw(ws_root, &["worktree", "prune"]).await;
    if let Some(br) = branch {
        let _ = run_git_raw(ws_root, &["branch", "-D", br]).await;
    }
}

/// Safely land a swarm card branch into the main working tree:
/// 1. Refuses if the main working tree has uncommitted changes (leaves branch intact).
/// 2. Attempts `git merge --no-edit <branch>`.
/// 3. If conflicts are strictly confined to structured registry TOMLs (`conventions.toml`,
///    `routes.toml`, `sources.toml`, `library/index.toml`) or `.evidence/<t>/<card>.json`,
///    resolves them deterministically via `crate::merge`.
/// 4. On any unresolvable conflict, runs `git merge --abort` so the working tree stays spotless
///    and preserves the swarm branch for manual inspection or later landing.
pub async fn land_branch_into_workspace(
    ws_root: &Path,
    branch: &str,
    worktree: Option<&Path>,
) -> Result<LandResult> {
    let status = run_git_raw(ws_root, &["status", "--porcelain"]).await?;
    if !status.success() {
        bail!("git status failed: {}", status.stderr.trim());
    }
    if !status.stdout.trim().is_empty() {
        return Ok(LandResult::Conflict(
            "Main working tree has uncommitted changes; commit or stash before landing.".into(),
        ));
    }

    let ahead = run_git_raw(
        ws_root,
        &["rev-list", "--count", &format!("HEAD..{branch}")],
    )
    .await?;
    if ahead.success() && ahead.stdout.trim() == "0" {
        cleanup_worktree_and_branch(ws_root, Some(branch), worktree).await;
        return Ok(LandResult::Landed("Already up to date".into()));
    }

    let merge = run_git_raw(ws_root, &["merge", "--no-edit", branch]).await?;
    if merge.success() {
        cleanup_worktree_and_branch(ws_root, Some(branch), worktree).await;
        return Ok(LandResult::Landed("Merged cleanly".into()));
    }

    // Inspect unmerged files; resolve structured registries/evidence deterministically if possible.
    let unmerged_out = run_git_raw(ws_root, &["diff", "--name-only", "--diff-filter=U"]).await?;
    let unmerged: Vec<String> = unmerged_out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();

    if unmerged.is_empty() {
        let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
        let msg = if merge.stderr.trim().is_empty() {
            merge.stdout.trim().to_string()
        } else {
            merge.stderr.trim().to_string()
        };
        return Ok(LandResult::Conflict(format!("Merge failed: {msg}")));
    }

    let mut toml_paths = Vec::new();
    let mut ev_paths = Vec::new();
    let mut ex_ev_paths = Vec::new();
    let mut non_structured = Vec::new();
    for rel in &unmerged {
        match classify_structured_path(rel) {
            Some(
                kind @ (StructuredFileKind::ConventionsToml
                | StructuredFileKind::SourcesToml
                | StructuredFileKind::RoutesToml),
            ) => toml_paths.push((rel.clone(), kind)),
            Some(StructuredFileKind::CardEvidenceJson) => ev_paths.push(rel.clone()),
            Some(StructuredFileKind::ExcerptReceiptJson) => ex_ev_paths.push(rel.clone()),
            _ => non_structured.push(rel.clone()),
        }
    }

    if !non_structured.is_empty() {
        let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
        return Ok(LandResult::Conflict(format!(
            "Merge conflict in {}",
            non_structured.join(", ")
        )));
    }

    let mut auto_resolved = Vec::new();

    // Resolve TOML registry files first so post-merge Merkle hashes include merged conventions
    for (rel, kind) in &toml_paths {
        let Some(table_key) = kind.toml_table_key() else {
            let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
            return Ok(LandResult::Conflict(format!("Conflict in {rel}")));
        };
        let base = git_show_stage(ws_root, 1, rel).await;
        let ours = git_show_stage(ws_root, 2, rel).await;
        let theirs = git_show_stage(ws_root, 3, rel).await;
        match merge_toml_table_3way(
            base.as_deref(),
            ours.as_deref(),
            theirs.as_deref(),
            table_key,
        ) {
            Ok(MergeOutcome::Clean(merged)) => {
                let abs = ws_root.join(rel);
                if let Some(parent) = abs.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                tokio::fs::write(&abs, merged).await?;
                let add = run_git_raw(ws_root, &["add", rel]).await?;
                if !add.success() {
                    let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                    return Ok(LandResult::Conflict(format!("Failed to stage {rel}")));
                }
                auto_resolved.push(rel.clone());
            }
            Ok(MergeOutcome::Deleted) => {
                let _ = run_git_raw(ws_root, &["rm", "-f", rel]).await;
                auto_resolved.push(rel.clone());
            }
            Ok(MergeOutcome::Conflict { reasons }) => {
                let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                return Ok(LandResult::Conflict(format!(
                    "Conflict in {rel}: {}",
                    reasons.join("; ")
                )));
            }
            Err(e) => {
                let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                return Ok(LandResult::Conflict(format!("Failed to merge {rel}: {e}")));
            }
        }
    }

    // Resolve card and excerpt evidence JSON files using post-merge workspace Merkle hashes
    if !ev_paths.is_empty() || !ex_ev_paths.is_empty() {
        let ws_post = Workspace::load(ws_root).ok();
        let eval_post = ws_post.as_ref().map(evaluate_workspace);
        for rel in &ev_paths {
            let base: Option<EvidenceFile> = git_show_stage(ws_root, 1, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let ours: Option<EvidenceFile> = git_show_stage(ws_root, 2, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let theirs: Option<EvidenceFile> = git_show_stage(ws_root, 3, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let mut cur_hash: Option<String> = None;
            let mut cur_legacy: Option<String> = None;
            let mut cur_check_hashes: BTreeMap<String, String> = BTreeMap::new();
            if let Some(rest) = rel.strip_prefix(".evidence/")
                && let Some((th, fname)) = rest.split_once('/')
                && let Some(cid) = fname.strip_suffix(".json")
                && let (Some(ws_p), Some(ev_p)) = (&ws_post, &eval_post)
                && let Some(st) = ev_p.card(th, cid)
            {
                cur_hash = Some(st.merkle_hash.clone());
                cur_legacy = st.legacy_merkle_hash.clone();
                if let (Some(td), Some(doc)) = (ws_p.threads.get(th), ws_p.card(th, cid)) {
                    cur_check_hashes = current_check_file_hashes(td, doc);
                }
            }
            match merge_evidence_3way(
                base.as_ref(),
                ours.as_ref(),
                theirs.as_ref(),
                cur_hash.as_deref(),
                cur_legacy.as_deref(),
                &cur_check_hashes,
            ) {
                MergeOutcome::Clean(merged) => {
                    let abs = ws_root.join(rel);
                    if let Some(parent) = abs.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                    let txt = serde_json::to_string_pretty(&merged)? + "\n";
                    tokio::fs::write(&abs, txt).await?;
                    let add = run_git_raw(ws_root, &["add", rel]).await?;
                    if !add.success() {
                        let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                        return Ok(LandResult::Conflict(format!("Failed to stage {rel}")));
                    }
                    auto_resolved.push(rel.clone());
                }
                MergeOutcome::Deleted => {
                    let _ = run_git_raw(ws_root, &["rm", "-f", rel]).await;
                    auto_resolved.push(rel.clone());
                }
                MergeOutcome::Conflict { reasons } => {
                    let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                    return Ok(LandResult::Conflict(format!(
                        "Evidence conflict in {rel}: {}",
                        reasons.join("; ")
                    )));
                }
            }
        }
        for rel in &ex_ev_paths {
            let base: Option<ExcerptVerifyReceipt> = git_show_stage(ws_root, 1, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let ours: Option<ExcerptVerifyReceipt> = git_show_stage(ws_root, 2, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let theirs: Option<ExcerptVerifyReceipt> = git_show_stage(ws_root, 3, rel)
                .await
                .and_then(|s| serde_json::from_str(&s).ok());
            let cur_body_hash = rel
                .strip_prefix(".evidence/_excerpts/")
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(sid, fname)| {
                    let slug = fname.strip_suffix(".json")?;
                    let ex = ws_post.as_ref()?.library.excerpts.get(sid)?.get(slug)?;
                    Some(excerpt_body_hash(&ex.verbatim_body))
                });
            match merge_excerpt_receipt_3way(
                base.as_ref(),
                ours.as_ref(),
                theirs.as_ref(),
                cur_body_hash.as_deref(),
            ) {
                MergeOutcome::Clean(merged) => {
                    let abs = ws_root.join(rel);
                    if let Some(parent) = abs.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                    let txt = serde_json::to_string_pretty(&merged)? + "\n";
                    tokio::fs::write(&abs, txt).await?;
                    let add = run_git_raw(ws_root, &["add", rel]).await?;
                    if !add.success() {
                        let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                        return Ok(LandResult::Conflict(format!("Failed to stage {rel}")));
                    }
                    auto_resolved.push(rel.clone());
                }
                MergeOutcome::Deleted => {
                    let _ = run_git_raw(ws_root, &["rm", "-f", rel]).await;
                    auto_resolved.push(rel.clone());
                }
                MergeOutcome::Conflict { reasons } => {
                    let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
                    return Ok(LandResult::Conflict(format!(
                        "Excerpt receipt conflict in {rel}: {}",
                        reasons.join("; ")
                    )));
                }
            }
        }
    }

    let commit = run_git_raw(ws_root, &["commit", "--no-edit"]).await?;
    if !commit.success() {
        let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
        return Ok(LandResult::Conflict(format!(
            "Merge commit failed: {}",
            commit.stderr.trim()
        )));
    }

    cleanup_worktree_and_branch(ws_root, Some(branch), worktree).await;
    Ok(LandResult::Landed(format!(
        "Merged cleanly (auto-merged {})",
        auto_resolved.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, EpistemicState, VerificationMode};
    use crate::workspace::{create_card, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    async fn git_init_commit(root: &Path) {
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["add", "-A"],
            vec!["commit", "-m", "init"],
        ] {
            let o = run_git_raw(root, &args).await.unwrap();
            assert!(o.success(), "git {args:?} failed: {}", o.stderr);
        }
    }

    fn write_mock_drivers(root: &Path, dev_script: &str, ref_script: &str) {
        let dev_path = root.join("mock_dev.sh");
        let ref_path = root.join("mock_ref.sh");
        fs::write(&dev_path, dev_script).unwrap();
        fs::write(&ref_path, ref_script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dev_path, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&ref_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let drivers_toml = format!(
            r#"[drivers.mock-dev]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true

[drivers.mock-ref]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true
"#,
            dev_path.display(),
            ref_path.display(),
        );
        fs::write(root.join("drivers.toml"), drivers_toml).unwrap();
    }

    #[tokio::test]
    async fn swarm_runs_frontier_antichain_in_parallel_and_auto_merges_shared_conventions() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
        create_card(root, "t1", "leaf-b", "Leaf B", CardKind::Claim).unwrap();

        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for slug in ["leaf-a", "leaf-b"] {
            let p = root.join(format!("threads/t1/cards/{slug}.md"));
            fs::write(
                &p,
                format!(
                    r#"+++
title = "Card {slug}"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$ ({slug}).

## Proof

By the additive identity axiom for $\mathbb{{N}}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#
                ),
            )
            .unwrap();
        }

        // Mock dev script inspects the target card header, adds a disjoint key to
        // `threads/t1/conventions.toml`, and appends a clarifying line to the card proof.
        let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
BR="$(git rev-parse --abbrev-ref HEAD)"
if echo "$BR" | grep -q "leaf-a"; then
  CARD="leaf-a"
  KEY="alpha_a"
else
  CARD="leaf-b"
  KEY="beta_b"
fi
cat >> "threads/t1/conventions.toml" <<EOF

[symbols.$KEY]
symbol = "$KEY"
definition = "Added by swarm worker for $CARD"
EOF
printf "\nVerified detail for %s.\n" "$CARD" >> "threads/t1/cards/$CARD.md"
echo "updated $CARD"
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Proof is direct and complete.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);
        // Ignore the mock scripts in git so untracked check stays clean
        fs::write(
            root.join(".gitignore"),
            "mock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                SwarmConfig {
                    targets: vec![
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-a".into(),
                        },
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-b".into(),
                        },
                    ],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 2,
                    auto_land: true,
                },
            )
            .await
            .unwrap();
        assert!(snap.active);
        assert_eq!(snap.cards.len(), 2);

        // Wait for wave to finish
        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let final_snap = mgr.snapshot().unwrap();
        assert!(!final_snap.active);
        for c in &final_snap.cards {
            assert_eq!(
                c.phase,
                SwarmCardPhase::Landed,
                "card {} failed to land: {}",
                c.key,
                c.summary
            );
            assert!(c.branch.is_none());
        }

        // Verify both disjoint convention keys merged cleanly and both cards are RefereedPass
        let ws = Workspace::load(root).unwrap();
        assert!(ws.threads["t1"].conventions.symbols.contains_key("alpha_a"));
        assert!(ws.threads["t1"].conventions.symbols.contains_key("beta_b"));
        let eval = evaluate_workspace(&ws);
        assert_eq!(
            eval.threads["t1"].states["leaf-a"].state,
            EpistemicState::RefereedPass
        );
        assert_eq!(
            eval.threads["t1"].states["leaf-b"].state,
            EpistemicState::RefereedPass
        );
    }

    #[tokio::test]
    async fn swarm_dirty_tree_preserves_branch_as_conflict_and_manual_land_succeeds() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-dirty", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            root.join("threads/t1/cards/leaf-a.md"),
            r#"+++
title = "Leaf A"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For all $n \ge 1$, $n = n$.

## Proof

Reflexivity of equality holds directly for every natural number $n$.
"#,
        )
        .unwrap();
        let dev_script = r#"#!/bin/sh
cat >/dev/null
printf "\nChecked reflexivity.\n" >> "threads/t1/cards/leaf-a.md"
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Complete.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);
        fs::write(
            root.join(".gitignore"),
            "mock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        // Dirty an unrelated file on main so auto-land refuses to touch the working tree
        fs::write(root.join("notes-dirty.txt"), "local edits\n").unwrap();

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-a".into(),
                    }],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: true,
                },
            )
            .await
            .unwrap();
        let run_id = snap.id.clone();

        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let after_dirty = mgr.snapshot().unwrap();
        assert_eq!(after_dirty.cards[0].phase, SwarmCardPhase::Conflict);
        assert!(after_dirty.cards[0].can_land);
        assert!(after_dirty.cards[0].branch.is_some());

        // Remove dirty file and trigger one-click manual land
        fs::remove_file(root.join("notes-dirty.txt")).unwrap();
        let landed = mgr
            .land_card(root, &sync_lock, &run_id, "t1", "leaf-a")
            .await
            .unwrap();
        assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
        assert!(landed.cards[0].branch.is_none());
    }
}
