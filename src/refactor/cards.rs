use super::refactor_rewrite::{
    WikilinkRewriteCtx, normalize_card_ref_for_move, rewrite_card_notes_section, rewrite_ref_list,
    rewrite_unhashed_wikilinks,
};
use crate::library::parse_source_ref;
use crate::manuscript::{PaperItem, list_manuscripts, load_paper_manifest};
use crate::merkle::{
    WorkspaceEvaluation, evaluate_workspace, parse_card_ref, restamp_legacy_receipts,
};
use crate::model::{CheckKind, ThreadStatus};
use crate::proof_file::{proof_file_path_str, resolve_proof_file};
use crate::workspace::{
    ThreadData, Workspace, is_valid_slug, safe_join, serialize_toml_frontmatter, split_frontmatter,
};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Preview/summary of a cross-thread card relocation produced by `plan_move_cards`.
#[derive(Debug, Clone, Serialize)]
pub struct MoveCardsPlan {
    pub src_thread: String,
    pub dst_thread: String,
    pub dst_will_be_created: bool,
    pub cards: Vec<String>,
    pub promoted_conventions: Vec<String>,
    pub moved_files: Vec<String>,
    pub rewired_cards: Vec<String>,
    pub updated_notes: Vec<String>,
    pub updated_manuscripts: Vec<String>,
    pub moved_evidence: Vec<String>,
    pub warnings: Vec<String>,
    /// Internal exact rewrite targets so `execute_move_cards` only reads/writes affected files.
    #[serde(skip)]
    pub(super) affected_remaining_cards: BTreeSet<(String, String)>,
    #[serde(skip)]
    pub(super) affected_thread_notes: BTreeSet<(String, String)>,
}

/// Result returned after executing a card move, thread extract, or thread merge.
#[derive(Debug, Clone, Serialize)]
pub struct MoveCardsOutcome {
    pub plan: MoveCardsPlan,
    pub restamped_legacy_cards: usize,
    pub newly_stale_cards: Vec<String>,
}

/// Collect thread-relative file paths owned by a card (`checks`, `proof_file` + `\input` includes,
/// `lean_file`), returning `(relative_path, is_lean)` pairs.
fn collect_card_owned_rel_files(
    thread_dir: &Path,
    doc: &crate::model::ClaimDoc,
) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for ch in &doc.frontmatter.checks {
        let p = ch.path.trim();
        if !p.is_empty() {
            let is_lean = ch.kind == CheckKind::FormalProof
                || Path::new(p)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lean"));
            out.push((p.to_string(), is_lean));
        }
    }
    if let Some(ref pf) = doc.frontmatter.proof_file {
        let p = proof_file_path_str(Some(thread_dir), pf).trim();
        if !p.is_empty() {
            out.push((p.to_string(), false));
        }
        if let Ok(resolved) = resolve_proof_file(thread_dir, pf) {
            let can_dir = thread_dir.canonicalize().ok();
            for inc in resolved.included_paths {
                let rel_opt = inc
                    .strip_prefix(thread_dir)
                    .ok()
                    .or_else(|| can_dir.as_deref().and_then(|cd| inc.strip_prefix(cd).ok()));
                if let Some(rel) = rel_opt.and_then(|r| r.to_str()) {
                    out.push((rel.replace('\\', "/"), false));
                }
            }
        }
    }
    if let Some(ref lf) = doc.frontmatter.lean_file {
        let p = lf.trim();
        if !p.is_empty() {
            out.push((p.to_string(), true));
        }
    }
    if let Some(ref pdf) = doc.frontmatter.pdf_file {
        let p = pdf.trim();
        if !p.is_empty() {
            out.push((p.to_string(), false));
        }
    }
    out
}

fn rel_path_has_symlink_component(base: &Path, rel: &str) -> bool {
    let mut cur = base.to_path_buf();
    for comp in Path::new(rel).components() {
        if let std::path::Component::Normal(part) = comp {
            cur.push(part);
            if fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                return true;
            }
        }
    }
    false
}

fn canonical_rel_in_thread(thread_dir: &Path, rel: &str) -> Result<(PathBuf, Option<String>)> {
    let joined = safe_join(thread_dir, rel)?;
    if !joined.is_file() {
        return Ok((joined, None));
    }
    let can = joined.canonicalize()?;
    let can_dir = thread_dir.canonicalize()?;
    let norm_rel = can
        .strip_prefix(&can_dir)
        .ok()
        .and_then(|r| r.to_str())
        .map(|s| s.replace('\\', "/"));
    Ok((can, norm_rel))
}

fn expand_in_thread_upstream(
    ws: &Workspace,
    src_thread: &str,
    seeds: &[String],
) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = seeds.iter().cloned().collect();
    let mut q: VecDeque<String> = seeds.iter().cloned().collect();
    let Some(td) = ws.threads.get(src_thread) else {
        return out;
    };
    while let Some(cur) = q.pop_front() {
        let Some(doc) = td.claims.get(&cur) else {
            continue;
        };
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(src_thread, raw_dep);
            if dt == src_thread && td.claims.contains_key(dc) && out.insert(dc.to_string()) {
                q.push_back(dc.to_string());
            }
        }
    }
    out
}

fn check_moved_files(
    src_td: &ThreadData,
    dst_td: Option<&ThreadData>,
    src_thread: &str,
    dst_thread: &str,
    moved_set: &BTreeSet<String>,
    warnings: &mut Vec<String>,
) -> Result<Vec<String>> {
    let mut moved_canonical: BTreeMap<PathBuf, (String, bool)> = BTreeMap::new();
    let mut remaining_canonical: BTreeSet<PathBuf> = BTreeSet::new();

    for (cid, doc) in &src_td.claims {
        let files = collect_card_owned_rel_files(&src_td.dir, doc);
        let is_moved = moved_set.contains(cid);
        for (rel, is_lean) in files {
            let (can, norm_rel) = canonical_rel_in_thread(&src_td.dir, &rel)?;
            let Some(norm_rel) = norm_rel else {
                if is_moved {
                    warnings.push(format!(
                        "referenced file `threads/{src_thread}/{rel}` does not exist on disk (skipping file move)"
                    ));
                }
                continue;
            };
            // Refuse moving symlinks that alias another path inside the thread (walk raw
            // components before `safe_join` canonicalizes symlink hops).
            if is_moved && rel_path_has_symlink_component(&src_td.dir, &rel) {
                bail!(
                    "cannot relocate symlinked file `threads/{src_thread}/{rel}`; replace with a regular file before moving"
                );
            }
            if is_moved {
                moved_canonical
                    .entry(can)
                    .and_modify(|(_, l)| *l |= is_lean)
                    .or_insert((norm_rel, is_lean));
            } else {
                remaining_canonical.insert(can);
            }
        }
    }

    let mut moved_files: Vec<String> = Vec::new();
    for (can, (norm_rel, is_lean)) in moved_canonical {
        if remaining_canonical.contains(&can) {
            bail!(
                "cannot move card(s): `threads/{src_thread}/{norm_rel}` is also referenced by remaining card(s) in `{src_thread}` (split the file or move those cards together)"
            );
        }
        if let Some(dtd) = dst_td {
            let dst_full = safe_join(&dtd.dir, &norm_rel)?;
            if dst_full.exists() {
                bail!(
                    "file collision: `threads/{dst_thread}/{norm_rel}` already exists in destination thread"
                );
            }
        }
        if is_lean
            && let Ok(raw_lean) = fs::read_to_string(&can)
            && raw_lean.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with("import ")
                    && !t.starts_with("import Mathlib")
                    && !t.starts_with("import Std")
                    && !t.starts_with("import Init")
            })
        {
            warnings.push(format!(
                "Lean file `threads/{src_thread}/{norm_rel}` contains non-stdlib `import` lines; verify module paths after moving to `{dst_thread}`"
            ));
        }
        moved_files.push(norm_rel);
    }
    moved_files.sort();
    moved_files.dedup();
    Ok(moved_files)
}

fn plan_conventions_and_sources(
    ws: &Workspace,
    src_td: &ThreadData,
    dst_td: Option<&ThreadData>,
    src_thread: &str,
    dst_thread: &str,
    moved_set: &BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut needed_convs: BTreeSet<String> = BTreeSet::new();
    for cid in moved_set {
        let doc = &src_td.claims[cid];
        for ck in &doc.frontmatter.conventions {
            needed_convs.insert(ck.clone());
        }
        for raw_src in &doc.frontmatter.sources {
            let (sid, _) = parse_source_ref(raw_src);
            if src_td.sources.sources.contains_key(sid) {
                bail!(
                    "card `{src_thread}/{cid}` cites legacy thread-local source `{sid}` in `threads/{src_thread}/sources.toml`; register it in `library/` before moving across threads"
                );
            }
        }
    }
    let src_eff: BTreeMap<String, &crate::model::Convention> = ws
        .effective_conventions(src_thread)
        .into_iter()
        .map(|(k, (cv, _, _))| (k, cv))
        .collect();
    let seed_convs: Vec<String> = needed_convs.iter().cloned().collect();
    needed_convs.extend(crate::conventions::resolve_expanded_transitive_keys(
        &seed_convs,
        &src_eff,
        false,
    ));

    let mut promoted_convs: Vec<String> = Vec::new();
    for ck in needed_convs {
        if let Some(src_cv) = src_td.conventions.symbols.get(&ck) {
            if let Some(dtd) = dst_td
                && let Some(dst_cv) = dtd.conventions.symbols.get(&ck)
            {
                if src_cv.hashed_fields_match(dst_cv) {
                    continue;
                }
                bail!(
                    "convention conflict for `{ck}` between `{src_thread}` and `{dst_thread}`; align definitions before moving"
                );
            }
            if let Some(root_cv) = ws.conventions.symbols.get(&ck) {
                if src_cv.hashed_fields_match(root_cv) {
                    continue;
                }
                bail!(
                    "convention `{ck}` in `{src_thread}` overrides workspace-root `conventions.toml` with a different definition; reconcile before moving"
                );
            }
            promoted_convs.push(ck);
        } else if let Some(root_cv) = ws.conventions.symbols.get(&ck)
            && let Some(dtd) = dst_td
            && let Some(dst_cv) = dtd.conventions.symbols.get(&ck)
            && !root_cv.hashed_fields_match(dst_cv)
        {
            // Destination thread shadows workspace-root convention with a different definition!
            bail!(
                "destination thread `{dst_thread}` overrides shared convention `{ck}` with a different definition than workspace-root `conventions.toml`; reconcile before moving"
            );
        }
    }
    Ok(promoted_convs)
}

/// Compute a validated, fail-closed relocation plan for moving `card_inputs` from `src_thread`
/// into `dst_thread`. When `allow_missing_dst` is true, `dst_thread` may not yet exist on disk
/// (used by `extract_thread`).
pub fn plan_move_cards(
    ws: &Workspace,
    src_thread: &str,
    card_inputs: &[String],
    dst_thread: &str,
    with_upstream: bool,
    allow_missing_dst: bool,
) -> Result<MoveCardsPlan> {
    if !is_valid_slug(src_thread) || !is_valid_slug(dst_thread) {
        bail!("invalid thread slug (`{src_thread}` -> `{dst_thread}`)");
    }
    if src_thread == dst_thread {
        bail!("source and destination thread are identical (`{src_thread}`)");
    }
    let src_td = ws
        .threads
        .get(src_thread)
        .ok_or_else(|| anyhow!("unknown source thread `{src_thread}`"))?;
    if src_td.config.status == ThreadStatus::Settled {
        bail!(
            "source thread `{src_thread}` is settled; run `autocrank thread reopen {src_thread}` before moving cards out"
        );
    }
    let dst_td = ws.threads.get(dst_thread);
    if dst_td.is_none() && !allow_missing_dst {
        bail!("unknown destination thread `{dst_thread}`");
    }
    if let Some(dtd) = dst_td
        && dtd.config.status == ThreadStatus::Settled
    {
        bail!(
            "destination thread `{dst_thread}` is settled; run `autocrank thread reopen {dst_thread}` before moving cards into it"
        );
    }
    if card_inputs.is_empty() {
        bail!("specify at least one card to move");
    }

    let mut seed_cards: Vec<String> = Vec::new();
    for raw in card_inputs {
        let (t_part, c_part) = parse_card_ref(src_thread, raw);
        if t_part != src_thread {
            bail!("card `{raw}` belongs to thread `{t_part}`, not source thread `{src_thread}`");
        }
        if !src_td.claims.contains_key(c_part) {
            bail!("unknown card `{src_thread}/{c_part}`");
        }
        if !seed_cards.iter().any(|s| s == c_part) {
            seed_cards.push(c_part.to_string());
        }
    }

    let moved_set: BTreeSet<String> = if with_upstream {
        expand_in_thread_upstream(ws, src_thread, &seed_cards)
    } else {
        seed_cards.into_iter().collect()
    };
    let remaining_src_cards: BTreeSet<String> = src_td
        .claims
        .keys()
        .filter(|cid| !moved_set.contains(*cid))
        .cloned()
        .collect();

    // 1. Check destination card slug & orphaned `.evidence/` collisions.
    for cid in &moved_set {
        if let Some(dtd) = dst_td
            && dtd.claims.contains_key(cid)
        {
            bail!("slug collision: destination thread `{dst_thread}` already has card `{cid}`");
        }
        let dst_ev = ws
            .root
            .join(".evidence")
            .join(dst_thread)
            .join(format!("{cid}.json"));
        if dst_ev.exists() {
            bail!(
                "orphaned receipt collision: `.evidence/{dst_thread}/{cid}.json` already exists (remove or inspect it before moving `{cid}` into `{dst_thread}`)"
            );
        }
        if src_td.invalid_evidence.contains_key(cid) {
            bail!(
                "cannot move `{src_thread}/{cid}`: `.evidence/{src_thread}/{cid}.json` is corrupt"
            );
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    let moved_files = check_moved_files(
        src_td,
        dst_td,
        src_thread,
        dst_thread,
        &moved_set,
        &mut warnings,
    )?;
    let promoted_convs =
        plan_conventions_and_sources(ws, src_td, dst_td, src_thread, dst_thread, &moved_set)?;

    // 2. Identify exact rewired cards, moved evidence, and unhashed notes updates across workspace.
    let mut rewired_cards: Vec<String> = Vec::new();
    let mut updated_notes: Vec<String> = Vec::new();
    let mut moved_evidence: Vec<String> = Vec::new();
    let mut affected_remaining_cards: BTreeSet<(String, String)> = BTreeSet::new();
    let mut affected_thread_notes: BTreeSet<(String, String)> = BTreeSet::new();

    for cid in &moved_set {
        if ws
            .root
            .join(".evidence")
            .join(src_thread)
            .join(format!("{cid}.json"))
            .is_file()
        {
            moved_evidence.push(cid.clone());
        }
    }

    for (t_slug, td) in &ws.threads {
        for (cid, doc) in &td.claims {
            let is_moved = t_slug == src_thread && moved_set.contains(cid);
            let post_t = if is_moved {
                dst_thread
            } else {
                t_slug.as_str()
            };
            let (_, deps_ch) = rewrite_ref_list(
                &doc.frontmatter.deps,
                t_slug,
                post_t,
                src_thread,
                dst_thread,
                &moved_set,
            );
            let (_, tgts_ch) = rewrite_ref_list(
                &doc.frontmatter.targets,
                t_slug,
                post_t,
                src_thread,
                dst_thread,
                &moved_set,
            );
            let wctx = WikilinkRewriteCtx {
                owner_pre_thread: t_slug,
                owner_post_thread: post_t,
                src_thread,
                dst_thread,
                moved_cards: &moved_set,
                remaining_src_cards: &remaining_src_cards,
            };
            let sup_ch = doc.frontmatter.superseded_by.as_deref().is_some_and(|raw| {
                !raw.trim().is_empty()
                    && normalize_card_ref_for_move(
                        raw, t_slug, post_t, src_thread, dst_thread, &moved_set,
                    ) != raw
            });
            let notes_ch = rewrite_card_notes_section(&doc.body, &wctx).is_some();
            if deps_ch || tgts_ch || sup_ch {
                rewired_cards.push(format!("{post_t}/{cid}"));
            }
            if notes_ch {
                updated_notes.push(format!("threads/{post_t}/cards/{cid}.md (## Notes)"));
            }
            if !is_moved && (deps_ch || tgts_ch || sup_ch || notes_ch) {
                affected_remaining_cards.insert((t_slug.clone(), cid.clone()));
            }
        }
        for note in &td.notes {
            if note.is_manuscript()
                || !Path::new(&note.slug)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            {
                continue;
            }
            let wctx = WikilinkRewriteCtx {
                owner_pre_thread: t_slug,
                owner_post_thread: t_slug,
                src_thread,
                dst_thread,
                moved_cards: &moved_set,
                remaining_src_cards: &remaining_src_cards,
            };
            if rewrite_unhashed_wikilinks(&note.raw_text, &wctx).is_some() {
                updated_notes.push(format!("threads/{t_slug}/notes/{}", note.slug));
                affected_thread_notes.insert((t_slug.clone(), note.slug.clone()));
            }
        }
    }

    // 3. Identify affected workspace manuscripts (fail closed on corrupt `paper.toml`).
    let mut updated_manuscripts: Vec<String> = Vec::new();
    for ms in list_manuscripts(&ws.root)? {
        let manifest = load_paper_manifest(&ws.root, &ms.slug)
            .with_context(|| format!("read manuscript `{}` while planning card move", ms.slug))?;
        let hits = manifest.sections.iter().any(|sec| {
            sec.items
                .iter()
                .chain(sec.subsections.iter().flat_map(|sub| sub.items.iter()))
                .any(|it| match it {
                    PaperItem::Card { card, backing, .. } => {
                        let (ct, cc) = parse_card_ref("", card);
                        (ct == src_thread && moved_set.contains(cc))
                            || backing.iter().any(|b| {
                                let (bt, bc) = parse_card_ref("", b);
                                bt == src_thread && moved_set.contains(bc)
                            })
                    }
                    PaperItem::Prose { .. } => false,
                })
        });
        if hits {
            updated_manuscripts.push(ms.slug);
        }
    }

    Ok(MoveCardsPlan {
        src_thread: src_thread.to_string(),
        dst_thread: dst_thread.to_string(),
        dst_will_be_created: dst_td.is_none(),
        cards: moved_set.into_iter().collect(),
        promoted_conventions: promoted_convs,
        moved_files,
        rewired_cards,
        updated_notes,
        updated_manuscripts,
        moved_evidence,
        warnings,
        affected_remaining_cards,
        affected_thread_notes,
    })
}

fn rewrite_card_file_for_move_in_tx(
    src_path: &Path,
    dst_path: &Path,
    owner_pre_thread: &str,
    owner_post_thread: &str,
    wctx: &WikilinkRewriteCtx<'_>,
    always_write: bool,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<()> {
    let raw = fs::read_to_string(src_path)?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    let (new_deps, deps_ch) = rewrite_ref_list(
        &fm.deps,
        owner_pre_thread,
        owner_post_thread,
        wctx.src_thread,
        wctx.dst_thread,
        wctx.moved_cards,
    );
    let (new_targets, tgts_ch) = rewrite_ref_list(
        &fm.targets,
        owner_pre_thread,
        owner_post_thread,
        wctx.src_thread,
        wctx.dst_thread,
        wctx.moved_cards,
    );
    let mut sup_ch = false;
    let next_sup = fm.superseded_by.as_deref().map(|raw| {
        if raw.trim().is_empty() {
            return raw.to_string();
        }
        let rewritten = normalize_card_ref_for_move(
            raw,
            owner_pre_thread,
            owner_post_thread,
            wctx.src_thread,
            wctx.dst_thread,
            wctx.moved_cards,
        );
        if rewritten != raw {
            sup_ch = true;
        }
        rewritten
    });
    let new_body_opt = rewrite_card_notes_section(&body, wctx);
    if always_write || deps_ch || tgts_ch || sup_ch || new_body_opt.is_some() {
        fm.deps = new_deps;
        fm.targets = new_targets;
        if sup_ch {
            fm.superseded_by = next_sup;
        }
        let final_body = new_body_opt.as_deref().unwrap_or(&body);
        let serialized = serialize_toml_frontmatter(&fm, final_body)?;
        if src_path == dst_path {
            tx.overwrite(dst_path, serialized.as_bytes())?;
        } else {
            tx.write_new(dst_path, serialized.as_bytes())?;
        }
    }
    Ok(())
}

/// Execute a validated `MoveCardsPlan` inside caller-owned `tx` using an already-loaded pre-move
/// `(ws_before, eval_before)` pair. Caller is responsible for holding the required domain locks
/// and calling `tx.commit()` after any chained operations complete.
pub(super) fn execute_move_cards_in_tx(
    ws_before: &Workspace,
    eval_before: &WorkspaceEvaluation,
    plan: MoveCardsPlan,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<(MoveCardsOutcome, Workspace, WorkspaceEvaluation)> {
    let root = &ws_before.root;
    // Re-stamp any legacy-matched receipts to canonical relocation-invariant hashes first so
    // valid checks/referees stay current across the move.
    let restamped_legacy_cards = restamp_legacy_receipts(ws_before, eval_before, eval_before)?;
    let _ = crate::manuscript::slot_audit::restamp_legacy_slot_receipts(ws_before, eval_before)?;

    let mut pre_canon_hashes: BTreeMap<(String, String), String> = BTreeMap::new();
    let moved_set: BTreeSet<String> = plan.cards.iter().cloned().collect();
    let remaining_src_cards: BTreeSet<String> = ws_before
        .threads
        .get(&plan.src_thread)
        .map(|td| {
            td.claims
                .keys()
                .filter(|cid| !moved_set.contains(*cid))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    for (t_slug, te) in &eval_before.threads {
        for (cid, st) in &te.states {
            let post_t = if t_slug == &plan.src_thread && moved_set.contains(cid) {
                plan.dst_thread.clone()
            } else {
                t_slug.clone()
            };
            pre_canon_hashes.insert((post_t, cid.clone()), st.merkle_hash.clone());
        }
    }

    // 1. Promote required thread-local conventions to workspace root.
    for ck in &plan.promoted_conventions {
        super::thread_ops::promote_convention_in_tx(root, &plan.src_thread, ck, tx)?;
    }

    // 2. Move dedicated check / proof files.
    let src_dir = root.join("threads").join(&plan.src_thread);
    let dst_dir = root.join("threads").join(&plan.dst_thread);
    for rel in &plan.moved_files {
        let from = safe_join(&src_dir, rel)?;
        let to = safe_join(&dst_dir, rel)?;
        tx.rename(&from, &to)
            .with_context(|| format!("move {} -> {}", from.display(), to.display()))?;
    }

    // 3. Rewrite and relocate moved cards + their `.evidence/` receipts.
    tx.create_dir_all(&dst_dir.join("cards"))?;
    for cid in &plan.cards {
        let src_card_path = src_dir.join("cards").join(format!("{cid}.md"));
        let dst_card_path = dst_dir.join("cards").join(format!("{cid}.md"));
        let wctx = WikilinkRewriteCtx {
            owner_pre_thread: &plan.src_thread,
            owner_post_thread: &plan.dst_thread,
            src_thread: &plan.src_thread,
            dst_thread: &plan.dst_thread,
            moved_cards: &moved_set,
            remaining_src_cards: &remaining_src_cards,
        };
        rewrite_card_file_for_move_in_tx(
            &src_card_path,
            &dst_card_path,
            &plan.src_thread,
            &plan.dst_thread,
            &wctx,
            true,
            tx,
        )?;
        tx.remove_file(&src_card_path)?;

        let src_ev = root
            .join(".evidence")
            .join(&plan.src_thread)
            .join(format!("{cid}.json"));
        if src_ev.is_file() {
            let dst_ev_dir = root.join(".evidence").join(&plan.dst_thread);
            let dst_ev = dst_ev_dir.join(format!("{cid}.json"));
            tx.rename(&src_ev, &dst_ev)?;
        }
    }

    // 4. Rewrite ONLY the affected remaining cards and affected thread notes recorded in `plan`.
    for (t_slug, cid) in &plan.affected_remaining_cards {
        let card_path = root
            .join("threads")
            .join(t_slug)
            .join("cards")
            .join(format!("{cid}.md"));
        let wctx = WikilinkRewriteCtx {
            owner_pre_thread: t_slug,
            owner_post_thread: t_slug,
            src_thread: &plan.src_thread,
            dst_thread: &plan.dst_thread,
            moved_cards: &moved_set,
            remaining_src_cards: &remaining_src_cards,
        };
        rewrite_card_file_for_move_in_tx(&card_path, &card_path, t_slug, t_slug, &wctx, false, tx)?;
    }
    for (t_slug, note_slug) in &plan.affected_thread_notes {
        let np = root
            .join("threads")
            .join(t_slug)
            .join("notes")
            .join(note_slug);
        if np.is_file() {
            let raw = fs::read_to_string(&np)?;
            let wctx = WikilinkRewriteCtx {
                owner_pre_thread: t_slug,
                owner_post_thread: t_slug,
                src_thread: &plan.src_thread,
                dst_thread: &plan.dst_thread,
                moved_cards: &moved_set,
                remaining_src_cards: &remaining_src_cards,
            };
            if let Some(new_raw) = rewrite_unhashed_wikilinks(&raw, &wctx) {
                tx.overwrite(&np, new_raw.as_bytes())?;
            }
        }
    }

    // 5. Carry moved `exports` from `src_thread` to `dst_thread` (reading `dst_thread` directly
    // so newly-created threads from `extract_thread` are also handled cleanly without a full reload).
    let mut src_cfg = ws_before.threads[&plan.src_thread].config.clone();
    let mut carried_exports: Vec<String> = Vec::new();
    src_cfg.exports.retain(|cid| {
        if moved_set.contains(cid) {
            carried_exports.push(cid.clone());
            false
        } else {
            true
        }
    });
    if !carried_exports.is_empty() {
        let dst_toml_path = dst_dir.join("thread.toml");
        let mut dst_cfg: crate::model::ThreadConfig =
            toml::from_str(&fs::read_to_string(&dst_toml_path)?)?;
        let mut dst_exp: BTreeSet<String> = dst_cfg.exports.iter().cloned().collect();
        dst_exp.extend(carried_exports);
        dst_cfg.exports = dst_exp.into_iter().collect();
        super::thread_ops::write_thread_config_in_tx(root, &plan.src_thread, &src_cfg, tx)?;
        super::thread_ops::write_thread_config_in_tx(root, &plan.dst_thread, &dst_cfg, tx)?;
    }

    // 6. Rewrite affected workspace manuscripts and library excerpt `superseded_by` refs.
    for ms_slug in &plan.updated_manuscripts {
        super::refactor_rewrite::rewrite_manuscript_card_refs(
            root,
            ms_slug,
            &plan.src_thread,
            &plan.dst_thread,
            &moved_set,
            tx,
        )?;
    }
    for (sid, ex_map) in &ws_before.library.excerpts {
        for (ex_slug, ex_doc) in ex_map {
            if let Some(raw_sup) = ex_doc.frontmatter.superseded_by_card()
                && let Some((st, sc)) = raw_sup.split_once('/')
                && st == plan.src_thread
                && moved_set.contains(sc)
            {
                let ex_path = root
                    .join("library")
                    .join("excerpts")
                    .join(sid)
                    .join(format!("{ex_slug}.md"));
                if ex_path.is_file() {
                    let raw = fs::read_to_string(&ex_path)?;
                    let (mut fm, body) = crate::library::split_excerpt_frontmatter(&raw)?;
                    fm.superseded_by = Some(format!("{}/{sc}", plan.dst_thread));
                    let updated = serialize_toml_frontmatter(&fm, &body)?;
                    tx.overwrite(&ex_path, updated.as_bytes())?;
                }
            }
        }
    }

    // 7. Reload once and verify post-move Merkle hashes against pre-move canonical hashes.
    let ws_after = Workspace::load(root)?;
    let eval_after = evaluate_workspace(&ws_after);
    let mut newly_stale_cards = Vec::new();
    for (t_slug, te) in &eval_after.threads {
        for (cid, st) in &te.states {
            if let Some(prev_h) = pre_canon_hashes.get(&(t_slug.clone(), cid.clone()))
                && prev_h != &st.merkle_hash
            {
                newly_stale_cards.push(format!("{t_slug}/{cid}"));
            }
        }
    }

    Ok((
        MoveCardsOutcome {
            plan,
            restamped_legacy_cards,
            newly_stale_cards,
        },
        ws_after,
        eval_after,
    ))
}

/// Plan and execute a card move atomically under all five canonical domain locks so concurrent
/// edits or `thread settle` cannot invalidate the plan between planning and execution.
pub fn move_cards(
    root: &Path,
    from_thread: &str,
    card_ids: &[String],
    to_thread: &str,
    with_upstream: bool,
) -> Result<MoveCardsOutcome> {
    let _locks = crate::fsutil::acquire_domain_locks(root, crate::fsutil::ALL_LOCK_DOMAINS)?;
    let ws_before = Workspace::load(root)?;
    let plan = plan_move_cards(
        &ws_before,
        from_thread,
        card_ids,
        to_thread,
        with_upstream,
        false,
    )?;
    let eval_before = evaluate_workspace(&ws_before);
    let mut tx = crate::fsutil::FsTransaction::new(root);
    let (out, _, _) = execute_move_cards_in_tx(&ws_before, &eval_before, plan, &mut tx)?;
    tx.commit();
    Ok(out)
}

/// Execute a validated `MoveCardsPlan` (destination thread must already exist on disk).
#[cfg(test)]
pub fn execute_move_cards(root: &Path, plan: MoveCardsPlan) -> Result<MoveCardsOutcome> {
    let _locks = crate::fsutil::acquire_domain_locks(root, crate::fsutil::ALL_LOCK_DOMAINS)?;
    let ws_before = Workspace::load(root)?;
    let eval_before = evaluate_workspace(&ws_before);
    let mut tx = crate::fsutil::FsTransaction::new(root);
    let (out, _, _) = execute_move_cards_in_tx(&ws_before, &eval_before, plan, &mut tx)?;
    tx.commit();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manuscript::{
        CardEnvKind, CardRenderMode, ManuscriptEngine, create_manuscript, save_paper_manifest,
        sync_manuscript_files,
    };
    use crate::markdown::render_markdown_for_card;
    use crate::model::{CardKind, EpistemicState, RefereeRecord, RefereeVerdict, VerificationMode};
    use crate::refactor::{ExtractThreadOptions, extract_thread, merge_thread, settle_thread};
    use crate::workspace::{
        CardLinkField, InitOptions, add_convention, add_shared_convention, create_card_from_title,
        create_thread_with_imports, init_workspace_with_options, update_claim_link,
    };
    use chrono::Utc;
    use tempfile::tempdir;

    fn init_demo() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        init_workspace_with_options(
            dir.path(),
            &InitOptions {
                name: "refactor-demo".into(),
                thread_slug: "main".into(),
                mode: VerificationMode::Informal,
                theme: None,
                tools: Vec::new(),
                with_nix: false,
                init_git: false,
            },
        )
        .unwrap();
        dir
    }

    fn stamp_pass(ws: &Workspace, thread: &str, card: &str, hash: &str) {
        ws.update_evidence_strict_if_changed(thread, card, |ev| {
            ev.record_referee_pass(RefereeRecord {
                verdict: RefereeVerdict::Pass,
                claim_hash: hash.to_string(),
                reviewer: "ref".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "ok".into(),
                recorded_at: Utc::now(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            });
            Ok((true, ()))
        })
        .unwrap();
    }

    #[test]
    fn extract_thread_preserves_downstream_merkle_hashes_and_updates_duplicate_manuscript_slots() {
        let dir = init_demo();
        let root = dir.path();

        add_convention(root, "main", "k_local", "$K$", "Local field.", None, None).unwrap();
        create_card_from_title(root, "main", "Setup", CardKind::Definition, Some("setup")).unwrap();
        create_card_from_title(root, "main", "Lemma One", CardKind::Claim, Some("lem1")).unwrap();
        create_card_from_title(root, "main", "Main Thm", CardKind::Claim, Some("thm")).unwrap();

        update_claim_link(root, "main", "lem1", CardLinkField::Deps, "setup", true).unwrap();
        update_claim_link(
            root,
            "main",
            "lem1",
            CardLinkField::Conventions,
            "k_local",
            true,
        )
        .unwrap();
        update_claim_link(root, "main", "thm", CardLinkField::Deps, "lem1", true).unwrap();

        let chk_path = root.join("threads/main/checks/test_lem1.py");
        fs::write(&chk_path, "print('ok')\n").unwrap();
        let lem1_path = root.join("threads/main/cards/lem1.md");
        let lem1_raw = fs::read_to_string(&lem1_path).unwrap();
        let lem1_with_chk = lem1_raw.replacen(
            "checks = []\n",
            "[[checks]]\nid = \"py-lem1\"\nkind = \"falsification\"\npath = \"checks/test_lem1.py\"\n",
            1,
        );
        fs::write(&lem1_path, lem1_with_chk).unwrap();

        // Include math $\mathbb{Z}_p[[lem1]]$, code `[[lem1]]`, a real [[lem1]] link in ## Notes,
        // AND a trailing hashed ## Appendix heading after ## Notes!
        let thm_path = root.join("threads/main/cards/thm.md");
        let thm_raw = fs::read_to_string(&thm_path).unwrap();
        let thm_edited = thm_raw
            .replace(
                "Write the proof here (or set `proof_file = \"notes/thm.tex\"` in frontmatter for a full LaTeX proof).",
                "Follows directly from [[lem1]].",
            )
            .replace(
                "## Notes",
                "## Notes\n\nSee [[lem1]], ring $\\mathbb{Z}_p[[lem1]]$, and `[[lem1]]`.\n\n## Appendix\n\nHashed trailing mention of [[lem1]].",
            );
        fs::write(&thm_path, thm_edited).unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let lem1_hash_before = eval0.threads["main"].states["lem1"].merkle_hash.clone();
        let thm_hash_before = eval0.threads["main"].states["thm"].merkle_hash.clone();
        stamp_pass(&ws0, "main", "lem1", &lem1_hash_before);
        stamp_pass(&ws0, "main", "thm", &thm_hash_before);

        // Place main/lem1 TWICE so `ensure_unique_slots` mints a `#2` duplicate slot too!
        create_manuscript(
            &ws0,
            &eval0,
            "paper",
            "Test Paper",
            vec!["Author".into()],
            ManuscriptEngine::Tex,
        )
        .unwrap();
        let mut manifest = load_paper_manifest(root, "paper").unwrap();
        manifest.sections[0].items.push(PaperItem::Card {
            card: "main/lem1".into(),
            mode: CardRenderMode::Full,
            env: CardEnvKind::Auto,
            slot: None,
            display_title: None,
            backing: Vec::new(),
            extra: BTreeMap::new(),
        });
        manifest.sections[0].items.push(PaperItem::Card {
            card: "main/lem1".into(),
            mode: CardRenderMode::Full,
            env: CardEnvKind::Auto,
            slot: None,
            display_title: None,
            backing: Vec::new(),
            extra: BTreeMap::new(),
        });
        manifest.ensure_unique_slots();
        save_paper_manifest(root, "paper", &manifest).unwrap();
        sync_manuscript_files(
            &ws0,
            &eval0,
            "paper",
            &crate::manuscript::CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )
        .unwrap();

        let out = extract_thread(
            root,
            ExtractThreadOptions {
                src_thread: "main",
                card_inputs: &["lem1".into()],
                new_slug: "foundation",
                title: Some("Foundation"),
                question: Some("Core lemmas"),
                mode: None,
                with_upstream: true,
                settle: true,
                allow_unrefereed: false,
                dry_run: false,
            },
        )
        .unwrap();

        assert!(
            out.newly_stale_cards.is_empty(),
            "relocating cards with unchanged math must not stale hashes: {:?}",
            out.newly_stale_cards
        );
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let thm_st = &eval1.threads["main"].states["thm"];
        assert_eq!(thm_st.merkle_hash, thm_hash_before);
        assert_eq!(thm_st.state, EpistemicState::RefereedPass);
        let thm_doc = &ws1.threads["main"].claims["thm"];
        assert!(thm_doc.body.contains("See [[foundation/lem1]]"));
        assert!(thm_doc.body.contains("$\\mathbb{Z}_p[[lem1]]$"));
        assert!(thm_doc.body.contains("`[[lem1]]`"));
        assert!(
            thm_doc
                .body
                .contains("Hashed trailing mention of [[lem1]].")
        );

        let rendered_thm = render_markdown_for_card(&thm_doc.body, &ws1, "main", "thm");
        assert!(rendered_thm.contains(r#"href="/t/foundation/c/lem1""#));

        // Both default slot and `#2` slot stay cleanly Synced in manuscript!
        let insp = crate::manuscript::inspect_manuscript(&ws1, &eval1, "paper").unwrap();
        assert_eq!(insp.slots.len(), 2);
        for slot_id in ["foundation/lem1:full", "foundation/lem1:full#2"] {
            let slot = insp.slots.get(slot_id).expect("rewired slot present");
            assert_eq!(slot.card_ref, "foundation/lem1");
            assert_eq!(slot.state, crate::manuscript::CardSyncState::Synced);
        }
    }

    #[test]
    fn move_cards_enforces_settled_shared_normalized_paths_dst_conv_override_and_orphan_evidence() {
        let dir = init_demo();
        let root = dir.path();
        create_thread_with_imports(
            root,
            "dst",
            "Dest",
            "Dest q",
            VerificationMode::Informal,
            Vec::new(),
        )
        .unwrap();
        create_card_from_title(root, "main", "C1", CardKind::Definition, Some("c1")).unwrap();
        create_card_from_title(root, "main", "C2", CardKind::Definition, Some("c2")).unwrap();
        create_card_from_title(root, "main", "C3", CardKind::Definition, Some("c3")).unwrap();

        // Shared check file with unnormalized `./checks/shared.py` vs `checks/shared.py` MUST be caught:
        fs::write(root.join("threads/main/checks/shared.py"), "print(1)\n").unwrap();
        let p1 = root.join("threads/main/cards/c1.md");
        fs::write(
            &p1,
            fs::read_to_string(&p1).unwrap().replacen(
                "checks = []\n",
                "[[checks]]\nid = \"py-s\"\nkind = \"sanity\"\npath = \"./checks/shared.py\"\n",
                1,
            ),
        )
        .unwrap();
        let p2 = root.join("threads/main/cards/c2.md");
        fs::write(
            &p2,
            fs::read_to_string(&p2).unwrap().replacen(
                "checks = []\n",
                "[[checks]]\nid = \"py-s\"\nkind = \"sanity\"\npath = \"checks/shared.py\"\n",
                1,
            ),
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        assert!(plan_move_cards(&ws, "main", &["c1".into()], "dst", false, false).is_err());

        // Destination convention override of workspace-root convention MUST be rejected:
        add_shared_convention(root, "sym", "$X$", "Root def", None, None).unwrap();
        add_convention(root, "dst", "sym", "$X$", "Conflicting dst def", None, None).unwrap();
        update_claim_link(root, "main", "c3", CardLinkField::Conventions, "sym", true).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        assert!(plan_move_cards(&ws2, "main", &["c3".into()], "dst", false, false).is_err());

        // Orphaned `.evidence/dst/c4.json` MUST be rejected:
        create_card_from_title(root, "main", "C4", CardKind::Definition, Some("c4")).unwrap();
        fs::create_dir_all(root.join(".evidence/dst")).unwrap();
        fs::write(root.join(".evidence/dst/c4.json"), "{}").unwrap();
        let ws3 = Workspace::load(root).unwrap();
        assert!(plan_move_cards(&ws3, "main", &["c4".into()], "dst", false, false).is_err());
        fs::remove_file(root.join(".evidence/dst/c4.json")).unwrap();

        // Settled destination blocks moving into it:
        settle_thread(root, "dst", false).unwrap();
        let ws4 = Workspace::load(root).unwrap();
        assert!(plan_move_cards(&ws4, "main", &["c4".into()], "dst", false, false).is_err());
    }

    #[test]
    fn merge_thread_folds_cards_notes_imports_and_guards_nested_leftover_files() {
        let dir = init_demo();
        let root = dir.path();
        create_thread_with_imports(
            root,
            "side",
            "Side inquiry",
            "Alt approach",
            VerificationMode::Informal,
            Vec::new(),
        )
        .unwrap();
        create_thread_with_imports(
            root,
            "app",
            "Downstream",
            "Uses side",
            VerificationMode::Informal,
            vec!["side".into()],
        )
        .unwrap();
        create_card_from_title(root, "side", "Side lemma", CardKind::Definition, Some("s1"))
            .unwrap();
        fs::write(
            root.join("threads/side/notes/scratch.md"),
            "# Side scratch\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/side/notes/figures")).unwrap();
        fs::write(root.join("threads/side/notes/figures/fig1.png"), "png").unwrap();
        fs::create_dir_all(root.join("threads/side/notes/scripts")).unwrap();
        fs::write(
            root.join("threads/side/notes/scripts/sweep.py"),
            "print(1)\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/side/notes/misc")).unwrap();
        fs::write(root.join("threads/side/notes/misc/extra.dat"), "raw").unwrap();

        // Refuses --delete-src atomically BEFORE moving cards when unowned nested notes/misc/extra.dat remains:
        assert!(merge_thread(root, "side", "main", true, false).is_err());
        assert!(root.join("threads/side/cards/s1.md").is_file());
        fs::remove_dir_all(root.join("threads/side/notes/misc")).unwrap();

        let res = merge_thread(root, "side", "main", true, false).unwrap();
        assert!(res.deleted_src);
        assert!(!root.join("threads/side").exists());
        assert!(root.join("threads/main/cards/s1.md").is_file());
        assert!(root.join("threads/main/notes/figures/fig1.png").is_file());
        assert!(root.join("threads/main/notes/scripts/sweep.py").is_file());
        assert!(
            root.join("threads/main/notes/scratch-from-side.md")
                .is_file()
        );
        let ws = Workspace::load(root).unwrap();
        assert_eq!(ws.threads["app"].config.imports, vec!["main"]);
    }

    #[test]
    fn standalone_card_move_rewrites_dead_end_targets_moved_notes_and_duplicate_slots() {
        let dir = init_demo();
        let root = dir.path();
        create_thread_with_imports(
            root,
            "target",
            "Target thread",
            "Q",
            VerificationMode::Informal,
            Vec::new(),
        )
        .unwrap();
        create_card_from_title(
            root,
            "main",
            "Stay card",
            CardKind::Definition,
            Some("stay"),
        )
        .unwrap();
        create_card_from_title(root, "main", "Move card", CardKind::Claim, Some("mov")).unwrap();
        create_card_from_title(root, "main", "Dead route", CardKind::DeadEnd, Some("dead1"))
            .unwrap();
        // `dead1` targets `mov`; `mov`'s `## Notes` has bare `[[stay]]` (which must become `[[main/stay]]`!)
        // and a subsequent `## Appendix` heading (which must NOT be rewritten!).
        update_claim_link(root, "main", "dead1", CardLinkField::Targets, "mov", true).unwrap();
        let mov_path = root.join("threads/main/cards/mov.md");
        let mov_raw = fs::read_to_string(&mov_path).unwrap();
        fs::write(
            &mov_path,
            format!(
                "{mov_raw}\n## Notes\n\nSee [[stay]] for definitions.\n\n## Appendix\n\nHashed [[stay]] untouched.\n"
            ),
        )
        .unwrap();

        // Manuscript referencing `main/mov` twice (default slot + explicit `#2` slot).
        let ws_pre = Workspace::load(root).unwrap();
        let eval_pre = evaluate_workspace(&ws_pre);
        create_manuscript(
            &ws_pre,
            &eval_pre,
            "paper",
            "P",
            vec!["A".into()],
            ManuscriptEngine::Tex,
        )
        .unwrap();
        let mut manifest = load_paper_manifest(root, "paper").unwrap();
        manifest.sections[0].items.push(PaperItem::Card {
            card: "main/mov".into(),
            mode: CardRenderMode::Statement,
            env: CardEnvKind::Theorem,
            slot: None,
            display_title: None,
            backing: Vec::new(),
            extra: BTreeMap::new(),
        });
        manifest.sections[0].items.push(PaperItem::Card {
            card: "main/mov".into(),
            mode: CardRenderMode::Statement,
            env: CardEnvKind::Theorem,
            slot: Some("main/mov:statement#2".into()),
            display_title: None,
            backing: Vec::new(),
            extra: BTreeMap::new(),
        });
        save_paper_manifest(root, "paper", &manifest).unwrap();
        sync_manuscript_files(
            &ws_pre,
            &eval_pre,
            "paper",
            &crate::manuscript::CardSyncAction::AcceptAllClean,
            &BTreeMap::new(),
        )
        .unwrap();

        // Execute standalone `card move`.
        let ws0 = Workspace::load(root).unwrap();
        let plan = plan_move_cards(&ws0, "main", &["mov".into()], "target", false, false).unwrap();
        let outcome = execute_move_cards(root, plan).unwrap();
        assert_eq!(outcome.plan.cards, vec!["mov"]);

        // 1. Dead end target in `main` was rewritten to `target/mov`.
        let ws1 = Workspace::load(root).unwrap();
        assert_eq!(
            ws1.threads["main"].claims["dead1"].frontmatter.targets,
            vec!["target/mov"]
        );
        // 2. Moved card's `## Notes` qualified bare `[[stay]]` -> `[[main/stay]]`,
        //    while hashed `## Appendix` kept `[[stay]]` verbatim!
        let moved_body = &ws1.threads["target"].claims["mov"].body;
        assert!(moved_body.contains("See [[main/stay]] for definitions."));
        assert!(moved_body.contains("Hashed [[stay]] untouched."));

        // 3. Manuscript manifest + paper.tex rewrote BOTH default and `#2` duplicate slots!
        let m_after = load_paper_manifest(root, "paper").unwrap();
        let slots: Vec<Option<String>> = m_after.sections[0]
            .items
            .iter()
            .filter_map(|it| match it {
                PaperItem::Card { slot, .. } => Some(slot.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(slots, vec![None, Some("target/mov:statement#2".into())]);
        let tex_after = fs::read_to_string(root.join("manuscripts/paper/paper.tex")).unwrap();
        assert!(tex_after.contains("slot=target/mov:statement#2"));
        assert!(tex_after.contains("% autocrank:end target/mov:statement#2"));
        assert!(!tex_after.contains("main/mov"));
    }
}
