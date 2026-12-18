use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::drivers::load_drivers;
use crate::manuscript::{
    ManualSlotRecordInput, SlotAuditExecOptions, SlotFidelityRunResult, SlotFidelityState,
    SlotProofRunResult, SlotProofState, evaluate_all_slot_audits, inspect_manuscript,
    load_manuscript_slot_receipts, record_slot_fidelity, record_slot_proof_audit, resolve_slot_id,
    run_slot_fidelity_with_driver, run_slot_proof_audit_with_driver,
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

pub(crate) async fn run_manuscript_fidelity_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let eff = crate::settings::load_effective_settings(&ws);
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
        let receipts = load_manuscript_slot_receipts(&ws.root, &insp.slug);
        let evals = evaluate_all_slot_audits(&ws, &ws_eval, &insp, &receipts);
        evals
            .into_iter()
            .filter(|(_, ev)| {
                ev.statement_needs_audit
                    && !matches!(
                        ev.statement_state,
                        SlotFidelityState::Current(
                            crate::manuscript::SlotFidelityVerdict::Equivalent
                        )
                    )
            })
            .map(|(sid, _)| sid)
            .collect()
    } else if let Some(ref raw_slot) = args.slot {
        vec![resolve_slot_id(&insp, raw_slot)?]
    } else {
        bail!("pass either `<slot>` or `--all-modified`");
    };

    if targets.is_empty() {
        println!(
            "No locally modified slots in `{}` require statement fidelity checks.",
            insp.slug
        );
        return Ok(());
    }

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
    };
    let mut blocked = 0usize;
    for slot_id in &targets {
        match run_slot_fidelity_with_driver(&ws, &ws_eval, &insp, slot_id, &exec_opts).await? {
            SlotFidelityRunResult::Cancelled => {
                println!("Statement fidelity cancelled on `{slot_id}`.");
                break;
            }
            SlotFidelityRunResult::Completed(out) => {
                for w in &out.invocation.warnings {
                    eprintln!("[warn] {w}");
                }
                println!(
                    "Slot `{}` statement fidelity: {} ({})",
                    out.slot_id,
                    out.record.verdict,
                    out.record.meta_summary()
                );
                if !out.record.summary.trim().is_empty() {
                    println!("  summary: {}", out.record.summary.trim());
                }
                if out.record.verdict.is_blocking() {
                    blocked += 1;
                }
            }
        }
    }
    if blocked > 0 {
        bail!("{blocked} slot(s) reported blocking statement fidelity drift");
    }
    Ok(())
}

pub(crate) async fn run_manuscript_audit_proof_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRunArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let eff = crate::settings::load_effective_settings(&ws);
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
        let receipts = load_manuscript_slot_receipts(&ws.root, &insp.slug);
        let evals = evaluate_all_slot_audits(&ws, &ws_eval, &insp, &receipts);
        evals
            .into_iter()
            .filter(|(_, ev)| {
                ev.proof_needs_audit
                    && !matches!(
                        ev.proof_state,
                        SlotProofState::Current(crate::manuscript::SlotProofVerdict::Pass)
                    )
            })
            .map(|(sid, _)| sid)
            .collect()
    } else if let Some(ref raw_slot) = args.slot {
        vec![resolve_slot_id(&insp, raw_slot)?]
    } else {
        bail!("pass either `<slot>` or `--all-modified`");
    };

    if targets.is_empty() {
        println!(
            "No locally modified slots in `{}` require proof audits.",
            insp.slug
        );
        return Ok(());
    }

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
    };
    let mut blocked = 0usize;
    for slot_id in &targets {
        match run_slot_proof_audit_with_driver(&ws, &ws_eval, &insp, slot_id, &exec_opts).await? {
            SlotProofRunResult::Cancelled => {
                println!("Slot proof audit cancelled on `{slot_id}`.");
                break;
            }
            SlotProofRunResult::Completed(out) => {
                for w in &out.invocation.warnings {
                    eprintln!("[warn] {w}");
                }
                println!(
                    "Slot `{}` proof audit: {} ({})",
                    out.slot_id,
                    out.record.verdict,
                    out.record.meta_summary()
                );
                if !out.record.summary.trim().is_empty() {
                    println!("  summary: {}", out.record.summary.trim());
                }
                if out.record.verdict.is_blocking() {
                    blocked += 1;
                }
            }
        }
    }
    if blocked > 0 {
        bail!("{blocked} slot(s) reported blocking proof audit findings");
    }
    Ok(())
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

pub(crate) fn run_manuscript_record_fidelity_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRecordArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let raw_stdin = read_opt_stdin(args.stdin, args.verdict.is_some())?;
    let (slot_id, rec) = record_slot_fidelity(
        &ws,
        &ws_eval,
        &insp,
        &args.slot,
        &ManualSlotRecordInput {
            verdict_override: args.verdict.as_deref(),
            raw_output: raw_stdin.as_deref(),
            summary: args.summary.as_deref(),
            notes: args.notes.as_deref(),
            driver: &args.reviewer,
            model: args.model.as_deref(),
            effort: args.effort.as_deref(),
        },
    )?;
    println!(
        "Recorded statement fidelity for `{}` slot `{slot_id}`: {} ({})",
        insp.slug,
        rec.verdict,
        rec.meta_summary()
    );
    Ok(())
}

pub(crate) fn run_manuscript_record_proof_command(
    cli_root: Option<PathBuf>,
    args: ManuscriptSlotAuditRecordArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let raw_stdin = read_opt_stdin(args.stdin, args.verdict.is_some())?;
    let (slot_id, rec) = record_slot_proof_audit(
        &ws,
        &ws_eval,
        &insp,
        &args.slot,
        &ManualSlotRecordInput {
            verdict_override: args.verdict.as_deref(),
            raw_output: raw_stdin.as_deref(),
            summary: args.summary.as_deref(),
            notes: args.notes.as_deref(),
            driver: &args.reviewer,
            model: args.model.as_deref(),
            effort: args.effort.as_deref(),
        },
    )?;
    println!(
        "Recorded proof audit for `{}` slot `{slot_id}`: {} ({})",
        insp.slug,
        rec.verdict,
        rec.meta_summary()
    );
    Ok(())
}
