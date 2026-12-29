use crate::cli::{ModeArg, resolve_root};
use crate::library::backfill_excerpt_receipts;
use crate::merkle::{compute_card_statement_hash, evaluate_workspace, restamp_legacy_receipts};
use crate::model::{CardKind, CardPriority, Lifecycle, RouteEntry, RouteStatus, VerificationMode};
use crate::refactor::{
    MoveCardsOutcome, MoveCardsPlan, move_cards, plan_move_cards, promote_convention,
};
use crate::workspace::{
    CardLinkField, DeadEndCardSpec, InitOptions, Workspace, add_route, create_card_from_title,
    create_dead_end_card, create_thread_with_imports, find_executable, init_workspace_with_options,
    is_valid_slug, migrate_routes, parse_claim_file, set_card_kind, set_claim_lifecycle,
    set_claim_priority, slugify, unique_slug_in, update_claim_link, update_route,
};
use crate::workspace_ops::{FromExcerptOptions, create_card_from_excerpt};
use anyhow::{Result, anyhow, bail};
use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum RouteAction {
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
pub(crate) enum ConventionAction {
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
        /// Display symbol (optional when `--tex` is provided)
        #[arg(long, default_value = "")]
        symbol: String,
        /// Mathematical definition (optional for cosmetic macro-only entries with `--tex`)
        #[arg(long, alias = "definition", default_value = "")]
        def: String,
        /// Optional KaTeX macro mapping as `\\macro=\\expansion`
        #[arg(long = "macro")]
        katex_macro: Option<String>,
        /// Optional TeX macro expansion for `\<key>` (e.g. `\\mathcal{O}` for key `cO`)
        #[arg(long)]
        tex: Option<String>,
        /// Optional expanded TeX meaning for a compact shorthand (Merkle-hashed when set)
        #[arg(long = "expanded-tex")]
        expanded_tex: Option<String>,
        /// Optional Typst macro expansion for `<key>`
        #[arg(long)]
        typst: Option<String>,
        /// Optional expanded Typst meaning for a compact shorthand
        #[arg(long = "expanded-typst")]
        expanded_typst: Option<String>,
        /// Optional unhashed provenance ref (e.g. `@stacks/01MB`)
        #[arg(long)]
        origin: Option<String>,
        /// Optional original notation in the source paper (e.g. `D/E in kott5 §8`)
        #[arg(long = "source-notation")]
        source_notation: Option<String>,
    },
    /// Promote a thread-local convention into workspace-root `conventions.toml`
    Promote {
        /// Thread slug owning the thread-local convention
        thread: String,
        /// Convention key to promote
        key: String,
    },
    /// List curated core `[defaults]` vocabulary keys and common tokens
    Vocab,
    /// Set or clear ambient `standing_assumptions` on workspace root, a thread, or a library source
    SetAssumptions {
        /// Thread slug (omit when `--shared` or `--source` is passed)
        #[arg(conflicts_with_all = ["shared", "source"])]
        thread: Option<String>,
        /// Edit workspace-root `conventions.toml`
        #[arg(long, conflicts_with = "source")]
        shared: bool,
        /// Edit a library source in `library/index.toml`
        #[arg(long)]
        source: Option<String>,
        /// Standing assumptions text (omit with `--clear` to remove)
        #[arg(long)]
        text: Option<String>,
        /// Clear `standing_assumptions`
        #[arg(long, conflicts_with = "text")]
        clear: bool,
        /// Replace workspace-root standing assumptions instead of appending (thread scope only)
        #[arg(long, conflicts_with = "append_root")]
        replace_root: bool,
        /// Append after workspace-root standing assumptions (default; thread scope only)
        #[arg(long, conflicts_with = "replace_root")]
        append_root: bool,
        /// Preview affected, stale, and locked cards without writing
        #[arg(long)]
        dry_run: bool,
        /// Proceed even when locked cards' interface hashes change (interactive TTY only)
        #[arg(long)]
        force: bool,
    },
    /// Set or clear a `[defaults]` key=value entry on workspace root, a thread, or a library source
    SetDefault {
        /// `<key>=<value>` assignment (or `<thread>` followed by `<key>=<value>` when targeting a thread)
        first: String,
        /// `<key>=<value>` assignment when `<first>` is a thread slug
        second: Option<String>,
        /// Edit workspace-root `conventions.toml`
        #[arg(long, conflicts_with = "source")]
        shared: bool,
        /// Edit a library source in `library/index.toml`
        #[arg(long)]
        source: Option<String>,
        /// Remove the named `[defaults]` key instead of setting a value
        #[arg(long)]
        unset: bool,
        /// Acknowledge a custom domain-prefixed or non-core key without warning
        #[arg(long)]
        custom: bool,
        /// Preview affected, stale, and locked cards without writing
        #[arg(long)]
        dry_run: bool,
        /// Proceed even when locked cards' interface hashes change (interactive TTY only)
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum ClaimAction {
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
    /// Safely relocate card(s) to another thread (rewiring deps, notes, manuscripts, conventions, and `.evidence/`)
    Move {
        /// Source thread slug
        thread: String,
        /// Card slug(s) in `<thread>` to move (repeatable)
        #[arg(required = true)]
        cards: Vec<String>,
        /// Destination thread slug
        #[arg(long = "to")]
        to_thread: String,
        /// Also include transitive in-thread upstream dependencies of the selected card(s)
        #[arg(long)]
        with_upstream: bool,
        /// Preview the relocation plan without modifying any files
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Factor a helper `claim` or `definition` card out of an existing card without rewriting source prose
    Extract(crate::cli::cards_extract::ExtractCardArgs),
    /// Rewire active cards citing an excerpt to depend on the audited claim card (`<thread>/<card>`)
    RewireExcerpt(crate::cli::cards_extract::RewireExcerptArgs),
    /// Copy a mounted `@<spool>/<id>` item into an editable local card in `<thread>`
    Adopt {
        /// Destination thread slug
        thread: String,
        /// Spool item reference (`@<spool>/<id>`)
        target: String,
        /// Optional custom card slug (defaults to valid unused spool item slug, else title slug)
        #[arg(long)]
        slug: Option<String>,
        /// Rewire active unlocked workspace citers from `@<spool>/<id>` to the new card
        #[arg(long)]
        rewire: bool,
    },
}

pub(crate) struct InitCliArgs {
    pub dir: PathBuf,
    pub name: Option<String>,
    pub thread: String,
    pub mode: ModeArg,
    pub theme: Option<String>,
    pub tools: Vec<String>,
    pub nix: bool,
    pub no_nix: bool,
    pub no_git: bool,
}

pub(crate) fn run_init_command(args: InitCliArgs) -> Result<()> {
    let InitCliArgs {
        dir,
        name,
        thread,
        mode,
        theme,
        tools,
        nix,
        no_nix,
        no_git,
    } = args;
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
    // Scaffold repo-native instructions, Claude Code + Codex + Antigravity skills, and fast hooks.
    crate::harness::write_harness_files(&dir, &inferred_name, false)?;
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
    Ok(())
}

pub(crate) fn run_new_thread_command(
    cli_root: Option<PathBuf>,
    title: String,
    slug: Option<String>,
    question: String,
    mode: ModeArg,
    imports: Vec<String>,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let threads_dir = root.join("threads");
    std::fs::create_dir_all(&threads_dir)?;
    let resolved_slug = match slug {
        Some(s) => s,
        None => unique_slug_in(&threads_dir, &slugify(&title), ""),
    };
    create_thread_with_imports(
        &root,
        &resolved_slug,
        &title,
        &question,
        mode.into(),
        imports,
    )?;
    println!("Created thread `threads/{resolved_slug}`");
    Ok(())
}

#[derive(Args)]
pub(crate) struct NewCardCliArgs {
    pub thread: String,
    pub title: String,
    /// Card role: claim | definition | example | dead_end
    #[arg(long, default_value = "claim")]
    pub kind: String,
    #[arg(long)]
    pub slug: Option<String>,
    /// Upstream premise card(s) this card depends on / branches from (repeatable)
    #[arg(long = "dep")]
    pub deps: Vec<String>,
    /// Library source or excerpt reference(s) to link on creation (repeatable)
    #[arg(long = "source")]
    pub sources: Vec<String>,
    /// Convention key(s) to link on creation (repeatable)
    #[arg(long = "conv")]
    pub conventions: Vec<String>,
    /// Claim slug(s) attacked by a dead_end card (repeatable; empty = thread-wide)
    #[arg(long = "target")]
    pub targets: Vec<String>,
    /// Initial `## Approach` text (for `--kind dead_end`)
    #[arg(long)]
    pub approach: Option<String>,
    /// Initial `## Obstruction` text (for `--kind dead_end`)
    #[arg(long)]
    pub obstruction: Option<String>,
    /// Optional revisit condition (for `--kind dead_end`)
    #[arg(long)]
    pub revisit_when: Option<String>,
}

fn validate_and_pin_spool_dep(
    root: &std::path::Path,
    dep: &str,
    include_auto_hint: bool,
) -> Result<()> {
    let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(dep) else {
        return Ok(());
    };
    let ws = Workspace::load(root)?;
    if let Some(m) = ws.spools.get_mount(mount)
        && m.kind.eq_ignore_ascii_case("corpus")
    {
        let auto_hint = if include_auto_hint {
            format!(" or `--auto @{mount}/{item_id}`")
        } else {
            String::new()
        };
        bail!(
            "spool `@{mount}` has kind = `corpus` and cannot be added to `deps`; use `--source @{mount}/{item_id}`{auto_hint}"
        );
    }
    let pin = crate::workspace_ops::pin_spool_item_for_link(root, mount, item_id)?;
    if !crate::spool::SpoolItem::is_known_dep_kind(&pin.kind) {
        let auto_hint = if include_auto_hint {
            " or `--auto`"
        } else {
            ""
        };
        bail!(
            "spool item `@{mount}/{item_id}` has kind `{}` and belongs in `sources`, not `deps`; use `--source`{auto_hint}",
            pin.kind
        );
    }
    Ok(())
}

pub(crate) fn run_new_card_command(cli_root: Option<PathBuf>, args: NewCardCliArgs) -> Result<()> {
    let NewCardCliArgs {
        thread,
        title,
        kind,
        slug,
        deps,
        sources,
        conventions,
        targets,
        approach,
        obstruction,
        revisit_when,
    } = args;
    let root = resolve_root(cli_root)?;
    let k_low = kind.trim().to_ascii_lowercase();
    if matches!(k_low.as_str(), "reference" | "ref" | "external" | "cited") {
        bail!(
            "`kind = \"reference\"` was removed: put adopted external theorems once in `library/excerpts/<source>/<slug>.md` (`autocrank source add-excerpt`) and cite them via `sources = [\"source#slug\"]`, or use `--kind definition` / `--kind claim`."
        );
    }
    let parsed_kind = CardKind::parse(&kind).ok_or_else(|| {
        anyhow!("invalid card kind `{kind}` (expected claim | definition | example | dead_end)")
    })?;
    let (resolved_slug, p) = if parsed_kind == CardKind::DeadEnd {
        create_dead_end_card(
            &root,
            &thread,
            DeadEndCardSpec {
                title: &title,
                approach: approach.as_deref().unwrap_or(""),
                obstruction: obstruction.as_deref().unwrap_or(""),
                revisit_when: revisit_when.as_deref(),
                deps,
                targets,
                explicit_slug: slug.as_deref(),
                notes: None,
            },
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
        let res = create_card_from_title(&root, &thread, &title, parsed_kind, slug.as_deref())?;
        for d in deps {
            validate_and_pin_spool_dep(&root, &d, false)?;
            update_claim_link(&root, &thread, &res.0, CardLinkField::Deps, &d, true)?;
        }
        res
    };
    for (field, vals) in [
        (CardLinkField::Sources, sources),
        (CardLinkField::Conventions, conventions),
    ] {
        for v in vals {
            if field == CardLinkField::Sources
                && let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(&v)
            {
                crate::workspace_ops::pin_spool_item_for_link(&root, mount, item_id)?;
            }
            update_claim_link(&root, &thread, &resolved_slug, field, &v, true)?;
        }
    }
    println!(
        "Created {} card `{thread}/{resolved_slug}` at {}",
        parsed_kind.label(),
        p.display()
    );
    Ok(())
}

pub(crate) fn run_migrate_routes_command(cli_root: Option<PathBuf>) -> Result<()> {
    let root = resolve_root(cli_root)?;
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
    Ok(())
}

pub(crate) fn run_migrate_hashes_command(cli_root: Option<PathBuf>) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let unreceipted = ws.library.unreceipted_verified_count();
    if unreceipted > 0 {
        crate::cli::require_human_tty("migrate-hashes (excerpt receipt backfill)")?;
    }
    let eval = evaluate_workspace(&ws);
    let n = restamp_legacy_receipts(&ws, &eval, &eval)?;
    let n_slots = crate::manuscript::slot_audit::restamp_legacy_slot_receipts(&ws, &eval)?;
    let n_ex = if unreceipted > 0 {
        backfill_excerpt_receipts(&root)?
    } else {
        0
    };
    println!(
        "Re-stamped legacy receipts on {n} card(s), {n_slots} manuscript slot(s), and backfilled {n_ex} excerpt verification receipt(s)."
    );
    Ok(())
}

pub(crate) fn run_lock_statement_command(
    cli_root: Option<PathBuf>,
    thread: String,
    card: String,
    unlock: bool,
) -> Result<()> {
    if unlock {
        crate::cli::require_human_tty("lock-statement --unlock")?;
    }
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    if !unlock
        && let Some(td) = ws.threads.get(&thread)
        && let Some(doc) = td.claims.get(&card)
    {
        let cur_sh = compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section);
        let cur_ih = crate::merkle::compute_card_interface_hash(&ws, &thread, &card);
        let existing_ev = ws.load_evidence_strict(&thread, &card)?;
        let stmt_broken = existing_ev
            .as_ref()
            .and_then(|ev| ev.locked_statement_hash.as_deref())
            .is_some_and(|old| old != cur_sh);
        let iface_broken = existing_ev
            .as_ref()
            .and_then(|ev| ev.locked_interface_hash.as_deref())
            .is_some_and(|old| old != cur_ih);
        let lean_broken = existing_ev
            .as_ref()
            .is_some_and(|ev| crate::merkle::lean_sig_lock_status(doc, ev).0);
        if stmt_broken || iface_broken || lean_broken {
            crate::cli::require_human_tty("lock-statement (re-lock modified statement)")?;
        }
    }
    match crate::workspace_ops::lock_card_statement(&ws, &thread, &card, unlock)? {
        Some(h) => println!(
            "Locked statement on `{thread}/{card}` (statement hash {})",
            &h[..7.min(h.len())]
        ),
        None => println!("Unlocked statement on `{thread}/{card}`"),
    }
    Ok(())
}

pub(crate) struct LinkCliArgs {
    pub thread: String,
    pub claim: String,
    pub deps: Vec<String>,
    pub targets: Vec<String>,
    pub sources: Vec<String>,
    pub conventions: Vec<String>,
    pub auto_refs: Vec<String>,
    pub sync_body: bool,
    pub apply: bool,
    pub lean_file: Option<String>,
    pub lean_decls: Vec<String>,
    pub unlink: bool,
}

pub(crate) fn run_link_command(cli_root: Option<PathBuf>, args: LinkCliArgs) -> Result<()> {
    let LinkCliArgs {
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
    } = args;
    let root = resolve_root(cli_root)?;
    let add = !unlink;
    let mut ops = 0usize;
    for d in deps {
        if add {
            validate_and_pin_spool_dep(&root, &d, true)?;
        }
        update_claim_link(&root, &thread, &claim, CardLinkField::Deps, &d, add)?;
        ops += 1;
    }
    for t in targets {
        update_claim_link(&root, &thread, &claim, CardLinkField::Targets, &t, add)?;
        ops += 1;
    }
    for s in sources {
        if add && let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(&s) {
            crate::workspace_ops::pin_spool_item_for_link(&root, mount, item_id)?;
        }
        update_claim_link(&root, &thread, &claim, CardLinkField::Sources, &s, add)?;
        ops += 1;
    }
    for raw_auto in auto_refs {
        let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(&raw_auto) else {
            bail!("`--auto` expects an `@<spool>/<id>` reference, got `{raw_auto}`");
        };
        let field = if add {
            crate::cli::spool::pin_and_classify_spool_link(&root, mount, item_id)?
        } else {
            CardLinkField::Deps
        };
        let norm = format!("@{mount}/{item_id}");
        update_claim_link(&root, &thread, &claim, field, &norm, add)?;
        if !add {
            update_claim_link(&root, &thread, &claim, CardLinkField::Sources, &norm, false)?;
        }
        ops += 1;
    }
    if sync_body {
        let ws = Workspace::load(&root)?;
        let doc = ws
            .card(&thread, &claim)
            .ok_or_else(|| anyhow!("unknown card `{thread}/{claim}`"))?;
        let found = crate::workspace_ops::extract_body_spool_refs(
            &doc.statement_section,
            &doc.proof_section,
        );
        let mut missing = Vec::new();
        for (mount, item_id) in found {
            let linked = doc
                .frontmatter
                .deps
                .iter()
                .chain(doc.frontmatter.sources.iter())
                .any(|x| {
                    crate::identifiers::parse_spool_ref(x)
                        == Some((mount.as_str(), item_id.as_str()))
                });
            if !linked {
                missing.push((mount, item_id));
            }
        }
        let mut unpinned: Vec<(String, String)> = Vec::new();
        for raw in doc
            .frontmatter
            .deps
            .iter()
            .chain(doc.frontmatter.sources.iter())
        {
            if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw)
                && ws.spools.get_pin(mount, item_id).is_none()
            {
                let pair = (mount.to_string(), item_id.to_string());
                if !unpinned.contains(&pair) {
                    unpinned.push(pair);
                }
            }
        }
        if missing.is_empty() && unpinned.is_empty() {
            println!(
                "All body `[[@spool/id]]` references on `{thread}/{claim}` are already linked and pinned."
            );
            return Ok(());
        }
        if !apply {
            if !missing.is_empty() {
                println!(
                    "Found {} unlinked `[[@spool/id]]` reference(s) in `{thread}/{claim}` (re-run with `--apply` to wire):",
                    missing.len()
                );
                for (m, id) in &missing {
                    println!("  @{m}/{id}");
                }
            }
            if !unpinned.is_empty() {
                println!(
                    "Found {} linked but unpinned `@spool/id` reference(s) in `{thread}/{claim}` (re-run with `--apply` to pin):",
                    unpinned.len()
                );
                for (m, id) in &unpinned {
                    println!("  @{m}/{id}");
                }
            }
            return Ok(());
        }
        for (m, id) in missing {
            let field = crate::cli::spool::pin_and_classify_spool_link(&root, &m, &id)?;
            let norm = format!("@{m}/{id}");
            update_claim_link(&root, &thread, &claim, field, &norm, true)?;
            ops += 1;
        }
        for (m, id) in unpinned {
            crate::workspace_ops::pin_spool_item_for_link(&root, &m, &id)?;
            ops += 1;
        }
    }
    for c in conventions {
        update_claim_link(&root, &thread, &claim, CardLinkField::Conventions, &c, add)?;
        ops += 1;
    }
    if let Some(lf) = lean_file {
        update_claim_link(&root, &thread, &claim, CardLinkField::LeanFile, &lf, add)?;
        ops += 1;
    }
    for ld in lean_decls {
        update_claim_link(&root, &thread, &claim, CardLinkField::LeanDecls, &ld, add)?;
        ops += 1;
    }
    if ops == 0 {
        bail!(
            "pass at least one of --dep, --target, --source, --auto, --sync-body, --conv, --lean-file, or --lean-decl"
        );
    }
    println!(
        "{} {ops} premise link(s) on `{thread}/{claim}`",
        if add { "Added" } else { "Removed" }
    );
    Ok(())
}

fn print_ambient_impact(
    label: &str,
    impact: &crate::workspace_ops::AmbientScopeImpact,
    dry_run: bool,
) {
    let prefix = if dry_run { "Dry run" } else { "Impact" };
    println!(
        "{prefix} on `{label}`: {} active card(s) affected ({} stale, {} locked)",
        impact.affected_cards, impact.stale_cards, impact.locked_cards
    );
    if !impact.locked_samples.is_empty() {
        let extra = impact
            .locked_cards
            .saturating_sub(impact.locked_samples.len());
        let tail = if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        };
        println!("  locked cards: {}{tail}", impact.locked_samples.join(", "));
    }
}

fn enforce_ambient_lock_gate(
    impact: &crate::workspace_ops::AmbientScopeImpact,
    force: bool,
) -> Result<()> {
    if impact.locked_cards == 0 {
        return Ok(());
    }
    crate::cli::require_human_tty("convention ambient edit affecting locked cards")?;
    if !force {
        bail!(
            "refusing to change locked interface hash of {} card(s) ({}) without `--force` (or unlock affected cards first)",
            impact.locked_cards,
            impact.locked_samples.join(", ")
        );
    }
    Ok(())
}

struct SetAssumptionsArgs {
    thread: Option<String>,
    shared: bool,
    source: Option<String>,
    text: Option<String>,
    clear: bool,
    replace_root: bool,
    append_root: bool,
    dry_run: bool,
    force: bool,
}

struct SetDefaultArgs {
    first: String,
    second: Option<String>,
    shared: bool,
    source: Option<String>,
    unset: bool,
    custom: bool,
    dry_run: bool,
    force: bool,
}

fn print_convention_rows<'a>(
    rows: impl IntoIterator<Item = (&'a str, &'a crate::model::Convention, &'static str)>,
) {
    for (k, cv, scope_lbl) in rows {
        let m = cv
            .effective_tex_macro(k)
            .map(|(a, b)| format!(" [macro {a} -> {b}]"))
            .unwrap_or_default();
        let exp = cv
            .normalized_expanded_tex()
            .map(|e| format!(" [expanded: {e}]"))
            .unwrap_or_default();
        let s = cv
            .source_notation
            .as_deref()
            .filter(|x| !x.trim().is_empty())
            .map(|x| format!(" [source: {}]", x.trim()))
            .unwrap_or_default();
        println!(
            "  {k:<18} {}: {}{scope_lbl}{s}{m}{exp}",
            cv.display_symbol(k),
            cv.definition
        );
    }
}

fn run_convention_list(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    shared: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let Some(t) = thread.filter(|_| !shared) else {
        if !ws.conventions.has_ambient_scope() && ws.conventions.symbols.is_empty() {
            println!("No workspace-shared conventions in `conventions.toml`.");
            return Ok(());
        }
        println!("== Shared workspace conventions (`conventions.toml`) ==");
        if let Some(ref sa) = ws.conventions.standing_assumptions
            && !sa.trim().is_empty()
        {
            println!("  standing_assumptions: {}", sa.trim());
        }
        if !ws.conventions.defaults.is_empty() {
            let defs: Vec<String> = ws
                .conventions
                .defaults
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            println!("  defaults: {}", defs.join(", "));
        }
        print_convention_rows(
            ws.conventions
                .symbols
                .iter()
                .map(|(k, cv)| (k.as_str(), cv, "")),
        );
        return Ok(());
    };
    let Some(td) = ws.threads.get(&t) else {
        bail!("unknown thread `{t}`");
    };
    let scope =
        crate::conventions::resolve_thread_ambient_scope(&ws.conventions, Some(&td.conventions));
    let eff = ws.effective_conventions(&t);
    if scope.is_empty() && eff.is_empty() {
        println!("No conventions defined in `{t}` (or workspace root).");
        return Ok(());
    }
    println!("== Conventions for `{t}` (effective) ==");
    if let Some(ref sa) = scope.standing_assumptions {
        println!("  standing_assumptions: {sa}");
    }
    if !scope.defaults.is_empty() {
        let defs: Vec<String> = scope
            .defaults
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        println!("  defaults: {}", defs.join(", "));
    }
    print_convention_rows(eff.iter().map(|(k, (cv, is_shared, shadows))| {
        let lbl = if *is_shared {
            " [shared]"
        } else if *shadows {
            " [overrides shared]"
        } else {
            ""
        };
        (k.as_str(), *cv, lbl)
    }));
    Ok(())
}

fn run_convention_set_assumptions(
    cli_root: Option<PathBuf>,
    args: SetAssumptionsArgs,
) -> Result<()> {
    use crate::workspace_ops::{
        AmbientScopePatch, AmbientScopeTarget, apply_ambient_scope_edit, preview_ambient_scope_edit,
    };
    if !args.clear && args.text.is_none() && !args.replace_root && !args.append_root {
        bail!("pass `--text \"...\"`, `--clear`, `--replace-root`, or `--append-root`");
    }
    let root = resolve_root(cli_root)?;
    let target = if args.shared {
        AmbientScopeTarget::Shared
    } else if let Some(ref sid) = args.source {
        AmbientScopeTarget::Source(sid.as_str())
    } else if let Some(ref th) = args.thread {
        AmbientScopeTarget::Thread(th.as_str())
    } else {
        bail!("specify a `<thread>`, `--shared`, or `--source <id>`");
    };
    let patch = AmbientScopePatch {
        standing_assumptions: if args.clear {
            Some(None)
        } else {
            args.text.map(Some)
        },
        replace_root_assumptions: if args.replace_root {
            Some(true)
        } else if args.append_root {
            Some(false)
        } else {
            None
        },
        ..Default::default()
    };
    let ws = Workspace::load(&root)?;
    let impact = preview_ambient_scope_edit(&ws, target, &patch)?;
    print_ambient_impact(&target.display_label(), &impact, args.dry_run);
    if args.dry_run {
        return Ok(());
    }
    enforce_ambient_lock_gate(&impact, args.force)?;
    apply_ambient_scope_edit(&root, target, &patch)?;
    println!(
        "Updated standing assumptions in `{}`.",
        target.display_label()
    );
    Ok(())
}

fn run_convention_set_default(cli_root: Option<PathBuf>, args: SetDefaultArgs) -> Result<()> {
    use crate::workspace_ops::{
        AmbientScopePatch, AmbientScopeTarget, apply_ambient_scope_edit, preview_ambient_scope_edit,
    };
    let root = resolve_root(cli_root)?;
    let (target, raw_pair) = if args.shared {
        if args.second.is_some() {
            bail!("with `--shared`, pass only `<key>=<value>` (no thread slug)");
        }
        (AmbientScopeTarget::Shared, args.first.as_str())
    } else if let Some(ref sid) = args.source {
        if args.second.is_some() {
            bail!("with `--source`, pass only `<key>=<value>` (no thread slug)");
        }
        (
            AmbientScopeTarget::Source(sid.as_str()),
            args.first.as_str(),
        )
    } else {
        let pair = args.second.as_deref().ok_or_else(|| {
            anyhow!(
                "missing `<key>=<value>`: pass `<thread> <key>=<value>`, `--shared <key>=<value>`, or `--source <id> <key>=<value>`"
            )
        })?;
        (AmbientScopeTarget::Thread(args.first.as_str()), pair)
    };
    let (k, v_opt) = if args.unset {
        (raw_pair.trim().to_string(), None)
    } else {
        let (k, v) = raw_pair.split_once('=').ok_or_else(|| {
            anyhow!("expected `<key>=<value>` (or pass `--unset <key>` to remove)")
        })?;
        let vt = v.trim();
        if vt.is_empty() {
            (k.trim().to_string(), None)
        } else {
            (k.trim().to_string(), Some(vt.to_string()))
        }
    };
    let patch = AmbientScopePatch {
        set_default: Some((k.clone(), v_opt.clone())),
        ..Default::default()
    };
    let ws = Workspace::load(&root)?;
    let impact = preview_ambient_scope_edit(&ws, target, &patch)?;
    if !args.custom {
        let already_warned = impact
            .warnings
            .iter()
            .any(|w| w.contains(&format!("[defaults].{k}")) || w.contains(&format!("key `{k}`")));
        if !already_warned
            && let Some(ref v) = v_opt
            && let Err(w) = crate::conventions::validate_default_assignment(&k, v, false)
        {
            eprintln!("[WARN] {w}");
        }
        for w in &impact.warnings {
            eprintln!("[WARN] {w}");
        }
    }
    print_ambient_impact(&target.display_label(), &impact, args.dry_run);
    if args.dry_run {
        return Ok(());
    }
    enforce_ambient_lock_gate(&impact, args.force)?;
    apply_ambient_scope_edit(&root, target, &patch)?;
    if let Some(v) = v_opt {
        println!(
            "Set `[defaults]` `{k} = {v}` in `{}`.",
            target.display_label()
        );
    } else {
        println!(
            "Removed `[defaults]` key `{k}` from `{}`.",
            target.display_label()
        );
    }
    Ok(())
}

pub(crate) fn run_convention_command(
    cli_root: Option<PathBuf>,
    action: ConventionAction,
) -> Result<()> {
    match action {
        ConventionAction::List { thread, shared } => run_convention_list(cli_root, thread, shared),
        ConventionAction::Add {
            first,
            second,
            shared,
            symbol,
            def,
            katex_macro,
            tex,
            expanded_tex,
            typst,
            expanded_typst,
            origin,
            source_notation,
        } => {
            let root = resolve_root(cli_root)?;
            let parsed_macro = match katex_macro {
                Some(raw) => {
                    let (k, v) = raw.split_once('=').ok_or_else(|| {
                        anyhow!("--macro must be formatted as `\\macro=\\expansion`")
                    })?;
                    Some((k.trim().to_string(), v.trim().to_string()))
                }
                None => None,
            };
            let input = crate::workspace::ConventionEntryInput {
                symbol: &symbol,
                definition: &def,
                katex_macro: parsed_macro,
                source_notation,
                tex,
                expanded_tex,
                typst,
                expanded_typst,
                origin,
            };
            if shared {
                if second.is_some() {
                    bail!(
                        "with `--shared`, pass only `<key>` (no thread slug): `autocrank convention add --shared <key> --symbol ... --def ...`"
                    );
                }
                crate::workspace::upsert_convention_entry(&root, None, &first, input)?;
                println!("Saved shared convention `{first}` in `conventions.toml`");
            } else {
                let key = second.ok_or_else(|| {
                    anyhow!("missing `<key>`: pass `<thread> <key>` or pass `--shared <key>`")
                })?;
                crate::workspace::upsert_convention_entry(&root, Some(&first), &key, input)?;
                println!("Saved convention `{key}` in `threads/{first}/conventions.toml`");
            }
            Ok(())
        }
        ConventionAction::Promote { thread, key } => {
            let root = resolve_root(cli_root)?;
            promote_convention(&root, &thread, &key)?;
            println!(
                "Promoted convention `{key}` from `threads/{thread}/conventions.toml` to `conventions.toml`"
            );
            Ok(())
        }
        ConventionAction::Vocab => {
            println!("== Curated [defaults] vocabulary (opt-in; omitted keys hash zero bytes) ==");
            for axis in crate::conventions::CORE_DEFAULT_AXES {
                println!(
                    "  {:<24} {}  [examples: {}]",
                    axis.key,
                    axis.summary,
                    axis.values.join(" | ")
                );
            }
            println!(
                "\nCustom axes are always allowed via `<domain>.<key>` (e.g. `padic.cyclotomic_normalization = \"positive\"`)."
            );
            Ok(())
        }
        ConventionAction::SetAssumptions {
            thread,
            shared,
            source,
            text,
            clear,
            replace_root,
            append_root,
            dry_run,
            force,
        } => run_convention_set_assumptions(
            cli_root,
            SetAssumptionsArgs {
                thread,
                shared,
                source,
                text,
                clear,
                replace_root,
                append_root,
                dry_run,
                force,
            },
        ),
        ConventionAction::SetDefault {
            first,
            second,
            shared,
            source,
            unset,
            custom,
            dry_run,
            force,
        } => run_convention_set_default(
            cli_root,
            SetDefaultArgs {
                first,
                second,
                shared,
                source,
                unset,
                custom,
                dry_run,
                force,
            },
        ),
    }
}

pub(crate) fn run_card_command(cli_root: Option<PathBuf>, action: ClaimAction) -> Result<()> {
    match action {
        ClaimAction::SetLifecycle {
            thread,
            claim,
            lifecycle,
        } => {
            let root = resolve_root(cli_root)?;
            let lc = Lifecycle::parse(&lifecycle).ok_or_else(|| {
                anyhow!(
                    "invalid lifecycle `{lifecycle}` (expected active | parked | superseded | abandoned)"
                )
            })?;
            set_claim_lifecycle(&root, &thread, &claim, lc)?;
            if lc != Lifecycle::Active
                && let Ok(ws) = Workspace::load(&root)
            {
                let active_dependents = crate::graph::direct_card_uses(&ws, &thread, &claim);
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
            let root = resolve_root(cli_root)?;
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
            let root = resolve_root(cli_root)?;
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
                crate::cli::require_human_tty("card set-kind <claim -> non-claim>")?;
            }
            let out = set_card_kind(&root, &thread, &claim, new_kind, force)?;
            if out.changed {
                println!(
                    "Updated `{thread}/{claim}` kind: {} -> {}",
                    out.old_kind, out.new_kind
                );
                if out.new_kind == CardKind::DeadEnd
                    && let Ok(ws) = Workspace::load(&root)
                {
                    let active_dependents = crate::graph::direct_card_uses(&ws, &thread, &claim);
                    if !active_dependents.is_empty() {
                        eprintln!(
                            "[warn] `{thread}/{claim}` is now `dead_end`, but active card(s) still depend on it: {} (unlink them to clear the broken-dependency flag)",
                            active_dependents.join(", ")
                        );
                    }
                }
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
            let root = resolve_root(cli_root)?;
            let out = create_card_from_excerpt(
                &root,
                &thread,
                &excerpt,
                FromExcerptOptions {
                    explicit_slug: slug.as_deref(),
                    explicit_title: title.as_deref(),
                    lock,
                    force,
                    rewire,
                },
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
        ClaimAction::Move {
            thread,
            cards,
            to_thread,
            with_upstream,
            dry_run,
            json,
        } => {
            let root = resolve_root(cli_root)?;
            if dry_run {
                let ws = Workspace::load(&root)?;
                let plan = plan_move_cards(&ws, &thread, &cards, &to_thread, with_upstream, false)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    print_move_plan_summary(&plan, true);
                }
                return Ok(());
            }
            let out = move_cards(&root, &thread, &cards, &to_thread, with_upstream)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_move_outcome_summary(&out, false);
            }
        }
        ClaimAction::Extract(args) => {
            crate::cli::cards_extract::run_extract_card_command(cli_root, args)?;
        }
        ClaimAction::RewireExcerpt(args) => {
            crate::cli::cards_extract::run_rewire_excerpt_command(cli_root, args)?;
        }
        ClaimAction::Adopt {
            thread,
            target,
            slug,
            rewire,
        } => {
            let root = resolve_root(cli_root)?;
            crate::cli::spool::run_card_adopt_helper(
                &root,
                &thread,
                &target,
                slug.as_deref(),
                rewire,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn print_move_outcome_summary(out: &MoveCardsOutcome, dry_run: bool) {
    print_move_plan_summary(&out.plan, dry_run);
    if !dry_run && out.restamped_legacy_cards > 0 {
        println!(
            "  restamped {} legacy-hashed card receipt(s) onto canonical relocation-invariant hashes",
            out.restamped_legacy_cards
        );
    }
    if !dry_run && !out.newly_stale_cards.is_empty() {
        eprintln!(
            "[warn] {} card(s) changed canonical Merkle hash after move: {}",
            out.newly_stale_cards.len(),
            out.newly_stale_cards.join(", ")
        );
    }
}

pub(crate) fn print_move_plan_summary(plan: &MoveCardsPlan, dry_run: bool) {
    let verb = if dry_run {
        "[dry-run] Would move"
    } else {
        "Moved"
    };
    println!(
        "{verb} {} card(s) from `{}` -> `{}`: {}",
        plan.cards.len(),
        plan.src_thread,
        plan.dst_thread,
        plan.cards.join(", ")
    );
    if !plan.promoted_conventions.is_empty() {
        println!(
            "  conventions promoted to root: {}",
            plan.promoted_conventions.join(", ")
        );
    }
    if !plan.moved_files.is_empty() {
        println!("  moved files: {}", plan.moved_files.join(", "));
    }
    if !plan.moved_evidence.is_empty() {
        println!(
            "  moved .evidence/ receipts: {}",
            plan.moved_evidence.join(", ")
        );
    }
    if !plan.rewired_cards.is_empty() {
        println!("  rewired cards: {}", plan.rewired_cards.join(", "));
    }
    if !plan.updated_notes.is_empty() {
        println!("  updated notes: {}", plan.updated_notes.join(", "));
    }
    if !plan.updated_manuscripts.is_empty() {
        println!(
            "  updated manuscripts: {}",
            plan.updated_manuscripts.join(", ")
        );
    }
    for w in &plan.warnings {
        eprintln!("[warn] {w}");
    }
}

pub(crate) fn run_route_command(cli_root: Option<PathBuf>, action: RouteAction) -> Result<()> {
    match action {
        RouteAction::List { thread } => {
            let root = resolve_root(cli_root)?;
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
            let root = resolve_root(cli_root)?;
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
            let root = resolve_root(cli_root)?;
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
    }
    Ok(())
}
