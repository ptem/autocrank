use super::cards::{MoveCardsOutcome, execute_move_cards_in_tx, plan_move_cards};
use crate::fsutil::{FsTransaction, LockDomain, acquire_domain_locks};
use crate::merkle::{ThreadEvaluation, WorkspaceEvaluation, evaluate_workspace, parse_card_ref};
use crate::model::{
    CardKind, ConventionsFile, EpistemicState, ThreadConfig, ThreadStatus, VerificationMode,
};
use crate::workspace::{
    ThreadData, Workspace, atomic_write_bytes, git_clean_thread_cards_at_head, is_valid_slug,
    parse_claim_file,
};
use crate::workspace_ops::compute_thread_graph;
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn read_thread_config_direct(root: &Path, slug: &str) -> Result<ThreadConfig> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let path = root.join("threads").join(slug).join("thread.toml");
    if !path.is_file() {
        bail!("unknown thread `{slug}`");
    }
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("parse {}", path.display()))
}

pub fn write_thread_config(root: &Path, slug: &str, cfg: &ThreadConfig) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let path = root.join("threads").join(slug).join("thread.toml");
    if !path.is_file() {
        bail!("unknown thread `{slug}`");
    }
    let raw = toml::to_string_pretty(cfg).context("serialize thread.toml")?;
    atomic_write_bytes(&path, raw.as_bytes())
}

pub(super) fn write_thread_config_in_tx(
    root: &Path,
    slug: &str,
    cfg: &ThreadConfig,
    tx: &mut FsTransaction,
) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let path = root.join("threads").join(slug).join("thread.toml");
    if !path.is_file() {
        bail!("unknown thread `{slug}`");
    }
    let raw = toml::to_string_pretty(cfg).context("serialize thread.toml")?;
    tx.overwrite(&path, raw.as_bytes())
}

#[derive(Debug, Default)]
pub struct ThreadEditSpec {
    pub title: Option<String>,
    pub question: Option<String>,
    pub mode: Option<VerificationMode>,
    pub add_imports: Vec<String>,
    pub remove_imports: Vec<String>,
}

pub fn edit_thread_config(root: &Path, slug: &str, spec: ThreadEditSpec) -> Result<ThreadConfig> {
    let _locks = acquire_domain_locks(root, &[LockDomain::Cards])?;
    let mut cfg = read_thread_config_direct(root, slug)?;
    if let Some(mode) = spec.mode {
        if cfg.status == ThreadStatus::Settled && mode != cfg.mode {
            bail!(
                "thread `{slug}` is settled; reopen it (`autocrank thread reopen {slug}`) before changing verification mode"
            );
        }
        cfg.mode = mode;
    }
    if let Some(title) = spec.title {
        if title.trim().is_empty() {
            bail!("thread title cannot be empty");
        }
        cfg.title = title;
    }
    if let Some(question) = spec.question {
        cfg.question = question;
    }
    let mut imp_set: BTreeSet<String> = cfg.imports.iter().cloned().collect();
    for add in spec.add_imports {
        if !is_valid_slug(&add) {
            bail!("invalid imported thread slug `{add}`");
        }
        if add == slug {
            bail!("thread `{slug}` cannot import itself");
        }
        if !root
            .join("threads")
            .join(&add)
            .join("thread.toml")
            .is_file()
        {
            bail!("unknown imported thread `{add}`");
        }
        imp_set.insert(add);
    }
    for rem in spec.remove_imports {
        imp_set.remove(&rem);
    }
    cfg.imports = imp_set.into_iter().collect();
    write_thread_config(root, slug, &cfg)?;
    Ok(cfg)
}

/// Update `exports` in `threads/<slug>/thread.toml` (explicitly allowed on `settled` threads
/// because public interface metadata does not alter card math or Merkle hashes).
pub fn update_thread_exports(
    root: &Path,
    slug: &str,
    cards: &[String],
    remove: bool,
) -> Result<Vec<String>> {
    if cards.is_empty() {
        bail!("specify at least one card slug");
    }
    let _locks = acquire_domain_locks(root, &[LockDomain::Cards])?;
    let mut cfg = read_thread_config_direct(root, slug)?;
    let mut exp_set: BTreeSet<String> = cfg.exports.iter().cloned().collect();
    if remove {
        for raw in cards {
            let cid = raw.strip_prefix(&format!("{slug}/")).unwrap_or(raw);
            exp_set.remove(cid);
        }
    } else {
        for raw in cards {
            let cid = raw.strip_prefix(&format!("{slug}/")).unwrap_or(raw);
            if !is_valid_slug(cid) {
                bail!("invalid card slug `{cid}`");
            }
            let cpath = root
                .join("threads")
                .join(slug)
                .join("cards")
                .join(format!("{cid}.md"));
            if !cpath.is_file() {
                bail!("unknown card `{slug}/{cid}`");
            }
            let raw_doc = fs::read_to_string(&cpath)?;
            let doc = parse_claim_file(&raw_doc)?;
            if doc.frontmatter.kind == CardKind::DeadEnd {
                bail!("cannot export `dead_end` card `{slug}/{cid}`");
            }
            exp_set.insert(cid.to_string());
        }
    }
    cfg.exports = exp_set.into_iter().collect();
    write_thread_config(root, slug, &cfg)?;
    Ok(cfg.exports)
}

/// Shared settle-eligibility check used by both `settle_thread` and `extract_thread --settle`.
/// Returns `(blockers, unrefereed_claims, lock_targets)` for active non-`DeadEnd` cards.
fn check_settle_eligibility(
    td: &ThreadData,
    te: &ThreadEvaluation,
    subset: Option<&[String]>,
    target_mode: VerificationMode,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut blockers = Vec::new();
    let mut unrefereed = Vec::new();
    let mut lock_targets = Vec::new();

    let iter_cards: Vec<&String> = match subset {
        Some(list) => list.iter().collect(),
        None => td.claims.keys().collect(),
    };

    for cid in iter_cards {
        let Some(doc) = td.claims.get(cid) else {
            continue;
        };
        if !doc.is_active_work_card() {
            continue;
        }
        let st = &te.states[cid];
        if let Some(reason) = st.blocker_reason() {
            blockers.push(format!("{cid}: {reason}"));
        } else if target_mode == VerificationMode::Formal
            && doc.frontmatter.kind == CardKind::Claim
            && !st.has_passed_formal
            && st.state != EpistemicState::FormalProved
        {
            blockers.push(format!(
                "{cid}: formal mode requires a passing `formal_proof` check"
            ));
        }
        let has_upstream_pending = st
            .taint_entries
            .iter()
            .any(crate::model::TaintEntry::is_upstream_pending_only);
        if (doc.frontmatter.kind == CardKind::Claim && !st.is_refereed_or_verified())
            || has_upstream_pending
        {
            let detail = if has_upstream_pending && st.is_refereed_or_verified() {
                "upstream pending/stale"
            } else {
                st.label.as_str()
            };
            unrefereed.push(format!("{cid} ({detail})"));
        }
        lock_targets.push(cid.clone());
    }
    (blockers, unrefereed, lock_targets)
}

#[derive(Debug, Clone, Serialize)]
pub struct SettleThreadReport {
    pub slug: String,
    pub already_settled: bool,
    pub newly_locked: usize,
    pub already_locked: usize,
    pub unrefereed_claims: Vec<String>,
    pub public_exports: Vec<String>,
}

/// Settle a thread using an already-loaded `(Workspace, WorkspaceEvaluation)` pair (avoiding
/// redundant workspace loads when chained from `extract_thread --settle`).
fn settle_thread_with_ws(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    slug: &str,
    allow_unrefereed: bool,
) -> Result<SettleThreadReport> {
    let td = ws
        .threads
        .get(slug)
        .ok_or_else(|| anyhow!("unknown thread `{slug}`"))?;
    if td.config.status == ThreadStatus::Parked {
        bail!("thread `{slug}` is parked; run `autocrank thread unpark {slug}` before settling");
    }
    let te = &eval.threads[slug];
    let (blockers, unrefereed, lock_targets) =
        check_settle_eligibility(td, te, None, td.config.mode);

    if !blockers.is_empty() {
        bail!(
            "cannot settle thread `{slug}` with open blockers:\n  - {}",
            blockers.join("\n  - ")
        );
    }
    if !unrefereed.is_empty() && !allow_unrefereed {
        bail!(
            "cannot settle thread `{slug}` with {} unrefereed/pending claim(s) (pass `--allow-unrefereed` to settle anyway):\n  - {}",
            unrefereed.len(),
            unrefereed.join("\n  - ")
        );
    }

    let already_settled = td.config.status == ThreadStatus::Settled;
    let newly_locked = lock_targets
        .iter()
        .filter(|cid| !te.states[*cid].statement_locked)
        .count();
    let already_locked = lock_targets.len() - newly_locked;
    let to_lock: Vec<&String> = lock_targets
        .iter()
        .filter(|cid| {
            let needs_lean_backfill = td.claims.get(*cid).is_some_and(|doc| {
                doc.frontmatter
                    .checks
                    .iter()
                    .any(|c| c.kind == crate::model::CheckKind::FormalProof)
            }) && td
                .evidence
                .get(*cid)
                .is_none_or(|e| e.locked_lean_signatures.is_empty());
            !te.states[*cid].statement_locked
                || td
                    .evidence
                    .get(*cid)
                    .and_then(|e| e.locked_interface_hash.as_ref())
                    .is_none()
                || needs_lean_backfill
        })
        .collect();

    if !to_lock.is_empty() {
        let git_clean = git_clean_thread_cards_at_head(&ws.root, slug);
        for cid in to_lock {
            let sha = git_clean
                .as_ref()
                .and_then(|(h, clean)| clean.contains(cid).then(|| h.clone()));
            let iface = te.states[cid].interface_hash.clone();
            let fresh_lean = td
                .claims
                .get(cid)
                .zip(td.evidence.get(cid))
                .map(|(doc, ev)| {
                    crate::merkle::fresh_formal_lean_signatures_for(
                        ws,
                        slug,
                        doc,
                        ev,
                        &te.states[cid],
                    )
                })
                .unwrap_or_default();
            crate::workspace::lock_card_statement_with_interface(
                ws,
                slug,
                cid,
                false,
                Some(iface),
                fresh_lean,
                Some(sha),
            )?;
        }
    }

    if !already_settled {
        let mut cfg = td.config.clone();
        cfg.status = ThreadStatus::Settled;
        write_thread_config(&ws.root, slug, &cfg)?;
    }

    let tg = compute_thread_graph(ws);
    let public_exports = tg
        .interfaces
        .get(slug)
        .map(|i| i.public_cards.clone())
        .unwrap_or_default();

    Ok(SettleThreadReport {
        slug: slug.to_string(),
        already_settled,
        newly_locked,
        already_locked,
        unrefereed_claims: unrefereed,
        public_exports,
    })
}

/// Settle a thread as a statement-locked foundation (`status = "settled"`).
pub fn settle_thread(
    root: &Path,
    slug: &str,
    allow_unrefereed: bool,
) -> Result<SettleThreadReport> {
    let _locks = acquire_domain_locks(root, &[LockDomain::Cards, LockDomain::Evidence])?;
    let ws = Workspace::load(root)?;
    let eval = evaluate_workspace(&ws);
    settle_thread_with_ws(&ws, &eval, slug, allow_unrefereed)
}

#[derive(Debug, Clone, Serialize)]
pub struct ReopenThreadReport {
    pub slug: String,
    pub unlocked_cards: usize,
}

/// Reopen a settled thread back to `status = "active"` (CLI enforces human-only gate).
/// With `unlock_statements = true`, unlocks only active non-`DeadEnd` cards (matching `settle_thread`).
pub fn reopen_thread(
    root: &Path,
    slug: &str,
    unlock_statements: bool,
) -> Result<ReopenThreadReport> {
    let _locks = acquire_domain_locks(root, &[LockDomain::Cards, LockDomain::Evidence])?;
    let ws = Workspace::load(root)?;
    let td = ws
        .threads
        .get(slug)
        .ok_or_else(|| anyhow!("unknown thread `{slug}`"))?;
    if td.config.status != ThreadStatus::Settled {
        bail!(
            "thread `{slug}` is `{}` (only `settled` threads can be reopened)",
            td.config.status
        );
    }
    let mut unlocked_cards = 0usize;
    if unlock_statements {
        let eval = evaluate_workspace(&ws);
        let te = &eval.threads[slug];
        let to_unlock: Vec<&String> = td
            .claims
            .iter()
            .filter(|(cid, doc)| {
                doc.is_active_work_card()
                    && te.states.get(*cid).is_some_and(|st| st.statement_locked)
            })
            .map(|(cid, _)| cid)
            .collect();
        if !to_unlock.is_empty() {
            let git_clean = git_clean_thread_cards_at_head(&ws.root, slug);
            for cid in to_unlock {
                let sha = git_clean
                    .as_ref()
                    .and_then(|(h, clean)| clean.contains(cid).then(|| h.clone()));
                crate::workspace::lock_card_statement_with_interface(
                    &ws,
                    slug,
                    cid,
                    true,
                    None,
                    std::collections::BTreeMap::new(),
                    Some(sha),
                )?;
                unlocked_cards += 1;
            }
        }
    }
    let mut cfg = td.config.clone();
    cfg.status = ThreadStatus::Active;
    write_thread_config(root, slug, &cfg)?;
    Ok(ReopenThreadReport {
        slug: slug.to_string(),
        unlocked_cards,
    })
}

/// Park or unpark a thread (`active` <-> `parked`). Refuses parking a `settled` thread directly.
pub fn set_thread_parked(root: &Path, slug: &str, parked: bool) -> Result<()> {
    let _locks = acquire_domain_locks(root, &[LockDomain::Cards])?;
    let mut cfg = read_thread_config_direct(root, slug)?;
    if parked {
        if cfg.status == ThreadStatus::Settled {
            bail!(
                "thread `{slug}` is settled; reopen it (`autocrank thread reopen {slug}`) before parking"
            );
        }
        cfg.status = ThreadStatus::Parked;
        write_thread_config(root, slug, &cfg)?;
    } else {
        if cfg.status != ThreadStatus::Parked {
            bail!("thread `{slug}` is `{}` (not parked)", cfg.status);
        }
        cfg.status = ThreadStatus::Active;
        write_thread_config(root, slug, &cfg)?;
    }
    Ok(())
}

/// Promote a thread-local convention into `<root>/conventions.toml` and remove the thread copy.
pub fn promote_convention(root: &Path, thread: &str, key: &str) -> Result<()> {
    let _locks = acquire_domain_locks(root, &[LockDomain::Conventions])?;
    let mut tx = FsTransaction::new(root);
    promote_convention_in_tx(root, thread, key, &mut tx)?;
    tx.commit();
    Ok(())
}

pub(super) fn promote_convention_in_tx(
    root: &Path,
    thread: &str,
    key: &str,
    tx: &mut FsTransaction,
) -> Result<()> {
    if !is_valid_slug(thread) || !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    crate::workspace::check_thread_not_settled(root, thread)
        .map_err(crate::workspace::CardEditError::into_anyhow)?;
    let tpath = root.join("threads").join(thread).join("conventions.toml");
    if !tpath.is_file() {
        bail!("thread convention `{key}` not found in `{thread}`");
    }
    let mut tcf: ConventionsFile = toml::from_str(&fs::read_to_string(&tpath)?)
        .with_context(|| format!("parse {}", tpath.display()))?;
    let cv = tcf
        .symbols
        .remove(key)
        .ok_or_else(|| anyhow!("thread convention `{key}` not found in `{thread}`"))?;
    let validated = crate::workspace::validate_convention_upsert(
        root,
        None,
        key,
        crate::workspace::ConventionEntryInput {
            symbol: &cv.symbol,
            definition: &cv.definition,
            katex_macro: cv.katex_macro,
            source_notation: cv.source_notation,
            tex: cv.tex,
            expanded_tex: cv.expanded_tex,
            typst: cv.typst,
            expanded_typst: cv.expanded_typst,
            origin: cv.origin,
        },
    )?;
    let rpath = root.join("conventions.toml");
    let mut rcf: ConventionsFile = if rpath.is_file() {
        toml::from_str(&fs::read_to_string(&rpath)?)
            .with_context(|| format!("parse {}", rpath.display()))?
    } else {
        ConventionsFile::default()
    };
    rcf.symbols.insert(key.to_string(), validated);
    tx.overwrite(&rpath, toml::to_string_pretty(&rcf)?.as_bytes())?;
    tx.overwrite(&tpath, toml::to_string_pretty(&tcf)?.as_bytes())?;
    Ok(())
}

fn create_thread_scaffold_in_tx(
    root: &Path,
    slug: &str,
    title: &str,
    question: &str,
    mode: VerificationMode,
    tx: &mut FsTransaction,
) -> Result<()> {
    if !is_valid_slug(slug) || crate::workspace::is_reserved_thread_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let tdir = root.join("threads").join(slug);
    if tdir.exists() {
        bail!("thread `{slug}` already exists");
    }
    tx.create_dir_all(&tdir.join("cards"))?;
    tx.create_dir_all(&tdir.join("checks"))?;
    tx.create_dir_all(&tdir.join("notes"))?;
    if matches!(mode, VerificationMode::Hybrid | VerificationMode::Formal) {
        tx.create_dir_all(&tdir.join("formal"))?;
    }
    let tools = match mode {
        VerificationMode::Informal => vec!["python".into()],
        VerificationMode::Hybrid => vec!["python".into(), "lean4".into()],
        VerificationMode::Formal => vec!["lean4".into()],
    };
    let tc = ThreadConfig {
        title: title.to_string(),
        question: question.to_string(),
        mode,
        status: ThreadStatus::Active,
        exports: Vec::new(),
        imports: Vec::new(),
        tools,
        runners: std::collections::BTreeMap::new(),
        pdf_compiler: None,
        extra: std::collections::BTreeMap::new(),
    };
    tx.write_new(
        &tdir.join("thread.toml"),
        toml::to_string_pretty(&tc)?.as_bytes(),
    )?;
    tx.write_new(
        &tdir.join("conventions.toml"),
        b"# Thread-scoped notation and conventions. Duplicate symbol keys fail parsing.\n\n",
    )?;
    tx.write_new(
        &tdir.join("notes/scratch.md"),
        format!("# {title} - Scratch Notes\n\n").as_bytes(),
    )?;
    Ok(())
}

pub struct ExtractThreadOptions<'a> {
    pub src_thread: &'a str,
    pub card_inputs: &'a [String],
    pub new_slug: &'a str,
    pub title: Option<&'a str>,
    pub question: Option<&'a str>,
    pub mode: Option<VerificationMode>,
    pub with_upstream: bool,
    pub settle: bool,
    pub allow_unrefereed: bool,
    pub dry_run: bool,
}

/// Extract a subset of cards (and optionally their in-thread prerequisites) into a brand-new thread,
/// optionally marking the requested cards as `exports` and settling the new foundation thread.
pub fn extract_thread(root: &Path, opts: ExtractThreadOptions<'_>) -> Result<MoveCardsOutcome> {
    let _locks = (!opts.dry_run)
        .then(|| {
            acquire_domain_locks(
                root,
                &[
                    LockDomain::Cards,
                    LockDomain::Evidence,
                    LockDomain::Conventions,
                    LockDomain::Manuscript,
                    LockDomain::LibraryIndex,
                ],
            )
        })
        .transpose()?;
    let ws = Workspace::load(root)?;
    if ws.threads.contains_key(opts.new_slug) {
        bail!(
            "thread `{}` already exists (use `autocrank card move` to move into an existing thread)",
            opts.new_slug
        );
    }
    let src_td = ws
        .threads
        .get(opts.src_thread)
        .ok_or_else(|| anyhow!("unknown source thread `{}`", opts.src_thread))?;

    let plan = plan_move_cards(
        &ws,
        opts.src_thread,
        opts.card_inputs,
        opts.new_slug,
        opts.with_upstream,
        true,
    )?;

    let eval_before = evaluate_workspace(&ws);
    let resolved_mode = opts.mode.unwrap_or(src_td.config.mode);

    // Validate settle-eligibility under `resolved_mode` BEFORE creating or mutating anything on disk.
    if opts.settle {
        let te = &eval_before.threads[opts.src_thread];
        let (blockers, unrefereed, _) =
            check_settle_eligibility(src_td, te, Some(&plan.cards), resolved_mode);
        if !blockers.is_empty() {
            bail!(
                "cannot extract with `--settle`: extracted card(s) have open blockers:\n  - {}",
                blockers.join("\n  - ")
            );
        }
        if !unrefereed.is_empty() && !opts.allow_unrefereed {
            bail!(
                "cannot extract with `--settle`: {} unrefereed claim(s) (pass `--allow-unrefereed` to settle anyway):\n  - {}",
                unrefereed.len(),
                unrefereed.join("\n  - ")
            );
        }
    }

    if opts.dry_run {
        return Ok(MoveCardsOutcome {
            plan,
            restamped_legacy_cards: 0,
            newly_stale_cards: Vec::new(),
        });
    }

    let resolved_title = opts
        .title
        .map(str::to_string)
        .unwrap_or_else(|| format!("Extracted from {}", opts.src_thread));
    let resolved_question = opts.question.unwrap_or("Extracted foundation sub-thread.");
    let mut tx = FsTransaction::new(root);
    create_thread_scaffold_in_tx(
        root,
        opts.new_slug,
        &resolved_title,
        resolved_question,
        resolved_mode,
        &mut tx,
    )?;

    let (outcome, mut ws_after, eval_after) =
        execute_move_cards_in_tx(&ws, &eval_before, plan, &mut tx)?;

    // Mark the explicitly requested non-dead-end cards as initial `exports` of the extracted thread.
    let mut cfg = ws_after.threads[opts.new_slug].config.clone();
    let mut exp_set: BTreeSet<String> = cfg.exports.iter().cloned().collect();
    for raw in opts.card_inputs {
        let (_, cid) = parse_card_ref(opts.src_thread, raw);
        if ws_after
            .card(opts.new_slug, cid)
            .is_some_and(|d| d.frontmatter.kind != CardKind::DeadEnd)
        {
            exp_set.insert(cid.to_string());
        }
    }
    cfg.exports = exp_set.into_iter().collect();

    if opts.settle {
        stage_extracted_thread_settle_in_tx(
            root,
            &ws_after,
            &eval_after,
            opts.new_slug,
            resolved_mode,
            opts.allow_unrefereed,
            &mut tx,
        )?;
        cfg.status = ThreadStatus::Settled;
    }

    write_thread_config_in_tx(root, opts.new_slug, &cfg, &mut tx)?;
    if let Some(td_mut) = ws_after.threads.get_mut(opts.new_slug) {
        td_mut.config = cfg;
    }

    tx.commit();
    Ok(outcome)
}

fn stage_extracted_thread_settle_in_tx(
    root: &Path,
    ws_after: &Workspace,
    eval_after: &WorkspaceEvaluation,
    new_slug: &str,
    resolved_mode: VerificationMode,
    allow_unrefereed: bool,
    tx: &mut FsTransaction,
) -> Result<()> {
    let td = ws_after
        .threads
        .get(new_slug)
        .ok_or_else(|| anyhow!("unknown extracted thread `{new_slug}`"))?;
    let te = &eval_after.threads[new_slug];
    let (blockers, unrefereed, lock_targets) =
        check_settle_eligibility(td, te, None, resolved_mode);
    if !blockers.is_empty() {
        bail!(
            "cannot settle extracted thread `{new_slug}` with open blockers:\n  - {}",
            blockers.join("\n  - ")
        );
    }
    if !unrefereed.is_empty() && !allow_unrefereed {
        bail!(
            "cannot settle extracted thread `{new_slug}` with {} unrefereed/pending claim(s) (pass `--allow-unrefereed` to settle anyway):\n  - {}",
            unrefereed.len(),
            unrefereed.join("\n  - ")
        );
    }
    let to_lock: Vec<&String> = lock_targets
        .iter()
        .filter(|cid| {
            let needs_lean_backfill = td.claims.get(*cid).is_some_and(|doc| {
                doc.frontmatter
                    .checks
                    .iter()
                    .any(|c| c.kind == crate::model::CheckKind::FormalProof)
            }) && td
                .evidence
                .get(*cid)
                .is_none_or(|e| e.locked_lean_signatures.is_empty());
            !te.states[*cid].statement_locked
                || td
                    .evidence
                    .get(*cid)
                    .and_then(|e| e.locked_interface_hash.as_ref())
                    .is_none()
                || needs_lean_backfill
        })
        .collect();
    if to_lock.is_empty() {
        return Ok(());
    }
    let git_clean = git_clean_thread_cards_at_head(root, new_slug);
    let ev_dir = crate::fsutil::verify_anchored_dir_chain(root, &format!(".evidence/{new_slug}"))?;
    for cid in to_lock {
        let Some(doc) = td.claims.get(cid) else {
            continue;
        };
        let mut ev = td.evidence.get(cid).cloned().unwrap_or_default();
        let sha = git_clean
            .as_ref()
            .and_then(|(h, clean)| clean.contains(cid).then(|| h.clone()));
        let iface = te.states[cid].interface_hash.clone();
        let fresh_lean = crate::merkle::fresh_formal_lean_signatures_for(
            ws_after,
            new_slug,
            doc,
            &ev,
            &te.states[cid],
        );
        let (changed, _) = crate::workspace::apply_card_statement_lock_to_evidence(
            &mut ev,
            doc,
            false,
            Some(iface),
            fresh_lean,
            || sha,
        );
        if changed {
            let mut body = serde_json::to_string_pretty(&ev)?;
            body.push('\n');
            tx.overwrite(&ev_dir.join(format!("{cid}.json")), body.as_bytes())?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeThreadOutcome {
    pub move_outcome: Option<MoveCardsOutcome>,
    pub merged_notes: Vec<String>,
    pub updated_thread_imports: Vec<String>,
    pub deleted_src: bool,
}

fn collect_files_recursive(base: &Path, cur: &Path, out: &mut Vec<String>) -> Result<()> {
    if !cur.is_dir() {
        return Ok(());
    }
    for ent in fs::read_dir(cur).with_context(|| format!("read directory {}", cur.display()))? {
        let ent = ent.with_context(|| format!("read entry in {}", cur.display()))?;
        let path = ent.path();
        let meta =
            fs::symlink_metadata(&path).with_context(|| format!("stat {}", path.display()))?;
        if meta.file_type().is_dir() {
            collect_files_recursive(base, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(base) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

/// Fail-closed pre-flight inspection for `merge_thread --delete-src`: verifies that NO
/// uninspected/unmoved files, unparseable cards, nested note assets, non-empty thread-local
/// registries, or non-card evidence files exist under `threads/<src>` or `.evidence/<src>`.
fn check_no_leftovers_for_delete_src(
    ws: &Workspace,
    src_thread: &str,
    dst_thread: &str,
    moved_card_set: &BTreeSet<String>,
    moved_rel_files: &BTreeSet<String>,
    moved_note_rels: &BTreeSet<String>,
    promoted_convs: &BTreeSet<String>,
) -> Result<()> {
    let src_td = &ws.threads[src_thread];
    let mut leftovers: Vec<String> = Vec::new();

    let mut all_thread_files = Vec::new();
    collect_files_recursive(&src_td.dir, &src_td.dir, &mut all_thread_files)?;
    for rel in all_thread_files {
        if rel == "thread.toml" {
            continue;
        }
        if rel == "conventions.toml" {
            let dst_td_opt = ws.threads.get(dst_thread);
            let remaining_convs: Vec<&String> = src_td
                .conventions
                .symbols
                .iter()
                .filter(|(k, src_cv)| {
                    if promoted_convs.contains(*k) {
                        return false;
                    }
                    let already_matches =
                        match dst_td_opt.and_then(|d| d.conventions.symbols.get(*k)) {
                            Some(dst_cv) => dst_cv.hashed_fields_match(src_cv),
                            None => ws
                                .conventions
                                .symbols
                                .get(*k)
                                .is_some_and(|sh_cv| sh_cv.hashed_fields_match(src_cv)),
                        };
                    !already_matches
                })
                .map(|(k, _)| k)
                .collect();
            if !remaining_convs.is_empty() {
                leftovers.push(format!(
                    "threads/{src_thread}/conventions.toml (unpromoted keys: {})",
                    remaining_convs
                        .into_iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            continue;
        }
        if rel == "sources.toml" {
            if !src_td.sources.sources.is_empty() {
                leftovers.push(format!(
                    "threads/{src_thread}/sources.toml ({} thread-local source(s))",
                    src_td.sources.sources.len()
                ));
            }
            continue;
        }
        if rel == "routes.toml" {
            if !src_td.routes.routes.is_empty() {
                leftovers.push(format!(
                    "threads/{src_thread}/routes.toml ({} legacy route(s))",
                    src_td.routes.routes.len()
                ));
            }
            continue;
        }
        if let Some(card_file) = rel.strip_prefix("cards/")
            && let Some(stem) = card_file.strip_suffix(".md")
            && !stem.contains('/')
            && moved_card_set.contains(stem)
        {
            continue;
        }
        if moved_rel_files.contains(&rel) || moved_note_rels.contains(&rel) {
            continue;
        }
        leftovers.push(format!("threads/{src_thread}/{rel}"));
    }

    let src_ev_dir = ws.root.join(".evidence").join(src_thread);
    if src_ev_dir.is_dir() {
        let mut all_ev_files = Vec::new();
        collect_files_recursive(&src_ev_dir, &src_ev_dir, &mut all_ev_files)?;
        for rel in all_ev_files {
            if let Some(stem) = rel.strip_suffix(".json")
                && !stem.contains('/')
                && moved_card_set.contains(stem)
            {
                continue;
            }
            leftovers.push(format!(".evidence/{src_thread}/{rel}"));
        }
    }

    if !leftovers.is_empty() {
        leftovers.sort();
        bail!(
            "refused `thread merge --delete-src`: unmoved or unreferenced file(s) remain:\n  - {}",
            leftovers.join("\n  - ")
        );
    }
    Ok(())
}

fn collect_note_subdir_moves(
    src_dir: &Path,
    dst_dir: &Path,
    dst_thread: &str,
    moved_rel_files: &BTreeSet<String>,
    moved_note_rels: &mut BTreeSet<String>,
    note_moves: &mut Vec<(PathBuf, PathBuf, String)>,
) -> Result<()> {
    let src_notes = src_dir.join("notes");
    for sub in ["figures", "scripts"] {
        let sub_dir = src_notes.join(sub);
        if !sub_dir.is_dir() {
            continue;
        }
        let mut rels = Vec::new();
        collect_files_recursive(&src_notes, &sub_dir, &mut rels)?;
        rels.sort();
        for sub_rel in rels {
            let rel = format!("notes/{sub_rel}");
            if moved_rel_files.contains(&rel) || moved_note_rels.contains(&rel) {
                continue;
            }
            let from = src_notes.join(&sub_rel);
            let to = dst_dir.join("notes").join(&sub_rel);
            if to.exists() {
                bail!(
                    "note asset collision: `threads/{dst_thread}/notes/{sub_rel}` already exists"
                );
            }
            moved_note_rels.insert(rel);
            note_moves.push((from, to, sub_rel));
        }
    }
    Ok(())
}

/// Merge all cards, exports, imports, and notes from `src_thread` into `dst_thread`.
pub fn merge_thread(
    root: &Path,
    src_thread: &str,
    dst_thread: &str,
    delete_src: bool,
    dry_run: bool,
) -> Result<MergeThreadOutcome> {
    let _locks = (!dry_run)
        .then(|| {
            acquire_domain_locks(
                root,
                &[
                    LockDomain::Cards,
                    LockDomain::Evidence,
                    LockDomain::Conventions,
                    LockDomain::Manuscript,
                    LockDomain::LibraryIndex,
                ],
            )
        })
        .transpose()?;
    let ws = Workspace::load(root)?;
    let src_td = ws
        .threads
        .get(src_thread)
        .ok_or_else(|| anyhow!("unknown source thread `{src_thread}`"))?;
    let dst_td = ws
        .threads
        .get(dst_thread)
        .ok_or_else(|| anyhow!("unknown destination thread `{dst_thread}`"))?;
    if src_thread == dst_thread {
        bail!("source and destination thread are identical (`{src_thread}`)");
    }
    if src_td.config.status == ThreadStatus::Settled {
        bail!("source thread `{src_thread}` is settled; reopen it before merging");
    }
    if dst_td.config.status == ThreadStatus::Settled {
        bail!("destination thread `{dst_thread}` is settled; reopen it before merging into it");
    }

    let all_cards: Vec<String> = src_td.claims.keys().cloned().collect();
    let plan_opt = if all_cards.is_empty() {
        None
    } else {
        Some(plan_move_cards(
            &ws, src_thread, &all_cards, dst_thread, false, false,
        )?)
    };

    let moved_card_set: BTreeSet<String> = all_cards.into_iter().collect();
    let moved_rel_files: BTreeSet<String> = plan_opt
        .as_ref()
        .map(|p| p.moved_files.iter().cloned().collect())
        .unwrap_or_default();
    let promoted_convs: BTreeSet<String> = plan_opt
        .as_ref()
        .map(|p| p.promoted_conventions.iter().cloned().collect())
        .unwrap_or_default();

    let mut note_moves: Vec<(PathBuf, PathBuf, String)> = Vec::new();
    let mut moved_note_rels: BTreeSet<String> = BTreeSet::new();
    for note in &src_td.notes {
        let rel = format!("notes/{}", note.slug);
        if moved_rel_files.contains(&rel) {
            continue;
        }
        let from = src_td.dir.join("notes").join(&note.slug);
        if !from.is_file() {
            continue;
        }
        let target_name = if dst_td.dir.join("notes").join(&note.slug).exists() {
            let stem = Path::new(&note.slug)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&note.slug);
            let ext = Path::new(&note.slug)
                .extension()
                .and_then(|s| s.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            format!("{stem}-from-{src_thread}{ext}")
        } else {
            note.slug.clone()
        };
        let to = dst_td.dir.join("notes").join(&target_name);
        if to.exists() {
            bail!("note collision: `threads/{dst_thread}/notes/{target_name}` already exists");
        }
        moved_note_rels.insert(rel);
        note_moves.push((from, to, target_name));
    }

    collect_note_subdir_moves(
        &src_td.dir,
        &dst_td.dir,
        dst_thread,
        &moved_rel_files,
        &mut moved_note_rels,
        &mut note_moves,
    )?;

    if delete_src {
        check_no_leftovers_for_delete_src(
            &ws,
            src_thread,
            dst_thread,
            &moved_card_set,
            &moved_rel_files,
            &moved_note_rels,
            &promoted_convs,
        )?;
    }

    let mut updated_thread_imports: Vec<String> = Vec::new();
    for (ts, td) in &ws.threads {
        if ts != src_thread && td.config.imports.iter().any(|imp| imp == src_thread) {
            updated_thread_imports.push(ts.clone());
        }
    }

    if dry_run {
        return Ok(MergeThreadOutcome {
            move_outcome: plan_opt.map(|plan| MoveCardsOutcome {
                plan,
                restamped_legacy_cards: 0,
                newly_stale_cards: Vec::new(),
            }),
            merged_notes: note_moves.into_iter().map(|(_, _, n)| n).collect(),
            updated_thread_imports,
            deleted_src: delete_src,
        });
    }

    let mut tx = FsTransaction::new(root);
    let (move_outcome, ws_post_opt) = match plan_opt {
        Some(plan) => {
            let eval_before = evaluate_workspace(&ws);
            let (out, ws_after, _) = execute_move_cards_in_tx(&ws, &eval_before, plan, &mut tx)?;
            (Some(out), Some(ws_after))
        }
        None => (None, None),
    };
    let ws_ref = ws_post_opt.as_ref().unwrap_or(&ws);

    let mut merged_notes = Vec::new();
    for (from, to, name) in note_moves {
        tx.rename(&from, &to)?;
        merged_notes.push(name);
    }

    // Merge imports & rewrite other threads' imports pointing to `src_thread`.
    let src_imports = ws_ref.threads[src_thread].config.imports.clone();
    let mut dst_cfg = ws_ref.threads[dst_thread].config.clone();
    let mut dst_imp: BTreeSet<String> = dst_cfg.imports.iter().cloned().collect();
    for imp in src_imports {
        if imp != dst_thread && imp != src_thread {
            dst_imp.insert(imp);
        }
    }
    dst_imp.remove(src_thread);
    dst_cfg.imports = dst_imp.into_iter().collect();
    write_thread_config_in_tx(root, dst_thread, &dst_cfg, &mut tx)?;

    for ts in &updated_thread_imports {
        if ts == dst_thread {
            continue;
        }
        let mut cfg = ws_ref.threads[ts].config.clone();
        let mut imps: BTreeSet<String> = cfg.imports.iter().cloned().collect();
        imps.remove(src_thread);
        imps.insert(dst_thread.to_string());
        cfg.imports = imps.into_iter().collect();
        write_thread_config_in_tx(root, ts, &cfg, &mut tx)?;
    }

    let mut deleted_src = false;
    if delete_src {
        let src_dir = root.join("threads").join(src_thread);
        if src_dir.is_dir() {
            tx.remove_dir_staged(&src_dir)?;
        }
        let src_ev = root.join(".evidence").join(src_thread);
        if src_ev.is_dir() {
            tx.remove_dir_staged(&src_ev)?;
        }
        deleted_src = true;
    }

    tx.commit();
    Ok(MergeThreadOutcome {
        move_outcome,
        merged_notes,
        updated_thread_imports,
        deleted_src,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, VerificationMode};
    use crate::workspace::{create_card, create_thread_with_imports, init_workspace};
    use crate::workspace_ops::lock_card_statement;

    #[test]
    fn merge_thread_refuses_settled_source_or_destination() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "m-guard", "t1", VerificationMode::Informal).unwrap();
        create_thread_with_imports(
            root,
            "t2",
            "Thread 2",
            "Q2",
            VerificationMode::Informal,
            Vec::new(),
        )
        .unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        settle_thread(root, "t1", true).unwrap();

        let err_src = merge_thread(root, "t1", "t2", false, false).unwrap_err();
        assert!(
            err_src
                .to_string()
                .contains("source thread `t1` is settled")
        );
        let err_dst = merge_thread(root, "t2", "t1", false, false).unwrap_err();
        assert!(
            err_dst
                .to_string()
                .contains("destination thread `t1` is settled")
        );
    }

    #[test]
    fn set_thread_parked_and_settle_thread_enforce_status_and_formal_gates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "st-guard", "t1", VerificationMode::Formal).unwrap();
        create_card(root, "t1", "c1", "Formal Claim", CardKind::Claim).unwrap();

        // Formal thread without a formal_proof check cannot settle even with allow_unrefereed.
        let formal_err = settle_thread(root, "t1", true).unwrap_err();
        assert!(
            formal_err.to_string().contains("formal_proof")
                || formal_err.to_string().contains("formal"),
            "unexpected error: {formal_err:#}"
        );

        // Parking blocks direct settle; unparking then settling blocks direct park.
        create_thread_with_imports(
            root,
            "t2",
            "Informal",
            "Q",
            VerificationMode::Informal,
            Vec::new(),
        )
        .unwrap();
        set_thread_parked(root, "t2", true).unwrap();
        let parked_settle_err = settle_thread(root, "t2", true).unwrap_err();
        assert!(parked_settle_err.to_string().contains("parked"));

        set_thread_parked(root, "t2", false).unwrap();
        settle_thread(root, "t2", true).unwrap();
        let park_settled_err = set_thread_parked(root, "t2", true).unwrap_err();
        assert!(park_settled_err.to_string().contains("settled"));
    }

    #[test]
    fn extract_thread_preserves_locked_statement_hash_on_moved_card() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "ext-lock", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Locked Claim", CardKind::Claim).unwrap();
        let ws = Workspace::load(root).unwrap();
        lock_card_statement(&ws, "t1", "c1", false).unwrap();
        let ws_before = Workspace::load(root).unwrap();
        let orig_lock = ws_before.threads["t1"].evidence["c1"]
            .locked_statement_hash
            .clone()
            .expect("locked hash before extract");

        extract_thread(
            root,
            ExtractThreadOptions {
                src_thread: "t1",
                card_inputs: &["c1".into()],
                new_slug: "t2",
                title: Some("Extracted"),
                question: None,
                mode: None,
                with_upstream: false,
                settle: false,
                allow_unrefereed: false,
                dry_run: false,
            },
        )
        .unwrap();

        let ws_after = Workspace::load(root).unwrap();
        assert_eq!(
            ws_after.threads["t2"].evidence["c1"].locked_statement_hash,
            Some(orig_lock),
            "extract_thread must preserve pre-existing locked_statement_hash"
        );
    }

    #[test]
    fn promote_convention_moves_thread_symbol_to_shared_conventions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "conv-prom", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.eps]\nsymbol = \"\\\\varepsilon\"\ndefinition = \"Spectral gap parameter.\"\n",
        )
        .unwrap();

        promote_convention(root, "t1", "eps").unwrap();

        let ws = Workspace::load(root).unwrap();
        assert!(ws.conventions.symbols.contains_key("eps"));
        assert!(!ws.threads["t1"].conventions.symbols.contains_key("eps"));
    }
}
