use crate::cli::manuscript_struct::resolve_insertion_target;
use crate::cli::resolve_root;
use crate::manuscript::{
    ApplySlotEditInput, CardRenderMode, CardSyncAction, CardSyncState, DisplayTitleEdit, PaperItem,
    ProofPlacement, SeedTarget, SlotEditRequest, SlotFidelityState, SlotProofState,
    apply_manuscript_slot_edit, evaluate_all_slot_audits, find_item_location, inspect_manuscript,
    load_manuscript_slot_receipts_strict, load_paper_manifest, move_item_to_op,
    run_manuscript_prechecks_with_slot_evals, seed_manuscript, set_proof_placement_op,
    splice_backing_proofs_into_slot, sync_manuscript_files_with_manifest,
    update_prose_block_in_file, update_slot_block_in_file,
};
use crate::merkle::evaluate_workspace;
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct ManuscriptSeedArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Seed all active non-dead-end cards from this thread in topological order
    #[arg(long, conflicts_with = "for_card")]
    pub thread: Option<String>,
    /// Seed the transitive prerequisites of `<thread>/<card>` in topological order
    #[arg(long = "for", conflicts_with = "thread")]
    pub for_card: Option<String>,
    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptInspectArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptMetaArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Updated paper title
    #[arg(long)]
    pub title: Option<String>,
    /// Replace author list (repeat `--author` for multiple authors)
    #[arg(long = "author")]
    pub authors: Vec<String>,
    /// Clear all authors
    #[arg(long)]
    pub clear_authors: bool,
    /// Enable and set abstract text (reads from `--abstract` or `--abstract-stdin`)
    #[arg(long = "abstract", conflicts_with_all = ["no_abstract", "abstract_stdin"])]
    pub abstract_text: Option<String>,
    /// Enable and read abstract text from stdin
    #[arg(long, conflicts_with_all = ["no_abstract", "abstract_text"])]
    pub abstract_stdin: bool,
    /// Disable/remove the abstract block from the manuscript
    #[arg(long)]
    pub no_abstract: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptSetProseArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Prose block id (e.g. `prose-intro`, `abstract`, or a new id with `--section`)
    pub prose_id: String,
    /// Inline prose text
    #[arg(long, conflicts_with_all = ["file", "stdin"])]
    pub text: Option<String>,
    /// Read prose text from a UTF-8 file
    #[arg(long, conflicts_with_all = ["text", "stdin"])]
    pub file: Option<PathBuf>,
    /// Read prose text from stdin (recommended for TeX heredocs)
    #[arg(long, conflicts_with_all = ["text", "file"])]
    pub stdin: bool,
    /// Mark (`true`) or unmark (`false`) this prose block as standing setup hashed into downstream audits
    #[arg(long)]
    pub setup: Option<bool>,
    /// Section id to append a brand-new prose block into if `<prose-id>` is not yet in `paper.toml`
    #[arg(long)]
    pub section: Option<String>,
    /// Insert or reposition immediately before an existing slot id, prose id, or card ref
    #[arg(long, conflicts_with = "after")]
    pub before: Option<String>,
    /// Insert or reposition immediately after an existing slot id, prose id, or card ref
    #[arg(long, conflicts_with = "before")]
    pub after: Option<String>,
    /// Optional short label for a new prose block
    #[arg(long)]
    pub label: Option<String>,
}

#[derive(Args)]
pub(crate) struct ManuscriptSetSlotArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Card slot id (e.g. `main/thm-1:full`)
    pub slot: String,
    /// Render mode: full | statement | proof | sketch | appendix
    #[arg(long, conflicts_with_all = ["defer_proof", "undefer_proof"])]
    pub mode: Option<String>,
    /// Defer this card's proof into an Appendix section (sets main slot to statement + adds proof slot in §A)
    #[arg(long, conflicts_with_all = ["mode", "undefer_proof"])]
    pub defer_proof: bool,
    /// Target Appendix section id when using `--defer-proof` (defaults to existing or new `sec-appendix`)
    #[arg(long, requires = "defer_proof")]
    pub appendix_section: Option<String>,
    /// Return a deferred proof from Appendix back into the main card slot (`full` mode)
    #[arg(long, conflicts_with_all = ["mode", "defer_proof"])]
    pub undefer_proof: bool,
    /// Theorem environment: auto | theorem | lemma | proposition | corollary | definition | example | remark | conjecture
    #[arg(long)]
    pub env: Option<String>,
    /// Custom display title inside `[...]` (use `--hide-title` to omit `[...]`, `--clear-display-title` to revert to card title)
    #[arg(long, conflicts_with_all = ["hide_title", "clear_display_title"])]
    pub display_title: Option<String>,
    /// Omit the optional `[...]` title completely on this slot
    #[arg(long, conflicts_with_all = ["display_title", "clear_display_title"])]
    pub hide_title: bool,
    /// Revert display title to the canonical card title
    #[arg(long, conflicts_with_all = ["display_title", "hide_title"])]
    pub clear_display_title: bool,
    /// Replace `backing` helper cards (repeatable `thread/card`)
    #[arg(long = "backing")]
    pub backing: Vec<String>,
    /// Clear all `backing` helper cards on this slot
    #[arg(long)]
    pub clear_backing: bool,
    /// Add a `backing` helper card (repeatable `thread/card`)
    #[arg(long = "add-backing")]
    pub add_backing: Vec<String>,
    /// Remove a `backing` helper card (repeatable `thread/card`)
    #[arg(long = "remove-backing")]
    pub remove_backing: Vec<String>,
    /// Inline inner statement wording override (TeX or Typst, without outer `\begin{theorem}`)
    #[arg(long, conflicts_with = "statement_file")]
    pub statement: Option<String>,
    /// Read inner statement wording override from a UTF-8 file
    #[arg(long, conflicts_with = "statement")]
    pub statement_file: Option<PathBuf>,
    /// Inline inner proof wording override (TeX or Typst, without outer `\begin{proof}`)
    #[arg(long, conflicts_with = "proof_file")]
    pub proof: Option<String>,
    /// Read inner proof wording override from a UTF-8 file
    #[arg(long, conflicts_with = "proof")]
    pub proof_file: Option<PathBuf>,
    /// Explicitly splice formatted helper proofs from attached `backing` cards into this slot's local proof
    #[arg(long)]
    pub splice_backing: bool,
}

pub(crate) fn run_manuscript_seed(
    cli_root: Option<PathBuf>,
    args: ManuscriptSeedArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let target = if let Some(ref fc) = args.for_card {
        let Some((th, card)) = fc.trim().split_once('/') else {
            bail!("invalid `--for {fc}` (expected `<thread>/<card>`)");
        };
        SeedTarget::Prereqs {
            thread: th.trim().to_string(),
            card: card.trim().to_string(),
        }
    } else if let Some(ref th) = args.thread {
        SeedTarget::Thread(th.trim().to_string())
    } else {
        bail!("pass either `--thread <slug>` or `--for <thread>/<card>`");
    };
    let outcome = seed_manuscript(&ws, &ws_eval, &args.slug, target)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
    } else {
        println!(
            "Seeded `{}`: added {} card(s) ({} already placed, {} sections total).",
            outcome.slug,
            outcome.added_cards.len(),
            outcome.skipped_existing,
            outcome.section_count
        );
    }
    Ok(())
}

pub(crate) fn run_manuscript_inspect(
    cli_root: Option<PathBuf>,
    args: ManuscriptInspectArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let rel_path = insp.manifest.rel_source_path(&args.slug);
    let slot_receipts = load_manuscript_slot_receipts_strict(&ws.root, &insp.slug)?;
    let slot_evals = evaluate_all_slot_audits(&ws, &ws_eval, &insp, &slot_receipts);
    let pre = run_manuscript_prechecks_with_slot_evals(
        &insp.source_raw,
        &rel_path,
        Some(&ws),
        None,
        Some(&insp),
        Some(&slot_evals),
    );

    let fidelity_label = |st: SlotFidelityState| -> String {
        match st {
            SlotFidelityState::NotNeeded => "not_needed".into(),
            SlotFidelityState::Unchecked => "unchecked".into(),
            SlotFidelityState::Stale(v) => format!("stale:{v}"),
            SlotFidelityState::Current(v) => format!("current:{v}"),
        }
    };
    let proof_label = |st: SlotProofState| -> String {
        match st {
            SlotProofState::NotNeeded => "not_needed".into(),
            SlotProofState::Unchecked => "unchecked".into(),
            SlotProofState::Stale(v) => format!("stale:{v}"),
            SlotProofState::Current(v) => format!("current:{v}"),
        }
    };

    if args.json {
        let slots_json: Vec<serde_json::Value> = insp
            .slots
            .values()
            .map(|s| {
                let st_str = match s.state {
                    CardSyncState::Synced => "synced",
                    CardSyncState::CleanUpdate => "clean_update",
                    CardSyncState::LocalConflict => "local_conflict",
                    CardSyncState::LocalOverride => "local_override",
                    CardSyncState::MissingCard => "missing_card",
                };
                let ev = slot_evals.get(&s.slot);
                serde_json::json!({
                    "slot": s.slot,
                    "card_ref": s.card_ref,
                    "mode": s.mode.as_str(),
                    "env": s.env.as_str(),
                    "env_label": s.env_label,
                    "display_number": s.display_number,
                    "title": s.title,
                    "display_title": s.display_title,
                    "effective_title": s.effective_title,
                    "backing": s.backing,
                    "state": st_str,
                    "paper_hash": s.paper_hash,
                    "upstream_hash": s.upstream_hash,
                    "raw_wrapper_fallback": s.raw_wrapper_fallback,
                    "unplaced_wikilinks": s.unplaced_wikilinks,
                    "statement_fidelity": ev.map(|e| fidelity_label(e.statement_state)).unwrap_or_else(|| "not_needed".into()),
                    "proof_audit": ev.map(|e| proof_label(e.proof_state)).unwrap_or_else(|| "not_needed".into()),
                })
            })
            .collect();
        let payload = serde_json::json!({
            "slug": insp.slug,
            "title": insp.manifest.title,
            "authors": insp.manifest.authors,
            "engine": insp.manifest.engine.as_str(),
            "abstract_prose": insp.manifest.abstract_prose,
            "source_sha256": insp.source_sha256,
            "manifest_sha256": insp.manifest_sha256,
            "has_pdf": insp.has_pdf,
            "pdf_is_stale": insp.pdf_is_stale,
            "sections": insp.manifest.sections,
            "slots": slots_json,
            "missing_deps": insp.missing_deps,
            "out_of_order_deps": insp.out_of_order_deps,
            "unverified_placed": insp.unverified_placed,
            "unverified_backing": insp.unverified_backing,
            "flagged_source_placed": insp.flagged_source_placed,
            "precheck_blockers": pre.blockers,
            "precheck_warnings": pre.warnings,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    println!(
        "Manuscript `{}`: \"{}\" ({})",
        insp.slug,
        insp.manifest.title,
        insp.manifest.engine.source_filename()
    );
    if !insp.manifest.authors.is_empty() {
        println!("  authors: {}", insp.manifest.authors.join(", "));
    }
    println!(
        "  abstract: {}",
        insp.manifest.abstract_prose.as_deref().unwrap_or("none")
    );
    println!("  slots ({}):", insp.slots.len());
    for s in insp.slots.values() {
        let backing_note = if s.backing.is_empty() {
            String::new()
        } else {
            format!(" backing=[{}]", s.backing.join(", "))
        };
        let audit_note = slot_evals
            .get(&s.slot)
            .map(|ev| {
                let mut parts = Vec::new();
                if ev.statement_state != SlotFidelityState::NotNeeded {
                    parts.push(format!("stmt={}", fidelity_label(ev.statement_state)));
                }
                if ev.proof_state != SlotProofState::NotNeeded {
                    parts.push(format!("proof={}", proof_label(ev.proof_state)));
                }
                if parts.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", parts.join(", "))
                }
            })
            .unwrap_or_default();
        let sync_lbl = match s.state {
            CardSyncState::Synced => "synced",
            CardSyncState::CleanUpdate => "clean update",
            CardSyncState::LocalOverride => "local override",
            CardSyncState::LocalConflict => "local conflict",
            CardSyncState::MissingCard => "missing card",
        };
        println!(
            "    {}  [{sync_lbl}] {} {} ({}){backing_note}{audit_note}",
            s.slot, s.env_label, s.display_number, s.effective_title
        );
    }
    if !insp.missing_deps.is_empty() {
        println!("  missing deps: {}", insp.missing_dep_pool.len());
    }
    if !insp.unverified_backing.is_empty() {
        println!(
            "  unverified backing helpers: {}",
            insp.unverified_backing.len()
        );
    }
    println!(
        "  precheck: {} blocker(s), {} warning(s)",
        pre.blockers.len(),
        pre.warnings.len()
    );
    Ok(())
}

pub(crate) fn run_manuscript_meta(
    cli_root: Option<PathBuf>,
    args: ManuscriptMetaArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let authors = if args.clear_authors {
        Some(Vec::new())
    } else if !args.authors.is_empty() {
        Some(args.authors)
    } else {
        None
    };
    let abstract_edit = if args.no_abstract {
        crate::manuscript::AbstractEdit::Disable
    } else if args.abstract_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        crate::manuscript::AbstractEdit::Enable(Some(buf))
    } else if let Some(txt) = args.abstract_text {
        crate::manuscript::AbstractEdit::Enable(Some(txt))
    } else {
        crate::manuscript::AbstractEdit::Unchanged
    };
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;
    let prose_overrides = crate::manuscript::update_manuscript_meta_op(
        &mut manifest,
        crate::manuscript::UpdateManuscriptMetaInput {
            title: args.title,
            authors,
            abstract_edit,
        },
    )?;
    sync_manuscript_files_with_manifest(
        &ws,
        &ws_eval,
        &args.slug,
        &mut manifest,
        &CardSyncAction::PreserveExisting,
        &prose_overrides,
    )?;
    println!("Updated metadata for manuscript `{}`.", args.slug);
    Ok(())
}

pub(crate) fn run_manuscript_set_prose(
    cli_root: Option<PathBuf>,
    args: ManuscriptSetProseArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);

    let new_text = if args.stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        Some(buf)
    } else if let Some(ref p) = args.file {
        Some(
            std::fs::read_to_string(p)
                .with_context(|| format!("failed reading --file {}", p.display()))?,
        )
    } else {
        args.text
    };

    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let (found, mut manifest_changed) = crate::manuscript::set_prose_setup_op(
        &mut manifest,
        &args.prose_id,
        None,
        None,
        args.setup,
    );

    if !found {
        let (sec_opt, idx_opt) = resolve_insertion_target(
            &manifest,
            args.section.as_deref(),
            args.before.as_deref(),
            args.after.as_deref(),
        )?;
        let Some(ref sec_id) = sec_opt else {
            bail!(
                "prose block `{}` not found in `manuscripts/{}/paper.toml`; pass `--section <sec-id>` (or `--before`/`--after`) to create it",
                args.prose_id,
                args.slug
            );
        };
        let sec = manifest
            .sections
            .iter_mut()
            .find(|s| s.id == *sec_id)
            .ok_or_else(|| anyhow!("unknown section `{sec_id}` in manuscript `{}`", args.slug))?;
        let ins_idx = idx_opt.unwrap_or(sec.items.len()).min(sec.items.len());
        sec.items.insert(
            ins_idx,
            PaperItem::Prose {
                prose: args.prose_id.clone(),
                label: args.label,
                setup: args.setup.unwrap_or(false),
                extra: std::collections::BTreeMap::new(),
            },
        );
        manifest_changed = true;
    } else if args.before.is_some() || args.after.is_some() {
        let (src_si, src_ii) = find_item_location(&manifest, &args.prose_id)?;
        let src_sec_id = manifest.sections[src_si].id.clone();
        let (dst_sec_opt, dst_idx_opt) = resolve_insertion_target(
            &manifest,
            args.section.as_deref(),
            args.before.as_deref(),
            args.after.as_deref(),
        )?;
        let dst_sec = dst_sec_opt.as_deref().unwrap_or(&src_sec_id);
        move_item_to_op(&mut manifest, &src_sec_id, src_ii, dst_sec, dst_idx_opt)?;
        manifest_changed = true;
    }

    if manifest_changed {
        let mut overrides = BTreeMap::new();
        if let Some(ref txt) = new_text {
            overrides.insert(args.prose_id.clone(), txt.clone());
        }
        sync_manuscript_files_with_manifest(
            &ws,
            &ws_eval,
            &args.slug,
            &mut manifest,
            &CardSyncAction::PreserveExisting,
            &overrides,
        )?;
    } else if let Some(ref txt) = new_text {
        update_prose_block_in_file(&ws, &ws_eval, &args.slug, &args.prose_id, txt, None)?;
    }
    println!(
        "Updated prose block `{}` in manuscript `{}`.",
        args.prose_id, args.slug
    );
    Ok(())
}

fn resolve_cli_slot_id(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    slug: &str,
    raw_slot: &str,
    allow_stale_mode_fallback: bool,
) -> Result<String> {
    let insp = inspect_manuscript(ws, ws_eval, slug)?;
    let query = raw_slot.trim();
    if insp.slots.contains_key(query) {
        return Ok(query.to_string());
    }
    let matches_for_card = |card_ref: &str| -> Vec<&crate::manuscript::CardSlotInspection> {
        insp.slots
            .values()
            .filter(|s| s.card_ref == card_ref)
            .collect()
    };
    let pick_unique =
        |cand: Vec<&crate::manuscript::CardSlotInspection>| -> Result<Option<String>> {
            if cand.len() == 1 {
                return Ok(Some(cand[0].slot.clone()));
            }
            let non_proof: Vec<_> = cand
                .iter()
                .copied()
                .filter(|s| s.mode != CardRenderMode::Proof)
                .collect();
            if non_proof.len() == 1 {
                return Ok(Some(non_proof[0].slot.clone()));
            }
            if cand.len() > 1 {
                let list: Vec<&str> = cand.iter().map(|s| s.slot.as_str()).collect();
                bail!(
                    "ambiguous card reference `{query}` in manuscript `{slug}` (matching slots: {})",
                    list.join(", ")
                );
            }
            Ok(None)
        };
    if !query.contains(':')
        && let Some(resolved) = pick_unique(matches_for_card(query))?
    {
        return Ok(resolved);
    }
    if allow_stale_mode_fallback
        && let Some((card_part, _)) = query.split_once(':')
        && let Some(resolved) = pick_unique(matches_for_card(card_part))?
    {
        return Ok(resolved);
    }
    bail!("unknown card slot `{raw_slot}` in manuscript `{slug}`")
}

fn warn_dangling_refs_for_label(
    ws: &Workspace,
    slug: &str,
    engine: crate::manuscript::ManuscriptEngine,
    old_label: &str,
    new_label: &str,
) {
    let Ok(dir) = crate::manuscript::manuscript_dir(&ws.root, slug) else {
        return;
    };
    let src_path = dir.join(engine.source_filename());
    let Ok(raw) = std::fs::read_to_string(&src_path) else {
        return;
    };
    let mut hit_lines = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let lno = idx + 1;
        let hit = match engine {
            crate::manuscript::ManuscriptEngine::Tex => {
                let code = line.split('%').next().unwrap_or(line);
                ["\\ref{", "\\eqref{", "\\autoref{", "\\cref{", "\\Cref{"]
                    .iter()
                    .any(|cmd| {
                        crate::manuscript::extract_braced_args(code, cmd)
                            .into_iter()
                            .any(|r| r == old_label)
                    })
            }
            crate::manuscript::ManuscriptEngine::Typst => {
                let code = line.split("//").next().unwrap_or(line);
                code.contains(&format!("@{old_label}"))
            }
        };
        if hit {
            hit_lines.push(lno.to_string());
        }
    }
    if !hit_lines.is_empty() {
        eprintln!(
            "[warn] `--env` renamed label `{old_label}` -> `{new_label}`, but {} line(s) still reference `{old_label}` (lines {}); update prose/local overrides or run `autocrank manuscript sync {slug}`.",
            hit_lines.len(),
            hit_lines.join(", ")
        );
    }
}

fn apply_cli_slot_mode_or_placement(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    args: &ManuscriptSetSlotArgs,
    active_slot: &str,
) -> Result<(String, Option<String>)> {
    if args.defer_proof {
        let out = set_proof_placement_op(
            ws,
            ws_eval,
            &args.slug,
            active_slot,
            ProofPlacement::Deferred {
                appendix_sec_id: args.appendix_section.clone(),
            },
        )?;
        return Ok((out.statement_slot, out.proof_slot));
    }
    if args.undefer_proof {
        let out = set_proof_placement_op(
            ws,
            ws_eval,
            &args.slug,
            active_slot,
            ProofPlacement::Included,
        )?;
        return Ok((out.statement_slot, out.proof_slot));
    }
    let Some(ref m_raw) = args.mode else {
        return Ok((active_slot.to_string(), None));
    };
    let cmode = CardRenderMode::parse(m_raw).ok_or_else(|| {
        anyhow!("invalid `--mode {m_raw}` (expected full|statement|proof|sketch|appendix)")
    })?;
    match cmode {
        CardRenderMode::Full => {
            let out = set_proof_placement_op(
                ws,
                ws_eval,
                &args.slug,
                active_slot,
                ProofPlacement::Included,
            )?;
            Ok((out.statement_slot, out.proof_slot))
        }
        CardRenderMode::Statement => {
            let out =
                set_proof_placement_op(ws, ws_eval, &args.slug, active_slot, ProofPlacement::Omit)?;
            Ok((out.statement_slot, out.proof_slot))
        }
        CardRenderMode::Sketch => {
            let out = set_proof_placement_op(
                ws,
                ws_eval,
                &args.slug,
                active_slot,
                ProofPlacement::Sketch,
            )?;
            Ok((out.statement_slot, out.proof_slot))
        }
        CardRenderMode::Proof | CardRenderMode::Appendix => {
            let pre_insp = inspect_manuscript(ws, ws_eval, &args.slug)?;
            let pre_slot = pre_insp.slots.get(active_slot);
            let is_local = pre_slot.is_some_and(|s| {
                matches!(
                    s.state,
                    CardSyncState::LocalOverride | CardSyncState::LocalConflict
                )
            });
            let carried_stmt = if is_local && cmode == CardRenderMode::Appendix {
                pre_slot
                    .map(|s| s.current_statement_tex.clone())
                    .filter(|t| !t.trim().is_empty())
            } else {
                None
            };
            let carried_proof = if is_local {
                pre_slot
                    .map(|s| s.current_proof_tex.clone())
                    .filter(|t| !t.trim().is_empty())
            } else {
                None
            };

            let mut m_tmp = load_paper_manifest(&ws.root, &args.slug)?;
            let mut located: Option<(usize, Option<usize>, usize)> = None;
            'find_slot: for (si, sec) in m_tmp.sections.iter_mut().enumerate() {
                for (ii, it) in sec.items.iter_mut().enumerate() {
                    if let PaperItem::Card {
                        card, mode, slot, ..
                    } = it
                        && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == active_slot
                    {
                        *slot = None;
                        *mode = cmode;
                        located = Some((si, None, ii));
                        break 'find_slot;
                    }
                }
                for (sub_i, sub) in sec.subsections.iter_mut().enumerate() {
                    for (ii, it) in sub.items.iter_mut().enumerate() {
                        if let PaperItem::Card {
                            card, mode, slot, ..
                        } = it
                            && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == active_slot
                        {
                            *slot = None;
                            *mode = cmode;
                            located = Some((si, Some(sub_i), ii));
                            break 'find_slot;
                        }
                    }
                }
            }
            let Some((si, sub_opt, ii)) = located else {
                bail!(
                    "unknown card slot `{}` in manuscript `{}`",
                    args.slot,
                    args.slug
                );
            };
            m_tmp.ensure_unique_slots();
            let updated_item = match sub_opt {
                None => &m_tmp.sections[si].items[ii],
                Some(sub_i) => &m_tmp.sections[si].subsections[sub_i].items[ii],
            };
            let updated_slot = updated_item
                .effective_slot_id()
                .ok_or_else(|| anyhow!("mutated card item missing slot id"))?;
            sync_manuscript_files_with_manifest(
                ws,
                ws_eval,
                &args.slug,
                &mut m_tmp,
                &CardSyncAction::PreserveExisting,
                &BTreeMap::new(),
            )?;
            if carried_stmt.is_some() || carried_proof.is_some() {
                update_slot_block_in_file(
                    ws,
                    ws_eval,
                    &args.slug,
                    SlotEditRequest {
                        slot_id: &updated_slot,
                        statement: carried_stmt.as_deref(),
                        proof: carried_proof.as_deref(),
                        raw_body: None,
                        expected_source_sha256: None,
                        advance_local_baseline: false,
                    },
                )?;
            }
            Ok((updated_slot, None))
        }
    }
}

pub(crate) fn run_manuscript_set_slot(
    cli_root: Option<PathBuf>,
    args: ManuscriptSetSlotArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);

    let is_placement_or_mode = args.defer_proof || args.undefer_proof || args.mode.is_some();
    let active_slot =
        resolve_cli_slot_id(&ws, &ws_eval, &args.slug, &args.slot, is_placement_or_mode)?;
    let (active_slot, deferred_proof_slot) =
        apply_cli_slot_mode_or_placement(&ws, &ws_eval, &args, &active_slot)?;

    let stmt_opt = if let Some(ref p) = args.statement_file {
        Some(
            std::fs::read_to_string(p)
                .with_context(|| format!("failed reading --statement-file {}", p.display()))?,
        )
    } else {
        args.statement
    };
    let proof_opt = if let Some(ref p) = args.proof_file {
        Some(
            std::fs::read_to_string(p)
                .with_context(|| format!("failed reading --proof-file {}", p.display()))?,
        )
    } else {
        args.proof
    };
    let display_title = if args.hide_title {
        DisplayTitleEdit::Set(String::new())
    } else if args.clear_display_title {
        DisplayTitleEdit::Clear
    } else if let Some(dt) = args.display_title {
        DisplayTitleEdit::Set(dt)
    } else {
        DisplayTitleEdit::Unchanged
    };
    let replace_backing = (!args.backing.is_empty()).then_some(args.backing.as_slice());

    // When `--defer-proof` was paired with `--proof`, route `--proof` to the companion deferred
    // Proof slot in the Appendix instead of passing it to the Statement-only slot (which ignores it).
    let (main_proof, companion_proof) =
        if args.defer_proof && deferred_proof_slot.is_some() && proof_opt.is_some() {
            (None, proof_opt.as_deref())
        } else {
            (proof_opt.as_deref(), None)
        };

    let outcome = apply_manuscript_slot_edit(
        &ws,
        &ws_eval,
        &args.slug,
        &ApplySlotEditInput {
            slot_id: &active_slot,
            env: args.env.as_deref(),
            display_title,
            clear_backing: args.clear_backing,
            replace_backing,
            add_backing: &args.add_backing,
            remove_backing: &args.remove_backing,
            statement: stmt_opt.as_deref(),
            proof: main_proof,
            raw_body: None,
            expected_manifest_sha256: None,
            expected_source_sha256: None,
        },
    )
    .map_err(|e| e.into_anyhow())?;
    if let (Some(ref pslot), Some(pf_text)) = (deferred_proof_slot, companion_proof) {
        apply_manuscript_slot_edit(
            &ws,
            &ws_eval,
            &args.slug,
            &ApplySlotEditInput {
                slot_id: pslot,
                env: None,
                display_title: DisplayTitleEdit::Unchanged,
                clear_backing: false,
                replace_backing: None,
                add_backing: &[],
                remove_backing: &[],
                statement: None,
                proof: Some(pf_text),
                raw_body: None,
                expected_manifest_sha256: None,
                expected_source_sha256: None,
            },
        )
        .map_err(|e| e.into_anyhow())?;
    }

    if let Some((old_lbl, new_lbl)) = outcome.label_renamed {
        warn_dangling_refs_for_label(&ws, &args.slug, outcome.engine, &old_lbl, &new_lbl);
    }
    if args.splice_backing {
        splice_backing_proofs_into_slot(&ws, &ws_eval, &args.slug, &outcome.slot_id, &[], None)?;
    }

    println!(
        "Updated slot `{}` in manuscript `{}`.",
        outcome.slot_id, args.slug
    );
    Ok(())
}
