use crate::cli::telemetry::{
    AuditTelemetry, AuditTelemetryInput, CLI_JSON_SCHEMA_VERSION, CliQuietExit,
    classify_error_kind, telemetry_from_error, wrap_json_command_result,
};
use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::drivers::load_drivers;
use crate::manuscript::{
    ManualSlotRecordInput, SlotAuditExecOptions, SlotFidelityRunResult, SlotFidelityState,
    SlotProofRunResult, SlotProofState, evaluate_all_slot_audits, inspect_manuscript,
    load_manuscript_slot_receipts_strict, record_slot_fidelity, record_slot_proof_audit,
    resolve_slot_id, run_slot_fidelity_with_driver, run_slot_proof_audit_with_driver,
};
use crate::merkle::evaluate_workspace;
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use std::io::Read;
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct ManuscriptSlotAuditRunArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Card slot id (e.g. `main/thm-1:full`) or unambiguous `<thread>/<card>` ref
    #[arg(conflicts_with = "all_modified")]
    pub slot: Option<String>,
    /// Audit every locally modified slot needing this check (missing, stale, or abstained)
    #[arg(long, conflicts_with = "slot")]
    pub all_modified: bool,
    /// Driver name from drivers.toml (defaults to configured default_referee_driver)
    #[arg(long)]
    pub driver: Option<String>,
    /// Optional model override for the referee driver
    #[arg(long)]
    pub model: Option<String>,
    /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
    #[arg(long)]
    pub effort: Option<String>,
    /// Emit structured JSON output to stdout
    #[arg(long)]
    pub json: bool,
    /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
    #[arg(long)]
    pub allow_api_billing: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptSlotAuditRecordArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Card slot id (e.g. `main/thm-1:full`) or unambiguous `<thread>/<card>` ref
    pub slot: String,
    /// Explicit verdict (fidelity: EQUIVALENT|STRONGER|WEAKENED|DIFFERENT|ABSTAIN; proof: PASS|GAP|FAIL|ABSTAIN)
    #[arg(long)]
    pub verdict: Option<String>,
    /// Read raw fenced referee output from stdin (`autocrank-fidelity` or `autocrank-slot-proof`; piped stdin is also auto-read when `--verdict` is omitted)
    #[arg(long, conflicts_with = "verdict")]
    pub stdin: bool,
    /// Optional concise summary override
    #[arg(long)]
    pub summary: Option<String>,
    /// Optional detailed markdown notes override
    #[arg(long)]
    pub notes: Option<String>,
    /// Reviewer/driver label recorded in the receipt (default: `subagent`)
    #[arg(long, default_value = "subagent", visible_alias = "driver")]
    pub reviewer: String,
    /// Optional model identifier recorded in the receipt
    #[arg(long)]
    pub model: Option<String>,
    /// Optional effort level recorded in the receipt
    #[arg(long)]
    pub effort: Option<String>,
}

#[derive(Clone, Copy)]
enum SlotAuditKind {
    Fidelity,
    Proof,
}

impl SlotAuditKind {
    fn kind_str(self) -> &'static str {
        match self {
            Self::Fidelity => "fidelity",
            Self::Proof => "proof",
        }
    }

    fn task_type(self) -> &'static str {
        match self {
            Self::Fidelity => "manuscript_slot_fidelity",
            Self::Proof => "manuscript_slot_proof",
        }
    }
}

async fn run_manuscript_slot_audit_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
    kind: SlotAuditKind,
) -> Result<()> {
    let json = args.json;
    wrap_json_command_result(
        json,
        kind.task_type(),
        run_manuscript_slot_audit_command_inner(cli_root, args, kind).await,
    )
}

async fn run_manuscript_slot_audit_command_inner(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
    kind: SlotAuditKind,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let eff = crate::settings::load_effective_settings(&ws);
    let allow_api = crate::cli::resolve_allow_api_billing_cli(&eff, args.allow_api_billing)?;
    let drv_name = resolve_driver_name(args.driver, eff.default_referee_driver);
    let drivers = load_drivers(&ws.root)?;
    let drv_cfg = drivers
        .drivers
        .get(&drv_name)
        .ok_or_else(|| anyhow!("unknown driver `{drv_name}` in drivers.toml"))?;
    let effort = parse_effort_flag(
        "--effort",
        args.effort.as_deref(),
        eff.default_referee_effort,
    )?;

    let targets: Vec<String> = if args.all_modified {
        let receipts = load_manuscript_slot_receipts_strict(&ws.root, &insp.slug)?;
        let evals = evaluate_all_slot_audits(&ws, &ws_eval, &insp, &receipts);
        evals
            .into_iter()
            .filter(|(_, ev)| match kind {
                SlotAuditKind::Fidelity => {
                    ev.statement_needs_audit
                        && !matches!(
                            ev.statement_state,
                            SlotFidelityState::Current(
                                crate::manuscript::SlotFidelityVerdict::Equivalent
                            )
                        )
                }
                SlotAuditKind::Proof => {
                    ev.proof_needs_audit
                        && !matches!(
                            ev.proof_state,
                            SlotProofState::Current(crate::manuscript::SlotProofVerdict::Pass)
                        )
                }
            })
            .map(|(sid, _)| sid)
            .collect()
    } else if let Some(ref raw_slot) = args.slot {
        vec![resolve_slot_id(&insp, raw_slot)?]
    } else {
        bail!("pass either `<slot>` or `--all-modified`");
    };

    if targets.is_empty() {
        if args.json {
            let payload = serde_json::json!({
                "schema_version": CLI_JSON_SCHEMA_VERSION,
                "slug": insp.slug,
                "kind": kind.kind_str(),
                "blocked": 0,
                "results": [],
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            return Ok(());
        }
        let what = match kind {
            SlotAuditKind::Fidelity => "statement fidelity checks",
            SlotAuditKind::Proof => "proof audits",
        };
        println!(
            "No locally modified slots in `{}` require {what}.",
            insp.slug
        );
        return Ok(());
    }

    let model_requested = args.model.clone();
    let exec_opts = SlotAuditExecOptions {
        ws_root: &ws.root,
        driver_name: &drv_name,
        driver: drv_cfg,
        model: args.model,
        effort,
        step_timeout: None,
        log_tx: None,
        cancel_rx: None,
        evidence_lock: None,
        allow_api_billing: allow_api,
    };
    let kind_str = kind.kind_str();
    let task_type = kind.task_type();
    let mut blocked = 0usize;
    let mut json_rows: Vec<serde_json::Value> = Vec::new();
    for slot_id in &targets {
        let step_res = match kind {
            SlotAuditKind::Fidelity => {
                run_slot_fidelity_with_driver(&ws, &ws_eval, &insp, slot_id, &exec_opts)
                    .await
                    .map(|r| match r {
                        SlotFidelityRunResult::Cancelled => None,
                        SlotFidelityRunResult::Completed(out) => {
                            let telemetry = AuditTelemetry::from_invocation(AuditTelemetryInput {
                                task_type,
                                driver_name: &drv_name,
                                driver_cfg: Some(drv_cfg),
                                model_requested: model_requested.as_deref(),
                                effort: Some(effort),
                                invocation: &out.invocation,
                                eval_runtime_backend: None,
                                eval_rounds: 0,
                                eval_executions: 0,
                                truncated_items: &[],
                            });
                            let row = serde_json::json!({
                                "slot_id": out.slot_id,
                                "verdict": out.record.verdict.to_string(),
                                "is_blocking": out.record.verdict.is_blocking(),
                                "summary": out.record.summary,
                                "abstain_reason": out.abstain_reason,
                                "notes": out.record.notes,
                                "driver": out.record.driver,
                                "model": out.record.model,
                                "effort": out.record.effort,
                                "harness": out.invocation.harness,
                                "wall_ms": out.invocation.wall_ms,
                                "requests": out.invocation.requests,
                                "policy_flags": out.invocation.policy_flags,
                                "warnings": out.invocation.warnings,
                                "telemetry": telemetry,
                            });
                            Some((
                                out.slot_id,
                                "statement fidelity",
                                out.record.verdict.to_string(),
                                out.record.meta_summary(),
                                out.record.summary,
                                out.record.verdict.is_blocking(),
                                out.invocation.warnings,
                                row,
                            ))
                        }
                    })
            }
            SlotAuditKind::Proof => {
                run_slot_proof_audit_with_driver(&ws, &ws_eval, &insp, slot_id, &exec_opts)
                    .await
                    .map(|r| match r {
                        SlotProofRunResult::Cancelled => None,
                        SlotProofRunResult::Completed(out) => {
                            let telemetry = AuditTelemetry::from_invocation(AuditTelemetryInput {
                                task_type,
                                driver_name: &drv_name,
                                driver_cfg: Some(drv_cfg),
                                model_requested: model_requested.as_deref(),
                                effort: Some(effort),
                                invocation: &out.invocation,
                                eval_runtime_backend: None,
                                eval_rounds: 0,
                                eval_executions: 0,
                                truncated_items: &out.truncated_items,
                            });
                            let row = serde_json::json!({
                                "slot_id": out.slot_id,
                                "verdict": out.record.verdict.to_string(),
                                "is_blocking": out.record.verdict.is_blocking(),
                                "summary": out.record.summary,
                                "abstain_reason": out.abstain_reason,
                                "notes": out.record.notes,
                                "driver": out.record.driver,
                                "model": out.record.model,
                                "effort": out.record.effort,
                                "harness": out.invocation.harness,
                                "wall_ms": out.invocation.wall_ms,
                                "requests": out.invocation.requests,
                                "truncated_items": out.truncated_items,
                                "policy_flags": out.invocation.policy_flags,
                                "warnings": out.invocation.warnings,
                                "telemetry": telemetry,
                            });
                            Some((
                                out.slot_id,
                                "proof audit",
                                out.record.verdict.to_string(),
                                out.record.meta_summary(),
                                out.record.summary,
                                out.record.verdict.is_blocking(),
                                out.invocation.warnings,
                                row,
                            ))
                        }
                    })
            }
        };
        let outcome = match step_res {
            Ok(v) => v,
            Err(err) => {
                if args.json {
                    let err_telemetry = telemetry_from_error(
                        task_type,
                        Some(&drv_name),
                        Some(drv_cfg),
                        model_requested.as_deref(),
                        Some(effort),
                        &err,
                    );
                    let payload = serde_json::json!({
                        "schema_version": CLI_JSON_SCHEMA_VERSION,
                        "ok": false,
                        "task_type": task_type,
                        "slug": insp.slug,
                        "kind": kind_str,
                        "blocked": blocked,
                        "results": json_rows,
                        "failed_slot": slot_id,
                        "error_kind": classify_error_kind(&err),
                        "error": format!("{err:#}"),
                        "telemetry": err_telemetry,
                    });
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                    return Err(anyhow::Error::new(CliQuietExit { code: 1 }));
                }
                return Err(err);
            }
        };
        let Some((sid, label, verdict, meta, summary, is_blocking, warnings, row)) = outcome else {
            if !args.json {
                let cancel_label = match kind {
                    SlotAuditKind::Fidelity => "Statement fidelity",
                    SlotAuditKind::Proof => "Slot proof audit",
                };
                println!("{cancel_label} cancelled on `{slot_id}`.");
            }
            break;
        };
        if args.json {
            json_rows.push(row);
        } else {
            for w in &warnings {
                eprintln!("[warn] {w}");
            }
            println!("Slot `{sid}` {label}: {verdict} ({meta})");
            if !summary.trim().is_empty() {
                println!("  summary: {}", summary.trim());
            }
        }
        if is_blocking {
            blocked += 1;
        }
    }
    if args.json {
        let payload = serde_json::json!({
            "schema_version": CLI_JSON_SCHEMA_VERSION,
            "slug": insp.slug,
            "kind": kind_str,
            "blocked": blocked,
            "results": json_rows,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    }
    if blocked > 0 {
        if args.json {
            return Err(anyhow::Error::new(CliQuietExit { code: 1 }));
        }
        let what = match kind {
            SlotAuditKind::Fidelity => "blocking statement fidelity drift",
            SlotAuditKind::Proof => "blocking proof audit findings",
        };
        bail!("{blocked} slot(s) reported {what}");
    }
    Ok(())
}

pub(crate) async fn run_manuscript_fidelity_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
) -> Result<()> {
    run_manuscript_slot_audit_command(cli_root, args, SlotAuditKind::Fidelity).await
}

pub(crate) async fn run_manuscript_audit_proof_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
) -> Result<()> {
    run_manuscript_slot_audit_command(cli_root, args, SlotAuditKind::Proof).await
}

fn read_opt_stdin(explicit_stdin: bool, has_verdict: bool) -> Result<Option<String>> {
    use std::io::IsTerminal;
    let should_read = explicit_stdin || (!has_verdict && !std::io::stdin().is_terminal());
    if !should_read {
        return Ok(None);
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("failed reading referee output from stdin")?;
    Ok(Some(buf))
}

fn run_manuscript_slot_record_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRecordArgs,
    kind: SlotAuditKind,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let raw_stdin = read_opt_stdin(args.stdin, args.verdict.is_some())?;
    let input = ManualSlotRecordInput {
        verdict_override: args.verdict.as_deref(),
        raw_output: raw_stdin.as_deref(),
        summary: args.summary.as_deref(),
        notes: args.notes.as_deref(),
        driver: &args.reviewer,
        model: args.model.as_deref(),
        effort: args.effort.as_deref(),
    };
    let (label, slot_id, verdict_str, meta) = match kind {
        SlotAuditKind::Fidelity => {
            let (slot_id, rec) = record_slot_fidelity(&ws, &ws_eval, &insp, &args.slot, &input)?;
            (
                "statement fidelity",
                slot_id,
                rec.verdict.to_string(),
                rec.meta_summary(),
            )
        }
        SlotAuditKind::Proof => {
            let (slot_id, rec) = record_slot_proof_audit(&ws, &ws_eval, &insp, &args.slot, &input)?;
            (
                "proof audit",
                slot_id,
                rec.verdict.to_string(),
                rec.meta_summary(),
            )
        }
    };
    println!(
        "Recorded {label} for `{}` slot `{slot_id}`: {verdict_str} ({meta})",
        insp.slug,
    );
    Ok(())
}

pub(crate) fn run_manuscript_record_fidelity_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRecordArgs,
) -> Result<()> {
    run_manuscript_slot_record_command(cli_root, args, SlotAuditKind::Fidelity)
}

pub(crate) fn run_manuscript_record_proof_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRecordArgs,
) -> Result<()> {
    run_manuscript_slot_record_command(cli_root, args, SlotAuditKind::Proof)
}
