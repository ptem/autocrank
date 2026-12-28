use crate::cli::resolve_root;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSyncAction, PaperManifest, PlaceCardOpts, add_section_op,
    find_item_location, load_paper_manifest, load_prose_stash, manuscript_dir, move_item_to_op,
    parse_fenced_manuscript, place_card_op, place_card_with_prereqs_op, read_optional_file,
    remove_item_at_op, save_paper_manifest, save_prose_stash, sync_manuscript_files,
};
use crate::merkle::evaluate_workspace;
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::Args;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct ManuscriptAddSectionArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Heading title
    pub title: String,
    /// Heading depth: 1 (section), 2 (subsection), or 3 (subsubsection)
    #[arg(long, default_value_t = 1)]
    pub level: u8,
    /// Insert immediately before an existing section id
    #[arg(long, conflicts_with = "after")]
    pub before: Option<String>,
    /// Insert immediately after an existing section id (after its subtree when top-level)
    #[arg(long, conflicts_with = "before")]
    pub after: Option<String>,
    /// Optional explicit section id (defaults to auto-generated `sec-N` / `sub-N`)
    #[arg(long)]
    pub id: Option<String>,
    /// Mark this section as an appendix section (`\appendix`, numbered A, B, ...)
    #[arg(long)]
    pub appendix: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptEditSectionArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Existing section id
    pub sec_id: String,
    /// Rename heading title
    #[arg(long)]
    pub title: Option<String>,
    /// Promote heading (e.g. subsection -> section)
    #[arg(long, conflicts_with = "demote")]
    pub promote: bool,
    /// Demote heading (e.g. section -> subsection)
    #[arg(long, conflicts_with = "promote")]
    pub demote: bool,
    /// Move this heading subtree immediately before another section id
    #[arg(long, conflicts_with = "move_after")]
    pub move_before: Option<String>,
    /// Move this heading subtree immediately after another section id
    #[arg(long, conflicts_with = "move_before")]
    pub move_after: Option<String>,
    /// Mark (`true`) or unmark (`false`) this section as an appendix section
    #[arg(long)]
    pub appendix: Option<bool>,
}

#[derive(Args)]
pub(crate) struct ManuscriptRemoveSectionArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Section id to remove (cards return safely to the unplaced pool)
    pub sec_id: String,
    /// Stash non-empty prose blocks in `stash.toml` instead of deleting them
    #[arg(long)]
    pub stash_prose: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptPlaceArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Card reference (`<thread>/<card>`)
    pub card: String,
    /// Target section id (optional when `--before` or `--after` is passed)
    #[arg(long)]
    pub section: Option<String>,
    /// Insert immediately before an existing slot id, prose id, or card ref
    #[arg(long, conflicts_with = "after")]
    pub before: Option<String>,
    /// Insert immediately after an existing slot id, prose id, or card ref
    #[arg(long, conflicts_with = "before")]
    pub after: Option<String>,
    /// Render mode: full (default) | statement | proof | sketch | appendix
    #[arg(long, default_value = "full")]
    pub mode: String,
    /// Theorem environment: auto (default) | theorem | lemma | proposition | corollary | definition | example | remark | conjecture
    #[arg(long, default_value = "auto")]
    pub env: String,
    /// Also place missing transitive prerequisites topologically right before this card
    #[arg(long = "with-prereqs", alias = "with-cone")]
    pub with_prereqs: bool,
    /// Permit placing a duplicate slot for an already-placed card
    #[arg(long)]
    pub allow_duplicate: bool,
}

#[derive(Args)]
pub(crate) struct ManuscriptMoveArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Item identifier (slot id, prose id, or unambiguous `<thread>/<card>`)
    pub item: String,
    /// Destination section id (optional when `--before` or `--after` is passed)
    #[arg(long)]
    pub section: Option<String>,
    /// Place immediately before another slot id, prose id, or card ref
    #[arg(long, conflicts_with = "after")]
    pub before: Option<String>,
    /// Place immediately after another slot id, prose id, or card ref
    #[arg(long, conflicts_with = "before")]
    pub after: Option<String>,
}

#[derive(Args)]
pub(crate) struct ManuscriptRemoveArgs {
    /// Manuscript slug under manuscripts/
    pub slug: String,
    /// Item identifier (slot id, prose id, or unambiguous `<thread>/<card>`)
    pub item: String,
    /// For prose blocks, stash non-empty text in `stash.toml` instead of deleting permanently
    #[arg(long)]
    pub stash: bool,
}

pub(crate) fn resolve_insertion_target(
    manifest: &PaperManifest,
    section: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<(Option<String>, Option<usize>)> {
    if let Some(anchor) = before.or(after) {
        let (sec_idx, item_idx) = find_item_location(manifest, anchor)?;
        let anchor_sec_id = manifest.sections[sec_idx].id.clone();
        if let Some(sec_flag) = section.map(str::trim).filter(|s| !s.is_empty())
            && sec_flag != anchor_sec_id
        {
            bail!(
                "`--section {sec_flag}` disagrees with anchor `{anchor}` which lives in section `{anchor_sec_id}`"
            );
        }
        let target_idx = if after.is_some() {
            item_idx + 1
        } else {
            item_idx
        };
        return Ok((Some(anchor_sec_id), Some(target_idx)));
    }
    Ok((
        section
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        None,
    ))
}

pub(crate) fn run_manuscript_add_section(
    cli_root: Option<PathBuf>,
    args: ManuscriptAddSectionArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let insert_idx = if let Some(ref before_id) = args.before {
        let pos = manifest
            .sections
            .iter()
            .position(|s| s.id == *before_id)
            .ok_or_else(|| anyhow!("unknown section `{before_id}`"))?;
        Some(pos)
    } else if let Some(ref after_id) = args.after {
        let pos = manifest
            .sections
            .iter()
            .position(|s| s.id == *after_id)
            .ok_or_else(|| anyhow!("unknown section `{after_id}`"))?;
        let end = if args.level <= 1 {
            manifest.subtree_end(pos)
        } else {
            pos + 1
        };
        Some(end)
    } else {
        None
    };

    let sid = add_section_op(
        &mut manifest,
        &args.title,
        args.level,
        insert_idx,
        args.id.as_deref(),
        args.appendix,
    )?;
    save_paper_manifest(&root, &args.slug, &manifest)?;
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;
    println!(
        "Added section `{sid}` (\"{}\") to manuscript `{}`.",
        args.title.trim(),
        args.slug
    );
    Ok(())
}

pub(crate) fn run_manuscript_edit_section(
    cli_root: Option<PathBuf>,
    args: ManuscriptEditSectionArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let pos = manifest
        .sections
        .iter()
        .position(|s| s.id == args.sec_id)
        .ok_or_else(|| {
            anyhow!(
                "unknown section `{}` in manuscript `{}`",
                args.sec_id,
                args.slug
            )
        })?;

    if let Some(ref t) = args.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            bail!("section title cannot be empty");
        }
        manifest.sections[pos].title = trimmed.to_string();
    }
    if let Some(app) = args.appendix {
        let end = manifest.subtree_end(pos);
        for s in &mut manifest.sections[pos..end] {
            s.appendix = app;
        }
        manifest.normalize_headings();
    }
    if args.promote {
        let cur = manifest
            .sections
            .iter()
            .position(|s| s.id == args.sec_id)
            .unwrap_or(pos);
        if !manifest.promote_heading(cur) {
            bail!("section `{}` cannot be promoted further", args.sec_id);
        }
    } else if args.demote {
        let cur = manifest
            .sections
            .iter()
            .position(|s| s.id == args.sec_id)
            .unwrap_or(pos);
        if !manifest.demote_heading(cur) {
            bail!("section `{}` cannot be demoted", args.sec_id);
        }
    }
    if let Some(ref before_id) = args.move_before {
        let src = manifest
            .sections
            .iter()
            .position(|s| s.id == args.sec_id)
            .ok_or_else(|| anyhow!("unknown section `{}`", args.sec_id))?;
        let dst = manifest
            .sections
            .iter()
            .position(|s| s.id == *before_id)
            .ok_or_else(|| anyhow!("unknown target section `{before_id}`"))?;
        manifest.drag_move_heading_subtree(src, dst);
    } else if let Some(ref after_id) = args.move_after {
        let src = manifest
            .sections
            .iter()
            .position(|s| s.id == args.sec_id)
            .ok_or_else(|| anyhow!("unknown section `{}`", args.sec_id))?;
        let dst_pos = manifest
            .sections
            .iter()
            .position(|s| s.id == *after_id)
            .ok_or_else(|| anyhow!("unknown target section `{after_id}`"))?;
        let dst = manifest.subtree_end(dst_pos);
        manifest.drag_move_heading_subtree(src, dst);
    }

    save_paper_manifest(&root, &args.slug, &manifest)?;
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;
    println!(
        "Updated section `{}` in manuscript `{}`.",
        args.sec_id, args.slug
    );
    Ok(())
}

pub(crate) fn run_manuscript_remove_section(
    cli_root: Option<PathBuf>,
    args: ManuscriptRemoveSectionArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let dir = manuscript_dir(&root, &args.slug)?;
    let existing_src = read_optional_file(&dir.join(manifest.engine.source_filename()))?;
    let parsed = parse_fenced_manuscript(&existing_src, manifest.engine);
    let mut stash = load_prose_stash(&root, &args.slug)?;
    let stash_before = stash.entries.len();

    let Some(removed_count) = crate::manuscript::delete_section_op(
        &mut manifest,
        &args.sec_id,
        &parsed,
        args.stash_prose,
        &mut stash,
    ) else {
        bail!(
            "unknown section `{}` in manuscript `{}`",
            args.sec_id,
            args.slug
        );
    };
    save_paper_manifest(&root, &args.slug, &manifest)?;
    if stash.entries.len() != stash_before {
        save_prose_stash(&root, &args.slug, &stash)?;
    }
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;
    println!(
        "Removed section `{}` ({removed_count} heading(s)) from manuscript `{}`.",
        args.sec_id, args.slug
    );
    Ok(())
}

pub(crate) fn run_manuscript_place(
    cli_root: Option<PathBuf>,
    args: ManuscriptPlaceArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let cmode = CardRenderMode::parse(&args.mode).ok_or_else(|| {
        anyhow!(
            "invalid `--mode {}` (expected full|statement|proof|sketch|appendix)",
            args.mode
        )
    })?;
    let cenv =
        CardEnvKind::parse(&args.env).ok_or_else(|| anyhow!("invalid `--env {}`", args.env))?;
    let (sec_opt, idx_opt) = resolve_insertion_target(
        &manifest,
        args.section.as_deref(),
        args.before.as_deref(),
        args.after.as_deref(),
    )?;

    if args.with_prereqs {
        let placed = place_card_with_prereqs_op(
            &ws,
            &mut manifest,
            &args.card,
            sec_opt.as_deref(),
            idx_opt,
            cmode,
            cenv,
        )?;
        save_paper_manifest(&root, &args.slug, &manifest)?;
        sync_manuscript_files(
            &ws,
            &ws_eval,
            &args.slug,
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )?;
        println!(
            "Placed {} card(s) ({}) into manuscript `{}`.",
            placed.len(),
            placed.join(", "),
            args.slug
        );
    } else {
        let slot_id = place_card_op(
            &ws,
            &mut manifest,
            &args.card,
            PlaceCardOpts {
                sec_id: sec_opt.as_deref(),
                index: idx_opt,
                mode: cmode,
                env: cenv,
                allow_duplicate: args.allow_duplicate,
            },
        )?;
        save_paper_manifest(&root, &args.slug, &manifest)?;
        sync_manuscript_files(
            &ws,
            &ws_eval,
            &args.slug,
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )?;
        println!("Placed `{slot_id}` into manuscript `{}`.", args.slug);
    }
    Ok(())
}

pub(crate) fn run_manuscript_move(
    cli_root: Option<PathBuf>,
    args: ManuscriptMoveArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let (src_si, src_ii) = find_item_location(&manifest, &args.item)?;
    let src_sec_id = manifest.sections[src_si].id.clone();
    let (dst_sec_opt, dst_idx_opt) = resolve_insertion_target(
        &manifest,
        args.section.as_deref(),
        args.before.as_deref(),
        args.after.as_deref(),
    )?;
    let dst_sec = dst_sec_opt.as_deref().unwrap_or(&src_sec_id);
    move_item_to_op(&mut manifest, &src_sec_id, src_ii, dst_sec, dst_idx_opt)?;
    save_paper_manifest(&root, &args.slug, &manifest)?;
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;
    println!(
        "Moved `{}` into section `{dst_sec}` of manuscript `{}`.",
        args.item, args.slug
    );
    Ok(())
}

pub(crate) fn run_manuscript_remove(
    cli_root: Option<PathBuf>,
    args: ManuscriptRemoveArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&root, crate::fsutil::LockDomain::Manuscript)?;
    let mut manifest = load_paper_manifest(&root, &args.slug)?;

    let (si, ii) = find_item_location(&manifest, &args.item)?;
    let dir = manuscript_dir(&root, &args.slug)?;
    let existing_src = read_optional_file(&dir.join(manifest.engine.source_filename()))?;
    let parsed = parse_fenced_manuscript(&existing_src, manifest.engine);
    let mut stash = load_prose_stash(&root, &args.slug)?;
    let stash_before = stash.entries.len();

    remove_item_at_op(&mut manifest, &parsed, &mut stash, si, ii, args.stash)?;
    save_paper_manifest(&root, &args.slug, &manifest)?;
    if stash.entries.len() != stash_before {
        save_prose_stash(&root, &args.slug, &stash)?;
    }
    sync_manuscript_files(
        &ws,
        &ws_eval,
        &args.slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    )?;
    println!("Removed `{}` from manuscript `{}`.", args.item, args.slug);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::manuscript_ops::{
        ManuscriptSetProseArgs, ManuscriptSetSlotArgs, run_manuscript_set_prose,
        run_manuscript_set_slot,
    };
    use crate::manuscript::{
        CreateManuscriptOptions, ManuscriptEngine, ManuscriptStartPreset,
        create_manuscript_with_options,
    };
    use crate::model::{CardKind, VerificationMode};
    use crate::workspace::{create_card, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn cli_manuscript_structural_hooks_full_parity() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "cli-ms", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "lem-base", "Base Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "thm-main", "Main Theorem", CardKind::Claim).unwrap();
        let p_main = root.join("threads/t1/cards/thm-main.md");
        let raw_main = fs::read_to_string(&p_main).unwrap();
        fs::write(
            &p_main,
            raw_main.replace("deps = []", r#"deps = ["lem-base"]"#),
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ws_eval = evaluate_workspace(&ws);
        create_manuscript_with_options(
            &ws,
            &ws_eval,
            CreateManuscriptOptions {
                slug: "paper".into(),
                title: "CLI Parity Paper".into(),
                authors: vec![],
                engine: ManuscriptEngine::Tex,
                preset: ManuscriptStartPreset::Paper,
                abstract_text: None,
                seed: None,
            },
        )
        .unwrap();

        // add-section (level 1 + level 2 child)
        run_manuscript_add_section(
            Some(root.to_path_buf()),
            ManuscriptAddSectionArgs {
                slug: "paper".into(),
                title: "Main Results".into(),
                level: 1,
                before: None,
                after: Some("sec-1".into()),
                id: Some("sec-main".into()),
                appendix: false,
            },
        )
        .unwrap();
        run_manuscript_add_section(
            Some(root.to_path_buf()),
            ManuscriptAddSectionArgs {
                slug: "paper".into(),
                title: "Details".into(),
                level: 2,
                before: None,
                after: Some("sec-main".into()),
                id: Some("sub-details".into()),
                appendix: false,
            },
        )
        .unwrap();

        // edit-section (rename + promote + demote)
        run_manuscript_edit_section(
            Some(root.to_path_buf()),
            ManuscriptEditSectionArgs {
                slug: "paper".into(),
                sec_id: "sub-details".into(),
                title: Some("Proof Details".into()),
                promote: true,
                demote: false,
                move_before: None,
                move_after: None,
                appendix: None,
            },
        )
        .unwrap();
        let m1 = load_paper_manifest(root, "paper").unwrap();
        let sub_sec = m1.sections.iter().find(|s| s.id == "sub-details").unwrap();
        assert_eq!(sub_sec.title, "Proof Details");
        assert_eq!(sub_sec.level, 1);

        // place --with-prereqs places lem-base before thm-main
        run_manuscript_place(
            Some(root.to_path_buf()),
            ManuscriptPlaceArgs {
                slug: "paper".into(),
                card: "t1/thm-main".into(),
                section: Some("sec-main".into()),
                before: None,
                after: None,
                mode: "full".into(),
                env: "auto".into(),
                with_prereqs: true,
                allow_duplicate: false,
            },
        )
        .unwrap();
        let m2 = load_paper_manifest(root, "paper").unwrap();
        let placed: Vec<String> = m2
            .placed_cards()
            .into_iter()
            .map(|(c, _, _, _)| c)
            .collect();
        assert_eq!(placed, vec!["t1/lem-base", "t1/thm-main"]);

        // set-prose --before inserts prose right before t1/thm-main:full
        run_manuscript_set_prose(
            Some(root.to_path_buf()),
            ManuscriptSetProseArgs {
                slug: "paper".into(),
                prose_id: "prose-bridge".into(),
                text: Some("We now deduce the main theorem.".into()),
                file: None,
                stdin: false,
                setup: Some(false),
                section: None,
                before: Some("t1/thm-main:full".into()),
                after: None,
                label: None,
            },
        )
        .unwrap();
        let m3 = load_paper_manifest(root, "paper").unwrap();
        let sec_main = m3.sections.iter().find(|s| s.id == "sec-main").unwrap();
        assert!(matches!(
            &sec_main.items[1],
            crate::manuscript::PaperItem::Prose { prose, .. } if prose == "prose-bridge"
        ));

        // set-slot --defer-proof creates Appendix A and splits statement/proof
        run_manuscript_set_slot(
            Some(root.to_path_buf()),
            ManuscriptSetSlotArgs {
                slug: "paper".into(),
                slot: "t1/thm-main:full".into(),
                mode: None,
                defer_proof: true,
                appendix_section: None,
                undefer_proof: false,
                env: None,
                display_title: None,
                hide_title: false,
                clear_display_title: false,
                backing: vec![],
                clear_backing: false,
                add_backing: vec![],
                remove_backing: vec![],
                statement: None,
                statement_file: None,
                proof: None,
                proof_file: None,
                splice_backing: false,
            },
        )
        .unwrap();
        let m4 = load_paper_manifest(root, "paper").unwrap();
        assert!(m4.sections.iter().any(|s| s.appendix));
        assert!(
            m4.placed_cards()
                .iter()
                .any(|(c, _, m, _)| c == "t1/thm-main" && *m == CardRenderMode::Proof)
        );

        // set-slot --undefer-proof restores full inline proof
        run_manuscript_set_slot(
            Some(root.to_path_buf()),
            ManuscriptSetSlotArgs {
                slug: "paper".into(),
                slot: "t1/thm-main:statement".into(),
                mode: None,
                defer_proof: false,
                appendix_section: None,
                undefer_proof: true,
                env: None,
                display_title: None,
                hide_title: false,
                clear_display_title: false,
                backing: vec![],
                clear_backing: false,
                add_backing: vec![],
                remove_backing: vec![],
                statement: None,
                statement_file: None,
                proof: None,
                proof_file: None,
                splice_backing: false,
            },
        )
        .unwrap();
        let m5 = load_paper_manifest(root, "paper").unwrap();
        assert!(
            !m5.placed_cards()
                .iter()
                .any(|(c, _, m, _)| c == "t1/thm-main" && *m == CardRenderMode::Proof)
        );

        // move item to another section + remove with --stash + remove-section
        run_manuscript_move(
            Some(root.to_path_buf()),
            ManuscriptMoveArgs {
                slug: "paper".into(),
                item: "prose-bridge".into(),
                section: Some("sub-details".into()),
                before: None,
                after: None,
            },
        )
        .unwrap();
        run_manuscript_remove(
            Some(root.to_path_buf()),
            ManuscriptRemoveArgs {
                slug: "paper".into(),
                item: "prose-bridge".into(),
                stash: true,
            },
        )
        .unwrap();
        assert_eq!(load_prose_stash(root, "paper").unwrap().entries.len(), 1);

        run_manuscript_remove_section(
            Some(root.to_path_buf()),
            ManuscriptRemoveSectionArgs {
                slug: "paper".into(),
                sec_id: "sub-details".into(),
                stash_prose: false,
            },
        )
        .unwrap();
        let m6 = load_paper_manifest(root, "paper").unwrap();
        assert!(!m6.sections.iter().any(|s| s.id == "sub-details"));
    }
}
