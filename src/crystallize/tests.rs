use super::trails::{TrailMetaPatch, update_trail_meta_in_raw};
use super::validate::contains_forbidden_hashed_token;
use super::*;
use crate::model::VerificationMode;
use crate::workspace::{create_card, init_workspace};
use crate::workspace_ops::lock_card_statement;
use tempfile::tempdir;

#[test]
fn parse_and_update_headerless_vim_trail() {
    let raw = "# Cheeger constant\n\n- [?] Check sqrt(2) factor.\n";
    let meta = parse_trail_meta("explore-cheeger.md", raw);
    assert_eq!(meta.title, "Cheeger constant");
    assert_eq!(meta.status, TrailStatus::Active);

    let updated = update_trail_meta_in_raw(
        "explore-cheeger.md",
        raw,
        TrailMetaPatch {
            status: Some(TrailStatus::Pruned),
            ..TrailMetaPatch::default()
        },
    )
    .unwrap();
    let meta2 = parse_trail_meta("explore-cheeger.md", &updated);
    assert_eq!(meta2.status, TrailStatus::Pruned);
    assert!(updated.contains("# Cheeger constant"));
}

#[test]
fn single_card_routing_sends_dead_and_notes_strictly_to_notes() {
    let snip =
        "Using DEAD:dead-odd-cycle-raw and notes/scripts/sweep.py we get $\\lambda < -0.95$.";
    let routed = route_snippet_for_single_card(snip);
    assert!(!routed.statement.contains("DEAD:"));
    assert!(!routed.statement.contains("notes/"));
    assert_eq!(routed.routed_tokens.len(), 2);
    assert!(
        routed
            .notes_lines
            .iter()
            .any(|l| l.contains("DEAD:dead-odd-cycle-raw"))
    );
    assert!(
        routed
            .notes_lines
            .iter()
            .any(|l| l.contains("notes/scripts/sweep.py"))
    );
}

#[test]
fn crystallize_rejects_dead_in_deps_notes_import_and_proof_file_split_brain() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(
        dir.path(),
        "t1",
        "dead-one",
        "Dead route",
        CardKind::DeadEnd,
    )
    .unwrap();
    create_card(
        dir.path(),
        "t1",
        "claim-pf",
        "Claim with proof file",
        CardKind::Claim,
    )
    .unwrap();

    // Give `claim-pf` an external proof_file.
    let pf_card = dir.path().join("threads/t1/cards/claim-pf.md");
    let pf_raw = fs::read_to_string(&pf_card).unwrap();
    let updated_pf = pf_raw.replacen("+++\n", "+++\nproof_file = \"notes/p.tex\"\n", 1);
    fs::write(&pf_card, updated_pf).unwrap();

    // Create trail and bad script importing from `notes/`.
    let notes_dir = dir.path().join("threads/t1/notes");
    fs::create_dir_all(notes_dir.join("scripts")).unwrap();
    fs::write(notes_dir.join("explore-parity.md"), "# Parity\n\nBody.\n").unwrap();
    fs::write(
        notes_dir.join("scripts/bad.py"),
        "from notes.scripts import helper\nassert True\n",
    )
    .unwrap();

    let ws = Workspace::load(dir.path()).unwrap();
    let draft = CrystallizeDraft {
        thread: "t1".into(),
        trail_file: "explore-parity.md".into(),
        triage_ref: None,
        rows: vec![
            CrystallizeRow::CreateNew {
                slug: "lem-bad".into(),
                title: "Bad lemma".into(),
                kind: CardKind::Claim,
                statement: "True statement.".into(),
                proof: String::new(),
                notes: String::new(),
                deps: vec!["dead-one".into()],
                targets: vec![],
                sources: vec![],
                conventions: vec![],
                line_end: Some(3),
            },
            CrystallizeRow::UpdateProof {
                slug: "claim-pf".into(),
                proof: "Inline proof.".into(),
            },
            CrystallizeRow::AttachCheck {
                target_slug: "claim-pf".into(),
                source_script: "notes/scripts/bad.py".into(),
                dest_name: "bad.py".into(),
                check_id: "c-bad".into(),
                kind: CheckKind::Sanity,
                description: String::new(),
            },
        ],
    };
    let plan = stage_plan_from_draft(&ws, draft).unwrap();
    let prev = preview_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
    assert!(prev.has_blockers());
    assert!(prev.rows[0].blockers.iter().any(|b| b.contains("DeadEnd")));
    assert!(
        prev.rows[1]
            .blockers
            .iter()
            .any(|b| b.contains("proof_file"))
    );
    assert!(prev.rows[2].blockers.iter().any(|b| b.contains("notes/")));
}

#[test]
fn crystallize_happy_path_and_locked_guard() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(dir.path(), "t1", "def-a", "Def A", CardKind::Definition).unwrap();
    create_card(dir.path(), "t1", "claim-locked", "Locked", CardKind::Claim).unwrap();
    let ws_lock = Workspace::load(dir.path()).unwrap();
    lock_card_statement(&ws_lock, "t1", "claim-locked", false).unwrap();

    let notes_dir = dir.path().join("threads/t1/notes");
    fs::create_dir_all(notes_dir.join("scripts")).unwrap();
    fs::write(notes_dir.join("explore-x.md"), "# Trail X\n\nLine 3.\n").unwrap();
    fs::write(notes_dir.join("scripts/probe.py"), "assert 1 + 1 == 2\n").unwrap();

    let ws = Workspace::load(dir.path()).unwrap();
    // Verify statement-locked Definition-dep rewiring is blocked.
    let lock_plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-x.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::LinkExisting {
                slug: "claim-locked".into(),
                field: "deps".into(),
                target: "def-a".into(),
            }],
        },
    )
    .unwrap();
    let lock_prev = preview_plan(&ws, &lock_plan, CrystallizeOpts::default()).unwrap();
    assert!(lock_prev.has_blockers());
    assert!(
        lock_prev.rows[0]
            .blockers
            .iter()
            .any(|b| b.contains("statement-LOCKED")),
        "expected statement-LOCKED blocker, got {:?}",
        lock_prev.rows[0].blockers
    );

    // Unlocked fresh claim can be linked without starter-proof "notes/" collision.
    create_card(dir.path(), "t1", "claim-fresh", "Fresh", CardKind::Claim).unwrap();
    let ws_fresh = Workspace::load(dir.path()).unwrap();
    let link_plan = stage_plan_from_draft(
        &ws_fresh,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-x.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::LinkExisting {
                slug: "claim-fresh".into(),
                field: "deps".into(),
                target: "def-a".into(),
            }],
        },
    )
    .unwrap();
    let link_prev = preview_plan(&ws_fresh, &link_plan, CrystallizeOpts::default()).unwrap();
    assert!(
        !link_prev.has_blockers(),
        "fresh claim LinkExisting should not trip forbidden token: {:?}",
        link_prev.rows[0].blockers
    );

    // Happy path: create claim + copy standalone script as sanity probe.
    let plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-x.md".into(),
            triage_ref: None,
            rows: vec![
                CrystallizeRow::CreateNew {
                    slug: "lem-good".into(),
                    title: "Good lemma".into(),
                    kind: CardKind::Claim,
                    statement: "For all $n \\ge 1$, $n^2 \\ge n$.".into(),
                    proof: "Direct.".into(),
                    notes: String::new(),
                    deps: vec!["def-a".into()],
                    targets: vec![],
                    sources: vec![],
                    conventions: vec![],
                    line_end: Some(3),
                },
                CrystallizeRow::AttachCheck {
                    target_slug: "lem-good".into(),
                    source_script: "notes/scripts/probe.py".into(),
                    dest_name: "probe_good.py".into(),
                    check_id: "sanity-probe".into(),
                    kind: CheckKind::Sanity,
                    description: String::new(),
                },
            ],
        },
    )
    .unwrap();

    let receipt = apply_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
    assert_eq!(receipt.created_cards, vec!["lem-good"]);
    assert_eq!(receipt.attached_checks.len(), 1);
    assert!(receipt.attached_checks[0].needs_adversarial_falsification);
    assert!(dir.path().join("threads/t1/cards/lem-good.md").is_file());
    assert!(dir.path().join("threads/t1/checks/probe_good.py").is_file());
    // Original trail script preserved (copy, never move).
    assert!(
        dir.path()
            .join("threads/t1/notes/scripts/probe.py")
            .is_file()
    );
    let trail_after = fs::read_to_string(notes_dir.join("explore-x.md")).unwrap();
    assert!(trail_after.contains("↳ On Board: [[lem-good]]"));
}

#[test]
fn route_snippet_strips_markdown_note_links_and_blocks_indirect_audited_excerpt_cycle() {
    let routed = route_snippet_for_single_card(
        "Bound holds for all $n$. See [trail](notes/explore-foo.md) and threads/t1/notes/scratch.md and (DEAD:dead-bad).",
    );
    assert!(
        !contains_forbidden_hashed_token(&routed.statement),
        "statement still had forbidden token: {}",
        routed.statement
    );
    assert!(routed.notes_lines.len() >= 2);

    // Indirect audited_excerpt cycle via upstream helper with whitespace around `#`.
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "crys-cyc", "t1", VerificationMode::Informal).unwrap();
    let (sid, _) = crate::library::add_reference_source(
        dir.path(),
        &crate::library::ManualSourceOpts {
            id: Some("paper"),
            kind: crate::model::SourceKind::Paper,
            citation: "Ref Paper",
            doi: None,
            url: None,
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt_with_body(
        dir.path(),
        &sid,
        "Theorem 1",
        Some("p. 1"),
        Some(1),
        crate::model::ExcerptStatus::Verified,
        Some("Body."),
    )
    .unwrap();
    create_card(dir.path(), "t1", "helper", "Helper", CardKind::Claim).unwrap();
    fs::write(
        dir.path().join("threads/t1/cards/auditor.md"),
        format!(
            "+++\ntitle = \"Auditor\"\nkind = \"claim\"\ndeps = [\"helper\"]\naudited_excerpt = \"{sid}#{ex_slug}\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n"
        ),
    )
    .unwrap();
    let ws = Workspace::load(dir.path()).unwrap();
    let plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "scratch.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::LinkExisting {
                slug: "helper".into(),
                field: "sources".into(),
                target: format!("{sid} # {ex_slug}"),
            }],
        },
    )
    .unwrap();
    let prev = preview_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
    assert!(
        prev.has_blockers(),
        "indirect audited_excerpt cycle via upstream helper with whitespace must be blocked"
    );
}

#[test]
fn update_trail_meta_preserves_unknown_keys_and_fails_closed() {
    let raw = "+++\ntitle = \"Old\"\nstatus = \"active\"\ntags = [\"girth\", \"sl2\"]\ntriage_ref = \"notes/triage-x.md\"\n+++\n\nBody text.\n";
    let updated = update_trail_meta_in_raw(
        "explore-x.md",
        raw,
        TrailMetaPatch {
            title: Some("New Title".into()),
            status: Some(TrailStatus::Succeeded),
            hunch: Some("Check p = 13".into()),
        },
    )
    .unwrap();
    assert!(updated.contains("title = \"New Title\""));
    assert!(updated.contains("status = \"succeeded\""));
    assert!(updated.contains("hunch = \"Check p = 13\""));
    assert!(updated.contains("triage_ref = \"notes/triage-x.md\""));
    assert!(updated.contains("girth"));
    assert!(updated.ends_with("Body text.\n"));

    // Whitespace hunch removes the key without losing unknown keys.
    let cleared = update_trail_meta_in_raw(
        "explore-x.md",
        &updated,
        TrailMetaPatch {
            hunch: Some("   ".into()),
            ..TrailMetaPatch::default()
        },
    )
    .unwrap();
    assert!(!cleared.contains("hunch ="));
    assert!(cleared.contains("triage_ref = \"notes/triage-x.md\""));

    // Fail closed on unterminated or invalid TOML.
    assert!(
        update_trail_meta_in_raw(
            "explore-x.md",
            "+++\ntitle = \"Broken\nBody\n",
            TrailMetaPatch {
                status: Some(TrailStatus::Pruned),
                ..TrailMetaPatch::default()
            },
        )
        .is_err()
    );
    assert!(
        update_trail_meta_in_raw(
            "explore-x.md",
            "+++\ntitle = [unclosed\n+++\nBody\n",
            TrailMetaPatch {
                status: Some(TrailStatus::Pruned),
                ..TrailMetaPatch::default()
            },
        )
        .is_err()
    );
    // Reject empty title patch.
    assert!(
        update_trail_meta_in_raw(
            "explore-x.md",
            raw,
            TrailMetaPatch {
                title: Some("  ".into()),
                ..TrailMetaPatch::default()
            },
        )
        .is_err()
    );
}

#[test]
fn crystallize_commit_writes_atomically_rolls_back_and_blocks_stale_preconditions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. Direct atomic commit rollback: an existing file updated first and a new file created
    //    second must BOTH be reverted when a third exclusive-create collides with an existing file.
    let existing = root.join("existing.md");
    let created = root.join("created.md");
    let collider = root.join("collider.md");
    fs::write(&existing, b"original-bytes").unwrap();
    fs::write(&collider, b"pre-existing-collider").unwrap();

    let writes = vec![
        (existing.clone(), b"mutated-bytes".to_vec(), false),
        (created.clone(), b"brand-new-card".to_vec(), true),
        (collider.clone(), b"should-fail-exclusive".to_vec(), true),
    ];
    assert!(
        commit_writes_atomically(root, &writes).is_err(),
        "exclusive create collision must fail atomically"
    );
    assert_eq!(
        fs::read(&existing).unwrap(),
        b"original-bytes",
        "existing file must roll back to original bytes"
    );
    assert!(
        !created.exists(),
        "newly created file must be removed on rollback"
    );
    assert_eq!(
        fs::read(&collider).unwrap(),
        b"pre-existing-collider",
        "colliding file must remain untouched"
    );

    // 2. End-to-end stale precondition guard: modifying the trail after staging blocks apply_plan
    //    without writing any cards.
    let ws_dir = tempfile::tempdir().unwrap();
    crate::workspace::init_workspace(
        ws_dir.path(),
        "demo",
        "t1",
        crate::model::VerificationMode::Hybrid,
    )
    .unwrap();
    let trail_path = ws_dir.path().join("threads/t1/notes/explore-rb.md");
    fs::write(
        &trail_path,
        "+++\ntitle = \"Rollback probe\"\nstatus = \"active\"\n+++\n\nCandidate conjecture.\n",
    )
    .unwrap();
    let ws = crate::workspace::Workspace::load(ws_dir.path()).unwrap();
    let plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-rb.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::CreateNew {
                slug: "fresh-lemma".into(),
                title: "Fresh lemma".into(),
                kind: crate::model::CardKind::Claim,
                statement: "Every finite group has positive order.".into(),
                proof: String::new(),
                notes: String::new(),
                deps: vec![],
                targets: vec![],
                sources: vec![],
                conventions: vec![],
                line_end: None,
            }],
        },
    )
    .unwrap();

    // Mutate trail on disk after staging -> precondition sha256 is now stale.
    fs::write(
        &trail_path,
        "+++\ntitle = \"Rollback probe\"\nstatus = \"active\"\n+++\n\nEdited externally!\n",
    )
    .unwrap();
    let ws_after = crate::workspace::Workspace::load(ws_dir.path()).unwrap();
    let err = apply_plan(&ws_after, &plan, CrystallizeOpts::default())
        .expect_err("stale trail precondition must block apply_plan");
    assert!(
        err.to_string().contains("crystallize blocked"),
        "unexpected error: {err}"
    );
    assert!(
        !ws_dir
            .path()
            .join("threads/t1/cards/fresh-lemma.md")
            .exists(),
        "blocked apply_plan must not create any card file"
    );
}

#[test]
fn crystallize_rejects_path_traversal_slugs_and_tampered_fig_rev_index() {
    let ws_dir = tempfile::tempdir().unwrap();
    crate::workspace::init_workspace(
        ws_dir.path(),
        "demo",
        "t1",
        crate::model::VerificationMode::Hybrid,
    )
    .unwrap();
    let trail_path = ws_dir.path().join("threads/t1/notes/explore-sec.md");
    fs::write(&trail_path, "# Sec\n\nBody.\n").unwrap();
    let ws = crate::workspace::Workspace::load(ws_dir.path()).unwrap();

    // Invalid slug in CreateNew / UpdateProof must fail closed during stage_plan_from_draft.
    let err = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-sec.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::UpdateProof {
                slug: "../../README".into(),
                proof: "pwned".into(),
            }],
        },
    )
    .expect_err("traversal slug must be rejected");
    assert!(err.to_string().contains("invalid card slug"), "got: {err}");

    // Tampered figure revision index with traversal sha256 or bad ext must be rejected.
    let rev_dir = ws_dir.path().join(".autocrank/lab/fig-revs");
    fs::create_dir_all(&rev_dir).unwrap();
    fs::create_dir_all(ws_dir.path().join("threads/t1/notes/figures")).unwrap();
    fs::write(
        rev_dir.join("index.json"),
        r#"{"entries":[{"sha256":"../../../etc/passwd","ext":"svg","rel_path":"t1/a.svg","saved_unix_ms":1,"size_bytes":10}]}"#,
    )
    .unwrap();
    let rev_err =
        revert_figure_to_revision(ws_dir.path(), "t1", "a.svg", Some("../../../etc/passwd"))
            .expect_err("tampered fig-rev sha256 must be rejected");
    assert!(
        rev_err.to_string().contains("invalid figure revision hash"),
        "got: {rev_err}"
    );
}

#[test]
fn route_snippet_preserves_multiline_indentation_and_strips_note_links_cleanly() {
    let raw = "  Let $G$ be finite.\n  - Step 1: check [my trail](notes/explore-a.md).\n  - Step 2: avoid DEAD:bad-try and notes/scratch.md, then conclude.\n  End.";
    let routed = route_snippet_for_single_card(raw);
    assert!(
        routed.statement.starts_with("  Let $G$ be finite.\n"),
        "clean indented line must stay verbatim: {:?}",
        routed.statement
    );
    assert!(
        !routed.statement.contains("[my trail]("),
        "whole markdown note link must be stripped: {:?}",
        routed.statement
    );
    assert!(
        !routed.statement.contains("notes/explore-a.md")
            && !routed.statement.contains("notes/scratch.md")
            && !routed.statement.contains("DEAD:bad-try"),
        "forbidden tokens must be stripped: {:?}",
        routed.statement
    );
    assert!(
        routed.statement.contains("  - Step 1: check .")
            || routed.statement.contains("  - Step 1: check."),
        "indentation and trailing punctuation should survive: {:?}",
        routed.statement
    );
    assert!(
        routed.statement.ends_with("  End."),
        "final line must be preserved verbatim: {:?}",
        routed.statement
    );
    assert_eq!(routed.routed_tokens.len(), 3);

    // Earlier brackets (math intervals, indexing, wikilinks) on the same line must not be swallowed.
    let with_interval =
        "For $x \\in [0, 1]$ and [[other-card]], see [my trail](notes/explore-a.md).";
    let routed_interval = route_snippet_for_single_card(with_interval);
    assert!(
        routed_interval
            .statement
            .contains("For $x \\in [0, 1]$ and [[other-card]]"),
        "math interval and wikilink before a note link must survive intact: {:?}",
        routed_interval.statement
    );
    assert!(
        !routed_interval.statement.contains("notes/explore-a.md")
            && !routed_interval.statement.contains("[my trail]"),
        "note link must still be stripped: {:?}",
        routed_interval.statement
    );
}

#[test]
fn replace_or_insert_proof_section_deduplicates_trailing_proof_after_notes() {
    let body = "## Statement\n\nClaim.\n\n## Notes\n\nKeep me.\n\n## Proof\n\nOld proof.\n";
    let updated = super::validate::replace_or_insert_proof_section(body, "Proof", "New proof.");
    assert_eq!(
        updated.matches("## Proof").count(),
        1,
        "must not emit duplicate ## Proof headings: {updated:?}"
    );
    assert!(updated.contains("New proof."), "{updated:?}");
    assert!(!updated.contains("Old proof."), "{updated:?}");
    assert!(updated.contains("Keep me."), "{updated:?}");
    assert!(
        updated.find("## Proof").unwrap() < updated.find("## Notes").unwrap(),
        "new proof must sit before ## Notes: {updated:?}"
    );
}

#[test]
fn lab_symlink_confinement_oversized_revert_and_phantom_thread_guards() {
    let ws_dir = tempdir().unwrap();
    let root = ws_dir.path();
    init_workspace(root, "lab-sec", "t1", VerificationMode::Hybrid).unwrap();
    let figs_dir = root.join("threads/t1/notes/figures");
    fs::create_dir_all(&figs_dir).unwrap();

    // Seed a valid figure revision history for `good.svg`.
    let v1 = b"<svg>v1</svg>";
    let v2 = b"<svg>v2</svg>";
    let sha1 = snapshot_figure_revision(root, "t1", "good.svg", v1).unwrap();
    fs::write(figs_dir.join("good.svg"), v2).unwrap();

    // Untracked oversized figure revert must fail without evicting `good.svg` history.
    let huge = vec![b'x'; (crate::fsutil::MAX_FIGURE_BYTES as usize) + 64];
    fs::write(figs_dir.join("huge.svg"), &huge).unwrap();
    assert!(
        revert_figure_to_revision(root, "t1", "huge.svg", None).is_err(),
        "untracked oversized figure must not revert"
    );
    let revs_after = super::fig_revs::list_figure_revisions(root, "t1", "good.svg");
    assert_eq!(revs_after.len(), 1);
    assert_eq!(revs_after[0].sha256, sha1);

    // Reverting a tracked figure whose on-disk bytes were overwritten with >5 MiB still restores v1.
    fs::write(figs_dir.join("good.svg"), &huge).unwrap();
    let restored = revert_figure_to_revision(root, "t1", "good.svg", None).unwrap();
    assert_eq!(restored, sha1);
    assert_eq!(fs::read(figs_dir.join("good.svg")).unwrap(), v1);

    // Phantom thread creation via create_note must fail closed.
    let phantom_err = crate::workspace::create_note(root, "phantom-thread", "rogue")
        .expect_err("phantom thread must be rejected");
    assert!(
        phantom_err.to_string().contains("unknown thread"),
        "unexpected error: {phantom_err}"
    );
    assert!(!root.join("threads/phantom-thread").exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tempdir().unwrap();

        // Internal symlink figure must be refused by revert without clobbering target.
        let victim = root.join("project.toml");
        let victim_before = fs::read(&victim).unwrap();
        let link_fig = figs_dir.join("evil.svg");
        let _ = snapshot_figure_revision(root, "t1", "evil.svg", b"<svg>seed</svg>").unwrap();
        symlink(&victim, &link_fig).unwrap();
        let err = revert_figure_to_revision(root, "t1", "evil.svg", None)
            .expect_err("symlinked figure must be refused");
        assert!(err.to_string().contains("symlink"), "got: {err}");
        assert_eq!(fs::read(&victim).unwrap(), victim_before);

        // Symlinked `.autocrank` must fail closed in ensure_lab_dir_untracked.
        let ws2 = tempdir().unwrap();
        init_workspace(ws2.path(), "lab-sec-2", "t1", VerificationMode::Hybrid).unwrap();
        let dot_ac = ws2.path().join(".autocrank");
        if dot_ac.exists() {
            fs::remove_dir_all(&dot_ac).unwrap();
        }
        symlink(outside.path(), &dot_ac).unwrap();
        assert!(
            ensure_lab_dir_untracked(ws2.path()).is_err(),
            "symlinked .autocrank must be rejected"
        );
        assert!(!outside.path().join("lab").exists());

        // Symlinked `threads/t1/notes` must fail closed in create_note.
        let ws3 = tempdir().unwrap();
        init_workspace(ws3.path(), "lab-sec-3", "t1", VerificationMode::Hybrid).unwrap();
        let notes_dir = ws3.path().join("threads/t1/notes");
        if notes_dir.exists() {
            fs::remove_dir_all(&notes_dir).unwrap();
        }
        symlink(outside.path(), &notes_dir).unwrap();
        assert!(
            crate::workspace::create_note(ws3.path(), "t1", "escape").is_err(),
            "symlinked notes dir must be rejected"
        );
        assert!(!outside.path().join("escape.md").exists());
    }
}

#[test]
fn crystallize_plan_paths_do_not_collide_rejects_non_md_and_validates_spools_targets_controls() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "cryst-v5", "t1", VerificationMode::Hybrid).unwrap();
    let notes_dir = root.join("threads/t1/notes");
    fs::write(notes_dir.join("foo_bar.md"), "# Trail 1\n").unwrap();
    fs::write(notes_dir.join("foo-bar.md"), "# Trail 2\n").unwrap();
    fs::write(notes_dir.join("draft.tex"), "\\section{A}\n").unwrap();
    fs::create_dir_all(notes_dir.join("scripts")).unwrap();
    fs::write(notes_dir.join("scripts/p.py"), "print(1)\n").unwrap();
    create_card(root, "t1", "base", "Base claim", CardKind::Claim).unwrap();

    // Register both a pinned `autocrank` cards spool (`@core/lem1` valid in deps) and a
    // `corpus` spool (`@stacks/01MB` forbidden in deps, allowed in sources).
    let file_sha = "a".repeat(64);
    let content_hash = "b".repeat(64);
    fs::write(
        root.join("spools.toml"),
        format!(
            "[spools.core]\npack_name = \"core\"\nkind = \"autocrank\"\nfile_sha256 = \"{file_sha}\"\ncontent_hash = \"{content_hash}\"\n\n[spools.stacks]\npack_name = \"stacks\"\nkind = \"corpus\"\nfile_sha256 = \"{}\"\ncontent_hash = \"{}\"\n",
            "c".repeat(64),
            "d".repeat(64)
        ),
    )
    .unwrap();
    let pin_dir = root.join(".evidence/_spools");
    fs::create_dir_all(&pin_dir).unwrap();
    let mut core_pins = BTreeMap::new();
    core_pins.insert(
        "lem1".into(),
        crate::model::SpoolPinEntry {
            kind: "claim".into(),
            interface_hash: "e".repeat(64),
            state: "verified".into(),
            taints: Vec::new(),
            locator: String::new(),
            title: "Pinned core lemma".into(),
            waived_gap: false,
        },
    );
    fs::write(
        pin_dir.join("core.json"),
        serde_json::to_string_pretty(&crate::model::SpoolPinsFile {
            pack_name: "core".into(),
            spool_file_sha256: file_sha,
            pins: core_pins,
            suspect: BTreeMap::new(),
        })
        .unwrap(),
    )
    .unwrap();

    // 1. Distinct trails with identical slugified stems map to distinct staged-plan paths.
    let p1 = staged_plan_path(root, "t1", "foo_bar.md").unwrap();
    let p2 = staged_plan_path(root, "t1", "foo-bar.md").unwrap();
    assert_ne!(p1, p2, "foo_bar.md and foo-bar.md must not collide");

    // 2. Non-.md trails are rejected during staging and simulation.
    let ws = Workspace::load(root).unwrap();
    let non_md_err = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "draft.tex".into(),
            triage_ref: None,
            rows: vec![],
        },
    )
    .expect_err("non-.md trail must be rejected");
    assert!(non_md_err.to_string().contains(".md"), "got: {non_md_err}");

    // 3. Valid pinned `@core/lem1` cards-spool dep succeeds, while corpus/unpinned/unknown spool
    //    deps, invalid DeadEnd target, self-target, multiline/control-byte title, and invalid
    //    check_id all block.
    let ok_plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "foo_bar.md".into(),
            triage_ref: None,
            rows: vec![CrystallizeRow::CreateNew {
                slug: "uses-spool".into(),
                title: "Uses spool".into(),
                kind: CardKind::Claim,
                statement: "Follows from pinned core spool.".into(),
                proof: "By citation.".into(),
                notes: String::new(),
                deps: vec!["@core/lem1".into(), "base".into()],
                targets: vec![],
                sources: vec![],
                conventions: vec![],
                line_end: None,
            }],
        },
    )
    .unwrap();
    let ok_prev = preview_plan(&ws, &ok_plan, CrystallizeOpts::default()).unwrap();
    assert!(
        !ok_prev.has_blockers(),
        "valid pinned @core/lem1 dep should pass: {ok_prev:?}"
    );
    save_staged_plan(root, &ok_plan).unwrap();
    assert!(
        load_staged_plan(root, "t1", "foo_bar.md")
            .unwrap()
            .is_some()
    );
    assert!(
        load_staged_plan(root, "t1", "foo-bar.md")
            .unwrap()
            .is_none()
    );

    // 3b. Legacy pre-upgrade `{thread}--{stem}.json` plan loads/dismisses ONLY for matching trail.
    let legacy_path = root.join(".autocrank/lab/crystallize/t1--foo-bar.json");
    let mut legacy_plan = ok_plan.clone();
    legacy_plan.trail_file = "foo-bar.md".into();
    fs::write(
        &legacy_path,
        serde_json::to_vec_pretty(&legacy_plan).unwrap(),
    )
    .unwrap();
    assert!(
        load_staged_plan(root, "t1", "foo-bar.md")
            .unwrap()
            .is_some(),
        "matching legacy staged plan must still load"
    );
    assert!(dismiss_staged_plan(root, "t1", "foo-bar.md").unwrap());
    assert!(!legacy_path.exists());

    let bad_plan = stage_plan_from_draft(
        &ws,
        CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "foo-bar.md".into(),
            triage_ref: None,
            rows: vec![
                CrystallizeRow::CreateNew {
                    slug: "bad-card".into(),
                    title: "Line1\nLine2\x1b".into(),
                    kind: CardKind::DeadEnd,
                    statement: "Bad\0stmt".into(),
                    proof: String::new(),
                    notes: String::new(),
                    deps: vec![
                        "@nope/01MB".into(),
                        "@stacks/01MB".into(),
                        "@core/unpinned".into(),
                    ],
                    targets: vec!["bad-card".into(), "missing-card".into()],
                    sources: vec![],
                    conventions: vec![],
                    line_end: None,
                },
                CrystallizeRow::AttachCheck {
                    target_slug: "base".into(),
                    source_script: "notes/scripts/p.py".into(),
                    dest_name: "p.py".into(),
                    check_id: "Bad ID!".into(),
                    kind: CheckKind::Sanity,
                    description: "ok".into(),
                },
            ],
        },
    )
    .unwrap();
    let bad_prev = preview_plan(&ws, &bad_plan, CrystallizeOpts::default()).unwrap();
    assert!(bad_prev.has_blockers());
    let b0 = bad_prev.rows[0].blockers.join(" | ");
    assert!(b0.contains("single line"), "expected single line: {b0}");
    assert!(b0.contains("control byte"), "expected control byte: {b0}");
    assert!(
        b0.contains("unknown spool mount"),
        "expected spool mount: {b0}"
    );
    assert!(
        b0.contains("corpus spool"),
        "expected corpus spool rejection in deps: {b0}"
    );
    assert!(
        b0.contains("unpinned spool item"),
        "expected unpinned spool item rejection in deps: {b0}"
    );
    assert!(b0.contains("reference self"), "expected self target: {b0}");
    assert!(
        b0.contains("unknown target card"),
        "expected unknown target: {b0}"
    );
    let b1 = bad_prev.rows[1].blockers.join(" | ");
    assert!(
        b1.contains("invalid check id"),
        "expected invalid check id: {b1}"
    );
}
