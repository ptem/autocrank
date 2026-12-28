use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::drivers::load_drivers;
use crate::merkle::evaluate_workspace;
use crate::prechecks::run_triage_s1_prechecks;
use crate::referee::{
    TRIAGE_S1_DEFAULT_EVAL_ROUNDS, TriageS1ExecOptions, TriageS1ExecResult, TriageS1Prep,
    execute_triage_s1_pass, prepare_triage_s1_pass,
};
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum TriageAction {
    /// Run strictly read-only Stage 1 adversarial falsification on a card statement (proof-free)
    Falsify {
        thread: String,
        claim: String,
        /// Driver name from drivers.toml (defaults to project.toml default_referee_driver)
        #[arg(long)]
        driver: Option<String>,
        /// Optional model override passed to the driver
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
        #[arg(long)]
        effort: Option<String>,
        /// Run statement-only deterministic pre-checks and exit without invoking an LLM
        #[arg(long)]
        precheck: bool,
        /// Bypass deterministic statement pre-check blockers and invoke the LLM anyway
        #[arg(long)]
        skip_prechecks: bool,
        /// Disable sandboxed Python/Sage scratchpad execution for this run
        #[arg(long)]
        no_eval: bool,
        /// Emit structured JSON output to stdout
        #[arg(long)]
        json: bool,
        /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
        #[arg(long)]
        allow_api_billing: bool,
    },
}

fn format_precheck_findings_json(
    findings: &[crate::prechecks::PrecheckFinding],
) -> Vec<serde_json::Value> {
    findings
        .iter()
        .map(|f| serde_json::json!({ "code": f.code, "message": f.message }))
        .collect()
}

fn resolve_triage_eval_config(
    no_eval: bool,
    eval_mode: crate::settings::RefereeEvalMode,
    explicit_max_rounds: Option<u8>,
) -> (bool, u8) {
    if no_eval || eval_mode != crate::settings::RefereeEvalMode::Auto {
        return (false, 0);
    }
    match explicit_max_rounds {
        Some(0) => (false, 0),
        Some(n) => (true, n.min(crate::settings::MAX_REFEREE_EVAL_ROUNDS)),
        None => (true, TRIAGE_S1_DEFAULT_EVAL_ROUNDS),
    }
}

pub(crate) async fn run_triage_command(
    cli_root: Option<PathBuf>,
    action: TriageAction,
) -> Result<()> {
    match action {
        TriageAction::Falsify {
            thread,
            claim,
            driver,
            model,
            effort,
            precheck,
            skip_prechecks,
            no_eval,
            json,
            allow_api_billing,
        } => {
            if !precheck && crate::drivers::is_cook_worker_env() {
                bail!(
                    "refusing to run `triage falsify` inside an automated cook worker (`{}=1`): do not spawn nested referee or falsification LLMs",
                    crate::drivers::COOK_WORKER_ENV
                );
            }
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            if precheck {
                let td = ws
                    .threads
                    .get(&thread)
                    .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
                let ws_eval = evaluate_workspace(&ws);
                let eval = &ws_eval.threads[&thread];
                let rep = run_triage_s1_prechecks(&ws, td, eval, &claim);
                if json {
                    let payload = serde_json::json!({
                        "passed": !rep.has_blockers(),
                        "thread": thread,
                        "claim": claim,
                        "blockers": format_precheck_findings_json(&rep.blockers),
                        "warnings": format_precheck_findings_json(&rep.warnings),
                    });
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                } else {
                    for b in &rep.blockers {
                        eprintln!("[BLOCKER:{}] {}", b.code, b.message);
                    }
                    for w in &rep.warnings {
                        println!("[WARN:{}] {}", w.code, w.message);
                    }
                }
                if rep.has_blockers() {
                    bail!(
                        "triage pre-check failed with {} blocker(s)",
                        rep.blockers.len()
                    );
                }
                if !json {
                    println!(
                        "OK: triage pre-check passed for `{thread}/{claim}` ({} warning(s)).",
                        rep.warnings.len()
                    );
                }
                return Ok(());
            }

            let eff = crate::settings::load_effective_settings(&ws);
            let eff_level =
                parse_effort_flag("--effort", effort.as_deref(), eff.default_referee_effort)?;
            let prepared = match prepare_triage_s1_pass(&ws, &thread, &claim, skip_prechecks)? {
                TriageS1Prep::BlockedByPrecheck {
                    snapshot,
                    precheck,
                    notes,
                } => {
                    if json {
                        let payload = serde_json::json!({
                            "blocked_by_precheck": true,
                            "thread": thread,
                            "claim": claim,
                            "claim_hash": snapshot.claim_hash,
                            "short_hash": snapshot.short_hash,
                            "verdict": "ABSTAIN",
                            "reviewer": crate::model::PRECHECK_REVIEWER_ID,
                            "notes": notes,
                            "precheck_blockers": format_precheck_findings_json(&precheck.blockers),
                            "precheck_warnings": format_precheck_findings_json(&precheck.warnings),
                        });
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                    } else {
                        for b in &precheck.blockers {
                            eprintln!("[BLOCKER:{}] {}", b.code, b.message);
                        }
                        bail!(
                            "triage pre-check blocked `{thread}/{claim}` with {} blocker(s)",
                            precheck.blockers.len()
                        );
                    }
                    return Ok(());
                }
                TriageS1Prep::Ready(p) => p,
            };

            let allow_api = crate::cli::resolve_allow_api_billing_cli(&eff, allow_api_billing)?;
            let driver_name = resolve_driver_name(driver, eff.default_referee_driver);
            let drivers = load_drivers(&root)?;
            let drv = drivers
                .drivers
                .get(&driver_name)
                .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?;
            let explicit_eval_rounds = crate::settings::load_repo_settings(&root)
                .referee_eval_max_rounds
                .or_else(|| crate::settings::load_global_settings().referee_eval_max_rounds);
            let (enable_eval, max_eval_rounds) =
                resolve_triage_eval_config(no_eval, eff.referee_eval, explicit_eval_rounds);

            let exec_opts = TriageS1ExecOptions {
                ws_root: &root,
                ledger_root: &root,
                driver_name: &driver_name,
                driver: drv,
                model,
                effort: eff_level,
                step_timeout: None,
                log_tx: None,
                cancel_rx: None,
                enable_eval,
                max_eval_rounds,
                allow_api_billing: allow_api,
            };
            let TriageS1ExecResult::Completed(out) =
                execute_triage_s1_pass(&prepared, &exec_opts).await?
            else {
                bail!("triage falsify cancelled");
            };

            if json {
                let payload = serde_json::json!({
                    "blocked_by_precheck": false,
                    "thread": thread,
                    "claim": claim,
                    "claim_hash": out.snapshot.claim_hash,
                    "short_hash": out.snapshot.short_hash,
                    "verdict": out.verdict.as_upper(),
                    "summary": out.summary,
                    "witness": out.witness,
                    "abstain_reason": out.abstain_reason,
                    "check_audit": out.check_audit.map(|s| s.label()),
                    "notes": out.notes,
                    "reviewer": format!("driver:{driver_name}"),
                    "driver": driver_name,
                    "model": out.invocation.model,
                    "effort": eff_level.as_str(),
                    "harness": out.invocation.harness,
                    "wall_ms": out.invocation.wall_ms,
                    "eval_runtime_backend": out.eval_runtime_backend,
                    "eval_runs": out.eval_runs,
                    "truncated_items": out.truncated_items,
                    "precheck_warnings": format_precheck_findings_json(&prepared.precheck.warnings),
                    "policy_flags": out.invocation.policy_flags,
                    "warnings": out.invocation.warnings,
                    "requests": out.invocation.requests,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                for w in &out.invocation.warnings {
                    eprintln!("[warn] {w}");
                }
                println!(
                    "Triage S1 `{}` on `{thread}/{claim}` (hash {}) [effort={eff_level}, {}ms]\n{}",
                    out.verdict, out.snapshot.short_hash, out.invocation.wall_ms, out.notes
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::resolve_triage_eval_config;
    use crate::referee::TRIAGE_S1_DEFAULT_EVAL_ROUNDS;
    use crate::settings::{MAX_REFEREE_EVAL_ROUNDS, RefereeEvalMode};

    #[test]
    fn resolve_triage_eval_config_respects_zero_explicit_caps_and_default() {
        assert_eq!(
            resolve_triage_eval_config(false, RefereeEvalMode::Auto, Some(0)),
            (false, 0)
        );
        assert_eq!(
            resolve_triage_eval_config(false, RefereeEvalMode::Auto, Some(2)),
            (true, 2)
        );
        assert_eq!(
            resolve_triage_eval_config(false, RefereeEvalMode::Auto, Some(9)),
            (true, MAX_REFEREE_EVAL_ROUNDS)
        );
        assert_eq!(
            resolve_triage_eval_config(false, RefereeEvalMode::Auto, None),
            (true, TRIAGE_S1_DEFAULT_EVAL_ROUNDS)
        );
        assert_eq!(
            resolve_triage_eval_config(true, RefereeEvalMode::Auto, None),
            (false, 0)
        );
        assert_eq!(
            resolve_triage_eval_config(false, RefereeEvalMode::Off, Some(4)),
            (false, 0)
        );
    }
}
