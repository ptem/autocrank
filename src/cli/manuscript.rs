use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::manuscript::{
    ManuscriptVerdict, load_manuscript_receipt, run_manuscript_prechecks_for_path,
    verify_manuscript,
};
use crate::merkle::sha256_file;
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum ManuscriptAction {
    /// Run zero-token deterministic pre-checks on a standalone .tex/.typ manuscript
    Precheck {
        thread: String,
        /// Path relative to the thread directory (e.g. notes/paper.tex)
        path: String,
    },
    /// Run standalone whole-manuscript seam verification (no claim-card side context)
    Verify {
        thread: String,
        /// Path relative to the thread directory (e.g. notes/paper.tex)
        path: String,
        /// Driver name from drivers.toml (defaults to project.toml default_referee_driver)
        #[arg(long)]
        driver: Option<String>,
        /// Optional model override for the referee driver
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
        #[arg(long)]
        effort: Option<String>,
        /// Bypass deterministic pre-check blockers and invoke the LLM referee anyway
        #[arg(long)]
        skip_prechecks: bool,
    },
    /// Show the latest content-hashed verification status for a manuscript
    Status { thread: String, path: String },
}

pub(crate) async fn run_manuscript_command(
    cli_root: Option<PathBuf>,
    action: ManuscriptAction,
) -> Result<()> {
    match action {
        ManuscriptAction::Precheck { thread, path } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let td = ws
                .threads
                .get(&thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            let abs = crate::workspace::safe_join(&td.dir, &path)?;
            let raw = std::fs::read_to_string(&abs)?;
            let pre = run_manuscript_prechecks_for_path(&raw, &path, Some(&ws), Some(td));
            for b in &pre.blockers {
                println!("[BLOCKER:{}] {}", b.code, b.message);
            }
            for w in &pre.warnings {
                println!("[WARN:{}] {}", w.code, w.message);
            }
            if pre.has_blockers() {
                bail!(
                    "manuscript pre-check failed with {} blocker(s)",
                    pre.blockers.len()
                );
            }
            println!(
                "OK: manuscript pre-checks passed ({} chars / {} budget, {} warning(s)).",
                pre.body_chars,
                pre.char_budget,
                pre.warnings.len()
            );
        }
        ManuscriptAction::Verify {
            thread,
            path,
            driver,
            model,
            effort,
            skip_prechecks,
        } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let eff = crate::settings::load_effective_settings(&ws);
            let drv = resolve_driver_name(driver, eff.default_referee_driver);
            let eff_level =
                parse_effort_flag("--effort", effort.as_deref(), eff.default_referee_effort)?;
            let (pre, receipt, inv) = verify_manuscript(
                &ws,
                &thread,
                &path,
                &drv,
                model.as_deref(),
                eff_level,
                skip_prechecks,
            )
            .await?;
            if let Some(ref inv) = inv {
                for w in &inv.warnings {
                    eprintln!("[warn] {w}");
                }
            }
            println!(
                "Manuscript `{thread}/{path}` (sha {}) -> {} [{}]",
                &receipt.file_hash[..7.min(receipt.file_hash.len())],
                receipt.verdict,
                receipt.reviewer
            );
            if !pre.warnings.is_empty() {
                println!("Pre-check warnings: {}", pre.warnings.len());
            }
            if !receipt.must_fix.is_empty() {
                println!("MUST_FIX:");
                for m in &receipt.must_fix {
                    println!("  - {m}");
                }
            }
            if !receipt.ignorable.is_empty() {
                println!("IGNORABLE (non-blocking):");
                for ig in &receipt.ignorable {
                    println!("  - {ig}");
                }
            }
            if !receipt.summary.trim().is_empty() {
                println!("Summary:\n{}", receipt.summary.trim());
            }
            if receipt.verdict != ManuscriptVerdict::Pass {
                bail!("manuscript verification did not pass ({})", receipt.verdict);
            }
        }
        ManuscriptAction::Status { thread, path } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let td = ws
                .threads
                .get(&thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            let abs = crate::workspace::safe_join(&td.dir, &path)?;
            let cur_hash = sha256_file(&abs);
            match load_manuscript_receipt(&root, &thread, &path) {
                None => {
                    println!("No manuscript verification receipt recorded for `{thread}/{path}`.")
                }
                Some(rec) => {
                    let fresh = cur_hash
                        .as_deref()
                        .is_some_and(|h| !h.is_empty() && rec.file_hash == h);
                    println!(
                        "Manuscript `{thread}/{path}`: {} ({}) by {} at {}",
                        rec.verdict,
                        if fresh {
                            "current"
                        } else {
                            "STALE - edited since verify"
                        },
                        rec.reviewer,
                        rec.verified_at.format("%Y-%m-%d %H:%M UTC")
                    );
                    if !rec.must_fix.is_empty() {
                        println!("MUST_FIX ({}):", rec.must_fix.len());
                        for m in &rec.must_fix {
                            println!("  - {m}");
                        }
                    }
                    if !rec.ignorable.is_empty() {
                        println!("IGNORABLE ({}):", rec.ignorable.len());
                        for ig in &rec.ignorable {
                            println!("  - {ig}");
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
