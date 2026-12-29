use crate::cli::manuscript_audit::{
    ManuscriptSlotAuditRecordArgs, ManuscriptSlotAuditRunArgs, run_manuscript_audit_proof_command,
    run_manuscript_fidelity_command, run_manuscript_record_fidelity_command,
    run_manuscript_record_proof_command,
};
use crate::cli::manuscript_ops::{
    ManuscriptInspectArgs, ManuscriptMetaArgs, ManuscriptSeedArgs, ManuscriptSetProseArgs,
    ManuscriptSetSlotArgs, run_manuscript_inspect, run_manuscript_meta, run_manuscript_seed,
    run_manuscript_set_prose, run_manuscript_set_slot,
};
use crate::cli::manuscript_struct::{
    ManuscriptAddSectionArgs, ManuscriptEditSectionArgs, ManuscriptMoveArgs, ManuscriptPlaceArgs,
    ManuscriptRemoveArgs, ManuscriptRemoveSectionArgs, run_manuscript_add_section,
    run_manuscript_edit_section, run_manuscript_move, run_manuscript_place, run_manuscript_remove,
    run_manuscript_remove_section,
};
use crate::cli::telemetry::{
    AuditTelemetry, AuditTelemetryInput, CLI_JSON_SCHEMA_VERSION, CliQuietExit,
    emit_audit_json_error, wrap_json_command_result,
};
use crate::cli::{parse_effort_flag, resolve_driver_name, resolve_root};
use crate::manuscript::{
    CardSyncAction, CreateManuscriptOptions, ManuscriptEngine, ManuscriptStartPreset,
    ManuscriptVerdict, SeedTarget, VerifyManuscriptOptions, WORKSPACE_MANUSCRIPT_NAMESPACE,
    compile_manuscript_pdf_with_sandbox, create_manuscript_with_options, export_manuscript_bib,
    export_manuscript_to_gerby_with_backing, inspect_manuscript, list_manuscripts,
    load_manuscript_receipt_strict, load_paper_manifest, run_manuscript_prechecks_with_slot_evals,
    sync_manuscript_files, verify_manuscript_with_options,
};
use crate::merkle::{evaluate_workspace, sha256_file};
use crate::workspace::{ThreadData, Workspace, safe_join};
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum ManuscriptAction {
    /// Create a new workspace-level manuscript under manuscripts/<slug>/
    New {
        /// Manuscript slug (e.g. sl2-spectral-gap)
        slug: String,
        /// Paper title
        #[arg(long)]
        title: Option<String>,
        /// Author name (repeat for multiple authors)
        #[arg(long = "author")]
        authors: Vec<String>,
        /// Document engine: tex (default) or typst
        #[arg(long, default_value = "tex")]
        engine: String,
        /// Creation-time starting preset: paper (default: amsart + abstract) or notes (article, no abstract)
        #[arg(long, default_value = "paper")]
        preset: String,
        /// Optional initial thread to seed topologically into the new manuscript
        #[arg(long, conflicts_with = "for_card")]
        thread: Option<String>,
        /// Optional target `<thread>/<card>` whose prerequisites to seed into the new manuscript
        #[arg(long = "for", conflicts_with = "thread")]
        for_card: Option<String>,
        /// Optional initial abstract prose
        #[arg(long = "abstract")]
        abstract_text: Option<String>,
    },
    /// Seed active cards from a thread or a target card's prerequisites into an existing manuscript
    Seed(ManuscriptSeedArgs),
    /// Inspect sections, slots, sync states, backing helpers, and precheck status
    Inspect(ManuscriptInspectArgs),
    /// Update manuscript title, authors, or abstract block
    Meta(ManuscriptMetaArgs),
    /// Add a section, subsection, subsubsection, or appendix heading
    AddSection(ManuscriptAddSectionArgs),
    /// Rename, promote, demote, move, or toggle appendix flag on a section heading
    EditSection(ManuscriptEditSectionArgs),
    /// Remove a section subtree (cards safely return to the unplaced pool)
    RemoveSection(ManuscriptRemoveSectionArgs),
    /// Place a card (or its missing prerequisites via `--with-prereqs`) into a manuscript section
    Place(ManuscriptPlaceArgs),
    /// Move a placed card slot or prose block between or within sections
    Move(ManuscriptMoveArgs),
    /// Remove a placed card slot (and companion deferred proof) or remove/stash a prose block
    Remove(ManuscriptRemoveArgs),
    /// Create or update a fenced prose block and/or its `setup` flag
    SetProse(ManuscriptSetProseArgs),
    /// Update a card slot's mode, env, display title, backing helpers, or inner wording
    SetSlot(ManuscriptSetSlotArgs),
    /// List all workspace-level manuscripts under manuscripts/
    List,
    /// Synchronize fenced card regions, macros, and references.bib for a manuscript
    Sync {
        /// Manuscript slug under manuscripts/
        slug: String,
        /// Accept clean upstream card updates (never overwrites local conflicts or prose)
        #[arg(long, conflicts_with_all = ["accept", "keep_local"])]
        accept_clean: bool,
        /// Accept upstream card wording for one specific slot id
        #[arg(long, conflicts_with_all = ["accept_clean", "keep_local"])]
        accept: Option<String>,
        /// Keep local paper wording and acknowledge upstream change for one specific slot id
        #[arg(long, conflicts_with_all = ["accept_clean", "accept"])]
        keep_local: Option<String>,
        /// Check sync status and exit non-zero if any cards are stale or conflicting
        #[arg(long)]
        check: bool,
    },
    /// Regenerate manuscripts/<slug>/references.bib from library/index.toml
    ExportBib {
        /// Manuscript slug under manuscripts/
        slug: String,
    },
    /// Export a one-way Gerby / Stacks Project LaTeX + append-only tags/tags fileset
    ExportGerby {
        /// Manuscript slug under manuscripts/
        slug: String,
        /// Output directory for the Gerby LaTeX + tags/tags fileset
        #[arg(long)]
        out: PathBuf,
        /// Skip unverified claim cards (definitions and examples are still included)
        #[arg(long)]
        verified_only: bool,
        /// Also export attached `backing` helper cards as tagged subsections before their parent cards
        #[arg(long)]
        include_backing: bool,
    },
    /// Compile manuscripts/<slug>/paper.tex (or paper.typ) to PDF
    Compile {
        /// Manuscript slug under manuscripts/
        slug: String,
        /// One-off OS sandbox override for this run (`strict`, `network`, or `off`)
        #[arg(long, value_name = "MODE")]
        sandbox: Option<String>,
    },
    /// Run offline deterministic prechecks on a workspace manuscript (<slug>) or thread draft (<thread> <path>)
    Precheck {
        /// Workspace manuscript slug, or thread slug when `<path>` is also supplied
        target: String,
        /// Optional path relative to the thread directory (e.g. notes/paper.tex)
        path: Option<String>,
    },
    /// Run standalone blind whole-manuscript audit (no claim-card side context)
    Verify {
        /// Workspace manuscript slug, or thread slug when `<path>` is also supplied
        target: String,
        /// Optional path relative to the thread directory (e.g. notes/paper.tex)
        path: Option<String>,
        /// Driver name from drivers.toml (defaults to project.toml default_referee_driver)
        #[arg(long)]
        driver: Option<String>,
        /// Optional model override for the referee driver
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort override: low | medium | high | max (defaults to configured referee effort)
        #[arg(long)]
        effort: Option<String>,
        /// Bypass deterministic precheck blockers and invoke the LLM referee anyway
        #[arg(long)]
        skip_prechecks: bool,
        /// Emit structured JSON output to stdout
        #[arg(long)]
        json: bool,
        /// Permit metered HTTP API drivers or BYOK CLI billing for this run (overrides Quota-only runner billing policy)
        #[arg(long)]
        allow_api_billing: bool,
    },
    /// Run blind per-slot Statement Fidelity audit on a locally modified slot (or `--all-modified`)
    Fidelity(ManuscriptSlotAuditRunArgs),
    /// Run blind per-slot Proof Audit on a locally modified slot (or `--all-modified`)
    AuditProof(ManuscriptSlotAuditRunArgs),
    /// Record a Statement Fidelity verdict produced by a blind subagent (`prompt manuscript-fidelity`)
    RecordFidelity(ManuscriptSlotAuditRecordArgs),
    /// Record a Proof Audit verdict produced by a blind subagent (`prompt manuscript-proof`)
    RecordProof(ManuscriptSlotAuditRecordArgs),
    /// Show the latest content-hashed verification status for a manuscript
    Status {
        /// Workspace manuscript slug, or thread slug when `<path>` is also supplied
        target: String,
        /// Optional path relative to the thread directory (e.g. notes/paper.tex)
        path: Option<String>,
    },
}

struct ResolvedTarget<'a> {
    namespace: String,
    rel_path: String,
    abs_path: PathBuf,
    display: String,
    thread: Option<&'a ThreadData>,
}

fn run_manuscript_precheck_action(
    cli_root: Option<PathBuf>,
    target: &str,
    path: Option<&str>,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let res = resolve_manuscript_target(&ws, target, path)?;
    let raw = std::fs::read_to_string(&res.abs_path)?;
    let ms_insp = if res.thread.is_none() {
        let ws_eval = evaluate_workspace(&ws);
        let insp = inspect_manuscript(&ws, &ws_eval, target)?;
        Some(insp)
    } else {
        None
    };
    // Pass `None` for `slot_evals` so precheck loads slot receipts strictly and blocks on corrupt files.
    let pre = run_manuscript_prechecks_with_slot_evals(
        &raw,
        &res.rel_path,
        Some(&ws),
        res.thread,
        ms_insp.as_ref(),
        None,
    );
    for b in &pre.blockers {
        println!("[BLOCKER:{}] {}", b.code, b.message);
    }
    if let Some(sb) = pre.seam_budget_blocker() {
        println!("[AUDIT-CAP:{}] {}", sb.code, sb.message);
    }
    for w in &pre.warnings {
        println!("[WARN:{}] {}", w.code, w.message);
    }
    if pre.has_blockers() {
        bail!(
            "manuscript precheck failed with {} blocker(s)",
            pre.blockers.len()
        );
    }
    let budget_label = match pre.char_budget {
        Some(cap) => format!(
            "{} manuscript-audit cap",
            crate::settings::format_int_commas(cap)
        ),
        None => "unlimited manuscript-audit cap".to_string(),
    };
    println!(
        "OK: manuscript prechecks passed ({} chars / {budget_label}, {} warning(s)).",
        crate::settings::format_int_commas(pre.body_chars),
        pre.warnings.len()
    );
    Ok(())
}

fn resolve_manuscript_target<'a>(
    ws: &'a Workspace,
    target: &str,
    path: Option<&str>,
) -> Result<ResolvedTarget<'a>> {
    if let Some(rel) = path {
        let td = ws
            .threads
            .get(target)
            .ok_or_else(|| anyhow!("unknown thread `{target}`"))?;
        let abs = safe_join(&td.dir, rel)?;
        return Ok(ResolvedTarget {
            namespace: target.to_string(),
            rel_path: rel.to_string(),
            abs_path: abs,
            display: format!("{target}/{rel}"),
            thread: Some(td),
        });
    }
    match load_paper_manifest(&ws.root, target) {
        Ok(manifest) => {
            let rel = manifest.rel_source_path(target);
            let abs = safe_join(&ws.root, &rel)?;
            Ok(ResolvedTarget {
                namespace: WORKSPACE_MANUSCRIPT_NAMESPACE.to_string(),
                rel_path: rel.clone(),
                abs_path: abs,
                display: rel,
                thread: None,
            })
        }
        Err(err) => {
            if ws.threads.contains_key(target) {
                bail!(
                    "no workspace manuscript `manuscripts/{target}/paper.toml` found; `{target}` is a thread. Pass a relative path too (e.g. `autocrank manuscript precheck {target} notes/paper.tex`)"
                );
            }
            Err(err)
        }
    }
}

struct ManuscriptVerifyCliArgs {
    cli_root: Option<PathBuf>,
    target: String,
    path: Option<String>,
    driver: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    skip_prechecks: bool,
    json: bool,
    allow_api_billing: bool,
}

async fn run_manuscript_verify_action(args: ManuscriptVerifyCliArgs) -> Result<()> {
    let json = args.json;
    wrap_json_command_result(
        json,
        "manuscript_verify",
        run_manuscript_verify_action_inner(args).await,
    )
}

async fn run_manuscript_verify_action_inner(args: ManuscriptVerifyCliArgs) -> Result<()> {
    let ManuscriptVerifyCliArgs {
        cli_root,
        target,
        path,
        driver,
        model,
        effort,
        skip_prechecks,
        json,
        allow_api_billing,
    } = args;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let res = resolve_manuscript_target(&ws, &target, path.as_deref())?;
    let eff = crate::settings::load_effective_settings(&ws);
    let allow_api = crate::cli::resolve_allow_api_billing_cli(&eff, allow_api_billing)?;
    let drv = resolve_driver_name(driver, eff.default_referee_driver);
    let eff_level = parse_effort_flag("--effort", effort.as_deref(), eff.default_referee_effort)?;
    let drv_cfg = crate::drivers::load_drivers(&ws.root)
        .ok()
        .and_then(|d| d.drivers.get(&drv).cloned());
    let (pre, receipt, inv) = match verify_manuscript_with_options(
        &ws,
        &res.namespace,
        &res.rel_path,
        VerifyManuscriptOptions {
            driver_name: &drv,
            model_override: model.as_deref(),
            effort: eff_level,
            skip_prechecks,
            evidence_lock: None,
            log_tx: None,
            cancel_rx: None,
            allow_api_billing: allow_api,
        },
    )
    .await
    {
        Ok(v) => v,
        Err(e) if json => {
            return Err(emit_audit_json_error(
                "manuscript_verify",
                Some(&drv),
                drv_cfg.as_ref(),
                model.as_deref(),
                Some(eff_level),
                &e,
            ));
        }
        Err(e) => return Err(e),
    };
    if json {
        let blocked_pre = receipt.reviewer == "precheck:manuscript";
        let telemetry = match inv.as_ref() {
            Some(i) => AuditTelemetry::from_invocation(AuditTelemetryInput {
                task_type: "manuscript_verify",
                driver_name: &drv,
                driver_cfg: drv_cfg.as_ref(),
                model_requested: model.as_deref(),
                effort: Some(eff_level),
                invocation: i,
                eval_runtime_backend: None,
                eval_rounds: 0,
                eval_executions: 0,
                truncated_items: &[],
            }),
            None => AuditTelemetry::precheck_blocked("manuscript_verify", &receipt.reviewer),
        };
        let payload = serde_json::json!({
            "schema_version": CLI_JSON_SCHEMA_VERSION,
            "target": res.display,
            "rel_path": receipt.rel_path,
            "file_hash": receipt.file_hash,
            "verdict": receipt.verdict.to_string(),
            "reviewer": receipt.reviewer,
            "blocked_by_precheck": blocked_pre,
            "must_fix": receipt.must_fix,
            "ignorable": receipt.ignorable,
            "summary": receipt.summary,
            "precheck_blockers": pre.seam_audit_blockers(),
            "precheck_warnings": pre.warnings,
            "driver": drv,
            "model": inv.as_ref().and_then(|i| i.model.clone()),
            "effort": eff_level.as_str(),
            "harness": inv.as_ref().map(|i| i.harness.clone()),
            "wall_ms": inv.as_ref().map(|i| i.wall_ms),
            "requests": inv.as_ref().map(|i| &i.requests),
            "policy_flags": inv.as_ref().map(|i| &i.policy_flags),
            "warnings": inv.as_ref().map(|i| &i.warnings),
            "telemetry": telemetry,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        if let Some(ref inv) = inv {
            for w in &inv.warnings {
                eprintln!("[warn] {w}");
            }
        }
        println!(
            "Manuscript `{}` (sha {}) -> {} [{}]",
            res.display,
            &receipt.file_hash[..7.min(receipt.file_hash.len())],
            receipt.verdict,
            receipt.reviewer
        );
        if !pre.warnings.is_empty() {
            println!("Precheck warnings: {}", pre.warnings.len());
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
    }
    if receipt.verdict != ManuscriptVerdict::Pass {
        if json {
            return Err(anyhow::Error::new(CliQuietExit { code: 1 }));
        }
        bail!("manuscript verification did not pass ({})", receipt.verdict);
    }
    Ok(())
}

pub(crate) async fn run_manuscript_command(
    cli_root: Option<PathBuf>,
    action: ManuscriptAction,
) -> Result<()> {
    match action {
        ManuscriptAction::New {
            slug,
            title,
            authors,
            engine,
            preset,
            thread,
            for_card,
            abstract_text,
        } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let ws_eval = evaluate_workspace(&ws);
            let eng = ManuscriptEngine::parse(&engine)
                .ok_or_else(|| anyhow!("unknown engine `{engine}` (expected `tex` or `typst`)"))?;
            let start_preset = ManuscriptStartPreset::parse(&preset).ok_or_else(|| {
                anyhow!("unknown preset `{preset}` (expected `paper` or `notes`)")
            })?;
            let seed = if let Some(ref fc) = for_card {
                let Some((th, card)) = fc.trim().split_once('/') else {
                    bail!("invalid `--for {fc}` (expected `<thread>/<card>`)");
                };
                Some(SeedTarget::Prereqs {
                    thread: th.trim().to_string(),
                    card: card.trim().to_string(),
                })
            } else {
                thread.map(|t| SeedTarget::Thread(t.trim().to_string()))
            };
            let title_str = title.unwrap_or_else(|| slug.replace('-', " "));
            let src = create_manuscript_with_options(
                &ws,
                &ws_eval,
                CreateManuscriptOptions {
                    slug: slug.clone(),
                    title: title_str,
                    authors,
                    engine: eng,
                    preset: start_preset,
                    abstract_text,
                    seed,
                },
            )?;
            println!(
                "Created manuscript `{slug}` ({}, preset {})",
                src.strip_prefix(&ws.root).unwrap_or(&src).display(),
                start_preset.as_str()
            );
        }
        ManuscriptAction::Seed(args) => run_manuscript_seed(cli_root, args)?,
        ManuscriptAction::Inspect(args) => run_manuscript_inspect(cli_root, args)?,
        ManuscriptAction::Meta(args) => run_manuscript_meta(cli_root, args)?,
        ManuscriptAction::AddSection(args) => run_manuscript_add_section(cli_root, args)?,
        ManuscriptAction::EditSection(args) => run_manuscript_edit_section(cli_root, args)?,
        ManuscriptAction::RemoveSection(args) => run_manuscript_remove_section(cli_root, args)?,
        ManuscriptAction::Place(args) => run_manuscript_place(cli_root, args)?,
        ManuscriptAction::Move(args) => run_manuscript_move(cli_root, args)?,
        ManuscriptAction::Remove(args) => run_manuscript_remove(cli_root, args)?,
        ManuscriptAction::SetProse(args) => run_manuscript_set_prose(cli_root, args)?,
        ManuscriptAction::SetSlot(args) => run_manuscript_set_slot(cli_root, args)?,
        ManuscriptAction::Fidelity(args) => {
            run_manuscript_fidelity_command(cli_root, args).await?;
        }
        ManuscriptAction::AuditProof(args) => {
            run_manuscript_audit_proof_command(cli_root, args).await?;
        }
        ManuscriptAction::RecordFidelity(args) => {
            run_manuscript_record_fidelity_command(cli_root, args)?;
        }
        ManuscriptAction::RecordProof(args) => {
            run_manuscript_record_proof_command(cli_root, args)?;
        }
        ManuscriptAction::List => {
            let root = resolve_root(cli_root)?;
            let items = list_manuscripts(&root)?;
            if items.is_empty() {
                println!("No manuscripts yet. Create one with `autocrank manuscript new <slug>`.");
            } else {
                for m in items {
                    let pdf_note = if m.has_pdf { " [PDF]" } else { "" };
                    println!(
                        "{}  ({})  {} sec / {} cards / {} prose  \"{}\"{}",
                        m.slug,
                        m.engine.as_str(),
                        m.section_count,
                        m.card_count,
                        m.prose_count,
                        m.title,
                        pdf_note
                    );
                }
            }
        }
        ManuscriptAction::Sync {
            slug,
            accept_clean,
            accept,
            keep_local,
            check,
        } => run_manuscript_sync(cli_root, slug, accept_clean, accept, keep_local, check)?,
        ManuscriptAction::ExportBib { slug } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let manifest = load_paper_manifest(&root, &slug)?;
            let (bib_path, count) = export_manuscript_bib(&ws, &slug, &manifest)?;
            println!(
                "Wrote {} ({count} BibTeX entries).",
                bib_path
                    .strip_prefix(&ws.root)
                    .unwrap_or(&bib_path)
                    .display()
            );
        }
        ManuscriptAction::ExportGerby {
            slug,
            out,
            verified_only,
            include_backing,
        } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let ws_eval = evaluate_workspace(&ws);
            let stats = export_manuscript_to_gerby_with_backing(
                &ws,
                &ws_eval,
                &slug,
                &out,
                verified_only,
                include_backing,
            )?;
            println!(
                "Exported Gerby fileset to {} ({} chapter(s), {} card(s), {} tag(s) total / {} newly minted, {} BibTeX entries{}).",
                stats.out_dir.display(),
                stats.chapters,
                stats.cards_exported,
                stats.total_tags,
                stats.newly_minted_tags,
                stats.bib_entries,
                if stats.cards_skipped_unverified > 0 {
                    format!(", {} unverified skipped", stats.cards_skipped_unverified)
                } else {
                    String::new()
                }
            );
        }
        ManuscriptAction::Compile { slug, sandbox } => {
            let sandbox_override = match sandbox.as_deref() {
                None => crate::sandbox::SandboxOverride::Default,
                Some(v) => crate::sandbox::SandboxOverride::parse(v).ok_or_else(|| {
                    anyhow!("invalid `--sandbox {v}` (expected `strict`, `network`, or `off`)")
                })?,
            };
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let (pdf_path, _) =
                compile_manuscript_pdf_with_sandbox(&ws, &slug, sandbox_override, None).await?;
            println!(
                "Compiled {}.",
                pdf_path
                    .strip_prefix(&ws.root)
                    .unwrap_or(&pdf_path)
                    .display()
            );
        }
        ManuscriptAction::Precheck { target, path } => {
            run_manuscript_precheck_action(cli_root, &target, path.as_deref())?;
        }
        ManuscriptAction::Verify {
            target,
            path,
            driver,
            model,
            effort,
            skip_prechecks,
            json,
            allow_api_billing,
        } => {
            run_manuscript_verify_action(ManuscriptVerifyCliArgs {
                cli_root,
                target,
                path,
                driver,
                model,
                effort,
                skip_prechecks,
                json,
                allow_api_billing,
            })
            .await?;
        }
        ManuscriptAction::Status { target, path } => {
            let root = resolve_root(cli_root)?;
            let ws = Workspace::load(&root)?;
            let res = resolve_manuscript_target(&ws, &target, path.as_deref())?;
            let cur_hash = sha256_file(&res.abs_path);
            match load_manuscript_receipt_strict(&root, &res.namespace, &res.rel_path)? {
                None => {
                    println!(
                        "No manuscript verification receipt recorded for `{}`.",
                        res.display
                    )
                }
                Some(rec) => {
                    let fresh = cur_hash
                        .as_deref()
                        .is_some_and(|h| !h.is_empty() && rec.file_hash == h);
                    println!(
                        "Manuscript `{}`: {} ({}) by {} at {}",
                        res.display,
                        rec.verdict,
                        if fresh {
                            "current"
                        } else {
                            "STALE: edited since verify"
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

fn run_manuscript_sync(
    cli_root: Option<PathBuf>,
    slug: String,
    accept_clean: bool,
    accept: Option<String>,
    keep_local: Option<String>,
    check: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let _ms_lock = (!check)
        .then(|| crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript))
        .transpose()?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    if check {
        let insp = inspect_manuscript(&ws, &ws_eval, &slug)?;
        let clean = insp.clean_update_slots();
        let conflicts = insp.conflict_slots();
        for s in &clean {
            println!("[UPDATE] {s}");
        }
        for s in &conflicts {
            println!("[CONFLICT] {s}");
        }
        if !clean.is_empty() || !conflicts.is_empty() {
            bail!(
                "manuscript `{slug}` has {} clean update(s) and {} local conflict(s)",
                clean.len(),
                conflicts.len()
            );
        }
        println!("OK: manuscript `{slug}` is in sync.");
    } else {
        let act = if let Some(slot_id) = accept {
            CardSyncAction::AcceptSlot(slot_id)
        } else if let Some(slot_id) = keep_local {
            CardSyncAction::KeepLocalOverride(slot_id)
        } else if accept_clean {
            CardSyncAction::AcceptAllClean
        } else {
            CardSyncAction::PreserveExisting
        };
        let path = sync_manuscript_files(&ws, &ws_eval, &slug, &act, &BTreeMap::new())?;
        let insp = inspect_manuscript(&ws, &ws_eval, &slug)?;
        println!(
            "Synced {} ({} clean update(s) remaining, {} conflict(s)).",
            path.strip_prefix(&ws.root).unwrap_or(&path).display(),
            insp.clean_update_slots().len(),
            insp.conflict_slots().len()
        );
    }
    Ok(())
}
