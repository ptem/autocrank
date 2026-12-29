use super::cards::print_move_outcome_summary;
use super::{ModeArg, resolve_root};
use crate::frontier::compute_next_frontier;
use crate::merkle::evaluate_workspace;
use crate::model::ThreadStatus;
use crate::refactor::{
    ExtractThreadOptions, ThreadEditSpec, edit_thread_config, extract_thread, merge_thread,
    reopen_thread, set_thread_parked, settle_thread, update_thread_exports,
};
use crate::workspace::Workspace;
use crate::workspace_ops::{ThreadSummary, compute_thread_graph, summarize_thread};
use anyhow::{Result, anyhow, bail};
use clap::{Subcommand, ValueEnum};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ThreadStatusArg {
    Active,
    Settled,
    Parked,
}

impl From<ThreadStatusArg> for ThreadStatus {
    fn from(v: ThreadStatusArg) -> Self {
        match v {
            ThreadStatusArg::Active => ThreadStatus::Active,
            ThreadStatusArg::Settled => ThreadStatus::Settled,
            ThreadStatusArg::Parked => ThreadStatus::Parked,
        }
    }
}

#[derive(Subcommand)]
pub(crate) enum ThreadAction {
    /// List all threads in topological order with status, claim/def progress, and interface counts
    List {
        /// Optional status filter: active | settled | parked
        #[arg(long, value_enum)]
        status: Option<ThreadStatusArg>,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show detailed metadata, public interface, and inter-thread dependencies for one thread
    Show {
        thread: String,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Edit thread metadata (`title`, `question`, `mode`, or declared `imports`)
    Edit {
        thread: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        question: Option<String>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// Add a declared foundation thread import (repeatable)
        #[arg(long = "import", alias = "uses")]
        add_imports: Vec<String>,
        /// Remove a declared foundation thread import (repeatable)
        #[arg(long = "unimport")]
        remove_imports: Vec<String>,
    },
    /// Inspect the derived inter-thread dependency graph, topological order, and coupling advisories
    Deps {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Mark (or --remove) explicit public interface export card(s) in `thread.toml`
    Export {
        thread: String,
        #[arg(required = true)]
        cards: Vec<String>,
        /// Remove the specified card(s) from `exports` instead of adding them
        #[arg(long)]
        remove: bool,
    },
    /// Settle a thread as a statement-locked foundation (`status = "settled"`)
    Settle {
        thread: String,
        /// Allow settling even if some active claims do not yet have a passing referee verdict
        #[arg(long)]
        allow_unrefereed: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Reopen a settled thread back to `active` (human-only interactive gate)
    Reopen {
        thread: String,
        /// Also unlock all currently statement-locked active cards in this thread
        #[arg(long)]
        unlock_statements: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Park a thread (`status = "parked"`, hiding it from default workspace frontier)
    Park { thread: String },
    /// Unpark a parked thread back to `active`
    Unpark { thread: String },
    /// Extract card(s) (and optionally their prerequisites) into a new foundation thread
    Extract {
        /// Source thread slug
        thread: String,
        /// Card slug(s) in `<thread>` to extract (marked as initial `exports` of the new thread)
        #[arg(required = true)]
        cards: Vec<String>,
        /// Slug for the new thread to create
        #[arg(long = "into")]
        into_thread: String,
        /// Optional title for the new thread
        #[arg(long)]
        title: Option<String>,
        /// Optional research question for the new thread
        #[arg(long)]
        question: Option<String>,
        /// Optional verification mode (defaults to source thread's mode)
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// Also extract transitive in-thread prerequisites of the selected card(s)
        #[arg(long)]
        with_upstream: bool,
        /// Immediately settle and statement-lock the newly extracted foundation thread
        #[arg(long)]
        settle: bool,
        /// With `--settle`, allow settling even if some extracted claims are unrefereed
        #[arg(long)]
        allow_unrefereed: bool,
        /// Preview the extraction plan without modifying any files
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Merge all cards, exports, imports, and notes from one thread into another
    Merge {
        /// Source thread slug to fold into `<dst>`
        src: String,
        /// Destination thread slug
        dst: String,
        /// Delete `threads/<src>` and `.evidence/<src>` after moving all cards and notes
        #[arg(long)]
        delete_src: bool,
        /// Preview the merge plan without modifying any files
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

fn frontier_counts_by_thread(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in compute_next_frontier(ws, ws_eval, None) {
        *counts.entry(item.thread).or_default() += 1;
    }
    counts
}

fn run_thread_list(
    cli_root: Option<PathBuf>,
    status: Option<ThreadStatusArg>,
    json: bool,
) -> Result<()> {
    let filter_status: Option<ThreadStatus> = status.map(Into::into);
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let tg = compute_thread_graph(&ws);
    let fc = frontier_counts_by_thread(&ws, &ws_eval);
    let items: Vec<ThreadSummary> = tg
        .topo_order
        .iter()
        .filter(|slug| {
            filter_status.is_none_or(|want| {
                ws.threads
                    .get(*slug)
                    .is_some_and(|td| td.config.status == want)
            })
        })
        .filter_map(|slug| summarize_thread(&ws, &ws_eval, &tg, &fc, slug))
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(());
    }
    if items.is_empty() {
        println!("No matching threads.");
        return Ok(());
    }
    for item in &items {
        let status_tag = item.status.tag_suffix();
        let pub_n = item.interface.public_cards.len();
        let exp = if pub_n > 0 {
            format!(" | {pub_n} interface")
        } else {
            String::new()
        };
        let fr = if item.frontier_count > 0 {
            format!(" | {} frontier", item.frontier_count)
        } else {
            String::new()
        };
        println!(
            "  {:<26} ({:<8}){status_tag}  {}{fr}{exp}  {}",
            item.slug,
            item.mode,
            item.progress_label(),
            item.title
        );
    }
    Ok(())
}

fn run_thread_show(cli_root: Option<PathBuf>, thread: &str, json: bool) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    if !ws.threads.contains_key(thread) {
        bail!("unknown thread `{thread}`");
    }
    let ws_eval = evaluate_workspace(&ws);
    let tg = compute_thread_graph(&ws);
    let fc = frontier_counts_by_thread(&ws, &ws_eval);
    let summary = summarize_thread(&ws, &ws_eval, &tg, &fc, thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    println!(
        "Thread `{}` ({}, status: {}): {}",
        summary.slug, summary.mode, summary.status, summary.title
    );
    println!("Question: {}", summary.question);
    println!(
        "Progress: {}{}",
        summary.progress_label(),
        if summary.frontier_count > 0 {
            format!(" ({} on frontier)", summary.frontier_count)
        } else {
            String::new()
        }
    );
    if !summary.interface.explicit_exports.is_empty() {
        println!("Exports: {}", summary.interface.explicit_exports.join(", "));
    }
    if !summary.interface.boundary_cards.is_empty() {
        println!(
            "Used cross-thread: {}",
            summary.interface.boundary_cards.join(", ")
        );
    }
    let up = tg.upstream_of(thread);
    if !up.is_empty() {
        println!("Prerequisite threads:");
        for e in up {
            println!("  <- {} ({})", e.provider, e.summary());
        }
    }
    let down = tg.downstream_of(thread);
    if !down.is_empty() {
        println!("Dependent threads:");
        for e in down {
            println!("  -> {} ({})", e.consumer, e.summary());
        }
    }
    Ok(())
}

fn run_thread_deps(cli_root: Option<PathBuf>, json: bool) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let tg = compute_thread_graph(&ws);
    if json {
        println!("{}", serde_json::to_string_pretty(&tg)?);
        return Ok(());
    }
    println!("Topological order: {}", tg.topo_order.join(" -> "));
    if tg.edges.is_empty() {
        println!("No inter-thread dependencies or declared imports.");
    } else {
        println!("Edges (prerequisite -> dependent):");
        for e in &tg.edges {
            println!("  {} -> {} ({})", e.provider, e.consumer, e.summary());
        }
    }
    let mut mutual_pairs: std::collections::BTreeSet<(&str, &str)> =
        std::collections::BTreeSet::new();
    for mc in &tg.mutual_couplings {
        mutual_pairs.insert((mc.thread_a.as_str(), mc.thread_b.as_str()));
        mutual_pairs.insert((mc.thread_b.as_str(), mc.thread_a.as_str()));
        println!(
            "[WARN] Mutual coupling: {} <-> {} ({} ->, {} <-)",
            mc.thread_a, mc.thread_b, mc.a_to_b_edges, mc.b_to_a_edges
        );
    }
    for (prov, cons) in &tg.back_edges {
        if !mutual_pairs.contains(&(prov.as_str(), cons.as_str())) {
            println!("[WARN] Thread cycle back-edge: {prov} -> {cons}");
        }
    }
    Ok(())
}

pub(crate) fn run_thread_command(cli_root: Option<PathBuf>, action: ThreadAction) -> Result<()> {
    match action {
        ThreadAction::List { status, json } => run_thread_list(cli_root, status, json)?,
        ThreadAction::Show { thread, json } => run_thread_show(cli_root, &thread, json)?,
        ThreadAction::Deps { json } => run_thread_deps(cli_root, json)?,
        ThreadAction::Edit {
            thread,
            title,
            question,
            mode,
            add_imports,
            remove_imports,
        } => {
            if title.is_none()
                && question.is_none()
                && mode.is_none()
                && add_imports.is_empty()
                && remove_imports.is_empty()
            {
                bail!(
                    "nothing to update: pass at least one of --title, --question, --mode, --import, or --unimport"
                );
            }
            let root = resolve_root(cli_root)?;
            let cfg = edit_thread_config(
                &root,
                &thread,
                ThreadEditSpec {
                    title,
                    question,
                    mode: mode.map(Into::into),
                    add_imports,
                    remove_imports,
                },
            )?;
            println!(
                "Updated `threads/{thread}/thread.toml` (mode: {}, status: {}, imports: {})",
                cfg.mode,
                cfg.status,
                if cfg.imports.is_empty() {
                    "none".to_string()
                } else {
                    cfg.imports.join(", ")
                }
            );
        }
        ThreadAction::Export {
            thread,
            cards,
            remove,
        } => {
            let root = resolve_root(cli_root)?;
            let exports = update_thread_exports(&root, &thread, &cards, remove)?;
            if exports.is_empty() {
                println!("Cleared exports on `{thread}`.");
            } else {
                println!("Exports on `{thread}`: {}", exports.join(", "));
            }
        }
        ThreadAction::Settle {
            thread,
            allow_unrefereed,
            json,
        } => {
            let root = resolve_root(cli_root)?;
            let rep = settle_thread(&root, &thread, allow_unrefereed)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
                return Ok(());
            }
            let already = if rep.already_settled {
                " (already settled)"
            } else {
                ""
            };
            println!(
                "Settled thread `{}`{already} ({} newly locked, {} already locked{}).",
                rep.slug,
                rep.newly_locked,
                rep.already_locked,
                if rep.unrefereed_claims.is_empty() {
                    String::new()
                } else {
                    format!(", {} unrefereed", rep.unrefereed_claims.len())
                }
            );
            if !rep.public_exports.is_empty() {
                println!("  Public interface: {}", rep.public_exports.join(", "));
            }
        }
        ThreadAction::Reopen {
            thread,
            unlock_statements,
            json,
        } => {
            crate::cli::require_human_tty("thread reopen")?;
            let root = resolve_root(cli_root)?;
            let rep = reopen_thread(&root, &thread, unlock_statements)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
                return Ok(());
            }
            if unlock_statements {
                println!(
                    "Reopened thread `{}` (unlocked {} active statement(s)).",
                    rep.slug, rep.unlocked_cards
                );
            } else {
                println!(
                    "Reopened thread `{}` (individual statement locks preserved; pass `--unlock-statements` to unlock all).",
                    rep.slug
                );
            }
        }
        ThreadAction::Park { thread } => {
            let root = resolve_root(cli_root)?;
            set_thread_parked(&root, &thread, true)?;
            println!("Parked thread `{thread}`.");
        }
        ThreadAction::Unpark { thread } => {
            let root = resolve_root(cli_root)?;
            set_thread_parked(&root, &thread, false)?;
            println!("Unparked thread `{thread}` (status: active).");
        }
        ThreadAction::Extract {
            thread,
            cards,
            into_thread,
            title,
            question,
            mode,
            with_upstream,
            settle,
            allow_unrefereed,
            dry_run,
            json,
        } => {
            let root = resolve_root(cli_root)?;
            let out = extract_thread(
                &root,
                ExtractThreadOptions {
                    src_thread: &thread,
                    card_inputs: &cards,
                    new_slug: &into_thread,
                    title: title.as_deref(),
                    question: question.as_deref(),
                    mode: mode.map(Into::into),
                    with_upstream,
                    settle,
                    allow_unrefereed,
                    dry_run,
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            print_move_outcome_summary(&out, dry_run);
            if !dry_run && settle {
                println!("  settled new foundation thread `{into_thread}`");
            }
        }
        ThreadAction::Merge {
            src,
            dst,
            delete_src,
            dry_run,
            json,
        } => {
            let root = resolve_root(cli_root)?;
            let out = merge_thread(&root, &src, &dst, delete_src, dry_run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            if let Some(ref mo) = out.move_outcome {
                print_move_outcome_summary(mo, dry_run);
            } else {
                let verb = if dry_run {
                    "[dry-run] Would merge"
                } else {
                    "Merged"
                };
                println!("{verb} empty thread `{src}` into `{dst}`.");
            }
            if !out.merged_notes.is_empty() {
                println!("  merged notes: {}", out.merged_notes.join(", "));
            }
            if !out.updated_thread_imports.is_empty() {
                println!(
                    "  rewrote thread imports in: {}",
                    out.updated_thread_imports.join(", ")
                );
            }
            if out.deleted_src {
                let verb = if dry_run { "would delete" } else { "deleted" };
                println!("  {verb} source thread `threads/{src}`");
            }
        }
    }
    Ok(())
}
