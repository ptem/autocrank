mod audit;
mod bibtex;
mod cli;
mod conventions;
mod cook;
mod crystallize;
mod dag;
mod diff;
mod digest;
mod drivers;
mod export;
mod fetch;
mod frontier;
mod fsutil;
mod git;
mod graph;
mod harness;
mod identifiers;
mod katex_lint;
mod lean;
mod ledger;
mod library;
mod manuscript;
mod markdown;
mod merge;
mod merkle;
mod model;
mod prechecks;
mod proof_file;
mod refactor;
mod referee;
mod runners;
mod sandbox;
mod settings;
mod spool;
mod subprocess;
mod swarm;
mod sync;
#[cfg(test)]
pub(crate) mod test_support;
mod tex_scan;
mod web;
mod workspace;
mod workspace_ops;
mod worktree;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::cli::ModeArg;
use crate::cli::cards::{ClaimAction, ConventionAction, RouteAction};
use crate::cli::cook::CookAction;
use crate::cli::crystallize::CrystallizeAction;
use crate::cli::manuscript::ManuscriptAction;
use crate::cli::ops::HookEventArg;
use crate::cli::referee::RefereeAction;
use crate::cli::serve::{ServeAction, ServeCliArgs};
use crate::cli::source::SourceAction;
use crate::cli::threads::ThreadAction;
use crate::cli::triage::TriageAction;
use crate::cli::trust::TrustAction;
use crate::drivers::{COOK_WORKER_ENV, COOK_WORKTREE_ENV, is_cook_worker_env};

#[derive(Parser)]
#[command(
    name = "autocrank",
    version,
    about = "Local-first, Merkle-verified iterative mathematics tool"
)]
struct Cli {
    /// Path to workspace root (defaults to searching upward for project.toml)
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a new math research workspace in one step
    Init {
        /// Target directory (defaults to current directory)
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Project name (defaults to the target directory name)
        #[arg(long)]
        name: Option<String>,
        /// Initial thread slug
        #[arg(long, default_value = "main")]
        thread: String,
        /// Verification mode for the initial thread
        #[arg(long, value_enum, default_value_t = ModeArg::Informal)]
        mode: ModeArg,
        /// Optional UI theme: default | balmer
        #[arg(long)]
        theme: Option<String>,
        /// Math tools for flake.nix mkResearchShell (comma-separated, e.g. python,lean4)
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
        /// Create flake.nix and .envrc (default: auto when `nix` is in PATH or --tools is passed)
        #[arg(long, conflicts_with = "no_nix")]
        nix: bool,
        /// Skip creating flake.nix and .envrc
        #[arg(long, conflicts_with = "nix")]
        no_nix: bool,
        /// Skip `git init` when creating a new directory
        #[arg(long)]
        no_git: bool,
    },
    /// Create a new scoped research thread (slug auto-derived from title unless --slug is set)
    NewThread {
        title: String,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long, default_value = "State the thread research question.")]
        question: String,
        #[arg(long, value_enum, default_value_t = ModeArg::Informal)]
        mode: ModeArg,
        /// Optional declared foundation thread(s) to import into context (repeatable)
        #[arg(long = "import", alias = "uses")]
        imports: Vec<String>,
    },
    /// Inspect, configure, settle, park, or reorganize workspace threads
    Thread {
        #[command(subcommand)]
        action: ThreadAction,
    },
    /// Create a new card (claim, definition, example, or dead_end) inside a thread
    #[command(alias = "new-claim")]
    NewCard(crate::cli::cards::NewCardCliArgs),
    /// Migrate legacy `threads/<slug>/routes.toml` files into `DEAD` cards and `notes/scratch.md`
    #[command(hide = true)]
    MigrateRoutes,
    /// Re-stamp legacy `.evidence/` receipts and backfill `.evidence/_excerpts/` receipts
    #[command(hide = true)]
    MigrateHashes,
    /// Lock (or --unlock) a card's canonical statement hash inside CLI-owned `.evidence/`
    LockStatement {
        thread: String,
        card: String,
        /// Remove the statement lock instead of setting it
        #[arg(long)]
        unlock: bool,
    },
    /// Show the deterministic bottom-up frontier of unblocked cards to work on next
    Next {
        /// Optional single thread filter (ignored for cross-thread `--for` target prerequisites)
        #[arg(long)]
        thread: Option<String>,
        /// Restrict the frontier to `<thread>/<card>` (or `<card>`) and its prerequisites
        #[arg(long = "for")]
        for_card: Option<String>,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Validate schemas, references, cycles, and Merkle receipts (exits non-zero on errors)
    Check {
        /// Optional single thread to check
        #[arg(long)]
        thread: Option<String>,
        /// Fail with non-zero exit status if KaTeX math lint warnings are found
        #[arg(long)]
        strict_math: bool,
    },
    /// Print derived card verification status table
    Status {
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Execute bound falsification / sanity / Lean 4 formal checks and write receipts
    RunCheck {
        thread: String,
        claim: String,
        /// Specific check id (runs all checks on the claim if omitted)
        #[arg(long)]
        check: Option<String>,
        /// One-off OS sandbox override for this run (`strict`, `network`, or `off`)
        #[arg(long, value_name = "MODE")]
        sandbox: Option<String>,
    },
    /// Compile an opt-in .tex or .typ file to PDF (uses -no-shell-escape)
    CompilePdf {
        thread: String,
        /// Relative path inside thread (e.g. notes/rees_lemma.tex)
        source: String,
        /// One-off OS sandbox override for this run (`strict`, `network`, or `off`)
        #[arg(long, value_name = "MODE")]
        sandbox: Option<String>,
    },
    /// Record or run an adversarial referee verdict bound to current Merkle hash
    Referee {
        #[command(subcommand)]
        action: RefereeAction,
    },
    /// Run read-only adversarial triage stages (Stage 1 proof-free falsification)
    Triage {
        #[command(subcommand)]
        action: TriageAction,
    },
    /// Record human sign-off on a card's current Merkle hash
    Verify {
        thread: String,
        claim: String,
        #[arg(long, default_value = "")]
        note: String,
        /// Explicitly waive an open referee GAP on the current revision (never waives FAIL; requires --note)
        #[arg(long)]
        waive_gap: bool,
    },
    /// Export a self-contained prompt packet for manual paste or piping into an agent CLI
    #[command(
        override_usage = "autocrank prompt <ROLE> <THREAD> [CLAIM] [OPTIONS]\n       autocrank prompt <ROLE> <THREAD>/<CLAIM> [OPTIONS]\n       autocrank prompt <manuscript-fidelity|manuscript-proof> <MANUSCRIPT> <SLOT>\n       autocrank prompt --role <ROLE> <THREAD> [CLAIM] [OPTIONS]"
    )]
    Prompt {
        /// Optional role flag alias (equivalent to passing `<ROLE>` positionally): context | scout | falsify | develop | fix | referee | triage-s1 | fidelity | manuscript-fidelity | manuscript-proof
        #[arg(long = "role", value_name = "ROLE")]
        role_flag: Option<String>,
        /// Positional arguments: `<ROLE> <THREAD> [CLAIM]`, `<ROLE> <THREAD>/<CLAIM>`, or `<ROLE> <MANUSCRIPT> <SLOT>` (omit `<ROLE>` when `--role` is passed)
        #[arg(required = true, num_args = 1..=3, value_name = "ARG")]
        args: Vec<String>,
        /// Baseline git revision for `fidelity` role (e.g. HEAD~1 or commit SHA)
        #[arg(long, conflicts_with = "against_excerpt")]
        against: Option<String>,
        /// Compare against the card's `audited_excerpt` (for `fidelity` role)
        #[arg(long, conflicts_with = "against")]
        against_excerpt: bool,
    },
    /// Compact orientation summary for the whole workspace, a thread, or a single card
    Context {
        /// Optional thread slug (omit for a workspace-wide multi-thread map)
        thread: Option<String>,
        /// Optional card slug or unique title substring (requires `<thread>`)
        claim: Option<String>,
    },
    /// Link or unlink prerequisites, dead-end targets, sources/excerpts, or conventions on a card
    Link {
        thread: String,
        claim: String,
        #[arg(long = "dep")]
        deps: Vec<String>,
        /// Target claim slug(s) attacked by a `dead_end` card (repeatable)
        #[arg(long = "target")]
        targets: Vec<String>,
        #[arg(long = "source")]
        sources: Vec<String>,
        #[arg(long = "conv")]
        conventions: Vec<String>,
        /// Auto-classify and pin an `@<spool>/<id>` reference into `deps` (`cards`) or `sources` (`corpus`)
        #[arg(long = "auto")]
        auto_refs: Vec<String>,
        /// Scan `## Statement` and `## Proof` for unlinked `[[@spool/id]]` references (pass `--apply` to wire)
        #[arg(long = "sync-body")]
        sync_body: bool,
        /// Apply changes detected by `--sync-body`
        #[arg(long)]
        apply: bool,
        /// Bind a thread-relative Lean 4 file (`lean_file`) on this card (e.g. `formal/Defs.lean`)
        #[arg(long = "lean-file")]
        lean_file: Option<String>,
        /// Declare owned Lean 4 identifier(s) (`lean_decls`) on this card (repeatable)
        #[arg(long = "lean-decl")]
        lean_decls: Vec<String>,
        /// Remove the specified links instead of adding them
        #[arg(long)]
        unlink: bool,
    },
    /// Manage shared workspace (`conventions.toml`) or thread conventions (`threads/<t>/conventions.toml`)
    Convention {
        #[command(subcommand)]
        action: ConventionAction,
    },
    /// Manage card lifecycle, kind conversions, and excerpt audit creation
    #[command(alias = "claim")]
    Card {
        #[command(subcommand)]
        action: ClaimAction,
    },
    /// Check installed subscription CLIs, API keys, PDF tools, and math runners
    Doctor {
        /// Probe configured CLI/API drivers for live auth, reachability, and model catalog (zero generation tokens)
        #[arg(long)]
        probe: bool,
    },
    /// Summarize local driver invocations and token usage recorded in `.ledger/runs/`
    Stats {
        /// Restrict stats to a single thread slug
        #[arg(long)]
        thread: Option<String>,
        /// Emit machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Generate a deterministic Markdown digest from validated states
    Digest {
        #[arg(long)]
        thread: Option<String>,
    },
    /// Generate a Merkle-bound audit report (Markdown or JSON)
    Audit {
        /// Optional thread slug (positional)
        thread: Option<String>,
        /// Restrict audit to a single thread slug
        #[arg(long = "thread", conflicts_with = "thread")]
        thread_flag: Option<String>,
        /// Emit machine-readable JSON audit report
        #[arg(long)]
        json: bool,
        /// Exit non-zero if any structural integrity error or open blocker exists
        #[arg(long)]
        strict: bool,
        /// Include every affected card in excerpt and bare-source rows (disables default 50-entry JSON cap)
        #[arg(long)]
        all_affected: bool,
    },
    /// Run a bounded unattended cook loop on an isolated git worktree, or diff/merge a cook branch
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Cook {
        #[command(subcommand)]
        action: Option<CookAction>,
        #[arg(long, required_unless_present = "for_card")]
        thread: Option<String>,
        #[arg(long, conflicts_with = "for_card")]
        claim: Option<String>,
        /// Restrict cooking to `<card>` or `<thread>/<card>` and its prerequisites (cross-thread bottom-up)
        #[arg(long = "for", value_name = "CARD", conflicts_with = "claim")]
        for_card: Option<String>,
        #[arg(long, default_value_t = 4)]
        max_steps: usize,
        #[arg(long, default_value_t = 1200)]
        step_timeout_secs: u64,
        /// Driver for falsify/develop steps (defaults to project.toml default_dev_driver)
        #[arg(long)]
        dev_driver: Option<String>,
        /// Driver for fresh-context referee steps (defaults to project.toml default_referee_driver)
        #[arg(long)]
        referee_driver: Option<String>,
        /// Optional model override for dev/fixer steps
        #[arg(long)]
        dev_model: Option<String>,
        /// Optional model override for referee steps
        #[arg(long)]
        referee_model: Option<String>,
        /// Reasoning effort for dev/fixer steps: low | medium | high | max
        #[arg(long)]
        dev_effort: Option<String>,
        /// Reasoning effort for referee steps: low | medium | high | max
        #[arg(long)]
        referee_effort: Option<String>,
        /// Optional independent second-opinion referee driver run automatically when primary
        /// returns PASS on a card with prior GAP/FAIL attempts
        #[arg(long)]
        second_opinion_driver: Option<String>,
        /// Optional model override for second-opinion referee steps
        #[arg(long, requires = "second_opinion_driver")]
        second_opinion_model: Option<String>,
        /// Reasoning effort for second-opinion referee steps: low | medium | high | max
        #[arg(long, requires = "second_opinion_driver")]
        second_opinion_effort: Option<String>,
        /// Grant one-time workspace consent for unattended worker tool permissions (saved in machine-local repo settings)
        #[arg(long)]
        allow_unattended: bool,
        /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
        #[arg(long)]
        allow_api_billing: bool,
    },
    /// Manage repo-wide reference library, arXiv TeX/PDF fetches, excerpts, and search
    Source {
        #[command(subcommand)]
        action: SourceAction,
    },
    /// Manage mounted read-only SQLite `.spool` packs (`spools.toml` + machine store)
    Spool {
        #[command(subcommand)]
        action: cli::spool::SpoolAction,
    },
    /// Search across local cards, library excerpts, and mounted `.spool` packs
    Search {
        /// Search query text
        query: String,
        /// Restrict search to a single mounted spool name
        #[arg(long)]
        spool: Option<String>,
        /// Maximum number of hits to return (default 10)
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect interface/statement (and optional `--proof`/`--deps`) of cards, excerpts, or `@spool/id` items
    Show {
        /// One or more `<thread>/<card>`, `<source>#<excerpt>`, or `@<spool>/<id>` references
        #[arg(required = true)]
        refs: Vec<String>,
        /// Include proof / prose body
        #[arg(long)]
        proof: bool,
        /// Include dependency list
        #[arg(long)]
        deps: bool,
        /// Maximum characters printed per body block
        #[arg(long = "max-chars", default_value_t = 2500)]
        max_chars: usize,
    },
    /// Traverse 1-2 hop dependency or wiki-link neighbors of a `@<spool>/<id>` item
    Neighbors {
        /// Spool item reference (`@<spool>/<id>`)
        target: String,
        /// Direction: in | out | both
        #[arg(long, value_enum, default_value_t = cli::spool::NeighborDir::Both)]
        dir: cli::spool::NeighborDir,
        /// Edge kind: dep | link | both
        #[arg(long, value_enum, default_value_t = cli::spool::NeighborEdge::Dep)]
        edge: cli::spool::NeighborEdge,
        /// Traversal depth (1 or 2)
        #[arg(long, default_value_t = 1)]
        depth: u8,
    },
    /// Flag (or human-only `--clear`) a library excerpt or `@<spool>/<id>` item as suspect
    Suspect {
        /// Reference (`@<spool>/<id>` or `<source>#<excerpt>`)
        target: String,
        /// Reason for flagging suspect
        #[arg(long)]
        reason: Option<String>,
        /// Human-only: clear an existing suspect flag
        #[arg(long)]
        clear: bool,
    },
    /// Manage per-thread route board and dead-end log (`routes.toml`)
    #[command(hide = true)]
    Route {
        #[command(subcommand)]
        action: RouteAction,
    },
    /// Manage manuscripts, outline sync, PDF compilation, and blind manuscript audits (.tex / .typ)
    Manuscript {
        #[command(subcommand)]
        action: ManuscriptAction,
    },
    /// Launch or manage the local offline KaTeX web app
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Serve {
        #[command(subcommand)]
        action: Option<ServeAction>,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Disable all mutating routes, cook controls, and outbound lookup proxies at the router boundary
        #[arg(long)]
        read_only: bool,
        /// Additional allowed Host header values (repeatable; e.g. --allow-host math.example.com)
        #[arg(long = "allow-host")]
        allow_hosts: Vec<String>,
        /// Stop any existing tracked autocrank server occupying the target port before starting
        #[arg(long)]
        replace: bool,
        /// Detach and run the server in the background (prints URL, PID, and log path)
        #[arg(long, short = 'd', alias = "detach")]
        background: bool,
    },
    /// Check for or install a prebuilt autocrank release (verifies SHA256SUMS over HTTPS)
    Upgrade {
        /// Check the latest published release without modifying the installed binary
        #[arg(long)]
        check: bool,
        /// Target a specific release tag (e.g. v0.2.4)
        #[arg(long)]
        version: Option<String>,
        /// Also run `setup-harness --force` in the current workspace after upgrading
        #[arg(long)]
        refresh_harness: bool,
    },
    /// Sync local math workspace changes with `origin` (auto-merges `.evidence/` & TOML registries)
    Sync {
        /// Show current Git/sync status, dirty workspace files, and any active conflicts (offline)
        #[arg(
            long,
            conflicts_with_all = [
                "abort",
                "resolve",
                "keep",
                "allow_broken_lock",
                "pull_only",
                "no_pull_main",
                "no_fetch_sources",
            ]
        )]
        status: bool,
        /// Abort an in-progress conflicted sync and restore pre-sync local edits
        #[arg(
            long,
            conflicts_with_all = [
                "status",
                "resolve",
                "keep",
                "allow_broken_lock",
                "pull_only",
                "no_pull_main",
                "no_fetch_sources",
            ]
        )]
        abort: bool,
        /// Resolve a conflicted file path using `--keep mine|theirs`
        #[arg(
            long,
            conflicts_with_all = [
                "status",
                "abort",
                "allow_broken_lock",
                "pull_only",
                "no_pull_main",
                "no_fetch_sources",
            ]
        )]
        resolve: Option<String>,
        /// Side to keep when passing `--resolve <path>` (`mine` or `theirs`)
        #[arg(long, requires = "resolve")]
        keep: Option<String>,
        /// Allow syncing despite locally broken statement locks (annotated in the commit message)
        #[arg(long)]
        allow_broken_lock: bool,
        /// Fetch and merge updates without pushing to `origin`
        #[arg(long)]
        pull_only: bool,
        /// When on a feature branch, do not merge updates from `origin/<default-branch>`
        #[arg(long)]
        no_pull_main: bool,
        /// Skip hydrating newly added remote arXiv/URL PDFs after sync
        #[arg(long)]
        no_fetch_sources: bool,
    },
    /// Stage, preview, or atomically apply a crystallize plan from notes/ into cards/ and checks/
    Crystallize {
        #[command(subcommand)]
        action: CrystallizeAction,
    },
    /// Export a static offline HTML bundle (--out) or a one-way Gerby / Stacks Project LaTeX + tags fileset (--gerby)
    Export {
        /// Output directory for the static HTML bundle
        #[arg(long, conflicts_with = "gerby", required_unless_present = "gerby")]
        out: Option<PathBuf>,
        /// Also bundle local library PDF blobs into the static HTML export (default: omitted; thread notes PDFs are always included)
        #[arg(long)]
        include_pdfs: bool,
        /// Also export raw Markdown scratch/trails and notes/figures/* into the static HTML export (default: omitted; compiled .tex/.typ notes PDFs are still exported)
        #[arg(long)]
        include_notes: bool,
        /// With --include-notes, emit raw unwrapped HTML figures instead of wrapping them in a sandboxed srcdoc viewer
        #[arg(long, requires = "include_notes")]
        allow_unsafe_html_figures: bool,
        /// Output directory for a one-way Gerby / Stacks Project LaTeX + append-only tags/tags fileset
        #[arg(long, conflicts_with = "out", required_unless_present = "out")]
        gerby: Option<PathBuf>,
        /// Export a specific workspace manuscript (manuscripts/<slug>/) with --gerby instead of the entire workspace
        #[arg(long, requires = "gerby")]
        manuscript: Option<String>,
        /// With --gerby, omit unverified claim cards (definitions and examples are still included)
        #[arg(long, requires = "gerby")]
        verified_only: bool,
    },
    /// Install Claude Code, Codex, and Antigravity repo skills, instructions, and hooks
    SetupHarness {
        /// Overwrite existing AGENTS.md, CLAUDE.md, skills, and hook configs
        #[arg(long)]
        force: bool,
    },
    /// Inspect, approve, or revoke machine-local trust for custom project.toml/thread.toml commands
    Trust {
        #[command(subcommand)]
        action: TrustAction,
    },
    /// Execute a deterministic agent-harness hook (reads JSON payload on stdin)
    Hook {
        /// Event handler: claude-pre-edit | claude-pre-bash | claude-post-edit | agy-post-edit
        #[arg(value_enum)]
        event: HookEventArg,
    },
}

/// Centralized command policy enforced whenever `AUTOCRANK_COOK_WORKER` is active.
///
/// Exhaustive over `Commands` so any new CLI subcommand must explicitly decide whether
/// unattended cook/swarm workers may run it.
fn enforce_cook_worker_command_policy(cmd: &Commands) -> Result<()> {
    let refuse = |subcmd: &str, detail: &str| -> Result<()> {
        if detail.is_empty() {
            bail!(
                "refusing to run `autocrank {subcmd}` inside an automated cook worker (`{COOK_WORKER_ENV}=1`)"
            );
        }
        bail!(
            "refusing to run `autocrank {subcmd}` inside an automated cook worker (`{COOK_WORKER_ENV}=1`): {detail}"
        );
    };

    match cmd {
        // Blocked outright: remote sync, recursive cook/merge, server launch, direct `.evidence/`
        // mutations, human-only sign-off, and harness hook rewrites.
        Commands::MigrateHashes => refuse("migrate-hashes", "workers must not mutate `.evidence/`"),
        Commands::LockStatement { .. } => {
            refuse("lock-statement", "workers must not mutate `.evidence/`")
        }
        Commands::Verify { .. } => refuse(
            "verify",
            "human sign-off cannot run inside an automated worker",
        ),
        Commands::Serve { .. } => refuse("serve", "workers must not spawn or signal web servers"),
        Commands::Upgrade { .. } => refuse(
            "upgrade",
            "workers must not self-update the autocrank binary",
        ),
        Commands::Trust { action } => match action {
            TrustAction::Show { .. } => Ok(()),
            TrustAction::Approve | TrustAction::Revoke => refuse(
                "trust",
                "workers must not approve or revoke machine-local command trust",
            ),
        },
        Commands::Triage { .. } => refuse(
            "triage",
            "workers must not spawn nested blind triage LLM invocations",
        ),
        Commands::SetupHarness { .. } => refuse(
            "setup-harness",
            "workers must not modify harness hooks or configs",
        ),
        Commands::Cook { action, .. } => match action {
            Some(CookAction::Diff { .. }) => Ok(()),
            Some(CookAction::Merge { .. }) => {
                refuse("cook merge", "workers must not merge cook branches")
            }
            None => refuse("cook", "workers must not spawn recursive cook loops"),
        },
        Commands::Sync {
            status,
            abort,
            resolve,
            ..
        } => {
            if *status && !*abort && resolve.is_none() {
                Ok(())
            } else {
                refuse(
                    "sync",
                    "workers must not commit, merge, resolve, abort, or push remote sync state",
                )
            }
        }
        Commands::Manuscript { action } => match action {
            ManuscriptAction::List
            | ManuscriptAction::Inspect(_)
            | ManuscriptAction::Precheck { .. }
            | ManuscriptAction::Status { .. } => Ok(()),
            ManuscriptAction::New { .. }
            | ManuscriptAction::Seed(_)
            | ManuscriptAction::Meta(_)
            | ManuscriptAction::AddSection(_)
            | ManuscriptAction::EditSection(_)
            | ManuscriptAction::RemoveSection(_)
            | ManuscriptAction::Place(_)
            | ManuscriptAction::Move(_)
            | ManuscriptAction::Remove(_)
            | ManuscriptAction::SetProse(_)
            | ManuscriptAction::SetSlot(_)
            | ManuscriptAction::Sync { .. }
            | ManuscriptAction::ExportBib { .. }
            | ManuscriptAction::ExportGerby { .. }
            | ManuscriptAction::Compile { .. } => refuse(
                "manuscript mutate/compile",
                "workers must not mutate manuscripts/ or invoke external PDF compilers",
            ),
            ManuscriptAction::Verify { .. }
            | ManuscriptAction::Fidelity(_)
            | ManuscriptAction::AuditProof(_)
            | ManuscriptAction::RecordFidelity(_)
            | ManuscriptAction::RecordProof(_) => refuse(
                "manuscript verify/audit",
                "workers must not invoke nested manuscript referees or write `.evidence/`",
            ),
        },
        Commands::Referee { action } => match action {
            // `Precheck` is read-only; `Record` and `Run` soft-skip cleanly inside their handlers
            // so workers following interactive AGENTS.md exit cleanly.
            RefereeAction::Precheck { .. }
            | RefereeAction::Record { .. }
            | RefereeAction::Run { .. } => Ok(()),
            RefereeAction::Fidelity { .. } => {
                refuse("referee fidelity", "workers must not write `.evidence/`")
            }
        },
        Commands::Thread { action } => match action {
            ThreadAction::List { .. } | ThreadAction::Show { .. } | ThreadAction::Deps { .. } => {
                Ok(())
            }
            ThreadAction::Edit { .. } => refuse("thread edit", ""),
            ThreadAction::Export { .. } => refuse("thread export", ""),
            ThreadAction::Settle { .. } => {
                refuse("thread settle", "workers must not write `.evidence/`")
            }
            ThreadAction::Reopen { .. } => {
                refuse("thread reopen", "reopening a settled thread is human-only")
            }
            ThreadAction::Park { .. } => refuse("thread park", ""),
            ThreadAction::Unpark { .. } => refuse("thread unpark", ""),
            ThreadAction::Extract { .. } => refuse("thread extract", ""),
            ThreadAction::Merge { .. } => refuse("thread merge", ""),
        },
        Commands::Card { action } => match action {
            ClaimAction::SetLifecycle { .. } => refuse("card set-lifecycle", ""),
            ClaimAction::SetPriority { .. } => refuse("card set-priority", ""),
            ClaimAction::SetKind { .. } => refuse("card set-kind", ""),
            ClaimAction::Move { .. } => refuse("card move", ""),
            ClaimAction::Extract(_) => refuse(
                "card extract",
                "workers must not create or rewire cards outside single-card isolation",
            ),
            ClaimAction::RewireExcerpt(_) => {
                refuse("card rewire-excerpt", "workers must not rewire other cards")
            }
            ClaimAction::FromExcerpt { lock, rewire, .. } => {
                if *lock {
                    refuse(
                        "card from-excerpt --lock",
                        "workers must not write `.evidence/`",
                    )
                } else if *rewire {
                    refuse(
                        "card from-excerpt --rewire",
                        "workers must not rewire other cards",
                    )
                } else {
                    Ok(())
                }
            }
            ClaimAction::Adopt { rewire, .. } => {
                if *rewire {
                    refuse("card adopt --rewire", "workers must not rewire other cards")
                } else {
                    Ok(())
                }
            }
        },
        Commands::Source { action } => match action {
            SourceAction::Add { transcript, .. } => {
                if transcript.is_some() {
                    refuse("source add --transcript", "")
                } else {
                    Ok(())
                }
            }
            SourceAction::VerifyExcerpt(_) => refuse(
                "source verify-excerpt",
                "excerpt verification is human-only",
            ),
            SourceAction::Suspect { clear: true, .. } => refuse(
                "source suspect --clear",
                "clearing suspect flags is human-only",
            ),
            SourceAction::Erratum { clear: true, .. } => refuse(
                "source erratum --clear",
                "clearing erratum flags is human-only",
            ),
            SourceAction::Attach { force: true, .. } => refuse(
                "source attach --force",
                "force-replacing PDF blobs is human-only",
            ),
            SourceAction::AttachTranscript { .. } => refuse("source attach-transcript", ""),
            SourceAction::Edit { .. } => refuse("source edit", ""),
            SourceAction::Remove { .. } => refuse("source remove", ""),
            SourceAction::Merge { .. } => refuse("source merge", ""),
            SourceAction::Show(_)
            | SourceAction::RenderPage { .. }
            | SourceAction::AddExcerpt { .. }
            | SourceAction::EditExcerpt(_)
            | SourceAction::Suspect { clear: false, .. }
            | SourceAction::Erratum { clear: false, .. }
            | SourceAction::Search(_)
            | SourceAction::Fetch(_)
            | SourceAction::Attach { force: false, .. }
            | SourceAction::List(_) => Ok(()),
        },
        Commands::Crystallize { action } => match action {
            CrystallizeAction::Stage { .. } | CrystallizeAction::Apply { .. } => refuse(
                "crystallize stage/apply",
                "unattended cook workers must not stage or apply multi-card crystallize plans",
            ),
            CrystallizeAction::Preview { .. } => Ok(()),
        },
        Commands::Convention { action } => match action {
            ConventionAction::Promote { .. } => refuse(
                "convention promote",
                "workers must not mutate workspace-root `conventions.toml`",
            ),
            ConventionAction::Add { shared: true, .. } => refuse(
                "convention add --shared",
                "workers must not mutate workspace-root `conventions.toml`",
            ),
            ConventionAction::SetAssumptions { dry_run: false, .. }
            | ConventionAction::SetDefault { dry_run: false, .. } => refuse(
                "convention set-assumptions/set-default",
                "workers must not mutate ambient `standing_assumptions` or `[defaults]`",
            ),
            ConventionAction::List { .. }
            | ConventionAction::Add { shared: false, .. }
            | ConventionAction::Vocab
            | ConventionAction::SetAssumptions { dry_run: true, .. }
            | ConventionAction::SetDefault { dry_run: true, .. } => Ok(()),
        },
        Commands::Spool { action } => match action {
            cli::spool::SpoolAction::Trust { .. } => refuse(
                "spool trust",
                "promoting or revoking spool trust is human-only",
            ),
            cli::spool::SpoolAction::Update { dry_run: false, .. } => {
                refuse("spool update", "updating mounted spools is human-only")
            }
            cli::spool::SpoolAction::Remove { .. } | cli::spool::SpoolAction::Add { .. } => {
                refuse("spool add/remove", "workers must not mutate `spools.toml`")
            }
            cli::spool::SpoolAction::Store {
                action: cli::spool::StoreAction::Prune { .. },
            } => refuse(
                "spool store prune",
                "pruning the shared machine spool store is human-only",
            ),
            cli::spool::SpoolAction::Store {
                action: cli::spool::StoreAction::List { .. },
            }
            | cli::spool::SpoolAction::List { .. }
            | cli::spool::SpoolAction::Fetch { .. }
            | cli::spool::SpoolAction::Update { dry_run: true, .. }
            | cli::spool::SpoolAction::Pack { .. }
            | cli::spool::SpoolAction::Import { .. }
            | cli::spool::SpoolAction::Lint { .. }
            | cli::spool::SpoolAction::Inspect { .. }
            | cli::spool::SpoolAction::Bundle { .. } => Ok(()),
        },
        Commands::Suspect { clear: true, .. } => {
            refuse("suspect --clear", "clearing suspect flags is human-only")
        }
        Commands::Suspect { clear: false, .. }
        | Commands::Search { .. }
        | Commands::Show { .. }
        | Commands::Neighbors { .. } => Ok(()),
        Commands::RunCheck { sandbox, .. } => {
            if sandbox.as_deref().is_some_and(|raw| {
                crate::sandbox::SandboxOverride::parse(raw).is_none_or(|m| m.is_weakening())
            }) {
                refuse(
                    "run-check --sandbox",
                    "workers cannot weaken or disable the OS sandbox",
                )
            } else {
                Ok(())
            }
        }
        Commands::CompilePdf { sandbox, .. } => {
            if sandbox.as_deref().is_some_and(|raw| {
                crate::sandbox::SandboxOverride::parse(raw).is_none_or(|m| m.is_weakening())
            }) {
                refuse(
                    "compile-pdf --sandbox",
                    "workers cannot weaken or disable the OS sandbox",
                )
            } else {
                Ok(())
            }
        }
        // Allowed read-only inspection, worktree-local authoring, hook execution, and dry-run
        // check execution (`RunCheck` executes dry-run without writing `.evidence/`).
        Commands::Init { .. }
        | Commands::NewThread { .. }
        | Commands::NewCard(_)
        | Commands::MigrateRoutes
        | Commands::Next { .. }
        | Commands::Check { .. }
        | Commands::Status { .. }
        | Commands::Prompt { .. }
        | Commands::Context { .. }
        | Commands::Link { .. }
        | Commands::Doctor { .. }
        | Commands::Stats { .. }
        | Commands::Digest { .. }
        | Commands::Audit { .. }
        | Commands::Route { .. }
        | Commands::Export { .. }
        | Commands::Hook { .. } => Ok(()),
    }
}

/// Confine `--root` (and implicit working directory) inside the active cook/swarm worktree
/// whenever `AUTOCRANK_COOK_WORKER` is active so workers cannot mutate the main checkout via
/// `autocrank --root ../.. ...`.
fn enforce_cook_worker_root_confinement(
    cli_root: Option<&std::path::Path>,
    cwd: &std::path::Path,
    env_worktree: Option<&str>,
) -> Result<()> {
    let allowed_root = if let Some(raw_wt) = env_worktree.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw_wt);
        p.canonicalize().map_err(|e| {
            anyhow::anyhow!(
                "refusing cook worker execution: `{COOK_WORKTREE_ENV}={raw_wt}` cannot be canonicalized ({e})"
            )
        })?
    } else if let Some(dirs) = crate::git::resolve_git_dirs(cwd)
        && dirs.git_dir.canonicalize().ok() != dirs.common_dir.canonicalize().ok()
    {
        dirs.worktree_root
            .canonicalize()
            .unwrap_or(dirs.worktree_root)
    } else {
        return Ok(());
    };

    let target = match cli_root {
        Some(r) if r.is_absolute() => r.to_path_buf(),
        Some(r) => cwd.join(r),
        None => cwd.to_path_buf(),
    };
    let target_resolved = target
        .canonicalize()
        .unwrap_or_else(|_| crate::fsutil::lexical_clean_path(&target));
    if !target_resolved.starts_with(&allowed_root) {
        bail!(
            "refusing `--root` resolving to `{}` outside active cook worktree `{}` (`{COOK_WORKER_ENV}=1`)",
            target_resolved.display(),
            allowed_root.display()
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if is_cook_worker_env() {
        let cwd = std::env::current_dir()?;
        let env_wt = std::env::var(COOK_WORKTREE_ENV).ok();
        enforce_cook_worker_root_confinement(cli.root.as_deref(), &cwd, env_wt.as_deref())?;
        enforce_cook_worker_command_policy(&cli.command)?;
    }

    match cli.command {
        Commands::Init {
            dir,
            name,
            thread,
            mode,
            theme,
            tools,
            nix,
            no_nix,
            no_git,
        } => {
            cli::cards::run_init_command(cli::cards::InitCliArgs {
                dir,
                name,
                thread,
                mode,
                theme,
                tools,
                nix,
                no_nix,
                no_git,
            })?;
        }
        Commands::NewThread {
            title,
            slug,
            question,
            mode,
            imports,
        } => {
            cli::cards::run_new_thread_command(cli.root, title, slug, question, mode, imports)?;
        }
        Commands::Thread { action } => cli::threads::run_thread_command(cli.root, action)?,
        Commands::NewCard(args) => cli::cards::run_new_card_command(cli.root, args)?,
        Commands::MigrateRoutes => cli::cards::run_migrate_routes_command(cli.root)?,
        Commands::MigrateHashes => cli::cards::run_migrate_hashes_command(cli.root)?,
        Commands::LockStatement {
            thread,
            card,
            unlock,
        } => {
            cli::cards::run_lock_statement_command(cli.root, thread, card, unlock)?;
        }
        Commands::Next {
            thread,
            for_card,
            json,
        } => {
            cli::ops::run_next_command(cli.root, thread, for_card, json)?;
        }
        Commands::Check {
            thread,
            strict_math,
        } => {
            cli::ops::run_check_command(cli.root, thread, strict_math)?;
        }
        Commands::Status { thread, json } => {
            cli::ops::run_status_command(cli.root, thread, json)?;
        }
        Commands::RunCheck {
            thread,
            claim,
            check,
            sandbox,
        } => {
            cli::ops::run_check_script_command(cli.root, thread, claim, check, sandbox).await?;
        }
        Commands::CompilePdf {
            thread,
            source,
            sandbox,
        } => {
            cli::ops::run_compile_pdf_command(cli.root, thread, source, sandbox).await?;
        }
        Commands::Referee { action } => {
            cli::referee::run_referee_command(cli.root, action).await?;
        }
        Commands::Triage { action } => {
            cli::triage::run_triage_command(cli.root, action).await?;
        }
        Commands::Verify {
            thread,
            claim,
            note,
            waive_gap,
        } => {
            cli::ops::run_verify_command(cli.root, thread, claim, note, waive_gap)?;
        }
        Commands::Prompt {
            role_flag,
            args,
            against,
            against_excerpt,
        } => {
            cli::ops::run_prompt_command(cli.root, role_flag, &args, against, against_excerpt)?;
        }
        Commands::Context { thread, claim } => {
            cli::ops::run_context_command(cli.root, thread, claim)?;
        }
        Commands::Link {
            thread,
            claim,
            deps,
            targets,
            sources,
            conventions,
            auto_refs,
            sync_body,
            apply,
            lean_file,
            lean_decls,
            unlink,
        } => {
            cli::cards::run_link_command(
                cli.root,
                cli::cards::LinkCliArgs {
                    thread,
                    claim,
                    deps,
                    targets,
                    sources,
                    conventions,
                    auto_refs,
                    sync_body,
                    apply,
                    lean_file,
                    lean_decls,
                    unlink,
                },
            )?;
        }
        Commands::Convention { action } => cli::cards::run_convention_command(cli.root, action)?,
        Commands::Card { action } => cli::cards::run_card_command(cli.root, action)?,
        Commands::Doctor { probe } => cli::doctor::run_doctor_command(cli.root, probe).await?,
        Commands::Digest { thread } => cli::ops::run_digest_command(cli.root, thread)?,
        Commands::Cook {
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
        } => {
            cli::cook::run_cook_command(
                cli.root,
                cli::cook::CookCliArgs {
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
                },
            )
            .await?;
        }
        Commands::Source { action } => cli::source::run_source_command(cli.root, action).await?,
        Commands::Spool { action } => cli::spool::run_spool_command(cli.root, action).await?,
        Commands::Search {
            query,
            spool,
            limit,
            json,
        } => cli::spool::run_unified_search_command(cli.root, query, spool, limit, json)?,
        Commands::Show {
            refs,
            proof,
            deps,
            max_chars,
        } => cli::spool::run_unified_show_command(cli.root, refs, proof, deps, max_chars)?,
        Commands::Neighbors {
            target,
            dir,
            edge,
            depth,
        } => cli::spool::run_neighbors_command(cli.root, target, dir, edge, depth)?,
        Commands::Suspect {
            target,
            reason,
            clear,
        } => cli::spool::run_unified_suspect_command(cli.root, target, reason, clear)?,
        Commands::Route { action } => cli::cards::run_route_command(cli.root, action)?,
        Commands::Crystallize { action } => {
            cli::crystallize::run_crystallize_command(cli.root, action)?;
        }
        Commands::Manuscript { action } => {
            cli::manuscript::run_manuscript_command(cli.root, action).await?;
        }
        other => dispatch_runtime_command(cli.root, other).await?,
    }

    Ok(())
}

async fn dispatch_runtime_command(cli_root: Option<PathBuf>, cmd: Commands) -> Result<()> {
    match cmd {
        Commands::Serve {
            action,
            host,
            port,
            read_only,
            allow_hosts,
            replace,
            background,
        } => {
            cli::serve::run_serve_command(
                cli_root,
                ServeCliArgs {
                    action,
                    host,
                    port,
                    read_only,
                    allow_hosts,
                    replace,
                    background,
                },
            )
            .await?;
        }
        Commands::Upgrade {
            check,
            version,
            refresh_harness,
        } => {
            cli::upgrade::run_upgrade_command(cli_root, check, version, refresh_harness).await?;
        }
        Commands::Sync {
            status,
            abort,
            resolve,
            keep,
            allow_broken_lock,
            pull_only,
            no_pull_main,
            no_fetch_sources,
        } => {
            cli::sync::run_sync_command(
                cli_root,
                cli::sync::SyncCliArgs {
                    status,
                    abort,
                    resolve,
                    keep,
                    allow_broken_lock,
                    pull_only,
                    no_pull_main,
                    no_fetch_sources,
                },
            )
            .await?;
        }
        Commands::Export {
            out,
            include_pdfs,
            include_notes,
            allow_unsafe_html_figures,
            gerby,
            manuscript,
            verified_only,
        } => {
            cli::ops::run_export_command(
                cli_root,
                out,
                crate::export::ExportOptions {
                    include_pdfs,
                    include_notes,
                    allow_unsafe_html_figures,
                },
                gerby,
                manuscript,
                verified_only,
            )?;
        }
        Commands::SetupHarness { force } => {
            cli::ops::run_setup_harness_command(cli_root, force)?;
        }
        Commands::Hook { event } => {
            let code = cli::ops::run_hook_command(event);
            if code != 0 {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "hook subcommand returns exact agent hook exit code"
                )]
                std::process::exit(code);
            }
        }
        Commands::Trust { action } => cli::trust::run_trust_command(cli_root, action)?,
        Commands::Stats { thread, json } => cli::ops::run_stats_command(cli_root, thread, json)?,
        Commands::Audit {
            thread,
            thread_flag,
            json,
            strict,
            all_affected,
        } => {
            cli::ops::run_audit_command(cli_root, thread, thread_flag, json, strict, all_affected)?;
        }
        _ => unreachable!("handled in main"),
    }
    Ok(())
}

#[cfg(test)]
mod doctor_tests {
    use super::cli::doctor::format_doctor_install_hints;
    use std::collections::BTreeSet;

    #[test]
    fn doctor_hints_group_tools_accurately_per_os_and_defer_on_nix_flake() {
        let missing: BTreeSet<&str> = [
            "pdftotext",
            "pdftoppm",
            "lean",
            "lake",
            "leanchecker",
            "gp",
            "sage",
            "pdflatex",
            "typst",
        ]
        .into_iter()
        .collect();

        let mac = format_doctor_install_hints(&missing, true, false);
        assert_eq!(
            mac.iter().filter(|h| h.contains("poppler")).count(),
            1,
            "pdftotext + pdftoppm should group into one poppler hint"
        );
        assert_eq!(
            mac.iter().filter(|h| h.contains("elan")).count(),
            1,
            "lean + lake + leanchecker should group into one elan hint"
        );
        assert!(mac.iter().any(|h| h.contains("brew install --cask sage")));
        assert!(
            mac.iter()
                .any(|h| h.contains("brew install --cask basictex"))
        );
        assert!(mac.iter().any(|h| h.contains("brew install pari")));

        let linux = format_doctor_install_hints(&missing, false, false);
        assert!(
            linux
                .iter()
                .any(|h| h.contains("apt install poppler-utils"))
        );
        assert!(linux.iter().any(|h| h.contains("apt install pari-gp")));
        assert!(
            !linux.iter().any(|h| h.contains("apt install sagemath")),
            "sagemath is removed from Ubuntu 24.04 apt"
        );
        assert!(
            !linux.iter().any(|h| h.contains("apt install typst")),
            "typst is not in Ubuntu 24.04 apt"
        );

        let nix = format_doctor_install_hints(&missing, false, true);
        assert_eq!(nix.len(), 1);
        assert!(nix[0].contains("flake.nix"));
    }

    #[test]
    fn cli_parses_prompt_role_alias_doctor_probe_strict_math_and_cook_subcommands() {
        use super::{Cli, Commands, CookAction};
        use crate::cli::resolve_prompt_args;
        use clap::Parser;

        // 1. `prompt` positional and `--role` alias
        let cli = Cli::try_parse_from(["autocrank", "prompt", "referee", "main", "c1"]).unwrap();
        match cli.command {
            Commands::Prompt {
                role_flag, args, ..
            } => {
                assert_eq!(
                    resolve_prompt_args(role_flag, &args).unwrap(),
                    ("referee".into(), "main".into(), Some("c1".into()))
                );
            }
            _ => panic!("expected Prompt"),
        }

        let cli = Cli::try_parse_from(["autocrank", "prompt", "--role", "referee", "main", "c1"])
            .unwrap();
        match cli.command {
            Commands::Prompt {
                role_flag, args, ..
            } => {
                assert_eq!(
                    resolve_prompt_args(role_flag, &args).unwrap(),
                    ("referee".into(), "main".into(), Some("c1".into()))
                );
            }
            _ => panic!("expected Prompt"),
        }

        let cli =
            Cli::try_parse_from(["autocrank", "prompt", "--role", "context", "main"]).unwrap();
        match cli.command {
            Commands::Prompt {
                role_flag, args, ..
            } => {
                assert_eq!(
                    resolve_prompt_args(role_flag, &args).unwrap(),
                    ("context".into(), "main".into(), None)
                );
            }
            _ => panic!("expected Prompt"),
        }

        // Invalid `prompt` arities fail cleanly
        let cli = Cli::try_parse_from([
            "autocrank",
            "prompt",
            "--role",
            "referee",
            "main",
            "c1",
            "extra",
        ])
        .unwrap();
        match cli.command {
            Commands::Prompt {
                role_flag, args, ..
            } => {
                assert!(resolve_prompt_args(role_flag, &args).is_err());
            }
            _ => panic!("expected Prompt"),
        }
        let cli = Cli::try_parse_from(["autocrank", "prompt", "main"]).unwrap();
        match cli.command {
            Commands::Prompt {
                role_flag, args, ..
            } => {
                assert!(resolve_prompt_args(role_flag, &args).is_err());
            }
            _ => panic!("expected Prompt"),
        }

        // 2. `doctor --probe` and `check --strict-math`
        let cli = Cli::try_parse_from(["autocrank", "doctor", "--probe"]).unwrap();
        assert!(matches!(cli.command, Commands::Doctor { probe: true }));
        let cli = Cli::try_parse_from(["autocrank", "check", "--strict-math"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Check {
                strict_math: true,
                ..
            }
        ));

        // 3. `cook` backward-compat, `cook diff`, `cook merge`, and invalid shapes
        let cli = Cli::try_parse_from(["autocrank", "cook", "--thread", "main"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Cook {
                action: None,
                thread: Some(_),
                ..
            }
        ));
        let cli =
            Cli::try_parse_from(["autocrank", "cook", "diff", "cook/main/20261211", "--stat"])
                .unwrap();
        assert!(matches!(
            cli.command,
            Commands::Cook {
                action: Some(CookAction::Diff { stat: true, .. }),
                ..
            }
        ));
        let cli = Cli::try_parse_from([
            "autocrank",
            "cook",
            "merge",
            "cook/main/20261211",
            "--accept-drift",
            "--keep-branch",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::Cook {
                action: Some(CookAction::Merge {
                    accept_drift: true,
                    keep_branch: true,
                    ..
                }),
                ..
            }
        ));
        assert!(
            Cli::try_parse_from(["autocrank", "cook"]).is_err(),
            "bare `autocrank cook` must require --thread or a subcommand"
        );
        assert!(
            Cli::try_parse_from(["autocrank", "cook", "--thread", "main", "diff", "br"]).is_err(),
            "mixing --thread with cook subcommands must fail"
        );
        let cli = Cli::try_parse_from(["autocrank", "cook", "--for", "t2/thm"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Cook {
                action: None,
                thread: None,
                for_card: Some(_),
                ..
            }
        ));
        assert!(
            Cli::try_parse_from([
                "autocrank",
                "cook",
                "--thread",
                "main",
                "--claim",
                "c1",
                "--for",
                "main/c1"
            ])
            .is_err(),
            "--claim and --for must conflict"
        );
    }

    #[test]
    fn cook_worker_command_policy_blocks_escapes_and_allows_safe_worker_commands() {
        use super::{Cli, enforce_cook_worker_command_policy};
        use crate::drivers::is_truthy_env_value;
        use clap::Parser;

        for truthy in ["1", "true", "TRUE", "yes", " 1 ", " True "] {
            assert!(
                is_truthy_env_value(Some(truthy)),
                "expected `{truthy}` to be truthy"
            );
        }
        for falsy in [
            None,
            Some(""),
            Some("   "),
            Some("0"),
            Some(" 0 "),
            Some("false"),
            Some("FALSE"),
        ] {
            assert!(
                !is_truthy_env_value(falsy),
                "expected `{falsy:?}` to be falsy"
            );
        }

        let blocked_cases: &[&[&str]] = &[
            &["autocrank", "sync"],
            &["autocrank", "sync", "--pull-only"],
            &["autocrank", "sync", "--abort"],
            &[
                "autocrank",
                "sync",
                "--resolve",
                "threads/main/cards/c1.md",
                "--keep",
                "mine",
            ],
            &["autocrank", "cook", "--thread", "main"],
            &["autocrank", "cook", "--for", "main/c1"],
            &["autocrank", "cook", "merge", "cook/main/20261211"],
            &["autocrank", "serve"],
            &["autocrank", "serve", "--read-only"],
            &["autocrank", "migrate-hashes"],
            &["autocrank", "lock-statement", "main", "c1"],
            &["autocrank", "lock-statement", "main", "c1", "--unlock"],
            &[
                "autocrank",
                "manuscript",
                "verify",
                "main",
                "notes/paper.tex",
            ],
            &["autocrank", "verify", "main", "c1"],
            &["autocrank", "setup-harness"],
            &["autocrank", "referee", "fidelity", "main", "c1"],
            &["autocrank", "card", "set-lifecycle", "main", "c1", "parked"],
            &["autocrank", "card", "set-priority", "main", "c1", "high"],
            &["autocrank", "card", "set-kind", "main", "c1", "definition"],
            &[
                "autocrank",
                "card",
                "from-excerpt",
                "main",
                "src#thm",
                "--lock",
            ],
            &[
                "autocrank",
                "card",
                "from-excerpt",
                "main",
                "src#thm",
                "--rewire",
            ],
            &[
                "autocrank",
                "source",
                "add",
                "--citation",
                "Paper",
                "--transcript",
                "t.md",
            ],
            &["autocrank", "source", "verify-excerpt", "src", "thm"],
            &["autocrank", "source", "suspect", "src", "thm", "--clear"],
            &["autocrank", "source", "attach-transcript", "src", "t.md"],
            &["autocrank", "source", "edit", "src", "--note", "updated"],
            &["autocrank", "thread", "edit", "main", "--title", "New"],
            &["autocrank", "thread", "export", "main", "c1"],
            &["autocrank", "thread", "settle", "main"],
            &["autocrank", "thread", "reopen", "main"],
            &["autocrank", "thread", "park", "main"],
            &["autocrank", "thread", "unpark", "main"],
            &[
                "autocrank",
                "thread",
                "extract",
                "main",
                "c1",
                "--into",
                "f",
            ],
            &["autocrank", "thread", "merge", "a", "b"],
            &["autocrank", "card", "move", "main", "c1", "--to", "other"],
            &["autocrank", "convention", "promote", "main", "k"],
            &[
                "autocrank",
                "convention",
                "add",
                "--shared",
                "k",
                "--symbol",
                "$X$",
                "--def",
                "desc",
            ],
            &["autocrank", "run-check", "main", "c1", "--sandbox", "off"],
            &[
                "autocrank",
                "run-check",
                "main",
                "c1",
                "--sandbox",
                "network",
            ],
            &[
                "autocrank",
                "compile-pdf",
                "main",
                "notes/draft.tex",
                "--sandbox",
                "off",
            ],
            &[
                "autocrank",
                "compile-pdf",
                "main",
                "notes/draft.tex",
                "--sandbox",
                "network",
            ],
        ];
        for argv in blocked_cases {
            let cli = Cli::try_parse_from(*argv)
                .unwrap_or_else(|e| panic!("failed parsing {argv:?}: {e}"));
            let err = enforce_cook_worker_command_policy(&cli.command)
                .expect_err(&format!("expected cook worker policy to block {argv:?}"));
            assert!(
                err.to_string().contains("AUTOCRANK_COOK_WORKER"),
                "refusal for {argv:?} should name AUTOCRANK_COOK_WORKER, got: {err}"
            );
        }

        // Cross-check parity: every canonical human-only gate must be blocked by BOTH the
        // cook-worker CLI policy AND the PreToolUse bash hook.
        for (label, argv) in crate::harness::HUMAN_ONLY_GATES {
            let cli = Cli::try_parse_from(*argv)
                .unwrap_or_else(|e| panic!("failed parsing human-only gate `{label}`: {e}"));
            assert!(
                enforce_cook_worker_command_policy(&cli.command).is_err(),
                "human-only gate `{label}` must be blocked by enforce_cook_worker_command_policy"
            );
            let cmdline = argv.join(" ");
            assert!(
                crate::harness::bash_command_block_reason(&cmdline).is_some(),
                "human-only gate `{label}` (`{cmdline}`) must be blocked by harness bash hook"
            );
        }

        let allowed_cases: &[&[&str]] = &[
            &["autocrank", "sync", "--status"],
            &["autocrank", "cook", "diff", "cook/main/20261211"],
            &[
                "autocrank",
                "manuscript",
                "precheck",
                "main",
                "notes/paper.tex",
            ],
            &[
                "autocrank",
                "manuscript",
                "status",
                "main",
                "notes/paper.tex",
            ],
            &["autocrank", "run-check", "main", "c1"],
            &[
                "autocrank",
                "run-check",
                "main",
                "c1",
                "--sandbox",
                "strict",
            ],
            &["autocrank", "compile-pdf", "main", "notes/draft.tex"],
            &[
                "autocrank",
                "compile-pdf",
                "main",
                "notes/draft.tex",
                "--sandbox",
                "strict",
            ],
            &["autocrank", "referee", "precheck", "main", "c1"],
            &[
                "autocrank",
                "referee",
                "record",
                "main",
                "c1",
                "--verdict",
                "PASS",
            ],
            &["autocrank", "referee", "run", "main", "c1"],
            &[
                "autocrank",
                "new-card",
                "main",
                "Dead route",
                "--kind",
                "dead_end",
            ],
            &["autocrank", "card", "from-excerpt", "main", "src#thm"],
            &["autocrank", "source", "add", "--citation", "Paper"],
            &["autocrank", "source", "suspect", "src", "thm"],
            &["autocrank", "source", "search", "lemma"],
            &["autocrank", "next"],
            &["autocrank", "check"],
            &["autocrank", "status"],
            &["autocrank", "context", "main"],
            &["autocrank", "context"],
            &["autocrank", "thread", "list"],
            &["autocrank", "thread", "show", "main"],
            &["autocrank", "thread", "deps"],
            &["autocrank", "hook", "claude-pre-edit"],
        ];
        for argv in allowed_cases {
            let cli = Cli::try_parse_from(*argv)
                .unwrap_or_else(|e| panic!("failed parsing {argv:?}: {e}"));
            enforce_cook_worker_command_policy(&cli.command).unwrap_or_else(|e| {
                panic!("expected cook worker policy to allow {argv:?}, got: {e}")
            });
        }
    }

    #[test]
    fn clap_debug_assert_and_flag_conflicts_and_empty_macro_validation() {
        use super::Cli;
        use crate::model::VerificationMode;
        use crate::workspace::{add_shared_convention, init_workspace};
        use clap::{CommandFactory, Parser};
        Cli::command().debug_assert();

        // Conflicting / missing-dependency flag combinations must fail at Clap parse time.
        let bad_argvs: &[&[&str]] = &[
            &["autocrank", "sync", "--keep", "mine"],
            &["autocrank", "sync", "--status", "--abort"],
            &["autocrank", "sync", "--status", "--pull-only"],
            &["autocrank", "sync", "--abort", "--pull-only"],
            &["autocrank", "sync", "--resolve", "a.md", "--pull-only"],
            &["autocrank", "sync", "--resolve", "a.md", "--status"],
            &[
                "autocrank",
                "source",
                "add-excerpt",
                "src",
                "Thm 1",
                "--body",
                "stmt",
                "--stdin",
            ],
            &[
                "autocrank",
                "source",
                "verify-excerpt",
                "src",
                "ex1",
                "--all",
            ],
            &["autocrank", "convention", "list", "main", "--shared"],
            &[
                "autocrank",
                "cook",
                "--thread",
                "main",
                "--second-opinion-effort",
                "high",
            ],
            &[
                "autocrank",
                "cook",
                "--thread",
                "main",
                "--second-opinion-model",
                "sonnet",
            ],
        ];
        for argv in bad_argvs {
            assert!(
                Cli::try_parse_from(*argv).is_err(),
                "Clap must reject conflicting/incomplete flags {argv:?}"
            );
        }

        // Valid counterparts continue to parse cleanly.
        let ok_argvs: &[&[&str]] = &[
            &["autocrank", "sync", "--resolve", "a.md", "--keep", "mine"],
            &["autocrank", "sync", "--status"],
            &["autocrank", "sync", "--abort"],
            &["autocrank", "sync", "--pull-only", "--no-pull-main"],
            &[
                "autocrank",
                "source",
                "add-excerpt",
                "src",
                "Thm 1",
                "--body",
                "stmt",
            ],
            &["autocrank", "source", "verify-excerpt", "src", "--all"],
            &["autocrank", "convention", "list", "--shared"],
            &["autocrank", "convention", "list", "main"],
            &[
                "autocrank",
                "cook",
                "--thread",
                "main",
                "--second-opinion-driver",
                "claude",
                "--second-opinion-model",
                "sonnet",
                "--second-opinion-effort",
                "high",
                "--allow-api-billing",
            ],
            &[
                "autocrank",
                "source",
                "render-page",
                "src",
                "8-14",
                "17-22",
                "--dpi",
                "180",
            ],
            &[
                "autocrank",
                "referee",
                "run",
                "main",
                "c1",
                "--allow-api-billing",
            ],
            &[
                "autocrank",
                "manuscript",
                "verify",
                "paper",
                "--allow-api-billing",
            ],
            &[
                "autocrank",
                "triage",
                "falsify",
                "main",
                "c1",
                "--allow-api-billing",
            ],
        ];
        for argv in ok_argvs {
            Cli::try_parse_from(*argv)
                .unwrap_or_else(|e| panic!("expected Clap to accept {argv:?}: {e}"));
        }

        // Empty KaTeX macro key or expansion is rejected by workspace helper (CLI + web).
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "macro-test", "t1", VerificationMode::Informal).unwrap();
        for (k, v) in [("", ""), ("\\foo", ""), ("", "\\bar"), ("   ", "  ")] {
            let err = add_shared_convention(
                dir.path(),
                "bad",
                "$X$",
                "bad macro",
                Some((k.into(), v.into())),
                None,
            )
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("non-empty"),
                "expected non-empty macro error for ({k:?}, {v:?}), got: {err}"
            );
        }
    }

    #[test]
    fn cli_reference_covers_all_clap_subcommands() {
        use super::Cli;
        use clap::CommandFactory;
        use std::collections::BTreeSet;

        let doc = include_str!("../docs/cli-reference.md");
        let mut documented: BTreeSet<Vec<String>> = BTreeSet::new();

        // Parse every inline code span starting with `` `autocrank `` in docs/cli-reference.md.
        let mut rest = doc;
        while let Some(idx) = rest.find("`autocrank ") {
            let after = &rest[idx + "`autocrank ".len()..];
            let Some(end) = after.find('`') else {
                break;
            };
            let span = &after[..end];
            let mut prefixes: Vec<Vec<String>> = vec![Vec::new()];
            for tok in span.split_whitespace() {
                let is_arg_or_flag = tok.starts_with('-')
                    || tok.starts_with('<')
                    || tok.starts_with('[')
                    || tok.starts_with('(')
                    || tok.starts_with('"')
                    || tok.starts_with('\'')
                    || tok.starts_with('.');
                if is_arg_or_flag {
                    break;
                }
                let alts: Vec<String> = tok
                    .split('|')
                    .map(|alt| alt.trim_end_matches('\\').to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if alts.is_empty() {
                    break;
                }
                let mut next_prefixes = Vec::new();
                for p in &prefixes {
                    for alt in &alts {
                        let mut extended = p.clone();
                        extended.push(alt.clone());
                        documented.insert(extended.clone());
                        next_prefixes.push(extended);
                    }
                }
                prefixes = next_prefixes;
            }
            rest = &after[end + 1..];
        }

        fn collect_clap_paths(cmd: &clap::Command, prefix: &[String], out: &mut Vec<Vec<String>>) {
            for sub in cmd.get_subcommands() {
                let name = sub.get_name();
                if sub.is_hide_set() || name == "help" {
                    continue;
                }
                let mut path = prefix.to_vec();
                path.push(name.to_string());
                out.push(path.clone());
                collect_clap_paths(sub, &path, out);
            }
        }

        let root_cmd = Cli::command();
        let mut expected = Vec::new();
        collect_clap_paths(&root_cmd, &[], &mut expected);
        assert!(!expected.is_empty(), "expected non-empty clap command tree");

        let missing: Vec<String> = expected
            .into_iter()
            .filter(|path| !documented.contains(path))
            .map(|path| format!("autocrank {}", path.join(" ")))
            .collect();
        assert!(
            missing.is_empty(),
            "CLI subcommands missing from docs/cli-reference.md: {missing:?}"
        );
    }

    #[test]
    fn cook_worker_root_confinement_blocks_parent_escape_and_allows_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let main_ws = dir.path().join("repo");
        let wt = main_ws.join(".autocrank-worktrees/cook-t1-1");
        let sub = wt.join("threads/t1");
        std::fs::create_dir_all(&sub).unwrap();
        let wt_str = wt.to_string_lossy().to_string();

        // Inside the worktree (implicit cwd or explicit `--root .` / subdir) is allowed.
        assert!(super::enforce_cook_worker_root_confinement(None, &wt, Some(&wt_str)).is_ok());
        assert!(
            super::enforce_cook_worker_root_confinement(
                Some(std::path::Path::new(".")),
                &wt,
                Some(&wt_str),
            )
            .is_ok()
        );
        assert!(
            super::enforce_cook_worker_root_confinement(
                Some(std::path::Path::new("threads/t1")),
                &wt,
                Some(&wt_str),
            )
            .is_ok()
        );

        // Escaping to the main repo via `--root ../..` or absolute path fails closed.
        assert!(
            super::enforce_cook_worker_root_confinement(
                Some(std::path::Path::new("../..")),
                &wt,
                Some(&wt_str),
            )
            .is_err(),
            "`--root ../..` escaping active cook worktree must be refused"
        );
        assert!(
            super::enforce_cook_worker_root_confinement(Some(&main_ws), &wt, Some(&wt_str))
                .is_err(),
            "absolute `--root` outside active cook worktree must be refused"
        );
    }
}
