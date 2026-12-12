mod audit;
mod bibtex;
mod cook;
mod digest;
mod drivers;
mod export;
mod git;
mod graph;
mod harness;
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
mod referee;
mod runners;
mod settings;
mod subprocess;
mod swarm;
mod sync;
mod web;
mod workspace;

use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;

use crate::cook::{
    CookOptions, format_cook_diff_report, inspect_cook_branch, merge_cook_branch, run_cook,
};
use crate::digest::render_digest;
use crate::drivers::{
    COOK_WORKER_ENV, DriverConfig, detect_cli_family, is_cook_worker_env, load_drivers,
    load_drivers_optional_ws, probe_driver_catalog_optional_ws,
};
use crate::harness::{EditHookEvent, evaluate_hook, write_harness_files};
use crate::library::{
    EditSourceOpts, GroupedRefTarget, ManualSourceOpts, PdfAddOptions, add_arxiv_source,
    add_doi_source, add_grouped_reference_excerpt, add_local_pdf_with_options,
    add_reference_source, add_url_pdf_with_options, attach_local_pdf, attach_transcript,
    backfill_excerpt_receipts, check_human_excerpt_verify_gate, check_human_only_gate,
    collect_pdf_files, create_excerpt_with_meta, edit_library_source, hydrate_arxiv_source,
    hydrate_local_pdfs_from_paths, hydrate_url_pdf, import_bibtex_str, load_library,
    normalize_arxiv_id, normalize_doi, parse_kerodon_tag, parse_mathlib_ref, parse_stacks_tag,
    render_pdf_pages, search_library_detailed, set_excerpt_status, set_excerpt_suspect_with_reason,
    verify_all_source_excerpts,
};
use crate::manuscript::{
    ManuscriptVerdict, load_manuscript_receipt, run_manuscript_prechecks_in_thread,
    verify_manuscript,
};
use crate::merkle::{
    CardKey, compute_next_frontier_for, compute_signoff_queue_for, evaluate_workspace, sha256_file,
    source_citation_blast_radius,
};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::referee::{
    FidelityExecOptions, FidelityExecResult, FidelityTarget, PromptRole, RefereeExecOptions,
    RefereeExecResult, RefereePrep, compose_fidelity_prompt, compose_prompt, execute_fidelity_pass,
    execute_prepared_referee_pass, parse_referee_output_detailed, prepare_fidelity_pass,
    prepare_referee_pass, record_manual_referee_pass_with_subchecks,
};
use crate::runners::{compile_pdf, execute_bound_check, run_bound_check};
use crate::web::views::AccessMode;
use crate::workspace::{
    InitOptions, Workspace, add_convention, add_route, add_shared_convention,
    create_card_from_excerpt_with_rewire, create_card_from_title, create_dead_end_card,
    create_thread, detect_default_drivers, find_executable, init_workspace_with_options,
    is_valid_slug, lock_card_statement, migrate_routes, parse_claim_file, render_thread_context,
    set_card_kind, set_claim_lifecycle, set_claim_priority, slugify, unique_slug_in,
    update_claim_link, update_route,
};

#[derive(Parser)]
#[command(
    name = "autocrank",
    version,
    about = "Local-first, Merkle-verified iterative mathematics workbench"
)]
struct Cli {
    /// Path to workspace root (defaults to searching upward for project.toml)
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Informal,
    Hybrid,
    Formal,
}

impl From<ModeArg> for VerificationMode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Informal => VerificationMode::Informal,
            ModeArg::Hybrid => VerificationMode::Hybrid,
            ModeArg::Formal => VerificationMode::Formal,
        }
    }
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
        #[arg(long, value_enum, default_value_t = ModeArg::Hybrid)]
        mode: ModeArg,
        /// Optional UI theme: default | balmer
        #[arg(long)]
        theme: Option<String>,
        /// Math tools for flake.nix mkResearchShell (comma-separated, e.g. python,lean4)
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
        /// Scaffold flake.nix and .envrc (default: auto when `nix` is in PATH or --tools is passed)
        #[arg(long, conflicts_with = "no_nix")]
        nix: bool,
        /// Skip scaffolding flake.nix and .envrc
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
        #[arg(long, value_enum, default_value_t = ModeArg::Hybrid)]
        mode: ModeArg,
    },
    /// Create a new card (claim, definition, example, or dead_end) inside a thread
    #[command(alias = "new-claim")]
    NewCard {
        thread: String,
        title: String,
        /// Card role: claim | definition | example | dead_end
        #[arg(long, default_value = "claim")]
        kind: String,
        #[arg(long)]
        slug: Option<String>,
        /// Upstream premise card(s) this card depends on / branches from (repeatable)
        #[arg(long = "dep")]
        deps: Vec<String>,
        /// Claim slug(s) attacked by a dead_end card (repeatable; empty = thread-wide)
        #[arg(long = "target")]
        targets: Vec<String>,
        /// Initial `## Approach` text (for `--kind dead_end`)
        #[arg(long)]
        approach: Option<String>,
        /// Initial `## Obstruction` text (for `--kind dead_end`)
        #[arg(long)]
        obstruction: Option<String>,
        /// Optional revisit condition (for `--kind dead_end`)
        #[arg(long)]
        revisit_when: Option<String>,
    },
    /// Migrate legacy `threads/<slug>/routes.toml` files into `DEAD` cards and `notes/scratch.md`
    MigrateRoutes,
    /// Cryptographically re-stamp legacy `.evidence/` receipts and backfill `.evidence/_excerpts/` receipts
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
        /// Optional single thread filter (ignored for upstream cone lookup when `--for` is cross-thread)
        #[arg(long)]
        thread: Option<String>,
        /// Restrict the frontier to the upstream dependency cone of `<thread>/<card>` (or `<card>`)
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
    /// Print derived epistemic status table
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
    },
    /// Compile an opt-in .tex or .typ file to PDF (uses -no-shell-escape)
    CompilePdf {
        thread: String,
        /// Relative path inside thread (e.g. notes/rees_lemma.tex)
        source: String,
    },
    /// Record or run an adversarial referee verdict bound to current Merkle hash
    Referee {
        #[command(subcommand)]
        action: RefereeAction,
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
    /// Export a self-contained prompt packet for HITL paste or piping into an agent CLI
    #[command(
        override_usage = "autocrank prompt <ROLE> <THREAD> [CLAIM] [OPTIONS]\n       autocrank prompt --role <ROLE> <THREAD> [CLAIM] [OPTIONS]"
    )]
    Prompt {
        /// Optional role flag alias (equivalent to passing `<ROLE>` positionally): context | scout | falsify | develop | fix | referee | fidelity
        #[arg(long = "role", value_name = "ROLE")]
        role_flag: Option<String>,
        /// Positional arguments: `<ROLE> <THREAD> [CLAIM]` (or `<THREAD> [CLAIM]` when `--role` is passed)
        #[arg(required = true, num_args = 1..=3, value_name = "ARG")]
        args: Vec<String>,
        /// Baseline git revision for `fidelity` role (e.g. HEAD~1 or commit SHA)
        #[arg(long, conflicts_with = "against_excerpt")]
        against: Option<String>,
        /// Compare against the card's `audited_excerpt` (for `fidelity` role)
        #[arg(long, conflicts_with = "against")]
        against_excerpt: bool,
    },
    /// Compact, token-lean orientation dump for a thread or single card (exact slug or title match)
    Context {
        thread: String,
        /// Optional card slug or unique title substring
        claim: Option<String>,
    },
    /// Link or unlink upstream cards, dead-end targets, sources/excerpts, or conventions on a card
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
    /// Generate a Merkle-bound hand-off audit dossier (Markdown or JSON)
    Audit {
        /// Optional thread slug (positional)
        thread: Option<String>,
        /// Restrict audit to a single thread slug
        #[arg(long = "thread", conflicts_with = "thread")]
        thread_flag: Option<String>,
        /// Emit machine-readable JSON audit report
        #[arg(long)]
        json: bool,
        /// Exit non-zero if any structural/integrity error or open Section (0) blocker exists
        #[arg(long)]
        strict: bool,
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
        /// Restrict cooking to the upstream dependency cone of `<card>` or `<thread>/<card>` (cross-thread bottom-up)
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
        #[arg(long)]
        second_opinion_model: Option<String>,
        /// Reasoning effort for second-opinion referee steps: low | medium | high | max
        #[arg(long)]
        second_opinion_effort: Option<String>,
        /// Grant one-time workspace consent for unattended worker tool permissions (saved to .autocrank/local.toml)
        #[arg(long)]
        allow_unattended: bool,
    },
    /// Manage repo-wide reference library, arXiv TeX/PDF fetches, excerpts, and search
    Source {
        #[command(subcommand)]
        action: SourceAction,
    },
    /// Manage per-thread route board and dead-end log (`routes.toml`)
    Route {
        #[command(subcommand)]
        action: RouteAction,
    },
    /// Whole-manuscript standalone seam verification (.tex / .typ)
    Manuscript {
        #[command(subcommand)]
        action: ManuscriptAction,
    },
    /// Launch the local HTMX + offline KaTeX web workbench
    Serve {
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
    /// Export a self-contained static offline HTML bundle (for GitHub Pages or collaborator sharing)
    Export {
        /// Output directory for the static HTML bundle
        #[arg(long)]
        out: PathBuf,
        /// Also bundle local library PDF blobs into the export (default: omitted; thread notes PDFs are always included)
        #[arg(long)]
        include_pdfs: bool,
    },
    /// Scaffold Claude Code and Antigravity repo skills, instructions, and fast hooks
    SetupHarness {
        /// Overwrite existing AGENTS.md, CLAUDE.md, skills, and hook configs
        #[arg(long)]
        force: bool,
    },
    /// Execute a deterministic agent-harness hook (reads JSON payload on stdin)
    Hook {
        /// Event handler: claude-pre-edit | claude-pre-bash | claude-post-edit | agy-post-edit
        #[arg(value_enum)]
        event: HookEventArg,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum HookEventArg {
    #[value(name = "claude-pre-edit")]
    ClaudePre,
    #[value(name = "claude-pre-bash")]
    ClaudePreBash,
    #[value(name = "claude-post-edit")]
    ClaudePost,
    #[value(name = "agy-post-edit")]
    AgyPost,
}

impl From<HookEventArg> for EditHookEvent {
    fn from(e: HookEventArg) -> Self {
        match e {
            HookEventArg::ClaudePre => EditHookEvent::ClaudePre,
            HookEventArg::ClaudePreBash => EditHookEvent::ClaudePreBash,
            HookEventArg::ClaudePost => EditHookEvent::ClaudePost,
            HookEventArg::AgyPost => EditHookEvent::AgyPost,
        }
    }
}

#[derive(Subcommand)]
enum CookAction {
    /// Inspect summary, drift/tamper checks, and unified diff for a cook/swarm branch
    Diff {
        /// Local git branch name (e.g. cook/main/20261211-120000 or swarm/...)
        branch: String,
        /// Show only summary, touched cards, integrity findings, and diffstat (omit full patch)
        #[arg(long)]
        stat: bool,
    },
    /// Safely merge a cook/swarm branch into the current workspace (auto-merges .evidence/ & TOMLs)
    Merge {
        /// Local git branch name (e.g. cook/main/20261211-120000 or swarm/...)
        branch: String,
        /// Explicitly accept statement, convention, source, or check drift after reviewing `cook diff`
        #[arg(long)]
        accept_drift: bool,
        /// Preserve the local branch after merging instead of deleting it
        #[arg(long)]
        keep_branch: bool,
    },
}

#[derive(Subcommand)]
enum SourceAction {
    /// Add one or more arXiv IDs/URLs, DOIs, `.bib` files, Stacks/Kerodon/Mathlib refs, PDF URLs, local PDFs, or manual references
    Add {
        /// Optional targets: arXiv ID/URL, DOI, `.bib` file, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, PDF URL, local PDF, or folder
        targets: Vec<String>,
        #[arg(long)]
        id: Option<String>,
        /// Document category: book | paper | notes | formal | reference | pdf | arxiv
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        citation: Option<String>,
        /// Optional excerpt title when adding `stacks:<TAG>`, `kerodon:<TAG>`, or `mathlib:<Decl>`
        #[arg(long)]
        title: Option<String>,
        /// DOI for reference registration (e.g. `10.1007/978-1-4757-3849-0`)
        #[arg(long)]
        doi: Option<String>,
        /// Canonical reference URL (`https://...`)
        #[arg(long)]
        url: Option<String>,
        /// Structured identifier (e.g. ISBN, tag, declaration)
        #[arg(long)]
        identifier: Option<String>,
        /// Short reference note recorded in `library/index.toml`
        #[arg(long)]
        note: Option<String>,
        /// Attach a UTF-8 Markdown/text transcript into tracked `library/transcripts/<id>.md`
        #[arg(long)]
        transcript: Option<PathBuf>,
        /// Symlink local PDF(s) into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
        /// Force `scanned_pdf` provenance and skip `pdftotext` extraction (for scanned/handwritten PDFs with noisy OCR)
        #[arg(long)]
        scanned: bool,
        /// Mark provenance as `unrefereed_preprint` instead of `external_ref` / `local_pdf`
        #[arg(long)]
        unrefereed: bool,
    },
    /// Render PDF page(s) to PNG via `pdftoppm` for visual inspection of dense notation
    RenderPage {
        /// Library source slug
        source: String,
        /// Page number or range (1-indexed, e.g. `83` or `76-84`)
        pages: String,
        /// Output directory (defaults to `library/cache/pages/<source>`)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Render resolution in DPI (72..400)
        #[arg(long, default_value_t = 180)]
        dpi: u32,
    },
    /// Create a curated theorem/lemma excerpt under library/excerpts/<source>/<slug>.md
    AddExcerpt {
        source: String,
        title: String,
        #[arg(long)]
        pages: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        /// Generalized non-page locator (e.g. `"Tag 004Z"`, `"Ch. II, §5"`, `"Nat.prime_def_lt"`, `"14:30"`)
        #[arg(long)]
        locator: Option<String>,
        #[arg(long)]
        ocr: bool,
        /// Inline excerpt statement body (mutually exclusive with --stdin)
        #[arg(long, conflicts_with = "stdin")]
        body: Option<String>,
        /// Read excerpt statement body from stdin
        #[arg(long)]
        stdin: bool,
        /// Linked context excerpt(s) in `library/` (`<slug>` or `<other-source>#<slug>`, repeatable)
        #[arg(long = "context")]
        context: Vec<String>,
        /// Workspace-root shared convention key(s) from root `conventions.toml` (repeatable)
        #[arg(long = "conv")]
        conventions: Vec<String>,
    },
    /// Mark one excerpt (or `--all` draft excerpts on a source) as human-verified against the source PDF
    VerifyExcerpt {
        source: String,
        #[arg(conflicts_with = "all")]
        excerpt: Option<String>,
        /// Verify every unverified (`draft`/`ocr_unverified`) excerpt under this source after confirmation
        #[arg(long)]
        all: bool,
    },
    /// Flag (or --clear, human-only) a library `SRC` excerpt as suspect (pauses downstream Frontier/Swarm)
    Suspect {
        source: String,
        excerpt: String,
        /// Clear the suspect flag (human-only interactive TTY gate)
        #[arg(long)]
        clear: bool,
        /// Optional reason appended to the excerpt's unhashed `## Notes` section
        #[arg(long)]
        reason: Option<String>,
    },
    /// Fast deterministic search across excerpts, arXiv .tex sources, and PDF page caches
    Search {
        query: String,
        #[arg(long)]
        source: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Re-fetch missing arXiv/URL sources and optionally match local PDFs by SHA-256 from `--from <dir>`
    Fetch {
        /// Local directory or PDF file to scan for missing local PDFs (matched by SHA-256, repeatable)
        #[arg(long = "from")]
        from: Vec<PathBuf>,
        /// Symlink matched local PDFs into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
    },
    /// Attach a local PDF file to an existing registered library source ID (verifies SHA-256)
    Attach {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Path to local PDF file
        path: PathBuf,
        /// Symlink local PDF into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
        /// Attach even if SHA-256 differs from `library/index.toml` (updates the recorded hash)
        #[arg(long)]
        force: bool,
        /// Force `scanned_pdf` provenance and skip/remove `pdftotext` cache (for scans with noisy OCR)
        #[arg(long)]
        scanned: bool,
    },
    /// Attach a UTF-8 Markdown or plain-text transcript (`<= 5 MB`) into tracked `library/transcripts/<id>.md`
    AttachTranscript {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Path to Markdown or plain-text transcript file
        path: PathBuf,
    },
    /// Edit bibliographic metadata on an existing library source without replacing blobs or provenance
    Edit {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Updated citation string (merkle-hashed into citing cards; requires `--force` if receipts exist)
        #[arg(long)]
        citation: Option<String>,
        /// Document category: book | paper | notes | formal | reference | pdf | arxiv
        #[arg(long)]
        kind: Option<String>,
        /// DOI (empty string clears)
        #[arg(long)]
        doi: Option<String>,
        /// Canonical reference URL (`https://...`; empty string clears except on canonical hosts)
        #[arg(long)]
        url: Option<String>,
        /// Structured identifier such as ISBN or tag (empty string clears)
        #[arg(long)]
        identifier: Option<String>,
        /// Unhashed reference note in `library/index.toml` (empty string clears)
        #[arg(long)]
        note: Option<String>,
        /// Confirm changing `citation` even when citing cards already hold current receipts
        #[arg(long)]
        force: bool,
    },
    /// List registered library sources and excerpts
    List,
}

#[derive(Subcommand)]
enum RouteAction {
    /// List active, parked, dead-end, and succeeded routes for a thread
    List { thread: String },
    /// Add a new route or dead end to `threads/<thread>/routes.toml`
    Add {
        thread: String,
        title: String,
        #[arg(long)]
        slug: Option<String>,
        /// active | parked | dead_end | succeeded
        #[arg(long, default_value = "active")]
        status: String,
        #[arg(long, default_value = "")]
        summary: String,
        #[arg(long, default_value = "")]
        obstacle: String,
        #[arg(long, default_value = "")]
        revisit_when: String,
        /// Related claim slug(s) in this thread (repeatable)
        #[arg(long = "claim")]
        claims: Vec<String>,
    },
    /// Update status, obstacle, or revisit condition on an existing route
    Set {
        thread: String,
        route_id: String,
        /// active | parked | dead_end | succeeded
        #[arg(long)]
        status: String,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        obstacle: Option<String>,
        #[arg(long)]
        revisit_when: Option<String>,
    },
}

#[derive(Subcommand)]
enum ManuscriptAction {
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

#[derive(Subcommand)]
enum ConventionAction {
    /// List conventions (for a thread, merged with workspace-root shared conventions; or `--shared` only)
    List {
        /// Thread slug (omit or pass `--shared` to list workspace-root `conventions.toml`)
        #[arg(conflicts_with = "shared")]
        thread: Option<String>,
        /// List only workspace-root shared `conventions.toml`
        #[arg(long)]
        shared: bool,
    },
    /// Add or update a convention in `threads/<thread>/conventions.toml` or workspace-root `conventions.toml` (`--shared`)
    Add {
        /// Thread slug (or convention `<key>` directly when `--shared` is passed)
        first: String,
        /// Convention key (required for a thread; omit when `--shared` is passed)
        second: Option<String>,
        /// Write to workspace-root `conventions.toml` shared across all threads
        #[arg(long)]
        shared: bool,
        #[arg(long)]
        symbol: String,
        #[arg(long, alias = "definition")]
        def: String,
        /// Optional KaTeX macro mapping as `\\macro=\\expansion`
        #[arg(long = "macro")]
        katex_macro: Option<String>,
        /// Optional original notation in the source paper (e.g. `D/E in kott5 §8`)
        #[arg(long = "source-notation")]
        source_notation: Option<String>,
    },
}

#[derive(Subcommand)]
enum ClaimAction {
    /// Set lifecycle disposition (`active`, `parked`, `superseded`, `abandoned`)
    SetLifecycle {
        thread: String,
        claim: String,
        /// active | parked | superseded | abandoned
        lifecycle: String,
    },
    /// Set unhashed frontier scheduling priority (`high`, `normal`, `low`)
    SetPriority {
        thread: String,
        claim: String,
        /// high | normal | low
        priority: String,
    },
    /// Convert a card between `claim`, `definition`, `example`, and `dead_end`
    SetKind {
        thread: String,
        claim: String,
        /// claim | definition | example | dead_end
        kind: String,
        /// Allow converting a `claim` that already has an inline proof or `proof_file` (preserves text)
        #[arg(long)]
        force: bool,
    },
    /// Create a new `claim` card auditing an ingested `library/excerpts/` theorem
    FromExcerpt {
        /// Target thread slug
        thread: String,
        /// Library excerpt reference (`<source>#<excerpt>`)
        excerpt: String,
        /// Optional custom card slug (defaults to unique slug derived from the excerpt)
        #[arg(long)]
        slug: Option<String>,
        /// Optional custom card title (defaults to excerpt title)
        #[arg(long)]
        title: Option<String>,
        /// Lock the seeded `## Statement` immediately
        #[arg(long)]
        lock: bool,
        /// Create an additional audit card even if another active card already audits this excerpt
        #[arg(long)]
        force: bool,
        /// Rewire direct active citers from `sources = ["<source>#<excerpt>"]` to `deps = ["<card>"]`
        #[arg(long)]
        rewire: bool,
    },
}

#[derive(Subcommand)]
enum RefereeAction {
    /// Run zero-token deterministic pre-checks (vacuous stubs, handwaves, unlinked conventions)
    Precheck { thread: String, claim: String },
    /// Record a verdict manually or parse a fenced `autocrank-verdict` block from stdin
    Record {
        thread: String,
        claim: String,
        /// PASS | GAP | FAIL | ABSTAIN (omit to auto-parse from stdin)
        #[arg(long)]
        verdict: Option<String>,
        #[arg(long, default_value = "manual-hitl")]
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
                "refusing to run `autocrank {subcmd}` inside an automated cook/swarm worker (`{COOK_WORKER_ENV}=1`)"
            );
        }
        bail!(
            "refusing to run `autocrank {subcmd}` inside an automated cook/swarm worker (`{COOK_WORKER_ENV}=1`): {detail}"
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
        Commands::Serve { .. } => refuse("serve", "workers must not spawn a web server"),
        Commands::SetupHarness { .. } => refuse(
            "setup-harness",
            "workers must not modify harness hooks or configs",
        ),
        Commands::Cook { action, .. } => match action {
            Some(CookAction::Diff { .. }) => Ok(()),
            Some(CookAction::Merge { .. }) => {
                refuse("cook merge", "workers must not merge cook/swarm branches")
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
            ManuscriptAction::Precheck { .. } | ManuscriptAction::Status { .. } => Ok(()),
            ManuscriptAction::Verify { .. } => refuse(
                "manuscript verify",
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
        Commands::Card { action } => match action {
            ClaimAction::SetLifecycle { .. } => refuse("card set-lifecycle", ""),
            ClaimAction::SetPriority { .. } => refuse("card set-priority", ""),
            ClaimAction::SetKind { .. } => refuse("card set-kind", ""),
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
        },
        Commands::Source { action } => match action {
            SourceAction::Add { transcript, .. } => {
                if transcript.is_some() {
                    refuse("source add --transcript", "")
                } else {
                    Ok(())
                }
            }
            SourceAction::VerifyExcerpt { .. } => refuse(
                "source verify-excerpt",
                "excerpt verification is human-only",
            ),
            SourceAction::Suspect { clear: true, .. } => refuse(
                "source suspect --clear",
                "clearing suspect flags is human-only",
            ),
            SourceAction::AttachTranscript { .. } => refuse("source attach-transcript", ""),
            SourceAction::Edit { .. } => refuse("source edit", ""),
            SourceAction::RenderPage { .. }
            | SourceAction::AddExcerpt { .. }
            | SourceAction::Suspect { clear: false, .. }
            | SourceAction::Search { .. }
            | SourceAction::Fetch { .. }
            | SourceAction::Attach { .. }
            | SourceAction::List => Ok(()),
        },
        // Allowed read-only inspection, worktree-local authoring, hook execution, and dry-run
        // check execution (`RunCheck` executes dry-run without writing `.evidence/`).
        Commands::Init { .. }
        | Commands::NewThread { .. }
        | Commands::NewCard { .. }
        | Commands::MigrateRoutes
        | Commands::Next { .. }
        | Commands::Check { .. }
        | Commands::Status { .. }
        | Commands::RunCheck { .. }
        | Commands::CompilePdf { .. }
        | Commands::Prompt { .. }
        | Commands::Context { .. }
        | Commands::Link { .. }
        | Commands::Convention { .. }
        | Commands::Doctor { .. }
        | Commands::Stats { .. }
        | Commands::Digest { .. }
        | Commands::Audit { .. }
        | Commands::Route { .. }
        | Commands::Export { .. }
        | Commands::Hook { .. } => Ok(()),
    }
}

fn resolve_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    match explicit {
        Some(p) => Ok(p),
        None => Workspace::find_root(&std::env::current_dir()?),
    }
}

fn validate_thread_filter(ws: &Workspace, thread: Option<&str>) -> Result<()> {
    if let Some(tf) = thread
        && !ws.threads.contains_key(tf)
    {
        bail!("unknown thread `{tf}`");
    }
    Ok(())
}

fn apply_source_metadata_overrides(
    root: &std::path::Path,
    slug: &str,
    url: Option<&str>,
    identifier: Option<&str>,
    note: Option<&str>,
) -> Result<Option<crate::model::LibrarySource>> {
    if url.is_none() && identifier.is_none() && note.is_none() {
        return Ok(None);
    }
    let (updated, _) = edit_library_source(
        root,
        slug,
        &EditSourceOpts {
            citation: None,
            kind: None,
            doi: None,
            url,
            identifier,
            ref_note: note,
        },
    )?;
    Ok(Some(updated))
}

#[tokio::main]
#[expect(
    clippy::too_many_lines,
    reason = "legacy CLI dispatch monolith; split incrementally in P2-16"
)]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if is_cook_worker_env() {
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
            let inferred_name = name.unwrap_or_else(|| {
                let abs = if dir.is_absolute() {
                    dir.clone()
                } else {
                    std::env::current_dir().map_or_else(|_| dir.clone(), |c| c.join(&dir))
                };
                abs.canonicalize()
                    .ok()
                    .or(Some(abs))
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                    .filter(|s| !s.is_empty() && s != "." && s != "..")
                    .unwrap_or_else(|| "math-research".to_string())
            });
            let with_nix = if no_nix {
                false
            } else if nix || !tools.is_empty() {
                true
            } else {
                find_executable("nix").is_some()
            };
            let rep = init_workspace_with_options(
                &dir,
                &InitOptions {
                    name: inferred_name.clone(),
                    thread_slug: thread.clone(),
                    mode: mode.into(),
                    theme,
                    tools,
                    with_nix,
                    init_git: !no_git,
                },
            )?;
            println!(
                "Initialized autocrank workspace `{inferred_name}` at {} (thread `{thread}`, mode `{}`)",
                dir.display(),
                VerificationMode::from(mode)
            );
            if rep.nix_scaffolded {
                println!(
                    "Scaffolded flake.nix + .envrc (tools: {})",
                    rep.tools.join(", ")
                );
            }
            if rep.git_initialized {
                println!("Initialized git repository (branch `main`).");
            }
            let dir_hint = if dir.as_os_str() == "." {
                String::new()
            } else {
                format!("cd {} && ", dir.display())
            };
            if rep.nix_scaffolded {
                if find_executable("direnv").is_some() {
                    println!("Next: {dir_hint}direnv allow && autocrank serve");
                } else {
                    println!("Next: {dir_hint}nix develop --command autocrank serve");
                    println!("      (Tip: with direnv + nix-direnv, run `direnv allow` once.)");
                }
            } else {
                println!("Next: {dir_hint}autocrank doctor && autocrank serve");
            }
        }
        Commands::NewThread {
            title,
            slug,
            question,
            mode,
        } => {
            let root = resolve_root(cli.root)?;
            let threads_dir = root.join("threads");
            std::fs::create_dir_all(&threads_dir)?;
            let resolved_slug = match slug {
                Some(s) => s,
                None => unique_slug_in(&threads_dir, &slugify(&title), ""),
            };
            create_thread(&root, &resolved_slug, &title, &question, mode.into())?;
            println!("Created thread `threads/{resolved_slug}`");
        }
        Commands::NewCard {
            thread,
            title,
            kind,
            slug,
            deps,
            targets,
            approach,
            obstruction,
            revisit_when,
        } => {
            let root = resolve_root(cli.root)?;
            let k_low = kind.trim().to_ascii_lowercase();
            if matches!(k_low.as_str(), "reference" | "ref" | "external" | "cited") {
                bail!(
                    "`kind = \"reference\"` was removed: put adopted external theorems once in `library/excerpts/<source>/<slug>.md` (`autocrank source add-excerpt`) and cite them via `sources = [\"source#slug\"]`, or use `--kind definition` / `--kind claim`."
                );
            }
            let parsed_kind = CardKind::parse(&kind).ok_or_else(|| {
                anyhow!(
                    "invalid card kind `{kind}` (expected claim | definition | example | dead_end)"
                )
            })?;
            let (resolved_slug, p) = if parsed_kind == CardKind::DeadEnd {
                create_dead_end_card(
                    &root,
                    &thread,
                    &title,
                    approach.as_deref().unwrap_or(""),
                    obstruction.as_deref().unwrap_or(""),
                    revisit_when.as_deref(),
                    deps,
                    targets,
                    slug.as_deref(),
                )?
            } else {
                if !targets.is_empty()
                    || approach.is_some()
                    || obstruction.is_some()
                    || revisit_when.is_some()
                {
                    bail!(
                        "`--target`, `--approach`, `--obstruction`, and `--revisit-when` are only valid with `--kind dead_end`"
                    );
                }
                let res =
                    create_card_from_title(&root, &thread, &title, parsed_kind, slug.as_deref())?;
                for d in deps {
                    update_claim_link(&root, &thread, &res.0, "deps", &d, true)?;
                }
                res
            };
            println!(
                "Created {} card `{thread}/{resolved_slug}` at {}",
                parsed_kind.label(),
                p.display()
            );
        }
        Commands::MigrateRoutes => {
            let root = resolve_root(cli.root)?;
            let out = migrate_routes(&root)?;
            println!(
                "Migrated {} legacy routes.toml file(s): created {} DEAD card(s) and archived {} active/succeeded note(s) into scratch.md.",
                out.routes_files_removed,
                out.dead_end_cards_created.len(),
                out.scratch_notes_migrated
            );
            for card in &out.dead_end_cards_created {
                println!("  + {card}");
            }
        }
        Commands::MigrateHashes => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let unreceipted = ws.library.unreceipted_verified_count();
            if unreceipted > 0 {
                check_human_only_gate(
                    "migrate-hashes (excerpt receipt backfill)",
                    std::io::stdin().is_terminal(),
                    |k| std::env::var(k).ok(),
                )?;
            }
            let eval = evaluate_workspace(&ws);
            let n = merkle::restamp_legacy_receipts(&ws, &eval, &eval)?;
            let n_ex = if unreceipted > 0 {
                backfill_excerpt_receipts(&root)?
            } else {
                0
            };
            println!(
                "Re-stamped legacy receipts on {n} card(s) and backfilled {n_ex} excerpt verification receipt(s)."
            );
        }
        Commands::LockStatement {
            thread,
            card,
            unlock,
        } => {
            if unlock {
                check_human_only_gate(
                    "lock-statement --unlock",
                    std::io::stdin().is_terminal(),
                    |k| std::env::var(k).ok(),
                )?;
            }
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            if !unlock
                && let Some(td) = ws.threads.get(&thread)
                && let Some(doc) = td.claims.get(&card)
            {
                let cur_sh = merkle::compute_card_statement_hash(
                    doc.frontmatter.kind,
                    &doc.statement_section,
                );
                let existing = ws
                    .load_evidence_strict(&thread, &card)?
                    .and_then(|ev| ev.locked_statement_hash);
                if existing.as_deref().is_some_and(|old| old != cur_sh) {
                    check_human_only_gate(
                        "lock-statement (re-lock modified statement)",
                        std::io::stdin().is_terminal(),
                        |k| std::env::var(k).ok(),
                    )?;
                }
            }
            match lock_card_statement(&ws, &thread, &card, unlock)? {
                Some(h) => println!(
                    "Locked statement on `{thread}/{card}` (statement hash {})",
                    &h[..7.min(h.len())]
                ),
                None => println!("Unlocked statement on `{thread}/{card}`"),
            }
        }
        Commands::Next {
            thread,
            for_card,
            json,
        } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            if let Some(ref tf) = thread
                && !ws.threads.contains_key(tf)
            {
                bail!("unknown thread `{tf}`");
            }
            let for_target: Option<CardKey> = if let Some(ref raw) = for_card {
                let raw_t = raw.trim();
                if let Some((t_part, c_part)) = raw_t.split_once('/') {
                    let Some(td) = ws.threads.get(t_part) else {
                        bail!("unknown thread `{t_part}` in `--for {raw_t}`");
                    };
                    if !td.claims.contains_key(c_part) {
                        bail!("unknown card `{t_part}/{c_part}`");
                    }
                    Some(CardKey::new(t_part, c_part))
                } else if let Some(ref tf) = thread {
                    let td = &ws.threads[tf];
                    if !td.claims.contains_key(raw_t) {
                        bail!("unknown card `{tf}/{raw_t}`");
                    }
                    Some(CardKey::new(tf, raw_t))
                } else {
                    let matches: Vec<CardKey> = ws
                        .threads
                        .iter()
                        .filter(|(_, td)| td.claims.contains_key(raw_t))
                        .map(|(t_slug, _)| CardKey::new(t_slug, raw_t))
                        .collect();
                    match matches.as_slice() {
                        [only] => Some(only.clone()),
                        [] => bail!("unknown card `{raw_t}`"),
                        many => {
                            let list: Vec<String> = many
                                .iter()
                                .map(|k| format!("{}/{}", k.thread, k.card))
                                .collect();
                            bail!(
                                "ambiguous card `{raw_t}` (matches: {}); specify `<thread>/{raw_t}`",
                                list.join(", ")
                            );
                        }
                    }
                }
            } else {
                None
            };
            let ws_eval = evaluate_workspace(&ws);
            let frontier =
                compute_next_frontier_for(&ws, &ws_eval, thread.as_deref(), for_target.as_ref());
            if json {
                println!("{}", serde_json::to_string_pretty(&frontier)?);
            } else {
                if frontier.is_empty() {
                    if let Some(ref tk) = for_target {
                        println!(
                            "No unblocked active cards need attention in cone of `{}/{}`.",
                            tk.thread, tk.card
                        );
                    } else {
                        println!("No unblocked active cards need attention.");
                    }
                } else {
                    if let Some(ref tk) = for_target {
                        println!(
                            "== Next unblocked frontier for {}/{} ({} card(s)) ==",
                            tk.thread,
                            tk.card,
                            frontier.len()
                        );
                    } else {
                        println!("== Next unblocked frontier ({} card(s)) ==", frontier.len());
                    }
                    for (i, item) in frontier.iter().enumerate() {
                        let prio = match item.priority {
                            CardPriority::High => " [HIGH]",
                            CardPriority::Low => " [LOW]",
                            CardPriority::Normal => "",
                        };
                        let unb = if item.unblocks_count > 0 {
                            format!(" | unblocks {}", item.unblocks_count)
                        } else {
                            String::new()
                        };
                        println!(
                            "  {}. [{}]{prio} {}/{} ({}) [{}]{unb}",
                            i + 1,
                            item.reason.label(),
                            item.thread,
                            item.card,
                            item.title,
                            item.label
                        );
                        println!("     -> {}", item.suggested_action);
                    }
                }
                let signoff = compute_signoff_queue_for(
                    &ws,
                    &ws_eval,
                    thread.as_deref(),
                    for_target.as_ref(),
                );
                if !signoff.is_empty() {
                    println!(
                        "\n== Human sign-off queue ({} root card(s)) ==",
                        signoff.len()
                    );
                    for (i, s) in signoff.iter().take(10).enumerate() {
                        let tag = if s.is_suspect {
                            "suspect source"
                        } else if s.is_abstained {
                            "referee abstained"
                        } else {
                            "draft excerpts"
                        };
                        let detail = if s.is_abstained {
                            s.abstain_reason
                                .as_deref()
                                .map(|r| format!("reason: {r}"))
                                .unwrap_or_else(|| "human review required".into())
                        } else {
                            format!("{} direct", s.direct_count.max(s.suspect_excerpts.len()))
                        };
                        println!(
                            "  {}. [{}] {}/{} ({}) | {} · blocks clean green on {} downstream",
                            i + 1,
                            tag,
                            s.thread,
                            s.card,
                            s.title,
                            detail,
                            s.blast_radius
                        );
                    }
                }
            }
        }
        Commands::Check {
            thread,
            strict_math,
        } => {
            let root = resolve_root(cli.root)?;
            let conflict_files = crate::merge::scan_workspace_conflict_markers(&root);
            let mut total_errors = 0usize;
            for cf in &conflict_files {
                if let Some(ref tf) = thread
                    && cf.starts_with("threads/")
                    && !cf.starts_with(&format!("threads/{tf}/"))
                {
                    continue;
                }
                eprintln!("[ERROR] {cf}: unresolved Git conflict markers (`<<<<<<<`)");
                total_errors += 1;
            }
            let ws = Workspace::load(&root)?;
            validate_thread_filter(&ws, thread.as_deref())?;
            let ws_eval = evaluate_workspace(&ws);
            let check_diags: &[String] = match thread.as_deref() {
                Some(tf) => &ws_eval.threads[tf].diagnostics,
                None => &ws_eval.diagnostics,
            };
            for d in check_diags {
                eprintln!("[ERROR] {d}");
                total_errors += 1;
            }
            let mut katex_warnings: Vec<String> = Vec::new();
            let mut stale_warnings: Vec<String> = Vec::new();

            if thread.is_none() {
                for w in crate::markdown::lint_katex_conventions(&ws.conventions) {
                    katex_warnings.push(format!("conventions.toml: {w}"));
                }
            }

            for (slug, td) in &ws.threads {
                if let Some(ref tf) = thread
                    && tf != slug
                {
                    continue;
                }
                let eval = &ws_eval.threads[slug];
                for (cid, st) in &eval.states {
                    let is_active = td
                        .claims
                        .get(cid)
                        .is_some_and(|c| c.frontmatter.lifecycle == Lifecycle::Active);
                    if is_active {
                        if st.check_modified_since_referee {
                            stale_warnings.push(format!(
                                "{slug}/{cid}: bound check script modified since last blind referee pass (re-run referee)"
                            ));
                        }
                        if st.state == EpistemicState::Stale {
                            stale_warnings.push(format!(
                                "{slug}/{cid}: stale ({}; receipts exist on an older revision)",
                                st.label
                            ));
                        }
                    }
                }
                for w in crate::markdown::lint_katex_conventions(&td.conventions) {
                    katex_warnings.push(format!("threads/{slug}/conventions.toml: {w}"));
                }
                for (cid, doc) in &td.claims {
                    for w in crate::markdown::lint_card_markdown_file(&doc.raw_text) {
                        katex_warnings.push(format!(
                            "threads/{slug}/cards/{cid}.md:L{}: [{}] {}",
                            w.line, w.code, w.message
                        ));
                    }
                }
                for note in &td.notes {
                    if !note.is_manuscript()
                        && std::path::Path::new(&note.slug)
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                    {
                        for w in crate::markdown::lint_katex_markdown(&note.raw_text) {
                            katex_warnings.push(format!(
                                "threads/{slug}/notes/{}:L{}: [{}] {}",
                                note.slug, w.line, w.code, w.message
                            ));
                        }
                    }
                }
            }

            let lean_advisories: Vec<_> = crate::lean::collect_workspace_lean_advisories(&ws)
                .into_iter()
                .filter(|adv| {
                    thread
                        .as_deref()
                        .is_none_or(|tf| adv.card.starts_with(&format!("{tf}/")))
                })
                .collect();
            for w in &katex_warnings {
                eprintln!("[WARN] {w}");
            }
            for w in &stale_warnings {
                eprintln!("[WARN] {w}");
            }
            for adv in &lean_advisories {
                eprintln!("[WARN] {}: [{}] {}", adv.card, adv.code, adv.message);
            }

            if total_errors > 0 {
                bail!("check failed with {total_errors} structural error(s)");
            }
            if strict_math && !katex_warnings.is_empty() {
                bail!(
                    "check failed with {} KaTeX lint warning(s) (`--strict-math`)",
                    katex_warnings.len()
                );
            }
            let total_warnings =
                katex_warnings.len() + stale_warnings.len() + lean_advisories.len();
            if total_warnings > 0 {
                println!(
                    "OK: all threads, schemas, references, and DAG checks passed ({total_warnings} warning(s))."
                );
            } else {
                println!("OK: all threads, schemas, references, and DAG checks passed.");
            }
        }
        Commands::Status { thread, json } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            validate_thread_filter(&ws, thread.as_deref())?;
            let ws_eval = evaluate_workspace(&ws);
            if json {
                let mut out = serde_json::Map::new();
                for slug in ws.threads.keys() {
                    if let Some(ref tf) = thread
                        && tf != slug
                    {
                        continue;
                    }
                    let eval = &ws_eval.threads[slug];
                    out.insert(slug.clone(), serde_json::to_value(&eval.states)?);
                }
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for (slug, td) in &ws.threads {
                    if let Some(ref tf) = thread
                        && tf != slug
                    {
                        continue;
                    }
                    let eval = &ws_eval.threads[slug];
                    println!("== Thread: {slug} ({}) ==", td.config.mode);
                    for (cid, doc) in &td.claims {
                        let st = &eval.states[cid];
                        let kind_tag = doc
                            .frontmatter
                            .kind
                            .short_badge()
                            .map(|b| format!("[{b}] "))
                            .unwrap_or_default();
                        let mut extras = Vec::new();
                        if st.statement_lock_broken {
                            extras.push("LOCK BROKEN".to_string());
                        } else if st.statement_locked {
                            extras.push("LOCKED".to_string());
                        }
                        if st.check_modified_since_referee {
                            extras.push("CHECK MODIFIED".to_string());
                        }
                        if !st.taints.is_empty() {
                            extras.push(format!("FLAGS: {}", st.taints.join("; ")));
                        }
                        let tail = if extras.is_empty() {
                            "clean".to_string()
                        } else {
                            extras.join(" | ")
                        };
                        println!(
                            "  {:<24} {:<26} {}  [{}]  {}",
                            format!("{kind_tag}{cid}"),
                            st.label,
                            st.short_hash,
                            doc.frontmatter.lifecycle,
                            tail
                        );
                    }
                }
            }
        }
        Commands::RunCheck {
            thread,
            claim,
            check,
        } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let td = ws
                .threads
                .get(&thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            let doc = td
                .claims
                .get(&claim)
                .ok_or_else(|| anyhow!("unknown claim `{thread}/{claim}`"))?;
            let ids: Vec<String> = match check {
                Some(c) => vec![c],
                None => doc
                    .frontmatter
                    .checks
                    .iter()
                    .map(|c| c.id.clone())
                    .collect(),
            };
            if ids.is_empty() {
                bail!("no checks declared on `{thread}/{claim}`");
            }
            let is_dead_end = doc.frontmatter.kind == CardKind::DeadEnd;
            let cook_worker = is_cook_worker_env();
            let mut any_failed = false;
            for cid in ids {
                let prev_failing = if cook_worker {
                    None
                } else {
                    ws.load_evidence_strict(&thread, &claim)?.and_then(|ev| {
                        ev.checks
                            .get(&cid)
                            .filter(|p| {
                                !p.passed && !is_dead_end_cx_witness(doc.frontmatter.kind, p.kind)
                            })
                            .cloned()
                    })
                };
                let rec = if cook_worker {
                    execute_bound_check(&ws, &thread, &claim, &cid).await?
                } else {
                    run_bound_check(&ws, &thread, &claim, &cid).await?
                };
                let is_dead_cx = is_dead_end && rec.kind == CheckKind::Falsification;
                let tag = if is_dead_cx {
                    if !rec.passed { "CX WITNESS" } else { "NO CX" }
                } else if rec.passed {
                    "PASS"
                } else {
                    "FAIL"
                };
                println!(
                    "[{tag}] {} ({}) exit={} {}ms hash={}{}",
                    rec.check_id,
                    rec.kind.label(),
                    rec.exit_code,
                    rec.duration_ms,
                    &rec.claim_hash[..7.min(rec.claim_hash.len())],
                    if cook_worker {
                        " [dry-run: worker mode; harness records .evidence/ after exit]"
                    } else {
                        ""
                    }
                );
                if let Some(ref prev) = prev_failing {
                    let prev_e = CheckFailureEntry::from_receipt(prev, None, None);
                    let cur_e = CheckFailureEntry::from_receipt(&rec, None, None);
                    if rec.passed || !prev_e.same_failure_payload(&cur_e) {
                        println!(
                            "  (preserved prior failing receipt for `{}` in .evidence/ check_failure_history)",
                            rec.check_id
                        );
                    }
                }
                if let Some(ref ax) = rec.lean_axioms {
                    println!("  Lean axioms: {ax:?}");
                }
                if let Some(ref sig) = rec.lean_signature {
                    println!("  Lean type:   {sig}");
                }
                if !rec.passed && !is_dead_cx {
                    any_failed = true;
                    if !rec.stderr_tail.trim().is_empty() {
                        eprintln!("{}", rec.stderr_tail.trim());
                    }
                    if !cook_worker && rec.kind == CheckKind::Falsification {
                        println!(
                            "  Hint: counterexample saved in .evidence/ check_failure_history; to prune this approach, run: autocrank new-card {thread} \"<title>\" --kind dead_end --target {claim}"
                        );
                    }
                }
            }
            if any_failed {
                bail!("one or more checks failed");
            }
        }
        Commands::CompilePdf { thread, source } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let (pdf, _) = compile_pdf(&ws, &thread, &source).await?;
            println!("Compiled PDF: {}", pdf.display());
        }
        Commands::Referee { action } => match action {
            RefereeAction::Precheck { thread, claim } => {
                let root = resolve_root(cli.root)?;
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
                reviewer,
                notes,
            } => {
                if is_cook_worker_env() {
                    println!(
                        "[autocrank] skipped `referee record` on `{thread}/{claim}` inside automated worker ({COOK_WORKER_ENV}=1): do not record referee verdicts or touch `.evidence/`; exit now so the harness runs bound checks and a fresh blind referee."
                    );
                    return Ok(());
                }
                let root = resolve_root(cli.root)?;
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
                    None if std::io::stdin().is_terminal() => {
                        if verdict.is_some() {
                            String::new()
                        } else {
                            bail!(
                                "no referee output on stdin (interactive terminal); pipe a fenced `autocrank-verdict` block on stdin or pass `--verdict <PASS|GAP|FAIL|ABSTAIN> --notes \"...\"`"
                            );
                        }
                    }
                    None => {
                        let mut buf = String::new();
                        std::io::stdin().read_to_string(&mut buf)?;
                        buf
                    }
                };
                let (v, parsed_notes, proof_audit, check_audit, excerpt_coverage) = match verdict {
                    Some(vs) => {
                        let parsed_v = RefereeVerdict::parse(&vs).ok_or_else(|| {
                            anyhow!("invalid verdict `{vs}` (expected PASS | GAP | FAIL | ABSTAIN)")
                        })?;
                        let trimmed = raw_notes.trim().to_string();
                        if parsed_v == RefereeVerdict::Abstain && trimmed.is_empty() {
                            bail!(
                                "`--verdict ABSTAIN` requires a concrete non-empty reason in `--notes` or stdin"
                            );
                        }
                        (parsed_v, trimmed, None, None, None)
                    }
                    None => {
                        let p = parse_referee_output_detailed(&raw_notes)?;
                        (
                            p.verdict,
                            p.notes,
                            p.proof_audit,
                            p.check_audit,
                            p.excerpt_coverage,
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
                    proof_audit,
                    check_audit,
                    excerpt_coverage,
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
            } => {
                if is_cook_worker_env() {
                    println!(
                        "[autocrank] skipped `referee run` on `{thread}/{claim}` inside automated worker ({COOK_WORKER_ENV}=1): do not run nested referees or spawn referee subagents; exit now so the harness runs bound checks and a fresh blind referee."
                    );
                    return Ok(());
                }
                let root = resolve_root(cli.root)?;
                let ws = Workspace::load(&root)?;
                let prepared = match prepare_referee_pass(
                    &ws,
                    &thread,
                    &claim,
                    skip_prechecks,
                    None,
                )
                .await?
                {
                    RefereePrep::BlockedByPrecheck {
                        snapshot,
                        precheck,
                        notes,
                        ..
                    } => {
                        for w in &precheck.warnings {
                            eprintln!("[precheck:warn:{}] {}", w.code, w.message);
                        }
                        println!(
                            "Pre-check blocked LLM referee on `{thread}/{claim}` (hash {}); recorded GAP:\n{notes}",
                            snapshot.short_hash
                        );
                        return Ok(());
                    }
                    RefereePrep::Ready(p) => {
                        for w in &p.precheck.warnings {
                            eprintln!("[precheck:warn:{}] {}", w.code, w.message);
                        }
                        p
                    }
                };

                let eff = crate::settings::load_effective_settings(&ws);
                let driver_name = driver
                    .or(eff.default_referee_driver)
                    .unwrap_or_else(|| "claude-code".into());
                let eff_level = match effort.as_deref() {
                    Some(raw) => EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "invalid `--effort` value `{raw}` (expected low | medium | high | max)"
                        )
                    })?,
                    None => eff.default_referee_effort,
                };
                let drivers = load_drivers(&root)?;
                let drv = drivers
                    .drivers
                    .get(&driver_name)
                    .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?;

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
                };
                let RefereeExecResult::Completed(out) =
                    execute_prepared_referee_pass(&prepared, &exec_opts).await?
                else {
                    unreachable!("CLI referee run has no cancellation channel");
                };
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
                println!(
                    "Referee ({driver_name}, {}, effort={eff_level}{model_tag}, {}ms) verdict: {} on {}{pass_note}\n{}",
                    out.invocation.harness,
                    out.invocation.wall_ms,
                    out.verdict,
                    out.snapshot.short_hash,
                    out.notes
                );
            }
            RefereeAction::Fidelity {
                thread,
                claim,
                against,
                against_excerpt,
                driver,
                model,
                effort,
            } => {
                let root = resolve_root(cli.root)?;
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
                let driver_name = driver
                    .or(eff.default_referee_driver)
                    .unwrap_or_else(|| "claude-code".into());
                let eff_level = match effort.as_deref() {
                    Some(raw) => EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "invalid `--effort` value `{raw}` (expected low | medium | high | max)"
                        )
                    })?,
                    None => eff.default_referee_effort,
                };
                let drivers = load_drivers(&root)?;
                let drv = drivers
                    .drivers
                    .get(&driver_name)
                    .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?;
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
                };
                let FidelityExecResult::Completed(out) =
                    execute_fidelity_pass(&prepared, &exec_opts).await?
                else {
                    bail!("fidelity check cancelled");
                };
                for w in &out.invocation.warnings {
                    eprintln!("[warn] {w}");
                }
                let from_short = &out.baseline.from_statement_hash
                    [..7.min(out.baseline.from_statement_hash.len())];
                let to_short =
                    &out.baseline.to_statement_hash[..7.min(out.baseline.to_statement_hash.len())];
                println!(
                    "Statement fidelity `{}` recorded on `{thread}/{claim}` (baseline `{}`, {from_short} -> {to_short}) [effort={eff_level}, {}ms]\n{}",
                    out.verdict, out.baseline.label, out.invocation.wall_ms, out.notes
                );
            }
        },
        Commands::Verify {
            thread,
            claim,
            note,
            waive_gap,
        } => {
            check_human_only_gate("verify", std::io::stdin().is_terminal(), |k| {
                std::env::var(k).ok()
            })?;
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let out =
                crate::workspace::record_human_signoff(&ws, &thread, &claim, &note, waive_gap)
                    .map_err(|e| anyhow!("{e}"))?;
            let by_suffix = out
                .signed_by
                .as_deref()
                .map(|s| format!(" by {s}"))
                .unwrap_or_default();
            let waived_suffix = if out.waived_gap {
                " (waived referee gap)"
            } else {
                ""
            };
            println!(
                "Recorded human sign-off on `{thread}/{claim}` (hash {}){by_suffix}{waived_suffix}",
                out.short_hash
            );
        }
        Commands::Prompt {
            role_flag,
            args,
            against,
            against_excerpt,
        } => {
            let (role, thread, claim) = resolve_prompt_args(role_flag, &args)?;
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let r = PromptRole::from_str(&role)?;
            if r != PromptRole::Fidelity && (against.is_some() || against_excerpt) {
                bail!(
                    "`--against` and `--against-excerpt` are only supported with role `fidelity`"
                );
            }
            if r == PromptRole::Fidelity {
                let cid = claim
                    .as_deref()
                    .ok_or_else(|| anyhow!("role `fidelity` requires a `<claim>` card slug"))?;
                let target = if against_excerpt {
                    FidelityTarget::Excerpt
                } else if let Some(ref_str) = against {
                    FidelityTarget::GitRef(ref_str)
                } else {
                    FidelityTarget::Auto
                };
                let (prompt, _) = compose_fidelity_prompt(&ws, &thread, cid, &target, 50)?;
                print!("{prompt}");
            } else {
                print!("{}", compose_prompt(&ws, &thread, claim.as_deref(), r)?);
            }
        }
        Commands::Context { thread, claim } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            print!("{}", render_thread_context(&ws, &thread, claim.as_deref())?);
        }
        Commands::Link {
            thread,
            claim,
            deps,
            targets,
            sources,
            conventions,
            lean_file,
            lean_decls,
            unlink,
        } => {
            let root = resolve_root(cli.root)?;
            let add = !unlink;
            let mut ops = 0usize;
            for d in deps {
                update_claim_link(&root, &thread, &claim, "deps", &d, add)?;
                ops += 1;
            }
            for t in targets {
                update_claim_link(&root, &thread, &claim, "targets", &t, add)?;
                ops += 1;
            }
            for s in sources {
                update_claim_link(&root, &thread, &claim, "sources", &s, add)?;
                ops += 1;
            }
            for c in conventions {
                update_claim_link(&root, &thread, &claim, "conventions", &c, add)?;
                ops += 1;
            }
            if let Some(lf) = lean_file {
                update_claim_link(&root, &thread, &claim, "lean_file", &lf, add)?;
                ops += 1;
            }
            for ld in lean_decls {
                update_claim_link(&root, &thread, &claim, "lean_decls", &ld, add)?;
                ops += 1;
            }
            if ops == 0 {
                bail!("pass at least one of --dep, --target, --source, or --conv");
            }
            println!(
                "{} {ops} premise link(s) on `{thread}/{claim}`",
                if add { "Added" } else { "Removed" }
            );
        }
        Commands::Convention { action } => match action {
            ConventionAction::List { thread, shared } => {
                let root = resolve_root(cli.root)?;
                let ws = Workspace::load(&root)?;
                if shared || thread.is_none() {
                    if ws.conventions.symbols.is_empty() {
                        println!("No workspace-shared conventions in `conventions.toml`.");
                    } else {
                        println!("== Shared workspace conventions (`conventions.toml`) ==");
                        for (k, cv) in &ws.conventions.symbols {
                            let m = cv
                                .katex_macro
                                .as_ref()
                                .map(|(a, b)| format!(" [macro {a} -> {b}]"))
                                .unwrap_or_default();
                            let s = cv
                                .source_notation
                                .as_deref()
                                .filter(|x| !x.trim().is_empty())
                                .map(|x| format!(" [source: {}]", x.trim()))
                                .unwrap_or_default();
                            println!("  {k:<18} {} — {}{s}{m}", cv.symbol, cv.definition);
                        }
                    }
                } else if let Some(t) = thread {
                    if !ws.threads.contains_key(&t) {
                        bail!("unknown thread `{t}`");
                    }
                    let eff = ws.effective_conventions(&t);
                    if eff.is_empty() {
                        println!("No conventions defined in `{t}` (or workspace root).");
                    } else {
                        for (k, (cv, is_shared, shadows)) in eff {
                            let scope = if is_shared {
                                " [shared]"
                            } else if shadows {
                                " [overrides shared]"
                            } else {
                                ""
                            };
                            let m = cv
                                .katex_macro
                                .as_ref()
                                .map(|(a, b)| format!(" [macro {a} -> {b}]"))
                                .unwrap_or_default();
                            let s = cv
                                .source_notation
                                .as_deref()
                                .filter(|x| !x.trim().is_empty())
                                .map(|x| format!(" [source: {}]", x.trim()))
                                .unwrap_or_default();
                            println!("  {k:<18} {} — {}{scope}{s}{m}", cv.symbol, cv.definition);
                        }
                    }
                }
            }
            ConventionAction::Add {
                first,
                second,
                shared,
                symbol,
                def,
                katex_macro,
                source_notation,
            } => {
                let root = resolve_root(cli.root)?;
                let parsed_macro = match katex_macro {
                    Some(raw) => {
                        let (k, v) = raw.split_once('=').ok_or_else(|| {
                            anyhow!("--macro must be formatted as `\\macro=\\expansion`")
                        })?;
                        Some((k.trim().to_string(), v.trim().to_string()))
                    }
                    None => None,
                };
                if shared {
                    if second.is_some() {
                        bail!(
                            "with `--shared`, pass only `<key>` (no thread slug): `autocrank convention add --shared <key> --symbol ... --def ...`"
                        );
                    }
                    add_shared_convention(
                        &root,
                        &first,
                        &symbol,
                        &def,
                        parsed_macro,
                        source_notation,
                    )?;
                    println!("Saved shared convention `{first}` in `conventions.toml`");
                } else {
                    let key = second.ok_or_else(|| {
                        anyhow!("missing `<key>`: pass `<thread> <key>` or pass `--shared <key>`")
                    })?;
                    add_convention(
                        &root,
                        &first,
                        &key,
                        &symbol,
                        &def,
                        parsed_macro,
                        source_notation,
                    )?;
                    println!("Saved convention `{key}` in `threads/{first}/conventions.toml`");
                }
            }
        },
        Commands::Card { action } => match action {
            ClaimAction::SetLifecycle {
                thread,
                claim,
                lifecycle,
            } => {
                let root = resolve_root(cli.root)?;
                let lc = Lifecycle::parse(&lifecycle).ok_or_else(|| {
                    anyhow!(
                        "invalid lifecycle `{lifecycle}` (expected active | parked | superseded | abandoned)"
                    )
                })?;
                set_claim_lifecycle(&root, &thread, &claim, lc)?;
                if lc != Lifecycle::Active
                    && let Ok(ws) = Workspace::load(&root)
                {
                    let mut active_dependents = Vec::new();
                    for (t_slug, td) in &ws.threads {
                        for (c_id, cdoc) in &td.claims {
                            if cdoc.frontmatter.lifecycle != Lifecycle::Active
                                || cdoc.frontmatter.kind == CardKind::DeadEnd
                            {
                                continue;
                            }
                            if cdoc.frontmatter.deps.iter().any(|raw| {
                                let (dt, dc) = crate::merkle::parse_card_ref(t_slug, raw);
                                dt == thread && dc == claim
                            }) {
                                active_dependents.push(format!("{t_slug}/{c_id}"));
                            }
                        }
                    }
                    if !active_dependents.is_empty() {
                        eprintln!(
                            "[warn] `{thread}/{claim}` is now `{lc}`, but active card(s) still depend on it: {} (unlink or re-activate to keep `autocrank audit` clean)",
                            active_dependents.join(", ")
                        );
                    }
                }
                println!("Updated `{thread}/{claim}` lifecycle -> {lc}");
            }
            ClaimAction::SetPriority {
                thread,
                claim,
                priority,
            } => {
                let root = resolve_root(cli.root)?;
                let prio = CardPriority::parse(&priority).ok_or_else(|| {
                    anyhow!("invalid priority `{priority}` (expected high | normal | low)")
                })?;
                set_claim_priority(&root, &thread, &claim, prio)?;
                println!("Updated `{thread}/{claim}` priority -> {prio}");
            }
            ClaimAction::SetKind {
                thread,
                claim,
                kind,
                force,
            } => {
                let root = resolve_root(cli.root)?;
                let new_kind = CardKind::parse(&kind).ok_or_else(|| {
                    anyhow!(
                        "invalid card kind `{kind}` (expected claim | definition | example | dead_end)"
                    )
                })?;
                if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
                    bail!("invalid thread or card slug");
                }
                let card_path = root
                    .join("threads")
                    .join(&thread)
                    .join("cards")
                    .join(format!("{claim}.md"));
                if !card_path.is_file() {
                    bail!("unknown card `{thread}/{claim}`");
                }
                let cur_raw = std::fs::read_to_string(&card_path)?;
                let cur_doc = parse_claim_file(&cur_raw)?;
                if cur_doc.frontmatter.kind == CardKind::Claim && new_kind != CardKind::Claim {
                    check_human_only_gate(
                        "card set-kind <claim -> non-claim>",
                        std::io::stdin().is_terminal(),
                        |k| std::env::var(k).ok(),
                    )?;
                }
                let out = set_card_kind(&root, &thread, &claim, new_kind, force)?;
                if out.changed {
                    println!(
                        "Updated `{thread}/{claim}` kind: {} -> {}",
                        out.old_kind, out.new_kind
                    );
                } else {
                    println!(
                        "`{thread}/{claim}` is already `kind = \"{}\"` (no change).",
                        out.new_kind
                    );
                }
            }
            ClaimAction::FromExcerpt {
                thread,
                excerpt,
                slug,
                title,
                lock,
                force,
                rewire,
            } => {
                let root = resolve_root(cli.root)?;
                let out = create_card_from_excerpt_with_rewire(
                    &root,
                    &thread,
                    &excerpt,
                    slug.as_deref(),
                    title.as_deref(),
                    lock,
                    force,
                    rewire,
                )?;
                for w in &out.warnings {
                    eprintln!("[warn] {w}");
                }
                println!(
                    "Created `{thread}/{}` auditing `{}` ({})",
                    out.slug,
                    out.audited_excerpt,
                    out.path.display()
                );
                if !out.conventions.is_empty() {
                    println!("  conventions: {}", out.conventions.join(", "));
                }
                if !out.sources.is_empty() {
                    println!("  context sources: {}", out.sources.join(", "));
                }
                if out.locked {
                    println!("  statement locked in .evidence/{thread}/{}.json", out.slug);
                }
                if rewire && !out.rewired_citers.is_empty() {
                    println!(
                        "  rewired direct citers ({}): {}",
                        out.rewired_citers.len(),
                        out.rewired_citers.join(", ")
                    );
                } else if !out.direct_citers.is_empty() {
                    println!(
                        "  direct citers ({}): {}",
                        out.direct_citers.len(),
                        out.direct_citers.join(", ")
                    );
                    println!("  after this audit passes, rewire direct citers with:");
                    for citer in &out.direct_citers {
                        if let Some((ct, cc)) = citer.split_once('/') {
                            let dep_ref = if ct == thread {
                                out.slug.clone()
                            } else {
                                format!("{thread}/{}", out.slug)
                            };
                            println!(
                                "    autocrank link {ct} {cc} --dep {dep_ref} && autocrank link {ct} {cc} --source {} --unlink",
                                out.audited_excerpt
                            );
                        }
                    }
                }
                if !out.transitive_citers.is_empty() {
                    println!(
                        "  transitive dependents ({}): {} (manual review needed)",
                        out.transitive_citers.len(),
                        out.transitive_citers.join(", ")
                    );
                }
            }
        },
        Commands::Doctor { probe } => {
            println!("== autocrank doctor ==");
            println!("\nSubscription CLIs & local models:");
            for (bin, drv) in [
                ("claude", "claude-code"),
                ("codex", "codex-cli"),
                ("agy", "agy-cli"),
                ("gemini", "gemini-cli"),
                ("ollama", "ollama-local"),
            ] {
                match find_executable(bin) {
                    Some(p) => println!("  [ok]      {bin:<12} ({drv}) -> {}", p.display()),
                    None => println!("  [missing] {bin:<12} ({drv})"),
                }
            }
            println!("\nAPI keys (optional):");
            for (env_k, drv) in [
                ("ANTHROPIC_API_KEY", "anthropic-api"),
                ("OPENAI_API_KEY", "openai-api"),
                ("GEMINI_API_KEY", "gemini-api"),
            ] {
                let present = std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty());
                println!(
                    "  [{}] {env_k:<18} ({drv})",
                    if present { "set    " } else { "unset  " }
                );
            }
            println!("\nMath, PDF, & VCS tools:");
            let mut missing_tools: std::collections::BTreeSet<&str> =
                std::collections::BTreeSet::new();
            for bin in [
                "git",
                "pdftotext",
                "pdftoppm",
                "python3",
                "sage",
                "gp",
                "lean",
                "lake",
                "leanchecker",
                "pdflatex",
                "typst",
            ] {
                match find_executable(bin) {
                    Some(p) => println!("  [ok]      {bin:<12} -> {}", p.display()),
                    None => {
                        println!("  [missing] {bin:<12}");
                        missing_tools.insert(bin);
                    }
                }
            }
            let (rec_dev, rec_ref) = detect_default_drivers();
            println!("\nRecommended drivers on this machine: dev=`{rec_dev}`, referee=`{rec_ref}`");

            let mut has_nix_flake = false;
            let resolved_root = resolve_root(cli.root.clone()).ok();
            if let Some(ref root) = resolved_root
                && let Ok(ws) = Workspace::load(root)
            {
                println!("\nWorkspace `{}` ({}):", ws.config.name, root.display());
                match load_drivers(root) {
                    Err(e) => println!("  [error]   drivers config failed to load: {e}"),
                    Ok(drivers) => {
                        let eff = crate::settings::load_effective_settings(&ws);
                        for (role, drv_opt) in [
                            ("default_dev_driver", eff.default_dev_driver.as_deref()),
                            (
                                "default_referee_driver",
                                eff.default_referee_driver.as_deref(),
                            ),
                        ] {
                            let Some(name) = drv_opt else {
                                println!("  [warn]    {role} is unset");
                                continue;
                            };
                            match drivers.drivers.get(name) {
                                None => println!(
                                    "  [error]   {role} = `{name}` not found in drivers.toml"
                                ),
                                Some(DriverConfig::Cli { cmd, .. }) => {
                                    let bin = cmd.first().map_or("", |s| s.as_str());
                                    if find_executable(bin).is_some()
                                        || std::path::Path::new(bin).is_file()
                                    {
                                        println!(
                                            "  [ok]      {role} = `{name}` (CLI `{bin}` found)"
                                        );
                                        if detect_cli_family(bin) == "claude"
                                            && std::env::var("ANTHROPIC_API_KEY")
                                                .is_ok_and(|v| !v.trim().is_empty())
                                        {
                                            println!(
                                                "  [warn]    ANTHROPIC_API_KEY is set in this shell — `{bin}` will bill API credits instead of Claude Pro/Max subscription OAuth"
                                            );
                                        }
                                    } else {
                                        println!(
                                            "  [warn]    {role} = `{name}` requires CLI `{bin}`, which is not in PATH"
                                        );
                                    }
                                }
                                Some(DriverConfig::Anthropic { api_key_env, .. }) => {
                                    let set = std::env::var(api_key_env)
                                        .is_ok_and(|v| !v.trim().is_empty());
                                    if set {
                                        println!(
                                            "  [ok]      {role} = `{name}` ({api_key_env} set)"
                                        );
                                    } else if rec_ref != name {
                                        println!(
                                            "  [warn]    {role} = `{name}` needs `{api_key_env}` (unset; consider setting `{rec_ref}` in project.toml)"
                                        );
                                    } else {
                                        println!(
                                            "  [warn]    {role} = `{name}` needs `{api_key_env}` (unset; export it or install a subscription CLI like claude/codex/gemini)"
                                        );
                                    }
                                }
                                Some(DriverConfig::OpenAiCompat {
                                    api_key_env,
                                    base_url,
                                    ..
                                }) => match api_key_env {
                                    Some(env_k) => {
                                        let set = std::env::var(env_k)
                                            .is_ok_and(|v| !v.trim().is_empty());
                                        if set {
                                            println!("  [ok]      {role} = `{name}` ({env_k} set)");
                                        } else {
                                            println!(
                                                "  [warn]    {role} = `{name}` needs `{env_k}` (unset; consider `{rec_ref}`)"
                                            );
                                        }
                                    }
                                    None => println!(
                                        "  [ok]      {role} = `{name}` (local endpoint {base_url})"
                                    ),
                                },
                            }
                        }
                    }
                }
                if root.join("flake.nix").is_file() && find_executable("nix").is_some() {
                    has_nix_flake = true;
                    let missing_runners: Vec<String> = ws
                        .config
                        .runners
                        .values()
                        .filter_map(|cmd| cmd.first())
                        .filter(|bin| {
                            !bin.is_empty()
                                && find_executable(bin).is_none()
                                && !std::path::Path::new(bin).is_file()
                        })
                        .cloned()
                        .collect();
                    if !missing_runners.is_empty() {
                        if find_executable("direnv").is_some() {
                            println!(
                                "  [hint]    flake.nix present and runner(s) missing from PATH ({}) — run `direnv allow` (then `direnv exec . autocrank ...`) or `nix develop --command autocrank ...`",
                                missing_runners.join(", ")
                            );
                        } else {
                            println!(
                                "  [hint]    flake.nix present and runner(s) missing from PATH ({}) — enter `nix develop` or run `nix develop --command autocrank ...`",
                                missing_runners.join(", ")
                            );
                        }
                    }
                }
            }
            if probe {
                if let Some(ref root) = resolved_root {
                    for w in crate::drivers::tracked_local_config_warnings(root) {
                        println!("  [warn]    {w}");
                    }
                }
                println!("\nLive driver probes (zero generation tokens):");
                let drivers = load_drivers_optional_ws(resolved_root.as_deref())?;
                let catalog = probe_driver_catalog_optional_ws(
                    resolved_root.as_deref(),
                    &drivers,
                    &std::collections::BTreeMap::new(),
                )
                .await;
                let mut skipped: Vec<String> = Vec::new();
                for entry in &catalog {
                    if !entry.runnable {
                        skipped.push(entry.name.clone());
                        continue;
                    }
                    let tag = if entry.auth_ok {
                        "[ok]     "
                    } else {
                        "[auth]   "
                    };
                    let live_count = entry.models.iter().filter(|m| m.source == "live").count();
                    let mut extras = Vec::new();
                    if let Some(ref dm) = entry.default_model
                        && !dm.trim().is_empty()
                    {
                        extras.push(format!("default: {dm}"));
                    }
                    if live_count > 0 && !entry.auth_status.contains("live model") {
                        extras.push(format!(
                            "{live_count} live {}",
                            if live_count == 1 { "model" } else { "models" }
                        ));
                    }
                    let extra_str = if extras.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", extras.join(", "))
                    };
                    println!(
                        "  {tag} {:<16} {}{extra_str}",
                        entry.name, entry.auth_status
                    );
                    if let Some(ref note) = entry.billing_note {
                        println!("            note: {note}");
                    }
                }
                if !skipped.is_empty() {
                    println!(
                        "  [skipped] not installed or API key unset: {}",
                        skipped.join(", ")
                    );
                }
            }
            let install_hints = format_doctor_install_hints(
                &missing_tools,
                cfg!(target_os = "macos"),
                has_nix_flake,
            );
            if !install_hints.is_empty() {
                println!("\nInstall hints (only install the tools your project needs):");
                for hint in install_hints {
                    println!("  {hint}");
                }
            }
        }
        Commands::Digest { thread } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            validate_thread_filter(&ws, thread.as_deref())?;
            print!("{}", render_digest(&ws, thread.as_deref()));
        }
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
        } => {
            if let Some(cook_action) = action {
                let root = resolve_root(cli.root)?;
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
                        let outcome =
                            merge_cook_branch(&root, &branch, accept_drift, keep_branch).await?;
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
                                "Recorded `AcceptedRevision` statement history for: {}",
                                list.join(", ")
                            );
                        }
                    }
                }
            } else {
                let root = resolve_root(cli.root)?;
                let ws = Workspace::load(&root)?;
                let resolved_for: Option<CardKey> = if let Some(ref raw_for) = for_card {
                    let raw_t = raw_for.trim();
                    if let Some((t_part, c_part)) = raw_t.split_once('/') {
                        if let Some(ref explicit_t) = thread
                            && explicit_t != t_part
                        {
                            bail!(
                                "conflicting `--thread {explicit_t}` and `--for {t_part}/{c_part}` (omit `--thread` or pass `--thread {t_part}`)"
                            );
                        }
                        if ws.card(t_part, c_part).is_none() {
                            bail!("unknown card `{t_part}/{c_part}`");
                        }
                        Some(CardKey::new(t_part, c_part))
                    } else if let Some(ref t_slug) = thread {
                        if ws.card(t_slug, raw_t).is_none() {
                            bail!("unknown card `{t_slug}/{raw_t}`");
                        }
                        Some(CardKey::new(t_slug, raw_t))
                    } else {
                        let matches: Vec<CardKey> = ws
                            .threads
                            .iter()
                            .filter(|(_, td)| td.claims.contains_key(raw_t))
                            .map(|(t_slug, _)| CardKey::new(t_slug, raw_t))
                            .collect();
                        match matches.as_slice() {
                            [only] => Some(only.clone()),
                            [] => bail!("unknown card `{raw_t}`"),
                            many => {
                                let list: Vec<String> = many
                                    .iter()
                                    .map(|k| format!("{}/{}", k.thread, k.card))
                                    .collect();
                                bail!(
                                    "ambiguous card `{raw_t}` (matches: {}); specify `<thread>/{raw_t}`",
                                    list.join(", ")
                                );
                            }
                        }
                    }
                } else {
                    None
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
                let dev = dev_driver
                    .or(eff.default_dev_driver)
                    .unwrap_or_else(|| "claude-code".into());
                let ref_d = referee_driver
                    .or(eff.default_referee_driver)
                    .unwrap_or_else(|| "claude-code".into());
                let dev_eff = match dev_effort.as_deref() {
                    Some(raw) => EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "invalid `--dev-effort` value `{raw}` (expected low | medium | high | max)"
                        )
                    })?,
                    None => eff.default_dev_effort,
                };
                let ref_eff = match referee_effort.as_deref() {
                    Some(raw) => EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "invalid `--referee-effort` value `{raw}` (expected low | medium | high | max)"
                        )
                    })?,
                    None => eff.default_referee_effort,
                };
                let so_eff = match second_opinion_effort.as_deref() {
                    Some(raw) => Some(EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "invalid `--second-opinion-effort` value `{raw}` (expected low | medium | high | max)"
                        )
                    })?),
                    None => None,
                };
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
                if let Some(flag_desc) =
                    crate::drivers::dev_driver_unattended_flag_description(dev_cfg)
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
                            "Unattended cook passes `{flag_desc}` inside an isolated git worktree so the agent can edit cards and run checks without prompts.\nAllow unattended worker permissions for this workspace and save to .autocrank/local.toml? [y/N] "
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
                            "Unattended worker permissions are not enabled for this workspace (`{flag_desc}`). Pass `--allow-unattended` once to opt in and save to .autocrank/local.toml, or enable it in /settings."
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
                    },
                    None,
                )
                .await?;
                println!("Cook finished on branch `{branch}`");
            }
        }
        Commands::Source { action } => match action {
            SourceAction::Add {
                targets,
                id,
                kind,
                citation,
                title,
                doi,
                url,
                identifier,
                note,
                transcript,
                symlink,
                scanned,
                unrefereed,
            } => {
                let root = resolve_root(cli.root)?;
                let parsed_kind = match kind.as_deref() {
                    Some(raw) => Some(SourceKind::parse(raw).ok_or_else(|| {
                        anyhow!(
                            "unknown source kind `{raw}` (expected book, paper, notes, formal, reference, pdf, or arxiv)"
                        )
                    })?),
                    None => None,
                };
                if targets.is_empty() {
                    if let Some(ref cit) = citation {
                        let (slug, entry) = add_reference_source(
                            &root,
                            &ManualSourceOpts {
                                id: id.as_deref(),
                                kind: parsed_kind.unwrap_or(SourceKind::Reference),
                                citation: cit,
                                doi: doi.as_deref(),
                                url: url.as_deref(),
                                identifier: identifier.as_deref(),
                                ref_note: note.as_deref(),
                                bibtex: None,
                                unrefereed,
                                transcript: transcript.as_deref(),
                            },
                        )?;
                        println!(
                            "Added reference `{slug}` [{}, {}] — {}",
                            entry.effective_kind().label(),
                            entry.provenance.label(),
                            entry.citation
                        );
                    } else if let Some(ref raw_doi) = doi {
                        let (slug, mut entry) = add_doi_source(
                            &root,
                            raw_doi,
                            id.as_deref(),
                            None,
                            parsed_kind,
                            unrefereed,
                        )
                        .await?;
                        if let Some(updated) = apply_source_metadata_overrides(
                            &root,
                            &slug,
                            url.as_deref(),
                            identifier.as_deref(),
                            note.as_deref(),
                        )? {
                            entry = updated;
                        }
                        if let Some(ref tr) = transcript {
                            attach_transcript(&root, &slug, tr)?;
                        }
                        println!(
                            "Added DOI source `{slug}` [{}, {}] — {}",
                            entry.effective_kind().label(),
                            entry.provenance.label(),
                            entry.citation
                        );
                    } else {
                        bail!(
                            "provide one or more targets (arXiv ID, DOI, `.bib`, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, PDF path/URL) or pass `--citation \"...\"` / `--doi \"...\"`"
                        );
                    }
                } else {
                    let has_dir = targets.iter().any(|t| PathBuf::from(t).is_dir());
                    if (targets.len() > 1 || has_dir)
                        && (id.is_some() || citation.is_some() || transcript.is_some())
                    {
                        bail!(
                            "`--id`, `--citation`, and `--transcript` can only be used when adding a single source (not multiple targets or a directory)"
                        );
                    }
                    for target in targets {
                        let local_path = PathBuf::from(&target);
                        if local_path.exists() {
                            if local_path.is_dir() {
                                let pdfs = collect_pdf_files(std::slice::from_ref(&local_path));
                                if pdfs.is_empty() {
                                    println!("No .pdf files found under {}", local_path.display());
                                    continue;
                                }
                                let mut existing_shas: std::collections::BTreeMap<String, String> =
                                    load_library(&root)
                                        .index
                                        .sources
                                        .into_iter()
                                        .filter_map(|(s, src)| src.sha256.map(|h| (h, s)))
                                        .collect();
                                for f in pdfs {
                                    if let Ok(bytes) = std::fs::read(&f) {
                                        let sha = crate::merkle::sha256_bytes(&bytes);
                                        if let Some(existing_slug) = existing_shas.get(&sha) {
                                            println!(
                                                "Skipped {} (already registered as `{existing_slug}`)",
                                                f.display()
                                            );
                                            continue;
                                        }
                                        let (slug, entry) = add_local_pdf_with_options(
                                            &root,
                                            &f,
                                            &PdfAddOptions {
                                                kind: parsed_kind,
                                                use_symlink: symlink,
                                                scanned,
                                                unrefereed,
                                                ..Default::default()
                                            },
                                        )
                                        .await?;
                                        existing_shas.insert(sha, slug.clone());
                                        println!(
                                            "Added local PDF `{slug}` [{}] — {}",
                                            entry.provenance.label(),
                                            entry.citation
                                        );
                                    }
                                }
                            } else if local_path
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| e.eq_ignore_ascii_case("bib"))
                            {
                                let raw_bib = std::fs::read_to_string(&local_path)?;
                                if transcript.is_some()
                                    && crate::bibtex::parse_bibtex(&raw_bib)
                                        .is_ok_and(|entries| entries.len() > 1)
                                {
                                    bail!(
                                        "`--transcript` can only be used with a single-entry `.bib` file (attach transcripts individually via `autocrank source attach-transcript <id> <file>`)"
                                    );
                                }
                                let rep = import_bibtex_str(
                                    &root,
                                    &raw_bib,
                                    id.as_deref(),
                                    citation.as_deref(),
                                    parsed_kind,
                                    unrefereed,
                                )?;
                                for (slug, entry) in &rep.added {
                                    if let Some(ref tr) = transcript {
                                        attach_transcript(&root, slug, tr)?;
                                    }
                                    println!(
                                        "Added BibTeX source `{slug}` [{}, {}] — {}",
                                        entry.effective_kind().label(),
                                        entry.provenance.label(),
                                        entry.citation
                                    );
                                }
                                for (key, reason) in &rep.skipped {
                                    println!("Skipped `{key}` ({reason})");
                                }
                            } else {
                                let (slug, entry) = add_local_pdf_with_options(
                                    &root,
                                    &local_path,
                                    &PdfAddOptions {
                                        citation: citation.as_deref(),
                                        explicit_id: id.as_deref(),
                                        kind: parsed_kind,
                                        doi: doi.as_deref(),
                                        url: url.as_deref(),
                                        identifier: identifier.as_deref(),
                                        ref_note: note.as_deref(),
                                        use_symlink: symlink,
                                        scanned,
                                        unrefereed,
                                        transcript: transcript.as_deref(),
                                    },
                                )
                                .await?;
                                println!(
                                    "Added local PDF `{slug}` [{}] — {}",
                                    entry.provenance.label(),
                                    entry.citation
                                );
                            }
                        } else if let Some(arxiv_id) = normalize_arxiv_id(&target) {
                            let (slug, mut entry) =
                                add_arxiv_source(&root, &arxiv_id, id.as_deref()).await?;
                            let arxiv_doi = normalize_doi(&target)
                                .or_else(|| doi.as_deref().and_then(normalize_doi));
                            if arxiv_doi.is_some() || citation.is_some() || unrefereed {
                                let mut idx = crate::library::load_library_index_strict(&root)?;
                                if let Some(saved) = idx.sources.get_mut(&slug) {
                                    if let Some(d) = arxiv_doi {
                                        saved.doi = Some(d);
                                    }
                                    if let Some(ref cit) = citation {
                                        saved.citation = cit.trim().to_string();
                                    }
                                    if unrefereed {
                                        saved.provenance = SourceProvenance::UnrefereedPreprint;
                                    }
                                    entry = saved.clone();
                                    crate::library::save_library_index(&root, &idx)?;
                                }
                            }
                            if let Some(updated) = apply_source_metadata_overrides(
                                &root,
                                &slug,
                                url.as_deref(),
                                identifier.as_deref(),
                                note.as_deref(),
                            )? {
                                entry = updated;
                            }
                            if let Some(ref tr) = transcript {
                                attach_transcript(&root, &slug, tr)?;
                            }
                            println!(
                                "Added arXiv source `{slug}` [{}] — {}",
                                entry.provenance.label(),
                                entry.citation
                            );
                        } else if let Some(tag) = parse_stacks_tag(&target) {
                            let mut out = add_grouped_reference_excerpt(
                                &root,
                                &GroupedRefTarget::Stacks { tag: tag.clone() },
                                id.as_deref(),
                                title.as_deref(),
                                citation.as_deref(),
                            )?;
                            if let Some(updated) = apply_source_metadata_overrides(
                                &root,
                                &out.source_id,
                                url.as_deref(),
                                identifier.as_deref(),
                                note.as_deref(),
                            )? {
                                out.source = updated;
                            }
                            if let Some(ex) = out.excerpt_slug {
                                let verb = if out.reused_excerpt {
                                    "Reused"
                                } else {
                                    "Added"
                                };
                                println!(
                                    "{verb} Stacks Project excerpt `{}#{ex}` (Tag {tag})",
                                    out.source_id
                                );
                            } else {
                                println!(
                                    "Added Stacks Project source `{}` [{}] — {}",
                                    out.source_id,
                                    out.source.provenance.label(),
                                    out.source.citation
                                );
                            }
                        } else if let Some(tag) = parse_kerodon_tag(&target) {
                            let mut out = add_grouped_reference_excerpt(
                                &root,
                                &GroupedRefTarget::Kerodon { tag: tag.clone() },
                                id.as_deref(),
                                title.as_deref(),
                                citation.as_deref(),
                            )?;
                            if let Some(updated) = apply_source_metadata_overrides(
                                &root,
                                &out.source_id,
                                url.as_deref(),
                                identifier.as_deref(),
                                note.as_deref(),
                            )? {
                                out.source = updated;
                            }
                            if let Some(ex) = out.excerpt_slug {
                                let verb = if out.reused_excerpt {
                                    "Reused"
                                } else {
                                    "Added"
                                };
                                println!(
                                    "{verb} Kerodon excerpt `{}#{ex}` (Tag {tag})",
                                    out.source_id
                                );
                            } else {
                                println!(
                                    "Added Kerodon source `{}` [{}] — {}",
                                    out.source_id,
                                    out.source.provenance.label(),
                                    out.source.citation
                                );
                            }
                        } else if let Some((module, decl)) = parse_mathlib_ref(&target) {
                            let mut out = add_grouped_reference_excerpt(
                                &root,
                                &GroupedRefTarget::Mathlib {
                                    module,
                                    decl: decl.clone(),
                                },
                                id.as_deref(),
                                title.as_deref(),
                                citation.as_deref(),
                            )?;
                            if let Some(updated) = apply_source_metadata_overrides(
                                &root,
                                &out.source_id,
                                url.as_deref(),
                                identifier.as_deref(),
                                note.as_deref(),
                            )? {
                                out.source = updated;
                            }
                            if let Some(ex) = out.excerpt_slug {
                                let verb = if out.reused_excerpt {
                                    "Reused"
                                } else {
                                    "Added"
                                };
                                println!(
                                    "{verb} Mathlib excerpt `{}#{ex}` ({decl})",
                                    out.source_id
                                );
                            } else {
                                println!(
                                    "Added Mathlib source `{}` [{}] — {}",
                                    out.source_id,
                                    out.source.provenance.label(),
                                    out.source.citation
                                );
                            }
                        } else if normalize_doi(&target).is_some() {
                            let (slug, mut entry) = add_doi_source(
                                &root,
                                &target,
                                id.as_deref(),
                                citation.as_deref(),
                                parsed_kind,
                                unrefereed,
                            )
                            .await?;
                            if let Some(updated) = apply_source_metadata_overrides(
                                &root,
                                &slug,
                                url.as_deref(),
                                identifier.as_deref(),
                                note.as_deref(),
                            )? {
                                entry = updated;
                            }
                            if let Some(ref tr) = transcript {
                                attach_transcript(&root, &slug, tr)?;
                            }
                            println!(
                                "Added DOI source `{slug}` [{}, {}] — {}",
                                entry.effective_kind().label(),
                                entry.provenance.label(),
                                entry.citation
                            );
                        } else if target.trim().starts_with("https://")
                            || target.trim().starts_with("http://")
                        {
                            let (slug, entry) = add_url_pdf_with_options(
                                &root,
                                &target,
                                &PdfAddOptions {
                                    citation: citation.as_deref(),
                                    explicit_id: id.as_deref(),
                                    kind: parsed_kind,
                                    doi: doi.as_deref(),
                                    identifier: identifier.as_deref(),
                                    ref_note: note.as_deref(),
                                    scanned,
                                    unrefereed,
                                    ..Default::default()
                                },
                            )
                            .await?;
                            if let Some(ref tr) = transcript {
                                attach_transcript(&root, &slug, tr)?;
                            }
                            println!(
                                "Added URL PDF `{slug}` [{}] — {}",
                                entry.provenance.label(),
                                entry.citation
                            );
                        } else {
                            let (slug, entry) = add_local_pdf_with_options(
                                &root,
                                &local_path,
                                &PdfAddOptions {
                                    citation: citation.as_deref(),
                                    explicit_id: id.as_deref(),
                                    kind: parsed_kind,
                                    doi: doi.as_deref(),
                                    url: url.as_deref(),
                                    identifier: identifier.as_deref(),
                                    ref_note: note.as_deref(),
                                    use_symlink: symlink,
                                    scanned,
                                    unrefereed,
                                    transcript: transcript.as_deref(),
                                },
                            )
                            .await?;
                            println!(
                                "Added local PDF `{slug}` [{}] — {}",
                                entry.provenance.label(),
                                entry.citation
                            );
                        }
                    }
                }
            }
            SourceAction::RenderPage {
                source,
                pages,
                out,
                dpi,
            } => {
                let root = resolve_root(cli.root)?;
                let files = render_pdf_pages(&root, &source, &pages, out.as_deref(), dpi).await?;
                if files.is_empty() {
                    println!("No pages rendered for `{source}` ({pages}).");
                } else {
                    for f in files {
                        println!("{}", f.display());
                    }
                }
            }
            SourceAction::AddExcerpt {
                source,
                title,
                pages,
                page,
                locator,
                ocr,
                body,
                stdin,
                context,
                conventions,
            } => {
                let root = resolve_root(cli.root)?;
                let st = if ocr {
                    ExcerptStatus::OcrUnverified
                } else {
                    ExcerptStatus::Draft
                };
                let content_body = if stdin {
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    Some(buf)
                } else {
                    body
                };
                let (slug, path) = create_excerpt_with_meta(
                    &root,
                    &source,
                    &title,
                    pages.as_deref(),
                    page,
                    locator.as_deref(),
                    st,
                    content_body.as_deref(),
                    &context,
                    &conventions,
                )?;
                println!("Created excerpt `{source}#{slug}` at {}", path.display());
            }
            SourceAction::VerifyExcerpt {
                source,
                excerpt,
                all,
            } => {
                check_human_excerpt_verify_gate(std::io::stdin().is_terminal(), |k| {
                    std::env::var(k).ok()
                })?;
                let root = resolve_root(cli.root)?;
                let lib = load_library(&root);
                let verify_target = if lib
                    .index
                    .sources
                    .get(&source)
                    .is_some_and(|s| s.expects_pdf_blob())
                {
                    "source PDF"
                } else {
                    "source"
                };
                if all {
                    let ex_map = lib
                        .excerpts
                        .get(&source)
                        .ok_or_else(|| anyhow!("no excerpts found for source `{source}`"))?;
                    let pending: Vec<(&String, &ExcerptDoc)> = ex_map
                        .iter()
                        .filter(|(slug, _)| !lib.is_excerpt_verified(&source, slug))
                        .collect();
                    if pending.is_empty() {
                        println!("All excerpts on `{source}` are already verified.");
                    } else {
                        println!("Unverified excerpts on `{source}` ({}):", pending.len());
                        for (slug, d) in &pending {
                            println!(
                                "  - `{source}#{slug}` [{}] — {} ({})",
                                d.frontmatter.status.label(),
                                d.frontmatter.title,
                                d.frontmatter
                                    .display_locator()
                                    .unwrap_or_else(|| "location unspecified".to_string())
                            );
                        }
                        print!(
                            "Confirm you visually checked these {} excerpt(s) against the {verify_target} [y/N]: ",
                            pending.len()
                        );
                        std::io::stdout().flush()?;
                        let mut answer = String::new();
                        std::io::stdin().read_line(&mut answer)?;
                        let ans = answer.trim().to_ascii_lowercase();
                        if !matches!(ans.as_str(), "y" | "yes" | "verify") {
                            bail!("Aborted: no excerpts on `{source}` were marked verified.");
                        }
                        let (n_ex, n_restamp) = verify_all_source_excerpts(&root, &source)?;
                        println!(
                            "Verified {n_ex} excerpt(s) on `{source}` (re-stamped {n_restamp} legacy card receipt(s), zero staling)."
                        );
                    }
                } else {
                    let excerpt = excerpt.ok_or_else(|| {
                        anyhow!("provide an `<EXCERPT>` slug or pass `--all` to verify all draft excerpts on `{source}`")
                    })?;
                    let ex = lib
                        .excerpts
                        .get(&source)
                        .and_then(|m| m.get(&excerpt))
                        .ok_or_else(|| anyhow!("unknown excerpt `{source}#{excerpt}`"))?;
                    println!(
                        "Excerpt: `{source}#{excerpt}` — {} (status: {}, {})",
                        ex.frontmatter.title,
                        ex.frontmatter.status.label(),
                        ex.frontmatter
                            .display_locator()
                            .unwrap_or_else(|| "location unspecified".to_string())
                    );
                    let preview: String = ex.body.trim().chars().take(600).collect();
                    println!("---\n{preview}\n---");
                    print!(
                        "Confirm you visually checked this excerpt against the {verify_target} [y/N]: "
                    );
                    std::io::stdout().flush()?;
                    let mut answer = String::new();
                    std::io::stdin().read_line(&mut answer)?;
                    let ans = answer.trim().to_ascii_lowercase();
                    if !matches!(ans.as_str(), "y" | "yes" | "verify") {
                        bail!("Aborted: excerpt `{source}#{excerpt}` was NOT marked verified.");
                    }
                    set_excerpt_status(&root, &source, &excerpt, ExcerptStatus::Verified)?;
                    println!("Verified excerpt `{source}#{excerpt}`");
                }
            }
            SourceAction::Suspect {
                source,
                excerpt,
                clear,
                reason,
            } => {
                if clear {
                    check_human_only_gate(
                        "source suspect --clear",
                        std::io::stdin().is_terminal(),
                        |k| std::env::var(k).ok(),
                    )?;
                }
                let root = resolve_root(cli.root)?;
                set_excerpt_suspect_with_reason(
                    &root,
                    &source,
                    &excerpt,
                    !clear,
                    reason.as_deref(),
                )?;
                let note_suffix = if reason.as_deref().is_some_and(|r| !r.trim().is_empty()) {
                    " (reason appended to ## Notes)"
                } else {
                    ""
                };
                if clear {
                    println!("Cleared suspect flag on excerpt `{source}#{excerpt}`{note_suffix}");
                } else {
                    println!(
                        "Flagged excerpt `{source}#{excerpt}` as suspect (downstream Frontier/Swarm paused){note_suffix}"
                    );
                }
            }
            SourceAction::Search {
                query,
                source,
                limit,
            } => {
                let root = resolve_root(cli.root)?;
                if let Some(ref sf) = source {
                    let lib = load_library(&root);
                    if !lib.index.sources.contains_key(sf) {
                        bail!("unknown source `{sf}`");
                    }
                }
                let report = search_library_detailed(&root, &query, source.as_deref(), limit);
                if report.total_matches == 0 {
                    println!("No matches for `{query}`.");
                } else {
                    for h in &report.hits {
                        println!(
                            "[{}] {} ({})  {}",
                            h.tier, h.source_id, h.location, h.snippet
                        );
                    }
                    if let Some(summary) = report.format_summary() {
                        if report.hits.len() < report.total_matches {
                            println!(
                                "\n{summary}. Pass `--limit <N>` or `--source <id>` to see more."
                            );
                        } else {
                            println!("\n{summary}.");
                        }
                    }
                }
            }
            SourceAction::Fetch { from, symlink } => {
                let root = resolve_root(cli.root)?;
                let mut fetched = 0usize;
                if !from.is_empty() {
                    let matched = hydrate_local_pdfs_from_paths(&root, &from, symlink).await?;
                    for (slug, path) in matched {
                        println!("Attached `{slug}` (SHA-256 match) <- {}", path.display());
                        fetched += 1;
                    }
                }
                let lib = load_library(&root);
                let mut failed = 0usize;
                for (slug, src) in &lib.index.sources {
                    let missing_pdf = src.expects_pdf_blob()
                        && crate::library::resolve_local_pdf_blob(&root, slug, src).is_err();
                    let missing_tex = src
                        .tex_dir
                        .as_ref()
                        .is_some_and(|d| !root.join("library").join(d).is_dir());
                    if !missing_pdf && !missing_tex {
                        continue;
                    }
                    if let Some(ref aid) = src.arxiv_id {
                        match hydrate_arxiv_source(&root, slug, src).await {
                            Ok(()) => {
                                println!("Fetched `{slug}` (arXiv:{aid})");
                                fetched += 1;
                            }
                            Err(e) => {
                                eprintln!("[warn] could not fetch `{slug}` (arXiv:{aid}): {e}");
                                failed += 1;
                            }
                        }
                    } else if let Some(url) = src.downloadable_pdf_url() {
                        match hydrate_url_pdf(&root, slug, src).await {
                            Ok(warn) => {
                                println!("Fetched `{slug}` ({url})");
                                if let Some(w) = warn {
                                    eprintln!("[warn] {w}");
                                }
                                fetched += 1;
                            }
                            Err(e) => {
                                eprintln!("[warn] could not fetch `{slug}` ({url}): {e}");
                                failed += 1;
                            }
                        }
                    }
                }
                let lib_after = load_library(&root);
                let mut still_missing: Vec<(String, String, Option<String>)> = Vec::new();
                for (slug, src) in &lib_after.index.sources {
                    let missing_pdf = src.expects_pdf_blob()
                        && crate::library::resolve_local_pdf_blob(&root, slug, src).is_err();
                    if missing_pdf && src.arxiv_id.is_none() && src.downloadable_pdf_url().is_none()
                    {
                        still_missing.push((
                            slug.clone(),
                            src.citation.clone(),
                            src.sha256.clone(),
                        ));
                    }
                }
                if !still_missing.is_empty() {
                    println!("\nMissing local-only PDF(s) (not downloadable automatically):");
                    for (slug, cit, sha) in &still_missing {
                        let sha_short = sha.as_deref().map_or("unknown", |h| &h[..12.min(h.len())]);
                        println!("  - `{slug}` (sha256 {sha_short}) — {cit}");
                    }
                    println!(
                        "Run `autocrank source fetch --from <dir>` (matches by SHA-256 regardless of filename) or `autocrank source attach <id> <file.pdf>`."
                    );
                }
                println!(
                    "Done ({fetched} source(s) fetched/attached, {failed} download failure(s), {} local PDF(s) still missing).",
                    still_missing.len()
                );
                if failed > 0 {
                    bail!("{failed} source download(s) failed");
                }
            }
            SourceAction::Attach {
                id,
                path,
                symlink,
                force,
                scanned,
            } => {
                let root = resolve_root(cli.root)?;
                let (updated, hash_matched) =
                    attach_local_pdf(&root, &id, &path, symlink, force, scanned).await?;
                let note = if hash_matched {
                    "SHA-256 verified"
                } else {
                    "SHA-256 updated via --force"
                };
                println!(
                    "Attached `{id}` [{}, {note}] <- {}",
                    updated.provenance.label(),
                    path.display()
                );
            }
            SourceAction::AttachTranscript { id, path } => {
                let root = resolve_root(cli.root)?;
                let dest = attach_transcript(&root, &id, &path)?;
                println!("Attached transcript for `{id}` at {}", dest.display());
            }
            SourceAction::Edit {
                id,
                citation,
                kind,
                doi,
                url,
                identifier,
                note,
                force,
            } => {
                if citation.is_none()
                    && kind.is_none()
                    && doi.is_none()
                    && url.is_none()
                    && identifier.is_none()
                    && note.is_none()
                {
                    bail!(
                        "no metadata fields specified; pass at least one of --citation, --kind, --doi, --url, --identifier, --note"
                    );
                }
                let parsed_kind = match kind.as_deref() {
                    Some(raw_k) => Some(SourceKind::parse(raw_k).ok_or_else(|| {
                        anyhow!(
                            "invalid source kind `{raw_k}` (expected book | paper | notes | formal | reference | pdf | arxiv)"
                        )
                    })?),
                    None => None,
                };
                let root = resolve_root(cli.root)?;
                let mut blast_note: Option<(usize, usize)> = None;
                if let Some(ref new_cit) = citation {
                    let lib = load_library(&root);
                    if let Some(existing) = lib.index.sources.get(&id)
                        && crate::merkle::canonicalize_text(&existing.citation)
                            != crate::merkle::canonicalize_text(new_cit.trim())
                        && let Ok(ws) = Workspace::load(&root)
                    {
                        let (direct, total, has_receipts) = source_citation_blast_radius(&ws, &id);
                        if has_receipts && !force {
                            bail!(
                                "editing `citation` on `{id}` changes Merkle hashes for {total} card(s) ({direct} direct) with existing receipts; re-run with `--force` to confirm"
                            );
                        }
                        if total > 0 {
                            blast_note = Some((direct, total));
                        }
                    }
                }
                let (updated, citation_changed) = edit_library_source(
                    &root,
                    &id,
                    &EditSourceOpts {
                        citation: citation.as_deref(),
                        kind: parsed_kind,
                        doi: doi.as_deref(),
                        url: url.as_deref(),
                        identifier: identifier.as_deref(),
                        ref_note: note.as_deref(),
                    },
                )?;
                println!(
                    "Updated `{id}` [{}] — {}",
                    updated.provenance.label(),
                    updated.citation
                );
                if citation_changed && let Some((direct, total)) = blast_note {
                    eprintln!(
                        "[note] `citation` changed on `{id}`; {total} citing card(s) ({direct} direct) will recompute Merkle hashes."
                    );
                }
            }
            SourceAction::List => {
                let root = resolve_root(cli.root)?;
                let lib = load_library(&root);
                if lib.index.sources.is_empty() {
                    println!("Library is empty. Run `autocrank source add <arxiv-id|pdf>`.");
                } else {
                    for (slug, src) in &lib.index.sources {
                        let ex_count = lib.excerpts.get(slug).map_or(0, |m| m.len());
                        println!(
                            "  {:<26} {:<20} ({} excerpt(s))  {}",
                            slug,
                            src.provenance.label(),
                            ex_count,
                            src.citation
                        );
                    }
                }
            }
        },
        Commands::Route { action } => match action {
            RouteAction::List { thread } => {
                let root = resolve_root(cli.root)?;
                let ws = Workspace::load(&root)?;
                let td = ws
                    .threads
                    .get(&thread)
                    .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
                if td.routes.routes.is_empty() {
                    println!(
                        "No routes logged for `{thread}`. Run `autocrank route add {thread} \"...\"`."
                    );
                } else {
                    for (rid, r) in &td.routes.routes {
                        println!("  {:<24} [{:<9}] {}", rid, r.status.label(), r.title);
                        if !r.summary.trim().is_empty() {
                            println!("    summary:  {}", r.summary.trim());
                        }
                        if !r.obstacle.trim().is_empty() {
                            println!("    obstacle: {}", r.obstacle.trim());
                        }
                        if !r.revisit_when.trim().is_empty() {
                            println!("    revisit:  {}", r.revisit_when.trim());
                        }
                    }
                }
            }
            RouteAction::Add {
                thread,
                title,
                slug,
                status,
                summary,
                obstacle,
                revisit_when,
                claims,
            } => {
                let root = resolve_root(cli.root)?;
                let st = RouteStatus::from_str(&status).ok_or_else(|| {
                    anyhow!("invalid route status `{status}` (expected active | parked | dead_end | succeeded)")
                })?;
                let id = add_route(
                    &root,
                    &thread,
                    slug.as_deref(),
                    RouteEntry {
                        title,
                        status: st,
                        summary,
                        obstacle,
                        revisit_when,
                        claims,
                        updated_at: None,
                    },
                )?;
                println!("Added route `{thread}/{id}` [{}]", st.label());
            }
            RouteAction::Set {
                thread,
                route_id,
                status,
                summary,
                obstacle,
                revisit_when,
            } => {
                let root = resolve_root(cli.root)?;
                let st = RouteStatus::from_str(&status).ok_or_else(|| {
                    anyhow!("invalid route status `{status}` (expected active | parked | dead_end | succeeded)")
                })?;
                update_route(
                    &root,
                    &thread,
                    &route_id,
                    st,
                    summary.as_deref(),
                    obstacle.as_deref(),
                    revisit_when.as_deref(),
                )?;
                println!("Updated route `{thread}/{route_id}` -> [{}]", st.label());
            }
        },
        Commands::Manuscript { action } => {
            match action {
                ManuscriptAction::Precheck { thread, path } => {
                    let root = resolve_root(cli.root)?;
                    let ws = Workspace::load(&root)?;
                    let td = ws
                        .threads
                        .get(&thread)
                        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
                    let abs = crate::workspace::safe_join(&td.dir, &path)?;
                    let raw = std::fs::read_to_string(&abs)?;
                    let pre = run_manuscript_prechecks_in_thread(&raw, Some(td));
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
                    let root = resolve_root(cli.root)?;
                    let ws = Workspace::load(&root)?;
                    let eff = crate::settings::load_effective_settings(&ws);
                    let drv = driver
                        .or(eff.default_referee_driver)
                        .unwrap_or_else(|| "claude-code".into());
                    let eff_level = match effort.as_deref() {
                    Some(raw) => EffortLevel::parse(raw).ok_or_else(|| {
                        anyhow!("invalid `--effort` value `{raw}` (expected low | medium | high | max)")
                    })?,
                    None => eff.default_referee_effort,
                };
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
                    let root = resolve_root(cli.root)?;
                    let ws = Workspace::load(&root)?;
                    let td = ws
                        .threads
                        .get(&thread)
                        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
                    let abs = crate::workspace::safe_join(&td.dir, &path)?;
                    let cur_hash = sha256_file(&abs);
                    match load_manuscript_receipt(&root, &thread, &path) {
                        None => println!(
                            "No manuscript verification receipt recorded for `{thread}/{path}`."
                        ),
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
        }
        Commands::Serve {
            host,
            port,
            read_only,
            allow_hosts,
        } => {
            let root = resolve_root(cli.root)?;
            let mode = if read_only {
                AccessMode::ReadOnly
            } else {
                AccessMode::LocalEdit
            };
            web::serve(root, &host, port, mode, &allow_hosts).await?;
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
            let root = resolve_root(cli.root)?;
            if status {
                let st = sync::get_sync_status(&root).await;
                if !st.is_git_repo {
                    println!("Not a Git repository.");
                    return Ok(());
                }
                println!(
                    "Branch: {} (default: {}, origin: {})",
                    st.branch.as_deref().unwrap_or("(detached)"),
                    st.default_branch.as_deref().unwrap_or("unknown"),
                    st.origin_display.as_deref().unwrap_or("missing")
                );
                if st.has_remote_branch {
                    println!(
                        "Upstream (cached): {} ahead, {} behind",
                        st.ahead_count, st.behind_count
                    );
                }
                if !st.overlap_paths.is_empty() {
                    println!(
                        "Potential conflict overlap: {}",
                        st.overlap_paths.join(", ")
                    );
                }
                if st.in_merge_conflict {
                    println!("Sync status: PAUSED ({} conflict(s))", st.conflicts.len());
                    for c in &st.conflicts {
                        println!("  [CONFLICT] {} — {}", c.path, c.reason);
                    }
                    println!(
                        "Resolve via `autocrank sync --resolve <path> --keep mine|theirs` (or edit/ask your agent), then run `autocrank sync` (or `autocrank sync --abort`)."
                    );
                } else {
                    println!(
                        "Local workspace changes ready to sync: {}",
                        st.dirty_paths.len()
                    );
                    for p in st.dirty_paths.iter().take(15) {
                        println!("  ~ {p}");
                    }
                    if st.dirty_paths.len() > 15 {
                        println!("  ... (+{} more)", st.dirty_paths.len() - 15);
                    }
                }
                if !st.skipped_paths.is_empty() {
                    println!("Skipped (not auto-staged): {}", st.skipped_paths.len());
                    for (p, why) in st.skipped_paths.iter().take(10) {
                        println!("  - {p} ({why})");
                    }
                }
                return Ok(());
            }
            if abort {
                let msg = sync::abort_sync(&root).await?;
                println!("{msg}");
                return Ok(());
            }
            if let Some(ref rel_path) = resolve {
                let side_str = keep.as_deref().ok_or_else(|| {
                    anyhow!("`--resolve <path>` requires `--keep mine` or `--keep theirs`")
                })?;
                let side = match side_str.trim().to_ascii_lowercase().as_str() {
                    "mine" | "ours" => sync::ConflictSide::Mine,
                    "theirs" | "remote" => sync::ConflictSide::Theirs,
                    other => {
                        bail!("invalid `--keep` value `{other}` (expected `mine` or `theirs`)")
                    }
                };
                let msg = sync::resolve_sync_conflict(&root, rel_path, side).await?;
                println!("{msg}");
                println!("Run `autocrank sync` once all conflicts are resolved to complete sync.");
                return Ok(());
            }

            let opts = sync::SyncOptions {
                allow_broken_lock,
                pull_default_into_branch: !no_pull_main,
                pull_only,
                skip_source_fetch: no_fetch_sources,
            };
            match sync::run_sync(&root, &opts).await? {
                sync::SyncOutcome::Synced {
                    branch,
                    committed_message,
                    pushed,
                    auto_resolved,
                    skipped_files,
                    warnings,
                    changelog,
                } => {
                    println!(
                        "Synced branch `{branch}` ({}).",
                        if pushed {
                            "pushed to origin"
                        } else {
                            "local merge only"
                        }
                    );
                    if let Some(msg) = committed_message {
                        println!("  Committed: {}", msg.lines().next().unwrap_or(&msg));
                    }
                    if !auto_resolved.is_empty() {
                        println!("  Auto-merged: {}", auto_resolved.join(", "));
                    }
                    for w in &warnings {
                        println!("  [warn] {w}");
                    }
                    if !skipped_files.is_empty() {
                        println!("  Skipped (not auto-staged):");
                        for (p, why) in skipped_files.iter().take(8) {
                            println!("    - {p} ({why})");
                        }
                    }
                    if changelog.is_empty() {
                        println!("  Incoming changes: up to date.");
                    } else {
                        println!("  Incoming math changelog:");
                        for c in &changelog.added_cards {
                            println!("    + card {c}");
                        }
                        for c in &changelog.removed_cards {
                            println!("    - card {c}");
                        }
                        for c in &changelog.newly_stale {
                            println!("    ! STALE {c}");
                        }
                        for c in &changelog.state_changes {
                            println!("    ~ {c}");
                        }
                        for c in &changelog.added_conventions {
                            println!("    + convention {c}");
                        }
                        for s in &changelog.added_sources {
                            println!("    + source {s}");
                        }
                        for s in &changelog.hydrated_sources {
                            println!("    [fetched] {s}");
                        }
                        for w in &changelog.hydrate_warnings {
                            println!("    [warn] {w}");
                        }
                        if !changelog.missing_local_pdfs.is_empty() {
                            println!(
                                "    Missing local PDF(s) (run `autocrank source fetch --from <dir>`):"
                            );
                            for m in &changelog.missing_local_pdfs {
                                println!("      - {m}");
                            }
                        }
                    }
                }
                sync::SyncOutcome::Conflicts {
                    branch,
                    auto_resolved,
                    conflicts,
                    skipped_files,
                } => {
                    println!(
                        "Sync paused on `{branch}`: {} conflict(s) need resolution (nothing was pushed).",
                        conflicts.len()
                    );
                    if !auto_resolved.is_empty() {
                        println!("  Auto-merged cleanly: {}", auto_resolved.join(", "));
                    }
                    for c in &conflicts {
                        println!("  [CONFLICT] {} — {}", c.path, c.reason);
                    }
                    if !skipped_files.is_empty() {
                        println!(
                            "  Skipped (not auto-staged): {} file(s)",
                            skipped_files.len()
                        );
                    }
                    println!("\nNext steps:");
                    println!(
                        "  1. Resolve each file (edit in browser/editor, ask Claude/Codex to combine them, or run:"
                    );
                    println!("       autocrank sync --resolve <path> --keep mine|theirs");
                    println!(
                        "  2. Run `autocrank sync` again to finish and push (or `autocrank sync --abort` to cancel)."
                    );
                    bail!("sync paused due to {} conflict(s)", conflicts.len());
                }
            }
        }
        Commands::Export { out, include_pdfs } => {
            let root = resolve_root(cli.root)?;
            let stats = export::export_static_site(&root, &out, include_pdfs)?;
            println!(
                "Exported static bundle to {} ({} page(s), {} asset(s), {} PDF(s))",
                out.display(),
                stats.pages,
                stats.assets,
                stats.pdfs
            );
        }
        Commands::SetupHarness { force } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let rep = write_harness_files(&root, &ws.config.name, force)?;
            for p in &rep.written {
                let rel = p.strip_prefix(&root).unwrap_or(p);
                println!("Wrote {}", rel.display());
            }
            for p in &rep.skipped {
                let rel = p.strip_prefix(&root).unwrap_or(p);
                println!(
                    "Skipped {} (exists; pass --force to overwrite)",
                    rel.display()
                );
            }
            println!(
                "Harness pack ready ({} written, {} skipped).",
                rep.written.len(),
                rep.skipped.len()
            );
        }
        Commands::Hook { event } => {
            let mut buf = String::new();
            let _ = std::io::stdin().read_to_string(&mut buf);
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let out = evaluate_hook(event.into(), &buf, &cwd);
            if !out.stdout.is_empty() {
                print!("{}", out.stdout);
            }
            if !out.stderr.is_empty() {
                eprint!("{}", out.stderr);
            }
            if out.exit_code != 0 {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "hook subcommand returns exact agent hook exit code"
                )]
                std::process::exit(out.exit_code);
            }
        }
        Commands::Stats { thread, json } => {
            let root = resolve_root(cli.root)?;
            let entries = ledger::load_run_ledger(&root, thread.as_deref());
            let summary = ledger::summarize_ledger(&entries);
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                print!(
                    "{}",
                    ledger::render_stats_table(&summary, thread.as_deref())
                );
            }
        }
        Commands::Audit {
            thread,
            thread_flag,
            json,
            strict,
        } => {
            let root = resolve_root(cli.root)?;
            let ws = Workspace::load(&root)?;
            let ws_eval = evaluate_workspace(&ws);
            let drivers = load_drivers(&ws.root).unwrap_or_default();
            let thread_filter = thread.or(thread_flag);
            let report =
                audit::build_audit_report(&ws, &ws_eval, &drivers, thread_filter.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", audit::render_audit_markdown(&report));
            }
            if strict && report.strict_failed {
                bail!(
                    "audit --strict failed: {} structural/integrity error(s) and {} open claim blocker(s)",
                    report.integrity_errors.len(),
                    report.open_blockers.len()
                );
            }
        }
    }

    Ok(())
}

fn format_doctor_install_hints(
    missing: &std::collections::BTreeSet<&str>,
    is_macos: bool,
    has_nix_flake: bool,
) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    if has_nix_flake {
        return vec![
            "Nix flake detected: add optional tools to `tools = [ ... ]` in `flake.nix`, then run `direnv allow` or `nix develop`."
                .to_string(),
        ];
    }
    let mut hints = Vec::new();
    if missing.contains("git") {
        hints.push(if is_macos {
            "Git (required):             xcode-select --install   # or: brew install git".into()
        } else {
            "Git (required):             sudo apt install git".into()
        });
    }
    if missing.contains("pdftotext") || missing.contains("pdftoppm") {
        hints.push(if is_macos {
            "PDF search/render (rec.):   brew install poppler".into()
        } else {
            "PDF search/render (rec.):   sudo apt install poppler-utils   # dnf: poppler-utils | pacman: poppler".into()
        });
    }
    if missing.contains("python3") {
        hints.push(if is_macos {
            "Python checks (optional):   brew install python".into()
        } else {
            "Python checks (optional):   sudo apt install python3".into()
        });
    }
    if missing.contains("lean") || missing.contains("lake") || missing.contains("leanchecker") {
        hints.push(if is_macos {
            "Lean 4 (optional):          brew install elan-init   # or: curl https://elan.lean-lang.org/elan-init.sh -sSf | sh".into()
        } else {
            "Lean 4 (optional):          curl https://elan.lean-lang.org/elan-init.sh -sSf | sh".into()
        });
    }
    if missing.contains("gp") {
        hints.push(if is_macos {
            "PARI/GP (optional):         brew install pari".into()
        } else {
            "PARI/GP (optional):         sudo apt install pari-gp".into()
        });
    }
    if missing.contains("sage") {
        hints.push(if is_macos {
            "SageMath (optional):        brew install --cask sage".into()
        } else {
            "SageMath (optional):        conda create -n sage -c conda-forge sage   # (not in Ubuntu 24.04 apt; or use Nix)".into()
        });
    }
    if missing.contains("pdflatex") {
        hints.push(if is_macos {
            "LaTeX PDFs (optional):      brew install --cask basictex".into()
        } else {
            "LaTeX PDFs (optional):      sudo apt install texlive-latex-base".into()
        });
    }
    if missing.contains("typst") {
        hints.push(if is_macos {
            "Typst PDFs (optional):      brew install typst".into()
        } else {
            "Typst PDFs (optional):      snap install typst   # or: cargo install --locked typst-cli".into()
        });
    }
    hints
}

fn resolve_prompt_args(
    role_flag: Option<String>,
    args: &[String],
) -> Result<(String, String, Option<String>)> {
    match (role_flag, args) {
        (Some(r), [t]) => Ok((r, t.clone(), None)),
        (Some(r), [t, c]) => Ok((r, t.clone(), Some(c.clone()))),
        (Some(_), [_, _, ..]) => bail!(
            "too many positional arguments when `--role` is passed; expected `<THREAD> [CLAIM]`"
        ),
        (Some(_), []) => {
            bail!(
                "missing `<THREAD>` argument; expected `autocrank prompt --role <ROLE> <THREAD> [CLAIM]`"
            )
        }
        (None, [r, t]) => Ok((r.clone(), t.clone(), None)),
        (None, [r, t, c]) => Ok((r.clone(), t.clone(), Some(c.clone()))),
        (None, [_]) => bail!(
            "missing `<THREAD>` argument; expected `autocrank prompt <ROLE> <THREAD> [CLAIM]` or `--role <ROLE> <THREAD> [CLAIM]`"
        ),
        (None, []) => {
            bail!("missing arguments; expected `autocrank prompt <ROLE> <THREAD> [CLAIM]`")
        }
        (None, [_, _, _, ..]) => {
            bail!("too many positional arguments; expected `<ROLE> <THREAD> [CLAIM]`")
        }
    }
}

#[cfg(test)]
mod doctor_tests {
    use super::format_doctor_install_hints;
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
        use super::{Cli, Commands, CookAction, resolve_prompt_args};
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
        use super::{Cli, VerificationMode, add_shared_convention};
        use crate::workspace::init_workspace;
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
}
