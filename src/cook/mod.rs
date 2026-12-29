mod branch;
mod budget;
mod guard;
mod native_dev;

pub use branch::*;
pub use budget::{BudgetLedger, BudgetSnapshot, EXIT_CODE_BUDGET_EXHAUSTED};
pub use guard::*;

use crate::drivers::{
    DriverConfig, DriverRole, InvokeOptions, infer_model_family,
    invoke_driver_with_options_streaming, is_dev_capable, is_driver_runnable,
    is_native_http_dev_driver, load_drivers,
};
use crate::frontier::{check_card_cookable, collect_prereqs, compute_next_frontier_for};
#[cfg(test)]
use crate::git::{PorcelainEntry, parse_porcelain_z};
use crate::merkle::{CardKey, WorkspaceEvaluation, evaluate_workspace, parse_card_ref};
use crate::model::*;
use crate::referee::{
    PreparedRefereePass, PromptRole, RefereeExecOptions, RefereeExecResult, RefereePrep,
    append_cook_worker_instructions, compose_prompt, execute_prepared_referee_pass,
    prepare_referee_pass_with_diff_base,
};
#[cfg(test)]
use crate::runners::run_bound_check;
use crate::runners::{
    BoundCheckOptions, BoundCheckOutcome, execute_bound_check_with_options,
    persist_check_receipt_with_lock,
};
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use guard::{
    WorkerCommitCtx, card_check_state_digest, list_porcelain_paths, parse_diff_name_status_z,
    stage_and_commit_worker_changes, verify_no_evidence_tampering,
    verify_no_excerpt_self_verification, verify_no_role_or_provenance_tampering,
    verify_target_card_parses_cleanly,
};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{broadcast, watch};
use tokio::time::{Duration, timeout};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CookPhase {
    Falsifying,
    Developing,
    Checking,
    Refereeing,
    Passed,
    Gap,
    Abstained,
    Falsified,
    BudgetExhausted,
    Stopped,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CookOutcome {
    pub branch: String,
    pub worktree: PathBuf,
    pub base_sha: String,
    pub head_sha: String,
    pub final_phase: CookPhase,
    pub steps_run: usize,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetSnapshot>,
}

pub type CookPhaseCallback = Arc<dyn Fn(CookPhase, usize, &str) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct CookOptions {
    pub thread: String,
    pub claim: Option<String>,
    /// Optional target card whose prerequisites (`--for <card>`) scope this cook run
    /// across threads bottom-up. Mutually exclusive with `claim`.
    pub for_target: Option<CardKey>,
    pub max_steps: usize,
    pub step_timeout_secs: u64,
    pub dev_driver: String,
    pub referee_driver: String,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: EffortLevel,
    pub referee_effort: EffortLevel,
    /// Optional independent second-opinion referee driver run automatically when primary
    /// returns `PASS` on a card with >=1 prior non-precheck `GAP`/`FAIL` in `referee_history`.
    pub second_opinion_driver: Option<String>,
    pub second_opinion_model: Option<String>,
    pub second_opinion_effort: Option<EffortLevel>,
    pub allow_api_billing: bool,
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
}

/// Typed wrapper tagging driver invocation failures with the exact `(driver, model)` that failed,
/// so Swarm provider cooldowns never misattribute a second-opinion failure to the primary referee.
#[derive(Debug)]
pub struct DriverStepError {
    pub driver: String,
    pub model: Option<String>,
    pub source: anyhow::Error,
}

impl std::fmt::Display for DriverStepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.source)
    }
}

impl std::error::Error for DriverStepError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

fn wrap_driver_err(driver: &str, model: Option<&str>, source: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(DriverStepError {
        driver: driver.to_string(),
        model: model.map(|s| s.to_string()),
        source,
    })
}

static COOK_EMIT_TO_STDERR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Scoped guard routing `[cook]` human progress lines to stderr while `--json` output is active.
pub struct CookEmitStderrGuard;

impl CookEmitStderrGuard {
    pub fn enter() -> Self {
        COOK_EMIT_TO_STDERR.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for CookEmitStderrGuard {
    fn drop(&mut self) {
        COOK_EMIT_TO_STDERR.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn emit(tx: &Option<broadcast::Sender<String>>, msg: String) {
    if let Some(t) = tx {
        let _ = t.send(msg.clone());
    }
    if COOK_EMIT_TO_STDERR.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        eprintln!("{msg}");
    } else {
        println!("{msg}");
    }
}

async fn run_git_raw_stdout(dir: &Path, args: &[&str]) -> Result<String> {
    let out = crate::git::run_git_raw(dir, args, None).await?;
    if !out.success() {
        bail!("git {:?} failed: {}", args, out.stderr.trim());
    }
    Ok(out.stdout)
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(run_git_raw_stdout(dir, args).await?.trim().to_string())
}

/// Stage the specified paths in `wt_dir` and commit them if anything is staged, propagating all
/// Git staging/commit errors (and never bypassing user signing or hook policies).
async fn stage_and_commit_paths(wt_dir: &Path, paths: &[&str], commit_msg: &str) -> Result<bool> {
    if paths.is_empty() {
        return Ok(false);
    }
    let mut add_args: Vec<&str> = Vec::with_capacity(paths.len() + 2);
    add_args.push("add");
    add_args.push("--");
    add_args.extend(paths.iter().copied());
    run_git(wt_dir, &add_args).await?;
    let diff_out = crate::git::run_git_raw(wt_dir, &["diff", "--cached", "--quiet"], None).await?;
    match diff_out.code {
        0 => Ok(false),
        1 => {
            run_git(wt_dir, &["commit", "-m", commit_msg]).await?;
            Ok(true)
        }
        _ => bail!(
            "git diff --cached --quiet failed: {}",
            diff_out.stderr.trim()
        ),
    }
}

/// Stage and commit ONLY the target card's `.evidence/<thread>/<claim>.json` file (never
/// wholesale `git add .evidence`), propagating any Git failure loudly.
async fn commit_card_evidence(
    wt_dir: &Path,
    thread: &str,
    claim: &str,
    commit_msg: &str,
) -> Result<bool> {
    let ev_rel = format!(".evidence/{thread}/{claim}.json");
    if !wt_dir.join(&ev_rel).exists() {
        return Ok(false);
    }
    stage_and_commit_paths(wt_dir, &[ev_rel.as_str()], commit_msg).await
}

async fn verify_cook_worktree_git_integrity(
    ws_root: &Path,
    wt_dir: &Path,
    expected_branch: Option<&str>,
) -> Result<()> {
    if let Some(main_dirs) = crate::git::resolve_git_dirs(ws_root) {
        crate::git::verify_linked_worktree_dot_git(wt_dir, &main_dirs.common_dir)?;
    }
    if let Some(branch) = expected_branch {
        let expected_ref = format!("refs/heads/{branch}");
        let sym =
            crate::git::run_git_raw(wt_dir, &["symbolic-ref", "-q", "HEAD"], Some(10)).await?;
        if !sym.success() || sym.stdout.trim() != expected_ref {
            bail!(
                "automated worker detached HEAD or switched branches in worktree (expected `{expected_ref}`, got `{}`)",
                if sym.success() {
                    sym.stdout.trim()
                } else {
                    "detached HEAD"
                }
            );
        }
    }
    Ok(())
}

struct CookBoundCheckCtx<'a> {
    trusted_main_ws: Option<&'a Path>,
    expected_branch: Option<&'a str>,
    wt_dir: &'a Path,
    ws: &'a Workspace,
    thread: &'a str,
    claim: &'a str,
    check_id: &'a str,
    opts: BoundCheckOptions,
}

/// Execute one bound check inside an automated cook worktree with bounded timeout and
/// cancellation, immediately verify the check script did not tamper with `.git`, `.evidence/`,
/// or Git `HEAD`, and only then persist the receipt.
async fn run_cook_bound_check(
    ctx: CookBoundCheckCtx<'_>,
) -> Result<Option<Box<crate::model::CheckReceipt>>> {
    let CookBoundCheckCtx {
        trusted_main_ws,
        expected_branch,
        wt_dir,
        ws,
        thread,
        claim,
        check_id,
        opts,
    } = ctx;
    // Anchor the trust root BEFORE untrusted check code executes inside `wt_dir`.
    let pre_main_ws = trusted_main_ws
        .map(Path::to_path_buf)
        .or_else(|| crate::git::main_worktree_workspace_root(wt_dir));
    let pre_check_sha = run_git(wt_dir, &["rev-parse", "HEAD"]).await?;
    let outcome = execute_bound_check_with_options(ws, thread, claim, check_id, opts).await?;
    match outcome {
        BoundCheckOutcome::Completed(rec) => {
            if let Some(ref main_ws) = pre_main_ws {
                verify_cook_worktree_git_integrity(main_ws, wt_dir, expected_branch).await?;
            }
            verify_no_evidence_tampering(wt_dir, &pre_check_sha).await?;
            verify_no_excerpt_self_verification(wt_dir, &pre_check_sha).await?;
            let post_check_sha = run_git(wt_dir, &["rev-parse", "HEAD"]).await?;
            if post_check_sha != pre_check_sha {
                match run_git(wt_dir, &["reset", "--hard", &pre_check_sha]).await {
                    Ok(_) => bail!(
                        "bound check `{check_id}` unexpectedly modified Git HEAD ({pre_check_sha} -> {post_check_sha}); reverted and halted"
                    ),
                    Err(re) => bail!(
                        "bound check `{check_id}` unexpectedly modified Git HEAD ({pre_check_sha} -> {post_check_sha}); `git reset --hard` failed ({re}); worktree may be dirty"
                    ),
                }
            }
            persist_check_receipt_with_lock(ws, thread, claim, &rec, None).await?;
            Ok(Some(rec))
        }
        BoundCheckOutcome::Cancelled => Ok(None),
        BoundCheckOutcome::TimedOut(d) => {
            bail!("bound check `{check_id}` timed out after {}s", d.as_secs())
        }
    }
}

pub(crate) use crate::worktree::worktree_lock;

/// Callback fired right after `git worktree add` succeeds so callers (like Swarm) can record
/// the linked worktree path and `base_sha` before any worker step runs or fails.
pub(crate) type CookWorktreeCallback = Arc<dyn Fn(&Path, &str) + Send + Sync>;

#[derive(Default)]
pub(crate) struct CookRuntimeHooks {
    pub(crate) branch_override: Option<String>,
    pub(crate) log_tx: Option<broadcast::Sender<String>>,
    pub(crate) phase_cb: Option<CookPhaseCallback>,
    pub(crate) worktree_cb: Option<CookWorktreeCallback>,
    pub(crate) cancel_rx: Option<watch::Receiver<bool>>,
    pub(crate) sync_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    pub(crate) pinned_drivers: Option<crate::drivers::DriversFile>,
    pub(crate) pinned_referee_eval: Option<(bool, u8)>,
    pub(crate) budget: Option<Arc<BudgetLedger>>,
}

/// Run a bounded unattended research loop on an isolated git worktree/branch, returning the full
/// structured `CookOutcome`.
pub async fn run_cook_outcome(
    ws_root: &Path,
    opts: CookOptions,
    log_tx: Option<broadcast::Sender<String>>,
) -> Result<CookOutcome> {
    run_cook_with_hooks(ws_root, opts, None, log_tx, None, None).await
}

fn is_cancelled(cancel_rx: &Option<watch::Receiver<bool>>) -> bool {
    cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
}

fn notify_phase(cb: &Option<CookPhaseCallback>, phase: CookPhase, step: usize, msg: &str) {
    if let Some(f) = cb {
        f(phase, step, msg);
    }
}

/// Like `run_cook_outcome`, with optional custom branch name, progress callbacks, and cancellation.
pub async fn run_cook_with_hooks(
    ws_root: &Path,
    opts: CookOptions,
    branch_override: Option<String>,
    log_tx: Option<broadcast::Sender<String>>,
    phase_cb: Option<CookPhaseCallback>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<CookOutcome> {
    run_cook_with_runtime_hooks(
        ws_root,
        opts,
        CookRuntimeHooks {
            branch_override,
            log_tx,
            phase_cb,
            worktree_cb: None,
            cancel_rx,
            sync_lock: None,
            pinned_drivers: None,
            pinned_referee_eval: None,
            budget: None,
        },
    )
    .await
}

struct ResolvedCookDrivers {
    dev_drv: DriverConfig,
    ref_drv: DriverConfig,
    second_opinion: Option<(String, DriverConfig)>,
    second_opinion_model: Option<String>,
}

fn resolve_cook_drivers(
    ws_root: &Path,
    opts: &CookOptions,
    log_tx: &Option<broadcast::Sender<String>>,
    pinned_drivers: Option<&crate::drivers::DriversFile>,
) -> Result<ResolvedCookDrivers> {
    let owned_drivers;
    let drivers = match pinned_drivers {
        Some(d) => d,
        None => {
            owned_drivers = load_drivers(ws_root)?;
            &owned_drivers
        }
    };
    let dev_drv = drivers
        .drivers
        .get(&opts.dev_driver)
        .ok_or_else(|| anyhow!("unknown dev driver `{}`", opts.dev_driver))?
        .clone();
    if !is_dev_capable(&dev_drv) {
        bail!(
            "develop/falsify driver `{}` is not dev-capable",
            opts.dev_driver
        );
    }
    if !is_driver_runnable(&dev_drv) {
        bail!(
            "dev driver `{}` is not runnable in this environment (binary missing from PATH or credentials unset)",
            opts.dev_driver
        );
    }
    crate::drivers::enforce_driver_billing_policy(&dev_drv, opts.allow_api_billing)
        .with_context(|| format!("dev driver `{}`", opts.dev_driver))?;
    let ref_drv = drivers
        .drivers
        .get(&opts.referee_driver)
        .ok_or_else(|| anyhow!("unknown referee driver `{}`", opts.referee_driver))?
        .clone();
    if !is_driver_runnable(&ref_drv) {
        bail!(
            "referee driver `{}` is not runnable in this environment (binary missing from PATH, API key unset, or local server unreachable)",
            opts.referee_driver
        );
    }
    crate::drivers::enforce_driver_billing_policy(&ref_drv, opts.allow_api_billing)
        .with_context(|| format!("referee driver `{}`", opts.referee_driver))?;
    let second_opinion_driver_norm = opts
        .second_opinion_driver
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let second_opinion_model = opts
        .second_opinion_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if second_opinion_driver_norm.is_none()
        && (second_opinion_model.is_some() || opts.second_opinion_effort.is_some())
    {
        bail!("second_opinion_model / second_opinion_effort requires second_opinion_driver");
    }
    let second_opinion = if let Some(so_name) = second_opinion_driver_norm {
        let so_drv = drivers
            .drivers
            .get(&so_name)
            .ok_or_else(|| anyhow!("unknown second-opinion driver `{so_name}`"))?
            .clone();
        if !is_driver_runnable(&so_drv) {
            bail!(
                "second-opinion driver `{so_name}` is not runnable in this environment (binary missing from PATH, API key unset, or local server unreachable)"
            );
        }
        crate::drivers::enforce_driver_billing_policy(&so_drv, opts.allow_api_billing)
            .with_context(|| format!("second-opinion driver `{so_name}`"))?;
        let ref_fam = infer_model_family(opts.referee_model.as_deref(), Some(&ref_drv));
        let so_fam = infer_model_family(second_opinion_model.as_deref(), Some(&so_drv));
        if let (Some(rf), Some(sf)) = (ref_fam.as_deref(), so_fam.as_deref())
            && rf == sf
        {
            emit(
                log_tx,
                format!(
                    "[warn] second-opinion driver `{so_name}` resolves to the same model family (`{rf}`) as primary referee `{}`; a cross-family driver is recommended.",
                    opts.referee_driver
                ),
            );
        }
        Some((so_name, so_drv))
    } else {
        None
    };
    Ok(ResolvedCookDrivers {
        dev_drv,
        ref_drv,
        second_opinion,
        second_opinion_model,
    })
}

async fn prepare_cook_worktree(
    ws_root: &Path,
    opts: &CookOptions,
    dev_drv: &DriverConfig,
    branch_override: Option<String>,
    log_tx: &Option<broadcast::Sender<String>>,
    sync_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<(String, String, PathBuf)> {
    // Serialize preflight + `HEAD` capture + `git worktree add` against concurrent Swarm auto-land
    // (`sync_lock -> worktree_lock()`) so queued workers never race with an in-flight `MERGE_HEAD`
    // or branch from a different commit than `base_sha`.
    let _sync_guard = match sync_lock {
        Some(lk) => Some(lk.lock().await),
        None => None,
    };

    let ws_pre = Workspace::load(ws_root)?;
    if let Some(ref tk) = opts.for_target {
        let Some(doc) = ws_pre.card(&tk.thread, &tk.card) else {
            bail!("target card `{}/{}` not found", tk.thread, tk.card);
        };
        if doc.frontmatter.lifecycle != Lifecycle::Active {
            bail!(
                "target card `{}/{}` is inactive ({:?}); cannot cook prerequisites of an inactive card",
                tk.thread,
                tk.card,
                doc.frontmatter.lifecycle
            );
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            bail!(
                "target card `{}/{}` is a dead_end; cannot cook prerequisites of a dead end",
                tk.thread,
                tk.card
            );
        }
    }
    if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_drv) {
        let eff = crate::settings::load_effective_settings(&ws_pre);
        if !eff.allow_unattended_workers {
            bail!(
                "unattended worker permissions are not enabled for this workspace (driver `{}` requires `{flag_desc}` inside isolated worktrees). Re-run with `--allow-unattended`, check the consent box in the Board Cook modal, or enable it in /settings.",
                opts.dev_driver
            );
        }
    }
    let pre_targets: Vec<(String, String)> = if let Some(ref cid) = opts.claim {
        vec![(opts.thread.clone(), cid.clone())]
    } else if let Some(ref tk) = opts.for_target {
        let ws_eval = evaluate_workspace(&ws_pre);
        collect_prereqs(&ws_pre, tk)
            .into_iter()
            .filter(|k| {
                ws_pre
                    .card(&k.thread, &k.card)
                    .is_some_and(|d| d.frontmatter.kind == CardKind::Claim)
                    && ws_eval
                        .card(&k.thread, &k.card)
                        .is_some_and(|st| st.needs_direct_cook_work())
            })
            .map(|k| (k.thread, k.card))
            .collect()
    } else {
        let ws_eval = evaluate_workspace(&ws_pre);
        compute_next_frontier_for(&ws_pre, &ws_eval, Some(&opts.thread), None)
            .into_iter()
            .filter(|f| f.kind == CardKind::Claim)
            .map(|f| (f.thread, f.card))
            .collect()
    };
    let env_pre = crate::worktree::inspect_targets_env_preflight(&ws_pre, &pre_targets);
    if !env_pre.ok {
        let details: Vec<String> = env_pre
            .blockers
            .iter()
            .map(|b| match b.fix_hint {
                Some(ref h) => format!("{} {h}", b.message),
                None => b.message.clone(),
            })
            .collect();
        bail!("environment preflight failed: {}", details.join(" | "));
    }
    let git_pre = crate::worktree::inspect_git_preflight(&ws_pre, &pre_targets).await;
    if !git_pre.blockers.is_empty() {
        let details: Vec<String> = git_pre
            .blockers
            .iter()
            .map(|b| match b.fix_hint {
                Some(ref h) => format!("{} {h}", b.message),
                None => b.message.clone(),
            })
            .collect();
        bail!("git preflight failed: {}", details.join(" | "));
    }
    for w in &git_pre.warnings {
        emit(log_tx, format!("[cook] [note] {}", w.message));
    }

    // Verify git repo exists with at least one commit.
    let base_sha = run_git(ws_root, &["rev-parse", "--verify", "HEAD"])
        .await
        .context(
            "autocrank cook requires a git repository with at least one commit (run `git init && git add -A && git commit -m init`)",
        )?
        .trim()
        .to_string();

    let ws_root_abs = ws_root
        .canonicalize()
        .unwrap_or_else(|_| ws_root.to_path_buf());
    let ts = format!(
        "{}-{}",
        Utc::now().format("%Y%m%d-%H%M%S-%3f"),
        std::process::id()
    );
    let branch = branch_override.unwrap_or_else(|| format!("cook/{}/{}", opts.thread, ts));
    let wt_slug = branch.replace('/', "-");
    let wt_base = ws_root_abs.join(".autocrank-worktrees");
    tokio::fs::create_dir_all(&wt_base).await?;
    let wt_dir: PathBuf = wt_base.join(format!("{wt_slug}-{ts}"));

    let wt_dir_str = wt_dir
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", wt_dir.display()))?;
    {
        let _wt_guard = worktree_lock().lock().await;
        run_git(
            &ws_root_abs,
            &["worktree", "add", "-b", &branch, wt_dir_str, &base_sha],
        )
        .await?;
    }
    Ok((base_sha, branch, wt_dir))
}

enum StepTarget {
    Claim(String, String),
    Stop {
        final_phase: CookPhase,
        summary: String,
    },
}

fn select_cook_step_target(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    opts: &CookOptions,
    step: usize,
    steps_run: usize,
    log_tx: &Option<broadcast::Sender<String>>,
) -> Result<StepTarget> {
    if let Some(ref c) = opts.claim {
        let thread = ws
            .threads
            .get(&opts.thread)
            .ok_or_else(|| anyhow!("thread `{}` not found", opts.thread))?;
        let eval = ws_eval
            .threads
            .get(&opts.thread)
            .ok_or_else(|| anyhow!("thread evaluation for `{}` missing", opts.thread))?;
        let Some(doc) = thread.claims.get(c) else {
            bail!("card `{}/{}` not found", opts.thread, c);
        };
        if doc.frontmatter.kind != CardKind::Claim {
            bail!(
                "card `{}/{}` has `kind = \"{}\"` (`cook` only runs on `claim` cards)",
                opts.thread,
                c,
                doc.frontmatter.kind.label()
            );
        }
        let card_state = eval
            .states
            .get(c)
            .ok_or_else(|| anyhow!("evaluation state for `{}/{}` missing", opts.thread, c))?;
        if card_state.has_suspect_taint() {
            bail!(
                "card `{}/{}` depends on a `suspect` source excerpt; clear or resolve it before running `cook`",
                opts.thread,
                c
            );
        }
        return Ok(StepTarget::Claim(opts.thread.clone(), c.clone()));
    }

    let is_frontier_claim_cookable = |th: &str, cid: &str| -> bool {
        check_card_cookable(ws, ws_eval, th, cid).is_ok()
            && ws.card(th, cid).is_some_and(|doc| {
                !doc.frontmatter.deps.iter().any(|raw| {
                    let (dt, dc) = parse_card_ref(th, raw);
                    ws.card(dt, dc)
                        .is_some_and(|d| d.frontmatter.lifecycle != Lifecycle::Active)
                })
            })
    };

    let thread_filter = if opts.for_target.is_some() {
        None
    } else {
        Some(opts.thread.as_str())
    };
    let frontier = compute_next_frontier_for(ws, ws_eval, thread_filter, opts.for_target.as_ref());
    if let Some(pair) = frontier
        .into_iter()
        .find(|f| {
            f.kind == CardKind::Claim
                && f.state != EpistemicState::Cycle
                && is_frontier_claim_cookable(&f.thread, &f.card)
        })
        .map(|f| (f.thread, f.card))
    {
        return Ok(StepTarget::Claim(pair.0, pair.1));
    }

    if let Some(ref tk) = opts.for_target {
        let prereqs = collect_prereqs(ws, tk);
        let mut blockers: Vec<String> = Vec::new();
        let mut has_abstain = false;
        for ck in &prereqs {
            let Some(doc) = ws.card(&ck.thread, &ck.card) else {
                continue;
            };
            let Some(st) = ws_eval.card(&ck.thread, &ck.card) else {
                continue;
            };
            let label = format!("{}/{}", ck.thread, ck.card);
            if st.state == EpistemicState::RefereeAbstain || st.has_direct_abstain_note_taint() {
                has_abstain = true;
                blockers.push(format!("{label} (RefereeAbstain)"));
            } else if st.has_suspect_taint() {
                blockers.push(format!("{label} (suspect source excerpt)"));
            } else if st.statement_lock_broken {
                blockers.push(format!("{label} (broken statement lock)"));
            } else if st.state == EpistemicState::Cycle {
                blockers.push(format!("{label} (dependency cycle)"));
            } else if st.has_direct_broken_ref() {
                blockers.push(format!("{label} (broken convention/source ref)"));
            } else if doc.frontmatter.kind == CardKind::Claim && st.needs_direct_cook_work() {
                blockers.push(format!("{label} ({})", st.label));
            } else if doc.frontmatter.kind != CardKind::Claim && st.has_failed_check {
                blockers.push(format!("{label} (failed check)"));
            }
        }
        if !blockers.is_empty() {
            let detail = blockers.join(", ");
            if steps_run == 0 {
                bail!(
                    "no cookable claims in prerequisites of `{}/{}` (blocked by: {detail})",
                    tk.thread,
                    tk.card
                );
            }
            emit(
                log_tx,
                format!(
                    "[cook] step {step}: no cookable claims left in prerequisites of `{}/{}` (blocked by: {detail}); stopping.",
                    tk.thread, tk.card
                ),
            );
            return Ok(StepTarget::Stop {
                final_phase: if has_abstain {
                    CookPhase::Abstained
                } else {
                    CookPhase::Stopped
                },
                summary: format!("Prerequisites blocked: {detail}"),
            });
        }
        emit(
            log_tx,
            format!(
                "[cook] step {step}: prerequisites of `{}/{}` are settled; stopping cleanly.",
                tk.thread, tk.card
            ),
        );
        return Ok(StepTarget::Stop {
            final_phase: CookPhase::Passed,
            summary: format!("Prerequisites of `{}/{}` settled", tk.thread, tk.card),
        });
    }
    emit(
        log_tx,
        format!("[cook] step {step}: no unblocked active claims need attention; stopping cleanly."),
    );
    Ok(StepTarget::Stop {
        final_phase: CookPhase::Passed,
        summary: "No unblocked claims remaining".into(),
    })
}

struct CookRunCtx<'a> {
    ws_root: &'a Path,
    wt_dir: &'a Path,
    branch: &'a str,
    opts: &'a CookOptions,
    drivers: &'a ResolvedCookDrivers,
    budget: &'a BudgetLedger,
    enable_eval: bool,
    max_eval_rounds: u8,
    step_dur: Duration,
    log_tx: &'a Option<broadcast::Sender<String>>,
    phase_cb: &'a Option<CookPhaseCallback>,
    cancel_rx: &'a Option<watch::Receiver<bool>>,
}

enum WorkerTurnOutcome {
    Completed,
    Cancelled,
    BudgetExhausted(String),
}

enum ChecksStageOutcome {
    Passed,
    Cancelled,
    Falsified { check_id: String },
    NonFalsifFailed { check_id: String },
}

enum DevelopStageOutcome {
    Passed,
    Cancelled,
    Falsified { check_id: String },
    Stagnated,
    BudgetExhausted(String),
}

struct RefereePassSpec<'a> {
    step_thread: &'a str,
    target_claim: &'a str,
    driver_name: &'a str,
    driver: &'a crate::drivers::DriverConfig,
    model: Option<&'a str>,
    effort: crate::model::EffortLevel,
    cancel_log: &'static str,
    commit_prefix: &'static str,
}

enum SecondOpinionOutcome {
    Skipped,
    Cancelled,
    Verdict(RefereeVerdict),
}

enum RefereeStageOutcome {
    Break {
        final_phase: CookPhase,
        summary: String,
    },
    Continue {
        final_phase: CookPhase,
        summary: String,
    },
}

impl CookRunCtx<'_> {
    async fn run_worker_turn(
        &self,
        ws: &Workspace,
        step_thread: &str,
        target_claim: &str,
        role: PromptRole,
        before_hash: &str,
        step: usize,
    ) -> Result<WorkerTurnOutcome> {
        let (phase, role_lbl, phase_msg, timeout_msg, commit_msg) = match role {
            PromptRole::Falsify => (
                CookPhase::Falsifying,
                "falsify",
                format!("Falsifying ({})", self.opts.dev_driver),
                "falsify step timed out",
                format!("cook({step_thread}): falsify {target_claim}"),
            ),
            PromptRole::Fix => (
                CookPhase::Developing,
                "fix",
                format!("Developing (fix, {})", self.opts.dev_driver),
                "develop step timed out",
                format!("cook({step_thread}): develop {target_claim}"),
            ),
            _ => (
                CookPhase::Developing,
                "develop",
                format!("Developing (develop, {})", self.opts.dev_driver),
                "develop step timed out",
                format!("cook({step_thread}): develop {target_claim}"),
            ),
        };

        if let Some(reason) = self.budget.exhausted_reason() {
            return Ok(WorkerTurnOutcome::BudgetExhausted(reason));
        }
        notify_phase(self.phase_cb, phase, step, &phase_msg);
        emit(
            self.log_tx,
            format!("[cook] invoking {role_lbl} ({}) ...", self.opts.dev_driver),
        );
        let before_sha = run_git(self.wt_dir, &["rev-parse", "HEAD"]).await?;
        let mut prompt = compose_prompt(ws, step_thread, Some(target_claim), role)?;
        append_cook_worker_instructions(&mut prompt, step_thread, target_claim);

        let is_native = is_native_http_dev_driver(&self.drivers.dev_drv);
        let dev_configured_model = BudgetLedger::effective_driver_model(
            self.opts.dev_model.as_deref(),
            &self.drivers.dev_drv,
        );
        let base_ledger = budget::CookLedgerRecordInput {
            ws_root: self.ws_root,
            budget: self.budget,
            task_type: role_lbl,
            role: "dev",
            thread: step_thread,
            card: Some(target_claim),
            claim_hash_before: Some(before_hash),
            driver: &self.opts.dev_driver,
            model_hint: dev_configured_model.as_deref(),
            effort: Some(self.opts.dev_effort.as_str()),
            raw_outcome: "ok",
            step,
            stop_reason: None,
        };
        let mut budget_hit: Option<String> = None;
        let step_result = if is_native {
            match timeout(
                self.step_dur,
                native_dev::run_native_worker_turn(native_dev::NativeWorkerTurnParams {
                    wt_dir: self.wt_dir,
                    thread: step_thread,
                    claim: target_claim,
                    role,
                    prompt: &prompt,
                    driver_name: &self.opts.dev_driver,
                    driver: &self.drivers.dev_drv,
                    model: self.opts.dev_model.as_deref(),
                    effort: self.opts.dev_effort,
                    allow_api_billing: self.opts.allow_api_billing,
                    step_timeout: self.step_dur,
                    budget: Some(self.budget),
                    log_tx: self.log_tx,
                    cancel_rx: self.cancel_rx.clone(),
                }),
            )
            .await
            {
                Ok(Ok(native_dev::NativeWorkerTurnResult::Completed(inv))) => Ok(Ok(inv)),
                Ok(Ok(native_dev::NativeWorkerTurnResult::Cancelled(inv))) => {
                    budget::record_cook_ledger_without_charging(
                        budget::CookLedgerRecordInput {
                            raw_outcome: "cancelled",
                            stop_reason: Some("cancelled"),
                            ..base_ledger
                        },
                        &inv,
                    );
                    emit(
                        self.log_tx,
                        format!("[cook] cancelled during {role_lbl} step."),
                    );
                    return Ok(WorkerTurnOutcome::Cancelled);
                }
                Ok(Ok(native_dev::NativeWorkerTurnResult::BudgetExhausted {
                    invocation,
                    reason,
                })) => {
                    budget_hit = Some(reason);
                    Ok(Ok(invocation))
                }
                Ok(Ok(native_dev::NativeWorkerTurnResult::DriverError { invocation, error })) => {
                    let err_msg = error.to_string();
                    budget::record_cook_ledger_without_charging(
                        budget::CookLedgerRecordInput {
                            raw_outcome: "error",
                            stop_reason: Some(err_msg.as_str()),
                            ..base_ledger
                        },
                        &invocation,
                    );
                    return Err(wrap_driver_err(
                        &self.opts.dev_driver,
                        self.opts.dev_model.as_deref(),
                        error,
                    ));
                }
                Ok(Err(e)) => Ok(Err(e)),
                Err(elapsed) => Err(elapsed),
            }
        } else {
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: self.opts.dev_model.clone(),
                effort: Some(self.opts.dev_effort),
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
                allow_prompt_caching: false,
                allow_api_billing: self.opts.allow_api_billing,
            };
            timeout(
                self.step_dur,
                invoke_driver_with_options_streaming(
                    &self.drivers.dev_drv,
                    &prompt,
                    self.wt_dir,
                    &dev_opts,
                    self.log_tx.as_ref(),
                    self.cancel_rx.clone(),
                ),
            )
            .await
        };
        let inv = match step_result {
            Ok(Ok(inv)) => inv,
            Ok(Err(_)) if is_cancelled(self.cancel_rx) => {
                emit(
                    self.log_tx,
                    format!("[cook] cancelled during {role_lbl} step."),
                );
                return Ok(WorkerTurnOutcome::Cancelled);
            }
            Ok(Err(e)) => {
                return Err(wrap_driver_err(
                    &self.opts.dev_driver,
                    self.opts.dev_model.as_deref(),
                    e,
                ));
            }
            Err(_) => bail!("{timeout_msg}"),
        };

        for w in &inv.warnings {
            emit(self.log_tx, format!("[warn] {w}"));
        }
        // Charge CLI worker usage immediately (native worker already charged per-turn; write
        // the full invocation entry into `.ledger/runs/` without re-charging `self.budget`).
        let ledger_exhausted = if is_native {
            budget::record_cook_ledger_without_charging(
                budget::CookLedgerRecordInput {
                    raw_outcome: if budget_hit.is_some() {
                        "budget_exhausted"
                    } else {
                        "ok"
                    },
                    stop_reason: budget_hit.as_deref(),
                    ..base_ledger
                },
                &inv,
            );
            budget_hit
                .clone()
                .or_else(|| self.budget.exhausted_reason())
        } else {
            budget::record_cook_invocation_and_charge(base_ledger, &inv)
        };

        verify_cook_worktree_git_integrity(self.ws_root, self.wt_dir, Some(self.branch)).await?;
        verify_no_evidence_tampering(self.wt_dir, &before_sha).await?;
        verify_no_excerpt_self_verification(self.wt_dir, &before_sha).await?;
        verify_no_role_or_provenance_tampering(self.wt_dir, &before_sha).await?;
        let ws_post = verify_target_card_parses_cleanly(self.wt_dir, step_thread, target_claim)?;
        stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: self.wt_dir,
            before_sha: &before_sha,
            thread: step_thread,
            claim: target_claim,
            role_lbl,
            commit_msg: &commit_msg,
            fallback_ws: ws,
            post_ws: Some(&ws_post),
            log_tx: self.log_tx,
        })
        .await?;
        if let Some(reason) = ledger_exhausted {
            emit(self.log_tx, format!("[cook] {reason}; halting cleanly."));
            return Ok(WorkerTurnOutcome::BudgetExhausted(reason));
        }
        Ok(WorkerTurnOutcome::Completed)
    }

    async fn run_bound_checks(
        &self,
        step_thread: &str,
        target_claim: &str,
        step: usize,
        is_falsify_stage: bool,
    ) -> Result<ChecksStageOutcome> {
        notify_phase(
            self.phase_cb,
            CookPhase::Checking,
            step,
            "Running bound checks",
        );
        let ws_cur = verify_target_card_parses_cleanly(self.wt_dir, step_thread, target_claim)?;
        let missing_ctx = if is_falsify_stage {
            "after falsify"
        } else {
            "before gate checks"
        };
        let checks = ws_cur
            .card(step_thread, target_claim)
            .ok_or_else(|| anyhow!("card `{step_thread}/{target_claim}` missing {missing_ctx}"))?
            .frontmatter
            .checks
            .clone();
        let mut non_falsif_check_failed: Option<String> = None;
        for ch in checks {
            let log_prefix = if is_falsify_stage {
                "running bound check"
            } else {
                "gate check"
            };
            emit(
                self.log_tx,
                format!("[cook] {log_prefix} `{}` ({}) ...", ch.id, ch.kind.label()),
            );
            let Some(rec) = run_cook_bound_check(CookBoundCheckCtx {
                trusted_main_ws: Some(self.ws_root),
                expected_branch: Some(self.branch),
                wt_dir: self.wt_dir,
                ws: &ws_cur,
                thread: step_thread,
                claim: target_claim,
                check_id: &ch.id,
                opts: BoundCheckOptions {
                    timeout: Some(self.step_dur),
                    cancel_rx: self.cancel_rx.clone(),
                    cook_worker: true,
                    worker_check: is_native_http_dev_driver(&self.drivers.dev_drv),
                    ..BoundCheckOptions::default()
                },
            })
            .await?
            else {
                emit(self.log_tx, "[cook] cancelled during bound checks.".into());
                return Ok(ChecksStageOutcome::Cancelled);
            };
            emit(
                self.log_tx,
                format!(
                    "[cook] check `{}` passed={} (exit {})",
                    ch.id, rec.passed, rec.exit_code
                ),
            );
            if ch.kind == CheckKind::Falsification
                && !rec.passed
                && rec.effective_failure_kind() == Some(CheckFailureKind::Counterexample)
            {
                if is_falsify_stage {
                    commit_card_evidence(
                        self.wt_dir,
                        step_thread,
                        target_claim,
                        &format!("evidence({step_thread}): falsified {target_claim}"),
                    )
                    .await?;
                    emit(
                        self.log_tx,
                        format!(
                            "[cook] HALT: falsification check `{}` found a counterexample on `{step_thread}/{target_claim}`! Review branch `{}`.",
                            ch.id, self.branch
                        ),
                    );
                } else {
                    emit(
                        self.log_tx,
                        format!(
                            "[cook] HALT: falsification failed after develop on `{step_thread}/{target_claim}`."
                        ),
                    );
                    commit_card_evidence(
                        self.wt_dir,
                        step_thread,
                        target_claim,
                        &format!("evidence({step_thread}): failed check {target_claim}"),
                    )
                    .await?;
                }
                return Ok(ChecksStageOutcome::Falsified { check_id: ch.id });
            }
            if is_falsify_stage && !rec.passed && non_falsif_check_failed.is_none() {
                non_falsif_check_failed = Some(ch.id.clone());
            }
        }
        if is_falsify_stage {
            commit_card_evidence(
                self.wt_dir,
                step_thread,
                target_claim,
                &format!("evidence({step_thread}): falsify checks {target_claim}"),
            )
            .await?;
            if let Some(check_id) = non_falsif_check_failed {
                emit(
                    self.log_tx,
                    format!(
                        "[cook] bound check `{check_id}` failed during falsify on `{step_thread}/{target_claim}`; advancing to fix step instead of invoking referee."
                    ),
                );
                return Ok(ChecksStageOutcome::NonFalsifFailed { check_id });
            }
        }
        Ok(ChecksStageOutcome::Passed)
    }

    fn needs_second_opinion(&self, step_thread: &str, target_claim: &str) -> bool {
        if self.drivers.second_opinion.is_none() {
            return false;
        }
        Workspace::load(self.wt_dir)
            .ok()
            .and_then(|w| {
                w.load_evidence_strict(step_thread, target_claim)
                    .ok()
                    .flatten()
            })
            .is_some_and(|ev| ev.has_prior_non_precheck_rejection())
    }

    async fn run_second_opinion_pass(
        &self,
        step_thread: &str,
        target_claim: &str,
        step: usize,
        prepared_ref: &PreparedRefereePass,
        last_refereed_sha: &mut BTreeMap<(String, String), String>,
    ) -> Result<SecondOpinionOutcome> {
        let Some((so_name, so_drv)) = self.drivers.second_opinion.as_ref() else {
            return Ok(SecondOpinionOutcome::Skipped);
        };
        if is_cancelled(self.cancel_rx) {
            emit(
                self.log_tx,
                "[cook] cancelled before second-opinion referee pass.".into(),
            );
            return Ok(SecondOpinionOutcome::Cancelled);
        }
        let so_effort = self
            .opts
            .second_opinion_effort
            .unwrap_or(self.opts.referee_effort);
        notify_phase(
            self.phase_cb,
            CookPhase::Refereeing,
            step,
            &format!("Second opinion ({so_name})"),
        );
        emit(
            self.log_tx,
            format!(
                "[cook] card `{step_thread}/{target_claim}` had prior GAP/FAIL; invoking blind second opinion ({so_name}) on hash {} ...",
                prepared_ref.snapshot.short_hash
            ),
        );
        // Reuse the exact pre-primary blind `&prepared_ref` so the second opinion stays
        // strictly blind to the primary PASS and still sees any `CHECK_MODIFIED` diff.
        let Some(so_out) = self
            .execute_and_commit_referee_pass(
                prepared_ref,
                RefereePassSpec {
                    step_thread,
                    target_claim,
                    driver_name: so_name,
                    driver: so_drv,
                    model: self.drivers.second_opinion_model.as_deref(),
                    effort: so_effort,
                    cancel_log: "[cook] cancelled during second-opinion referee step.",
                    commit_prefix: "second-opinion ",
                },
                last_refereed_sha,
            )
            .await?
        else {
            return Ok(SecondOpinionOutcome::Cancelled);
        };
        let verdict = so_out.governing_verdict;
        emit(
            self.log_tx,
            format!(
                "[cook] second-opinion verdict on `{step_thread}/{target_claim}`: {} (governing={verdict})",
                so_out.verdict
            ),
        );
        Ok(SecondOpinionOutcome::Verdict(verdict))
    }

    async fn execute_and_commit_referee_pass(
        &self,
        prepared_ref: &crate::referee::PreparedRefereePass,
        spec: RefereePassSpec<'_>,
        last_refereed_sha: &mut BTreeMap<(String, String), String>,
    ) -> Result<Option<Box<crate::referee::RefereePassOutcome>>> {
        let exec_opts = RefereeExecOptions {
            ws_root: self.wt_dir,
            ledger_root: self.ws_root,
            driver_name: spec.driver_name,
            driver: spec.driver,
            model: spec.model.map(str::to_string),
            effort: spec.effort,
            step_timeout: Some(self.step_dur),
            log_tx: self.log_tx.as_ref(),
            cancel_rx: self.cancel_rx.clone(),
            evidence_lock: None,
            enable_eval: self.enable_eval,
            max_eval_rounds: self.max_eval_rounds,
            allow_api_billing: self.opts.allow_api_billing,
        };
        let ref_configured_model = BudgetLedger::effective_driver_model(spec.model, spec.driver);
        let out = match execute_prepared_referee_pass(prepared_ref, &exec_opts).await {
            Ok(RefereeExecResult::Completed(o)) => o,
            Ok(RefereeExecResult::Cancelled) => {
                emit(self.log_tx, spec.cancel_log.into());
                return Ok(None);
            }
            Err(e) => {
                if let Some(f) = e
                    .downcast_ref::<crate::referee::BlindAuditFailure>()
                    .or_else(|| {
                        e.downcast_ref::<crate::referee::RefereeParseError>()
                            .and_then(|pe| pe.failure.as_deref())
                    })
                    && let Some(ref inv) = f.invocation
                {
                    self.budget.record_usage(
                        inv.model.as_deref(),
                        ref_configured_model.as_deref(),
                        &inv.requests,
                    );
                }
                if e.downcast_ref::<crate::referee::RefereeParseError>()
                    .is_some()
                {
                    return Err(e);
                }
                return Err(wrap_driver_err(spec.driver_name, spec.model, e));
            }
        };
        self.budget.record_usage(
            out.invocation.model.as_deref(),
            ref_configured_model.as_deref(),
            &out.invocation.requests,
        );
        for w in &out.invocation.warnings {
            emit(self.log_tx, format!("[warn] {w}"));
        }
        let verdict = out.governing_verdict;
        commit_card_evidence(
            self.wt_dir,
            spec.step_thread,
            spec.target_claim,
            &format!(
                "referee({}): {}{verdict} on {}",
                spec.step_thread, spec.commit_prefix, spec.target_claim
            ),
        )
        .await?;
        if let Ok(head_after) = run_git(self.wt_dir, &["rev-parse", "HEAD"]).await {
            last_refereed_sha.insert(
                (spec.step_thread.to_string(), spec.target_claim.to_string()),
                head_after,
            );
        }
        Ok(Some(out))
    }

    async fn run_develop_and_gate_stage(
        &self,
        ws: &Workspace,
        step_thread: &str,
        target_claim: &str,
        cur_eval: &DerivedClaimState,
        step: usize,
        seen_rejected_states: &mut HashSet<(String, String, String, String)>,
    ) -> Result<DevelopStageOutcome> {
        if is_cancelled(self.cancel_rx) {
            emit(self.log_tx, "[cook] cancelled before develop step.".into());
            return Ok(DevelopStageOutcome::Cancelled);
        }

        let cur_state = cur_eval.state;
        let thread = ws
            .threads
            .get(step_thread)
            .ok_or_else(|| anyhow!("thread `{step_thread}` not found"))?;
        let target_doc = thread
            .claims
            .get(target_claim)
            .ok_or_else(|| anyhow!("card `{step_thread}/{target_claim}` not found"))?;

        // 2. Scoped fix or develop step
        let before_develop_hash = cur_eval.merkle_hash.clone();
        let before_check_digest = card_check_state_digest(thread, target_doc);
        let needs_fix = matches!(
            cur_state,
            EpistemicState::RefereeGap | EpistemicState::Falsified
        ) || cur_eval.has_failed_check
            || cur_eval.has_direct_unwaived_gap();
        let needs_develop =
            cur_state == EpistemicState::Stale || cur_eval.has_direct_missing_formal();
        let track_stagnation = needs_fix || cur_eval.has_direct_missing_formal();
        if track_stagnation {
            seen_rejected_states.insert((
                step_thread.to_string(),
                target_claim.to_string(),
                before_develop_hash.clone(),
                before_check_digest.clone(),
            ));
        }
        if needs_fix || needs_develop {
            let role = if needs_fix {
                PromptRole::Fix
            } else {
                PromptRole::Develop
            };
            match self
                .run_worker_turn(
                    ws,
                    step_thread,
                    target_claim,
                    role,
                    &before_develop_hash,
                    step,
                )
                .await?
            {
                WorkerTurnOutcome::Completed => {}
                WorkerTurnOutcome::Cancelled => return Ok(DevelopStageOutcome::Cancelled),
                WorkerTurnOutcome::BudgetExhausted(reason) => {
                    return Ok(DevelopStageOutcome::BudgetExhausted(reason));
                }
            }

            // Stagnation / oscillation detection before running checks or paying for referee
            if track_stagnation {
                let ws_post =
                    verify_target_card_parses_cleanly(self.wt_dir, step_thread, target_claim)?;
                let post_eval = evaluate_workspace(&ws_post);
                let after_hash = post_eval
                    .card(step_thread, target_claim)
                    .ok_or_else(|| {
                        anyhow!(
                            "evaluation state for `{step_thread}/{target_claim}` missing after fix"
                        )
                    })?
                    .merkle_hash
                    .clone();
                let post_td = ws_post
                    .threads
                    .get(step_thread)
                    .ok_or_else(|| anyhow!("thread `{step_thread}` missing after fix"))?;
                let post_doc = post_td.claims.get(target_claim).ok_or_else(|| {
                    anyhow!("card `{step_thread}/{target_claim}` missing after fix")
                })?;
                let after_check_digest = card_check_state_digest(post_td, post_doc);
                let state_key = (
                    step_thread.to_string(),
                    target_claim.to_string(),
                    after_hash.clone(),
                    after_check_digest.clone(),
                );
                if seen_rejected_states.contains(&state_key) {
                    let kind_lbl = if after_hash == before_develop_hash
                        && after_check_digest == before_check_digest
                    {
                        "stagnation detected: fix step left card and checks unchanged"
                    } else {
                        "oscillation detected (A -> B -> A): fix step reverted card and checks to a previously rejected state"
                    };
                    emit(
                        self.log_tx,
                        format!(
                            "[cook] {kind_lbl} on `{step_thread}/{target_claim}` ({}); skipping redundant checks/referee and stopping early.",
                            &after_hash[..7.min(after_hash.len())]
                        ),
                    );
                    return Ok(DevelopStageOutcome::Stagnated);
                }
            }
        }

        if is_cancelled(self.cancel_rx) {
            emit(self.log_tx, "[cook] cancelled before bound checks.".into());
            return Ok(DevelopStageOutcome::Cancelled);
        }

        // 3. Deterministic gate: re-run all bound checks on current Merkle hash
        match self
            .run_bound_checks(step_thread, target_claim, step, false)
            .await?
        {
            ChecksStageOutcome::Passed | ChecksStageOutcome::NonFalsifFailed { .. } => {
                Ok(DevelopStageOutcome::Passed)
            }
            ChecksStageOutcome::Cancelled => Ok(DevelopStageOutcome::Cancelled),
            ChecksStageOutcome::Falsified { check_id } => {
                Ok(DevelopStageOutcome::Falsified { check_id })
            }
        }
    }

    async fn run_referee_stage(
        &self,
        step_thread: &str,
        target_claim: &str,
        step: usize,
        last_refereed_sha: &mut BTreeMap<(String, String), String>,
        seen_rejected_states: &mut HashSet<(String, String, String, String)>,
    ) -> Result<RefereeStageOutcome> {
        let target_key = (step_thread.to_string(), target_claim.to_string());
        // 4. Deterministic referee pre-checks before paying for an LLM referee call
        let ws_ref = verify_target_card_parses_cleanly(self.wt_dir, step_thread, target_claim)?;
        let ref_td = ws_ref
            .threads
            .get(step_thread)
            .ok_or_else(|| anyhow!("thread `{step_thread}` missing before referee"))?;
        let ref_doc = ref_td
            .claims
            .get(target_claim)
            .ok_or_else(|| anyhow!("card `{step_thread}/{target_claim}` missing before referee"))?;
        let ref_check_digest = card_check_state_digest(ref_td, ref_doc);
        let prepared_ref: PreparedRefereePass = match prepare_referee_pass_with_diff_base(
            &ws_ref,
            step_thread,
            target_claim,
            false,
            None,
            last_refereed_sha.get(&target_key).map(String::as_str),
        )
        .await?
        {
            RefereePrep::BlockedByPrecheck {
                precheck, recorded, ..
            } => {
                emit(
                    self.log_tx,
                    format!(
                        "[cook] pre-check blocked LLM referee on `{step_thread}/{target_claim}` ({} blocker(s))",
                        precheck.blockers.len()
                    ),
                );
                for b in &precheck.blockers {
                    emit(
                        self.log_tx,
                        format!("  [precheck:{}] {}", b.code, b.message),
                    );
                }
                commit_card_evidence(
                    self.wt_dir,
                    step_thread,
                    target_claim,
                    &format!("precheck({step_thread}): GAP on {target_claim}"),
                )
                .await?;
                let summary = format!("Pre-check blocked ({} blocker(s))", precheck.blockers.len());
                let state_key = (
                    step_thread.to_string(),
                    target_claim.to_string(),
                    recorded.claim_hash.clone(),
                    ref_check_digest,
                );
                if !seen_rejected_states.insert(state_key) {
                    emit(
                        self.log_tx,
                        format!(
                            "[cook] stagnation detected: pre-check blocker repeated on previously rejected state ({}); stopping early to preserve quota.",
                            recorded.short_hash
                        ),
                    );
                    return Ok(RefereeStageOutcome::Break {
                        final_phase: CookPhase::Gap,
                        summary,
                    });
                }
                return Ok(RefereeStageOutcome::Continue {
                    final_phase: CookPhase::Gap,
                    summary,
                });
            }
            RefereePrep::Ready(p) => p,
        };

        if is_cancelled(self.cancel_rx) {
            emit(self.log_tx, "[cook] cancelled before referee pass.".into());
            return Ok(RefereeStageOutcome::Break {
                final_phase: CookPhase::Stopped,
                summary: "Cancelled".into(),
            });
        }

        // 5. Mandatory fresh-context adversarial referee pass
        notify_phase(
            self.phase_cb,
            CookPhase::Refereeing,
            step,
            &format!("Refereeing ({})", self.opts.referee_driver),
        );
        emit(
            self.log_tx,
            format!(
                "[cook] invoking fresh-context referee ({}) on hash {} ...",
                self.opts.referee_driver, prepared_ref.snapshot.short_hash
            ),
        );
        let Some(out) = self
            .execute_and_commit_referee_pass(
                &prepared_ref,
                RefereePassSpec {
                    step_thread,
                    target_claim,
                    driver_name: &self.opts.referee_driver,
                    driver: &self.drivers.ref_drv,
                    model: self.opts.referee_model.as_deref(),
                    effort: self.opts.referee_effort,
                    cancel_log: "[cook] cancelled during referee step.",
                    commit_prefix: "",
                },
                last_refereed_sha,
            )
            .await?
        else {
            return Ok(RefereeStageOutcome::Break {
                final_phase: CookPhase::Stopped,
                summary: "Cancelled".into(),
            });
        };
        let mut verdict = out.governing_verdict;
        if out.verdict != out.governing_verdict {
            emit(
                self.log_tx,
                format!(
                    "[cook] referee verdict on `{step_thread}/{target_claim}`: {} (governing={})",
                    out.verdict, out.governing_verdict
                ),
            );
        } else {
            emit(
                self.log_tx,
                format!("[cook] referee verdict on `{step_thread}/{target_claim}`: {verdict}"),
            );
        }

        let mut second_opinion_ran = false;
        if verdict == RefereeVerdict::Pass && self.needs_second_opinion(step_thread, target_claim) {
            if let Some(reason) = self.budget.exhausted_reason() {
                emit(
                    self.log_tx,
                    format!("[cook] {reason}; skipping second opinion."),
                );
                return Ok(RefereeStageOutcome::Break {
                    final_phase: CookPhase::BudgetExhausted,
                    summary: reason,
                });
            }
            match self
                .run_second_opinion_pass(
                    step_thread,
                    target_claim,
                    step,
                    &prepared_ref,
                    last_refereed_sha,
                )
                .await?
            {
                SecondOpinionOutcome::Cancelled => {
                    return Ok(RefereeStageOutcome::Break {
                        final_phase: CookPhase::Stopped,
                        summary: "Cancelled".into(),
                    });
                }
                SecondOpinionOutcome::Verdict(so_verdict) => {
                    second_opinion_ran = true;
                    verdict = so_verdict;
                }
                SecondOpinionOutcome::Skipped => {}
            }
        }

        let res = self.classify_referee_verdict_outcome(
            &out.snapshot,
            verdict,
            second_opinion_ran,
            ref_check_digest,
            seen_rejected_states,
        );
        if matches!(res, RefereeStageOutcome::Continue { .. })
            && let Some(reason) = self.budget.exhausted_reason()
        {
            emit(self.log_tx, format!("[cook] {reason}; halting cleanly."));
            return Ok(RefereeStageOutcome::Break {
                final_phase: CookPhase::BudgetExhausted,
                summary: reason,
            });
        }
        Ok(res)
    }

    fn classify_referee_verdict_outcome(
        &self,
        snapshot: &crate::referee::RefereeTargetSnapshot,
        verdict: RefereeVerdict,
        second_opinion_ran: bool,
        ref_check_digest: String,
        seen_rejected_states: &mut HashSet<(String, String, String, String)>,
    ) -> RefereeStageOutcome {
        let step_thread = snapshot.thread.as_str();
        let target_claim = snapshot.claim.as_str();
        if verdict == RefereeVerdict::Fail {
            emit(
                self.log_tx,
                format!("[cook] HALT: referee returned FAIL on `{step_thread}/{target_claim}`."),
            );
            return RefereeStageOutcome::Break {
                final_phase: CookPhase::Falsified,
                summary: if second_opinion_ran {
                    "Second-opinion referee returned FAIL".into()
                } else {
                    "Referee returned FAIL".into()
                },
            };
        }
        if verdict == RefereeVerdict::Abstain {
            let reason = Workspace::load(self.wt_dir)
                .ok()
                .and_then(|w| {
                    w.load_evidence_strict(step_thread, target_claim)
                        .ok()
                        .flatten()
                })
                .and_then(|ev| ev.referee)
                .and_then(|r| r.lead_finding(160));
            let prefix = if second_opinion_ran {
                "Second-opinion referee abstained"
            } else {
                "Referee abstained"
            };
            emit(
                self.log_tx,
                format!(
                    "[cook] HALT: {prefix} on `{step_thread}/{target_claim}` (human review needed){}.",
                    reason
                        .as_deref()
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default()
                ),
            );
            return RefereeStageOutcome::Break {
                final_phase: CookPhase::Abstained,
                summary: match reason {
                    Some(r) => format!("{prefix}: {r}"),
                    None => format!("{prefix} (human review needed)"),
                },
            };
        }

        let post_ref_eval = match Workspace::load(self.wt_dir) {
            Ok(w) => {
                let ev = evaluate_workspace(&w);
                ev.card(step_thread, target_claim).cloned()
            }
            Err(e) => {
                let msg = format!(
                    "post-referee workspace reload failed (failing closed instead of promoting PASS): {e:#}"
                );
                emit(self.log_tx, format!("[cook] {msg}"));
                return RefereeStageOutcome::Break {
                    final_phase: CookPhase::Stopped,
                    summary: msg,
                };
            }
        };
        let Some(post_st) = post_ref_eval else {
            let msg = format!(
                "post-referee card `{step_thread}/{target_claim}` missing after workspace reload (failing closed)"
            );
            emit(self.log_tx, format!("[cook] {msg}"));
            return RefereeStageOutcome::Break {
                final_phase: CookPhase::Stopped,
                summary: msg,
            };
        };
        let still_missing_formal = post_st.has_direct_missing_formal();
        let still_failed_check = post_st.has_failed_check;
        let (final_phase, summary) = if verdict == RefereeVerdict::Pass
            && !still_missing_formal
            && !still_failed_check
        {
            let summary = if second_opinion_ran {
                "Referee PASS (second opinion confirmed)".into()
            } else {
                "Referee PASS".into()
            };
            if self.opts.claim.is_some() {
                emit(
                    self.log_tx,
                    format!(
                        "[cook] target claim `{step_thread}/{target_claim}` reached RefereedPass; stopping cleanly."
                    ),
                );
                return RefereeStageOutcome::Break {
                    final_phase: CookPhase::Passed,
                    summary,
                };
            }
            (CookPhase::Passed, summary)
        } else if verdict == RefereeVerdict::Pass {
            let summary = if still_failed_check {
                "Bound check failed after referee PASS".into()
            } else {
                "Formal thread still missing passing formal_proof check".into()
            };
            emit(
                self.log_tx,
                format!(
                    "[cook] referee returned PASS on `{step_thread}/{target_claim}`, but {summary}."
                ),
            );
            (CookPhase::Gap, summary)
        } else {
            let summary = if second_opinion_ran {
                "Second-opinion referee GAP".into()
            } else {
                "Referee GAP".into()
            };
            (CookPhase::Gap, summary)
        };

        let state_key = (
            step_thread.to_string(),
            target_claim.to_string(),
            snapshot.claim_hash.clone(),
            ref_check_digest,
        );
        if final_phase != CookPhase::Passed && !seen_rejected_states.insert(state_key) {
            emit(
                self.log_tx,
                format!(
                    "[cook] stagnation/oscillation detected: `{step_thread}/{target_claim}` returned to previously rejected state {} ({verdict}); stopping early to preserve quota.",
                    snapshot.short_hash
                ),
            );
            return RefereeStageOutcome::Break {
                final_phase,
                summary,
            };
        }
        RefereeStageOutcome::Continue {
            final_phase,
            summary,
        }
    }
}

fn resolve_cook_referee_eval(ws_root: &Path, pinned: Option<(bool, u8)>) -> Result<(bool, u8)> {
    if let Some(pair) = pinned {
        return Ok(pair);
    }
    let eff = crate::settings::load_effective_settings(&Workspace::load(ws_root)?);
    let en = eff.referee_eval != crate::settings::RefereeEvalMode::Off
        && eff.referee_eval_max_rounds > 0;
    Ok((en, eff.referee_eval_max_rounds))
}

async fn finish_cook_outcome(
    branch: &str,
    wt_dir: &Path,
    base_sha: &str,
    final_phase: CookPhase,
    steps_run: usize,
    summary: String,
    budget: &BudgetLedger,
) -> CookOutcome {
    let head_sha = run_git(wt_dir, &["rev-parse", "HEAD"])
        .await
        .unwrap_or_else(|_| base_sha.to_string());
    CookOutcome {
        branch: branch.to_string(),
        worktree: wt_dir.to_path_buf(),
        base_sha: base_sha.to_string(),
        head_sha,
        final_phase,
        steps_run,
        summary,
        budget: Some(budget.snapshot()),
    }
}

fn preflight_cook_budget(
    budget: &BudgetLedger,
    opts: &CookOptions,
    drivers: &ResolvedCookDrivers,
) -> Result<()> {
    let mut participants: Vec<(&str, &DriverConfig, Option<&str>)> = vec![
        ("dev driver", &drivers.dev_drv, opts.dev_model.as_deref()),
        (
            "referee driver",
            &drivers.ref_drv,
            opts.referee_model.as_deref(),
        ),
    ];
    if let Some((_, ref so_drv)) = drivers.second_opinion {
        participants.push((
            "second-opinion driver",
            so_drv,
            drivers.second_opinion_model.as_deref(),
        ));
    }
    budget.preflight_models(&participants)
}

async fn run_cook_step_loop(ctx: &CookRunCtx<'_>, base_sha: &str) -> Result<CookOutcome> {
    let mut seen_rejected_states: HashSet<(String, String, String, String)> = HashSet::new();
    let mut last_refereed_sha: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut final_phase = CookPhase::Stopped;
    let mut summary = String::new();
    let mut steps_run = 0usize;

    for step in 1..=ctx.opts.max_steps {
        if is_cancelled(ctx.cancel_rx) {
            emit(ctx.log_tx, "[cook] cancelled before step start.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }
        if let Some(reason) = ctx.budget.exhausted_reason() {
            emit(ctx.log_tx, format!("[cook] {reason}; halting cleanly."));
            final_phase = CookPhase::BudgetExhausted;
            summary = reason;
            break;
        }

        let ws = Workspace::load(ctx.wt_dir)?;
        let ws_eval = evaluate_workspace(&ws);
        let (step_thread, target_claim) =
            match select_cook_step_target(&ws, &ws_eval, ctx.opts, step, steps_run, ctx.log_tx)? {
                StepTarget::Claim(th, cid) => (th, cid),
                StepTarget::Stop {
                    final_phase: fp,
                    summary: s,
                } => {
                    final_phase = fp;
                    summary = s;
                    break;
                }
            };

        steps_run = step;
        let thread = ws
            .threads
            .get(&step_thread)
            .ok_or_else(|| anyhow!("thread `{step_thread}` not found"))?;
        let eval = ws_eval
            .threads
            .get(&step_thread)
            .ok_or_else(|| anyhow!("thread evaluation for `{step_thread}` missing"))?;
        let target_key = (step_thread.clone(), target_claim.clone());

        let cur_eval = eval.states.get(&target_claim).ok_or_else(|| {
            anyhow!("evaluation state for `{step_thread}/{target_claim}` missing")
        })?;
        let cur_state = cur_eval.state;
        if !last_refereed_sha.contains_key(&target_key)
            && thread
                .evidence
                .get(&target_claim)
                .is_some_and(|ev| !ev.effective_referee_history().is_empty())
        {
            last_refereed_sha.insert(target_key.clone(), base_sha.to_string());
        }
        if ctx.opts.claim.is_some()
            && (cur_state == EpistemicState::RefereeAbstain
                || cur_eval.has_direct_abstain_note_taint())
        {
            emit(
                ctx.log_tx,
                format!(
                    "[cook] target `{step_thread}/{target_claim}` is in RefereeAbstain on the current revision; halting for human review instead of retrying."
                ),
            );
            final_phase = CookPhase::Abstained;
            summary = "Referee abstained (human review needed)".into();
            break;
        }
        if ctx.opts.claim.is_some() && !cur_eval.needs_direct_cook_work() {
            emit(
                ctx.log_tx,
                format!(
                    "[cook] target `{step_thread}/{target_claim}` already in {cur_state:?}; stopping cleanly."
                ),
            );
            final_phase = CookPhase::Passed;
            summary = "Already refereed".into();
            break;
        }

        emit(
            ctx.log_tx,
            format!(
                "[cook] step {step}/{}: target `{step_thread}/{target_claim}` (state={:?}, hash={})",
                ctx.opts.max_steps, cur_state, cur_eval.short_hash
            ),
        );

        let mut ran_checks_this_step = false;
        if cur_state == EpistemicState::Untested && !cur_eval.has_failed_check {
            match ctx
                .run_worker_turn(
                    &ws,
                    &step_thread,
                    &target_claim,
                    PromptRole::Falsify,
                    &cur_eval.merkle_hash,
                    step,
                )
                .await?
            {
                WorkerTurnOutcome::Completed => {}
                WorkerTurnOutcome::Cancelled => {
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                WorkerTurnOutcome::BudgetExhausted(reason) => {
                    final_phase = CookPhase::BudgetExhausted;
                    summary = reason;
                    break;
                }
            }
            match ctx
                .run_bound_checks(&step_thread, &target_claim, step, true)
                .await?
            {
                ChecksStageOutcome::Passed => ran_checks_this_step = true,
                ChecksStageOutcome::Cancelled => {
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                ChecksStageOutcome::Falsified { check_id } => {
                    return Ok(finish_cook_outcome(
                        ctx.branch,
                        ctx.wt_dir,
                        base_sha,
                        CookPhase::Falsified,
                        steps_run,
                        format!("Falsification check `{check_id}` failed"),
                        ctx.budget,
                    )
                    .await);
                }
                ChecksStageOutcome::NonFalsifFailed { check_id } => {
                    final_phase = CookPhase::Gap;
                    summary = format!("Bound check `{check_id}` failed during falsify step");
                    continue;
                }
            }
        }

        if !ran_checks_this_step {
            match ctx
                .run_develop_and_gate_stage(
                    &ws,
                    &step_thread,
                    &target_claim,
                    cur_eval,
                    step,
                    &mut seen_rejected_states,
                )
                .await?
            {
                DevelopStageOutcome::Passed => {}
                DevelopStageOutcome::Stagnated => {
                    final_phase = if cur_state == EpistemicState::Falsified {
                        CookPhase::Falsified
                    } else {
                        CookPhase::Gap
                    };
                    summary =
                        "Stagnation/oscillation: state unchanged or revisited after fix".into();
                    break;
                }
                DevelopStageOutcome::Cancelled => {
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                DevelopStageOutcome::BudgetExhausted(reason) => {
                    final_phase = CookPhase::BudgetExhausted;
                    summary = reason;
                    break;
                }
                DevelopStageOutcome::Falsified { check_id } => {
                    return Ok(finish_cook_outcome(
                        ctx.branch,
                        ctx.wt_dir,
                        base_sha,
                        CookPhase::Falsified,
                        steps_run,
                        format!("Falsification check `{check_id}` failed"),
                        ctx.budget,
                    )
                    .await);
                }
            }
        }

        match ctx
            .run_referee_stage(
                &step_thread,
                &target_claim,
                step,
                &mut last_refereed_sha,
                &mut seen_rejected_states,
            )
            .await?
        {
            RefereeStageOutcome::Break {
                final_phase: fp,
                summary: s,
            } => {
                final_phase = fp;
                summary = s;
                break;
            }
            RefereeStageOutcome::Continue {
                final_phase: fp,
                summary: s,
            } => {
                final_phase = fp;
                summary = s;
            }
        }
    }

    emit(
        ctx.log_tx,
        format!(
            "[cook] finished. Inspect with `autocrank cook diff {}` (or `autocrank serve` inside {}) and merge via `autocrank cook merge {}`.",
            ctx.branch,
            ctx.wt_dir.display(),
            ctx.branch
        ),
    );
    Ok(finish_cook_outcome(
        ctx.branch,
        ctx.wt_dir,
        base_sha,
        final_phase,
        steps_run,
        summary,
        ctx.budget,
    )
    .await)
}

pub(crate) async fn run_cook_with_runtime_hooks(
    ws_root: &Path,
    opts: CookOptions,
    hooks: CookRuntimeHooks,
) -> Result<CookOutcome> {
    let CookRuntimeHooks {
        branch_override,
        log_tx,
        phase_cb,
        worktree_cb,
        cancel_rx,
        sync_lock,
        pinned_drivers,
        pinned_referee_eval,
        budget: injected_budget,
    } = hooks;
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank cook` inside an automated cook worker (`{}=1`): workers must not spawn recursive cook loops",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    if opts.max_steps == 0 || opts.max_steps > 20 {
        bail!("max_steps must be between 1 and 20");
    }
    let resolved_drivers = resolve_cook_drivers(ws_root, &opts, &log_tx, pinned_drivers.as_ref())?;
    let budget_ledger = match injected_budget {
        Some(b) => b,
        None => BudgetLedger::load_for_workspace(ws_root, opts.max_tokens, opts.max_cost_usd)?,
    };
    preflight_cook_budget(&budget_ledger, &opts, &resolved_drivers)?;
    if opts.claim.is_some() && opts.for_target.is_some() {
        bail!("cannot combine `--claim` and `--for` in the same cook invocation");
    }

    let (base_sha, branch, wt_dir) = prepare_cook_worktree(
        ws_root,
        &opts,
        &resolved_drivers.dev_drv,
        branch_override,
        &log_tx,
        sync_lock.as_deref(),
    )
    .await?;
    if let Some(ref cb) = worktree_cb {
        cb(&wt_dir, &base_sha);
    }

    emit(
        &log_tx,
        format!(
            "[cook] created isolated worktree {} on branch `{branch}`",
            wt_dir.display()
        ),
    );
    let scope_desc = if let Some(ref tk) = opts.for_target {
        format!("for={}/{}", tk.thread, tk.card)
    } else {
        format!("claim={}", opts.claim.as_deref().unwrap_or("(auto)"))
    };
    emit(
        &log_tx,
        format!(
            "[cook] thread={} {scope_desc} max_steps={} dev={} referee={}",
            opts.thread, opts.max_steps, opts.dev_driver, opts.referee_driver
        ),
    );

    let (enable_eval, max_eval_rounds) = resolve_cook_referee_eval(ws_root, pinned_referee_eval)?;
    let ctx = CookRunCtx {
        ws_root,
        wt_dir: &wt_dir,
        branch: &branch,
        opts: &opts,
        drivers: &resolved_drivers,
        budget: &budget_ledger,
        enable_eval,
        max_eval_rounds,
        step_dur: Duration::from_secs(opts.step_timeout_secs.max(30)),
        log_tx: &log_tx,
        phase_cb: &phase_cb,
        cancel_rx: &cancel_rx,
    };

    let loop_res = run_cook_step_loop(&ctx, &base_sha).await;

    if loop_res.is_err()
        || matches!(
            &loop_res,
            Ok(o) if matches!(o.final_phase, CookPhase::Stopped | CookPhase::BudgetExhausted) || o.steps_run == 0
        )
    {
        cleanup_if_untouched_worktree(
            ws_root,
            &wt_dir,
            &branch,
            &base_sha,
            &log_tx,
            sync_lock.as_deref(),
        )
        .await;
    }
    loop_res
}

/// Remove a cook/swarm worktree and branch if it has zero new commits and zero dirty/untracked files.
/// Never removes worktrees that contain partial edits or commits.
async fn cleanup_if_untouched_worktree(
    ws_root: &Path,
    wt_dir: &Path,
    branch: &str,
    base_sha: &str,
    log_tx: &Option<broadcast::Sender<String>>,
    sync_lock: Option<&tokio::sync::Mutex<()>>,
) {
    let _sync_guard = match sync_lock {
        Some(lk) => Some(lk.lock().await),
        None => None,
    };
    let _wt_guard = worktree_lock().lock().await;
    if !wt_dir.exists() {
        return;
    }
    let wt_head = run_git(wt_dir, &["rev-parse", "HEAD"])
        .await
        .ok()
        .map(|s| s.trim().to_string());
    if wt_head.as_deref() != Some(base_sha) {
        return;
    }
    if !list_porcelain_paths(wt_dir)
        .await
        .is_ok_and(|paths| paths.is_empty())
    {
        return;
    }
    let mut warnings = Vec::new();
    if let Some(wt_str) = wt_dir.to_str()
        && let Err(e) = run_git(ws_root, &["worktree", "remove", "--force", "--", wt_str]).await
    {
        warnings.push(format!("worktree remove: {e}"));
    }
    if let Err(e) = run_git(ws_root, &["worktree", "prune"]).await {
        warnings.push(format!("worktree prune: {e}"));
    }
    if let Err(e) = run_git(ws_root, &["branch", "-D", "--", branch]).await {
        warnings.push(format!("branch -D `{branch}`: {e}"));
    }
    if warnings.is_empty() {
        emit(
            log_tx,
            format!("[cook] cleaned up untouched worktree and empty branch `{branch}`."),
        );
    } else {
        emit(
            log_tx,
            format!(
                "[cook] warning: partial cleanup of untouched worktree `{branch}`: {}",
                warnings.join("; ")
            ),
        );
    }
}

#[cfg(test)]
mod tests;
