use crate::drivers::{
    DriverConfig, DriverRole, InvokeOptions, PromptRole, compose_prompt,
    invoke_driver_with_options, invoke_referee_with_retry, load_drivers,
};
use crate::merkle::{compute_next_frontier, current_check_file_hashes, evaluate_workspace};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::runners::run_bound_check;
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::time::{Duration, timeout};

#[derive(Debug, Clone)]
pub struct CookOptions {
    pub thread: String,
    pub claim: Option<String>,
    pub max_steps: usize,
    pub step_timeout_secs: u64,
    pub dev_driver: String,
    pub referee_driver: String,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: EffortLevel,
    pub referee_effort: EffortLevel,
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

/// Ensure an unattended agent subprocess never modified `.evidence/` (either uncommitted OR via git commit).
async fn verify_no_evidence_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
    let uncommitted = run_git(worktree, &["status", "--porcelain", "--", ".evidence"]).await?;
    let committed = run_git(
        worktree,
        &["diff", "--name-only", before_sha, "--", ".evidence"],
    )
    .await?;
    if !uncommitted.is_empty() || !committed.is_empty() {
        let _ = run_git(worktree, &["checkout", before_sha, "--", ".evidence"]).await;
        bail!(
            "agent attempted to modify CLI-owned `.evidence/` directory (reverted and halted):\nuncommitted:\n{uncommitted}\ncommitted:\n{committed}"
        );
    }
    Ok(())
}

/// Run a bounded unattended research loop on an isolated git worktree/branch.
/// Every `develop` step is strictly followed by deterministic checks + fresh-context `referee`.
pub async fn run_cook(
    ws_root: &Path,
    opts: CookOptions,
    log_tx: Option<broadcast::Sender<String>>,
) -> Result<String> {
    if opts.max_steps == 0 || opts.max_steps > 20 {
        bail!("max_steps must be between 1 and 20");
    }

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
    let ref_drv = drivers
        .drivers
        .get(&opts.referee_driver)
        .ok_or_else(|| anyhow!("unknown referee driver `{}`", opts.referee_driver))?
        .clone();

    // Verify git repo exists with at least one commit.
    run_git(ws_root, &["rev-parse", "--verify", "HEAD"]).await.context(
        "autocrank cook requires a git repository with at least one commit (run `git init && git add -A && git commit -m init`)",
    )?;

    let ts = format!(
        "{}-{}",
        Utc::now().format("%Y%m%d-%H%M%S-%3f"),
        std::process::id()
    );
    let branch = format!("cook/{}/{}", opts.thread, ts);
    let wt_base = ws_root.join(".autocrank-worktrees");
    tokio::fs::create_dir_all(&wt_base).await?;
    let wt_dir: PathBuf = wt_base.join(format!("{}-{}", opts.thread, ts));

    let wt_dir_str = wt_dir
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", wt_dir.display()))?;
    run_git(
        ws_root,
        &["worktree", "add", "-b", &branch, wt_dir_str, "HEAD"],
    )
    .await?;

    emit(
        &log_tx,
        format!(
            "[cook] created isolated worktree {} on branch `{branch}`",
            wt_dir.display()
        ),
    );
    emit(
        &log_tx,
        format!(
            "[cook] thread={} claim={} max_steps={} dev={} referee={}",
            opts.thread,
            opts.claim.as_deref().unwrap_or("(auto)"),
            opts.max_steps,
            opts.dev_driver,
            opts.referee_driver
        ),
    );

    let step_dur = Duration::from_secs(opts.step_timeout_secs.max(30));
    let mut last_stagnation_key: Option<(String, String, String)> = None;

    for step in 1..=opts.max_steps {
        let ws = Workspace::load(&wt_dir)?;
        let thread = ws
            .threads
            .get(&opts.thread)
            .ok_or_else(|| anyhow!("thread `{}` not found", opts.thread))?;
        let ws_eval = evaluate_workspace(&ws);
        let eval = &ws_eval.threads[&opts.thread];

        let target_claim = match &opts.claim {
            Some(c) => {
                if !thread.claims.contains_key(c) {
                    bail!("card `{}/{}` not found", opts.thread, c);
                }
                c.clone()
            }
            None => {
                let frontier = compute_next_frontier(&ws, &ws_eval, Some(&opts.thread));
                let picked = frontier
                    .into_iter()
                    .find(|f| f.kind == CardKind::Claim && f.state != EpistemicState::Cycle)
                    .map(|f| f.card);
                match picked {
                    Some(id) => id,
                    None => {
                        emit(
                            &log_tx,
                            format!(
                                "[cook] step {step}: no unblocked active claims need attention; stopping cleanly."
                            ),
                        );
                        break;
                    }
                }
            }
        };

        let cur_state = eval.states[&target_claim].state;
        emit(
            &log_tx,
            format!(
                "[cook] step {step}/{}: target `{}/{}` (state={:?}, hash={})",
                opts.max_steps,
                opts.thread,
                target_claim,
                cur_state,
                eval.states[&target_claim].short_hash
            ),
        );

        // 1. If untested, run falsification-first step!
        if cur_state == EpistemicState::Untested {
            emit(
                &log_tx,
                format!("[cook] invoking falsify ({}) ...", opts.dev_driver),
            );
            let before_sha = run_git(&wt_dir, &["rev-parse", "HEAD"]).await?;
            let prompt =
                compose_prompt(&ws, &opts.thread, Some(&target_claim), PromptRole::Falsify)?;
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: opts.dev_model.clone(),
                effort: Some(opts.dev_effort),
                no_session_persistence: false,
            };
            let inv = timeout(
                step_dur,
                invoke_driver_with_options(&dev_drv, &prompt, &wt_dir, &dev_opts),
            )
            .await
            .context("falsify step timed out")??;
            for w in &inv.warnings {
                emit(&log_tx, format!("[warn] {w}"));
            }
            verify_no_evidence_tampering(&wt_dir, &before_sha).await?;
            let _ = run_git(&wt_dir, &["add", "-A"]).await;
            let _ = run_git(
                &wt_dir,
                &[
                    "commit",
                    "-m",
                    &format!("cook({}): falsify {target_claim}", opts.thread),
                ],
            )
            .await;

            // Execute any falsification checks immediately
            let ws_after = Workspace::load(&wt_dir)?;
            let checks = ws_after.threads[&opts.thread].claims[&target_claim]
                .frontmatter
                .checks
                .clone();
            for ch in checks {
                emit(
                    &log_tx,
                    format!(
                        "[cook] running bound check `{}` ({}) ...",
                        ch.id,
                        ch.kind.label()
                    ),
                );
                let rec = run_bound_check(&ws_after, &opts.thread, &target_claim, &ch.id).await?;
                emit(
                    &log_tx,
                    format!(
                        "[cook] check `{}` passed={} (exit {})",
                        ch.id, rec.passed, rec.exit_code
                    ),
                );
                if ch.kind == CheckKind::Falsification && !rec.passed {
                    let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                    let _ = run_git(
                        &wt_dir,
                        &[
                            "commit",
                            "-m",
                            &format!("evidence({}): falsified {target_claim}", opts.thread),
                        ],
                    )
                    .await;
                    emit(
                        &log_tx,
                        format!(
                            "[cook] HALT: falsification check `{}` found a counterexample on `{target_claim}`! Review branch `{branch}`.",
                            ch.id
                        ),
                    );
                    return Ok(branch);
                }
            }
            let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
            let _ = run_git(
                &wt_dir,
                &[
                    "commit",
                    "-m",
                    &format!("evidence({}): falsify checks {target_claim}", opts.thread),
                ],
            )
            .await;
            continue;
        }

        // 2. Develop step (if RefereeGap or Stale)
        let before_develop_hash = eval.states[&target_claim].merkle_hash.clone();
        if matches!(
            cur_state,
            EpistemicState::RefereeGap | EpistemicState::Stale
        ) {
            emit(
                &log_tx,
                format!("[cook] invoking develop ({}) ...", opts.dev_driver),
            );
            let before_sha = run_git(&wt_dir, &["rev-parse", "HEAD"]).await?;
            let prompt =
                compose_prompt(&ws, &opts.thread, Some(&target_claim), PromptRole::Develop)?;
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: opts.dev_model.clone(),
                effort: Some(opts.dev_effort),
                no_session_persistence: false,
            };
            let inv = timeout(
                step_dur,
                invoke_driver_with_options(&dev_drv, &prompt, &wt_dir, &dev_opts),
            )
            .await
            .context("develop step timed out")??;
            for w in &inv.warnings {
                emit(&log_tx, format!("[warn] {w}"));
            }
            verify_no_evidence_tampering(&wt_dir, &before_sha).await?;
            let _ = run_git(&wt_dir, &["add", "-A"]).await;
            let _ = run_git(
                &wt_dir,
                &[
                    "commit",
                    "-m",
                    &format!("cook({}): develop {target_claim}", opts.thread),
                ],
            )
            .await;

            // If a RefereeGap develop step left the claim's Merkle hash completely unchanged,
            // stop early instead of paying for a redundant referee pass on identical bytes.
            if cur_state == EpistemicState::RefereeGap {
                let ws_post = Workspace::load(&wt_dir)?;
                let post_eval = evaluate_workspace(&ws_post);
                let after_hash = &post_eval.threads[&opts.thread].states[&target_claim].merkle_hash;
                if *after_hash == before_develop_hash {
                    emit(
                        &log_tx,
                        format!(
                            "[cook] stagnation detected: develop step left `{target_claim}` hash unchanged ({}); skipping redundant referee call and stopping early.",
                            &after_hash[..7.min(after_hash.len())]
                        ),
                    );
                    break;
                }
            }
        }

        // 3. Deterministic gate: re-run all bound checks on current Merkle hash
        let ws_gate = Workspace::load(&wt_dir)?;
        let checks = ws_gate.threads[&opts.thread].claims[&target_claim]
            .frontmatter
            .checks
            .clone();
        for ch in checks {
            emit(
                &log_tx,
                format!("[cook] gate check `{}` ({}) ...", ch.id, ch.kind.label()),
            );
            let rec = run_bound_check(&ws_gate, &opts.thread, &target_claim, &ch.id).await?;
            emit(
                &log_tx,
                format!(
                    "[cook] check `{}` passed={} (exit {})",
                    ch.id, rec.passed, rec.exit_code
                ),
            );
            if ch.kind == CheckKind::Falsification && !rec.passed {
                emit(
                    &log_tx,
                    format!("[cook] HALT: falsification failed after develop on `{target_claim}`."),
                );
                let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                let _ = run_git(
                    &wt_dir,
                    &[
                        "commit",
                        "-m",
                        &format!("evidence({}): failed check {target_claim}", opts.thread),
                    ],
                )
                .await;
                return Ok(branch);
            }
        }

        // 4. Deterministic referee pre-checks before paying for an LLM referee call
        let ws_ref = Workspace::load(&wt_dir)?;
        let ws_ref_eval = evaluate_workspace(&ws_ref);
        let ref_eval = &ws_ref_eval.threads[&opts.thread];
        let claim_hash = ref_eval.states[&target_claim].merkle_hash.clone();
        let ref_check_hashes = current_check_file_hashes(
            &ws_ref.threads[&opts.thread],
            &ws_ref.threads[&opts.thread].claims[&target_claim],
        );
        let pre = run_referee_prechecks(
            &ws_ref,
            &ws_ref.threads[&opts.thread],
            ref_eval,
            &target_claim,
        );
        if pre.has_blockers() {
            let notes = pre.format_blocker_notes();
            emit(
                &log_tx,
                format!(
                    "[cook] pre-check blocked LLM referee on `{target_claim}` ({} blocker(s))",
                    pre.blockers.len()
                ),
            );
            for b in &pre.blockers {
                emit(&log_tx, format!("  [precheck:{}] {}", b.code, b.message));
            }
            let mut ev = ws_ref.threads[&opts.thread]
                .evidence
                .get(&target_claim)
                .cloned()
                .unwrap_or_default();
            ev.referee = Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash,
                reviewer: "precheck:deterministic".into(),
                notes,
                recorded_at: Utc::now(),
                check_file_hashes: ref_check_hashes,
            });
            ws_ref.save_evidence(&opts.thread, &target_claim, &ev)?;
            let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
            let _ = run_git(
                &wt_dir,
                &[
                    "commit",
                    "-m",
                    &format!("precheck({}): GAP on {target_claim}", opts.thread),
                ],
            )
            .await;
            let stag_key = (
                target_claim.clone(),
                ev.referee
                    .as_ref()
                    .map(|r| r.claim_hash.clone())
                    .unwrap_or_default(),
                "precheck:gap".to_string(),
            );
            if last_stagnation_key.as_ref() == Some(&stag_key) {
                emit(
                    &log_tx,
                    format!(
                        "[cook] stagnation detected: consecutive steps on `{target_claim}` repeated pre-check blocker on unchanged hash {}; stopping early to preserve quota.",
                        &stag_key.1[..7.min(stag_key.1.len())]
                    ),
                );
                break;
            }
            last_stagnation_key = Some(stag_key);
            continue;
        }

        // 5. Mandatory fresh-context adversarial referee pass
        emit(
            &log_tx,
            format!(
                "[cook] invoking fresh-context referee ({}) on hash {} ...",
                opts.referee_driver,
                &claim_hash[..7.min(claim_hash.len())]
            ),
        );
        let ref_prompt = compose_prompt(
            &ws_ref,
            &opts.thread,
            Some(&target_claim),
            PromptRole::Referee,
        )?;
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: opts.referee_model.clone(),
            effort: Some(opts.referee_effort),
            no_session_persistence: false,
        };
        let (verdict, notes, ref_inv) = timeout(
            step_dur,
            invoke_referee_with_retry(&ref_drv, &ref_prompt, &wt_dir, &ref_opts),
        )
        .await
        .context("referee step timed out")??;
        for w in &ref_inv.warnings {
            emit(&log_tx, format!("[warn] {w}"));
        }

        let mut ev = ws_ref.threads[&opts.thread]
            .evidence
            .get(&target_claim)
            .cloned()
            .unwrap_or_default();
        ev.referee = Some(RefereeRecord {
            verdict,
            claim_hash,
            reviewer: format!("driver:{}", opts.referee_driver),
            notes: notes.clone(),
            recorded_at: Utc::now(),
            check_file_hashes: ref_check_hashes,
        });
        ws_ref.save_evidence(&opts.thread, &target_claim, &ev)?;
        let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
        let _ = run_git(
            &wt_dir,
            &[
                "commit",
                "-m",
                &format!("referee({}): {verdict} on {target_claim}", opts.thread),
            ],
        )
        .await;
        emit(
            &log_tx,
            format!("[cook] referee verdict on `{target_claim}`: {verdict}"),
        );

        if verdict == RefereeVerdict::Fail {
            emit(
                &log_tx,
                format!("[cook] HALT: referee returned FAIL on `{target_claim}`."),
            );
            break;
        }
        if verdict == RefereeVerdict::Pass && opts.claim.is_some() {
            emit(
                &log_tx,
                format!(
                    "[cook] target claim `{target_claim}` reached RefereedPass; stopping cleanly."
                ),
            );
            break;
        }
        let stag_key = (
            target_claim.clone(),
            ev.referee
                .as_ref()
                .map(|r| r.claim_hash.clone())
                .unwrap_or_default(),
            format!("referee:{verdict}"),
        );
        if last_stagnation_key.as_ref() == Some(&stag_key) {
            emit(
                &log_tx,
                format!(
                    "[cook] stagnation detected: consecutive steps on `{target_claim}` produced unchanged hash {} ({verdict}); stopping early to preserve quota.",
                    &stag_key.1[..7.min(stag_key.1.len())]
                ),
            );
            break;
        }
        last_stagnation_key = Some(stag_key);
    }

    emit(
        &log_tx,
        format!(
            "[cook] finished. Inspect `git log --stat {branch}` or run `autocrank serve` inside {} before merging.",
            wt_dir.display()
        ),
    );
    Ok(branch)
}
