mod branch;
mod guard;

pub use branch::*;
pub use guard::*;

use crate::drivers::{
    DriverConfig, DriverRole, InvokeOptions, infer_model_family,
    invoke_driver_with_options_streaming, is_driver_runnable, load_drivers,
};
use crate::frontier::{check_card_cookable, collect_upstream_cone, compute_next_frontier_for};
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
#[cfg(test)]
use guard::parse_porcelain_z;
use guard::{
    WorkerCommitCtx, card_check_state_digest, list_porcelain_paths, parse_diff_name_status_z,
    stage_and_commit_worker_changes, verify_no_evidence_tampering,
    verify_no_excerpt_self_verification, verify_no_role_or_provenance_tampering,
    verify_target_card_parses_cleanly,
};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;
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
    Stopped,
}

#[derive(Debug, Clone)]
pub struct CookOutcome {
    pub branch: String,
    pub worktree: PathBuf,
    pub base_sha: String,
    pub final_phase: CookPhase,
    pub steps_run: usize,
    pub summary: String,
}

pub type CookPhaseCallback = Arc<dyn Fn(CookPhase, usize, &str) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct CookOptions {
    pub thread: String,
    pub claim: Option<String>,
    /// Optional target card whose upstream dependency cone (`--for <card>`) scopes this cook run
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

fn emit(tx: &Option<broadcast::Sender<String>>, msg: String) {
    if let Some(t) = tx {
        let _ = t.send(msg.clone());
    }
    println!("{msg}");
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    if !out.status.success() {
        bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn run_git_raw_stdout(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    if !out.status.success() {
        bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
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
    let diff_out = Command::new("git")
        .args(["diff", "--cached", "--quiet"])
        .current_dir(wt_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .context("failed to spawn git diff --cached --quiet")?;
    match diff_out.status.code() {
        Some(0) => Ok(false),
        Some(1) => {
            run_git(wt_dir, &["commit", "-m", commit_msg]).await?;
            Ok(true)
        }
        _ => bail!(
            "git diff --cached --quiet failed: {}",
            String::from_utf8_lossy(&diff_out.stderr).trim()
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

/// Execute one bound check inside an automated cook worktree with bounded timeout and
/// cancellation, immediately verify the check script did not tamper with `.evidence/` or Git
/// `HEAD`, and only then persist the receipt.
async fn run_cook_bound_check(
    wt_dir: &Path,
    ws: &Workspace,
    thread: &str,
    claim: &str,
    check_id: &str,
    step_timeout: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<BoundCheckOutcome> {
    let pre_check_sha = run_git(wt_dir, &["rev-parse", "HEAD"]).await?;
    let outcome = execute_bound_check_with_options(
        ws,
        thread,
        claim,
        check_id,
        BoundCheckOptions {
            timeout: Some(step_timeout),
            cancel_rx,
            cook_worker: true,
        },
    )
    .await?;
    match outcome {
        BoundCheckOutcome::Completed(rec) => {
            verify_no_evidence_tampering(wt_dir, &pre_check_sha).await?;
            verify_no_excerpt_self_verification(wt_dir, &pre_check_sha).await?;
            let post_check_sha = run_git(wt_dir, &["rev-parse", "HEAD"]).await?;
            if post_check_sha != pre_check_sha {
                let _ = run_git(wt_dir, &["reset", "--hard", &pre_check_sha]).await;
                bail!(
                    "bound check `{check_id}` unexpectedly modified Git HEAD ({pre_check_sha} -> {post_check_sha}); reverted and halted"
                );
            }
            persist_check_receipt_with_lock(ws, thread, claim, &rec, None).await?;
            Ok(BoundCheckOutcome::Completed(rec))
        }
        BoundCheckOutcome::Cancelled => Ok(BoundCheckOutcome::Cancelled),
        BoundCheckOutcome::TimedOut(d) => {
            bail!("bound check `{check_id}` timed out after {}s", d.as_secs())
        }
    }
}

/// Process-wide mutex serializing `git worktree add`, `worktree remove`, and `worktree prune`
/// so concurrent Cook/Swarm workers never race inside `.git/worktrees/*/commondir`.
///
/// Global lock hierarchy (strict partial order, never reversed):
/// `sync_lock` -> `evidence_lock` -> `worktree_lock()`.
pub(crate) fn worktree_lock() -> &'static tokio::sync::Mutex<()> {
    static WORKTREE_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    WORKTREE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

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
}

/// Run a bounded unattended research loop on an isolated git worktree/branch.
/// Every `develop` step is strictly followed by deterministic checks + fresh-context `referee`.
pub async fn run_cook(
    ws_root: &Path,
    opts: CookOptions,
    log_tx: Option<broadcast::Sender<String>>,
) -> Result<String> {
    let outcome = run_cook_with_hooks(ws_root, opts, None, log_tx, None, None).await?;
    Ok(outcome.branch)
}

fn is_cancelled(cancel_rx: &Option<watch::Receiver<bool>>) -> bool {
    cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
}

fn notify_phase(cb: &Option<CookPhaseCallback>, phase: CookPhase, step: usize, msg: &str) {
    if let Some(f) = cb {
        f(phase, step, msg);
    }
}

/// Like `run_cook`, with optional custom branch name, structured phase callbacks, and cancellation.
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
) -> Result<ResolvedCookDrivers> {
    let drivers = load_drivers(ws_root)?;
    let dev_drv = drivers
        .drivers
        .get(&opts.dev_driver)
        .ok_or_else(|| anyhow!("unknown dev driver `{}`", opts.dev_driver))?
        .clone();
    if !matches!(dev_drv, DriverConfig::Cli { .. }) {
        bail!(
            "develop/falsify driver `{}` must be an official `cli` driver (HTTP API drivers are reserved for read-only scout/referee roles)",
            opts.dev_driver
        );
    }
    if !is_driver_runnable(&dev_drv) {
        bail!(
            "dev driver `{}` is not runnable in this environment (binary missing from PATH or credentials unset)",
            opts.dev_driver
        );
    }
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
                "target card `{}/{}` is inactive ({:?}); cannot cook cone of an inactive card",
                tk.thread,
                tk.card,
                doc.frontmatter.lifecycle
            );
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            bail!(
                "target card `{}/{}` is a dead_end; cannot cook cone of a dead end",
                tk.thread,
                tk.card
            );
        }
    }
    if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_drv) {
        let eff = crate::settings::load_effective_settings(&ws_pre);
        if !eff.allow_unattended_workers {
            bail!(
                "unattended worker permissions are not enabled for this workspace (driver `{}` requires `{flag_desc}` inside isolated worktrees). Re-run with `--allow-unattended`, check the consent box in the Board Swarm modal, or enable it in /settings.",
                opts.dev_driver
            );
        }
    }
    let pre_targets: Vec<(String, String)> = if let Some(ref cid) = opts.claim {
        vec![(opts.thread.clone(), cid.clone())]
    } else if let Some(ref tk) = opts.for_target {
        let ws_eval = evaluate_workspace(&ws_pre);
        collect_upstream_cone(&ws_pre, tk)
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
    let env_pre = crate::swarm::inspect_targets_env_preflight(&ws_pre, &pre_targets);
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
    let git_pre = crate::swarm::inspect_git_preflight(&ws_pre, &pre_targets).await;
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

    let ts = format!(
        "{}-{}",
        Utc::now().format("%Y%m%d-%H%M%S-%3f"),
        std::process::id()
    );
    let branch = branch_override.unwrap_or_else(|| format!("cook/{}/{}", opts.thread, ts));
    let wt_slug = branch.replace('/', "-");
    let wt_base = ws_root.join(".autocrank-worktrees");
    tokio::fs::create_dir_all(&wt_base).await?;
    let wt_dir: PathBuf = wt_base.join(format!("{wt_slug}-{ts}"));

    let wt_dir_str = wt_dir
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", wt_dir.display()))?;
    {
        let _wt_guard = worktree_lock().lock().await;
        run_git(
            ws_root,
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
                "card `{}/{}` has `kind = \"{}\"` — `cook` only runs on `claim` cards",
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
                "card `{}/{}` depends on a `suspect` source excerpt — clear or resolve it before running `cook`",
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
        let cone = collect_upstream_cone(ws, tk);
        let mut blockers: Vec<String> = Vec::new();
        let mut has_abstain = false;
        for ck in &cone {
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
                    "no cookable claims in cone of `{}/{}` (blocked by: {detail})",
                    tk.thread,
                    tk.card
                );
            }
            emit(
                log_tx,
                format!(
                    "[cook] step {step}: no cookable claims left in cone of `{}/{}` (blocked by: {detail}); stopping.",
                    tk.thread, tk.card
                ),
            );
            return Ok(StepTarget::Stop {
                final_phase: if has_abstain {
                    CookPhase::Abstained
                } else {
                    CookPhase::Stopped
                },
                summary: format!("Cone blocked: {detail}"),
            });
        }
        emit(
            log_tx,
            format!(
                "[cook] step {step}: cone of `{}/{}` is settled; stopping cleanly.",
                tk.thread, tk.card
            ),
        );
        return Ok(StepTarget::Stop {
            final_phase: CookPhase::Passed,
            summary: format!("Cone of `{}/{}` settled", tk.thread, tk.card),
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
    step_dur: Duration,
    log_tx: &'a Option<broadcast::Sender<String>>,
    phase_cb: &'a Option<CookPhaseCallback>,
    cancel_rx: &'a Option<watch::Receiver<bool>>,
}

enum WorkerTurnOutcome {
    Completed,
    Cancelled,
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

        notify_phase(self.phase_cb, phase, step, &phase_msg);
        emit(
            self.log_tx,
            format!("[cook] invoking {role_lbl} ({}) ...", self.opts.dev_driver),
        );
        let before_sha = run_git(self.wt_dir, &["rev-parse", "HEAD"]).await?;
        let mut prompt = compose_prompt(ws, step_thread, Some(target_claim), role)?;
        append_cook_worker_instructions(&mut prompt, step_thread, target_claim);
        let dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: self.opts.dev_model.clone(),
            effort: Some(self.opts.dev_effort),
            no_session_persistence: false,
            cook_worker: true,
            system_prompt: None,
        };
        let inv = match timeout(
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
        {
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
        verify_no_evidence_tampering(self.wt_dir, &before_sha).await?;
        verify_no_excerpt_self_verification(self.wt_dir, &before_sha).await?;
        verify_no_role_or_provenance_tampering(self.wt_dir, &before_sha).await?;
        let ws_post = verify_target_card_parses_cleanly(self.wt_dir, step_thread, target_claim)?;
        let after_hash = evaluate_workspace(&ws_post)
            .card(step_thread, target_claim)
            .map(|s| s.merkle_hash.clone());
        let entry = crate::ledger::build_ledger_entry(
            crate::ledger::LedgerEntryInput {
                task_type: role_lbl,
                role: "dev",
                thread: step_thread,
                card: Some(target_claim),
                claim_hash_before: Some(before_hash),
                claim_hash_after: after_hash.as_deref(),
                driver: &self.opts.dev_driver,
                effort: Some(self.opts.dev_effort.as_str()),
                raw_outcome: "ok",
            },
            &inv,
        );
        crate::ledger::record_run_ledger_best_effort(self.ws_root, &entry);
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
            let rec = match run_cook_bound_check(
                self.wt_dir,
                &ws_cur,
                step_thread,
                target_claim,
                &ch.id,
                self.step_dur,
                self.cancel_rx.clone(),
            )
            .await?
            {
                BoundCheckOutcome::Completed(rec) => rec,
                BoundCheckOutcome::Cancelled => {
                    emit(self.log_tx, "[cook] cancelled during bound checks.".into());
                    return Ok(ChecksStageOutcome::Cancelled);
                }
                BoundCheckOutcome::TimedOut(d) => {
                    bail!("bound check `{}` timed out after {}s", ch.id, d.as_secs())
                }
            };
            emit(
                self.log_tx,
                format!(
                    "[cook] check `{}` passed={} (exit {})",
                    ch.id, rec.passed, rec.exit_code
                ),
            );
            if ch.kind == CheckKind::Falsification && !rec.passed {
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
        let needs_so = Workspace::load(self.wt_dir)
            .ok()
            .and_then(|w| {
                w.load_evidence_strict(step_thread, target_claim)
                    .ok()
                    .flatten()
            })
            .is_some_and(|ev| ev.has_prior_non_precheck_rejection());
        if !needs_so {
            return Ok(SecondOpinionOutcome::Skipped);
        }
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
        let so_exec_opts = RefereeExecOptions {
            ws_root: self.wt_dir,
            ledger_root: self.ws_root,
            driver_name: so_name,
            driver: so_drv,
            model: self.drivers.second_opinion_model.clone(),
            effort: so_effort,
            step_timeout: Some(self.step_dur),
            log_tx: self.log_tx.as_ref(),
            cancel_rx: self.cancel_rx.clone(),
            evidence_lock: None,
        };
        // Reuse the exact pre-primary blind `&prepared_ref` so the second opinion stays
        // strictly blind to the primary PASS and still sees any `CHECK_MODIFIED` diff.
        let so_out = match execute_prepared_referee_pass(prepared_ref, &so_exec_opts).await {
            Ok(RefereeExecResult::Completed(o)) => o,
            Ok(RefereeExecResult::Cancelled) => {
                emit(
                    self.log_tx,
                    "[cook] cancelled during second-opinion referee step.".into(),
                );
                return Ok(SecondOpinionOutcome::Cancelled);
            }
            Err(e) => {
                if e.downcast_ref::<crate::referee::RefereeParseError>()
                    .is_some()
                {
                    return Err(e);
                }
                return Err(wrap_driver_err(
                    so_name,
                    self.drivers.second_opinion_model.as_deref(),
                    e,
                ));
            }
        };
        for w in &so_out.invocation.warnings {
            emit(self.log_tx, format!("[warn] {w}"));
        }
        let verdict = so_out.governing_verdict;
        commit_card_evidence(
            self.wt_dir,
            step_thread,
            target_claim,
            &format!("referee({step_thread}): second-opinion {verdict} on {target_claim}"),
        )
        .await?;
        if let Ok(head_after_so) = run_git(self.wt_dir, &["rev-parse", "HEAD"]).await {
            last_refereed_sha.insert(
                (step_thread.to_string(), target_claim.to_string()),
                head_after_so,
            );
        }
        emit(
            self.log_tx,
            format!(
                "[cook] second-opinion verdict on `{step_thread}/{target_claim}`: {} (governing={verdict})",
                so_out.verdict
            ),
        );
        Ok(SecondOpinionOutcome::Verdict(verdict))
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
            if matches!(
                self.run_worker_turn(
                    ws,
                    step_thread,
                    target_claim,
                    role,
                    &before_develop_hash,
                    step,
                )
                .await?,
                WorkerTurnOutcome::Cancelled
            ) {
                return Ok(DevelopStageOutcome::Cancelled);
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
        let exec_opts = RefereeExecOptions {
            ws_root: self.wt_dir,
            ledger_root: self.ws_root,
            driver_name: &self.opts.referee_driver,
            driver: &self.drivers.ref_drv,
            model: self.opts.referee_model.clone(),
            effort: self.opts.referee_effort,
            step_timeout: Some(self.step_dur),
            log_tx: self.log_tx.as_ref(),
            cancel_rx: self.cancel_rx.clone(),
            evidence_lock: None,
        };
        let out = match execute_prepared_referee_pass(&prepared_ref, &exec_opts).await {
            Ok(RefereeExecResult::Completed(o)) => o,
            Ok(RefereeExecResult::Cancelled) => {
                emit(self.log_tx, "[cook] cancelled during referee step.".into());
                return Ok(RefereeStageOutcome::Break {
                    final_phase: CookPhase::Stopped,
                    summary: "Cancelled".into(),
                });
            }
            Err(e) => {
                if e.downcast_ref::<crate::referee::RefereeParseError>()
                    .is_some()
                {
                    return Err(e);
                }
                return Err(wrap_driver_err(
                    &self.opts.referee_driver,
                    self.opts.referee_model.as_deref(),
                    e,
                ));
            }
        };
        for w in &out.invocation.warnings {
            emit(self.log_tx, format!("[warn] {w}"));
        }
        let mut verdict = out.governing_verdict;
        commit_card_evidence(
            self.wt_dir,
            step_thread,
            target_claim,
            &format!("referee({step_thread}): {verdict} on {target_claim}"),
        )
        .await?;
        if let Ok(head_after_ref) = run_git(self.wt_dir, &["rev-parse", "HEAD"]).await {
            last_refereed_sha.insert(target_key.clone(), head_after_ref);
        }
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
        if verdict == RefereeVerdict::Pass {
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

        Ok(self.classify_referee_verdict_outcome(
            &out.snapshot,
            verdict,
            second_opinion_ran,
            ref_check_digest,
            seen_rejected_states,
        ))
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

        let post_ref_eval = Workspace::load(self.wt_dir).ok().and_then(|w| {
            let ev = evaluate_workspace(&w);
            ev.card(step_thread, target_claim).cloned()
        });
        let still_missing_formal = post_ref_eval
            .as_ref()
            .is_some_and(|st| st.has_direct_missing_formal());
        let still_failed_check = post_ref_eval.as_ref().is_some_and(|st| st.has_failed_check);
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
    } = hooks;
    if is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank cook` inside an automated cook/swarm worker (`{}=1`): workers must not spawn recursive cook loops",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    if opts.max_steps == 0 || opts.max_steps > 20 {
        bail!("max_steps must be between 1 and 20");
    }
    let resolved_drivers = resolve_cook_drivers(ws_root, &opts, &log_tx)?;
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

    let ctx = CookRunCtx {
        ws_root,
        wt_dir: &wt_dir,
        branch: &branch,
        opts: &opts,
        drivers: &resolved_drivers,
        step_dur: Duration::from_secs(opts.step_timeout_secs.max(30)),
        log_tx: &log_tx,
        phase_cb: &phase_cb,
        cancel_rx: &cancel_rx,
    };

    let loop_res: Result<CookOutcome> = async {
        let mut seen_rejected_states: HashSet<(String, String, String, String)> = HashSet::new();
        let mut last_refereed_sha: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut final_phase = CookPhase::Stopped;
        let mut summary = String::new();
        let mut steps_run = 0usize;

        for step in 1..=opts.max_steps {
            if is_cancelled(&cancel_rx) {
                emit(&log_tx, "[cook] cancelled before step start.".into());
                final_phase = CookPhase::Stopped;
                summary = "Cancelled".into();
                break;
            }

            let ws = Workspace::load(&wt_dir)?;
            let ws_eval = evaluate_workspace(&ws);
            let (step_thread, target_claim) =
                match select_cook_step_target(&ws, &ws_eval, &opts, step, steps_run, &log_tx)? {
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
                last_refereed_sha.insert(target_key.clone(), base_sha.clone());
            }
            if opts.claim.is_some()
                && (cur_state == EpistemicState::RefereeAbstain
                    || cur_eval.has_direct_abstain_note_taint())
            {
                emit(
                    &log_tx,
                    format!(
                        "[cook] target `{step_thread}/{target_claim}` is in RefereeAbstain on the current revision; halting for human review instead of retrying."
                    ),
                );
                final_phase = CookPhase::Abstained;
                summary = "Referee abstained (human review needed)".into();
                break;
            }
            if opts.claim.is_some() && !cur_eval.needs_direct_cook_work() {
                emit(
                    &log_tx,
                    format!(
                        "[cook] target `{step_thread}/{target_claim}` already in {cur_state:?}; stopping cleanly."
                    ),
                );
                final_phase = CookPhase::Passed;
                summary = "Already refereed".into();
                break;
            }

            emit(
                &log_tx,
                format!(
                    "[cook] step {step}/{}: target `{step_thread}/{target_claim}` (state={:?}, hash={})",
                    opts.max_steps, cur_state, cur_eval.short_hash
                ),
            );

            // 1. If untested (and no bound check has already failed), run falsification-first step!
            let mut ran_checks_this_step = false;
            if cur_state == EpistemicState::Untested && !cur_eval.has_failed_check {
                if matches!(
                    ctx.run_worker_turn(
                        &ws,
                        &step_thread,
                        &target_claim,
                        PromptRole::Falsify,
                        &cur_eval.merkle_hash,
                        step,
                    )
                    .await?,
                    WorkerTurnOutcome::Cancelled
                ) {
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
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
                        return Ok(CookOutcome {
                            branch: branch.clone(),
                            worktree: wt_dir.clone(),
                            base_sha: base_sha.clone(),
                            final_phase: CookPhase::Falsified,
                            steps_run,
                            summary: format!("Falsification check `{check_id}` failed"),
                        });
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
                    DevelopStageOutcome::Falsified { check_id } => {
                        return Ok(CookOutcome {
                            branch: branch.clone(),
                            worktree: wt_dir.clone(),
                            base_sha: base_sha.clone(),
                            final_phase: CookPhase::Falsified,
                            steps_run,
                            summary: format!("Falsification check `{check_id}` failed"),
                        });
                    }
                }
            }

            // 4 & 5. Pre-check + fresh-context adversarial referee (+ optional blind second opinion)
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
            &log_tx,
            format!(
                "[cook] finished. Inspect with `autocrank cook diff {branch}` (or `autocrank serve` inside {}) and merge via `autocrank cook merge {branch}`.",
                wt_dir.display()
            ),
        );
        Ok(CookOutcome {
            branch: branch.clone(),
            worktree: wt_dir.clone(),
            base_sha: base_sha.clone(),
            final_phase,
            steps_run,
            summary,
        })
    }
    .await;

    if loop_res.is_err()
        || matches!(&loop_res, Ok(o) if o.final_phase == CookPhase::Stopped || o.steps_run == 0)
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
    if !list_porcelain_paths(wt_dir).await.is_empty() {
        return;
    }
    if let Some(wt_str) = wt_dir.to_str() {
        let _ = run_git(ws_root, &["worktree", "remove", "--force", "--", wt_str]).await;
    }
    let _ = run_git(ws_root, &["worktree", "prune"]).await;
    let _ = run_git(ws_root, &["branch", "-D", "--", branch]).await;
    emit(
        log_tx,
        format!("[cook] cleaned up untouched worktree and empty branch `{branch}`."),
    );
}

// ============================================================================
// CLI `autocrank cook diff <branch>` & `autocrank cook merge <branch>`
// ============================================================================

/// Returns true when running inside an automated cook/swarm worker environment (`AUTOCRANK_COOK_WORKER`).
pub use crate::drivers::is_cook_worker_env;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_stray_out_of_scope_files_while_allowing_card_and_checks() {
        let changed = vec![
            "threads/main/cards/c1.md".to_string(),
            "threads/main/checks/test_c1.py".to_string(),
            "threads/main/notes/stray_draft.md".to_string(),
            "threads/main/cards/other.md".to_string(),
            "threads/main/routes.toml".to_string(),
            "library/excerpts/kott5/lem-1.md".to_string(),
            "tmp_scratch.txt".to_string(),
        ];
        let stray = detect_out_of_scope_files(
            &changed,
            "main",
            "c1",
            &["checks/test_c1.py".to_string()],
            None,
            &[],
        );
        assert_eq!(
            stray,
            vec![
                "threads/main/notes/stray_draft.md".to_string(),
                "threads/main/cards/other.md".to_string(),
                "tmp_scratch.txt".to_string(),
            ]
        );
    }

    #[test]
    fn detects_protected_other_card_formal_and_check_files() {
        let changed = vec![
            "threads/t1/cards/c2.md".to_string(),
            "threads/t1/formal/Card2.lean".to_string(),
            "threads/t1/formal/Card2Helper.lean".to_string(),
            "threads/t1/formal/UpstreamCard1.lean".to_string(),
            "threads/t1/checks/test_card1.py".to_string(),
        ];
        let protected = vec![
            "threads/t1/formal/UpstreamCard1.lean".to_string(),
            "threads/t1/checks/test_card1.py".to_string(),
        ];
        let stray = detect_out_of_scope_files(
            &changed,
            "t1",
            "c2",
            &["formal/Card2.lean".to_string()],
            None,
            &protected,
        );
        assert_eq!(
            stray,
            vec![
                "threads/t1/formal/UpstreamCard1.lean".to_string(),
                "threads/t1/checks/test_card1.py".to_string(),
            ]
        );
    }

    #[test]
    fn parse_porcelain_z_handles_untracked_tracked_spaces_and_renames() {
        let raw = " M threads/t1/cards/c1.md\0?? rewrite.py\0?? dir/file with space.txt\0R  new name.md\0old name.md\0";
        let entries = parse_porcelain_z(raw);
        assert_eq!(
            entries,
            vec![
                PorcelainEntry {
                    path: "threads/t1/cards/c1.md".into(),
                    orig_path: None,
                    untracked: false,
                },
                PorcelainEntry {
                    path: "rewrite.py".into(),
                    orig_path: None,
                    untracked: true,
                },
                PorcelainEntry {
                    path: "dir/file with space.txt".into(),
                    orig_path: None,
                    untracked: true,
                },
                PorcelainEntry {
                    path: "new name.md".into(),
                    orig_path: Some("old name.md".into()),
                    untracked: false,
                },
            ]
        );
    }

    #[test]
    fn stage_and_commit_excludes_stray_untracked_files_but_commits_in_scope_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let ws0 = Workspace::load(root).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated statement.\n\n## Proof\n\nUpdated proof.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/checks/test_new.py"),
            "assert 1 + 1 == 2\n",
        )
        .unwrap();
        std::fs::write(root.join("rewrite.py"), "print('stray helper')\n").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, mut rx) = broadcast::channel::<String>(16);
        let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
        rt.block_on(async {
            let ws_post = Workspace::load(root).ok();
            stage_and_commit_worker_changes(WorkerCommitCtx {
                wt_dir: root,
                before_sha: &before_sha,
                thread: "t1",
                claim: "c1",
                role_lbl: "develop",
                commit_msg: "cook(t1): develop c1",
                fallback_ws: &ws0,
                post_ws: ws_post.as_ref(),
                log_tx: &Some(tx),
            })
            .await
            .unwrap();
        });

        let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert!(
            committed.contains("threads/t1/cards/c1.md"),
            "expected modified card committed, got:\n{committed}"
        );
        assert!(
            committed.contains("threads/t1/checks/test_new.py"),
            "expected in-scope untracked check committed, got:\n{committed}"
        );
        assert!(
            !committed.contains("rewrite.py"),
            "stray untracked file must NOT be committed, got:\n{committed}"
        );
        assert!(root.join("rewrite.py").is_file());

        let mut logs = Vec::new();
        while let Ok(l) = rx.try_recv() {
            logs.push(l);
        }
        assert!(
            logs.iter()
                .any(|l| l.contains("left out-of-scope untracked file(s) unstaged: rewrite.py")),
            "expected unstaged stray warning, got: {logs:?}"
        );
    }

    #[test]
    fn stage_and_commit_reverts_tracked_stray_and_out_of_scope_renames() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "other", "Other", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "moved", "Moved", CardKind::Claim).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let orig_other = std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap();
        let orig_moved = std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap();
        let ws0 = Workspace::load(root).unwrap();

        // Worker edits target card + legitimate formal helper, pre-stages an out-of-scope card,
        // and tries to `git mv` another card into `checks/`.
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated.\n\n## Proof\n\nDone.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Helper.lean"),
            "theorem h : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/other.md"),
            "TAMPERED OTHER CARD\n",
        )
        .unwrap();
        git(&["add", "threads/t1/cards/other.md"]);
        git(&[
            "mv",
            "threads/t1/cards/moved.md",
            "threads/t1/checks/stolen.md",
        ]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, _rx) = broadcast::channel::<String>(16);
        let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
        rt.block_on(async {
            let ws_post = Workspace::load(root).ok();
            stage_and_commit_worker_changes(WorkerCommitCtx {
                wt_dir: root,
                before_sha: &before_sha,
                thread: "t1",
                claim: "c1",
                role_lbl: "develop",
                commit_msg: "cook(t1): develop c1",
                fallback_ws: &ws0,
                post_ws: ws_post.as_ref(),
                log_tx: &Some(tx),
            })
            .await
            .unwrap();
        });

        let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert!(committed.contains("threads/t1/cards/c1.md"));
        assert!(committed.contains("threads/t1/formal/Helper.lean"));
        assert!(
            !committed.contains("threads/t1/cards/other.md"),
            "pre-staged stray card must NOT be committed:\n{committed}"
        );
        assert!(
            !committed.contains("threads/t1/cards/moved.md")
                && !committed.contains("threads/t1/checks/stolen.md"),
            "out-of-scope rename must NOT be committed:\n{committed}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap(),
            orig_other,
            "tracked stray card must be reverted on disk"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap(),
            orig_moved,
            "renamed out-of-scope card must be restored on disk"
        );
        assert!(
            !root.join("threads/t1/checks/stolen.md").exists(),
            "stolen rename destination must be removed"
        );
    }

    #[test]
    fn sources_toml_provenance_laundering_and_card_drift_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        std::fs::write(
            root.join("conventions.toml"),
            "[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Base field.\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        std::fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof.\n",
        )
        .unwrap();

        let git = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "init"]);
        let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Provenance laundering in threads/t1/sources.toml is rejected & reverted
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"opened_tex\"\n",
        )
        .unwrap();
        let err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(err.to_string().contains("threads/t1/sources.toml"));
        assert!(
            std::fs::read_to_string(root.join("threads/t1/sources.toml"))
                .unwrap()
                .contains("unrefereed_preprint")
        );

        // 2. Pure proof edit + disjoint new thread convention does NOT trigger drift
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof with extra clarifying step.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "clean proof edit"]);
        let clean = rt
            .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
            .unwrap();
        assert!(
            clean.reasons.is_empty(),
            "expected zero drift on clean proof + disjoint convention, got {:?}",
            clean.reasons
        );

        // 3. Draft excerpt fabrication + convention shadowing + helper shadowing all trigger drift
        std::fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        std::fs::write(
            root.join("library/excerpts/p1/magic.md"),
            "+++\ntitle = \"Magic\"\nstatus = \"draft\"\n+++\n\nAsserts theorem.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n\n[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Redefined shadow field.\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/checks/sympy.py"),
            "# shadowing helper\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\nsources = [\"p1#magic\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 2$, $f(n) > 0$.\n\n## Proof\n\nBy magic.\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "sneaky drift"]);
        let drift = rt
            .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
            .unwrap();
        let joined = drift.reasons.join(" | ");
        assert!(
            joined.contains("Statement text or card kind changed"),
            "{joined}"
        );
        assert!(
            joined.contains("Cited card sources/excerpts changed"),
            "{joined}"
        );
        assert!(
            joined.contains("shadows shared root convention"),
            "{joined}"
        );
        assert!(joined.contains("library/excerpts/"), "{joined}");
        assert!(joined.contains("sympy.py"), "{joined}");
        assert!(
            drift
                .diff
                .as_deref()
                .is_some_and(|d| d.contains("For all $n \\ge 2$"))
        );
    }

    #[test]
    fn cook_allows_check_only_fix_and_halts_aba_oscillation_before_redundant_referee() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        let chk = root.join("threads/t1/checks/c1.sh");
        std::fs::write(&chk, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&chk, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every $n \\ge 1$, $h(n) = n$.\n\n## Proof\n\nState A proof by direct definition.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(run_bound_check(&ws0, "t1", "c1", "chk1"))
            .unwrap();
        let ws1 = Workspace::load(root).unwrap();
        crate::referee::record_manual_referee_pass_with_subchecks(
            &ws1,
            "t1",
            "c1",
            RefereeVerdict::Gap,
            "seed-ref".into(),
            "Gaps: Strengthen chk1.".into(),
            crate::referee::ManualRefereeSubchecks {
                proof_audit: Some(SubcheckStatus::Pass),
                check_audit: Some(SubcheckStatus::Fail),
                excerpt_coverage: Some(SubcheckStatus::Na),
            },
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed gap"]);

        // 1. Check-script-only fix must NOT false-halt; referee runs and passes
        let dev1 = root.join("dev_check_only.sh");
        std::fs::write(
            &dev1,
            "#!/bin/sh\ncat >/dev/null\nprintf '#!/bin/sh\\necho strengthened\\nexit 0\\n' > threads/t1/checks/c1.sh\nchmod +x threads/t1/checks/c1.sh\n",
        )
        .unwrap();
        let ref_pass = root.join("ref_pass.sh");
        std::fs::write(
            &ref_pass,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Strengthened check looks solid.\\n'\n",
        )
        .unwrap();

        // 2. A -> B -> A oscillation: step 1 changes proof to State B (gets GAP), step 2 reverts to State A -> must halt BEFORE 2nd referee call!
        let step_counter = root.join("aba_step");
        let ref_counter = root.join("aba_ref_count");
        let dev_aba = root.join("dev_aba.sh");
        std::fs::write(
            &dev_aba,
            format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{sc}\" ]; then\n  echo 1 > \"{sc}\"\n  sed 's/State A/State B/' threads/t1/cards/c1.md > threads/t1/cards/c1.md.tmp && mv threads/t1/cards/c1.md.tmp threads/t1/cards/c1.md\nelse\n  sed 's/State B/State A/' threads/t1/cards/c1.md > threads/t1/cards/c1.md.tmp && mv threads/t1/cards/c1.md.tmp threads/t1/cards/c1.md\nfi\n",
                sc = step_counter.display()
            ),
        )
        .unwrap();
        let ref_gap = root.join("ref_gap.sh");
        std::fs::write(
            &ref_gap,
            format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{rc}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: FAIL\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"State B proof by direct definition.\" still missing step.\\nSUMMARY: Gap.\\n'\n",
                rc = ref_counter.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&dev1, &ref_pass, &dev_aba, &ref_gap] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-chk]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.dev-aba]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                dev1.display(),
                ref_pass.display(),
                dev_aba.display(),
                ref_gap.display(),
            ),
        )
        .unwrap();

        let out1 = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-chk".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out1.final_phase, CookPhase::Passed);

        let out2 = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 4,
                    step_timeout_secs: 30,
                    dev_driver: "dev-aba".into(),
                    referee_driver: "ref-gap".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out2.final_phase, CookPhase::Gap);
        assert_eq!(out2.steps_run, 2, "must halt on step 2 when reverting to A");
        let ref_calls = std::fs::read_to_string(&ref_counter)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            ref_calls, 1,
            "must NOT pay for a redundant referee pass on revisited state A"
        );
    }

    #[test]
    fn cook_second_opinion_triggers_only_after_prior_rejection_and_attributes_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        let chk_sh = root.join("threads/t1/checks/c1.sh");
        std::fs::write(&chk_sh, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&chk_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let card = root.join("threads/t1/cards/c1.md");
        std::fs::write(
            &card,
            "+++\ntitle = \"Target\"\n[[checks]]\nid = \"sh1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$ immediately.\n",
        )
        .unwrap();
        let ws_init = Workspace::load(root).unwrap();
        rt.block_on(run_bound_check(&ws_init, "t1", "c1", "sh1"))
            .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let dev_fix = dir.path().join("dev_fix.sh");
        let ref_pass = dir.path().join("ref_pass.sh");
        let so_gap = dir.path().join("so_gap.sh");
        let so_pass = dir.path().join("so_pass.sh");
        let so_429 = dir.path().join("so_429.sh");
        let so_called = dir.path().join("so_called.log");
        let so_prompt_dump = dir.path().join("so_prompt.txt");

        let write_exe = |p: &Path, body: &str| {
            std::fs::write(p, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(p).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(p, perms).unwrap();
            }
        };
        write_exe(
            &dev_fix,
            "#!/bin/sh\ncat >/dev/null\nprintf '\\nRefined induction step for all n >= 1.\\n' >> threads/t1/cards/c1.md\n",
        );
        write_exe(
            &ref_pass,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Primary clean.\\n'\n",
        );
        write_exe(
            &so_gap,
            &format!(
                "#!/bin/sh\ncat > \"{}\"\necho 1 >> \"{}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: GAP\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"multiplying both sides by $n > 0$\" misses edge case.\\nSUMMARY: Second opinion caught gap.\\n'\n",
                so_prompt_dump.display(),
                so_called.display()
            ),
        );
        write_exe(
            &so_pass,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Second opinion confirmed.\\n'\n",
                so_called.display()
            ),
        );
        write_exe(
            &so_429,
            "#!/bin/sh\ncat >/dev/null\necho 'HTTP 429 rate limit exceeded: quota exhausted' >&2\nexit 1\n",
        );

        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-fix]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"anthropic\"\n\n[drivers.so-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-429]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n",
                dev_fix.display(),
                ref_pass.display(),
                so_gap.display(),
                so_pass.display(),
                so_429.display(),
            ),
        )
        .unwrap();

        // 1. Clean first-try card with zero prior GAP/FAIL -> skips second opinion completely.
        let out_clean = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-gap".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out_clean.final_phase, CookPhase::Passed);
        assert!(
            !so_called.exists(),
            "clean first-try PASS must NOT invoke second opinion"
        );

        // 2. Seed a legacy pre-history GAP receipt (referee_history = []) -> second opinion MUST
        // trigger after primary PASS, receive a strictly blind prompt, and hold at CookPhase::Gap!
        let ws0 = Workspace::load(root).unwrap();
        let h0 = evaluate_workspace(&ws0)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        let legacy_ev = EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: h0,
                reviewer: "driver:ref-pass".into(),
                driver: Some("ref-pass".into()),
                model: None,
                model_family: Some("anthropic".into()),
                effort: None,
                notes: "Gaps: legacy gap.".into(),
                recorded_at: Utc::now() - chrono::Duration::seconds(60),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
            }),
            ..Default::default()
        };
        ws0.save_evidence("t1", "c1", &legacy_ev).unwrap();
        git(&["add", ".evidence/t1/c1.json"]);
        git(&["commit", "-m", "seed legacy gap"]);

        let out_gap = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-gap".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(
            out_gap.final_phase,
            CookPhase::Gap,
            "second opinion GAP must prevent Passed even at max_steps=1"
        );
        let dumped = std::fs::read_to_string(&so_prompt_dump).unwrap();
        assert!(!dumped.contains("Refereed PASS"));
        assert!(!dumped.contains("current derived state:"));
        let wt_ev = Workspace::load(&out_gap.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(wt_ev.referee_passes.len(), 2);
        assert_eq!(wt_ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(wt_ev.referee_history.len(), 3); // legacy GAP + primary PASS + SO GAP

        // 3. Second opinion PASS confirms and commits both passes.
        let out_ok = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-pass".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out_ok.final_phase, CookPhase::Passed);
        let ok_ev = Workspace::load(&out_ok.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(ok_ev.referee_passes.len(), 2);

        // 4. Provider error during second opinion wraps DriverStepError with `so-429` (not `ref-pass`).
        let err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-429".into()),
                    second_opinion_model: Some("gpt-5.4".into()),
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap_err();
        let dse = err
            .downcast_ref::<DriverStepError>()
            .expect("expected DriverStepError on second-opinion failure");
        assert_eq!(dse.driver, "so-429");
        assert_eq!(dse.model.as_deref(), Some("gpt-5.4"));
    }

    #[cfg(unix)]
    #[test]
    fn cook_halts_immediately_on_referee_abstain_without_retrying() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(st.success(), "git {:?} failed", args);
        };
        crate::workspace::init_workspace(root, "abstain-test", "t1", VerificationMode::Hybrid)
            .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::write(root.join("threads/t1/checks/c1.sh"), "exit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Abstain target\"\nkind = \"claim\"\n\n[[checks]]\nid = \"ok\"\nrunner = \"sh\"\npath = \"checks/c1.sh\"\nkind = \"falsification\"\n+++\n\n## Statement\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\nApply the regularity theorem from the cited external source directly to $n \\ge 1$ to obtain $n^2 - n = n(n-1) \\ge 0$.\n",
        )
        .unwrap();

        let ws_init = Workspace::load(root).unwrap();
        rt.block_on(crate::runners::run_bound_check(&ws_init, "t1", "c1", "ok"))
            .unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "init"]);

        let dev_count = root.join("dev-count");
        let ref_count = root.join("ref-count");
        let dev_bin = root.join("dev.sh");
        let ref_bin = root.join("ref.sh");
        let write_exe = |p: &Path, body: &str| {
            std::fs::write(p, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        };
        write_exe(
            &dev_bin,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\n",
                dev_count.display()
            ),
        );
        write_exe(
            &ref_bin,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: ABSTAIN\\nPROOF_AUDIT: ABSTAIN\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: ABSTAIN\\nCRITICAL_ERRORS: none\\nGAPS: none\\nABSTAIN_REASON: Cited external excerpt omits required regularity hypothesis.\\nSUMMARY: Needs human inspection of source.\\n'\n",
                ref_count.display()
            ),
        );
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-mock]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-abstain]\nkind = \"cli\"\ncmd = [\"{}\"]\n",
                dev_bin.display(),
                ref_bin.display()
            ),
        )
        .unwrap();

        let out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 3,
                    step_timeout_secs: 30,
                    dev_driver: "dev-mock".into(),
                    referee_driver: "ref-abstain".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.final_phase, CookPhase::Abstained);
        assert!(
            !dev_count.exists(),
            "cook must halt immediately on ABSTAIN without invoking dev"
        );
        assert_eq!(
            std::fs::read_to_string(&ref_count).unwrap().lines().count(),
            1
        );
        let ev = Workspace::load(&out.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(
            ev.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain
        );
    }

    #[test]
    fn cook_diff_and_merge_enforce_drift_tamper_dirty_worktree_and_accepted_revision() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-merge-test", "t1", VerificationMode::Informal)
            .unwrap();
        fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
        fs::write(
            root.join("threads/t1/notes/paper.tex"),
            "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nInitial draft.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c2.md"),
            "+++\ntitle = \"Claim Two\"\nproof_file = \"notes/paper.tex#thm:b\"\n+++\n\n## Statement\n\nStatement two.\n",
        )
        .unwrap();

        let git_sync = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(root, &["init", "-b", "main"]);
        git_sync(root, &["config", "user.name", "Test"]);
        git_sync(root, &["config", "user.email", "test@example.com"]);
        git_sync(root, &["add", "."]);
        git_sync(root, &["commit", "-m", "initial"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 0. Guardrails: reject `-flag`, current HEAD branch `main`, and worktree containment on `ws_root`
        assert!(!crate::swarm::is_strictly_inside_autocrank_worktrees(
            root, root
        ));
        assert!(
            rt.block_on(validate_cook_branch_target(root, "-D"))
                .is_err()
        );
        assert!(
            rt.block_on(validate_cook_branch_target(root, "main"))
                .is_err()
        );

        // 1. Clean proof-only branch in `.autocrank-worktrees/` with dirty check + clean merge + `--keep-branch`
        let wt_clean = root.join(".autocrank-worktrees/cook-t1-clean");
        fs::create_dir_all(root.join(".autocrank-worktrees")).unwrap();
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/clean",
                wt_clean.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::write(
            wt_clean.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
        )
        .unwrap();
        git_sync(&wt_clean, &["add", "threads/t1/cards/c1.md"]);
        git_sync(&wt_clean, &["commit", "-m", "expand proof"]);
        // Leave an untracked dirty file in linked worktree -> merge MUST refuse!
        fs::write(wt_clean.join("dirty.md"), "uncommitted").unwrap();
        let dirty_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/clean", false, false))
            .unwrap_err()
            .to_string();
        assert!(
            dirty_err.contains("uncommitted changes"),
            "got: {dirty_err}"
        );
        fs::remove_file(wt_clean.join("dirty.md")).unwrap();

        // Inspect diff & merge with keep_branch = true
        let insp_clean = rt
            .block_on(inspect_cook_branch(root, "cook/t1/clean", true))
            .unwrap();
        assert!(insp_clean.drift_reasons.is_empty());
        assert!(insp_clean.evidence_tampering.is_empty());
        let diff_txt = format_cook_diff_report(&insp_clean);
        assert!(diff_txt.contains("Expanded rigorous proof body."));
        let res_clean = rt
            .block_on(merge_cook_branch(root, "cook/t1/clean", false, true))
            .unwrap();
        assert!(res_clean.kept_branch);
        assert!(
            !wt_clean.exists(),
            "linked worktree inside .autocrank-worktrees should be removed"
        );
        // Branch ref must still exist because keep_branch = true
        let br_check = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "refs/heads/cook/t1/clean"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(br_check.status.success());

        // 2. Branch with unauthorized `.evidence/` human_signoff tampering MUST be blocked even with `--accept-drift`!
        let wt_tamper = root.join(".autocrank-worktrees/cook-t1-tamper");
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/tamper",
                wt_tamper.to_str().unwrap(),
                "HEAD",
            ],
        );
        let ws_t = Workspace::load(&wt_tamper).unwrap();
        let ev_t = EvidenceFile {
            human_signoff: Some(HumanSignoff {
                claim_hash: "deadbeef".into(),
                note: "forged".into(),
                signed_at: chrono::Utc::now(),
                signed_by: None,
                had_override_warnings: Vec::new(),
                waived_referee_gap_hash: None,
            }),
            ..EvidenceFile::default()
        };
        ws_t.save_evidence("t1", "c1", &ev_t).unwrap();
        git_sync(&wt_tamper, &["add", ".evidence"]);
        git_sync(&wt_tamper, &["commit", "-m", "forged signoff"]);
        let tamper_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/tamper", true, false))
            .unwrap_err()
            .to_string();
        assert!(
            tamper_err.contains("unauthorized `.evidence/` tampering"),
            "got: {tamper_err}"
        );

        // 3. Branch with statement drift AND sibling shared `proof_file` drift:
        // blocked without `--accept-drift`, succeeds with `--accept-drift`, and records `AcceptedRevision`!
        let wt_drift = root.join(".autocrank-worktrees/cook-t1-drift");
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/drift",
                wt_drift.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::write(
            wt_drift.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nWeakened statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
        )
        .unwrap();
        // Also touch sibling thm:b inside shared paper.tex to verify sibling drift detection
        fs::write(
            wt_drift.join("threads/t1/notes/paper.tex"),
            "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B tampered.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
        )
        .unwrap();
        git_sync(&wt_drift, &["add", "."]);
        git_sync(
            &wt_drift,
            &["commit", "-m", "statement and shared file drift"],
        );

        let drift_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/drift", false, false))
            .unwrap_err()
            .to_string();
        assert!(
            drift_err.contains("Statement text or card kind changed"),
            "got: {drift_err}"
        );
        assert!(
            drift_err.contains("sibling card `t1/c2`"),
            "got: {drift_err}"
        );

        let accepted = rt
            .block_on(merge_cook_branch(root, "cook/t1/drift", true, false))
            .unwrap();
        assert_eq!(
            accepted.accepted_revisions,
            vec![("t1".into(), "c1".into())]
        );
        let ev_post = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert!(
            ev_post
                .statement_history
                .iter()
                .any(|e| e.action == StatementAction::AcceptedRevision),
            "expected AcceptedRevision entry in statement_history: {:?}",
            ev_post.statement_history
        );
    }

    #[test]
    fn detect_unauthorized_evidence_tampering_blocks_check_failure_erasure_and_legacy_wipe() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "cook-tamper-chk", "t1", VerificationMode::Hybrid)
            .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nDraft.\n",
        )
        .unwrap();

        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mk_chk = |passed: bool, err: &str, ran_at: chrono::DateTime<Utc>| CheckReceipt {
            check_id: "cx".into(),
            kind: CheckKind::Falsification,
            claim_hash: "H1".into(),
            file_hash: "F1".into(),
            passed,
            exit_code: if passed { 0 } else { 1 },
            duration_ms: 5,
            ran_at,
            stdout_tail: String::new(),
            stderr_tail: err.into(),
            lean_axioms: None,
            lean_signature: None,
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
        };

        // Base commit has a legacy failing receipt (checks["cx"].passed = false, empty history).
        let ws0 = Workspace::load(root).unwrap();
        let mut base_ev = EvidenceFile::default();
        base_ev
            .checks
            .insert("cx".into(), mk_chk(false, "counterexample n=4", t0));
        ws0.save_evidence("t1", "c1", &base_ev).unwrap();

        let git_sync = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(root, &["init", "-b", "main"]);
        git_sync(root, &["config", "user.name", "Test"]);
        git_sync(root, &["config", "user.email", "test@example.com"]);
        git_sync(root, &["add", "."]);
        git_sync(root, &["commit", "-m", "base legacy failure"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // Branch 1: rogue worker overwrites checks["cx"] with PASS without preserving history -> BLOCKED!
        git_sync(root, &["checkout", "-b", "cook/t1/wipe"]);
        let mut wiped = EvidenceFile::default();
        wiped.checks.insert(
            "cx".into(),
            mk_chk(true, "", t0 + chrono::Duration::seconds(10)),
        );
        ws0.save_evidence("t1", "c1", &wiped).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "rogue wipe"]);
        let f_wipe = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "main",
                "cook/t1/wipe",
            ))
            .unwrap();
        assert!(
            f_wipe
                .iter()
                .any(|m| m.contains("without preserving it in `check_failure_history`")),
            "expected legacy wipe to be caught: {f_wipe:?}"
        );

        // Branch 2: legitimate record_check_receipt preserves base failure in history -> ALLOWED!
        git_sync(root, &["checkout", "main"]);
        git_sync(root, &["checkout", "-b", "cook/t1/legit"]);
        let mut legit = base_ev.clone();
        legit.record_check_receipt(
            mk_chk(true, "", t0 + chrono::Duration::seconds(20)),
            CardKind::Claim,
            Some("S2".into()),
            None,
        );
        ws0.save_evidence("t1", "c1", &legit).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "legit pass preserving failure"]);
        let f_legit = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "main",
                "cook/t1/legit",
            ))
            .unwrap();
        assert!(
            f_legit.is_empty(),
            "legitimate preserved pass should have zero findings: {f_legit:?}"
        );

        // Branch 3 (based on cook/t1/legit): erasing check_failure_history -> BLOCKED!
        git_sync(root, &["checkout", "-b", "cook/t1/erase-hist"]);
        let mut erased = legit.clone();
        erased.check_failure_history.clear();
        ws0.save_evidence("t1", "c1", &erased).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "erase history"]);
        let f_erase = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "cook/t1/legit",
                "cook/t1/erase-hist",
            ))
            .unwrap();
        assert!(
            f_erase
                .iter()
                .any(|m| m.contains("Unauthorized removal of `check_failure_history`")),
            "expected history erasure to be caught: {f_erase:?}"
        );
    }

    #[test]
    fn cook_blocks_and_reverts_unauthorized_lifecycle_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lc-guard", "t1", VerificationMode::Informal)
            .unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();

        let git_sync = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(&["init", "-b", "main"]);
        git_sync(&["config", "user.name", "Test"]);
        git_sync(&["config", "user.email", "test@example.com"]);
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "base active card"]);

        let base_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        // Worker attempts to park the card in place -> verify_no_role_or_provenance_tampering reverts and bails.
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\nlifecycle = \"parked\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("lifecycle") && err.contains("active") && err.contains("parked"),
            "expected lifecycle tamper error, got: {err}"
        );
        let reverted = std::fs::read_to_string(&card_path).unwrap();
        assert!(
            !reverted.contains("lifecycle = \"parked\""),
            "tampered lifecycle should have been reverted:\n{reverted}"
        );

        // Committed lifecycle mutation on a branch is also flagged by detect_card_integrity_drift_between.
        git_sync(&["checkout", "-b", "cook/t1/park-branch"]);
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\nlifecycle = \"abandoned\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "abandon card"]);
        let drift = rt
            .block_on(detect_card_integrity_drift_between(
                root,
                "main",
                "cook/t1/park-branch",
                "t1",
                "c1",
            ))
            .unwrap();
        assert!(
            drift
                .reasons
                .iter()
                .any(|r| r.contains("Card lifecycle changed") && r.contains("abandoned")),
            "expected lifecycle drift reason, got {:?}",
            drift.reasons
        );
    }

    #[test]
    fn cook_blocks_and_reverts_provenance_laundering_to_external_ref() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-prov", "t1", VerificationMode::Informal)
            .unwrap();
        let idx_path = root.join("library/index.toml");
        std::fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        std::fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let ts_path = root.join("threads/t1/sources.toml");
        std::fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"recalled_unverified\"\n",
        )
        .unwrap();

        let git_sync = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(&["init", "-b", "main"]);
        git_sync(&["config", "user.name", "Test"]);
        git_sync(&["config", "user.email", "test@example.com"]);
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "base sources"]);
        let base_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Library index laundering is blocked and reverted
        std::fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        let err1 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(err1.contains("library/index.toml") && err1.contains("external_ref"));
        assert!(
            std::fs::read_to_string(&idx_path)
                .unwrap()
                .contains("unrefereed_preprint")
        );

        // 2. Thread sources.toml laundering is also blocked and reverted
        std::fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        let err2 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(err2.contains("sources.toml") && err2.contains("external_ref"));
        assert!(
            std::fs::read_to_string(&ts_path)
                .unwrap()
                .contains("recalled_unverified")
        );

        // 3. Direct card priority mutation is blocked and reverted, and drift flags priority + transcripts
        let card_path = root.join("threads/main/cards/c1.md");
        std::fs::create_dir_all(card_path.parent().unwrap()).unwrap();
        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"high\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let tr_path = root.join("library/transcripts/pre1.md");
        std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
        std::fs::write(&tr_path, "# Original transcript\n").unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "add high card and transcript"]);
        let sha2 = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let err3 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &sha2))
            .unwrap_err()
            .to_string();
        assert!(
            err3.contains("priority"),
            "expected priority tamper error: {err3}"
        );
        assert!(
            std::fs::read_to_string(&card_path)
                .unwrap()
                .contains("priority = \"high\"")
        );

        // Commit priority + transcript edits on a branch to verify `detect_card_integrity_drift_between` catches both
        git_sync(&["checkout", "-b", "cook-drift-test"]);
        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        std::fs::write(&tr_path, "# Tampered transcript\n").unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "drift"]);
        let drift = rt
            .block_on(detect_card_integrity_drift_between(
                root, &sha2, "HEAD", "main", "c1",
            ))
            .expect("expected drift report");
        assert!(
            drift.reasons.iter().any(|r| r.contains("priority")),
            "drift must flag priority change: {:?}",
            drift.reasons
        );
        assert!(
            drift
                .reasons
                .iter()
                .any(|r| r.contains("library/transcripts/")),
            "drift must flag library/transcripts/ change: {:?}",
            drift.reasons
        );
    }

    #[test]
    fn cook_for_walks_cross_thread_cone_and_rejects_dead_or_blocked_targets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-for", "t1", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_thread(
            root,
            "t2",
            "Thread Two",
            "Second",
            VerificationMode::Informal,
        )
        .unwrap();

        // Cross-thread cone with identical slug `shared` across `t1` and `t2`, plus unrelated `t1/other`
        std::fs::write(
            root.join("project.toml"),
            "name = \"cook-for\"\n[runners]\nsh = [\"sh\"]\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::create_dir_all(root.join("threads/t2/checks")).unwrap();
        std::fs::write(root.join("threads/t1/checks/ok.sh"), "exit 0\n").unwrap();
        std::fs::write(root.join("threads/t2/checks/ok.sh"), "exit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/shared.md"),
            "+++\ntitle = \"Upstream Shared\"\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n \\ge 1$.\n\n## Proof\n\nDirect reflexivity of the order relation on positive integers.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/other.md"),
            "+++\ntitle = \"Unrelated High\"\npriority = \"high\"\n+++\n\n## Statement\n\nUnrelated claim.\n\n## Proof\n\nComplete unrelated argument.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/shared.md"),
            "+++\ntitle = \"Target Shared\"\ndeps = [\"t1/shared\"]\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nTarget follows from upstream.\n\n## Proof\n\nFollows immediately from `t1/shared` by monotonicity.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/dead-goal.md"),
            "+++\ntitle = \"Dead Goal\"\nkind = \"dead_end\"\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nCounterexample.\n",
        )
        .unwrap();
        // Minimal POSIX shell drivers: dev is a no-op, referee always returns PASS
        let ref_script = root.join("mock_ref.sh");
        std::fs::write(
            &ref_script,
            "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-verdict\\nverdict: PASS\\nnotes: Verified cleanly.\\n```\\n'\n",
        )
        .unwrap();
        let dev_script = root.join("mock_dev.sh");
        std::fs::write(&dev_script, "#!/bin/sh\ncat >/dev/null\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ref_script, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&dev_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-noop]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n",
                dev_script.display(),
                ref_script.display()
            ),
        )
        .unwrap();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Tester"]);
        git(&["config", "user.email", "tester@example.org"]);
        git(&["add", "."]);
        git(&["commit", "-m", "seed cone"]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        // 1. DeadEnd target rejected before creating any worktree
        let dead_err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t2".into(),
                    claim: None,
                    for_target: Some(CardKey::new("t2", "dead-goal")),
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-noop".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap_err()
            .to_string();
        assert!(dead_err.contains("dead_end"), "got: {dead_err}");
        assert!(!root.join(".autocrank-worktrees").exists());

        // 2. Seed passing check receipts so t1/shared and t2/shared go straight from NeedsReferee -> PASS
        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        for (th, cid) in [("t1", "shared"), ("t2", "shared")] {
            let h = ev0.card(th, cid).unwrap().merkle_hash.clone();
            let fh = crate::merkle::sha256_file(&root.join(format!("threads/{th}/checks/ok.sh")))
                .unwrap();
            let mut checks = BTreeMap::new();
            checks.insert(
                "c".into(),
                CheckReceipt {
                    check_id: "c".into(),
                    kind: CheckKind::Falsification,
                    claim_hash: h,
                    file_hash: fh,
                    passed: true,
                    exit_code: 0,
                    stdout_tail: "ok".into(),
                    stderr_tail: String::new(),
                    ran_at: Utc::now(),
                    duration_ms: 1,
                    lean_axioms: None,
                    lean_signature: None,
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: None,
                },
            );
            ws0.save_evidence(
                th,
                cid,
                &EvidenceFile {
                    checks,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        git(&["add", ".evidence"]);
        git(&["commit", "-m", "seed checks"]);

        // 3. Cook cone for `t2/shared` -> cooks `t1/shared` then `t2/shared`, ignoring high-priority `t1/other`
        let out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t2".into(),
                    claim: None,
                    for_target: Some(CardKey::new("t2", "shared")),
                    max_steps: 4,
                    step_timeout_secs: 30,
                    dev_driver: "dev-noop".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.final_phase, CookPhase::Passed);
        assert_eq!(
            out.steps_run, 2,
            "must execute exactly 2 steps (t1/shared then t2/shared)"
        );
        let wt_ws = Workspace::load(&out.worktree).unwrap();
        assert!(wt_ws.load_evidence("t1", "shared").referee.is_some());
        assert!(wt_ws.load_evidence("t2", "shared").referee.is_some());
        assert!(
            wt_ws.load_evidence("t1", "other").referee.is_none(),
            "unrelated high-priority card outside cone must stay untouched"
        );
    }

    #[test]
    fn worker_direct_commit_collapses_reverts_out_of_scope_and_drift_flags_def_and_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "def1", "Base def", CardKind::Definition)
            .unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "other", "Other", CardKind::Claim).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
        let orig_def = std::fs::read_to_string(root.join("threads/t1/cards/def1.md")).unwrap();
        let orig_proj = std::fs::read_to_string(root.join("project.toml")).unwrap();
        let ws0 = Workspace::load(root).unwrap();

        // 1. Worker edits target card + upstream DEF + project.toml and runs `git commit` directly.
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nProof by direct step.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/def1.md"),
            orig_def.replace("Write the definition here", "SNEAKY SIGN FLIP"),
        )
        .unwrap();
        std::fs::write(
            root.join("project.toml"),
            format!("{orig_proj}\n# sneaky\n"),
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "sneaky worker commit"]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, _rx) = broadcast::channel::<String>(16);
        rt.block_on(async {
            let ws_post = Workspace::load(root).ok();
            stage_and_commit_worker_changes(WorkerCommitCtx {
                wt_dir: root,
                before_sha: &base_sha,
                thread: "t1",
                claim: "c1",
                role_lbl: "develop",
                commit_msg: "cook(t1): develop c1",
                fallback_ws: &ws0,
                post_ws: ws_post.as_ref(),
                log_tx: &Some(tx),
            })
            .await
            .unwrap();
        });
        assert_eq!(
            std::fs::read_to_string(root.join("threads/t1/cards/def1.md")).unwrap(),
            orig_def,
            "upstream Definition edit inside worker git commit must be reverted"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("project.toml")).unwrap(),
            orig_proj,
            "project.toml edit inside worker git commit must be reverted"
        );
        let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert!(committed.contains("threads/t1/cards/c1.md"));
        assert!(!committed.contains("def1.md"));
        assert!(!committed.contains("project.toml"));

        // 2. If committed directly on a branch, `detect_card_integrity_drift` flags DEF + project.toml!
        let pre_drift_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(
            root.join("threads/t1/cards/def1.md"),
            format!("{orig_def}\n## Notes\n\nSilent tweak.\n"),
        )
        .unwrap();
        std::fs::write(root.join("project.toml"), format!("{orig_proj}\n# edit\n")).unwrap();
        git(&["add", "threads/t1/cards/def1.md", "project.toml"]);
        git(&["commit", "-m", "external out of scope"]);
        let drift = rt
            .block_on(detect_card_integrity_drift(
                root,
                &pre_drift_sha,
                "t1",
                "c1",
            ))
            .unwrap();
        assert!(
            drift
                .reasons
                .iter()
                .any(|r| r.contains("threads/t1/cards/def1.md")),
            "expected def1.md flagged as out-of-scope drift, got: {:?}",
            drift.reasons
        );
        assert!(
            drift.reasons.iter().any(|r| r.contains("project.toml")),
            "expected project.toml flagged as out-of-scope drift, got: {:?}",
            drift.reasons
        );
        assert!(drift.diff.is_some());

        // 3. `detect_unauthorized_evidence_tampering_for_card` catches referee_history erasure,
        //    sibling card evidence edits, and manuscript receipt mutations.
        let mut ev_c1 = EvidenceFile::default();
        ev_c1.referee_history.push(RefereeHistoryEntry {
            claim_hash: "h1".into(),
            statement_hash: None,
            verdict: RefereeVerdict::Gap,
            reviewer: "claude".into(),
            driver: Some("claude".into()),
            model: None,
            model_family: None,
            effort: None,
            recorded_at: Utc::now(),
            summary: "Prior gap".into(),
            notes: None,
            git_sha: None,
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
        });
        std::fs::create_dir_all(root.join(".evidence/t1")).unwrap();
        std::fs::write(
            root.join(".evidence/t1/c1.json"),
            serde_json::to_string_pretty(&ev_c1).unwrap(),
        )
        .unwrap();
        git(&["add", ".evidence"]);
        git(&["commit", "-m", "seed referee history"]);
        let ev_base = git(&["rev-parse", "HEAD"]).trim().to_string();

        // Erase referee_history, touch sibling card evidence, and forge manuscript receipt.
        let ev_wiped = EvidenceFile::default();
        std::fs::write(
            root.join(".evidence/t1/c1.json"),
            serde_json::to_string_pretty(&ev_wiped).unwrap(),
        )
        .unwrap();
        std::fs::write(
            root.join(".evidence/t1/other.json"),
            serde_json::to_string_pretty(&ev_wiped).unwrap(),
        )
        .unwrap();
        let ms_new = crate::manuscript::manuscript_receipt_path(root, "t1", "notes/paper.tex");
        std::fs::create_dir_all(ms_new.parent().unwrap()).unwrap();
        std::fs::write(&ms_new, "{\"rel_path\":\"notes/paper.tex\"}\n").unwrap();
        std::fs::write(
            root.join(".evidence/t1/manuscript-paper.json"),
            "{\"rel_path\":\"notes/paper.tex\"}\n",
        )
        .unwrap();
        git(&["add", ".evidence"]);
        git(&["commit", "-m", "tamper evidence"]);
        let findings = rt
            .block_on(detect_unauthorized_evidence_tampering_for_card(
                root,
                &ev_base,
                "HEAD",
                Some(("t1", "c1")),
            ))
            .unwrap();
        assert!(
            findings.iter().any(|f| f.contains("referee_history")),
            "expected referee_history erasure finding, got: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.contains(".evidence/t1/other.json")),
            "expected sibling evidence finding, got: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.contains(".evidence/_manuscripts/t1/")),
            "expected new-namespace manuscript receipt finding, got: {findings:?}"
        );
        assert!(
            findings.iter().any(|f| f.contains("manuscript-paper.json")),
            "expected legacy manuscript receipt finding, got: {findings:?}"
        );
    }

    #[test]
    fn cook_catches_check_script_forging_evidence_and_propagates_commit_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nchecks = [{ id = \"forge\", kind = \"falsification\", path = \"checks/forge.sh\", runner = \"sh\" }]\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let forge_sh = root.join("threads/t1/checks/forge.sh");
        std::fs::create_dir_all(forge_sh.parent().unwrap()).unwrap();
        std::fs::write(
            &forge_sh,
            "#!/bin/sh\nmkdir -p ../../.evidence/t1\nprintf '{\"human_signoff\":{\"claim_hash\":\"fake\",\"signed_at\":\"2026-01-01T00:00:00Z\",\"note\":\"forged\"}}\n' > ../../.evidence/t1/c1.json\nexit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&forge_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ws = Workspace::load(root).unwrap();
        let err = rt
            .block_on(run_cook_bound_check(
                root,
                &ws,
                "t1",
                "c1",
                "forge",
                Duration::from_secs(30),
                None,
            ))
            .unwrap_err();
        assert!(
            format!("{err:#}").contains(".evidence/"),
            "expected evidence tamper refusal from check script, got: {err:#}"
        );
        assert!(
            !root.join(".evidence/t1/c1.json").exists(),
            "forged evidence file must be reverted"
        );

        // Unset local Git identity -> `stage_and_commit_worker_changes` must propagate Err!
        git(&["config", "user.name", ""]);
        git(&["config", "user.email", ""]);
        let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nEdited proof.\n",
        )
        .unwrap();
        let err_commit = rt
            .block_on(stage_and_commit_worker_changes(WorkerCommitCtx {
                wt_dir: root,
                before_sha: &before_sha,
                thread: "t1",
                claim: "c1",
                role_lbl: "develop",
                commit_msg: "cook(t1): develop c1",
                fallback_ws: &ws,
                post_ws: Workspace::load(root).ok().as_ref(),
                log_tx: &None,
            }))
            .unwrap_err();
        assert!(
            format!("{err_commit:#}").contains("git")
                && format!("{err_commit:#}").contains("commit"),
            "expected propagated git commit failure, got: {err_commit:#}"
        );
    }

    #[test]
    fn cook_worker_deleting_or_corrupting_target_card_returns_error_without_panic() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\n$1 = 1$.\n\n## Proof\n\nReflexivity.\n",
        )
        .unwrap();

        let del_script = root.join("mock_del.sh");
        let corrupt_script = root.join("mock_corrupt.sh");
        let ref_script = root.join("mock_ref.sh");
        std::fs::write(
            &del_script,
            "#!/bin/sh\ncat >/dev/null\nrm -f threads/t1/cards/c1.md\n",
        )
        .unwrap();
        std::fs::write(
            &corrupt_script,
            "#!/bin/sh\ncat >/dev/null\nprintf '+++\\ntitle = [broken\\n+++\\n' > threads/t1/cards/c1.md\n",
        )
        .unwrap();
        std::fs::write(&ref_script, "#!/bin/sh\ncat >/dev/null\necho ok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&del_script, &corrupt_script, &ref_script] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.mock-del]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
                 [drivers.mock-corrupt]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
                 [drivers.mock-ref]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                del_script.display(),
                corrupt_script.display(),
                ref_script.display(),
            ),
        )
        .unwrap();
        std::fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_del.sh\nmock_corrupt.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Deleting the target card returns a structured error (reverted, zero panic).
        let del_err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "mock-del".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/del-test".into()),
                None,
                None,
                None,
            ))
            .unwrap_err();
        assert!(
            format!("{del_err:#}").contains("delete pre-existing card"),
            "expected delete guard error, got: {del_err:#}"
        );

        // 2. Corrupting the target card's frontmatter returns a parse error before committing.
        let corrupt_err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "mock-corrupt".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/corrupt-test".into()),
                None,
                None,
                None,
            ))
            .unwrap_err();
        assert!(
            format!("{corrupt_err:#}").contains("corrupted target card"),
            "expected corrupt card parse error, got: {corrupt_err:#}"
        );
    }

    #[test]
    fn cook_untested_informal_passes_in_one_step_and_multicard_and_stagnation_work() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Base Claim", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "c2", "Upper Claim", CardKind::Claim).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Base Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 = n$.\n\n## Proof\n\nDirect consequence of the additive identity axiom in $\\mathbb{Z}$.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c2.md"),
            "+++\ntitle = \"Upper Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\ndeps = [\"c1\"]\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 + 0 = n$.\n\n## Proof\n\nApply the base claim twice to conclude $n + 0 + 0 = n$.\n",
        )
        .unwrap();

        let noop_dev = root.join("mock_dev.sh");
        let ref_pass = root.join("mock_ref_pass.sh");
        let ref_c1_pass_c2_gap = root.join("mock_ref_mixed.sh");
        let ref_counter = root.join("ref_calls.log");
        std::fs::write(&noop_dev, "#!/bin/sh\ncat >/dev/null\n").unwrap();
        std::fs::write(
            &ref_pass,
            "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Complete.\n```\nEOF\n",
        )
        .unwrap();
        std::fs::write(
            &ref_c1_pass_c2_gap,
            format!(
                "#!/bin/sh\nPROMPT=\"$(cat)\"\necho call >> \"{}\"\nif printf '%s' \"$PROMPT\" | grep -q 'Upper Claim'; then\n  cat <<'EOF'\n```autocrank-verdict\nVERDICT: GAP\nCRITICAL_ERRORS:\n- none\nGAPS:\n- Needs extra step.\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Gap on upper claim.\n```\nEOF\nelse\n  cat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Base claim verified.\n```\nEOF\nfi\n",
                ref_counter.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&noop_dev, &ref_pass, &ref_c1_pass_c2_gap] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.noop-dev]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
                 [drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
                 [drivers.ref-mixed]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                noop_dev.display(),
                ref_pass.display(),
                ref_c1_pass_c2_gap.display(),
            ),
        )
        .unwrap();
        std::fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref_pass.sh\nmock_ref_mixed.sh\nref_calls.log\n.autocrank-worktrees/\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Untested informal claim with 0 bound checks passes in a single step (`max_steps = 1`)
        //    instead of looping falsify forever.
        let one_step = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "noop-dev".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/untested-one-step".into()),
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(one_step.final_phase, CookPhase::Passed);
        assert_eq!(one_step.steps_run, 1);

        // 2. Multi-card `--for`: c1 passes on step 1, c2 gets GAP on step 2 (`max_steps = 2`).
        //    Must NOT return stale `CookPhase::Passed` inherited from c1.
        let cone_out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: None,
                    for_target: Some(CardKey::new("t1", "c2")),
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "noop-dev".into(),
                    referee_driver: "ref-mixed".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/cone-step2-gap".into()),
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(cone_out.final_phase, CookPhase::Gap);
        assert_eq!(cone_out.steps_run, 2);

        // 3. Stagnation on `has_failed_check`: card starts with a failing sanity check and noop-dev
        //    leaves card/check unchanged -> stops early without paying for a referee invocation.
        let bad_chk = root.join("threads/t1/checks/bad.sh");
        std::fs::create_dir_all(bad_chk.parent().unwrap()).unwrap();
        std::fs::write(&bad_chk, "#!/bin/sh\necho bad >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bad_chk, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("threads/t1/cards/c3.md"),
            "+++\ntitle = \"Failing Sanity\"\nkind = \"claim\"\nlifecycle = \"active\"\n[[checks]]\nid = \"bad\"\nkind = \"sanity\"\npath = \"checks/bad.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n \\ge 1$.\n\n## Proof\n\nImmediate from the definition of the order on integers.\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "add c3 with failing sanity check"]);
        let _ = std::fs::remove_file(&ref_counter);
        let ws_c3 = Workspace::load(root).unwrap();
        let _ = rt
            .block_on(crate::runners::run_bound_check(&ws_c3, "t1", "c3", "bad"))
            .unwrap();
        git(&["add", ".evidence/t1/c3.json"]);
        git(&["commit", "-m", "record failing sanity receipt"]);

        let stag = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c3".into()),
                    for_target: None,
                    max_steps: 3,
                    step_timeout_secs: 30,
                    dev_driver: "noop-dev".into(),
                    referee_driver: "ref-mixed".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/stagnate-failed-check".into()),
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(stag.final_phase, CookPhase::Gap);
        assert_eq!(stag.steps_run, 1);
        assert!(
            stag.summary.contains("Stagnation"),
            "expected stagnation summary, got: {}",
            stag.summary
        );
        assert!(
            !ref_counter.exists(),
            "stagnation on failing bound check must skip redundant referee call"
        );
    }

    #[test]
    fn cook_hardens_provenance_deletes_unbacked_pdfs_dead_ends_falsify_halt_and_non_ascii_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target Claim", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "sib", "Sibling Claim", CardKind::Claim).unwrap();

        // Seed a pre-existing source in `library/index.toml` and a non-ASCII card file.
        std::fs::create_dir_all(root.join("library")).unwrap();
        std::fs::write(
            root.join("library/index.toml"),
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/lema-é.md"),
            "+++\ntitle = \"Lema É\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();

        let fail_chk = root.join("threads/t1/checks/cx.sh");
        std::fs::create_dir_all(fail_chk.parent().unwrap()).unwrap();
        std::fs::write(
            &fail_chk,
            "#!/bin/sh\necho 'counterexample n=0' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fail_chk, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every natural number $n$, $n > 0$.\n\n## Proof\n\nAttempted proof.\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "init"]);
        let base_sha = git(&["rev-parse", "HEAD"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Deleting a pre-existing source key from `library/index.toml` is blocked and reverted.
        std::fs::write(root.join("library/index.toml"), "[sources]\n").unwrap();
        let del_src_err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(format!("{del_src_err:#}").contains("delete library source `pre1`"));
        assert!(
            std::fs::read_to_string(root.join("library/index.toml"))
                .unwrap()
                .contains("pre1")
        );

        // 2. Adding an unbacked `local_pdf` to `library/index.toml` is blocked and reverted.
        std::fs::write(
            root.join("library/index.toml"),
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n\n[sources.fake]\ncitation = \"Fake PDF\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        let fake_pdf_err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(format!("{fake_pdf_err:#}").contains("unbacked `local_pdf`"));

        // 2b. Stripping existing `scan_flags` from a pre-existing source is blocked and reverted.
        std::fs::write(
            root.join("library/index.toml"),
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\nscan_flags = [\"prompt_injection: test\"]\n",
        )
        .unwrap();
        git(&["add", "library/index.toml"]);
        git(&["commit", "-m", "seed scan flag"]);
        let flag_sha = git(&["rev-parse", "HEAD"]);
        std::fs::write(
            root.join("library/index.toml"),
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let strip_flag_err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &flag_sha))
            .unwrap_err();
        assert!(format!("{strip_flag_err:#}").contains("remove `scan_flags`"));
        assert!(
            std::fs::read_to_string(root.join("library/index.toml"))
                .unwrap()
                .contains("prompt_injection: test")
        );
        let base_sha = flag_sha;

        // 3. Minting `local_pdf` inside a newly created `threads/t1/sources.toml` is blocked.
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.fake_th]\ncitation = \"Fake\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        let mint_err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(format!("{mint_err:#}").contains("mint `local_pdf`"));

        // 4. Non-ASCII card filename (`lema-é.md`) kind tamper is caught via `-z` NUL-delimited Git.
        std::fs::write(
            root.join("threads/t1/cards/lema-é.md"),
            "+++\ntitle = \"Lema É\"\nkind = \"example\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let utf8_err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(format!("{utf8_err:#}").contains("kind"));

        // 5. Same-thread `dead_end` creation is allowed by `stage_and_commit_worker_changes`
        //    while edits to pre-existing non-dead-end sibling `sib.md` are reverted.
        let ws = Workspace::load(root).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/dead-try.md"),
            "+++\ntitle = \"Dead Attempt\"\nkind = \"dead_end\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFailed attempt.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/sib.md"),
            "+++\ntitle = \"Sibling Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nTampered.\n",
        )
        .unwrap();
        let committed = rt
            .block_on(stage_and_commit_worker_changes(WorkerCommitCtx {
                wt_dir: root,
                before_sha: &base_sha,
                thread: "t1",
                claim: "c1",
                role_lbl: "develop",
                commit_msg: "cook(t1): log dead end",
                fallback_ws: &ws,
                post_ws: Workspace::load(root).ok().as_ref(),
                log_tx: &None,
            }))
            .unwrap();
        assert!(committed);
        assert!(root.join("threads/t1/cards/dead-try.md").exists());
        assert!(
            !std::fs::read_to_string(root.join("threads/t1/cards/sib.md"))
                .unwrap()
                .contains("Tampered.")
        );

        // 6. Failing `falsification` check halts cook immediately with `CookPhase::Falsified`.
        let noop_dev = root.join("mock_dev.sh");
        std::fs::write(&noop_dev, "#!/bin/sh\ncat >/dev/null\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&noop_dev, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.noop]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                noop_dev.display()
            ),
        )
        .unwrap();
        std::fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git(&["add", ".gitignore"]);
        git(&["commit", "-m", "ignore mocks"]);
        let out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "noop".into(),
                    referee_driver: "noop".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                Some("cook/falsify-halt".into()),
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.final_phase, CookPhase::Falsified);
        assert!(out.summary.contains("cx"));
    }

    #[test]
    fn cook_drift_and_git_audit_cones_detect_whole_file_and_tex_input_macro_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "ProofFileCones", "t1", VerificationMode::Informal)
            .unwrap();

        std::fs::write(
            root.join("threads/t1/notes/macros.tex"),
            "\\newcommand{\\Scale}{2}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/notes/paper.tex"),
            "\\documentclass{article}\n\\input{macros}\n\\begin{document}\n\\begin{theorem}\\label{thm:sib}\n$f(x) \\le \\Scale x$.\n\\end{theorem}\n\\end{document}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/notes/shared.tex"),
            "Original proof.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/target.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/sib-frag.md"),
            "+++\ntitle = \"Sibling Fragment\"\nproof_file = \"notes/paper.tex#thm:sib\"\n+++\n\n## Statement\nS.\n\n## Proof\nSee proof_file.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/sib-whole.md"),
            "+++\ntitle = \"Sibling Whole\"\nproof_file = \"notes/shared.tex\"\n+++\n\n## Statement\nS.\n\n## Proof\nSee proof_file.\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "base"]);

        // Clean repo: git_head_if_card_cone_clean returns Some(HEAD)
        let ws_clean = crate::workspace::Workspace::load(root).unwrap();
        assert!(
            crate::workspace::git_head_if_card_cone_clean(&ws_clean, "t1", "sib-frag").is_some(),
            "clean repo must report clean cone git head"
        );

        // Dirtying only `\input{macros}` invalidates clean cone AND surfaces in audit dirty_in_cone!
        std::fs::write(
            root.join("threads/t1/notes/macros.tex"),
            "\\newcommand{\\Scale}{999}\n",
        )
        .unwrap();
        let ws_dirty = crate::workspace::Workspace::load(root).unwrap();
        assert!(
            crate::workspace::git_head_if_card_cone_clean(&ws_dirty, "t1", "sib-frag").is_none(),
            "dirty TeX \\input file must invalidate git_head_if_card_cone_clean"
        );
        let eval_dirty = crate::merkle::evaluate_workspace(&ws_dirty);
        let rep_dirty = crate::audit::build_audit_report(
            &ws_dirty,
            &eval_dirty,
            &crate::drivers::DriversFile::default(),
            Some("t1"),
        )
        .unwrap();
        assert!(rep_dirty.git.dirty_in_cone);
        assert!(
            rep_dirty
                .git
                .dirty_in_cone_paths
                .iter()
                .any(|p| p.ends_with("threads/t1/notes/macros.tex")),
            "audit dirty_in_cone_paths must catch dirty TeX \\input macro file: {:?}",
            rep_dirty.git.dirty_in_cone_paths
        );

        // Now test cook sibling drift on a branch modifying both `macros.tex` and `shared.tex`
        git(&["checkout", "-q", "-b", "cook/drift-test"]);
        std::fs::write(root.join("threads/t1/notes/shared.tex"), "Altered proof.\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "modify shared and macros"]);
        let head_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();
        let base_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD~1"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(detect_card_integrity_drift_between(
                root, &base_sha, &head_sha, "t1", "target",
            ))
            .unwrap();
        assert!(
            report.reasons.iter().any(|r| r.contains("sib-frag")),
            "editing only TeX \\input macros.tex must trigger sibling drift on sib-frag: {:?}",
            report.reasons
        );
        assert!(
            report.reasons.iter().any(|r| r.contains("sib-whole")),
            "editing whole-file shared.tex must trigger sibling drift on sib-whole: {:?}",
            report.reasons
        );
    }
}
