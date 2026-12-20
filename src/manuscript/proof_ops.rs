use super::model::{
    CardEnvKind, CardRenderMode, ManuscriptEngine, PaperItem, load_paper_manifest, manuscript_dir,
    save_paper_manifest,
};
use super::ops::{container_items_mut, ensure_appendix_section};
use super::slots::{
    SlotEditRequest, rewrite_slot_outer_wrapper_in_file, update_slot_block_in_file,
};
use super::sync::{CardSyncAction, CardSyncState, inspect_manuscript, sync_manuscript_files};
use crate::merkle::WorkspaceEvaluation;
use crate::model::CardKind;
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::{Result, anyhow, bail};
use std::collections::BTreeMap;
use std::fs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofPlacement {
    Included,
    Sketch,
    Deferred { appendix_sec_id: Option<String> },
    Omit,
}

impl ProofPlacement {
    pub fn parse(raw: &str, appendix_sec_id: Option<String>) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "included" | "full" => Some(Self::Included),
            "sketch" => Some(Self::Sketch),
            "deferred" | "defer" | "appendix" => Some(Self::Deferred { appendix_sec_id }),
            "omit" | "statement" | "none" => Some(Self::Omit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProofModeOutcome {
    pub statement_slot: String,
    pub proof_slot: Option<String>,
}

fn patch_slot_fence_hashes(
    source: &str,
    engine: ManuscriptEngine,
    slot_id: &str,
    local_hash: &str,
    merkle_hash: &str,
) -> String {
    let pfx = engine.comment_prefix();
    let needle = format!("{pfx} autocrank:begin ");
    let mut lines: Vec<String> = source
        .replace("\r\n", "\n")
        .lines()
        .map(String::from)
        .collect();
    for line in &mut lines {
        let tr = line.trim();
        if let Some(begin_rest) = tr.strip_prefix(&needle)
            && super::fences::resolve_begin_fence_slot(begin_rest) == slot_id
        {
            let mut toks: Vec<String> = tr.split_whitespace().map(String::from).collect();
            for tok in &mut toks {
                if tok.starts_with("local=") {
                    *tok = format!("local={local_hash}");
                } else if tok.starts_with("hash=") {
                    *tok = format!("hash={merkle_hash}");
                }
            }
            *line = toks.join(" ");
            break;
        }
    }
    let mut out = lines.join("\n");
    if source.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Atomically switch a card's proof placement (`Included | Sketch | Defer to §A | Omit`) while
/// carrying over BOTH local statement edits and local proof edits, preserving unresolved
/// `LocalConflict` baselines, keeping `backing` canonical on the statement slot, and managing the
/// companion `CardRenderMode::Proof` beat in Appendix A.
pub fn set_proof_placement_op(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    slot_id: &str,
    placement: ProofPlacement,
) -> Result<ProofModeOutcome> {
    let pre_insp = inspect_manuscript(ws, ws_eval, slug)?;
    let Some(target_slot) = pre_insp.slots.get(slot_id) else {
        bail!("unknown card slot `{slot_id}` in manuscript `{slug}`");
    };
    let card_ref = target_slot.card_ref.clone();

    if let Some((th, cid)) = card_ref.split_once('/')
        && let Some(doc) = ws.card(th, cid)
        && doc.frontmatter.kind == CardKind::Definition
    {
        bail!("definitions do not have a proof block to toggle");
    }

    let stmt_slot_pre = if target_slot.mode == CardRenderMode::Proof {
        pre_insp
            .slots
            .values()
            .find(|s| s.card_ref == card_ref && s.mode != CardRenderMode::Proof)
            .ok_or_else(|| {
                anyhow!("slot `{slot_id}` is a standalone proof with no paired statement slot")
            })?
    } else {
        target_slot
    };
    let proof_slot_pre = pre_insp
        .slots
        .values()
        .find(|s| s.card_ref == card_ref && s.mode == CardRenderMode::Proof);

    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(pre_insp.manifest.engine.source_filename());
    let old_parsed = &pre_insp.parsed;

    if stmt_slot_pre.raw_wrapper_fallback || proof_slot_pre.is_some_and(|p| p.raw_wrapper_fallback)
    {
        bail!(
            "cannot switch proof mode on `{}` because its outer TeX/Typst wrapper was hand-edited; edit in Raw TeX instead",
            stmt_slot_pre.slot
        );
    }

    let stmt_local = matches!(
        stmt_slot_pre.state,
        CardSyncState::LocalOverride | CardSyncState::LocalConflict
    );
    let carried_stmt = stmt_local.then(|| stmt_slot_pre.current_statement_tex.clone());
    let stmt_conflict = (stmt_slot_pre.state == CardSyncState::LocalConflict)
        .then(|| old_parsed.card_blocks.get(&stmt_slot_pre.slot))
        .flatten()
        .map(|pb| (pb.local_hash.clone(), pb.merkle_hash.clone()));

    let (carried_proof, proof_conflict) = if let Some(ps) = proof_slot_pre {
        let p_local = matches!(
            ps.state,
            CardSyncState::LocalOverride | CardSyncState::LocalConflict
        );
        let p_conf = (ps.state == CardSyncState::LocalConflict)
            .then(|| old_parsed.card_blocks.get(&ps.slot))
            .flatten()
            .map(|pb| (pb.local_hash.clone(), pb.merkle_hash.clone()));
        (
            p_local
                .then(|| ps.current_proof_tex.clone())
                .filter(|s| !s.trim().is_empty()),
            p_conf,
        )
    } else if stmt_local && !matches!(stmt_slot_pre.mode, CardRenderMode::Statement) {
        (
            (!stmt_slot_pre.current_proof_tex.trim().is_empty())
                .then(|| stmt_slot_pre.current_proof_tex.clone()),
            stmt_conflict.clone(),
        )
    } else {
        (None, None)
    };

    let mut manifest = pre_insp.manifest.clone();
    let stmt_old_slot_id = stmt_slot_pre.slot.clone();
    let mut stmt_env = stmt_slot_pre.env;

    let next_stmt_mode = match placement {
        ProofPlacement::Included => CardRenderMode::Full,
        ProofPlacement::Sketch => CardRenderMode::Sketch,
        ProofPlacement::Deferred { .. } | ProofPlacement::Omit => CardRenderMode::Statement,
    };

    let mut updated_main = false;
    for sec in &mut manifest.sections {
        for it in &mut sec.items {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                ..
            } = it
                && PaperItem::card_slot_id(card, *mode, slot.as_deref()) == stmt_old_slot_id
            {
                let old_base = format!("{card}:{}", mode.as_str());
                if let Some(ex) = slot.as_deref()
                    && (ex == old_base || ex.starts_with(&format!("{old_base}#")))
                {
                    *slot = None;
                }
                *mode = next_stmt_mode;
                stmt_env = *env;
                updated_main = true;
                break;
            }
        }
        if updated_main {
            break;
        }
    }
    if !updated_main {
        bail!("failed to locate statement slot `{stmt_old_slot_id}` in paper.toml");
    }

    let mut new_proof_slot_id: Option<String> = None;

    match placement {
        ProofPlacement::Deferred { appendix_sec_id } => {
            let existing_proof_slot = manifest.sections.iter().find_map(|s| {
                s.items
                    .iter()
                    .find(|it| {
                        matches!(it, PaperItem::Card { card, mode, .. } if card == &card_ref && *mode == CardRenderMode::Proof)
                    })
                    .map(|it| it.effective_slot_id().unwrap_or_default())
            });
            if let Some(pid) = existing_proof_slot {
                new_proof_slot_id = Some(pid);
            } else {
                let app_id = ensure_appendix_section(&mut manifest, appendix_sec_id.as_deref());
                if let Some(items) = container_items_mut(&mut manifest, &app_id) {
                    items.push(PaperItem::Card {
                        card: card_ref.clone(),
                        mode: CardRenderMode::Proof,
                        env: stmt_env,
                        slot: None,
                        display_title: None,
                        backing: Vec::new(),
                    });
                }
                new_proof_slot_id = Some(PaperItem::card_slot_id(
                    &card_ref,
                    CardRenderMode::Proof,
                    None,
                ));
            }
        }
        ProofPlacement::Included | ProofPlacement::Sketch | ProofPlacement::Omit => {
            for sec in &mut manifest.sections {
                sec.items.retain(|it| {
                    !matches!(it, PaperItem::Card { card, mode, .. } if card == &card_ref && *mode == CardRenderMode::Proof)
                });
            }
        }
    }

    manifest.ensure_unique_slots();
    let new_stmt_slot_id = manifest
        .placed_cards()
        .into_iter()
        .find_map(|(c, s, m, _)| (c == card_ref && m == next_stmt_mode).then_some(s))
        .unwrap_or_else(|| PaperItem::card_slot_id(&card_ref, next_stmt_mode, None));
    if new_proof_slot_id.is_some() {
        new_proof_slot_id = manifest
            .placed_cards()
            .into_iter()
            .find_map(|(c, s, m, _)| (c == card_ref && m == CardRenderMode::Proof).then_some(s));
    }

    save_paper_manifest(&ws.root, slug, &manifest)?;
    sync_manuscript_files(
        ws,
        ws_eval,
        slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;

    let stmt_needs_carry = carried_stmt.is_some()
        || (carried_proof.is_some()
            && matches!(
                next_stmt_mode,
                CardRenderMode::Full | CardRenderMode::Sketch
            ));
    if stmt_needs_carry {
        let pf_for_main = if matches!(
            next_stmt_mode,
            CardRenderMode::Full | CardRenderMode::Sketch
        ) {
            carried_proof.as_deref()
        } else {
            None
        };
        update_slot_block_in_file(
            ws,
            ws_eval,
            slug,
            SlotEditRequest {
                slot_id: &new_stmt_slot_id,
                statement: carried_stmt.as_deref(),
                proof: pf_for_main,
                raw_body: None,
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )?;
        if let Some((old_local, old_merkle)) = stmt_conflict.as_ref().or(proof_conflict.as_ref()) {
            let cur = fs::read_to_string(&src_path)?;
            let patched = patch_slot_fence_hashes(
                &cur,
                manifest.engine,
                &new_stmt_slot_id,
                old_local,
                old_merkle,
            );
            atomic_write_bytes(&src_path, patched.as_bytes())?;
        }
    }

    if let Some(ref pid) = new_proof_slot_id
        && let Some(ref pf_txt) = carried_proof
    {
        update_slot_block_in_file(
            ws,
            ws_eval,
            slug,
            SlotEditRequest {
                slot_id: pid,
                statement: None,
                proof: Some(pf_txt.as_str()),
                raw_body: None,
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )?;
        if let Some((old_local, old_merkle)) = proof_conflict.as_ref() {
            let cur = fs::read_to_string(&src_path)?;
            let patched =
                patch_slot_fence_hashes(&cur, manifest.engine, pid, old_local, old_merkle);
            atomic_write_bytes(&src_path, patched.as_bytes())?;
        }
    }

    Ok(ProofModeOutcome {
        statement_slot: new_stmt_slot_id,
        proof_slot: new_proof_slot_id,
    })
}

/// When a statement-bearing slot changes `env`, also refresh any paired `Proof` slot's
/// `[Proof of <Env>~\ref{<label>}]` wrapper in `paper.tex` so cross-references stay valid.
pub fn sync_companion_proof_env(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    card_ref: &str,
    new_env: CardEnvKind,
) -> Result<()> {
    let old_manifest = load_paper_manifest(&ws.root, slug)?;
    let mut manifest = old_manifest.clone();
    let mut proof_slots: Vec<String> = Vec::new();
    for sec in &mut manifest.sections {
        for it in &mut sec.items {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                ..
            } = it
                && card == card_ref
                && *mode == CardRenderMode::Proof
            {
                *env = new_env;
                proof_slots.push(PaperItem::card_slot_id(card, *mode, slot.as_deref()));
            }
        }
    }
    if proof_slots.is_empty() {
        return Ok(());
    }
    let dir = super::model::manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let existing_src = super::model::read_optional_file(&src_path)?;
    let advance_flags: Vec<(String, bool)> = proof_slots
        .iter()
        .map(|pid| {
            let adv = super::slots::slot_local_matches_upstream_fresh(
                ws,
                &old_manifest,
                pid,
                &existing_src,
            );
            (pid.clone(), adv)
        })
        .collect();
    save_paper_manifest(&ws.root, slug, &manifest)?;
    for (pid, advance_local) in &advance_flags {
        rewrite_slot_outer_wrapper_in_file(ws, ws_eval, slug, pid, *advance_local)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manuscript::{
        CreateManuscriptOptions, ManuscriptStartPreset, create_manuscript_with_options,
        place_card_with_cone_op,
    };
    use crate::merkle::evaluate_workspace;
    use crate::model::VerificationMode;
    use crate::workspace::{create_card, init_workspace};
    use tempfile::tempdir;

    #[test]
    fn defer_and_return_proof_preserves_local_statement_and_proof_edits_and_conflict() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "ops-demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "lem-a", "Lemma A", CardKind::Claim).unwrap();
        create_card(root, "t1", "thm-b", "Theorem B", CardKind::Claim).unwrap();
        let b_path = root.join("threads/t1/cards/thm-b.md");
        let raw_b = fs::read_to_string(&b_path).unwrap();
        fs::write(&b_path, raw_b.replace("deps = []", r#"deps = ["lem-a"]"#)).unwrap();

        let ws = Workspace::load(root).unwrap();
        let ev = evaluate_workspace(&ws);
        create_manuscript_with_options(
            &ws,
            &ev,
            CreateManuscriptOptions {
                slug: "p1".into(),
                title: "Paper One".into(),
                authors: vec![],
                engine: ManuscriptEngine::Tex,
                preset: ManuscriptStartPreset::Paper,
                abstract_text: None,
                seed: None,
            },
        )
        .unwrap();

        let mut m = load_paper_manifest(root, "p1").unwrap();
        let placed = place_card_with_cone_op(
            &ws,
            &mut m,
            "t1/thm-b",
            Some("sec-1"),
            None,
            CardRenderMode::Full,
            CardEnvKind::Theorem,
        )
        .unwrap();
        assert_eq!(placed, vec!["t1/lem-a".to_string(), "t1/thm-b".to_string()]);
        save_paper_manifest(root, "p1", &m).unwrap();
        sync_manuscript_files(
            &ws,
            &ev,
            "p1",
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )
        .unwrap();

        update_slot_block_in_file(
            &ws,
            &ev,
            "p1",
            SlotEditRequest {
                slot_id: "t1/thm-b:full",
                statement: Some("Polished paper statement of Theorem B."),
                proof: Some("Polished paper proof of Theorem B."),
                raw_body: None,
                expected_source_sha256: None,
                advance_local_baseline: false,
            },
        )
        .unwrap();

        let deferred = set_proof_placement_op(
            &ws,
            &ev,
            "p1",
            "t1/thm-b:full",
            ProofPlacement::Deferred {
                appendix_sec_id: None,
            },
        )
        .unwrap();
        assert_eq!(deferred.statement_slot, "t1/thm-b:statement");
        assert_eq!(deferred.proof_slot.as_deref(), Some("t1/thm-b:proof"));
        let insp1 = inspect_manuscript(&ws, &ev, "p1").unwrap();
        assert!(insp1.manifest.sections.last().unwrap().appendix);
        assert!(insp1.source_raw.contains("\\appendix"));
        assert!(
            insp1.slots["t1/thm-b:statement"]
                .current_statement_tex
                .contains("Polished paper statement")
        );
        assert!(
            insp1.slots["t1/thm-b:proof"]
                .current_proof_tex
                .contains("Polished paper proof")
        );
        assert_eq!(
            insp1.slots["t1/thm-b:proof"].display_number,
            insp1.slots["t1/thm-b:statement"].display_number
        );

        let ret = set_proof_placement_op(
            &ws,
            &ev,
            "p1",
            "t1/thm-b:statement",
            ProofPlacement::Included,
        )
        .unwrap();
        assert_eq!(ret.statement_slot, "t1/thm-b:full");
        assert!(ret.proof_slot.is_none());
        let insp2 = inspect_manuscript(&ws, &ev, "p1").unwrap();
        assert!(!insp2.slots.contains_key("t1/thm-b:proof"));
        assert!(
            insp2.slots["t1/thm-b:full"]
                .current_statement_tex
                .contains("Polished paper statement")
        );
        assert!(
            insp2.slots["t1/thm-b:full"]
                .current_proof_tex
                .contains("Polished paper proof")
        );
    }
}
