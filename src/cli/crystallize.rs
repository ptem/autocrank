use crate::cli::resolve_root;
use crate::crystallize::{
    CrystallizeDraft, CrystallizeOpts, CrystallizePlan, apply_plan, load_staged_plan, preview_plan,
    save_staged_plan, stage_plan_from_draft,
};
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum CrystallizeAction {
    /// Compute SHA-256 preconditions for a draft JSON plan and stage it for Lab review
    Stage {
        /// Path to draft JSON file (use `-` to read from stdin)
        plan: PathBuf,
        /// Emit the staged CrystallizePlan JSON to stdout
        #[arg(long)]
        json: bool,
    },
    /// Validate a staged or explicit CrystallizePlan and print row diffs, blockers, and affected dependents
    Preview {
        /// Thread slug (used with --trail to load a staged plan) or path to a plan JSON file
        target: String,
        /// Trail filename under notes/ when target is a thread slug
        #[arg(long)]
        trail: Option<String>,
        /// Emit machine-readable JSON preview
        #[arg(long)]
        json: bool,
    },
    /// Atomically apply a validated CrystallizePlan to cards/, checks/, and the originating trail
    Apply {
        /// Thread slug (used with --trail to load a staged plan) or path to a plan JSON file
        target: String,
        /// Trail filename under notes/ when target is a thread slug
        #[arg(long)]
        trail: Option<String>,
        /// Emit machine-readable JSON receipt
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn run_crystallize_command(
    root: Option<PathBuf>,
    action: CrystallizeAction,
) -> Result<()> {
    let root = resolve_root(root)?;
    let ws = Workspace::load(&root)?;
    match action {
        CrystallizeAction::Stage { plan, json } => run_stage(&ws, &plan, json),
        CrystallizeAction::Preview {
            target,
            trail,
            json,
        } => {
            let loaded = load_plan_arg(&ws, &target, trail.as_deref())?;
            let preview = preview_plan(&ws, &loaded, CrystallizeOpts::default())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&preview)?);
            } else {
                print_preview_text(&preview);
            }
            if preview.has_blockers() {
                bail!("crystallize preview reported blockers");
            }
            Ok(())
        }
        CrystallizeAction::Apply {
            target,
            trail,
            json,
        } => {
            let loaded = load_plan_arg(&ws, &target, trail.as_deref())?;
            let receipt = apply_plan(&ws, &loaded, CrystallizeOpts::default())?;
            let _ = crate::crystallize::dismiss_staged_plan(
                &ws.root,
                &loaded.thread,
                &loaded.trail_file,
            );
            if json {
                println!("{}", serde_json::to_string_pretty(&receipt)?);
            } else {
                println!(
                    "Crystallized `{}/{}`: {} created, {} updated, {} check(s) attached.",
                    receipt.thread,
                    receipt.trail_file,
                    receipt.created_cards.len(),
                    receipt.updated_cards.len(),
                    receipt.attached_checks.len()
                );
                for chk in &receipt.attached_checks {
                    if chk.needs_adversarial_falsification {
                        println!(
                            "  - `{}` bound on `{}` as `sanity` (independent snapshot; needs adversarial falsification check)",
                            chk.dest_path, chk.card
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

fn run_stage(ws: &Workspace, plan_path: &PathBuf, json: bool) -> Result<()> {
    let raw = if plan_path.as_os_str() == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        fs::read_to_string(plan_path)
            .with_context(|| format!("failed to read draft plan {}", plan_path.display()))?
    };
    let draft: CrystallizeDraft =
        serde_json::from_str(&raw).context("invalid CrystallizeDraft JSON")?;
    let staged = stage_plan_from_draft(ws, draft)?;
    let saved_path = save_staged_plan(&ws.root, &staged)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&staged)?);
    } else {
        println!(
            "Staged {} row(s) for `{}/{}` at {}",
            staged.rows.len(),
            staged.thread,
            staged.trail_file,
            saved_path.display()
        );
    }
    Ok(())
}

fn load_plan_arg(ws: &Workspace, target: &str, trail: Option<&str>) -> Result<CrystallizePlan> {
    if let Some(tfile) = trail {
        return load_staged_plan(&ws.root, target, tfile)?
            .ok_or_else(|| anyhow!("no staged CrystallizePlan found for `{target}/{tfile}`"));
    }
    let p = PathBuf::from(target);
    if p.is_file() {
        let raw = fs::read_to_string(&p)
            .with_context(|| format!("failed to read plan {}", p.display()))?;
        if let Ok(plan) = serde_json::from_str::<CrystallizePlan>(&raw) {
            return Ok(plan);
        }
        let draft: CrystallizeDraft = serde_json::from_str(&raw)
            .context("expected CrystallizePlan or CrystallizeDraft JSON")?;
        return stage_plan_from_draft(ws, draft);
    }
    bail!(
        "target `{target}` is not an existing JSON file; pass `--trail <filename>` to load a staged plan for a thread"
    )
}

fn print_preview_text(preview: &crate::crystallize::CrystallizePreview) {
    println!(
        "Crystallize preview for `{}/{}` ({} row(s)):",
        preview.thread,
        preview.trail_file,
        preview.rows.len()
    );
    for s in &preview.stale_preconditions {
        println!("  [STALE] {s}");
    }
    for b in &preview.blockers {
        println!("  [BLOCK] {b}");
    }
    for r in &preview.rows {
        let status = if r.blockers.is_empty() { "OK" } else { "BLOCK" };
        println!("  [{status}] #{} {} {}", r.index + 1, r.action, r.target);
        for b in &r.blockers {
            println!("      blocker: {b}");
        }
        for w in &r.warnings {
            println!("      warning: {w}");
        }
        if !r.stale_downstream.is_empty() {
            println!("      will stale: {}", r.stale_downstream.join(", "));
        }
    }
}
