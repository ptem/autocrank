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
    Falsified,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct CookOutcome {
    pub branch: String,
    pub worktree: PathBuf,
    pub final_phase: CookPhase,
    pub steps_run: usize,
    pub summary: String,
}

pub type CookPhaseCallback = Arc<dyn Fn(CookPhase, usize, &str) + Send + Sync>;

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

async fn run_git_raw_stdout(dir: &Path, args: &[&str]) -> Result<String> {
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
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn touched_paths_under(worktree: &Path, before_sha: &str, scope: &str) -> Vec<String> {
    let uncommitted =
        run_git_raw_stdout(worktree, &["status", "--porcelain", "-uall", "--", scope])
            .await
            .unwrap_or_default();
    let committed = run_git_raw_stdout(worktree, &["diff", "--name-only", before_sha, "--", scope])
        .await
        .unwrap_or_default();
    let mut touched = std::collections::BTreeSet::new();
    for line in uncommitted.lines() {
        if line.len() > 3 {
            let path = line[3..].trim();
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            if !path.is_empty() {
                touched.insert(path.to_string());
            }
        }
    }
    for line in committed.lines() {
        let p = line.trim().trim_matches('"');
        if !p.is_empty() {
            touched.insert(p.to_string());
        }
    }
    touched.into_iter().collect()
}

async fn revert_rel_path(worktree: &Path, before_sha: &str, rel: &str) {
    if run_git(worktree, &["checkout", before_sha, "--", rel])
        .await
        .is_err()
    {
        let _ = tokio::fs::remove_file(worktree.join(rel)).await;
    }
}

/// Ensure an unattended agent subprocess never modified CLI-owned `.evidence/` directly.
/// Allows ONLY fresh `OpenedTexExact` excerpt receipts written by `autocrank source add-excerpt`
/// whose corresponding excerpt verbatim body actually matches the fetched `.tex` environment.
async fn verify_no_evidence_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched = touched_paths_under(worktree, before_sha, ".evidence").await;
    let mut forbidden = Vec::new();
    for rel in touched {
        let allowed_tex_receipt = if let Some(rest) = rel.strip_prefix(".evidence/_excerpts/")
            && let Some((src_id, fname)) = rest.split_once('/')
            && let Some(ex_slug) = fname.strip_suffix(".json")
        {
            let before_existed = run_git(
                worktree,
                &["cat-file", "-e", &format!("{before_sha}:{rel}")],
            )
            .await
            .is_ok();
            if before_existed {
                false
            } else if let Ok(raw_rec) = tokio::fs::read_to_string(worktree.join(&rel)).await
                && let Ok(rec) = serde_json::from_str::<ExcerptVerifyReceipt>(&raw_rec)
                && rec.method == ExcerptVerifyMethod::OpenedTexExact
                && rec.source_id == src_id
                && rec.excerpt_slug == ex_slug
                && let Ok(ex_raw) = tokio::fs::read_to_string(
                    worktree.join(format!("library/excerpts/{src_id}/{ex_slug}.md")),
                )
                .await
                && let Ok(ex_doc) = crate::library::parse_excerpt_doc(&ex_raw)
            {
                rec.body_hash == crate::library::excerpt_body_hash(&ex_doc.verbatim_body)
                    && crate::library::excerpt_matches_source_tex(
                        worktree,
                        src_id,
                        &ex_doc.verbatim_body,
                    )
            } else {
                false
            }
        } else {
            false
        };
        if !allowed_tex_receipt {
            revert_rel_path(worktree, before_sha, &rel).await;
            forbidden.push(rel);
        }
    }
    if !forbidden.is_empty() {
        bail!(
            "agent attempted to modify CLI-owned `.evidence/` file(s) (reverted and halted): {}",
            forbidden.join(", ")
        );
    }
    Ok(())
}

/// Ensure an unattended agent subprocess never:
/// - forged `status = "verified"` (checked via real TOML parser, exempting exact `OpenedTex` matches),
/// - tampered with `verbatim_body` on an already-verified excerpt, or
/// - cleared `suspect = true` on any excerpt.
async fn verify_no_excerpt_self_verification(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched = touched_paths_under(worktree, before_sha, "library/excerpts").await;
    for rel in touched {
        if !rel.ends_with(".md") {
            continue;
        }
        let abs = worktree.join(&rel);
        let Ok(now_text) = tokio::fs::read_to_string(&abs).await else {
            continue;
        };
        let Ok(now_doc) = crate::library::parse_excerpt_doc(&now_text) else {
            continue;
        };
        let before_doc = run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")])
            .await
            .ok()
            .and_then(|old| crate::library::parse_excerpt_doc(&old).ok());

        if let Some(ref prev) = before_doc {
            if prev.frontmatter.suspect && !now_doc.frontmatter.suspect {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to clear `suspect = true` on excerpt `{rel}` (human-only gate; reverted and halted)"
                );
            }
            if prev.frontmatter.status == ExcerptStatus::Verified
                && now_doc.frontmatter.status == ExcerptStatus::Verified
                && crate::library::excerpt_body_hash(&prev.verbatim_body)
                    != crate::library::excerpt_body_hash(&now_doc.verbatim_body)
            {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent modified verbatim text of already-verified excerpt `{rel}` while keeping `status = \"verified\"` (reverted and halted)"
                );
            }
        }

        let before_verified = before_doc
            .as_ref()
            .is_some_and(|d| d.frontmatter.status == ExcerptStatus::Verified);
        if now_doc.frontmatter.status == ExcerptStatus::Verified && !before_verified {
            let valid_opened_tex = rel
                .strip_prefix("library/excerpts/")
                .and_then(|r| r.strip_suffix(".md"))
                .and_then(|r| r.split_once('/'))
                .is_some_and(|(src_id, ex_slug)| {
                    let rec_path =
                        worktree.join(format!(".evidence/_excerpts/{src_id}/{ex_slug}.json"));
                    let rec_ok = std::fs::read_to_string(&rec_path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<ExcerptVerifyReceipt>(&s).ok())
                        .is_some_and(|r| {
                            r.method == ExcerptVerifyMethod::OpenedTexExact
                                && r.body_hash
                                    == crate::library::excerpt_body_hash(&now_doc.verbatim_body)
                        });
                    rec_ok
                        && crate::library::excerpt_matches_source_tex(
                            worktree,
                            src_id,
                            &now_doc.verbatim_body,
                        )
                });
            if !valid_opened_tex {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to mark excerpt `{rel}` as `status = \"verified\"` without an exact `OpenedTex` theorem match (human-only gate; reverted and halted)"
                );
            }
        }
    }
    Ok(())
}

/// Ensure an unattended agent subprocess never mutates `kind` on an existing card
/// (e.g. downgrading a `claim` to `definition` or `example` to bypass refereeing)
/// and never launders a pre-existing source's `provenance` in `library/index.toml`.
async fn verify_no_role_or_provenance_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched_cards = touched_paths_under(worktree, before_sha, "threads").await;
    for rel in touched_cards {
        if !rel.contains("/cards/") || !rel.ends_with(".md") {
            continue;
        }
        let Ok(old_raw) =
            run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")]).await
        else {
            continue;
        };
        let Ok(now_raw) = tokio::fs::read_to_string(worktree.join(&rel)).await else {
            continue;
        };
        if let (Ok((old_fm, _)), Ok((now_fm, _))) = (
            crate::workspace::split_frontmatter(&old_raw),
            crate::workspace::split_frontmatter(&now_raw),
        ) && old_fm.kind != now_fm.kind
        {
            revert_rel_path(worktree, before_sha, &rel).await;
            bail!(
                "agent attempted to change card `{rel}` kind from `{}` to `{}` (reverted and halted)",
                old_fm.kind.label(),
                now_fm.kind.label()
            );
        }
    }

    if let Ok(old_idx_raw) = run_git_raw_stdout(
        worktree,
        &["show", &format!("{before_sha}:library/index.toml")],
    )
    .await
        && let Ok(now_idx_raw) =
            tokio::fs::read_to_string(worktree.join("library/index.toml")).await
        && let (Ok(old_idx), Ok(now_idx)) = (
            toml::from_str::<LibraryIndex>(&old_idx_raw),
            toml::from_str::<LibraryIndex>(&now_idx_raw),
        )
    {
        for (sid, old_src) in &old_idx.sources {
            if let Some(now_src) = now_idx.sources.get(sid)
                && old_src.provenance.is_tainted()
                && !now_src.provenance.is_tainted()
            {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "agent attempted to upgrade library source `{sid}` provenance from `{}` to `{}` in `library/index.toml` (reverted and halted)",
                    old_src.provenance.label(),
                    now_src.provenance.label()
                );
            }
        }
    }
    Ok(())
}

/// Identify changed/untracked paths outside the expected scope of a single-card cook step
/// (e.g. stray draft files dropped into `notes/` or unrelated cards).
pub fn detect_out_of_scope_files(
    changed_paths: &[String],
    thread: &str,
    claim: &str,
    declared_check_paths: &[String],
    proof_file: Option<&str>,
) -> Vec<String> {
    let target_card = format!("threads/{thread}/cards/{claim}.md");
    let checks_prefix = format!("threads/{thread}/checks/");
    let routes_path = format!("threads/{thread}/routes.toml");
    let thread_conv = format!("threads/{thread}/conventions.toml");
    let proof_rel =
        proof_file.map(|pf| format!("threads/{thread}/{}", pf.trim_start_matches("./")));
    let check_rels: Vec<String> = declared_check_paths
        .iter()
        .map(|p| format!("threads/{thread}/{}", p.trim_start_matches("./")))
        .collect();

    changed_paths
        .iter()
        .filter(|raw| {
            let p = raw.trim().trim_start_matches("./");
            if p.is_empty() {
                return false;
            }
            let in_scope = p == target_card
                || p.starts_with(&checks_prefix)
                || check_rels.iter().any(|cp| cp == p)
                || proof_rel.as_deref() == Some(p)
                || p == routes_path
                || p == thread_conv
                || p == "conventions.toml"
                || p.starts_with("library/excerpts/");
            !in_scope
        })
        .cloned()
        .collect()
}

async fn list_porcelain_paths(worktree: &Path) -> Vec<String> {
    let out = Command::new("git")
        .args(["status", "--porcelain", "-uall"])
        .current_dir(worktree)
        .output()
        .await;
    let raw = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => String::new(),
    };
    raw.lines()
        .filter_map(|line| {
            if line.len() <= 3 {
                return None;
            }
            let path = line[3..].trim();
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            if path.is_empty() {
                None
            } else {
                Some(path.to_string())
            }
        })
        .collect()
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
    let branch = branch_override.unwrap_or_else(|| format!("cook/{}/{}", opts.thread, ts));
    let wt_slug = branch.replace('/', "-");
    let wt_base = ws_root.join(".autocrank-worktrees");
    tokio::fs::create_dir_all(&wt_base).await?;
    let wt_dir: PathBuf = wt_base.join(format!("{wt_slug}-{ts}"));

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
        steps_run = step;

        let ws = Workspace::load(&wt_dir)?;
        let thread = ws
            .threads
            .get(&opts.thread)
            .ok_or_else(|| anyhow!("thread `{}` not found", opts.thread))?;
        let ws_eval = evaluate_workspace(&ws);
        let eval = &ws_eval.threads[&opts.thread];

        let target_claim = match &opts.claim {
            Some(c) => {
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
                if eval.states[c].has_suspect_taint() {
                    bail!(
                        "card `{}/{}` depends on a `suspect` source excerpt — clear or resolve it before running `cook`",
                        opts.thread,
                        c
                    );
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
                        final_phase = CookPhase::Passed;
                        summary = "No unblocked claims remaining".into();
                        break;
                    }
                }
            }
        };

        let cur_state = eval.states[&target_claim].state;
        if opts.claim.is_some()
            && matches!(
                cur_state,
                EpistemicState::RefereedPass
                    | EpistemicState::FormalProved
                    | EpistemicState::HumanVerified
            )
            && !eval.states[&target_claim].has_structural_taint()
        {
            emit(
                &log_tx,
                format!(
                    "[cook] target `{target_claim}` already in {cur_state:?}; stopping cleanly."
                ),
            );
            final_phase = CookPhase::Passed;
            summary = "Already refereed".into();
            break;
        }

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
            notify_phase(
                &phase_cb,
                CookPhase::Falsifying,
                step,
                &format!("Falsifying ({})", opts.dev_driver),
            );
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
            verify_no_excerpt_self_verification(&wt_dir, &before_sha).await?;
            verify_no_role_or_provenance_tampering(&wt_dir, &before_sha).await?;
            let after_falsify_hash = Workspace::load(&wt_dir).ok().and_then(|w| {
                evaluate_workspace(&w)
                    .card(&opts.thread, &target_claim)
                    .map(|s| s.merkle_hash.clone())
            });
            let entry = crate::ledger::build_ledger_entry(
                "falsify",
                "dev",
                &opts.thread,
                Some(&target_claim),
                Some(&eval.states[&target_claim].merkle_hash),
                after_falsify_hash.as_deref(),
                &opts.dev_driver,
                Some(opts.dev_effort.as_str()),
                "ok",
                &inv,
            );
            crate::ledger::record_run_ledger_best_effort(ws_root, &entry);
            let changed = list_porcelain_paths(&wt_dir).await;
            let card_doc = &ws.threads[&opts.thread].claims[&target_claim];
            let check_paths: Vec<String> = card_doc
                .frontmatter
                .checks
                .iter()
                .map(|c| c.path.clone())
                .collect();
            let stray = detect_out_of_scope_files(
                &changed,
                &opts.thread,
                &target_claim,
                &check_paths,
                card_doc.frontmatter.proof_file.as_deref(),
            );
            if !stray.is_empty() {
                emit(
                    &log_tx,
                    format!(
                        "[cook] [warn] falsify step touched out-of-scope file(s): {}",
                        stray.join(", ")
                    ),
                );
            }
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
            notify_phase(&phase_cb, CookPhase::Checking, step, "Running bound checks");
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
                    return Ok(CookOutcome {
                        branch,
                        worktree: wt_dir,
                        final_phase: CookPhase::Falsified,
                        steps_run,
                        summary: format!("Falsification check `{}` failed", ch.id),
                    });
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

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before develop step.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 2. Scoped fix (if RefereeGap) or develop step (if Stale)
        let before_develop_hash = eval.states[&target_claim].merkle_hash.clone();
        if matches!(
            cur_state,
            EpistemicState::RefereeGap | EpistemicState::Stale
        ) {
            let role = if cur_state == EpistemicState::RefereeGap {
                PromptRole::Fix
            } else {
                PromptRole::Develop
            };
            let role_lbl = if role == PromptRole::Fix {
                "fix"
            } else {
                "develop"
            };
            notify_phase(
                &phase_cb,
                CookPhase::Developing,
                step,
                &format!("Developing ({role_lbl}, {})", opts.dev_driver),
            );
            emit(
                &log_tx,
                format!("[cook] invoking {role_lbl} ({}) ...", opts.dev_driver),
            );
            let before_sha = run_git(&wt_dir, &["rev-parse", "HEAD"]).await?;
            let prompt = compose_prompt(&ws, &opts.thread, Some(&target_claim), role)?;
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
            verify_no_excerpt_self_verification(&wt_dir, &before_sha).await?;
            verify_no_role_or_provenance_tampering(&wt_dir, &before_sha).await?;
            let after_dev_hash = Workspace::load(&wt_dir).ok().and_then(|w| {
                evaluate_workspace(&w)
                    .card(&opts.thread, &target_claim)
                    .map(|s| s.merkle_hash.clone())
            });
            let entry = crate::ledger::build_ledger_entry(
                role_lbl,
                "dev",
                &opts.thread,
                Some(&target_claim),
                Some(&before_develop_hash),
                after_dev_hash.as_deref(),
                &opts.dev_driver,
                Some(opts.dev_effort.as_str()),
                "ok",
                &inv,
            );
            crate::ledger::record_run_ledger_best_effort(ws_root, &entry);
            let changed = list_porcelain_paths(&wt_dir).await;
            let card_doc = &ws.threads[&opts.thread].claims[&target_claim];
            let check_paths: Vec<String> = card_doc
                .frontmatter
                .checks
                .iter()
                .map(|c| c.path.clone())
                .collect();
            let stray = detect_out_of_scope_files(
                &changed,
                &opts.thread,
                &target_claim,
                &check_paths,
                card_doc.frontmatter.proof_file.as_deref(),
            );
            if !stray.is_empty() {
                emit(
                    &log_tx,
                    format!(
                        "[cook] [warn] {role_lbl} step touched out-of-scope file(s): {}",
                        stray.join(", ")
                    ),
                );
            }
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
                    final_phase = CookPhase::Gap;
                    summary = "Stagnation: hash unchanged after fix step".into();
                    break;
                }
            }
        }

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before bound checks.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 3. Deterministic gate: re-run all bound checks on current Merkle hash
        notify_phase(&phase_cb, CookPhase::Checking, step, "Running bound checks");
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
                return Ok(CookOutcome {
                    branch,
                    worktree: wt_dir,
                    final_phase: CookPhase::Falsified,
                    steps_run,
                    summary: format!("Falsification check `{}` failed", ch.id),
                });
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
            ev.record_referee_pass_with_legacy(
                RefereeRecord {
                    verdict: RefereeVerdict::Gap,
                    claim_hash,
                    reviewer: "precheck:deterministic".into(),
                    driver: None,
                    model: None,
                    effort: None,
                    notes,
                    recorded_at: Utc::now(),
                    check_file_hashes: ref_check_hashes,
                },
                ref_eval.states[&target_claim].legacy_merkle_hash.as_deref(),
            );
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
            final_phase = CookPhase::Gap;
            summary = format!("Pre-check blocked ({} blocker(s))", pre.blockers.len());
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

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before referee pass.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 5. Mandatory fresh-context adversarial referee pass
        notify_phase(
            &phase_cb,
            CookPhase::Refereeing,
            step,
            &format!("Refereeing ({})", opts.referee_driver),
        );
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
            no_session_persistence: true,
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
        let verdict_str = verdict.to_string();
        let ref_ledger = crate::ledger::build_ledger_entry(
            "referee",
            "referee",
            &opts.thread,
            Some(&target_claim),
            Some(&claim_hash),
            Some(&claim_hash),
            &opts.referee_driver,
            Some(opts.referee_effort.as_str()),
            &verdict_str,
            &ref_inv,
        );
        crate::ledger::record_run_ledger_best_effort(ws_root, &ref_ledger);

        let mut ev = ws_ref.threads[&opts.thread]
            .evidence
            .get(&target_claim)
            .cloned()
            .unwrap_or_default();
        ev.record_referee_pass_with_legacy(
            RefereeRecord {
                verdict,
                claim_hash,
                reviewer: format!("driver:{}", opts.referee_driver),
                driver: Some(opts.referee_driver.clone()),
                model: ref_inv.model.clone().or_else(|| opts.referee_model.clone()),
                effort: Some(opts.referee_effort.as_str().to_string()),
                notes: notes.clone(),
                recorded_at: Utc::now(),
                check_file_hashes: ref_check_hashes,
            },
            ref_eval.states[&target_claim].legacy_merkle_hash.as_deref(),
        );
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
            final_phase = CookPhase::Falsified;
            summary = "Referee returned FAIL".into();
            break;
        }
        if verdict == RefereeVerdict::Pass {
            final_phase = CookPhase::Passed;
            summary = "Referee PASS".into();
            if opts.claim.is_some() {
                emit(
                    &log_tx,
                    format!(
                        "[cook] target claim `{target_claim}` reached RefereedPass; stopping cleanly."
                    ),
                );
                break;
            }
        } else {
            final_phase = CookPhase::Gap;
            summary = "Referee GAP".into();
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
    Ok(CookOutcome {
        branch,
        worktree: wt_dir,
        final_phase,
        steps_run,
        summary,
    })
}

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
}
