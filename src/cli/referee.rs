use crate::cli::telemetry::{
    AuditTelemetry, AuditTelemetryInput, CLI_JSON_SCHEMA_VERSION, emit_audit_json_error,
    wrap_json_command_result,
};
use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::drivers::{COOK_WORKER_ENV, is_cook_worker_env, load_drivers};
use crate::merkle::evaluate_workspace;
use crate::model::RefereeVerdict;
use crate::prechecks::run_referee_prechecks;
use crate::referee::{
    FidelityExecOptions, FidelityExecResult, FidelityTarget, ManualRefereeSubchecks,
    RefereeExecOptions, RefereeExecResult, RefereePrep, check_manual_referee_unanchored,
    execute_fidelity_pass, execute_prepared_referee_pass, parse_referee_output_strict,
    prepare_fidelity_pass, prepare_referee_pass, record_manual_referee_pass_with_subchecks,
};
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum RefereeAction {
    /// Run zero-token deterministic pre-checks (vacuous stubs, handwaves, unlinked conventions)
    Precheck { thread: String, claim: String },
    /// Record a verdict manually or parse a fenced `autocrank-verdict` block from stdin
    Record {
        thread: String,
        claim: String,
        /// PASS | GAP | FAIL | ABSTAIN (omit to auto-parse from stdin)
        #[arg(long)]
        verdict: Option<String>,
        /// Read fenced `autocrank-verdict` output from stdin (optional; piped stdin is also auto-read when `--verdict` and `--notes` are omitted)
        #[arg(long, conflicts_with = "notes")]
        stdin: bool,
        #[arg(long, default_value = "manual-hitl", alias = "driver")]
        reviewer: String,
        #[arg(long)]
        notes: Option<String>,
    },
    /// Run deterministic pre-checks then a configured referee driver and record verdict
    Run {
        thread: String,
        claim: String,
        /// Driver name from drivers.toml (defaults to project.toml default_referee_driver)
        #[arg(long)]
        driver: Option<String>,
        /// Optional model override passed to the referee driver (e.g. opus, sonnet, o3)
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
        #[arg(long)]
        effort: Option<String>,
        /// Bypass deterministic pre-check blockers and invoke the LLM referee anyway
        #[arg(long)]
        skip_prechecks: bool,
        /// Disable sandboxed Python/Sage scratchpad execution for this referee run
        #[arg(long)]
        no_eval: bool,
        /// Emit structured JSON output to stdout
        #[arg(long)]
        json: bool,
        /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
        #[arg(long)]
        allow_api_billing: bool,
    },
    /// Opt-in blind statement-fidelity check comparing current statement against git history or audited excerpt
    Fidelity {
        thread: String,
        claim: String,
        /// Baseline git revision to compare against (e.g. HEAD~1 or commit SHA)
        #[arg(long, conflicts_with = "against_excerpt")]
        against: Option<String>,
        /// Compare against the card's `audited_excerpt` verbatim text
        #[arg(long, conflicts_with = "against")]
        against_excerpt: bool,
        /// Driver name from drivers.toml (defaults to project.toml default_referee_driver)
        #[arg(long)]
        driver: Option<String>,
        /// Optional model override passed to the blind driver
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
        #[arg(long)]
        effort: Option<String>,
        /// Emit structured JSON output to stdout (includes full unclipped notes)
        #[arg(long)]
        json: bool,
        /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
        #[arg(long)]
        allow_api_billing: bool,
    },
}

pub(crate) async fn run_referee_command(
    cli_root: Option<PathBuf>,
    action: RefereeAction,
) -> Result<()> {
    match action {
        RefereeAction::Precheck { thread, claim } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let td = ws
                .threads
                .get(&thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            let ws_eval = evaluate_workspace(&ws);
            let eval = &ws_eval.threads[&thread];
            let rep = run_referee_prechecks(&ws, td, eval, &claim);
            for b in &rep.blockers {
                eprintln!("[BLOCKER:{}] {}", b.code, b.message);
            }
            for w in &rep.warnings {
                println!("[WARN:{}] {}", w.code, w.message);
            }
            if rep.has_blockers() {
                bail!(
                    "referee pre-check failed with {} blocker(s)",
                    rep.blockers.len()
                );
            }
            println!(
                "OK: referee pre-check passed for `{thread}/{claim}` ({} warning(s)).",
                rep.warnings.len()
            );
        }
        RefereeAction::Record {
            thread,
            claim,
            verdict,
            stdin,
            reviewer,
            notes,
        } => {
            if is_cook_worker_env() {
                println!(
                    "[autocrank] skipped `referee record` on `{thread}/{claim}` inside automated worker ({COOK_WORKER_ENV}=1): do not record referee verdicts or touch `.evidence/`; exit now so the harness runs bound checks and a fresh blind referee."
                );
                return Ok(());
            }
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let td = ws
                .threads
                .get(&thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            if !td.claims.contains_key(&claim) {
                bail!("unknown card `{thread}/{claim}`");
            }
            let raw_notes = match notes {
                Some(n) => n,
                None if !stdin && std::io::stdin().is_terminal() => {
                    if verdict.is_some() {
                        String::new()
                    } else {
                        bail!(
                            "no referee output on stdin (interactive terminal); pipe a fenced `autocrank-verdict` block on stdin (or pass `--stdin`) or pass `--verdict <PASS|GAP|FAIL|ABSTAIN> --notes \"...\"`"
                        );
                    }
                }
                None => {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                }
            };
            let (v, parsed_notes, proof_audit, check_audit, excerpt_coverage, unanchored_quote) =
                match verdict {
                    Some(vs) => {
                        let parsed_v = RefereeVerdict::parse(&vs).ok_or_else(|| {
                            anyhow!("invalid verdict `{vs}` (expected PASS | GAP | FAIL | ABSTAIN)")
                        })?;
                        crate::referee::validate_manual_referee_input(
                            &ws, &thread, &claim, parsed_v, &reviewer,
                        )?;
                        if parsed_v == RefereeVerdict::Pass {
                            crate::cli::require_human_tty("referee record --verdict PASS")?;
                        }
                        let trimmed = raw_notes.trim().to_string();
                        if parsed_v == RefereeVerdict::Abstain && trimmed.is_empty() {
                            bail!(
                                "`--verdict ABSTAIN` requires a concrete non-empty reason in `--notes` or stdin"
                            );
                        }
                        (parsed_v, trimmed, None, None, None, false)
                    }
                    None => {
                        let p = parse_referee_output_strict(&raw_notes)?;
                        crate::referee::validate_manual_referee_input(
                            &ws, &thread, &claim, p.verdict, &reviewer,
                        )?;
                        if p.verdict == RefereeVerdict::Pass {
                            crate::cli::require_human_tty_for_piped(
                                "referee record --stdin (VERDICT: PASS)",
                            )?;
                        }
                        let unanchored = check_manual_referee_unanchored(&ws, &thread, &claim, &p);
                        (
                            p.verdict,
                            p.notes,
                            p.proof_audit,
                            p.check_audit,
                            p.excerpt_coverage,
                            unanchored,
                        )
                    }
                };
            let rec = record_manual_referee_pass_with_subchecks(
                &ws,
                &thread,
                &claim,
                v,
                reviewer,
                parsed_notes,
                ManualRefereeSubchecks {
                    proof_audit,
                    check_audit,
                    excerpt_coverage,
                    unanchored_quote,
                },
            )?;
            let pass_note = if rec.pass_count > 1 {
                format!(
                    " (governing={} across {} passes)",
                    rec.governing_verdict, rec.pass_count
                )
            } else {
                String::new()
            };
            println!(
                "Recorded referee verdict `{v}` for `{thread}/{claim}` on hash {}{pass_note}",
                rec.short_hash
            );
        }
        RefereeAction::Run {
            thread,
            claim,
            driver,
            model,
            effort,
            skip_prechecks,
            no_eval,
            json,
            allow_api_billing,
        } => {
            run_referee_run_action(RefereeRunCliArgs {
                cli_root,
                thread,
                claim,
                driver,
                model,
                effort,
                skip_prechecks,
                no_eval,
                json,
                allow_api_billing,
            })
            .await?;
        }
        RefereeAction::Fidelity {
            thread,
            claim,
            against,
            against_excerpt,
            driver,
            model,
            effort,
            json,
            allow_api_billing,
        } => {
            wrap_json_command_result(
                json,
                "fidelity_check",
                async {
                    let root = resolve_root(cli_root)?;
                    let ws = Workspace::load(&root)?;
                    let target = if against_excerpt {
                        FidelityTarget::Excerpt
                    } else if let Some(r) = against {
                        FidelityTarget::GitRef(r)
                    } else {
                        FidelityTarget::Auto
                    };
                    let prepared = prepare_fidelity_pass(&ws, &thread, &claim, &target, 50)?;

                    let eff = crate::settings::load_effective_settings(&ws);
                    let allow_api =
                        crate::cli::resolve_allow_api_billing_cli(&eff, allow_api_billing)?;
                    let driver_name = resolve_driver_name(driver, eff.default_referee_driver);
                    let eff_level = parse_effort_flag(
                        "--effort",
                        effort.as_deref(),
                        eff.default_referee_effort,
                    )?;
                    let drivers = load_drivers(&root)?;
                    let drv = drivers
                        .drivers
                        .get(&driver_name)
                        .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?;
                    let model_requested = model.clone();
                    let exec_opts = FidelityExecOptions {
                        ws_root: &root,
                        ledger_root: &root,
                        driver_name: &driver_name,
                        driver: drv,
                        model,
                        effort: eff_level,
                        step_timeout: None,
                        log_tx: None,
                        cancel_rx: None,
                        evidence_lock: None,
                        persist_evidence: true,
                        allow_api_billing: allow_api,
                    };
                    let res = execute_fidelity_pass(&prepared, &exec_opts).await;
                    let FidelityExecResult::Completed(out) = (match res {
                        Ok(r) => r,
                        Err(e) if json => {
                            return Err(emit_audit_json_error(
                                "fidelity_check",
                                Some(&driver_name),
                                Some(drv),
                                model_requested.as_deref(),
                                Some(eff_level),
                                &e,
                            ));
                        }
                        Err(e) => return Err(e),
                    }) else {
                        bail!("fidelity check cancelled");
                    };
                    if json {
                        let telemetry = AuditTelemetry::from_invocation(AuditTelemetryInput {
                            task_type: "fidelity_check",
                            driver_name: &driver_name,
                            driver_cfg: Some(drv),
                            model_requested: model_requested.as_deref(),
                            effort: Some(eff_level),
                            invocation: &out.invocation,
                            eval_runtime_backend: None,
                            eval_rounds: 0,
                            eval_executions: 0,
                            truncated_items: &[],
                        });
                        let payload = serde_json::json!({
                            "schema_version": CLI_JSON_SCHEMA_VERSION,
                            "thread": thread,
                            "card": claim,
                            "baseline": out.baseline.label,
                            "from_statement_hash": out.baseline.from_statement_hash,
                            "to_statement_hash": out.baseline.to_statement_hash,
                            "verdict": out.verdict.as_upper(),
                            "summary": out.summary,
                            "abstain_reason": out.abstain_reason,
                            "notes": out.notes,
                            "driver": driver_name,
                            "model": out.invocation.model,
                            "effort": eff_level.as_str(),
                            "harness": out.invocation.harness,
                            "wall_ms": out.invocation.wall_ms,
                            "requests": out.invocation.requests,
                            "policy_flags": out.invocation.policy_flags,
                            "warnings": out.invocation.warnings,
                            "truncated_excerpts": out.baseline.truncated_excerpts,
                            "telemetry": telemetry,
                        });
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                    } else {
                        for w in &out.invocation.warnings {
                            eprintln!("[warn] {w}");
                        }
                        let from_short = &out.baseline.from_statement_hash
                            [..7.min(out.baseline.from_statement_hash.len())];
                        let to_short = &out.baseline.to_statement_hash
                            [..7.min(out.baseline.to_statement_hash.len())];
                        println!(
                            "Statement fidelity `{}` recorded on `{thread}/{claim}` (baseline `{}`, {from_short} -> {to_short}) [effort={eff_level}, {}ms]\n{}",
                            out.verdict, out.baseline.label, out.invocation.wall_ms, out.notes
                        );
                    }
                    Ok(())
                }
                .await,
            )?;
        }
    }
    Ok(())
}

struct RefereeRunCliArgs {
    cli_root: Option<PathBuf>,
    thread: String,
    claim: String,
    driver: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    skip_prechecks: bool,
    no_eval: bool,
    json: bool,
    allow_api_billing: bool,
}

fn format_precheck_findings_json(
    findings: &[crate::prechecks::PrecheckFinding],
) -> Vec<serde_json::Value> {
    findings
        .iter()
        .map(|f| serde_json::json!({ "code": f.code, "message": f.message }))
        .collect()
}

struct RefereeRunJsonCtx<'a> {
    thread: &'a str,
    claim: &'a str,
    driver_name: &'a str,
    driver_cfg: &'a crate::drivers::DriverConfig,
    model_requested: Option<&'a str>,
    eff_level: crate::model::EffortLevel,
    precheck: &'a crate::prechecks::PrecheckReport,
    out: &'a crate::referee::RefereePassOutcome,
}

fn print_referee_run_json(ctx: RefereeRunJsonCtx<'_>) -> Result<()> {
    let RefereeRunJsonCtx {
        thread,
        claim,
        driver_name,
        driver_cfg,
        model_requested,
        eff_level,
        precheck,
        out,
    } = ctx;
    let telemetry = AuditTelemetry::from_invocation(AuditTelemetryInput {
        task_type: "referee",
        driver_name,
        driver_cfg: Some(driver_cfg),
        model_requested,
        effort: Some(eff_level),
        invocation: &out.invocation,
        eval_runtime_backend: out.eval_runtime_backend.as_deref(),
        eval_rounds: out.eval_rounds,
        eval_executions: out.eval_runs.len(),
        truncated_items: &out.truncated_items,
    });
    let payload = serde_json::json!({
        "schema_version": CLI_JSON_SCHEMA_VERSION,
        "blocked_by_precheck": false,
        "thread": thread,
        "claim": claim,
        "claim_hash": out.snapshot.claim_hash,
        "short_hash": out.snapshot.short_hash,
        "verdict": out.verdict.to_string(),
        "governing_verdict": out.governing_verdict.to_string(),
        "pass_count": out.pass_count,
        "reviewer": format!("driver:{driver_name}"),
        "driver": driver_name,
        "model": out.invocation.model,
        "effort": eff_level.as_str(),
        "harness": out.invocation.harness,
        "wall_ms": out.invocation.wall_ms,
        "notes": out.notes,
        "abstain_reason": out.abstain_reason,
        "unanchored_quote": out.unanchored_quote,
        "proof_audit": out.proof_audit.map(|s| s.label()),
        "check_audit": out.check_audit.map(|s| s.label()),
        "excerpt_coverage": out.excerpt_coverage.map(|s| s.label()),
        "eval_runtime_backend": out.eval_runtime_backend,
        "eval_rounds": out.eval_rounds,
        "eval_runs": out.eval_runs,
        "truncated_items": out.truncated_items,
        "precheck_warnings": format_precheck_findings_json(&precheck.warnings),
        "policy_flags": out.invocation.policy_flags,
        "warnings": out.invocation.warnings,
        "requests": out.invocation.requests,
        "changed_during_run": out.changed_during_run,
        "skipped_clobber": out.skipped_clobber,
        "telemetry": telemetry,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

async fn run_referee_run_action(args: RefereeRunCliArgs) -> Result<()> {
    let json = args.json;
    wrap_json_command_result(json, "referee", run_referee_run_action_inner(args).await)
}

async fn run_referee_run_action_inner(args: RefereeRunCliArgs) -> Result<()> {
    let RefereeRunCliArgs {
        cli_root,
        thread,
        claim,
        driver,
        model,
        effort,
        skip_prechecks,
        no_eval,
        json,
        allow_api_billing,
    } = args;
    if is_cook_worker_env() {
        if json {
            let payload = serde_json::json!({
                "schema_version": CLI_JSON_SCHEMA_VERSION,
                "skipped_cook_worker": true,
                "thread": thread,
                "claim": claim,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            println!(
                "[autocrank] skipped `referee run` on `{thread}/{claim}` inside automated worker ({COOK_WORKER_ENV}=1): do not run nested referees or spawn referee subagents; exit now so the harness runs bound checks and a fresh blind referee."
            );
        }
        return Ok(());
    }
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let eff = crate::settings::load_effective_settings(&ws);
    let eff_level = parse_effort_flag("--effort", effort.as_deref(), eff.default_referee_effort)?;
    let prepared = match prepare_referee_pass(&ws, &thread, &claim, skip_prechecks, None).await? {
        RefereePrep::BlockedByPrecheck {
            snapshot,
            precheck,
            notes,
            recorded,
        } => {
            if json {
                let telemetry =
                    AuditTelemetry::precheck_blocked("referee", crate::model::PRECHECK_REVIEWER_ID);
                let payload = serde_json::json!({
                    "schema_version": CLI_JSON_SCHEMA_VERSION,
                    "blocked_by_precheck": true,
                    "thread": thread,
                    "claim": claim,
                    "claim_hash": snapshot.claim_hash,
                    "short_hash": snapshot.short_hash,
                    "verdict": recorded.verdict.to_string(),
                    "governing_verdict": recorded.governing_verdict.to_string(),
                    "pass_count": recorded.pass_count,
                    "reviewer": crate::model::PRECHECK_REVIEWER_ID,
                    "notes": notes,
                    "precheck_blockers": format_precheck_findings_json(&precheck.blockers),
                    "precheck_warnings": format_precheck_findings_json(&precheck.warnings),
                    "telemetry": telemetry,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                for w in &precheck.warnings {
                    eprintln!("[precheck:warn:{}] {}", w.code, w.message);
                }
                println!(
                    "Pre-check blocked LLM referee on `{thread}/{claim}` (hash {}); recorded GAP:\n{notes}",
                    snapshot.short_hash
                );
            }
            return Ok(());
        }
        RefereePrep::Ready(p) => {
            if !json {
                for w in &p.precheck.warnings {
                    eprintln!("[precheck:warn:{}] {}", w.code, w.message);
                }
            }
            p
        }
    };

    let allow_api = crate::cli::resolve_allow_api_billing_cli(&eff, allow_api_billing)?;
    let driver_name = resolve_driver_name(driver, eff.default_referee_driver);
    let drivers = load_drivers(&root)?;
    let drv = drivers
        .drivers
        .get(&driver_name)
        .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?;

    let model_requested = model.clone();
    let enable_eval = !no_eval
        && eff.referee_eval != crate::settings::RefereeEvalMode::Off
        && eff.referee_eval_max_rounds > 0;
    let exec_opts = RefereeExecOptions {
        ws_root: &root,
        ledger_root: &root,
        driver_name: &driver_name,
        driver: drv,
        model,
        effort: eff_level,
        step_timeout: Some(std::time::Duration::from_secs(900)),
        log_tx: None,
        cancel_rx: None,
        evidence_lock: None,
        enable_eval,
        max_eval_rounds: eff.referee_eval_max_rounds,
        allow_api_billing: allow_api,
    };
    let RefereeExecResult::Completed(out) =
        (match execute_prepared_referee_pass(&prepared, &exec_opts).await {
            Ok(r) => r,
            Err(e) if json => {
                return Err(emit_audit_json_error(
                    "referee",
                    Some(&driver_name),
                    Some(drv),
                    model_requested.as_deref(),
                    Some(eff_level),
                    &e,
                ));
            }
            Err(e) => return Err(e),
        })
    else {
        unreachable!("CLI referee run has no cancellation channel");
    };
    if json {
        return print_referee_run_json(RefereeRunJsonCtx {
            thread: &thread,
            claim: &claim,
            driver_name: &driver_name,
            driver_cfg: drv,
            model_requested: model_requested.as_deref(),
            eff_level,
            precheck: &prepared.precheck,
            out: &out,
        });
    }
    for w in &out.invocation.warnings {
        eprintln!("[warn] {w}");
    }
    if out.skipped_clobber {
        eprintln!(
            "[warn] card changed to a newer revision with existing referee receipt(s) while pass ran on {}; preserved newer receipt(s) in .evidence/",
            out.snapshot.short_hash
        );
    } else if out.changed_during_run {
        eprintln!(
            "[warn] card changed while referee ran; recorded {} against audited hash {} (now Stale)",
            out.verdict, out.snapshot.short_hash
        );
    }
    let pass_note = if out.pass_count > 1 {
        format!(
            " | governing={} ({} passes)",
            out.governing_verdict, out.pass_count
        )
    } else {
        String::new()
    };
    let model_tag = out
        .invocation
        .model
        .as_deref()
        .map(|m| format!(", model={m}"))
        .unwrap_or_default();
    let eval_note = if !out.eval_runs.is_empty() {
        let sb = out
            .eval_runs
            .first()
            .map(|r| r.sandbox.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("sandbox");
        format!(", evals={} ({sb})", out.eval_runs.len())
    } else {
        String::new()
    };
    println!(
        "Referee ({driver_name}, {}, effort={eff_level}{model_tag}{eval_note}, {}ms) verdict: {} on {}{pass_note}\n{}",
        out.invocation.harness,
        out.invocation.wall_ms,
        out.verdict,
        out.snapshot.short_hash,
        out.notes
    );
    Ok(())
}
