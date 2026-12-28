use super::stage::check_stageable_path;
use super::status::{
    classify_fetch_failure, display_remote_url, list_commits_range, quick_sync_indicator_async,
};
use super::*;
use crate::model::{
    CardKind, CheckKind, CheckReceipt, RefereeRecord, RefereeVerdict, StatementAction,
    StatementHistoryEntry, VerificationMode,
};
use crate::workspace::{add_shared_convention, create_card, init_workspace};
use crate::workspace_ops::lock_card_statement;
use chrono::Utc;

async fn git_sync_test_cmd(dir: &Path, args: &[&str]) {
    let out = run_git_ok(dir, args, None).await.unwrap();
    let _ = out;
}

async fn setup_pair_clones() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let bare = root.path().join("origin.git");
    let alice = root.path().join("alice");
    let bob = root.path().join("bob");
    fs::create_dir_all(&bare).unwrap();
    git_sync_test_cmd(&bare, &["init", "--bare", "-b", "main"]).await;

    init_workspace(&alice, "team-math", "main", VerificationMode::Informal).unwrap();
    create_card(&alice, "main", "c1", "Base Lemma", CardKind::Claim).unwrap();
    git_sync_test_cmd(&alice, &["init", "-b", "main"]).await;
    git_sync_test_cmd(&alice, &["config", "user.name", "Alice"]).await;
    git_sync_test_cmd(&alice, &["config", "user.email", "alice@example.com"]).await;
    git_sync_test_cmd(&alice, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
    git_sync_test_cmd(&alice, &["add", "."]).await;
    git_sync_test_cmd(&alice, &["commit", "-m", "init"]).await;
    git_sync_test_cmd(&alice, &["push", "-u", "origin", "main"]).await;

    git_sync_test_cmd(
        root.path(),
        &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
    )
    .await;
    git_sync_test_cmd(&bob, &["config", "user.name", "Bob"]).await;
    git_sync_test_cmd(&bob, &["config", "user.email", "bob@example.com"]).await;
    (root, bare, alice, bob)
}

#[test]
fn sync_auto_merges_adjacent_conventions_skips_secrets_and_computes_changelog() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;

        // Alice adds symbol `alpha` and creates card `alice-lem`
        add_shared_convention(&alice, "alpha", "$\\alpha$", "Alice symbol.", None, None).unwrap();
        create_card(&alice, "main", "alice-lem", "Alice Lemma", CardKind::Claim).unwrap();
        // Alice also drops a secret `.env`, an unignored `secret.key`, and a stray PDF — Sync MUST skip all of them!
        fs::write(alice.join(".env"), "OPENAI_API_KEY=sk-secret\n").unwrap();
        fs::write(alice.join("secret.key"), "PRIVATE KEY\n").unwrap();
        fs::write(alice.join("big-book.pdf"), b"%PDF-1.4\nbook\n").unwrap();

        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: true,
            ..Default::default()
        };
        let res_a = run_sync(&alice, &opts).await.unwrap();
        let SyncOutcome::Synced {
            pushed,
            skipped_files,
            ..
        } = res_a
        else {
            panic!("expected clean Alice sync");
        };
        assert!(pushed);
        assert!(skipped_files.iter().any(|(p, _)| p == "secret.key"));
        assert!(skipped_files.iter().any(|(p, _)| p == "big-book.pdf"));

        // Bob concurrently adds adjacent symbol `beta` and card `bob-lem`
        add_shared_convention(&bob, "beta", "$\\beta$", "Bob symbol.", None, None).unwrap();
        create_card(&bob, "main", "bob-lem", "Bob Lemma", CardKind::Claim).unwrap();

        let res_b = run_sync(&bob, &opts).await.unwrap();
        let SyncOutcome::Synced {
            pushed,
            auto_resolved,
            changelog,
            ..
        } = res_b
        else {
            panic!("expected clean Bob sync with auto-merged conventions.toml");
        };
        assert!(pushed);
        assert!(auto_resolved.iter().any(|p| p == "conventions.toml"));
        assert!(
            changelog
                .added_cards
                .iter()
                .any(|c| c.starts_with("main/alice-lem"))
        );
        assert!(
            changelog
                .added_conventions
                .iter()
                .any(|c| c == "shared/alpha")
        );

        // Verify both symbols survived cleanly and `.env` was never pushed to origin!
        let ws_b = Workspace::load(&bob).unwrap();
        assert!(ws_b.conventions.symbols.contains_key("alpha"));
        assert!(ws_b.conventions.symbols.contains_key("beta"));
        assert!(!bob.join(".env").exists());
        assert!(!bob.join("secret.key").exists());
        assert!(!bob.join("big-book.pdf").exists());
    });
}

#[test]
fn sync_handles_card_conflict_resolve_and_abort_cleanly() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: true,
            ..Default::default()
        };

        // Both rewrite the same proof line in `c1.md`
        let a_c1 = alice.join("threads/main/cards/c1.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Write the proof here", "Alice's cohomology proof"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        let b_c1 = bob.join("threads/main/cards/c1.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Bob's spectral sequence proof"),
        )
        .unwrap();

        // 1. Bob hits conflict -> test clean --abort unwinds synthetic auto-commit!
        let res_conflict = run_sync(&bob, &opts).await.unwrap();
        let SyncOutcome::Conflicts { conflicts, .. } = res_conflict else {
            panic!("expected card conflict");
        };
        assert!(
            conflicts
                .iter()
                .any(|c| c.path == "threads/main/cards/c1.md")
        );
        assert!(bob.join(".git/MERGE_HEAD").is_file());

        let (ours_v, theirs_v, _) = read_conflict_versions(&bob, "threads/main/cards/c1.md")
            .await
            .unwrap();
        assert!(ours_v.unwrap().contains("Bob's spectral sequence proof"));
        assert!(theirs_v.unwrap().contains("Alice's cohomology proof"));

        // Touch a file during MERGE_HEAD and prove abort_sync STILL succeeds without exit 128!
        fs::write(bob.join("README.md"), "# touched during merge\n").unwrap();
        abort_sync(&bob).await.unwrap();
        assert!(!bob.join(".git/MERGE_HEAD").exists());
        // Bob's local edit to c1.md is preserved cleanly as unstaged work!
        assert!(
            fs::read_to_string(&b_c1)
                .unwrap()
                .contains("Bob's spectral sequence proof")
        );

        // 2. Re-run sync, resolve keeping mine, and complete sync!
        let _ = git_sync_test_cmd(&bob, &["checkout", "--", "README.md"]).await;
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Conflicts { .. }
        ));
        resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
            .await
            .unwrap();
        let res_done = run_sync(&bob, &opts).await.unwrap();
        assert!(matches!(res_done, SyncOutcome::Synced { pushed: true, .. }));
        assert!(!bob.join(".git/MERGE_HEAD").exists());
    });
}

#[test]
fn sync_blocks_broken_lock_by_default_and_annotates_override_without_blocking_others() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let base_opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: true,
            ..Default::default()
        };

        // Alice locks c1 and pushes
        let ws_a = Workspace::load(&alice).unwrap();
        lock_card_statement(&ws_a, "main", "c1", false).unwrap();
        assert!(matches!(
            run_sync(&alice, &base_opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Alice mutates c1 statement -> default sync MUST fail!
        let a_c1 = alice.join("threads/main/cards/c1.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("## Statement\n", "## Statement\n\nWeakened statement.\n"),
        )
        .unwrap();
        let lock_err = run_sync(&alice, &base_opts).await.unwrap_err().to_string();
        assert!(
            lock_err.contains("c1") && lock_err.to_ascii_lowercase().contains("lock"),
            "expected broken-lock refusal, got: {lock_err}"
        );

        // With --allow-broken-lock -> succeeds and annotates the commit message!
        let override_opts = SyncOptions {
            allow_broken_lock: true,
            skip_source_fetch: true,
            pull_default_into_branch: true,
            ..Default::default()
        };
        let SyncOutcome::Synced {
            committed_message,
            pushed,
            ..
        } = run_sync(&alice, &override_opts).await.unwrap()
        else {
            panic!("expected override sync to succeed");
        };
        assert!(pushed);
        assert!(
            committed_message
                .unwrap()
                .contains("Override: --allow-broken-lock")
        );

        // Bob edits unrelated card `c2` and runs normal sync WITHOUT --allow-broken-lock -> MUST NOT be deadlocked!
        create_card(&bob, "main", "c2", "Bob Unrelated Card", CardKind::Claim).unwrap();
        let SyncOutcome::Synced {
            pushed, warnings, ..
        } = run_sync(&bob, &base_opts).await.unwrap()
        else {
            panic!(
                "expected Bob's unrelated sync not to be deadlocked by Alice's remote broken lock"
            );
        };
        assert!(pushed);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("main/c1") && w.contains("broken statement lock"))
        );
    });
}

#[test]
fn sync_on_shared_feature_branch_merges_origin_branch_and_origin_main() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: true,
            ..Default::default()
        };

        // Alice creates feature branch `feat` and pushes it
        git_sync_test_cmd(&alice, &["checkout", "-b", "feat"]).await;
        create_card(&alice, "main", "f1", "Feat 1", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced {
                branch,
                pushed: true,
                ..
            } if branch == "feat"
        ));

        // Bob checks out `feat`, adds `f2`; meanwhile Alice adds `f3` on `feat` AND pushes `m1` on `main`!
        git_sync_test_cmd(&bob, &["fetch", "origin"]).await;
        git_sync_test_cmd(&bob, &["checkout", "-b", "feat", "origin/feat"]).await;
        create_card(&bob, "main", "f2", "Feat 2", CardKind::Claim).unwrap();

        create_card(&alice, "main", "f3", "Feat 3", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        git_sync_test_cmd(&alice, &["checkout", "main"]).await;
        create_card(&alice, "main", "m1", "Main 1", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob syncs on `feat` -> pulls BOTH `origin/feat` (`f3`) AND `origin/main` (`m1`) and pushes `origin/feat`!
        let SyncOutcome::Synced {
            branch,
            pushed,
            changelog,
            ..
        } = run_sync(&bob, &opts).await.unwrap()
        else {
            panic!("expected Bob's shared feature branch sync to succeed");
        };
        assert_eq!(branch, "feat");
        assert!(pushed);
        assert!(
            changelog
                .added_cards
                .iter()
                .any(|c| c.starts_with("main/f3"))
        );
        assert!(
            changelog
                .added_cards
                .iter()
                .any(|c| c.starts_with("main/m1"))
        );
    });
}

#[test]
fn upstream_probe_status_overlap_indicator_and_remote_url_sanitization() {
    assert_eq!(
        display_remote_url("git@github.com:ptem/shimura-cards.git"),
        ("github.com/ptem/shimura-cards".into(), "SSH".into())
    );
    assert_eq!(
        display_remote_url("https://x-access-token:ghp_secret123@github.com/ptem/shimura.git"),
        ("github.com/ptem/shimura".into(), "HTTPS".into())
    );
    assert_eq!(
        display_remote_url("https://alice@uni.edu:ghp_s@cret123@github.com/ptem/shimura.git"),
        ("github.com/ptem/shimura".into(), "HTTPS".into())
    );
    assert_eq!(
        display_remote_url("ssh://alice@uni.edu:p@ss@git.example.org:2222/team/math.git"),
        ("git.example.org:2222/team/math".into(), "SSH".into())
    );
    let scrubbed = redact_url_credentials(
        "fatal: Authentication failed for 'https://alice@uni.edu:ghp_s@cret@github.com/org/repo.git/' (contact alice@uni.edu or https://example.com/@org/notes)",
    );
    assert!(
        !scrubbed.contains("ghp_s@cret"),
        "secret leaked: {scrubbed}"
    );
    assert!(
        scrubbed.contains("'https://github.com/org/repo.git/'"),
        "host/path damaged: {scrubbed}"
    );
    assert!(
        scrubbed.contains("contact alice@uni.edu"),
        "non-URL email should be preserved: {scrubbed}"
    );
    assert!(
        scrubbed.contains("https://example.com/@org/notes"),
        "path @ segment should be preserved: {scrubbed}"
    );
    let (ssh_sum, ssh_hint) =
        classify_fetch_failure("SSH", "git@github.com: Permission denied (publickey).");
    assert!(ssh_sum.contains("SSH"));
    assert!(ssh_hint.unwrap().contains("ssh-add"));

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            ..Default::default()
        };

        assert_eq!(
            quick_sync_indicator_async(&bob).await,
            SyncNavIndicator::Clean
        );

        // Alice edits c1 AND adds a convention, then pushes
        let a_c1 = alice.join("threads/main/cards/c1.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Proof", "Proof\n\nAlice edit"),
        )
        .unwrap();
        add_shared_convention(&alice, "alpha", "$\\alpha$", "Alice symbol", None, None).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob edits c1 AND adds a disjoint convention locally
        let b_c1 = bob.join("threads/main/cards/c1.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Proof", "Proof\n\nBob edit"),
        )
        .unwrap();
        add_shared_convention(&bob, "beta", "$\\beta$", "Bob symbol", None, None).unwrap();

        // Read-only probe_upstream fetches origin refs cleanly without touching Bob's edits
        let probe = probe_upstream(&bob).await;
        assert!(probe.ok, "expected probe ok, got {:?}", probe);
        assert_eq!(
            quick_sync_indicator_async(&bob).await,
            SyncNavIndicator::Behind(1)
        );

        let st = get_sync_status(&bob).await;
        assert!(st.has_origin);
        assert!(st.has_remote_branch);
        assert_eq!(st.behind_count, 1);
        assert_eq!(st.incoming_commits.len(), 1);
        assert!(
            st.overlap_paths
                .iter()
                .any(|p| p == "threads/main/cards/c1.md"),
            "expected overlap on c1.md, got {:?}",
            st.overlap_paths
        );
        assert!(
            !st.overlap_paths.iter().any(|p| p == "conventions.toml"),
            "auto-merged conventions.toml must not trigger conflict overlap warning"
        );

        // Credentialed remote URL must never leak secrets in SyncStatus, probe_upstream, or run_sync errors.
        run_git_ok(
            &bob,
            &[
                "remote",
                "set-url",
                "origin",
                "https://alice@uni.edu:ghp_topsecret@127.0.0.1:1/org/repo.git",
            ],
            None,
        )
        .await
        .unwrap();
        let st_cred = get_sync_status(&bob).await;
        assert!(
            !st_cred
                .origin_url
                .as_deref()
                .unwrap_or("")
                .contains("ghp_topsecret")
        );
        assert!(
            !st_cred
                .origin_display
                .as_deref()
                .unwrap_or("")
                .contains("ghp_topsecret")
        );
        let bad_probe = probe_upstream(&bob).await;
        assert!(!bad_probe.ok);
        assert!(
            !bad_probe
                .detail
                .as_deref()
                .unwrap_or("")
                .contains("ghp_topsecret"),
            "probe_upstream leaked secret in detail: {:?}",
            bad_probe.detail
        );
        let fetch_err = run_sync(&bob, &opts).await.unwrap_err().to_string();
        assert!(
            !fetch_err.contains("ghp_topsecret"),
            "run_sync leaked secret in fetch error: {fetch_err}"
        );
    });
}

#[test]
fn sync_locked_definition_enforces_broken_lock_and_evidence_parse_errors_fail_closed() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            ..Default::default()
        };

        // 1. Alice creates and locks a `definition` card and pushes.
        crate::workspace::create_card(
            &alice,
            "main",
            "def-ring",
            "Admissible ring",
            crate::model::CardKind::Definition,
        )
        .unwrap();
        let ws_a = crate::workspace::Workspace::load(&alice).unwrap();
        crate::workspace_ops::lock_card_statement(&ws_a, "main", "def-ring", false).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob pulls the locked definition, then mutates its body -> sync MUST refuse push
        // (previously broken_locks_in_ref miscomputed Definition hashes and skipped the gate).
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));
        let bob_def = bob.join("threads/main/cards/def-ring.md");
        let orig_def = fs::read_to_string(&bob_def).unwrap();
        fs::write(
            &bob_def,
            orig_def.replace("Give the precise setup", "Quietly altered definition"),
        )
        .unwrap();
        let res_broken = run_sync(&bob, &opts).await;
        assert!(
            res_broken.is_err(),
            "breaking a locked definition must block sync without --allow-broken-lock, got {res_broken:?}"
        );
        let err_msg = format!("{:#}", res_broken.unwrap_err());
        assert!(
            err_msg.contains("def-ring") || err_msg.contains("lock"),
            "expected broken-lock error message, got: {err_msg}"
        );
        fs::write(&bob_def, &orig_def).unwrap();

        // 2. Forward-compatible extra fields on EvidenceFile survive sync, while corrupt JSON
        // yields a Conflict (never `git rm`) and `resolve_sync_conflict(..., Mine)` keeps ours.
        let alice_ev = alice.join(".evidence/main/c1.json");
        fs::create_dir_all(alice_ev.parent().unwrap()).unwrap();
        fs::write(
            &alice_ev,
            "{\n  \"checks\": {},\n  \"referee\": null,\n  \"human_signoff\": null,\n  \"future_history\": [{\"v\": 1}]\n}\n",
        )
        .unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));
        let bob_ev_path = bob.join(".evidence/main/c1.json");
        let bob_ev: EvidenceFile =
            serde_json::from_str(&fs::read_to_string(&bob_ev_path).unwrap()).unwrap();
        assert!(bob_ev.extra.contains_key("future_history"));

        // Now Alice pushes corrupt JSON via raw git while Bob edits locked_statement_hash
        // cleanly -> Bob's sync must conflict instead of deleting, and resolve Mine must
        // preserve Bob's valid JSON.
        fs::write(&alice_ev, "{ invalid json").unwrap();
        run_git_ok(&alice, &["add", ".evidence/main/c1.json"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["commit", "-m", "corrupt evidence"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "main"], None)
            .await
            .unwrap();
        let ws_b = crate::workspace::Workspace::load(&bob).unwrap();
        crate::workspace_ops::lock_card_statement(&ws_b, "main", "c1", false).unwrap();
        let bob_valid = fs::read_to_string(&bob_ev_path).unwrap();
        let res_corrupt = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(res_corrupt, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == ".evidence/main/c1.json")),
            "expected conflict on corrupt remote evidence JSON, got {res_corrupt:?}"
        );
        let msg = resolve_sync_conflict(&bob, ".evidence/main/c1.json", ConflictSide::Mine)
            .await
            .unwrap();
        assert!(
            msg.contains("Kept your version"),
            "expected Mine version kept, got: {msg}"
        );
        assert!(bob_ev_path.is_file());
        assert_eq!(fs::read_to_string(&bob_ev_path).unwrap(), bob_valid);
        // Resuming sync after resolving `.evidence/` conflict must complete instead of looping!
        let res_after = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(res_after, SyncOutcome::Synced { pushed: true, .. }),
            "expected resolved `.evidence/` conflict to complete sync, got {res_after:?}"
        );
        assert!(!bob.join(".git/MERGE_HEAD").exists());
        assert_eq!(fs::read_to_string(&bob_ev_path).unwrap(), bob_valid);
    });
}

#[test]
fn sync_conflict_resume_merges_both_changed_evidence_history() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("origin.git");
        let alice = dir.path().join("alice");
        let bob = dir.path().join("bob");
        fs::create_dir_all(&bare).unwrap();
        run_git_ok(&bare, &["init", "--bare", "-b", "main"], None)
            .await
            .unwrap();

        init_workspace(&alice, "demo", "main", VerificationMode::Hybrid).unwrap();
        create_card(&alice, "main", "c1", "Card 1", CardKind::Claim).unwrap();
        fs::write(
            alice.join("threads/main/cards/c1.md"),
            "+++\ntitle = \"Card 1\"\n+++\n\n## Statement\n\nOriginal statement.\n\n## Proof\n\nOriginal proof.\n",
        )
        .unwrap();
        let ws_a0 = crate::workspace::Workspace::load(&alice).unwrap();
        let mut base_ev = EvidenceFile::default();
        base_ev.checks.insert(
            "a_chk".into(),
            CheckReceipt {
                check_id: "a_chk".into(),
                kind: CheckKind::Sanity,
                claim_hash: "H0".into(),
                file_hash: "F0".into(),
                passed: true,
                exit_code: 0,
                duration_ms: 10,
                ran_at: Utc::now(),
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        ws_a0.save_evidence("main", "c1", &base_ev).unwrap();

        run_git_ok(&alice, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.email", "alice@test"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["add", "."], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "initial"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["remote", "add", "origin", bare.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
            .await
            .unwrap();

        run_git_ok(
            dir.path(),
            &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob, &["config", "user.name", "Bob"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["config", "user.email", "bob@test"], None)
            .await
            .unwrap();

        // Both Alice and Bob edit the same line of c1.md (causing a card conflict) AND both
        // update disjoint regions of .evidence/main/c1.json (Alice updates checks.a_chk,
        // Bob appends statement_history) so Git text-merges .evidence/main/c1.json cleanly!
        let alice_card = alice.join("threads/main/cards/c1.md");
        let bob_card = bob.join("threads/main/cards/c1.md");
        fs::write(
            &alice_card,
            fs::read_to_string(&alice_card)
                .unwrap()
                .replace("Original proof.", "Alice proof edit."),
        )
        .unwrap();
        let ws_a1 = crate::workspace::Workspace::load(&alice).unwrap();
        let mut ev_a = ws_a1.load_evidence("main", "c1");
        ev_a.checks.get_mut("a_chk").unwrap().duration_ms = 55;
        ev_a.append_referee_history(
            &RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: "HA".into(),
                reviewer: "driver:alice-ref".into(),
                driver: Some("alice-ref".into()),
                model: None,
                model_family: None,
                effort: None,
                notes: "Gaps: Alice gap.".into(),
                recorded_at: Utc::now(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            },
            Some("SA".into()),
            None,
        );
        ws_a1.save_evidence("main", "c1", &ev_a).unwrap();
        let opts = SyncOptions::default();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        fs::write(
            &bob_card,
            fs::read_to_string(&bob_card)
                .unwrap()
                .replace("Original proof.", "Bob proof edit."),
        )
        .unwrap();
        let ws_b1 = crate::workspace::Workspace::load(&bob).unwrap();
        let mut ev_b = ws_b1.load_evidence("main", "c1");
        ev_b.append_statement_history(StatementHistoryEntry {
            from_statement_hash: None,
            to_statement_hash: "SB".into(),
            recorded_at: Utc::now(),
            action: StatementAction::Lock,
            reason: None,
            fidelity: None,
            git_sha: None,
        });
        ws_b1.save_evidence("main", "c1", &ev_b).unwrap();

        // First sync pauses on c1.md conflict.
        let paused = run_sync(&bob, &opts).await.unwrap();
        assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
        assert!(bob.join(".git/MERGE_HEAD").is_file());

        // Resolve c1.md conflict and resume sync -> semantic 3-way evidence merge MUST still
        // run on both_changed `.evidence/main/c1.json`, preserving BOTH Alice's referee_history
        // and Bob's statement_history!
        resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
            .await
            .unwrap();
        let resumed = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(resumed, SyncOutcome::Synced { .. }),
            "expected clean resume sync, got {resumed:?}"
        );
        let ws_b2 = crate::workspace::Workspace::load(&bob).unwrap();
        let merged_ev = ws_b2.load_evidence("main", "c1");
        assert_eq!(merged_ev.referee_history.len(), 1);
        assert_eq!(merged_ev.referee_history[0].claim_hash, "HA");
        assert_eq!(merged_ev.statement_history.len(), 1);
        assert_eq!(merged_ev.statement_history[0].to_statement_hash, "SB");
    });
}

#[test]
fn sync_allows_tracked_transcripts_and_skips_non_pdf_hydration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "sync-nonarxiv", "main", VerificationMode::Informal)
        .unwrap();
    let tr = root.join("library/transcripts/lect1.md");
    fs::create_dir_all(tr.parent().unwrap()).unwrap();
    fs::write(&tr, "=== SLIDE 1 ===\nHello\n").unwrap();
    assert!(
        check_stageable_path(root, "library/transcripts/lect1.md", true).is_ok(),
        "library/transcripts/*.md must be in the sync auto-stage allowlist"
    );

    // ExternalRef with an HTML landing URL and no PDF blob must NOT trigger hydration warnings or missing_local_pdfs
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("stacks-project"),
            kind: crate::model::SourceKind::Reference,
            citation: "The Stacks Project",
            doi: None,
            url: Some("https://stacks.math.columbia.edu"),
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut changelog = SyncChangelog::default();
    rt.block_on(hydrate_new_sources_readonly(root, &mut changelog));
    assert!(changelog.hydrated_sources.is_empty());
    assert!(changelog.hydrate_warnings.is_empty());
    assert!(changelog.missing_local_pdfs.is_empty());
}

#[test]
fn sync_stage0_semantic_toml_conflict_stays_paused_on_blind_resume_and_exposes_diffs() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");

        run_git_ok(
            tmp.path(),
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        crate::workspace::init_workspace(&alice, "stage0-sync", "main", VerificationMode::Informal)
            .unwrap();
        run_git_ok(&alice, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.email", "alice@example.org"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["remote", "add", "origin", origin.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        crate::library::add_reference_source(
            &alice,
            &crate::library::ManualSourceOpts {
                id: Some("hart"),
                kind: crate::model::SourceKind::Book,
                citation: "Hartshorne (1977)",
                doi: None,
                url: Some("https://example.org/h"),
                identifier: Some("ISBN-1"),
                ref_note: Some("Initial note"),
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "seed"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "HEAD"], None)
            .await
            .unwrap();

        run_git_ok(
            tmp.path(),
            &["clone", origin.to_str().unwrap(), bob.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob, &["config", "user.name", "Bob"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["config", "user.email", "bob@example.org"], None)
            .await
            .unwrap();

        // Alice updates citation & syncs; Bob updates ref_note on same `[sources.hart]` table
        crate::library::edit_library_source(
            &alice,
            "hart",
            &crate::library::EditSourceOpts {
                citation: Some("Hartshorne, GTM 52 (1977)"),
                ..Default::default()
            },
        )
        .unwrap();
        let opts = SyncOptions {
            allow_broken_lock: false,
            pull_default_into_branch: false,
            pull_only: false,
            skip_source_fetch: true,
        };
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));

        crate::library::edit_library_source(
            &bob,
            "hart",
            &crate::library::EditSourceOpts {
                ref_note: Some("Bob updated note"),
                ..Default::default()
            },
        )
        .unwrap();
        let first = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(first, SyncOutcome::Conflicts { .. }),
            "expected semantic conflict pause, got {first:?}"
        );

        // 1. `/sync` Mine/Theirs reader must fall back to HEAD / MERGE_HEAD for stage-0 conflicts
        let (ours, theirs, _) = read_conflict_versions(&bob, "library/index.toml")
            .await
            .unwrap();
        assert!(
            ours.as_deref()
                .is_some_and(|s| s.contains("Bob updated note")),
            "expected Mine content via HEAD fallback, got {ours:?}"
        );
        assert!(
            theirs
                .as_deref()
                .is_some_and(|s| s.contains("Hartshorne, GTM 52 (1977)")),
            "expected Theirs content via MERGE_HEAD fallback, got {theirs:?}"
        );

        // 2. Blind second `run_sync` without resolving MUST stay paused (never silently commit/push!)
        let second = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(second, SyncOutcome::Conflicts { .. }),
            "blind resume must stay paused on unresolved stage-0 conflict, got {second:?}"
        );
        assert!(bob.join(".git/MERGE_HEAD").is_file());

        // 3. Explicit resolution via `resolve_sync_conflict` clears the pause and completes sync cleanly
        resolve_sync_conflict(&bob, "library/index.toml", ConflictSide::Theirs)
            .await
            .unwrap();
        let third = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(third, SyncOutcome::Synced { .. }),
            "expected clean sync after resolving stage-0 conflict, got {third:?}"
        );
    });
}

#[test]
fn secret_blocklist_is_case_insensitive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for rel in [
        "threads/main/notes/SECRET.KEY",
        "threads/main/notes/CERT.PEM",
        "threads/main/notes/KEYSTORE.P12",
        "threads/main/notes/.ENV",
        "threads/main/notes/.ENV.LOCAL",
        "DRIVERS.TOML",
        "threads/main/notes/BUILD.LOG",
    ] {
        assert!(
            check_stageable_path(root, rel, true).is_err(),
            "expected {rel} to be blocked regardless of case"
        );
    }
}

#[test]
fn sync_refuses_prestaged_secrets_and_skipped_tracked_files() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: false,
            ..Default::default()
        };

        // 1. Pre-staged `.env` must block fresh sync before any commit/push.
        fs::write(alice.join(".env"), "API_KEY=super-secret\n").unwrap();
        run_git_ok(&alice, &["add", "-f", ".env"], None)
            .await
            .unwrap();
        let err = run_sync(&alice, &opts).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains(".env") && msg.contains("git reset HEAD --"),
            "expected pre-staged secret refusal, got: {msg}"
        );
        run_git_ok(&alice, &["reset", "HEAD", "--", ".env"], None)
            .await
            .unwrap();
        fs::remove_file(alice.join(".env")).unwrap();

        // 2. Uncommitted edit to a tracked excluded file (`.pem`) must block sync.
        fs::write(alice.join("cert.pem"), "v1\n").unwrap();
        run_git_ok(&alice, &["add", "-f", "cert.pem"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["commit", "-m", "track cert"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "main"], None)
            .await
            .unwrap();
        fs::write(alice.join("cert.pem"), "v2-dirty\n").unwrap();
        let err_tracked = run_sync(&alice, &opts).await.unwrap_err();
        assert!(
            format!("{err_tracked:#}").contains("tracked excluded file"),
            "expected tracked excluded file refusal, got: {err_tracked:#}"
        );
        run_git_ok(&alice, &["checkout", "--", "cert.pem"], None)
            .await
            .unwrap();

        // 3. Pre-staged `.env` during a merge pause must refuse to finalize merge commit.
        let a_c1 = alice.join("threads/main/cards/c1.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Write the proof here", "Alice proof v2"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        let b_c1 = bob.join("threads/main/cards/c1.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Bob proof v2"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Conflicts { .. }
        ));
        resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Mine)
            .await
            .unwrap();
        fs::write(bob.join(".env"), "SECRET=1\n").unwrap();
        run_git_ok(&bob, &["add", "-f", ".env"], None)
            .await
            .unwrap();
        let err_resume = run_sync(&bob, &opts).await.unwrap_err();
        assert!(
            format!("{err_resume:#}").contains(".env"),
            "expected merge-resume refusal on pre-staged secret, got: {err_resume:#}"
        );
        assert!(bob.join(".git/MERGE_HEAD").is_file());
    });
}

#[test]
fn sync_post_merge_check_resume_stages_working_tree_repairs() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: false,
            ..Default::default()
        };

        // Seed a helper card on both clones.
        create_card(&alice, "main", "helper", "Helper lemma", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));

        // Alice adds `c2` depending on `helper` and pushes.
        create_card(&alice, "main", "c2", "Follow-up theorem", CardKind::Claim).unwrap();
        let a_c2 = alice.join("threads/main/cards/c2.md");
        fs::write(
            &a_c2,
            fs::read_to_string(&a_c2)
                .unwrap()
                .replace("deps = []", "deps = [\"helper\"]"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob deletes `helper` locally -> merge succeeds in Git but fails post-merge structural check!
        fs::remove_file(bob.join("threads/main/cards/helper.md")).unwrap();
        let paused = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(paused, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == "(post-merge check)")),
            "expected post-merge structural pause, got {paused:?}"
        );
        assert!(bob.join(".git/MERGE_HEAD").is_file());

        // Bob fixes `c2.md` on disk WITHOUT running `git add`, then resumes `run_sync`.
        let b_c2 = bob.join("threads/main/cards/c2.md");
        fs::write(
            &b_c2,
            fs::read_to_string(&b_c2)
                .unwrap()
                .replace("deps = [\"helper\"]", "deps = []"),
        )
        .unwrap();
        let resumed = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
            "expected repaired post-merge check to sync cleanly, got {resumed:?}"
        );
        // The committed tree (not just working tree) MUST carry the repaired `deps = []`!
        let committed_c2 = run_git_ok(&bob, &["show", "HEAD:threads/main/cards/c2.md"], None)
            .await
            .unwrap();
        assert!(
            committed_c2.contains("deps = []"),
            "expected repaired c2.md in merge commit, got:\n{committed_c2}"
        );
        let status_after = run_git_ok(&bob, &["status", "--porcelain"], None)
            .await
            .unwrap();
        assert!(
            status_after.trim().is_empty(),
            "expected clean working tree after repair sync, got:\n{status_after}"
        );
    });
}

#[test]
fn sync_binary_and_delete_modify_conflicts_preserve_bytes_and_block_non_conflicts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            skip_source_fetch: true,
            pull_default_into_branch: false,
            ..Default::default()
        };

        // Seed a compiled binary PDF note and a deletable card on both clones.
        let pdf_rel = "threads/main/notes/paper.pdf";
        let base_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeBASE".to_vec();
        let alice_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeALICE-THEIRS".to_vec();
        let bob_bytes: Vec<u8> = b"%PDF-1.4\n\x00\x80\xff\xfeBOB-MINE".to_vec();
        fs::create_dir_all(alice.join("threads/main/notes")).unwrap();
        fs::write(alice.join(pdf_rel), &base_bytes).unwrap();
        create_card(&alice, "main", "c-del", "Deletable card", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));

        // Alice updates both the binary PDF and `c-del.md`, then pushes.
        fs::write(alice.join(pdf_rel), &alice_bytes).unwrap();
        let a_del = alice.join("threads/main/cards/c-del.md");
        fs::write(
            &a_del,
            fs::read_to_string(&a_del)
                .unwrap()
                .replace("Write the proof here", "Alice edited before delete"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob writes conflicting binary PDF bytes and deletes `c-del.md` (`DU` conflict).
        fs::write(bob.join(pdf_rel), &bob_bytes).unwrap();
        fs::remove_file(bob.join("threads/main/cards/c-del.md")).unwrap();

        let first = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(first, SyncOutcome::Conflicts { .. }),
            "expected binary + DU conflict pause, got {first:?}"
        );

        // `read_conflict_versions` surfaces binary label without panicking.
        let (ours_lbl, theirs_lbl, _) = read_conflict_versions(&bob, pdf_rel).await.unwrap();
        assert!(ours_lbl.unwrap().contains("binary file"));
        assert!(theirs_lbl.unwrap().contains("binary file"));

        // Blind resume WITHOUT resolving MUST stay paused for both binary and DU conflicts!
        let blind = run_sync(&bob, &opts).await.unwrap();
        let SyncOutcome::Conflicts {
            conflicts: blind_c, ..
        } = blind
        else {
            panic!("blind resume must stay paused on binary + DU conflicts");
        };
        assert!(blind_c.iter().any(|c| c.path == pdf_rel));
        assert!(
            blind_c
                .iter()
                .any(|c| c.path == "threads/main/cards/c-del.md")
        );

        // `resolve_sync_conflict` MUST reject `.git/config` and unrelated non-conflicted paths!
        let git_err = resolve_sync_conflict(&bob, ".git/config", ConflictSide::Theirs)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            git_err.contains(".git"),
            "expected `.git/` rejection, got: {git_err}"
        );
        let non_conf_err =
            resolve_sync_conflict(&bob, "threads/main/cards/c1.md", ConflictSide::Theirs)
                .await
                .unwrap_err()
                .to_string();
        assert!(
            non_conf_err.contains("not an active merge conflict"),
            "expected active-conflict rejection, got: {non_conf_err}"
        );
        assert!(bob.join("threads/main/cards/c1.md").is_file());

        // Resolve binary keeping Theirs -> exact raw bytes preserved (zero UTF-8 mangling!).
        resolve_sync_conflict(&bob, pdf_rel, ConflictSide::Theirs)
            .await
            .unwrap();
        assert_eq!(fs::read(bob.join(pdf_rel)).unwrap(), alice_bytes);

        // Resolve DU conflict keeping Mine (deletion), then resume -> Synced!
        resolve_sync_conflict(&bob, "threads/main/cards/c-del.md", ConflictSide::Mine)
            .await
            .unwrap();
        let done = run_sync(&bob, &opts).await.unwrap();
        assert!(
            matches!(done, SyncOutcome::Synced { pushed: true, .. }),
            "expected clean sync after resolving binary + DU conflicts, got {done:?}"
        );
        let committed_pdf = crate::git::git_show_bytes_opt(&bob, &format!("HEAD:{pdf_rel}"))
            .await
            .unwrap();
        assert_eq!(committed_pdf, alice_bytes);
        assert!(!bob.join("threads/main/cards/c-del.md").exists());
    });
}

#[test]
fn sync_abort_safety_and_merge_startup_failure_guards() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let pull_only_opts = SyncOptions {
            skip_source_fetch: true,
            pull_only: true,
            pull_default_into_branch: false,
            ..Default::default()
        };

        // 1. Untracked excluded file colliding with incoming remote file on a diverged 3-way
        // merge causes `git merge --no-commit --no-ff` to fail before creating `MERGE_HEAD`
        // -> MUST bail instead of reporting `Synced`.
        create_card(
            &bob,
            "main",
            "bob-diverge",
            "Bob diverge card",
            CardKind::Claim,
        )
        .unwrap();
        fs::write(alice.join("collision.txt"), "from alice\n").unwrap();
        run_git_ok(&alice, &["add", "collision.txt"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["commit", "-m", "add collision"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "main"], None)
            .await
            .unwrap();

        fs::write(bob.join("collision.txt"), "bob untracked scratch\n").unwrap();
        let err_start = run_sync(&bob, &pull_only_opts).await.unwrap_err();
        assert!(
            format!("{err_start:#}").contains("failed before starting merge"),
            "expected merge startup failure error, got: {err_start:#}"
        );
        assert_eq!(
            fs::read_to_string(bob.join("collision.txt")).unwrap(),
            "bob untracked scratch\n"
        );
        fs::remove_file(bob.join("collision.txt")).unwrap();
        assert!(matches!(
            run_sync(&bob, &pull_only_opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));
        run_git_ok(&bob, &["push", "origin", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["pull", "--ff-only", "origin", "main"], None)
            .await
            .unwrap();

        // 2. Manual `git merge` (no SyncState) with a cleanly merged file edited during
        // MERGE_HEAD causing `git merge --abort` to fail must NEVER run `git reset --hard HEAD`
        // and wipe local edits.
        run_git_ok(&bob, &["checkout", "-b", "manual-br"], None)
            .await
            .unwrap();
        let b_c1 = bob.join("threads/main/cards/c1.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Manual branch proof"),
        )
        .unwrap();
        fs::write(bob.join("collision.txt"), "manual branch edit\n").unwrap();
        run_git_ok(
            &bob,
            &["add", "threads/main/cards/c1.md", "collision.txt"],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob, &["commit", "-m", "manual branch"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["checkout", "main"], None).await.unwrap();
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Main branch proof"),
        )
        .unwrap();
        run_git_ok(&bob, &["add", "threads/main/cards/c1.md"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["commit", "-m", "main branch"], None)
            .await
            .unwrap();
        let _ = run_git_raw(&bob, &["merge", "--no-commit", "manual-br"], None)
            .await
            .unwrap();
        assert!(bob.join(".git/MERGE_HEAD").is_file());
        // Touch the cleanly merged file so `git merge --abort` fails with exit 128.
        fs::write(bob.join("collision.txt"), "precious dirty edit\n").unwrap();
        let abort_err = abort_sync(&bob).await.unwrap_err().to_string();
        assert!(
            abort_err.contains("non-autocrank merge"),
            "expected non-autocrank merge refusal, got: {abort_err}"
        );
        assert_eq!(
            fs::read_to_string(bob.join("collision.txt")).unwrap(),
            "precious dirty edit\n"
        );
        // Clean up manual merge before scenario 3.
        run_git_ok(&bob, &["reset", "--hard", "HEAD"], None)
            .await
            .unwrap();

        // 3. Feature branch sync: `origin/feat` merges cleanly (advancing HEAD past
        // `auto_commit_sha`), then `origin/main` conflicts -> `abort_sync` must NOT rewind
        // HEAD back to `pre_sync_head` (keeping the merged `origin/feat` commit!).
        run_git_ok(&alice, &["checkout", "-b", "feat"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["fetch", "origin"], None).await.unwrap();
        run_git_ok(&bob, &["checkout", "-b", "feat", "origin/feat"], None)
            .await
            .unwrap();

        // Alice adds a card on `feat` and pushes `origin/feat`.
        create_card(&alice, "main", "feat-card", "Feat card", CardKind::Claim).unwrap();
        assert!(matches!(
            run_sync(
                &alice,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Alice switches to `main`, edits `c1.md`, and pushes `origin/main`.
        run_git_ok(&alice, &["checkout", "main"], None)
            .await
            .unwrap();
        let a_c1 = alice.join("threads/main/cards/c1.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Write the proof here", "Main conflicting edit"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(
                &alice,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob on `feat` makes a conflicting edit to `c1.md`, then syncs with
        // `pull_default_into_branch: true` -> merges `origin/feat` cleanly, then conflicts on `origin/main`!
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Bob feat conflicting edit"),
        )
        .unwrap();
        let feat_res = run_sync(
            &bob,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(feat_res, SyncOutcome::Conflicts { .. }),
            "expected conflict on origin/main after clean origin/feat merge, got {feat_res:?}"
        );
        let head_before_abort = head_sha(&bob).await.unwrap();
        abort_sync(&bob).await.unwrap();
        assert!(!bob.join(".git/MERGE_HEAD").exists());
        // HEAD MUST stay at the merged `origin/feat` commit (not rewound to pre_sync_head)!
        assert_eq!(head_sha(&bob).await.unwrap(), head_before_abort);
        assert!(bob.join("threads/main/cards/feat-card.md").is_file());
    });
}

#[test]
fn sync_works_inside_linked_git_worktree_and_refuses_cherry_pick_and_revert() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        let alice = tmp.path().join("alice");
        let bob_main = tmp.path().join("bob-main");
        let bob_wt = tmp.path().join("bob-wt");
        fs::create_dir_all(&origin).unwrap();
        fs::create_dir_all(&alice).unwrap();

        run_git_ok(&origin, &["init", "--bare", "-b", "main"], None)
            .await
            .unwrap();
        init_workspace(&alice, "demo", "main", VerificationMode::Informal).unwrap();
        create_card(&alice, "main", "card-one", "Card One", CardKind::Claim).unwrap();
        run_git_ok(&alice, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.email", "a@example.com"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "init"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["remote", "add", "origin", origin.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["checkout", "-b", "feat"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
            .await
            .unwrap();

        // Bob clones `bob-main` and checks out `feat` inside a linked `git worktree` (`bob-wt`).
        run_git_ok(
            tmp.path(),
            &[
                "clone",
                origin.to_str().unwrap(),
                bob_main.to_str().unwrap(),
            ],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob_main, &["config", "user.name", "Bob"], None)
            .await
            .unwrap();
        run_git_ok(&bob_main, &["config", "user.email", "b@example.com"], None)
            .await
            .unwrap();
        run_git_ok(
            &bob_main,
            &[
                "worktree",
                "add",
                "-b",
                "feat",
                bob_wt.to_str().unwrap(),
                "origin/feat",
            ],
            None,
        )
        .await
        .unwrap();
        assert!(bob_wt.join(".git").is_file(), "worktree must use gitfile");

        // 1. Active CHERRY_PICK_HEAD / REVERT_HEAD in linked worktree blocks sync cleanly.
        let wt_dirs = crate::git::resolve_git_dirs(&bob_wt).unwrap();
        fs::write(
            wt_dirs.git_dir.join("CHERRY_PICK_HEAD"),
            "0123456789abcdef\n",
        )
        .unwrap();
        let cp_err = run_sync(
            &bob_wt,
            &SyncOptions {
                skip_source_fetch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(cp_err.contains("cherry-pick"), "unexpected error: {cp_err}");
        fs::remove_file(wt_dirs.git_dir.join("CHERRY_PICK_HEAD")).unwrap();

        fs::write(wt_dirs.git_dir.join("REVERT_HEAD"), "0123456789abcdef\n").unwrap();
        let rv_err = run_sync(
            &bob_wt,
            &SyncOptions {
                skip_source_fetch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(rv_err.contains("revert"), "unexpected error: {rv_err}");
        fs::remove_file(wt_dirs.git_dir.join("REVERT_HEAD")).unwrap();

        // 2. Alice pushes an edit on `feat`; after fetch, `quick_sync_indicator` in linked worktree reports Behind(1).
        let a_c1 = alice.join("threads/main/cards/card-one.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Write the proof here", "Alice worktree edit"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(
                &alice,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        run_git_ok(&bob_wt, &["fetch", "origin", "--prune"], None)
            .await
            .unwrap();
        assert_eq!(
            quick_sync_indicator_async(&bob_wt).await,
            SyncNavIndicator::Behind(1)
        );

        // 3. Bob makes a conflicting edit inside `bob-wt` -> sync pauses, writes SyncState in `git_dir`,
        // `quick_sync_indicator` reports Conflict, `resolve_sync_conflict` + resume pushes cleanly.
        let b_c1 = bob_wt.join("threads/main/cards/card-one.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Bob worktree edit"),
        )
        .unwrap();
        let paused = run_sync(
            &bob_wt,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
        assert!(wt_dirs.git_dir.join("MERGE_HEAD").is_file());
        assert!(wt_dirs.git_dir.join("autocrank-sync-state.json").is_file());
        assert_eq!(
            quick_sync_indicator_async(&bob_wt).await,
            SyncNavIndicator::Conflict
        );
        let status = get_sync_status(&bob_wt).await;
        assert!(status.in_merge_conflict);

        resolve_sync_conflict(
            &bob_wt,
            "threads/main/cards/card-one.md",
            ConflictSide::Mine,
        )
        .await
        .unwrap();
        let resumed = run_sync(
            &bob_wt,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(matches!(resumed, SyncOutcome::Synced { pushed: true, .. }));
        assert!(!crate::git::is_git_merge_in_progress(&bob_wt));
        assert_eq!(
            quick_sync_indicator_async(&bob_wt).await,
            SyncNavIndicator::Clean
        );

        // 4. `git::ensure_git_info_exclude_entry` in linked worktree writes to `common_dir/info/exclude`.
        crate::git::ensure_git_info_exclude_entry(&bob_wt, ".autocrank/");
        let exclude = fs::read_to_string(bob_main.join(".git/info/exclude")).unwrap();
        assert!(exclude.lines().any(|l| l.trim() == ".autocrank/"));
    });
}

#[test]
fn sync_feature_branch_unions_default_broken_locks_resumes_remaining_targets_and_pauses_on_bad_toml()
 {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        fs::create_dir_all(&origin).unwrap();
        fs::create_dir_all(&alice).unwrap();

        run_git_ok(&origin, &["init", "--bare", "-b", "main"], None)
            .await
            .unwrap();
        init_workspace(&alice, "demo", "main", VerificationMode::Informal).unwrap();
        create_card(&alice, "main", "card-one", "Card One", CardKind::Claim).unwrap();
        create_card(
            &alice,
            "main",
            "locked-card",
            "Locked Card",
            CardKind::Claim,
        )
        .unwrap();
        let ws_a = Workspace::load(&alice).unwrap();
        crate::workspace_ops::lock_card_statement(&ws_a, "main", "locked-card", false).unwrap();
        run_git_ok(&alice, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.email", "a@example.com"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "init"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["remote", "add", "origin", origin.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["checkout", "-b", "feat"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "feat"], None)
            .await
            .unwrap();

        // Bob clones and tracks `feat`.
        run_git_ok(
            tmp.path(),
            &["clone", origin.to_str().unwrap(), bob.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob, &["config", "user.name", "Bob"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["config", "user.email", "b@example.com"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["checkout", "-b", "feat", "origin/feat"], None)
            .await
            .unwrap();

        // Alice updates `origin/feat` with an edit to `card-one.md`.
        let a_c1 = alice.join("threads/main/cards/card-one.md");
        fs::write(
            &a_c1,
            fs::read_to_string(&a_c1)
                .unwrap()
                .replace("Write the proof here", "Alice feat proof"),
        )
        .unwrap();
        assert!(matches!(
            run_sync(
                &alice,
                &SyncOptions {
                    skip_source_fetch: true,
                    pull_default_into_branch: false,
                    ..Default::default()
                }
            )
            .await
            .unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Alice switches to `main`, adds `main-only.md` AND introduces a remote broken lock on `locked-card`.
        run_git_ok(&alice, &["checkout", "main"], None)
            .await
            .unwrap();
        create_card(&alice, "main", "main-only", "Main Only", CardKind::Claim).unwrap();
        let a_locked = alice.join("threads/main/cards/locked-card.md");
        fs::write(
            &a_locked,
            fs::read_to_string(&a_locked)
                .unwrap()
                .replace("State the claim precisely here.", "Changed remote statement."),
        )
        .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "main update with broken lock"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "main"], None)
            .await
            .unwrap();

        // Bob edits `card-one.md` on `feat` -> conflicts on `origin/feat`, saving `remaining_targets = ["origin/main"]`
        // and `pull_default_into_branch = true`.
        let b_c1 = bob.join("threads/main/cards/card-one.md");
        fs::write(
            &b_c1,
            fs::read_to_string(&b_c1)
                .unwrap()
                .replace("Write the proof here", "Bob feat proof"),
        )
        .unwrap();
        let paused = run_sync(
            &bob,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(matches!(paused, SyncOutcome::Conflicts { .. }));
        let st = load_sync_state(&bob).unwrap();
        assert_eq!(st.target_ref, "origin/feat");
        assert_eq!(st.remaining_targets, vec!["origin/main".to_string()]);
        assert!(st.pull_default_into_branch);

        // Resolve `origin/feat` conflict and resume WITHOUT re-passing `pull_default_into_branch`:
        // resume must STILL merge `origin/main` (carrying `main-only.md`) and accept the pre-existing
        // remote broken lock on `origin/main` without blocking!
        resolve_sync_conflict(&bob, "threads/main/cards/card-one.md", ConflictSide::Mine)
            .await
            .unwrap();
        let resumed = run_sync(
            &bob,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
            "expected clean resume merging origin/main too, got {resumed:?}"
        );
        assert!(
            bob.join("threads/main/cards/main-only.md").is_file(),
            "resumed sync must have merged remaining target `origin/main`"
        );

        // Finally verify malformed TOML in collaborator's `conventions.toml` pauses cleanly with
        // SyncState written (never leaving an orphaned MERGE_HEAD without SyncState).
        run_git_ok(&alice, &["checkout", "feat"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["pull", "--ff-only", "origin", "feat"], None)
            .await
            .unwrap();
        fs::write(
            alice.join("threads/main/conventions.toml"),
            "[conventions\nBROKEN = = =\n",
        )
        .unwrap();
        run_git_ok(&alice, &["add", "threads/main/conventions.toml"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["commit", "-m", "broken toml"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "feat"], None)
            .await
            .unwrap();

        fs::write(
            bob.join("threads/main/conventions.toml"),
            "[conventions.alpha]\nmeaning = \"local\"\n",
        )
        .unwrap();
        let toml_res = run_sync(
            &bob,
            &SyncOptions {
                skip_source_fetch: true,
                pull_default_into_branch: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(toml_res, SyncOutcome::Conflicts { ref conflicts, .. } if conflicts.iter().any(|c| c.path == "threads/main/conventions.toml")),
            "malformed TOML must pause as conflict with SyncState, got {toml_res:?}"
        );
        assert!(crate::git::is_git_merge_in_progress(&bob));
        assert!(load_sync_state(&bob).is_some());
        abort_sync(&bob).await.unwrap();
        assert!(!crate::git::is_git_merge_in_progress(&bob));
    });
}

#[test]
fn sync_resolves_manuscripts_namespace_file_hash_and_checks_manuscript_card_locks() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        let alice = tmp.path().join("alice");
        let bob = tmp.path().join("bob");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&alice).unwrap();

        run_git_ok(&bare, &["init", "--bare", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["config", "user.email", "alice@example.test"],
            None,
        )
        .await
        .unwrap();
        crate::workspace::init_workspace(
            &alice,
            "ms-sync",
            "main",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        crate::workspace::create_card(
            &alice,
            "main",
            "manuscript-intro",
            "Manuscript Intro",
            crate::model::CardKind::Claim,
        )
        .unwrap();
        let ws_alice = Workspace::load(&alice).unwrap();
        crate::workspace_ops::lock_card_statement(&ws_alice, "main", "manuscript-intro", false)
            .unwrap();
        let paper = alice.join("threads/main/notes/paper.tex");
        fs::write(
            &paper,
            "\\documentclass{article}\n\\begin{document}V1\\end{document}\n",
        )
        .unwrap();
        let h1 = sha256_file(&paper).unwrap();
        let make_rec = |file_hash: &str, reviewer: &str, secs: i64| ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: file_hash.into(),
            verdict: crate::manuscript::ManuscriptVerdict::Pass,
            reviewer: reviewer.into(),
            must_fix: Vec::new(),
            ignorable: Vec::new(),
            summary: format!("Checked by {reviewer}"),
            verified_at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
            extra: BTreeMap::new(),
        };
        crate::manuscript::save_manuscript_receipt(
            &alice,
            "main",
            "notes/paper.tex",
            &make_rec(&h1, "base", 1_700_000_000),
        )
        .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "init"], None)
            .await
            .unwrap();
        run_git_ok(
            &alice,
            &["remote", "add", "origin", bare.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&alice, &["push", "-u", "origin", "main"], None)
            .await
            .unwrap();

        run_git_ok(
            tmp.path(),
            &["clone", bare.to_str().unwrap(), bob.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        run_git_ok(&bob, &["config", "user.name", "Bob"], None)
            .await
            .unwrap();
        run_git_ok(&bob, &["config", "user.email", "bob@example.test"], None)
            .await
            .unwrap();

        // Alice updates `paper.tex` to V2 and verifies it at an earlier timestamp (`t=100`).
        fs::write(
            &paper,
            "\\documentclass{article}\n\\begin{document}V2\\end{document}\n",
        )
        .unwrap();
        let h2 = sha256_file(&paper).unwrap();
        crate::manuscript::save_manuscript_receipt(
            &alice,
            "main",
            "notes/paper.tex",
            &make_rec(&h2, "alice-current", 1_700_000_100),
        )
        .unwrap();
        run_git_ok(&alice, &["add", "-A"], None).await.unwrap();
        run_git_ok(&alice, &["commit", "-m", "alice v2"], None)
            .await
            .unwrap();
        run_git_ok(&alice, &["push", "origin", "main"], None)
            .await
            .unwrap();

        // Bob re-verifies stale V1 at a LATER timestamp (`t=200`).
        crate::manuscript::save_manuscript_receipt(
            &bob,
            "main",
            "notes/paper.tex",
            &make_rec(&h1, "bob-stale-newer", 1_700_000_200),
        )
        .unwrap();

        let res = run_sync(
            &bob,
            &SyncOptions {
                skip_source_fetch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(res, SyncOutcome::Synced { pushed: true, .. }),
            "expected clean manuscript receipt merge, got {res:?}"
        );
        // Because `resolve_deferred_evidence` extracts thread_slug = "main" (not "_manuscripts"),
        // `cur_file_hash` matches `h2`, preferring Alice's receipt over Bob's newer stale V1 receipt!
        let merged =
            crate::manuscript::load_manuscript_receipt(&bob, "main", "notes/paper.tex").unwrap();
        assert_eq!(merged.file_hash, h2);
        assert_eq!(merged.reviewer, "alice-current");

        // A card literally slugged `manuscript-intro` still gets checked by `broken_locks_in_ref`.
        let card_p = bob.join("threads/main/cards/manuscript-intro.md");
        let card_raw = fs::read_to_string(&card_p).unwrap();
        fs::write(
            &card_p,
            card_raw.replace("## Statement", "## Statement\nMutated!"),
        )
        .unwrap();
        run_git_ok(&bob, &["add", "-A"], None).await.unwrap();
        run_git_ok(
            &bob,
            &["commit", "-m", "break lock on manuscript-intro"],
            None,
        )
        .await
        .unwrap();
        let broken = broken_locks_in_ref(&bob, "HEAD").await;
        assert!(
            broken.contains_key("main/manuscript-intro"),
            "broken_locks_in_ref must detect broken locks on `manuscript-*` cards, got {broken:?}"
        );
    });
}

#[test]
fn check_stageable_path_allows_root_formal_and_git_handles_non_ascii_paths() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(
            root,
            "FormalUnicode",
            "main",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        fs::create_dir_all(root.join("formal/.lake/build")).unwrap();
        fs::write(
            root.join("formal/Lemma.lean"),
            "theorem ok : True := trivial\n",
        )
        .unwrap();
        fs::write(root.join("formal/.lake/build/out.olean"), "bin").unwrap();

        fs::write(root.join("spools.toml"), "[[spool]]\nname = \"p\"\n").unwrap();
        assert!(
            check_stageable_path(root, "spools.toml", true).is_ok(),
            "untracked spools.toml must be auto-stageable"
        );
        assert!(
            check_stageable_path(root, "formal/Lemma.lean", true).is_ok(),
            "untracked formal/*.lean must be auto-stageable"
        );
        assert!(
            check_stageable_path(root, "formal/.lake/build/out.olean", true).is_err(),
            "formal/.lake caches must remain blocked"
        );

        run_git_ok(root, &["init", "-b", "main"], None)
            .await
            .unwrap();
        run_git_ok(root, &["config", "user.name", "Alice"], None)
            .await
            .unwrap();
        run_git_ok(root, &["config", "user.email", "alice@example.test"], None)
            .await
            .unwrap();
        run_git_ok(root, &["add", "-A"], None).await.unwrap();
        run_git_ok(root, &["commit", "-m", "init"], None)
            .await
            .unwrap();
        let base = run_git_ok(root, &["rev-parse", "HEAD"], None)
            .await
            .unwrap()
            .trim()
            .to_string();

        let accented_rel = "threads/main/notes/Erdős.tex";
        fs::create_dir_all(root.join("threads/main/notes")).unwrap();
        fs::write(root.join(accented_rel), "\\section{Erdős}\n").unwrap();
        run_git_ok(root, &["add", "--", accented_rel], None)
            .await
            .unwrap();
        run_git_ok(root, &["commit", "-m", "add accented note"], None)
            .await
            .unwrap();

        let commits = list_commits_range(root, &format!("{base}..HEAD"), 10).await;
        assert_eq!(commits.len(), 1);
        assert!(
            commits[0].files.iter().any(|f| f == accented_rel),
            "expected unescaped UTF-8 filename `{accented_rel}`, got {:?}",
            commits[0].files
        );

        let diff_names = run_git_ok(root, &["diff", "--name-only", &base, "HEAD"], None)
            .await
            .unwrap();
        assert!(
            diff_names.lines().any(|l| l == accented_rel),
            "diff --name-only must emit unescaped UTF-8 path, got {diff_names:?}"
        );
    });
}

fn write_test_card_md(root: &Path, thread: &str, slug: &str, title: &str, stmt: &str, proof: &str) {
    let dir = root.join("threads").join(thread).join("cards");
    fs::create_dir_all(&dir).unwrap();
    let content = format!(
        "+++\ntitle = \"{title}\"\nkind = \"claim\"\nlifecycle = \"active\"\ndeps = []\nconventions = []\nsources = []\nchecks = []\n+++\n\n## Statement\n{stmt}\n\n## Proof\n{proof}\n"
    );
    fs::write(dir.join(format!("{slug}.md")), content).unwrap();
}

fn record_test_referee(
    root: &Path,
    thread: &str,
    slug: &str,
    verdict: RefereeVerdict,
    reviewer: &str,
    notes: &str,
) {
    let ws = Workspace::load(root).unwrap();
    let claim_hash = crate::merkle::evaluate_workspace(&ws)
        .threads
        .get(thread)
        .and_then(|t| t.states.get(slug))
        .map(|s| s.merkle_hash.clone())
        .unwrap_or_default();
    let rec = RefereeRecord {
        verdict,
        claim_hash,
        reviewer: reviewer.into(),
        driver: None,
        model: None,
        model_family: None,
        effort: None,
        notes: notes.into(),
        recorded_at: Utc::now(),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
        provenance: None,
    };
    let mut ev = ws.load_evidence(thread, slug);
    ev.append_referee_history(&rec, None, None);
    ev.referee = Some(rec);
    ws.save_evidence(thread, slug, &ev).unwrap();
}

fn move_test_card_git(root: &Path, from_thread: &str, to_thread: &str, slug: &str) {
    let old_card = format!("threads/{from_thread}/cards/{slug}.md");
    let new_card = format!("threads/{to_thread}/cards/{slug}.md");
    fs::create_dir_all(root.join("threads").join(to_thread).join("cards")).unwrap();
    fs::rename(root.join(&old_card), root.join(&new_card)).unwrap();
    let old_ev = format!(".evidence/{from_thread}/{slug}.json");
    let new_ev = format!(".evidence/{to_thread}/{slug}.json");
    if root.join(&old_ev).is_file() {
        fs::create_dir_all(root.join(".evidence").join(to_thread)).unwrap();
        fs::rename(root.join(&old_ev), root.join(&new_ev)).unwrap();
    }
}

#[test]
fn sync_card_move_preserves_fail_verdicts_across_renames_chains_and_swaps() {
    const STMT_A: &str =
        "For every integer $n \\ge 1$, the identity $n + 0 = n$ holds in $\\mathbb{Z}$.";
    const PROOF_A: &str =
        "By the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.";
    const STMT_B: &str =
        "For every prime $p \\ge 2$, $p$ has exactly two positive divisors in $\\mathbb{N}$.";
    const PROOF_B: &str = "Immediate from the definition of primality over positive integers.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Single move (Alice PASS vs Bob FAIL) preserves FAIL without resurrecting old path.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Alpha", STMT_A, PROOF_A);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init",
                "ok",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "add alpha"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            move_test_card_git(&alice, "main", "dst", "alpha");
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-alice",
                "ok",
            );
            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob",
                "counterex",
            );

            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ws_b = Workspace::load(&bob).unwrap();
            let ev = ws_b.load_evidence("dst", "alpha");
            assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Fail);
            assert!(!bob.join(".evidence/main/alpha.json").exists());
        }

        // 2. Chained move (dst->third, main->dst) keeps each card's own Bob FAIL verdict.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            crate::workspace::create_thread_with_imports(
                &alice,
                "third",
                "Third",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Card A", STMT_A, PROOF_A);
            write_test_card_md(&alice, "dst", "alpha", "Card B", STMT_B, PROOF_B);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-A",
                "ok",
            );
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-B",
                "ok",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init A and B"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-A",
                "fail A",
            );
            record_test_referee(
                &bob,
                "dst",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-B",
                "fail B",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            move_test_card_git(&alice, "dst", "third", "alpha");
            move_test_card_git(&alice, "main", "dst", "alpha");
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ws_a = Workspace::load(&alice).unwrap();
            let ev_dst = ws_a.load_evidence("dst", "alpha");
            let ev_third = ws_a.load_evidence("third", "alpha");
            assert_eq!(ev_dst.referee.as_ref().unwrap().reviewer, "ref-bob-A");
            assert_eq!(
                ev_dst.referee.as_ref().unwrap().verdict,
                RefereeVerdict::Fail
            );
            assert_eq!(ev_third.referee.as_ref().unwrap().reviewer, "ref-bob-B");
            assert_eq!(
                ev_third.referee.as_ref().unwrap().verdict,
                RefereeVerdict::Fail
            );
        }

        // 3. Swap (main<->dst) routes Bob's FAIL on main/alpha strictly to dst/alpha.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            crate::workspace::create_thread_with_imports(
                &alice,
                "tmp",
                "Tmp",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Card A", STMT_A, PROOF_A);
            write_test_card_md(&alice, "dst", "alpha", "Card B", STMT_B, PROOF_B);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-A",
                "ok",
            );
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-B",
                "ok",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init swap"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-A",
                "fail A",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            move_test_card_git(&alice, "main", "tmp", "alpha");
            move_test_card_git(&alice, "dst", "main", "alpha");
            move_test_card_git(&alice, "tmp", "dst", "alpha");
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ws_a = Workspace::load(&alice).unwrap();
            let ev_main = ws_a.load_evidence("main", "alpha");
            let ev_dst = ws_a.load_evidence("dst", "alpha");
            assert_eq!(ev_main.referee.as_ref().unwrap().reviewer, "ref-init-B");
            assert_eq!(
                ev_main.referee.as_ref().unwrap().verdict,
                RefereeVerdict::Pass
            );
            assert_eq!(ev_dst.referee.as_ref().unwrap().reviewer, "ref-bob-A");
            assert_eq!(
                ev_dst.referee.as_ref().unwrap().verdict,
                RefereeVerdict::Fail
            );
        }
    });
}

#[test]
fn sync_card_move_handles_rename_add_collision_and_both_renamed_fail() {
    const STMT_A: &str =
        "For every integer $n \\ge 1$, the identity $n + 0 = n$ holds in $\\mathbb{Z}$.";
    const PROOF_A: &str =
        "By the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.";
    const STMT_B: &str =
        "For every prime $p \\ge 2$, $p$ has exactly two positive divisors in $\\mathbb{N}$.";
    const PROOF_B: &str = "Immediate from the definition of primality over positive integers.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4. Rename/add collision pauses without deleting old_ev.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Card A", STMT_A, PROOF_A);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-base",
                "ok",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init A"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-A",
                "fail A",
            );
            write_test_card_md(&bob, "dst", "alpha", "Brand New B", STMT_B, PROOF_B);
            record_test_referee(
                &bob,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-bob-B",
                "ok B",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            move_test_card_git(&alice, "main", "dst", "alpha");
            let res = run_sync(&alice, &opts).await.unwrap();
            assert!(matches!(res, SyncOutcome::Conflicts { .. }), "got {res:?}");
            resolve_sync_conflict(&alice, "threads/dst/cards/alpha.md", ConflictSide::Mine)
                .await
                .unwrap();
            let res2 = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(
                    res2,
                    SyncOutcome::Conflicts { ref conflicts, .. }
                        if conflicts.iter().any(|c| {
                            c.path == ".evidence/dst/alpha.json"
                                && c.reason.contains("collided with an unrelated receipt")
                        })
                ),
                "rename/add collision must pause on .evidence/dst/alpha.json without auto-merging, got {res2:?}"
            );
            abort_sync(&alice).await.unwrap();
        }

        // 5. Both-renamed with diff.renames=false + merge.renames=true retains dst/alpha.json and FAIL.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            git_sync_test_cmd(&alice, &["config", "diff.renames", "false"]).await;
            git_sync_test_cmd(&alice, &["config", "merge.renames", "true"]).await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Alpha", STMT_A, PROOF_A);
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "main", "alpha", false).unwrap();
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "base"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            move_test_card_git(&alice, "main", "dst", "alpha");
            move_test_card_git(&bob, "main", "dst", "alpha");
            record_test_referee(
                &bob,
                "dst",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob",
                "fatal",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ev = Workspace::load(&alice)
                .unwrap()
                .load_evidence("dst", "alpha");
            assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Fail);
        }
    });
}

#[test]
fn sync_renamed_evidence_semantic_conflict_resolve_keep_mine_and_theirs() {
    const STMT: &str =
        "For every integer $n \\ge 1$, the identity $n + 0 = n$ holds in $\\mathbb{Z}$.";
    const PROOF: &str =
        "By the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for side in [ConflictSide::Theirs, ConflictSide::Mine] {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Alpha", STMT, PROOF);
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init alpha"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            // Bob records a legacy v1 lock (no locked_interface_hash) plus FAIL on main/alpha.
            let ws_b = Workspace::load(&bob).unwrap();
            lock_card_statement(&ws_b, "main", "alpha", false).unwrap();
            let ev_path_b = bob.join(".evidence/main/alpha.json");
            let mut val: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&ev_path_b).unwrap()).unwrap();
            val.as_object_mut().unwrap().remove("locked_interface_hash");
            fs::write(&ev_path_b, serde_json::to_string_pretty(&val).unwrap()).unwrap();
            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob",
                "FAIL",
            );
            git_sync_test_cmd(&bob, &["add", "-A"]).await;
            git_sync_test_cmd(&bob, &["commit", "-m", "bob v1 lock + fail"]).await;
            git_sync_test_cmd(&bob, &["push"]).await;

            // Alice moves main/alpha -> dst/alpha and records a v2 lock on dst/alpha.
            move_test_card_git(&alice, "main", "dst", "alpha");
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "dst", "alpha", false).unwrap();

            let paused = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(paused, SyncOutcome::Conflicts { .. }),
                "expected semantic lock conflict for side={side:?}, got {paused:?}"
            );
            resolve_sync_conflict(&alice, ".evidence/dst/alpha.json", side)
                .await
                .unwrap();
            assert!(
                alice.join(".evidence/dst/alpha.json").is_file(),
                "resolving renamed evidence with {side:?} must materialize dst/alpha.json"
            );
            assert!(
                !alice.join(".evidence/main/alpha.json").exists(),
                "resolving renamed evidence with {side:?} must remove old main/alpha.json"
            );
            let resumed = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
                "resume after {side:?} must finish cleanly without looping, got {resumed:?}"
            );
        }
    });
}

#[test]
fn sync_broken_lock_fingerprint_spool_refs_and_merged_main_resume_gate() {
    const STMT: &str =
        "For every integer $n \\ge 1$, the identity $n + 0 = n$ holds in $\\mathbb{Z}$.";
    const PROOF: &str =
        "By the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.";
    let base_opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };
    let override_opts = SyncOptions {
        allow_broken_lock: true,
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Fingerprint match: once Alice overrides lock on origin/main, Bob cannot silently
        //    mutate the locked statement to a brand-new hash without --allow-broken-lock.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            write_test_card_md(&alice, "main", "c1", "Locked", STMT, PROOF);
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "main", "c1", false).unwrap();
            assert!(matches!(
                run_sync(&alice, &base_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            let p_a = alice.join("threads/main/cards/c1.md");
            fs::write(
                &p_a,
                fs::read_to_string(&p_a).unwrap().replace("$n + 0 = n$", "$n + 0 \\ge n$"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &override_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &base_opts).await.unwrap(),
                SyncOutcome::Synced { .. }
            ));

            let p_b = bob.join("threads/main/cards/c1.md");
            fs::write(
                &p_b,
                fs::read_to_string(&p_b).unwrap().replace("$n + 0 \\ge n$", "$n \\in \\mathbb{Z}$"),
            )
            .unwrap();
            let err = run_sync(&bob, &base_opts).await.unwrap_err().to_string();
            assert!(
                err.contains("main/c1") && err.to_ascii_lowercase().contains("lock"),
                "brand-new mutation to already-broken remote lock must be rejected, got: {err}"
            );
        }

        // 2. Spool-pinned v2 lock: remote repo blobs (not working tree) govern spool pins in sync.
        {
            let (tmp, bare, alice, bob) = setup_pair_clones().await;
            let carol = tmp.path().join("carol");
            let dummy_sha = "0".repeat(64);
            fs::write(
                alice.join("spools.toml"),
                format!("[spools.mydefs]\npack_name = \"mydefs\"\nkind = \"cards\"\nversion = \"0.1.0\"\nfile_sha256 = \"{dummy_sha}\"\ncontent_hash = \"{dummy_sha}\"\ntrust = \"trusted\"\n"),
            )
            .unwrap();
            fs::create_dir_all(alice.join(".evidence/_spools")).unwrap();
            fs::write(
                alice.join(".evidence/_spools/mydefs.json"),
                serde_json::to_string_pretty(&serde_json::json!({
                    "pack_name": "mydefs",
                    "spool_file_sha256": dummy_sha,
                    "pins": {
                        "group-def": {
                            "kind": "definition",
                            "interface_hash": "hash-group-def-v1",
                            "state": "verified",
                            "title": "Group Def"
                        }
                    }
                }))
                .unwrap(),
            )
            .unwrap();
            write_test_card_md(&alice, "main", "spcard", "Spool Card", STMT, PROOF);
            let sp_path = alice.join("threads/main/cards/spcard.md");
            fs::write(
                &sp_path,
                fs::read_to_string(&sp_path)
                    .unwrap()
                    .replace("deps = []", "deps = [\"@mydefs/group-def\"]"),
            )
            .unwrap();
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "main", "spcard", false).unwrap();
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init spool locked"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;
            git_sync_test_cmd(
                tmp.path(),
                &["clone", bare.to_str().unwrap(), carol.to_str().unwrap()],
            )
            .await;
            git_sync_test_cmd(&carol, &["config", "user.name", "Carol"]).await;
            git_sync_test_cmd(&carol, &["config", "user.email", "carol@example.com"]).await;

            // Dropping the pinned spool dep breaks the v2 interface lock and must fail sync.
            let bob_sp = bob.join("threads/main/cards/spcard.md");
            fs::write(
                &bob_sp,
                fs::read_to_string(&bob_sp)
                    .unwrap()
                    .replace("deps = [\"@mydefs/group-def\"]", "deps = []"),
            )
            .unwrap();
            let err = run_sync(&bob, &base_opts).await.unwrap_err().to_string();
            assert!(
                err.contains("main/spcard") && err.to_ascii_lowercase().contains("lock"),
                "dropping spool dep on locked card must fail sync without override, got: {err}"
            );

            // Once Alice overrides once, Carol editing an unrelated card must not deadlock.
            fs::write(
                &sp_path,
                fs::read_to_string(&sp_path).unwrap().replace("$n + 0 = n$", "$n + 0 = n + 0$"),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &override_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            create_card(&carol, "main", "other", "Other", CardKind::Claim).unwrap();
            assert!(matches!(
                run_sync(&carol, &base_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
        }

        // 3. Resuming a feature-branch conflict after origin/main was already merged accepts
        //    remaining_targets remote broken locks cleanly.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            write_test_card_md(&alice, "main", "locked", "Locked", STMT, PROOF);
            write_test_card_md(&alice, "main", "shared", "Shared", STMT, PROOF);
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "main", "locked", false).unwrap();
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&alice, &["checkout", "-b", "feat"]).await;
            git_sync_test_cmd(&alice, &["push", "-u", "origin", "feat"]).await;

            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;
            let bob_locked = bob.join("threads/main/cards/locked.md");
            fs::write(
                &bob_locked,
                fs::read_to_string(&bob_locked)
                    .unwrap()
                    .replace(STMT, &format!("Broken on main: {STMT}")),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&bob, &override_opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            git_sync_test_cmd(&bob, &["checkout", "feat"]).await;
            let bob_shared = bob.join("threads/main/cards/shared.md");
            fs::write(
                &bob_shared,
                fs::read_to_string(&bob_shared)
                    .unwrap()
                    .replace(STMT, &format!("Bob feat: {STMT}")),
            )
            .unwrap();
            git_sync_test_cmd(&bob, &["add", "-A"]).await;
            git_sync_test_cmd(&bob, &["commit", "-m", "bob feat"]).await;
            git_sync_test_cmd(&bob, &["push", "origin", "feat"]).await;

            git_sync_test_cmd(&alice, &["fetch", "origin"]).await;
            git_sync_test_cmd(&alice, &["merge", "--no-edit", "origin/main"]).await;
            let a_shared = alice.join("threads/main/cards/shared.md");
            fs::write(
                &a_shared,
                fs::read_to_string(&a_shared)
                    .unwrap()
                    .replace(STMT, &format!("Alice feat: {STMT}")),
            )
            .unwrap();
            assert!(matches!(
                run_sync(&alice, &base_opts).await.unwrap(),
                SyncOutcome::Conflicts { .. }
            ));
            resolve_sync_conflict(&alice, "threads/main/cards/shared.md", ConflictSide::Mine)
                .await
                .unwrap();
            let resumed = run_sync(&alice, &base_opts).await.unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
                "resume with remaining_targets broken lock must succeed, got {resumed:?}"
            );
        }
    });
}

#[test]
fn sync_criss_cross_merge_fails_closed_on_multiple_merge_bases() {
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        fs::write(
            alice.join("conventions.toml"),
            "[symbols.x]\nsymbol = '$X$'\ndefinition = 'X1'\n",
        )
        .unwrap();
        git_sync_test_cmd(&alice, &["add", "conventions.toml"]).await;
        git_sync_test_cmd(&alice, &["commit", "-m", "A1"]).await;
        git_sync_test_cmd(&alice, &["push", "origin", "HEAD:refs/heads/tmp-a1"]).await;

        fs::write(
            bob.join("conventions.toml"),
            "[symbols.y]\nsymbol = '$Y$'\ndefinition = 'Y1'\n",
        )
        .unwrap();
        git_sync_test_cmd(&bob, &["add", "conventions.toml"]).await;
        git_sync_test_cmd(&bob, &["commit", "-m", "B1"]).await;
        git_sync_test_cmd(&bob, &["push", "origin", "HEAD:refs/heads/tmp-b1"]).await;

        git_sync_test_cmd(&alice, &["fetch", "origin"]).await;
        let _ = run_git_ok(&alice, &["merge", "--no-commit", "origin/tmp-b1"], None).await;
        fs::write(
            alice.join("conventions.toml"),
            "[symbols.x]\nsymbol = '$X$'\ndefinition = 'X1'\n",
        )
        .unwrap();
        git_sync_test_cmd(&alice, &["add", "conventions.toml"]).await;
        git_sync_test_cmd(&alice, &["commit", "-m", "A2"]).await;

        git_sync_test_cmd(&bob, &["fetch", "origin"]).await;
        let _ = run_git_ok(&bob, &["merge", "--no-commit", "origin/tmp-a1"], None).await;
        fs::write(
            bob.join("conventions.toml"),
            "[symbols.y]\nsymbol = '$Y$'\ndefinition = 'Y1'\n",
        )
        .unwrap();
        git_sync_test_cmd(&bob, &["add", "conventions.toml"]).await;
        git_sync_test_cmd(&bob, &["commit", "-m", "B2"]).await;

        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        let err = run_sync(&bob, &opts).await.unwrap_err().to_string();
        assert!(
            err.contains("multiple merge bases") || err.contains("criss-cross"),
            "criss-cross history must fail closed, got: {err}"
        );
    });
}

#[test]
fn sync_structural_gates_block_dangling_exports_bad_paper_toml_zero_thread_index_and_corrupt_spool_pins()
 {
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Dangling thread.toml export
        {
            let (_tmp, _bare, alice, _bob) = setup_pair_clones().await;
            let tt = alice.join("threads/main/thread.toml");
            let tt_raw = fs::read_to_string(&tt).unwrap();
            let updated_tt = if tt_raw.contains("exports = []") {
                tt_raw.replace("exports = []", "exports = [\"missing-card\"]")
            } else {
                format!("exports = [\"missing-card\"]\n{tt_raw}")
            };
            fs::write(&tt, updated_tt).unwrap();
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(
                err.contains("missing-card"),
                "expected dangling export block, got: {err}"
            );
        }

        // 2. Duplicate [format] table in manuscripts/p1/paper.toml
        {
            let (_tmp, _bare, alice, _bob) = setup_pair_clones().await;
            fs::create_dir_all(alice.join("manuscripts/p1")).unwrap();
            fs::write(
                alice.join("manuscripts/p1/paper.toml"),
                "title = \"P1\"\n[format]\nfont_size = \"11pt\"\n[format]\nfont_size = \"12pt\"\n",
            )
            .unwrap();
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(
                err.contains("paper.toml"),
                "expected paper.toml block, got: {err}"
            );
        }

        // 3. Malformed library/index.toml in a 0-thread workspace
        {
            let tmp = tempfile::tempdir().unwrap();
            let bare = tmp.path().join("origin.git");
            let alice = tmp.path().join("alice");
            fs::create_dir_all(&bare).unwrap();
            git_sync_test_cmd(&bare, &["init", "--bare", "-b", "main"]).await;
            init_workspace(&alice, "zero", "main", VerificationMode::Informal).unwrap();
            fs::remove_dir_all(alice.join("threads")).unwrap();
            fs::create_dir_all(alice.join("library")).unwrap();
            fs::write(
                alice.join("library/index.toml"),
                "[sources.broken\ncitation = 'bad'\n",
            )
            .unwrap();
            git_sync_test_cmd(&alice, &["init", "-b", "main"]).await;
            git_sync_test_cmd(&alice, &["config", "user.name", "Alice"]).await;
            git_sync_test_cmd(&alice, &["config", "user.email", "alice@example.com"]).await;
            git_sync_test_cmd(&alice, &["remote", "add", "origin", bare.to_str().unwrap()]).await;
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(
                err.contains("library/index.toml"),
                "expected index.toml block, got: {err}"
            );
        }

        // 4. Corrupt uncited .evidence/_spools/packa.json blocked by sync AND thread evaluation
        {
            let (_tmp, _bare, alice, _bob) = setup_pair_clones().await;
            fs::create_dir_all(alice.join(".evidence/_spools")).unwrap();
            fs::write(
                alice.join(".evidence/_spools/packa.json"),
                "{not valid json",
            )
            .unwrap();
            let ws = Workspace::load(&alice).unwrap();
            let eval = crate::merkle::evaluate_workspace(&ws);
            assert!(
                eval.threads["main"]
                    .diagnostics
                    .iter()
                    .any(|d| d.contains("packa.json")),
                "thread diagnostics must surface corrupt spool pin file, got {:?}",
                eval.threads["main"].diagnostics
            );
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(
                err.contains("packa.json"),
                "expected corrupt spool pin block, got: {err}"
            );
        }
    });
}

#[test]
fn sync_deleted_card_drops_orphan_receipt_skips_on_parse_error_and_unwinds_premerge_autocommit() {
    const STMT: &str = "For every integer $k \\ge 1$, $2k \\ge 2$ holds in $\\mathbb{Z}$.";
    const PROOF: &str = "Multiplying $k \\ge 1$ by the positive integer $2$ gives $2k \\ge 2$.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Deleted card + receipt-only update removes orphan receipt cleanly.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            write_test_card_md(&alice, "main", "tmpc", "Temp", STMT, PROOF);
            record_test_referee(
                &alice,
                "main",
                "tmpc",
                RefereeVerdict::Pass,
                "ref-init",
                "ok",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "add tmpc"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            record_test_referee(
                &alice,
                "main",
                "tmpc",
                RefereeVerdict::Gap,
                "ref-alice",
                "gap",
            );
            fs::remove_file(bob.join("threads/main/cards/tmpc.md")).unwrap();
            fs::remove_file(bob.join(".evidence/main/tmpc.json")).unwrap();
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            assert!(!bob.join("threads/main/cards/tmpc.md").exists());
            assert!(!bob.join(".evidence/main/tmpc.json").exists());
        }

        // 2. Card frontmatter parse error during resume must NOT delete or git-rm its receipt.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            write_test_card_md(&alice, "main", "c1", "C1", STMT, PROOF);
            record_test_referee(&alice, "main", "c1", RefereeVerdict::Pass, "ref-init", "ok");
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init c1"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            fs::remove_file(bob.join("threads/main/cards/c1.md")).unwrap();
            fs::remove_file(bob.join(".evidence/main/c1.json")).unwrap();
            git_sync_test_cmd(&bob, &["add", "-A"]).await;
            git_sync_test_cmd(&bob, &["commit", "-m", "bob rm c1"]).await;
            git_sync_test_cmd(&bob, &["push"]).await;

            write_test_card_md(
                &alice,
                "main",
                "c1",
                "C1 Updated",
                STMT,
                &format!("{PROOF} More."),
            );
            record_test_referee(
                &alice,
                "main",
                "c1",
                RefereeVerdict::Gap,
                "ref-alice",
                "gap",
            );
            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Conflicts { .. }
            ));
            resolve_sync_conflict(&alice, "threads/main/cards/c1.md", ConflictSide::Mine)
                .await
                .unwrap();
            resolve_sync_conflict(&alice, ".evidence/main/c1.json", ConflictSide::Mine)
                .await
                .unwrap();
            fs::write(
                alice.join("threads/main/cards/c1.md"),
                "+++\ntitle = \"Broken\nkind = \"claim\"\n+++\n\n## Statement\nOops\n",
            )
            .unwrap();
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(!err.is_empty());
            assert!(
                alice.join(".evidence/main/c1.json").is_file(),
                "parse error on card must never delete its evidence receipt"
            );
            let ev_status = run_git_ok(&alice, &["status", "--short", ".evidence"], None)
                .await
                .unwrap();
            assert!(
                ev_status.trim().is_empty(),
                "parse error must not stage git rm on evidence, got: {ev_status}"
            );
            abort_sync(&alice).await.unwrap();
        }

        // 3. Pre-merge failure (untracked file collision) unwinds synthetic auto-commit on HEAD.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            fs::write(bob.join("collide.txt"), "remote version\n").unwrap();
            git_sync_test_cmd(&bob, &["add", "collide.txt"]).await;
            git_sync_test_cmd(&bob, &["commit", "-m", "add collide"]).await;
            git_sync_test_cmd(&bob, &["push"]).await;

            let head_before = run_git_ok(&alice, &["rev-parse", "HEAD"], None)
                .await
                .unwrap()
                .trim()
                .to_string();
            let c1 = alice.join("threads/main/cards/c1.md");
            fs::write(
                &c1,
                format!("{}\nLocal note.\n", fs::read_to_string(&c1).unwrap()),
            )
            .unwrap();
            fs::write(alice.join("collide.txt"), "local untracked\n").unwrap();
            let err = run_sync(&alice, &opts).await.unwrap_err().to_string();
            assert!(!err.is_empty());
            let head_after = run_git_ok(&alice, &["rev-parse", "HEAD"], None)
                .await
                .unwrap()
                .trim()
                .to_string();
            assert_eq!(
                head_before, head_after,
                "pre-merge sync failure must unwind synthetic auto-commit back to working tree"
            );
        }
    });
}

#[test]
fn sync_chained_move_conflict_resolve_and_cross_side_chain_pause() {
    const STMT_A: &str = "For every integer $n \\ge 1$, the additive identity $n + 0 = n$ holds in $\\mathbb{Z}$.\n\
More generally, every monoid $(M, +, 0)$ satisfies $x + 0 = x$ and $0 + x = x$ for all $x \\in M$.\n\
In particular, iterated addition by zero preserves every element of $\\mathbb{Z}$.\n\
This statement belongs strictly to Card Alpha and discusses additive identities.";
    const PROOF_A: &str = "By the additive identity axiom of the ring of integers $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.\n\
Applying associativity inductively shows that adding $k$ copies of $0$ leaves $n$ unchanged.\n\
Checking the base case $k = 0$ is immediate by reflexivity, and the inductive step uses $x + 0 = x$.\n\
Hence every finite sum of zeros added to $n$ equals $n$ in $\\mathbb{Z}$.";
    const STMT_B: &str = "For every prime $p \\ge 2$, $p$ has exactly two positive divisors in $\\mathbb{N}$, namely $1$ and $p$.\n\
Equivalently, whenever $p$ divides a product $ab$ of integers, $p$ divides $a$ or $p$ divides $b$.\n\
By Euclid's theorem, there are infinitely many primes in $\\mathbb{N}$.\n\
This statement belongs strictly to Card Beta and discusses prime factorization.";
    const PROOF_B: &str = "Suppose $p \\ge 2$ is prime and $d \\mid p$ with $d > 0$.\n\
By definition of primality, no proper divisor lies strictly between $1$ and $p$.\n\
Therefore $d \\in \\{1, p\\}$, giving exactly two positive divisors.\n\
Euclid's lemma then follows from Bezout's identity whenever $\\gcd(p, a) = 1$.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 1. Chained move (dst->third, main->dst) + semantic lock conflict on dst/alpha.json:
        //    read_conflict_versions and --keep theirs must read Card A (MERGE_HEAD:main/alpha.json),
        //    never Card B (MERGE_HEAD:dst/alpha.json).
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            crate::workspace::create_thread_with_imports(
                &alice,
                "third",
                "Third",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Card A", STMT_A, PROOF_A);
            write_test_card_md(&alice, "dst", "alpha", "Card B", STMT_B, PROOF_B);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-A",
                "ok A",
            );
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-B",
                "ok B",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init A and B"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            // Bob records v1 lock (no locked_interface_hash) + FAIL on main/alpha (Card A)
            // and PASS on dst/alpha (Card B).
            let ws_b = Workspace::load(&bob).unwrap();
            lock_card_statement(&ws_b, "main", "alpha", false).unwrap();
            let ev_a_b = bob.join(".evidence/main/alpha.json");
            let mut val: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&ev_a_b).unwrap()).unwrap();
            val.as_object_mut().unwrap().remove("locked_interface_hash");
            fs::write(&ev_a_b, serde_json::to_string_pretty(&val).unwrap()).unwrap();
            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-A",
                "Card A FAIL",
            );
            record_test_referee(
                &bob,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-bob-B",
                "Card B PASS",
            );
            git_sync_test_cmd(&bob, &["add", "-A"]).await;
            git_sync_test_cmd(&bob, &["commit", "-m", "bob locks and verdicts"]).await;
            git_sync_test_cmd(&bob, &["push"]).await;

            // Alice chains dst->third, main->dst and records a v2 lock on dst/alpha (Card A).
            move_test_card_git(&alice, "dst", "third", "alpha");
            move_test_card_git(&alice, "main", "dst", "alpha");
            let ws_a = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_a, "dst", "alpha", false).unwrap();

            let paused = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(
                    paused,
                    SyncOutcome::Conflicts { ref conflicts, .. }
                        if conflicts.iter().any(|c| c.path == ".evidence/dst/alpha.json")
                ),
                "expected conflict on .evidence/dst/alpha.json, got {paused:?}"
            );

            let (_ours_v, theirs_v, _cur) =
                read_conflict_versions(&alice, ".evidence/dst/alpha.json")
                    .await
                    .unwrap();
            let theirs_str = theirs_v.expect("theirs version must be shown for renamed conflict");
            assert!(
                theirs_str.contains("ref-bob-A") && !theirs_str.contains("ref-bob-B"),
                "read_conflict_versions must show Card A's collaborator receipt, got:\n{theirs_str}"
            );

            resolve_sync_conflict(&alice, ".evidence/dst/alpha.json", ConflictSide::Theirs)
                .await
                .unwrap();
            let resumed = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(resumed, SyncOutcome::Synced { pushed: true, .. }),
                "expected clean resume, got {resumed:?}"
            );

            let ws_final = Workspace::load(&alice).unwrap();
            let ev_dst = ws_final.load_evidence("dst", "alpha");
            let ev_third = ws_final.load_evidence("third", "alpha");
            assert_eq!(
                ev_dst.referee.as_ref().unwrap().reviewer,
                "ref-bob-A",
                "Card A at dst/alpha must receive Card A's collaborator receipt"
            );
            assert_eq!(ev_dst.referee.as_ref().unwrap().verdict, RefereeVerdict::Fail);
            assert_eq!(
                ev_third.referee.as_ref().unwrap().reviewer,
                "ref-bob-B",
                "Card B at third/alpha must keep Card B's receipt"
            );
            assert!(!alice.join(".evidence/main/alpha.json").exists());
        }

        // 2. Cross-side chained move (HEAD moves main->dst while MERGE_HEAD moves dst->third):
        //    must pause with a conflict rather than cross-contaminating Card B with Card A's receipt.
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            crate::workspace::create_thread_with_imports(
                &alice,
                "third",
                "Third",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Card A", STMT_A, PROOF_A);
            write_test_card_md(&alice, "dst", "alpha", "Card B", STMT_B, PROOF_B);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-A",
                "ok A",
            );
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-init-B",
                "ok B",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "init cross-side"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            // Bob moves B (dst->third) and records FAIL on Card B.
            move_test_card_git(&bob, "dst", "third", "alpha");
            record_test_referee(
                &bob,
                "third",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-B",
                "fail B",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice deletes B and moves A (main->dst), recording PASS on Card A.
            fs::remove_file(alice.join("threads/dst/cards/alpha.md")).unwrap();
            fs::remove_file(alice.join(".evidence/dst/alpha.json")).unwrap();
            move_test_card_git(&alice, "main", "dst", "alpha");
            record_test_referee(
                &alice,
                "dst",
                "alpha",
                RefereeVerdict::Pass,
                "ref-alice-A",
                "ok A",
            );

            let res = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(
                    res,
                    SyncOutcome::Conflicts { ref conflicts, .. }
                        if conflicts
                            .iter()
                            .any(|c| c.reason.contains("overlaps another move on the opposite branch"))
                ),
                "cross-side chained move must pause with explicit conflict, got {res:?}"
            );
            abort_sync(&alice).await.unwrap();
        }
    });
}

#[test]
fn sync_card_move_r100_slug_reuse_and_both_renamed_reuse_preserve_fresh_evidence() {
    const STMT_A: &str =
        "For every integer $n \\ge 1$, the identity $n + 0 = n$ holds in $\\mathbb{Z}$.";
    const PROOF_A: &str =
        "By the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\ge 1$.";
    const STMT_NEW: &str = "For every positive real $x > 0$, the product $x \\cdot x^{-1}$ equals $1$ in $\\mathbb{R}$.";
    const PROOF_NEW: &str = "Every nonzero real number has a multiplicative inverse $x^{-1}$ with $x \\cdot x^{-1} = 1$.";
    let opts = SyncOptions {
        skip_source_fetch: true,
        pull_default_into_branch: true,
        ..Default::default()
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // Case 1: One side moves `main/alpha -> dst/alpha` (R100) AND creates a brand-new
        // `main/alpha` with its own `.evidence/main/alpha.json` while the peer records a FAIL
        // on the original `main/alpha`. Sync must preserve the moved FAIL at `dst/alpha` AND
        // keep the brand-new card's evidence at `main/alpha` (not delete `main/alpha.json`).
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Original A", STMT_A, PROOF_A);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-base",
                "ok base",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "base"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            // Bob records a FAIL on original `main/alpha` and pushes.
            record_test_referee(
                &bob,
                "main",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-fail",
                "fatal gap on A",
            );
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice moves `main/alpha -> dst/alpha` AND creates a brand-new `main/alpha` with a PASS.
            move_test_card_git(&alice, "main", "dst", "alpha");
            write_test_card_md(&alice, "main", "alpha", "Fresh Card", STMT_NEW, PROOF_NEW);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-alice-new",
                "ok fresh",
            );

            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ws_a = Workspace::load(&alice).unwrap();
            let ev_moved = ws_a.load_evidence("dst", "alpha");
            assert_eq!(
                ev_moved.referee.as_ref().unwrap().verdict,
                RefereeVerdict::Fail,
                "Bob's FAIL must follow moved card A to dst/alpha"
            );
            let ev_fresh = ws_a.load_evidence("main", "alpha");
            assert_eq!(
                ev_fresh.referee.as_ref().map(|r| r.reviewer.as_str()),
                Some("ref-alice-new"),
                "brand-new main/alpha evidence must survive R100 move + slug reuse"
            );
        }

        // Case 2: Both sides move `main/alpha -> dst/alpha` (R100), Bob creates an unrefereed
        // draft at `main/alpha` (no `.evidence/main/alpha.json`), and Alice creates a refereed
        // fresh card at `main/alpha`. After resolving the card markdown conflict for `main/alpha`,
        // sync must merge `.evidence/main/alpha.json` with `base = None` (so Card A's merge-base
        // receipt neither triggers a false modify/delete conflict nor leaks history/locks into
        // the brand-new card).
        {
            let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
            crate::workspace::create_thread_with_imports(
                &alice,
                "dst",
                "Dst",
                "Q",
                VerificationMode::Informal,
                vec![],
            )
            .unwrap();
            write_test_card_md(&alice, "main", "alpha", "Original A", STMT_A, PROOF_A);
            let ws_base = Workspace::load(&alice).unwrap();
            lock_card_statement(&ws_base, "main", "alpha", false).unwrap();
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-base",
                "ok base",
            );
            git_sync_test_cmd(&alice, &["add", "-A"]).await;
            git_sync_test_cmd(&alice, &["commit", "-m", "base"]).await;
            git_sync_test_cmd(&alice, &["push"]).await;
            git_sync_test_cmd(&bob, &["pull", "--ff-only"]).await;

            // Bob moves `main/alpha -> dst/alpha`, records FAIL on `dst/alpha`, and starts an
            // unrefereed new card at `main/alpha` (leaving `.evidence/main/alpha.json` absent).
            move_test_card_git(&bob, "main", "dst", "alpha");
            record_test_referee(
                &bob,
                "dst",
                "alpha",
                RefereeVerdict::Fail,
                "ref-bob-dst",
                "bob fail on dst",
            );
            write_test_card_md(&bob, "main", "alpha", "Bob Draft", STMT_NEW, "Draft proof.");
            assert!(matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));

            // Alice ALSO moves `main/alpha -> dst/alpha` and creates a brand-new refereed `main/alpha`.
            move_test_card_git(&alice, "main", "dst", "alpha");
            write_test_card_md(&alice, "main", "alpha", "Fresh Card", STMT_NEW, PROOF_NEW);
            record_test_referee(
                &alice,
                "main",
                "alpha",
                RefereeVerdict::Pass,
                "ref-alice-new",
                "ok fresh",
            );

            let res = run_sync(&alice, &opts).await.unwrap();
            assert!(
                matches!(res, SyncOutcome::Conflicts { .. }),
                "both sides drafting new main/alpha must pause on markdown conflict, got {res:?}"
            );
            resolve_sync_conflict(&alice, "threads/main/cards/alpha.md", ConflictSide::Mine)
                .await
                .unwrap();

            assert!(matches!(
                run_sync(&alice, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ));
            let ws_a = Workspace::load(&alice).unwrap();
            assert_eq!(
                ws_a.load_evidence("dst", "alpha")
                    .referee
                    .as_ref()
                    .unwrap()
                    .verdict,
                RefereeVerdict::Fail
            );
            let fresh_ev = ws_a.load_evidence("main", "alpha");
            assert_eq!(
                fresh_ev.referee.as_ref().map(|r| r.reviewer.as_str()),
                Some("ref-alice-new"),
                "both_renamed + slug reuse must preserve fresh main/alpha receipt using base = None"
            );
            assert!(
                fresh_ev.locked_statement_hash.is_none(),
                "moved Card A's merge-base statement lock must never leak into reused slug"
            );
        }
    });
}

#[test]
fn sync_tolerates_remote_lean_only_broken_lock_and_blocks_new_local_lean_break() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let (_tmp, _bare, alice, bob) = setup_pair_clones().await;
        let opts = SyncOptions {
            pull_default_into_branch: false,
            skip_source_fetch: true,
            ..Default::default()
        };

        // Alice creates a formal card with a passing Lean receipt and locks it.
        fs::create_dir_all(alice.join("threads/main/formal")).unwrap();
        fs::write(
            alice.join("threads/main/formal/Main.lean"),
            "theorem thm_a : ∀ n : Nat, n = n := fun _ => rfl\n",
        )
        .unwrap();
        let spec = crate::model::CheckSpec {
            id: "lean1".into(),
            kind: crate::model::CheckKind::FormalProof,
            path: "formal/Main.lean".into(),
            target: Some("thm_a".into()),
            module: None,
            fresh_checker: false,
            runner: None,
            description: String::new(),
        };
        fs::write(
            alice.join("threads/main/cards/c1.md"),
            "+++\ntitle = \"Locked Lean\"\nkind = \"claim\"\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"thm_a\"\n+++\n\n## Statement\nFor all $n$, $n = n$.\n",
        )
        .unwrap();
        let ws_a0 = Workspace::load(&alice).unwrap();
        let h0 = evaluate_workspace(&ws_a0)
            .card("main", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        let fsha = crate::lean::compute_check_file_hash(
            &alice,
            &alice.join("threads/main"),
            &spec,
        )
        .unwrap();
        ws_a0
            .save_evidence(
                "main",
                "c1",
                &crate::model::EvidenceFile {
                    checks: std::collections::BTreeMap::from([(
                        "lean1".into(),
                        crate::model::CheckReceipt {
                            check_id: "lean1".into(),
                            kind: crate::model::CheckKind::FormalProof,
                            claim_hash: h0,
                            file_hash: fsha,
                            passed: true,
                            exit_code: 0,
                            duration_ms: 1,
                            stdout_tail: String::new(),
                            stderr_tail: String::new(),
                            lean_axioms: Some(vec![]),
                            lean_signature: Some("thm_a : ∀ (n : Nat), n = n".into()),
                            ran_at: chrono::Utc::now(),
                            lean_import_hashes: std::collections::BTreeMap::new(),
                            spec_hash: Some(spec.spec_hash()),
                            failure_kind: None,
                        },
                    )]),
                    ..Default::default()
                },
            )
            .unwrap();
        let ws_a1 = Workspace::load(&alice).unwrap();
        lock_card_statement(&ws_a1, "main", "c1", false).unwrap();
        assert!(matches!(
            run_sync(&alice, &opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));
        assert!(matches!(
            run_sync(&bob, &opts).await.unwrap(),
            SyncOutcome::Synced { .. }
        ));

        // Alice weakens the Lean signature (statement + interface untouched) and pushes with --allow-broken-lock.
        let ws_a2 = Workspace::load(&alice).unwrap();
        ws_a2
            .update_evidence_strict("main", "c1", |ev| {
                ev.checks.get_mut("lean1").unwrap().lean_signature = Some("thm_a : True".into());
                Ok(())
            })
            .unwrap();
        let allow_opts = SyncOptions {
            allow_broken_lock: true,
            ..opts.clone()
        };
        assert!(matches!(
            run_sync(&alice, &allow_opts).await.unwrap(),
            SyncOutcome::Synced { pushed: true, .. }
        ));

        // Bob edits an unrelated card and runs `sync` WITHOUT --allow-broken-lock: must succeed.
        write_test_card_md(&bob, "main", "unrelated", "Unrelated", "Stmt.", "Proof.");
        assert!(
            matches!(
                run_sync(&bob, &opts).await.unwrap(),
                SyncOutcome::Synced { pushed: true, .. }
            ),
            "remote Lean-only broken lock must not virally block unrelated collaborator sync"
        );

        // Bob now weakens the Lean signature locally to something new: must be blocked without --allow-broken-lock.
        let ws_b = Workspace::load(&bob).unwrap();
        ws_b.update_evidence_strict("main", "c1", |ev| {
            ev.checks.get_mut("lean1").unwrap().lean_signature = Some("thm_a : 1 = 1".into());
            Ok(())
        })
        .unwrap();
        let err = run_sync(&bob, &opts).await.unwrap_err().to_string();
        assert!(
            err.contains("statement lock broken") || err.contains("--allow-broken-lock"),
            "new local Lean signature weakening must be blocked, got: {err}"
        );
    });
}
