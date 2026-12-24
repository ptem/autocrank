use crate::cli::{require_human_tty, resolve_root};
use crate::identifiers::parse_spool_ref;
use crate::model::SpoolTrust;
use crate::spool::{open_mounted_spool, search_mounted_spools};
use crate::workspace::Workspace;
use crate::workspace_ops::{
    SpoolPackOptions, adopt_spool_item_into_thread, pin_spool_item_for_link,
    set_spool_item_suspect, spool_add, spool_bundle, spool_fetch, spool_pack, spool_remove,
    spool_set_trust, spool_update,
};
use anyhow::{Result, anyhow, bail};
use clap::{Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum NeighborDir {
    In,
    Out,
    Both,
}

impl NeighborDir {
    fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
            Self::Both => "both",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum NeighborEdge {
    Dep,
    Link,
    Both,
}

impl NeighborEdge {
    fn as_str(self) -> &'static str {
        match self {
            Self::Dep => "dep",
            Self::Link => "link",
            Self::Both => "both",
        }
    }
}

fn open_mounted_spool_or_err(
    spools: &crate::model::SpoolWorkspaceState,
    mount: &str,
) -> Result<crate::spool::SpoolReader> {
    if spools.get_mount(mount).is_none() {
        bail!("spool `@{mount}` is not mounted in `spools.toml` (run `autocrank spool add ...`)");
    }
    open_mounted_spool(spools, mount)?.ok_or_else(|| {
        anyhow!(
            "spool `@{mount}` is mounted in `spools.toml` but not downloaded locally (run `autocrank spool fetch`)"
        )
    })
}

#[derive(Subcommand)]
pub(crate) enum StoreAction {
    /// List all `.spool` blobs cached in the machine-local spool store
    List {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Preview (dry-run by default) or delete cached `.spool` blobs from the machine-local store
    Prune {
        /// Explicit blob SHA-256 hex digest(s) or unique prefixes (>= 8 chars) to prune
        targets: Vec<String>,
        /// Target cached blobs not referenced by the current workspace's `spools.toml`
        #[arg(long = "unused-in-workspace")]
        unused_in_workspace: bool,
        /// Human-only: actually delete matched blobs (without `--apply`, only previews)
        #[arg(long)]
        apply: bool,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum SpoolAction {
    /// Add a `.spool` pack (HTTPS URL, local `.spool` file, or `sha256:<hex>` from the local store)
    Add {
        /// HTTPS URL, local `.spool` path, or `sha256:<hex>` cached blob digest
        target: String,
        /// Optional mount alias in `spools.toml` (defaults to canonical `pack_name`)
        #[arg(long = "as")]
        mount_as: Option<String>,
        /// Optional provenance note (unhashed)
        #[arg(long)]
        note: Option<String>,
    },
    /// List mounted spools in `spools.toml` with local status, trust, and pin counts
    List {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Download missing `.spool` files from `--from` folders (by SHA-256) or remote URLs
    Fetch {
        /// Optional mount name filter
        name: Option<String>,
        /// Local folder(s) to scan for matching `.spool` blobs by SHA-256
        #[arg(long = "from")]
        from_dirs: Vec<PathBuf>,
        /// Do not access the network; match only from `--from` directories
        #[arg(long)]
        offline: bool,
    },
    /// Update a mounted spool and display a readable diff of changed/retired cited items
    Update {
        /// Mount name in `spools.toml`
        name: String,
        /// Local `.spool` file to update from (defaults to first URL in `sources`)
        #[arg(long = "from")]
        from: Option<PathBuf>,
        /// Preview the diff without updating `spools.toml` or `.evidence/_spools/`
        #[arg(long)]
        dry_run: bool,
    },
    /// Detach a spool from `spools.toml` and remove its pin file
    Remove {
        /// Mount name in `spools.toml`
        name: String,
        /// Force removal even when active cards cite items from this spool
        #[arg(long)]
        force: bool,
    },
    /// Pack settled (or specified) threads into a deterministic `.spool` file with vendored DEF stubs
    Pack {
        /// Thread slugs to include (defaults to all `settled` threads)
        threads: Vec<String>,
        /// Output `.spool` file path
        #[arg(short = 'o', long = "out")]
        out: PathBuf,
        /// Canonical pack name (defaults to slugified workspace name)
        #[arg(long)]
        name: Option<String>,
        /// Version string (defaults to `0.1.0`)
        #[arg(long)]
        version: Option<String>,
        /// Optional BibTeX cite key for manuscripts (defaults to `spool-<name>`)
        #[arg(long = "cite-key")]
        cite_key: Option<String>,
        /// Optional citation text for manuscripts
        #[arg(long)]
        citation: Option<String>,
        /// Deterministic build timestamp override (e.g. `0` or ISO-8601)
        #[arg(long)]
        timestamp: Option<String>,
    },
    /// Build a deterministic `.spool` file from a JSONL interchange stream (use `-` for stdin)
    Import {
        /// Input JSONL file path, or `-` to read from stdin
        input: PathBuf,
        /// Output `.spool` file path
        #[arg(short = 'o', long = "out")]
        out: PathBuf,
        /// Override canonical pack name (defaults to `manifest` record)
        #[arg(long)]
        name: Option<String>,
        /// Override pack kind (`corpus` or `cards`, defaults to `manifest` record)
        #[arg(long)]
        kind: Option<String>,
        /// Override version string (defaults to `manifest` record)
        #[arg(long)]
        version: Option<String>,
        /// Deterministic build timestamp override (e.g. `0` or ISO-8601)
        #[arg(long)]
        timestamp: Option<String>,
        /// Fail if any `dep` or `link` edge references an unknown item ID
        #[arg(long = "strict-edges")]
        strict_edges: bool,
        /// Allow later JSONL records with the same `item.id` or `scope_id` to override earlier ones
        #[arg(long = "allow-overrides")]
        allow_overrides: bool,
        /// Validate the JSONL stream and print counts without writing an output `.spool` file
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Check a `.spool` file for math, prose, and link defects before mounting or publishing
    Lint {
        /// Path to the `.spool` file to inspect
        path: PathBuf,
        /// Exit non-zero when any defect or scan flag is found
        #[arg(long)]
        strict: bool,
        /// Maximum example item IDs printed per defect category
        #[arg(long, default_value_t = 5)]
        max_examples: usize,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect an unmounted `.spool` file (counts, facets, duplicate titles, or sampled items)
    Inspect {
        /// Path to the `.spool` file to inspect
        path: PathBuf,
        /// Number of sample items to print
        #[arg(long, default_value_t = 5)]
        sample: usize,
        /// Skip the first N items in the sample order
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Sampling strategy: `top` (most cited), `random`, or `stratified` (balanced across kinds)
        #[arg(long, default_value = "top")]
        strategy: String,
        /// Deterministic seed for `random` or `stratified` sampling
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Optional item kind filter for sampling (e.g. `theorem`, `definition`, `lemma`)
        #[arg(long)]
        kind: Option<String>,
        /// Optional chapter filter for sampling
        #[arg(long)]
        chapter: Option<String>,
        /// Only include items containing commutative diagrams (`xymatrix` or `tikzcd`)
        #[arg(long = "has-diagram")]
        has_diagram: bool,
        /// Include full statements, proofs, notes, and aliases (for worker spot-checking)
        #[arg(long)]
        full: bool,
        /// Inspect one specific item ID (case-insensitive)
        #[arg(long)]
        id: Option<String>,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Human-only: mark a mounted `cards` spool as `trusted` (or revert with `--revoke`)
    Trust {
        /// Mount name in `spools.toml`
        name: String,
        /// Revert trust back to `adopted`
        #[arg(long)]
        revoke: bool,
    },
    /// Copy all local mounted `.spool` files into a folder for offline handoff
    Bundle {
        /// Destination directory
        #[arg(long)]
        out: PathBuf,
    },
    /// Inspect or prune the shared machine-local `.spool` blob cache (works outside a workspace)
    Store {
        #[command(subcommand)]
        action: StoreAction,
    },
}

pub(crate) async fn run_spool_command(
    cli_root: Option<PathBuf>,
    action: SpoolAction,
) -> Result<()> {
    match action {
        SpoolAction::Import {
            input,
            out,
            name,
            kind,
            version,
            timestamp,
            strict_edges,
            allow_overrides,
            dry_run,
        } => {
            let opts = crate::spool::SpoolImportOptions {
                name,
                kind,
                version,
                built_at: timestamp,
                strict_edges,
                allow_overrides,
                dry_run,
            };
            let rep = if input.as_os_str() == "-" {
                let stdin = std::io::stdin();
                crate::spool::import_spool_from_jsonl(stdin.lock(), &out, &opts)?
            } else {
                let f = std::fs::File::open(&input)
                    .map_err(|e| anyhow!("open `{}`: {e}", input.display()))?;
                crate::spool::import_spool_from_jsonl(std::io::BufReader::new(f), &out, &opts)?
            };
            let verb = if dry_run {
                "Validated (dry-run)"
            } else {
                "Imported"
            };
            println!(
                "{verb} `{}` ({}, v{}) -> {} ({} items, {} scopes, {} deps, {} links, {} ext refs, {} retired, sha256 {}, content {})",
                rep.pack_name,
                rep.kind,
                rep.version,
                out.display(),
                rep.summary.exported_items,
                rep.scopes,
                rep.deps,
                rep.links,
                rep.external_refs,
                rep.retired,
                &rep.summary.file_sha256[..12.min(rep.summary.file_sha256.len())],
                &rep.summary.content_hash[..12.min(rep.summary.content_hash.len())]
            );
            if rep.overridden_items > 0 || rep.overridden_scopes > 0 {
                eprintln!(
                    "Note: applied {} item override/patch record(s) and {} scope override/patch record(s).",
                    rep.overridden_items, rep.overridden_scopes
                );
            }
            if rep.dropped_deps > 0 || rep.dropped_links > 0 || rep.dropped_external_refs > 0 {
                eprintln!(
                    "Note: dropped {} dep(s), {} link(s), {} external ref(s) pointing to unknown item IDs.",
                    rep.dropped_deps, rep.dropped_links, rep.dropped_external_refs
                );
            }
            if !rep.undeclared_scopes.is_empty() {
                eprintln!(
                    "[WARN] {} item(s) reference undeclared scope(s): {}",
                    rep.undeclared_scopes.len(),
                    rep.undeclared_scopes.join(", ")
                );
            }
            for flag in &rep.scan_flags {
                eprintln!("[WARN] scan flag: {flag}");
            }
            if !dry_run {
                println!(
                    "Mount in any workspace:\n  autocrank spool add {}",
                    out.display()
                );
            }
            Ok(())
        }
        SpoolAction::Lint {
            path,
            strict,
            max_examples,
            json,
        } => {
            let rep = crate::spool::lint_spool_file(&path, max_examples)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!(
                    "Lint `{}` (v{}): scanned {} item(s), {} defect(s), {} scan flag(s)",
                    rep.pack_name,
                    rep.version,
                    rep.items_scanned,
                    rep.total_defects,
                    rep.scan_flags.len()
                );
                for cat in &rep.categories {
                    println!("  [{}] {} occurrence(s)", cat.code, cat.count);
                    for ex in &cat.examples {
                        println!("    - {ex}");
                    }
                }
                for flag in &rep.scan_flags {
                    eprintln!("  [scan_flag] {flag}");
                }
            }
            if strict && (rep.total_defects > 0 || !rep.scan_flags.is_empty()) {
                bail!(
                    "spool lint failed: {} defect(s), {} scan flag(s)",
                    rep.total_defects,
                    rep.scan_flags.len()
                );
            }
            Ok(())
        }
        SpoolAction::Inspect {
            path,
            sample,
            offset,
            strategy,
            seed,
            kind,
            chapter,
            has_diagram,
            full,
            id,
            json,
        } => {
            let opts = crate::spool::SpoolInspectOptions {
                sample,
                offset,
                kind,
                chapter,
                target_id: id,
                strategy,
                seed,
                has_diagram,
                full,
            };
            let rep = crate::spool::inspect_spool_file(&path, &opts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
                return Ok(());
            }
            println!(
                "Spool `{}` ({}, v{}): {} exported item(s), {} duplicate title(s), {} empty statement(s), {} empty proof(s), {} with diagrams",
                rep.pack_name,
                rep.kind,
                rep.version,
                rep.total_items,
                rep.duplicate_titles,
                rep.empty_statements,
                rep.empty_proofs,
                rep.items_with_diagrams
            );
            if rep.missing_chapter_locator > 0 {
                println!(
                    "  Missing chapter locator: {} item(s)",
                    rep.missing_chapter_locator
                );
            }
            if !rep.kinds.is_empty() {
                let ks: Vec<String> = rep.kinds.iter().map(|(k, c)| format!("{k}={c}")).collect();
                println!("  Kinds: {}", ks.join(", "));
            }
            if !rep.chapters.is_empty() {
                let chs: Vec<String> = rep
                    .chapters
                    .iter()
                    .take(10)
                    .map(|(ch, c)| format!("{ch} ({c})"))
                    .collect();
                println!(
                    "  Chapters ({} total): {}",
                    rep.chapters.len(),
                    chs.join(", ")
                );
            }
            for item in &rep.sample {
                println!(
                    "  [{} | cited {}x] {} ({}): {}",
                    item.kind, item.in_degree, item.id, item.locator, item.title
                );
                let prev = item.statement_preview.replace('\n', " ");
                if !prev.is_empty() {
                    println!("    {prev}");
                }
            }
            Ok(())
        }
        SpoolAction::Store { action } => run_spool_store_action(cli_root, action),
        other => {
            let root = resolve_root(cli_root)?;
            run_workspace_spool_action(&root, other).await
        }
    }
}

fn format_byte_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn run_spool_store_action(cli_root: Option<PathBuf>, action: StoreAction) -> Result<()> {
    match action {
        StoreAction::List { json } => {
            let entries = crate::spool::list_cached_spools()?;
            let mounted_by_sha: std::collections::BTreeMap<String, Vec<String>> =
                resolve_root(cli_root)
                    .ok()
                    .and_then(|root| Workspace::load(&root).ok())
                    .map(|ws| {
                        let mut m: std::collections::BTreeMap<String, Vec<String>> =
                            std::collections::BTreeMap::new();
                        for (mount, sp) in &ws.spools.config.spools {
                            m.entry(sp.file_sha256.to_ascii_lowercase())
                                .or_default()
                                .push(mount.clone());
                        }
                        m
                    })
                    .unwrap_or_default();
            if json {
                let rows: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|e| {
                        let mounted = mounted_by_sha
                            .get(&e.file_sha256)
                            .cloned()
                            .unwrap_or_default();
                        serde_json::json!({
                            "file_sha256": e.file_sha256,
                            "path": e.path.display().to_string(),
                            "file_size": e.file_size,
                            "pack_name": e.pack_name,
                            "kind": e.kind,
                            "version": e.version,
                            "citation": e.citation,
                            "item_count": e.item_count,
                            "compatible": e.compatible,
                            "error": e.error,
                            "mounted_as": mounted,
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "entries": rows }))?
                );
                return Ok(());
            }
            if entries.is_empty() {
                let store = crate::spool::store::spool_store_root()?;
                println!("No cached .spool files in {}.", store.display());
                return Ok(());
            }
            let total_bytes: u64 = entries.iter().map(|e| e.file_size).sum();
            println!(
                "{} cached spool(s) ({}):",
                entries.len(),
                format_byte_size(total_bytes)
            );
            for e in &entries {
                let short_sha = &e.file_sha256[..12.min(e.file_sha256.len())];
                let mounted_tag = mounted_by_sha
                    .get(&e.file_sha256)
                    .filter(|v| !v.is_empty())
                    .map(|v| {
                        let names: Vec<String> = v.iter().map(|m| format!("@{m}")).collect();
                        format!(" [mounted: {}]", names.join(", "))
                    })
                    .unwrap_or_default();
                if let Some(ref err) = e.error {
                    let label = if e.pack_name.is_empty() {
                        "<unreadable>"
                    } else {
                        e.pack_name.as_str()
                    };
                    println!(
                        "  {short_sha}  {label}  ({})  ERROR: {err}{mounted_tag}",
                        format_byte_size(e.file_size)
                    );
                } else {
                    let count_str = e
                        .item_count
                        .map(|n| format!(", {n} items"))
                        .unwrap_or_default();
                    println!(
                        "  {short_sha}  {}  ({}, v{}{count_str}, {}){mounted_tag}",
                        e.pack_name,
                        e.kind,
                        e.version,
                        format_byte_size(e.file_size)
                    );
                }
            }
            Ok(())
        }
        StoreAction::Prune {
            targets,
            unused_in_workspace,
            apply,
            json,
        } => {
            if unused_in_workspace && !targets.is_empty() {
                bail!("pass either explicit sha256 targets or `--unused-in-workspace`, not both");
            }
            if !unused_in_workspace && targets.is_empty() {
                bail!(
                    "pass one or more sha256 digests/prefixes or `--unused-in-workspace` (dry-run by default; pass `--apply` to delete)"
                );
            }
            let prune_target = if unused_in_workspace {
                let root = resolve_root(cli_root)?;
                let ws = Workspace::load(&root)?;
                if let Some(ref err) = ws.spools.config_error {
                    bail!(
                        "refusing to prune with `--unused-in-workspace` while `spools.toml` has an error: {err}"
                    );
                }
                let keep: std::collections::BTreeSet<String> = ws
                    .spools
                    .config
                    .spools
                    .values()
                    .map(|m| m.file_sha256.to_ascii_lowercase())
                    .collect();
                crate::spool::SpoolPruneTarget::NotIn(keep)
            } else {
                crate::spool::SpoolPruneTarget::Explicit(targets)
            };
            if apply {
                require_human_tty("spool store prune --apply")?;
            }
            let outcome = crate::spool::prune_cached_spools(&prune_target, apply)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
                return Ok(());
            }
            if !outcome.missing_targets.is_empty() {
                eprintln!(
                    "[WARN] No cached spool matched: {}",
                    outcome.missing_targets.join(", ")
                );
            }
            if outcome.matched.is_empty() {
                println!("No cached spools to prune.");
                return Ok(());
            }
            let verb = if outcome.applied {
                "Pruned"
            } else {
                "Would prune (dry-run)"
            };
            println!(
                "{verb} {} cached spool(s) ({}):",
                outcome.matched.len(),
                format_byte_size(outcome.freed_bytes)
            );
            for e in &outcome.matched {
                let short_sha = &e.file_sha256[..12.min(e.file_sha256.len())];
                let name = if e.pack_name.is_empty() {
                    "<unreadable>"
                } else {
                    e.pack_name.as_str()
                };
                println!("  {short_sha}  {name}  ({})", format_byte_size(e.file_size));
            }
            if !outcome.applied {
                if unused_in_workspace {
                    eprintln!(
                        "Note: the local spool store is shared across workspaces on this machine. Re-run with `--apply` to delete."
                    );
                } else {
                    eprintln!("Re-run with `--apply` to delete.");
                }
            }
            Ok(())
        }
    }
}

async fn run_workspace_spool_action(root: &std::path::Path, action: SpoolAction) -> Result<()> {
    match action {
        SpoolAction::Import { .. }
        | SpoolAction::Lint { .. }
        | SpoolAction::Inspect { .. }
        | SpoolAction::Store { .. } => {
            unreachable!()
        }
        SpoolAction::Add {
            target,
            mount_as,
            note,
        } => {
            let out = spool_add(root, &target, mount_as.as_deref(), note).await?;
            println!(
                "Added spool `@{}` (pack `{}`, {}, v{}, {} items, sha256 {}, content {})",
                out.mount,
                out.pack_name,
                out.kind,
                out.version,
                out.item_count,
                &out.file_sha256[..12],
                &out.content_hash[..12.min(out.content_hash.len())]
            );
            if !out.scan_flags.is_empty() {
                for f in &out.scan_flags {
                    eprintln!("[WARN] scan flag on `@{}`: {f}", out.mount);
                }
            }
        }
        SpoolAction::List { json } => {
            let ws = Workspace::load(root)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&ws.spools.config.spools)?
                );
                return Ok(());
            }
            if ws.spools.config.spools.is_empty() {
                println!("No spools mounted in `spools.toml`.");
                println!(
                    "Add a local `.spool` file or HTTPS URL with `autocrank spool add <path-or-url>`, or pack a settled thread with `autocrank spool pack <thread> -o pack.spool`."
                );
                return Ok(());
            }
            for (mount, m) in &ws.spools.config.spools {
                let hydrated = crate::spool::find_hydrated_spool_blob(&m.file_sha256).is_some();
                let pins = ws.spools.pins.get(mount).map_or(0, |pf| pf.pins.len());
                println!(
                    "  @{:<16} {:<8} v{:<10} {:<8} {} cited  [{}]  sha256:{}",
                    mount,
                    m.kind,
                    m.version,
                    m.trust.label(),
                    pins,
                    if hydrated {
                        "downloaded"
                    } else {
                        "not downloaded"
                    },
                    &m.file_sha256[..12.min(m.file_sha256.len())]
                );
            }
        }
        SpoolAction::Fetch {
            name,
            from_dirs,
            offline,
        } => {
            let rep = spool_fetch(root, name.as_deref(), &from_dirs, offline).await?;
            println!(
                "Spool fetch: {} already downloaded, {} copied locally, {} downloaded remotely, {} still missing",
                rep.already_hydrated.len(),
                rep.hydrated_local.len(),
                rep.hydrated_remote.len(),
                rep.missing.len()
            );
            for (m, sha) in &rep.missing {
                eprintln!(
                    "  missing `@{m}` (sha256 {}): pass `--from <dir>` or add a URL in `spools.toml`",
                    &sha[..12.min(sha.len())]
                );
            }
            if !rep.missing.is_empty() {
                bail!("{} spool(s) remain not downloaded", rep.missing.len());
            }
        }
        SpoolAction::Update {
            name,
            from,
            dry_run,
        } => {
            if !dry_run {
                require_human_tty("spool update")?;
            }
            let rep = spool_update(root, &name, from.as_deref(), dry_run).await?;
            let mode = if dry_run { "Dry run" } else { "Updated" };
            println!(
                "{mode} spool `@{}` (v{} -> v{}, sha256 {} -> {}): {} unchanged, {} changed/retired",
                rep.mount,
                rep.old_version,
                rep.new_version,
                &rep.old_sha256[..12.min(rep.old_sha256.len())],
                &rep.new_sha256[..12.min(rep.new_sha256.len())],
                rep.unchanged,
                rep.changes.len()
            );
            for ch in &rep.changes {
                println!(
                    "  [{}] @{}/{}: {} (cited by: {})",
                    ch.status,
                    rep.mount,
                    ch.id,
                    ch.detail,
                    if ch.citing_cards.is_empty() {
                        "none".to_string()
                    } else {
                        ch.citing_cards.join(", ")
                    }
                );
            }
            for flip in &rep.convention_flips {
                println!("  [CONVENTION FLIP] {flip}");
            }
            if !rep.affected_stale_cards.is_empty() {
                println!("  STALE cards: {}", rep.affected_stale_cards.join(", "));
            }
            if !rep.affected_locked_cards.is_empty() {
                println!("  LOCKED cards: {}", rep.affected_locked_cards.join(", "));
            }
            for f in &rep.scan_flags {
                eprintln!("  [WARN] scan flag: {f}");
            }
        }
        SpoolAction::Remove { name, force } => {
            let ws = Workspace::load(root)?;
            if !crate::workspace_ops::find_spool_citers(&ws, &name, None).is_empty() {
                require_human_tty("spool remove (cited spool)")?;
            }
            let n = spool_remove(root, &name, force)?;
            println!("Removed spool `@{name}` ({n} citing card(s) unaffected on disk).");
        }
        SpoolAction::Pack {
            threads,
            out,
            name,
            version,
            cite_key,
            citation,
            timestamp,
        } => {
            let res = spool_pack(
                root,
                &SpoolPackOptions {
                    threads,
                    out_path: out,
                    pack_name: name,
                    version,
                    cite_key,
                    citation,
                    built_at: timestamp,
                },
            )?;
            println!(
                "Packed `{}` -> {} ({} exported, {} vendored DEF stubs, sha256 {}, content {})",
                res.pack_name,
                res.out_path.display(),
                res.summary.exported_items,
                res.summary.vendored_items,
                &res.summary.file_sha256[..12],
                &res.summary.content_hash[..12.min(res.summary.content_hash.len())]
            );
            println!("Share with collaborators:\n  {}", res.handoff_cmd);
        }
        SpoolAction::Trust { name, revoke } => {
            require_human_tty("spool trust")?;
            let trust = if revoke {
                SpoolTrust::Adopted
            } else {
                SpoolTrust::Trusted
            };
            let sha = spool_set_trust(root, &name, trust)?;
            println!(
                "Set spool `@{name}` trust = `{}` (sha256 {sha}).",
                trust.label()
            );
        }
        SpoolAction::Bundle { out } => {
            let copied = spool_bundle(root, &out)?;
            println!("Bundled {} spool(s) into {}:", copied.len(), out.display());
            for (m, p) in copied {
                println!("  @{m} -> {}", p.display());
            }
        }
    }
    Ok(())
}

/// Unified daily `autocrank search` dispatching across local cards, library excerpts, and mounted spools.
pub(crate) fn run_unified_search_command(
    cli_root: Option<PathBuf>,
    query: String,
    spool: Option<String>,
    limit: usize,
    json: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let lim = limit.clamp(1, 200);
    let mut local_rows: Vec<serde_json::Value> = Vec::new();
    let mut spool_rows: Vec<serde_json::Value> = Vec::new();

    if spool.is_none() {
        let q_low = query.trim().to_ascii_lowercase();
        for (th, td) in &ws.threads {
            for (cid, doc) in &td.claims {
                let hay = format!(
                    "{} {} {}",
                    cid, doc.frontmatter.title, doc.statement_section
                )
                .to_ascii_lowercase();
                if q_low.is_empty() || hay.contains(&q_low) {
                    local_rows.push(serde_json::json!({
                        "kind": doc.frontmatter.kind.label(),
                        "ref": format!("{th}/{cid}"),
                        "title": doc.frontmatter.title,
                        "source": "card",
                    }));
                }
            }
        }
        for (sid, ex_map) in &ws.library.excerpts {
            for (ex_slug, doc) in ex_map {
                let hay = format!(
                    "{} {} {}",
                    ex_slug, doc.frontmatter.title, doc.verbatim_body
                )
                .to_ascii_lowercase();
                if q_low.is_empty() || hay.contains(&q_low) {
                    local_rows.push(serde_json::json!({
                        "kind": "excerpt",
                        "ref": format!("{sid}#{ex_slug}"),
                        "title": doc.frontmatter.title,
                        "source": "library",
                    }));
                }
            }
        }
    }

    let spool_hits = search_mounted_spools(&ws.spools, spool.as_deref(), &query, lim);
    for h in spool_hits {
        spool_rows.push(serde_json::json!({
            "kind": h.kind,
            "ref": format!("@{}/{}", h.mount, h.id),
            "title": h.title,
            "locator": h.locator,
            "state": h.state,
            "source": "spool",
        }));
    }

    let mut rows: Vec<serde_json::Value> = if spool.is_some() || local_rows.is_empty() {
        spool_rows.into_iter().take(lim).collect()
    } else if spool_rows.is_empty() {
        local_rows.into_iter().take(lim).collect()
    } else {
        let half = lim / 2;
        let spool_quota = spool_rows.len().min(lim - half);
        let local_quota = local_rows.len().min(lim - spool_quota);
        let extra_spool = lim.saturating_sub(local_quota + spool_quota);
        let mut merged = Vec::with_capacity(lim);
        merged.extend(local_rows.into_iter().take(local_quota));
        merged.extend(spool_rows.into_iter().take(spool_quota + extra_spool));
        merged
    };
    rows.truncate(lim);

    let skipped_unhydrated: Vec<String> = ws
        .spools
        .config
        .spools
        .iter()
        .filter(|(m, cfg)| {
            spool.as_deref().is_none_or(|f| f == m.as_str())
                && crate::spool::find_hydrated_spool_blob(&cfg.file_sha256).is_none()
        })
        .map(|(m, _)| format!("@{m}"))
        .collect();

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if !skipped_unhydrated.is_empty() {
        eprintln!(
            "Note: skipped spool(s) not downloaded locally: {} (run `autocrank spool fetch`).",
            skipped_unhydrated.join(", ")
        );
    }
    if rows.is_empty() {
        println!("No matches for `{query}`.");
        return Ok(());
    }
    for r in &rows {
        let rref = r.get("ref").and_then(|v| v.as_str()).unwrap_or("");
        let kind = r.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("");
        println!("  [{kind:<10}] {rref:<32} {title}");
    }
    Ok(())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("\n... [truncated]");
        out
    }
}

/// Variadic `autocrank show <ref...>` (interface-only by default, `--proof`, `--deps`, `--max-chars 2500`).
pub(crate) fn run_unified_show_command(
    cli_root: Option<PathBuf>,
    refs: Vec<String>,
    proof: bool,
    deps: bool,
    max_chars: usize,
) -> Result<()> {
    if refs.is_empty() {
        bail!("pass at least one `<thread>/<card>`, `<source>#<excerpt>`, or `@<spool>/<id>`");
    }
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    for raw in &refs {
        if let Some((mount, item_id)) = parse_spool_ref(raw) {
            let reader = open_mounted_spool_or_err(&ws.spools, mount)?;
            let item = reader
                .get_item(item_id)?
                .ok_or_else(|| anyhow!("unknown spool item `@{mount}/{item_id}`"))?;
            let loc = reader.manifest().format_locator(&item);
            println!(
                "== @{mount}/{item_id} [{} | {} | {loc}] ==\n{}",
                item.kind, item.state, item.title
            );
            if let Some(url) = reader.manifest().format_item_url(&item) {
                println!("URL: {url}");
            }
            println!("{}\n", truncate_chars(item.statement.trim(), max_chars));
            if let Ok(sc) = reader.get_scope(&item.scope_id) {
                if !sc.standing_assumptions.trim().is_empty() {
                    println!("Standing setup: {}", sc.standing_assumptions.trim());
                }
                if !sc.defaults.is_empty() {
                    let pairs: Vec<String> = sc
                        .defaults
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect();
                    println!("Defaults: {}", pairs.join(", "));
                }
            }
            if deps {
                let ds = reader.list_deps(item_id)?;
                if !ds.is_empty() {
                    let ids: Vec<String> =
                        ds.iter().map(|d| format!("@{mount}/{}", d.to_id)).collect();
                    println!("Deps: {}", ids.join(", "));
                }
            }
            if proof
                && let Some(body) = reader.get_body(item_id)?
                && !body.proof_or_prose.trim().is_empty()
            {
                println!(
                    "--- Proof / Prose ---\n{}\n",
                    truncate_chars(body.proof_or_prose.trim(), max_chars)
                );
            }
        } else if let Some((sid, ex)) = raw.split_once('#') {
            let doc = ws
                .library
                .excerpts
                .get(sid)
                .and_then(|m| m.get(ex))
                .ok_or_else(|| anyhow!("unknown excerpt `{raw}`"))?;
            println!("== {sid}#{ex} ==\n{}", doc.frontmatter.title);
            println!("{}\n", truncate_chars(doc.verbatim_body.trim(), max_chars));
        } else if let Some((th, cid)) = raw.split_once('/') {
            let doc = ws
                .card(th, cid)
                .ok_or_else(|| anyhow!("unknown card `{raw}`"))?;
            println!(
                "== {th}/{cid} [{}] ==\n{}",
                doc.frontmatter.kind.label(),
                doc.frontmatter.title
            );
            println!(
                "{}\n",
                truncate_chars(doc.statement_section.trim(), max_chars)
            );
            if deps && !doc.frontmatter.deps.is_empty() {
                println!("Deps: {}", doc.frontmatter.deps.join(", "));
            }
            if proof && !doc.proof_section.trim().is_empty() {
                println!(
                    "--- Proof ---\n{}\n",
                    truncate_chars(doc.proof_section.trim(), max_chars)
                );
            }
        } else {
            bail!(
                "unrecognized reference `{raw}` (expected `@spool/id`, `thread/card`, or `source#excerpt`)"
            );
        }
    }
    Ok(())
}

/// Inspect 1-2 hop dependency or wiki-link neighbors of a `@spool/id` item.
pub(crate) fn run_neighbors_command(
    cli_root: Option<PathBuf>,
    target: String,
    dir: NeighborDir,
    edge: NeighborEdge,
    depth: u8,
) -> Result<()> {
    let (mount, item_id) = parse_spool_ref(&target)
        .ok_or_else(|| anyhow!("`neighbors` expects an `@<spool>/<id>` reference"))?;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let reader = open_mounted_spool_or_err(&ws.spools, mount)?;
    if reader.get_item(item_id)?.is_none() {
        bail!("unknown spool item `@{mount}/{item_id}`");
    }
    let max_depth = depth.clamp(1, 2);
    let want_out = matches!(dir, NeighborDir::Out | NeighborDir::Both);
    let want_in = matches!(dir, NeighborDir::In | NeighborDir::Both);
    let want_dep = matches!(edge, NeighborEdge::Dep | NeighborEdge::Both);
    let want_link = matches!(edge, NeighborEdge::Link | NeighborEdge::Both);

    let mut frontier = vec![item_id.to_string()];
    let mut visited = std::collections::BTreeSet::from([item_id.to_string()]);
    println!(
        "== Neighbors of @{mount}/{item_id} (dir={}, edge={}, depth={max_depth}) ==",
        dir.as_str(),
        edge.as_str()
    );
    for hop in 1..=max_depth {
        let mut next = Vec::new();
        for cur in &frontier {
            if want_dep && want_out {
                for d in reader.list_deps(cur)? {
                    if visited.insert(d.to_id.clone()) {
                        let title = reader
                            .get_item(&d.to_id)?
                            .map(|i| i.title)
                            .unwrap_or_default();
                        println!("  [hop {hop} out dep ] @{mount}/{}  {title}", d.to_id);
                        next.push(d.to_id);
                    }
                }
            }
            if want_dep && want_in {
                for d in reader.list_reverse_deps(cur)? {
                    if visited.insert(d.from_id.clone()) {
                        let title = reader
                            .get_item(&d.from_id)?
                            .map(|i| i.title)
                            .unwrap_or_default();
                        println!("  [hop {hop} in  dep ] @{mount}/{}  {title}", d.from_id);
                        next.push(d.from_id);
                    }
                }
            }
            if want_link && want_out {
                for l in reader.list_links(cur)? {
                    if visited.insert(l.to_id.clone()) {
                        let title = reader
                            .get_item(&l.to_id)?
                            .map(|i| i.title)
                            .unwrap_or_default();
                        println!(
                            "  [hop {hop} out link] @{mount}/{}  ({})  {title}",
                            l.to_id, l.relation
                        );
                        next.push(l.to_id);
                    }
                }
            }
            if want_link && want_in {
                for l in reader.list_reverse_links(cur)? {
                    if visited.insert(l.from_id.clone()) {
                        let title = reader
                            .get_item(&l.from_id)?
                            .map(|i| i.title)
                            .unwrap_or_default();
                        println!(
                            "  [hop {hop} in  link] @{mount}/{}  ({})  {title}",
                            l.from_id, l.relation
                        );
                        next.push(l.from_id);
                    }
                }
            }
        }
        frontier = next;
    }
    Ok(())
}

/// Unified `autocrank suspect <ref>` handling both `source#excerpt` and `@spool/id`.
pub(crate) fn run_unified_suspect_command(
    cli_root: Option<PathBuf>,
    target: String,
    reason: Option<String>,
    clear: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    if clear {
        require_human_tty("suspect --clear")?;
    }
    if let Some((mount, item_id)) = parse_spool_ref(&target) {
        set_spool_item_suspect(
            &root,
            mount,
            item_id,
            reason.as_deref().unwrap_or(""),
            clear,
        )?;
        if clear {
            println!("Cleared suspect flag on `@{mount}/{item_id}`.");
        } else {
            println!("Flagged spool item `@{mount}/{item_id}` as suspect.");
        }
        return Ok(());
    }
    if let Some((sid, ex)) = target.split_once('#') {
        crate::library::set_excerpt_suspect_with_reason(&root, sid, ex, !clear, reason.as_deref())?;
        if clear {
            println!("Cleared suspect flag on `{sid}#{ex}`.");
        } else {
            println!("Flagged excerpt `{sid}#{ex}` as suspect.");
        }
        return Ok(());
    }
    bail!("`suspect` expects `@<spool>/<id>` or `<source>#<excerpt>`")
}

/// Helper used by `autocrank card adopt <thread> <ref> [--rewire]` and `autocrank link --auto`.
pub(crate) fn run_card_adopt_helper(
    root: &std::path::Path,
    thread: &str,
    target: &str,
    rewire: bool,
) -> Result<()> {
    let (mount, item_id) = parse_spool_ref(target)
        .ok_or_else(|| anyhow!("`card adopt` expects an `@<spool>/<id>` reference"))?;
    let (slug, path, rewired) = adopt_spool_item_into_thread(root, thread, mount, item_id, rewire)?;
    println!(
        "Adopted `@{mount}/{item_id}` into `{thread}/{slug}` ({}; rewired {rewired} citer(s)).",
        path.display()
    );
    Ok(())
}

pub(crate) fn pin_and_classify_spool_link(
    root: &std::path::Path,
    mount: &str,
    item_id: &str,
) -> Result<crate::workspace::CardLinkField> {
    let pin = pin_spool_item_for_link(root, mount, item_id)?;
    let ws = Workspace::load(root)?;
    let is_cards = ws
        .spools
        .get_mount(mount)
        .is_some_and(|m| m.kind.eq_ignore_ascii_case("cards"));
    if is_cards && crate::spool::SpoolItem::is_known_dep_kind(&pin.kind) {
        Ok(crate::workspace::CardLinkField::Deps)
    } else {
        Ok(crate::workspace::CardLinkField::Sources)
    }
}
