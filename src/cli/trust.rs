use crate::cli::{require_human_tty, resolve_root};
use crate::settings::{
    CommandTrustStatus, approve_workspace_commands, inspect_workspace_trust, revoke_workspace_trust,
};
use crate::workspace::Workspace;
use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum TrustAction {
    /// Inspect runner and PDF compiler commands declared in project.toml and thread.toml
    Show {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Approve custom runner and PDF compiler commands declared by this workspace in machine-local trust.toml
    Approve,
    /// Revoke all machine-local custom command approvals for this workspace
    Revoke,
}

pub(crate) fn run_trust_command(cli_root: Option<PathBuf>, action: TrustAction) -> Result<()> {
    let root = resolve_root(cli_root)?;
    match action {
        TrustAction::Show { json } => {
            let ws = Workspace::load(&root)?;
            let rep = inspect_workspace_trust(&ws);
            if json {
                let entries: Vec<serde_json::Value> = rep
                    .entries
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "scope": e.scope,
                            "kind": e.kind,
                            "key": e.key,
                            "argv": e.argv,
                            "status": e.status.label(),
                            "bypasses_sandbox": e.sandbox_wrapper.is_some(),
                            "sandbox_wrapper": e.sandbox_wrapper,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "trust_file": rep.trust_path.as_ref().map(|p| p.display().to_string()),
                        "untrusted_count": rep.untrusted_count(),
                        "entries": entries,
                    }))?
                );
                return Ok(());
            }
            if let Some(ref tp) = rep.trust_path {
                println!("Trust store: {}", tp.display());
            }
            if rep.entries.is_empty() {
                println!("No runners or PDF compilers configured.");
                return Ok(());
            }
            for e in &rep.entries {
                let tag = match e.status {
                    CommandTrustStatus::SafeDefault => "SAFE     ",
                    CommandTrustStatus::Trusted => "TRUSTED  ",
                    CommandTrustStatus::Untrusted => "UNTRUSTED",
                };
                let bypass_tag = e
                    .sandbox_wrapper
                    .as_deref()
                    .map(|w| format!(" [BYPASSES SANDBOX: {w}]"))
                    .unwrap_or_default();
                println!(
                    "  [{tag}]{bypass_tag} ({}) {} `{}` = {}",
                    e.scope,
                    e.kind,
                    e.key,
                    e.argv.join(" ")
                );
            }
            if rep.untrusted_count() > 0 {
                println!(
                    "\n{} untrusted custom command(s). Inspect above and run `autocrank trust approve` to allow them on this machine.",
                    rep.untrusted_count()
                );
            }
            Ok(())
        }
        TrustAction::Approve => {
            require_human_tty("trust approve")?;
            let ws = Workspace::load(&root)?;
            let approval = approve_workspace_commands(&ws)?;
            if approval.approved.is_empty() {
                println!("All configured runners and PDF compilers are already safe or trusted.");
                return Ok(());
            }
            println!(
                "Approved {} custom command(s) in {}:",
                approval.approved.len(),
                approval.trust_path.display()
            );
            for e in &approval.approved {
                let bypass_tag = e
                    .sandbox_wrapper
                    .as_deref()
                    .map(|w| format!(" [BYPASSES SANDBOX: {w}]"))
                    .unwrap_or_default();
                println!(
                    "  [TRUSTED]{bypass_tag} ({}) {} `{}` = {}",
                    e.scope,
                    e.kind,
                    e.key,
                    e.argv.join(" ")
                );
            }
            Ok(())
        }
        TrustAction::Revoke => {
            require_human_tty("trust revoke")?;
            if revoke_workspace_trust(&root)? {
                println!("Revoked machine-local command trust approvals for this workspace.");
            } else {
                println!(
                    "No machine-local command trust approvals were recorded for this workspace."
                );
            }
            Ok(())
        }
    }
}
