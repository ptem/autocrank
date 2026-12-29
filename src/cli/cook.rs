use crate::cli::telemetry::{
    CLI_JSON_SCHEMA_VERSION, CliQuietExit, emit_audit_json_error, wrap_json_command_result,
};
use crate::cli::{
    parse_effort_flag, parse_optional_effort_flag, resolve_driver_name, resolve_for_card_arg,
    resolve_root,
};
use crate::cook::{
    CookEmitStderrGuard, CookOptions, CookPhase, EXIT_CODE_BUDGET_EXHAUSTED,
    format_cook_diff_report, inspect_cook_branch, merge_cook_branch, run_cook_outcome,
};
use crate::drivers::load_drivers;
use crate::merkle::CardKey;
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum CookAction {
    /// Inspect summary, drift/tamper checks, and unified diff for a cook branch
    Diff {
        /// Local git branch name (e.g. cook/main/20261211-120000)
        branch: String,
        /// Show only summary, touched cards, integrity findings, and diffstat (omit full patch)
        #[arg(long)]
        stat: bool,
        /// Emit structured JSON output to stdout
        #[arg(long)]
        json: bool,
    },
    /// Safely merge a cook branch into the current workspace (auto-merges .evidence/ and TOMLs)
    Merge {
        /// Local git branch name (e.g. cook/main/20261211-120000)
        branch: String,
        /// Explicitly accept statement, convention, source, or check drift after reviewing `cook diff`
        #[arg(long)]
        accept_drift: bool,
        /// Preserve the local branch after merging instead of deleting it
        #[arg(long)]
        keep_branch: bool,
    },
}

#[derive(Args)]
pub(crate) struct CookCliArgs {
    #[command(subcommand)]
    pub action: Option<CookAction>,
    #[arg(long, required_unless_present = "for_card")]
    pub thread: Option<String>,
    #[arg(long, conflicts_with = "for_card")]
    pub claim: Option<String>,
    /// Restrict cooking to `<card>` or `<thread>/<card>` and its prerequisites (cross-thread bottom-up)
    #[arg(long = "for", value_name = "CARD", conflicts_with = "claim")]
    pub for_card: Option<String>,
    #[arg(long, default_value_t = 4)]
    pub max_steps: usize,
    #[arg(long, default_value_t = 1200)]
    pub step_timeout_secs: u64,
    /// Driver for falsify/develop steps (defaults to project.toml default_dev_driver)
    #[arg(long)]
    pub dev_driver: Option<String>,
    /// Driver for fresh-context referee steps (defaults to project.toml default_referee_driver)
    #[arg(long)]
    pub referee_driver: Option<String>,
    /// Optional model override for dev/fixer steps
    #[arg(long)]
    pub dev_model: Option<String>,
    /// Optional model override for referee steps
    #[arg(long)]
    pub referee_model: Option<String>,
    /// Reasoning effort for dev/fixer steps: low | medium | high | max
    #[arg(long)]
    pub dev_effort: Option<String>,
    /// Reasoning effort for referee steps: low | medium | high | max
    #[arg(long)]
    pub referee_effort: Option<String>,
    /// Optional independent second-opinion referee driver run automatically when primary
    /// returns PASS on a card with prior GAP/FAIL attempts
    #[arg(long)]
    pub second_opinion_driver: Option<String>,
    /// Optional model override for second-opinion referee steps
    #[arg(long, requires = "second_opinion_driver")]
    pub second_opinion_model: Option<String>,
    /// Reasoning effort for second-opinion referee steps: low | medium | high | max
    #[arg(long, requires = "second_opinion_driver")]
    pub second_opinion_effort: Option<String>,
    /// Grant one-time workspace consent for unattended worker tool permissions (saved in machine-local repo settings)
    #[arg(long)]
    pub allow_unattended: bool,
    /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
    #[arg(long)]
    pub allow_api_billing: bool,
    /// Stop cleanly (exit code 3) once raw billed tokens reach this ceiling across dev and referee turns
    #[arg(long)]
    pub max_tokens: Option<u64>,
    /// Stop cleanly (exit code 3) once estimated USD spend reaches this ceiling (requires `[pricing.<model>]` in local settings)
    #[arg(long = "max-cost")]
    pub max_cost_usd: Option<f64>,
    /// Emit structured JSON summary to stdout (routes human progress logs to stderr)
    #[arg(long)]
    pub json: bool,
}

pub(crate) async fn run_cook_command(cli_root: Option<PathBuf>, args: CookCliArgs) -> Result<()> {
    let (json, task_type) = match &args.action {
        Some(CookAction::Diff { json, .. }) => (*json, "cook_diff"),
        Some(CookAction::Merge { .. }) => (false, "cook_merge"),
        None => (args.json, "cook"),
    };
    wrap_json_command_result(
        json,
        task_type,
        run_cook_command_inner(cli_root, args).await,
    )
}

async fn run_cook_command_inner(cli_root: Option<PathBuf>, args: CookCliArgs) -> Result<()> {
    let CookCliArgs {
        action,
        thread,
        claim,
        for_card,
        max_steps,
        step_timeout_secs,
        dev_driver,
        referee_driver,
        dev_model,
        referee_model,
        dev_effort,
        referee_effort,
        second_opinion_driver,
        second_opinion_model,
        second_opinion_effort,
        allow_unattended,
        allow_api_billing,
        max_tokens,
        max_cost_usd,
        json,
    } = args;

    if let Some(cook_action) = action {
        let root = resolve_root(cli_root)?;
        match cook_action {
            CookAction::Diff { branch, stat, json } => {
                let insp = inspect_cook_branch(&root, &branch, !stat).await?;
                if json {
                    let payload = serde_json::json!({
                        "schema_version": CLI_JSON_SCHEMA_VERSION,
                        "inspection": insp,
                    });
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                } else {
                    print!("{}", format_cook_diff_report(&insp));
                }
            }
            CookAction::Merge {
                branch,
                accept_drift,
                keep_branch,
            } => {
                let outcome = merge_cook_branch(&root, &branch, accept_drift, keep_branch).await?;
                println!(
                    "Merged `{branch}`: {}{}",
                    outcome.message,
                    if outcome.kept_branch {
                        " (branch kept)"
                    } else {
                        ""
                    }
                );
                if !outcome.accepted_revisions.is_empty() {
                    let list: Vec<String> = outcome
                        .accepted_revisions
                        .iter()
                        .map(|(t, c)| format!("{t}/{c}"))
                        .collect();
                    println!(
                        "Recorded accepted statement revision history for: {}",
                        list.join(", ")
                    );
                }
            }
        }
        return Ok(());
    }

    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let resolved_for: Option<CardKey> = match for_card.as_deref() {
        Some(raw_for) => Some(resolve_for_card_arg(&ws, thread.as_deref(), raw_for, true)?),
        None => None,
    };
    let thread = match resolved_for.as_ref() {
        Some(tk) => tk.thread.clone(),
        None => thread.ok_or_else(|| {
            anyhow!(
                "missing `--thread <THREAD>` or `--for <CARD>` (or use `autocrank cook diff|merge <branch>`)"
            )
        })?,
    };
    let eff = crate::settings::load_effective_settings(&ws);
    let allow_api_billing = crate::cli::resolve_allow_api_billing_cli(&eff, allow_api_billing)?;
    let dev = resolve_driver_name(dev_driver, eff.default_dev_driver);
    let ref_d = resolve_driver_name(referee_driver, eff.default_referee_driver);
    let dev_eff = parse_effort_flag(
        "--dev-effort",
        dev_effort.as_deref(),
        eff.default_dev_effort,
    )?;
    let ref_eff = parse_effort_flag(
        "--referee-effort",
        referee_effort.as_deref(),
        eff.default_referee_effort,
    )?;
    let so_eff =
        parse_optional_effort_flag("--second-opinion-effort", second_opinion_effort.as_deref())?;
    let drivers = load_drivers(&root)?;
    let dev_cfg = drivers
        .drivers
        .get(&dev)
        .ok_or_else(|| anyhow!("unknown dev driver `{dev}`"))?;
    if !drivers.drivers.contains_key(&ref_d) {
        bail!("unknown referee driver `{ref_d}`");
    }
    if let Some(ref so_name) = second_opinion_driver
        && !drivers.drivers.contains_key(so_name)
    {
        bail!("unknown second-opinion driver `{so_name}`");
    }
    if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_cfg)
        && !eff.allow_unattended_workers
    {
        if allow_unattended {
            let saved = crate::settings::grant_repo_unattended_workers(&root)?;
            eprintln!(
                "Enabled unattended worker permissions (`{flag_desc}`) in {}",
                saved.display()
            );
        } else if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
            eprint!(
                "Unattended cook passes `{flag_desc}` inside an isolated git worktree so the agent can edit cards and run checks without prompts.\nAllow unattended worker permissions for this workspace in machine-local settings? [y/N] "
            );
            let _ = std::io::stderr().flush();
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            let ans = answer.trim().to_ascii_lowercase();
            if ans == "y" || ans == "yes" {
                let saved = crate::settings::grant_repo_unattended_workers(&root)?;
                eprintln!(
                    "Saved unattended worker consent in {} (change anytime in /settings).",
                    saved.display()
                );
            } else {
                bail!("Aborted: unattended worker permissions were not granted.");
            }
        } else {
            bail!(
                "Unattended worker permissions are not enabled for this workspace (`{flag_desc}`). Pass `--allow-unattended` once to opt in via machine-local settings, or enable it in /settings."
            );
        }
    }
    let _stderr_guard = json.then(CookEmitStderrGuard::enter);
    let dev_for_err = dev.clone();
    let dev_model_for_err = dev_model.clone();
    let outcome = match run_cook_outcome(
        &root,
        CookOptions {
            thread,
            claim,
            for_target: resolved_for,
            max_steps,
            step_timeout_secs,
            dev_driver: dev,
            referee_driver: ref_d,
            dev_model,
            referee_model,
            dev_effort: dev_eff,
            referee_effort: ref_eff,
            second_opinion_driver,
            second_opinion_model,
            second_opinion_effort: so_eff,
            allow_api_billing,
            max_tokens,
            max_cost_usd,
        },
        None,
    )
    .await
    {
        Ok(o) => o,
        Err(e) if json => {
            return Err(emit_audit_json_error(
                "cook",
                Some(&dev_for_err),
                Some(dev_cfg),
                dev_model_for_err.as_deref(),
                Some(dev_eff),
                &e,
            ));
        }
        Err(e) => return Err(e),
    };
    let budget_exhausted = outcome.final_phase == CookPhase::BudgetExhausted;
    if json {
        let payload = serde_json::json!({
            "schema_version": CLI_JSON_SCHEMA_VERSION,
            "ok": !budget_exhausted,
            "outcome": outcome,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else if budget_exhausted {
        eprintln!(
            "Cook halted on branch `{}`: {}",
            outcome.branch, outcome.summary
        );
    } else {
        println!("Cook finished on branch `{}`", outcome.branch);
    }
    if budget_exhausted {
        return Err(anyhow::Error::new(CliQuietExit {
            code: EXIT_CODE_BUDGET_EXHAUSTED,
        }));
    }
    Ok(())
}
