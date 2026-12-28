use crate::cli::{
    parse_effort_flag, parse_optional_effort_flag, resolve_driver_name, resolve_for_card_arg,
    resolve_root,
};
use crate::cook::{
    CookOptions, format_cook_diff_report, inspect_cook_branch, merge_cook_branch, run_cook,
};
use crate::drivers::load_drivers;
use crate::merkle::CardKey;
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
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

pub(crate) struct CookCliArgs {
    pub action: Option<CookAction>,
    pub thread: Option<String>,
    pub claim: Option<String>,
    pub for_card: Option<String>,
    pub max_steps: usize,
    pub step_timeout_secs: u64,
    pub dev_driver: Option<String>,
    pub referee_driver: Option<String>,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: Option<String>,
    pub referee_effort: Option<String>,
    pub second_opinion_driver: Option<String>,
    pub second_opinion_model: Option<String>,
    pub second_opinion_effort: Option<String>,
    pub allow_unattended: bool,
    pub allow_api_billing: bool,
}

pub(crate) async fn run_cook_command(cli_root: Option<PathBuf>, args: CookCliArgs) -> Result<()> {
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
    } = args;

    if let Some(cook_action) = action {
        let root = resolve_root(cli_root)?;
        match cook_action {
            CookAction::Diff { branch, stat } => {
                let insp = inspect_cook_branch(&root, &branch, !stat).await?;
                print!("{}", format_cook_diff_report(&insp));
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
    let branch = run_cook(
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
            allow_api_billing: allow_api_billing
                || eff.driver_billing == crate::settings::DriverBillingMode::AllowApiKey
                || crate::settings::allow_api_billing_env(),
        },
        None,
    )
    .await?;
    println!("Cook finished on branch `{branch}`");
    Ok(())
}
