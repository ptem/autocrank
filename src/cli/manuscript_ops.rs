use crate::cli::manuscript_struct::resolve_insertion_target;
use crate::cli::resolve_root;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSyncAction, CardSyncState, PaperItem, ProofPlacement,
    SeedTarget, SlotEditRequest, SlotFidelityState, SlotProofState, evaluate_all_slot_audits,
    find_item_location, inspect_manuscript, load_manuscript_slot_receipts, load_paper_manifest,
    move_item_to_op, rewrite_slot_outer_wrapper_in_file, run_manuscript_prechecks_with_slot_evals,
    save_paper_manifest, seed_manuscript, set_proof_placement_op, splice_backing_proofs_into_slot,
    sync_companion_proof_env, sync_manuscript_files, update_prose_block_in_file,
    update_slot_block_in_file,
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
    /// Seed the transitive upstream cone of `<thread>/<card>` in topological order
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
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let target = if let Some(ref fc) = args.for_card {
        let Some((th, card)) = fc.trim().split_once('/') else {
            bail!("invalid `--for {fc}` (expected `<thread>/<card>`)");
        };
        SeedTarget::Cone {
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
    let slot_receipts = load_manuscript_slot_receipts(&ws.root, &insp.slug);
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
        "Manuscript `{}` — \"{}\" ({})",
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
        println!(
            "    {}  [{:?}] {} {} ({}){backing_note}{audit_note}",
            s.slot, s.state, s.env_label, s.display_number, s.effective_title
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
    let mut manifest = load_paper_manifest(&root, &args.slug)?;
    if let Some(t) = args.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            bail!("manuscript title cannot be empty");
        }
        manifest.title = trimmed.to_string();
    }
    if args.clear_authors {
        manifest.authors.clear();
    } else if !args.authors.is_empty() {
        manifest.authors = args
            .authors
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
    }
    let mut prose_overrides = BTreeMap::new();
    if args.no_abstract {
        manifest.abstract_prose = None;
    } else if args.abstract_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        let abs_id = manifest
            .abstract_prose
            .clone()
            .unwrap_or_else(|| "abstract".to_string());
        manifest.abstract_prose = Some(abs_id.clone());
        prose_overrides.insert(abs_id, buf);
    } else if let Some(txt) = args.abstract_text {
        let abs_id = manifest
            .abstract_prose
            .clone()
            .unwrap_or_else(|| "abstract".to_string());
        manifest.abstract_prose = Some(abs_id.clone());
        prose_overrides.insert(abs_id, txt);
    }
    save_paper_manifest(&root, &args.slug, &manifest)?;
    let ws_eval = evaluate_workspace(&ws);
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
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
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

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

    let mut found = manifest.abstract_prose.as_deref() == Some(args.prose_id.as_str());
    let mut manifest_changed = false;
    for sec in &mut manifest.sections {
        for it in sec
            .items
            .iter_mut()
            .chain(sec.subsections.iter_mut().flat_map(|s| s.items.iter_mut()))
        {
            if let PaperItem::Prose { prose, setup, .. } = it
                && prose == &args.prose_id
            {
                found = true;
                if let Some(flag) = args.setup
                    && *setup != flag
                {
                    *setup = flag;
                    manifest_changed = true;
                }
            }
        }
    }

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
        save_paper_manifest(&root, &args.slug, &manifest)?;
        let mut overrides = BTreeMap::new();
        if let Some(ref txt) = new_text {
            overrides.insert(args.prose_id.clone(), txt.clone());
        }
        sync_manuscript_files(
            &ws,
            &ws_eval,
            &args.slug,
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

pub(crate) fn run_manuscript_set_slot(
    cli_root: Option<PathBuf>,
    args: ManuscriptSetSlotArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);

    let is_placement_or_mode = args.defer_proof || args.undefer_proof || args.mode.is_some();
    let mut active_slot =
        resolve_cli_slot_id(&ws, &ws_eval, &args.slug, &args.slot, is_placement_or_mode)?;
    // Handle proof-placement / mode transitions first via shared carryover op so local edits,
    // conflicts, and companion Appendix proofs stay intact.
    if args.defer_proof {
        let out = set_proof_placement_op(
            &ws,
            &ws_eval,
            &args.slug,
            &active_slot,
            ProofPlacement::Deferred {
                appendix_sec_id: args.appendix_section,
            },
        )?;
        active_slot = out.statement_slot;
    } else if args.undefer_proof {
        let out = set_proof_placement_op(
            &ws,
            &ws_eval,
            &args.slug,
            &active_slot,
            ProofPlacement::Included,
        )?;
        active_slot = out.statement_slot;
    } else if let Some(ref m_raw) = args.mode {
        let cmode = CardRenderMode::parse(m_raw).ok_or_else(|| {
            anyhow!("invalid `--mode {m_raw}` (expected full|statement|proof|sketch|appendix)")
        })?;
        match cmode {
            CardRenderMode::Full => {
                let out = set_proof_placement_op(
                    &ws,
                    &ws_eval,
                    &args.slug,
                    &active_slot,
                    ProofPlacement::Included,
                )?;
                active_slot = out.statement_slot;
            }
            CardRenderMode::Statement => {
                let out = set_proof_placement_op(
                    &ws,
                    &ws_eval,
                    &args.slug,
                    &active_slot,
                    ProofPlacement::Omit,
                )?;
                active_slot = out.statement_slot;
            }
            CardRenderMode::Sketch => {
                let out = set_proof_placement_op(
                    &ws,
                    &ws_eval,
                    &args.slug,
                    &active_slot,
                    ProofPlacement::Sketch,
                )?;
                active_slot = out.statement_slot;
            }
            CardRenderMode::Proof | CardRenderMode::Appendix => {
                let mut m_tmp = load_paper_manifest(&root, &args.slug)?;
                let mut switched = false;
                for sec in &mut m_tmp.sections {
                    for it in &mut sec.items {
                        if let PaperItem::Card {
                            card, mode, slot, ..
                        } = it
                            && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == active_slot
                        {
                            *slot = None;
                            *mode = cmode;
                            active_slot = PaperItem::card_slot_id(card, *mode, None);
                            switched = true;
                            break;
                        }
                    }
                    if switched {
                        break;
                    }
                }
                if !switched {
                    bail!(
                        "unknown card slot `{}` in manuscript `{}`",
                        args.slot,
                        args.slug
                    );
                }
                m_tmp.ensure_unique_slots();
                save_paper_manifest(&root, &args.slug, &m_tmp)?;
                sync_manuscript_files(
                    &ws,
                    &ws_eval,
                    &args.slug,
                    &CardSyncAction::PreserveExisting,
                    &BTreeMap::new(),
                )?;
            }
        }
    }

    let pre_insp = inspect_manuscript(&ws, &ws_eval, &args.slug)?;
    let prev_state = pre_insp.slots.get(&active_slot).map(|s| s.state);
    let was_fenced = pre_insp.parsed.card_blocks.contains_key(&active_slot);
    let old_label_key = pre_insp
        .slots
        .get(&active_slot)
        .map(|s| s.label_key.clone())
        .unwrap_or_default();
    let prev_synced_slots: std::collections::BTreeSet<String> = pre_insp
        .slots
        .iter()
        .filter(|(k, s)| k.as_str() != active_slot && s.state == CardSyncState::Synced)
        .map(|(k, _)| k.clone())
        .collect();
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let mut target_slot_after = String::new();
    let mut target_card_ref = String::new();
    let mut target_mode = CardRenderMode::Full;
    let mut changed_env: Option<CardEnvKind> = None;
    let mut manifest_changed = false;
    let mut wrapper_changed = false;
    let mut found = false;

    for sec in &mut manifest.sections {
        for it in sec
            .items
            .iter_mut()
            .chain(sec.subsections.iter_mut().flat_map(|s| s.items.iter_mut()))
        {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                display_title,
                backing,
            } = it
                && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == active_slot
            {
                found = true;
                target_card_ref = card.clone();
                target_mode = *mode;
                if let Some(ref e_raw) = args.env {
                    let cenv = CardEnvKind::parse(e_raw)
                        .ok_or_else(|| anyhow!("invalid `--env {e_raw}`"))?;
                    if *env != cenv {
                        *env = cenv;
                        changed_env = Some(cenv);
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                }
                if args.hide_title {
                    if *display_title != Some(String::new()) {
                        *display_title = Some(String::new());
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                } else if args.clear_display_title {
                    if display_title.is_some() {
                        *display_title = None;
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                } else if let Some(ref dt) = args.display_title {
                    let next_dt = Some(dt.trim().to_string());
                    if *display_title != next_dt {
                        *display_title = next_dt;
                        manifest_changed = true;
                        wrapper_changed = true;
                    }
                }
                if args.clear_backing {
                    backing.clear();
                    manifest_changed = true;
                } else if !args.backing.is_empty() {
                    let mut clean = Vec::new();
                    for b in &args.backing {
                        let t = b.trim();
                        if !t.is_empty() && !clean.iter().any(|x| x == t) {
                            clean.push(t.to_string());
                        }
                    }
                    *backing = clean;
                    manifest_changed = true;
                }
                for b in &args.add_backing {
                    let t = b.trim();
                    if !t.is_empty() && !backing.iter().any(|x| x == t) {
                        backing.push(t.to_string());
                        manifest_changed = true;
                    }
                }
                for b in &args.remove_backing {
                    let t = b.trim();
                    let before = backing.len();
                    backing.retain(|x| x != t);
                    if backing.len() != before {
                        manifest_changed = true;
                    }
                }
                target_slot_after = PaperItem::card_slot_id(card, *mode, slot.as_deref());
                break;
            }
        }
    }
    if !found {
        bail!(
            "unknown card slot `{}` in manuscript `{}`",
            args.slot,
            args.slug
        );
    }

    let has_body_edit = args.statement_file.is_some()
        || args.statement.is_some()
        || args.proof_file.is_some()
        || args.proof.is_some();

    if manifest_changed {
        sync_slot_manifest_update(SlotManifestSyncCtx {
            root: &root,
            ws: &ws,
            ws_eval: &ws_eval,
            slug: &args.slug,
            manifest: &mut manifest,
            target_slot_after: &target_slot_after,
            target_card_ref: &target_card_ref,
            target_mode,
            old_label_key: &old_label_key,
            prev_state,
            prev_synced_slots: &prev_synced_slots,
            changed_env,
            wrapper_changed,
            was_fenced,
            has_body_edit,
        })?;
    }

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

    if stmt_opt.is_some() || proof_opt.is_some() {
        update_slot_block_in_file(
            &ws,
            &ws_eval,
            &args.slug,
            SlotEditRequest {
                slot_id: &target_slot_after,
                statement: stmt_opt.as_deref(),
                proof: proof_opt.as_deref(),
                raw_body: None,
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )?;
    }
    if args.splice_backing {
        splice_backing_proofs_into_slot(&ws, &ws_eval, &args.slug, &target_slot_after, &[], None)?;
    }

    println!(
        "Updated slot `{}` in manuscript `{}`.",
        target_slot_after, args.slug
    );
    Ok(())
}

struct SlotManifestSyncCtx<'a> {
    root: &'a std::path::Path,
    ws: &'a Workspace,
    ws_eval: &'a crate::merkle::WorkspaceEvaluation,
    slug: &'a str,
    manifest: &'a mut crate::manuscript::PaperManifest,
    target_slot_after: &'a str,
    target_card_ref: &'a str,
    target_mode: CardRenderMode,
    old_label_key: &'a str,
    prev_state: Option<CardSyncState>,
    prev_synced_slots: &'a std::collections::BTreeSet<String>,
    changed_env: Option<CardEnvKind>,
    wrapper_changed: bool,
    was_fenced: bool,
    has_body_edit: bool,
}

fn sync_slot_manifest_update(ctx: SlotManifestSyncCtx<'_>) -> Result<()> {
    ctx.manifest.ensure_unique_slots();
    save_paper_manifest(ctx.root, ctx.slug, ctx.manifest)?;
    let mut accept_set = std::collections::BTreeSet::new();
    if ctx.wrapper_changed && ctx.prev_state == Some(CardSyncState::Synced) {
        accept_set.insert(ctx.target_slot_after.to_string());
    }
    if ctx.changed_env.is_some() {
        accept_set.extend(ctx.prev_synced_slots.iter().cloned());
    }
    let sync_action = if accept_set.is_empty() {
        CardSyncAction::PreserveExisting
    } else {
        CardSyncAction::AcceptSlots(accept_set)
    };
    sync_manuscript_files(
        ctx.ws,
        ctx.ws_eval,
        ctx.slug,
        &sync_action,
        &BTreeMap::new(),
    )?;
    if ctx.wrapper_changed
        && ctx.was_fenced
        && !ctx.has_body_edit
        && matches!(
            ctx.prev_state,
            Some(
                CardSyncState::LocalOverride
                    | CardSyncState::CleanUpdate
                    | CardSyncState::LocalConflict
            )
        )
    {
        let advance_local = ctx.prev_state == Some(CardSyncState::LocalOverride);
        rewrite_slot_outer_wrapper_in_file(
            ctx.ws,
            ctx.ws_eval,
            ctx.slug,
            ctx.target_slot_after,
            advance_local,
        )?;
    }
    if let Some(ne) = ctx.changed_env
        && ctx.target_mode != CardRenderMode::Proof
        && !ctx.target_card_ref.is_empty()
    {
        sync_companion_proof_env(ctx.ws, ctx.ws_eval, ctx.slug, ctx.target_card_ref, ne)?;
    }
    if ctx.changed_env.is_some()
        && !ctx.old_label_key.is_empty()
        && let Ok(post_insp) = inspect_manuscript(ctx.ws, ctx.ws_eval, ctx.slug)
        && let Some(new_lbl) = post_insp
            .slots
            .get(ctx.target_slot_after)
            .map(|s| s.label_key.as_str())
        && new_lbl != ctx.old_label_key
    {
        warn_dangling_refs_for_label(
            ctx.ws,
            ctx.slug,
            ctx.manifest.engine,
            ctx.old_label_key,
            new_lbl,
        );
    }
    Ok(())
}
