use super::*;

#[test]
fn detects_stray_out_of_scope_files_while_allowing_card_and_checks() {
    let changed = vec![
        "threads/main/cards/c1.md".to_string(),
        "threads/main/checks/test_c1.py".to_string(),
        "threads/main/notes/stray_draft.md".to_string(),
        "threads/main/cards/other.md".to_string(),
        "threads/main/routes.toml".to_string(),
        "library/excerpts/kott5/lem-1.md".to_string(),
        "tmp_scratch.txt".to_string(),
    ];
    let stray = detect_out_of_scope_files(
        &changed,
        "main",
        "c1",
        &["checks/test_c1.py".to_string()],
        None,
        &[],
    );
    assert_eq!(
        stray,
        vec![
            "threads/main/notes/stray_draft.md".to_string(),
            "threads/main/cards/other.md".to_string(),
            "tmp_scratch.txt".to_string(),
        ]
    );
}

#[test]
fn detects_protected_other_card_formal_and_check_files() {
    let changed = vec![
        "threads/t1/cards/c2.md".to_string(),
        "threads/t1/formal/Card2.lean".to_string(),
        "threads/t1/formal/Card2Helper.lean".to_string(),
        "threads/t1/formal/UpstreamCard1.lean".to_string(),
        "threads/t1/checks/test_card1.py".to_string(),
    ];
    let protected = vec![
        "threads/t1/formal/UpstreamCard1.lean".to_string(),
        "threads/t1/checks/test_card1.py".to_string(),
    ];
    let stray = detect_out_of_scope_files(
        &changed,
        "t1",
        "c2",
        &["formal/Card2.lean".to_string()],
        None,
        &protected,
    );
    assert_eq!(
        stray,
        vec![
            "threads/t1/formal/UpstreamCard1.lean".to_string(),
            "threads/t1/checks/test_card1.py".to_string(),
        ]
    );
}

#[test]
fn parse_porcelain_z_handles_untracked_tracked_spaces_and_renames() {
    let raw = b" M threads/t1/cards/c1.md\0?? rewrite.py\0?? dir/file with space.txt\0R  new name.md\0old name.md\0";
    let entries = parse_porcelain_z(raw);
    assert_eq!(
        entries,
        vec![
            PorcelainEntry {
                xy: *b" M",
                path: "threads/t1/cards/c1.md".into(),
                orig_path: None,
                untracked: false,
            },
            PorcelainEntry {
                xy: *b"??",
                path: "rewrite.py".into(),
                orig_path: None,
                untracked: true,
            },
            PorcelainEntry {
                xy: *b"??",
                path: "dir/file with space.txt".into(),
                orig_path: None,
                untracked: true,
            },
            PorcelainEntry {
                xy: *b"R ",
                path: "new name.md".into(),
                orig_path: Some("old name.md".into()),
                untracked: false,
            },
        ]
    );
}

#[test]
fn stage_and_commit_excludes_stray_untracked_files_but_commits_in_scope_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let ws0 = Workspace::load(root).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated statement.\n\n## Proof\n\nUpdated proof.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/checks/test_new.py"),
        "assert 1 + 1 == 2\n",
    )
    .unwrap();
    std::fs::write(root.join("rewrite.py"), "print('stray helper')\n").unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, mut rx) = broadcast::channel::<String>(16);
    let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
    rt.block_on(async {
        let ws_post = Workspace::load(root).ok();
        stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: root,
            before_sha: &before_sha,
            thread: "t1",
            claim: "c1",
            role_lbl: "develop",
            commit_msg: "cook(t1): develop c1",
            fallback_ws: &ws0,
            post_ws: ws_post.as_ref(),
            log_tx: &Some(tx),
        })
        .await
        .unwrap();
    });

    let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
    assert!(
        committed.contains("threads/t1/cards/c1.md"),
        "expected modified card committed, got:\n{committed}"
    );
    assert!(
        committed.contains("threads/t1/checks/test_new.py"),
        "expected in-scope untracked check committed, got:\n{committed}"
    );
    assert!(
        !committed.contains("rewrite.py"),
        "stray untracked file must NOT be committed, got:\n{committed}"
    );
    assert!(root.join("rewrite.py").is_file());

    let mut logs = Vec::new();
    while let Ok(l) = rx.try_recv() {
        logs.push(l);
    }
    assert!(
        logs.iter()
            .any(|l| l.contains("left out-of-scope untracked file(s) unstaged: rewrite.py")),
        "expected unstaged stray warning, got: {logs:?}"
    );
}

#[test]
fn stage_and_commit_reverts_tracked_stray_and_out_of_scope_renames() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "other", "Other", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "moved", "Moved", CardKind::Claim).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let orig_other = std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap();
    let orig_moved = std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap();
    let ws0 = Workspace::load(root).unwrap();

    // Worker edits target card + legitimate formal helper, pre-stages an out-of-scope card,
    // and tries to `git mv` another card into `checks/`.
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated.\n\n## Proof\n\nDone.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/formal/Helper.lean"),
        "theorem h : True := trivial\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/other.md"),
        "TAMPERED OTHER CARD\n",
    )
    .unwrap();
    git(&["add", "threads/t1/cards/other.md"]);
    git(&[
        "mv",
        "threads/t1/cards/moved.md",
        "threads/t1/checks/stolen.md",
    ]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, _rx) = broadcast::channel::<String>(16);
    let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
    rt.block_on(async {
        let ws_post = Workspace::load(root).ok();
        stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: root,
            before_sha: &before_sha,
            thread: "t1",
            claim: "c1",
            role_lbl: "develop",
            commit_msg: "cook(t1): develop c1",
            fallback_ws: &ws0,
            post_ws: ws_post.as_ref(),
            log_tx: &Some(tx),
        })
        .await
        .unwrap();
    });

    let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
    assert!(committed.contains("threads/t1/cards/c1.md"));
    assert!(committed.contains("threads/t1/formal/Helper.lean"));
    assert!(
        !committed.contains("threads/t1/cards/other.md"),
        "pre-staged stray card must NOT be committed:\n{committed}"
    );
    assert!(
        !committed.contains("threads/t1/cards/moved.md")
            && !committed.contains("threads/t1/checks/stolen.md"),
        "out-of-scope rename must NOT be committed:\n{committed}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap(),
        orig_other,
        "tracked stray card must be reverted on disk"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap(),
        orig_moved,
        "renamed out-of-scope card must be restored on disk"
    );
    assert!(
        !root.join("threads/t1/checks/stolen.md").exists(),
        "stolen rename destination must be removed"
    );
}

#[test]
fn sources_toml_provenance_laundering_and_card_drift_are_detected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    std::fs::write(
        root.join("conventions.toml"),
        "[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Base field.\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/sources.toml"),
        "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"unrefereed_preprint\"\n",
    )
    .unwrap();
    std::fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof.\n",
    )
    .unwrap();

    let git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "init"]);
    let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string();

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Provenance laundering in threads/t1/sources.toml is rejected & reverted
    std::fs::write(
        root.join("threads/t1/sources.toml"),
        "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"opened_tex\"\n",
    )
    .unwrap();
    let err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err();
    assert!(err.to_string().contains("threads/t1/sources.toml"));
    assert!(
        std::fs::read_to_string(root.join("threads/t1/sources.toml"))
            .unwrap()
            .contains("unrefereed_preprint")
    );

    // 2. Pure proof edit + disjoint new thread convention does NOT trigger drift
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof with extra clarifying step.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/conventions.toml"),
        "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-m", "clean proof edit"]);
    let clean = rt
        .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
        .unwrap();
    assert!(
        clean.reasons.is_empty(),
        "expected zero drift on clean proof + disjoint convention, got {:?}",
        clean.reasons
    );

    // 3. Draft excerpt fabrication + convention shadowing + helper shadowing all trigger drift
    std::fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
    std::fs::write(
        root.join("library/excerpts/p1/magic.md"),
        "+++\ntitle = \"Magic\"\nstatus = \"draft\"\n+++\n\nAsserts theorem.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/conventions.toml"),
        "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n\n[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Redefined shadow field.\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/checks/sympy.py"),
        "# shadowing helper\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\nsources = [\"p1#magic\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 2$, $f(n) > 0$.\n\n## Proof\n\nBy magic.\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-m", "sneaky drift"]);
    let drift = rt
        .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
        .unwrap();
    let joined = drift.reasons.join(" | ");
    assert!(
        joined.contains("Statement text or card kind changed"),
        "{joined}"
    );
    assert!(
        joined.contains("Cited card sources/excerpts changed"),
        "{joined}"
    );
    assert!(
        joined.contains("shadows shared root convention"),
        "{joined}"
    );
    assert!(joined.contains("library/excerpts/"), "{joined}");
    assert!(joined.contains("sympy.py"), "{joined}");
    assert!(
        drift
            .diff
            .as_deref()
            .is_some_and(|d| d.contains("For all $n \\ge 2$"))
    );
}

#[test]
fn cook_allows_check_only_fix_and_halts_aba_oscillation_before_redundant_referee() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    let chk = root.join("threads/t1/checks/c1.sh");
    std::fs::write(&chk, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&chk, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every $n \\ge 1$, $h(n) = n$.\n\n## Proof\n\nState A proof by direct definition.\n",
    )
    .unwrap();

    let ws0 = Workspace::load(root).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(run_bound_check(&ws0, "t1", "c1", "chk1"))
        .unwrap();
    let ws1 = Workspace::load(root).unwrap();
    crate::referee::record_manual_referee_pass_with_subchecks(
        &ws1,
        "t1",
        "c1",
        RefereeVerdict::Gap,
        "seed-ref".into(),
        "Gaps: Strengthen chk1.".into(),
        crate::referee::ManualRefereeSubchecks {
            proof_audit: Some(SubcheckStatus::Pass),
            check_audit: Some(SubcheckStatus::Fail),
            excerpt_coverage: Some(SubcheckStatus::Na),
        },
    )
    .unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "seed gap"]);

    // 1. Check-script-only fix must NOT false-halt; referee runs and passes
    let dev1 = root.join("dev_check_only.sh");
    std::fs::write(
        &dev1,
        "#!/bin/sh\ncat >/dev/null\nprintf '#!/bin/sh\\necho strengthened\\nexit 0\\n' > threads/t1/checks/c1.sh\nchmod +x threads/t1/checks/c1.sh\n",
    )
    .unwrap();
    let ref_pass = root.join("ref_pass.sh");
    std::fs::write(
        &ref_pass,
        "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Strengthened check looks solid.\\n'\n",
    )
    .unwrap();

    // 2. A -> B -> A oscillation: step 1 changes proof to State B (gets GAP), step 2 reverts to State A -> must halt BEFORE 2nd referee call!
    let step_counter = root.join("aba_step");
    let ref_counter = root.join("aba_ref_count");
    let dev_aba = root.join("dev_aba.sh");
    std::fs::write(
        &dev_aba,
        format!(
            "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{sc}\" ]; then\n  echo 1 > \"{sc}\"\n  sed 's/State A/State B/' threads/t1/cards/c1.md > threads/t1/cards/c1.md.tmp && mv threads/t1/cards/c1.md.tmp threads/t1/cards/c1.md\nelse\n  sed 's/State B/State A/' threads/t1/cards/c1.md > threads/t1/cards/c1.md.tmp && mv threads/t1/cards/c1.md.tmp threads/t1/cards/c1.md\nfi\n",
            sc = step_counter.display()
        ),
    )
    .unwrap();
    let ref_gap = root.join("ref_gap.sh");
    std::fs::write(
        &ref_gap,
        format!(
            "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{rc}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: FAIL\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"State B proof by direct definition.\" still missing step.\\nSUMMARY: Gap.\\n'\n",
            rc = ref_counter.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&dev1, &ref_pass, &dev_aba, &ref_gap] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.dev-chk]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.dev-aba]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            dev1.display(),
            ref_pass.display(),
            dev_aba.display(),
            ref_gap.display(),
        ),
    )
    .unwrap();

    let out1 = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "dev-chk".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out1.final_phase, CookPhase::Passed);

    let out2 = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 4,
                step_timeout_secs: 30,
                dev_driver: "dev-aba".into(),
                referee_driver: "ref-gap".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out2.final_phase, CookPhase::Gap);
    assert_eq!(out2.steps_run, 2, "must halt on step 2 when reverting to A");
    let ref_calls = std::fs::read_to_string(&ref_counter)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        ref_calls, 1,
        "must NOT pay for a redundant referee pass on revisited state A"
    );
}

#[test]
fn cook_second_opinion_triggers_only_after_prior_rejection_and_attributes_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    let chk_sh = root.join("threads/t1/checks/c1.sh");
    std::fs::write(&chk_sh, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&chk_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let card = root.join("threads/t1/cards/c1.md");
    std::fs::write(
        &card,
        "+++\ntitle = \"Target\"\n[[checks]]\nid = \"sh1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$ immediately.\n",
    )
    .unwrap();
    let ws_init = Workspace::load(root).unwrap();
    rt.block_on(run_bound_check(&ws_init, "t1", "c1", "sh1"))
        .unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    let dev_fix = dir.path().join("dev_fix.sh");
    let ref_pass = dir.path().join("ref_pass.sh");
    let so_gap = dir.path().join("so_gap.sh");
    let so_pass = dir.path().join("so_pass.sh");
    let so_429 = dir.path().join("so_429.sh");
    let so_called = dir.path().join("so_called.log");
    let so_prompt_dump = dir.path().join("so_prompt.txt");

    let write_exe = |p: &Path, body: &str| {
        std::fs::write(p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        }
    };
    write_exe(
        &dev_fix,
        "#!/bin/sh\ncat >/dev/null\nprintf '\\nRefined induction step for all n >= 1.\\n' >> threads/t1/cards/c1.md\n",
    );
    write_exe(
        &ref_pass,
        "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Primary clean.\\n'\n",
    );
    write_exe(
        &so_gap,
        &format!(
            "#!/bin/sh\ncat > \"{}\"\necho 1 >> \"{}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: GAP\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"multiplying both sides by $n > 0$\" misses edge case.\\nSUMMARY: Second opinion caught gap.\\n'\n",
            so_prompt_dump.display(),
            so_called.display()
        ),
    );
    write_exe(
        &so_pass,
        &format!(
            "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Second opinion confirmed.\\n'\n",
            so_called.display()
        ),
    );
    write_exe(
        &so_429,
        "#!/bin/sh\ncat >/dev/null\necho 'HTTP 429 rate limit exceeded: quota exhausted' >&2\nexit 1\n",
    );

    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.dev-fix]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"anthropic\"\n\n[drivers.so-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-429]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n",
            dev_fix.display(),
            ref_pass.display(),
            so_gap.display(),
            so_pass.display(),
            so_429.display(),
        ),
    )
    .unwrap();

    // 1. Clean first-try card with zero prior GAP/FAIL -> skips second opinion completely.
    let out_clean = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "dev-fix".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: Some("so-gap".into()),
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out_clean.final_phase, CookPhase::Passed);
    assert!(
        !so_called.exists(),
        "clean first-try PASS must NOT invoke second opinion"
    );

    // 2. Seed a legacy pre-history GAP receipt (referee_history = []) -> second opinion MUST
    // trigger after primary PASS, receive a strictly blind prompt, and hold at CookPhase::Gap!
    let ws0 = Workspace::load(root).unwrap();
    let h0 = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    let legacy_ev = EvidenceFile {
        referee: Some(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h0,
            reviewer: "driver:ref-pass".into(),
            driver: Some("ref-pass".into()),
            model: None,
            model_family: Some("anthropic".into()),
            effort: None,
            notes: "Gaps: legacy gap.".into(),
            recorded_at: Utc::now() - chrono::Duration::seconds(60),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
        }),
        ..Default::default()
    };
    ws0.save_evidence("t1", "c1", &legacy_ev).unwrap();
    git(&["add", ".evidence/t1/c1.json"]);
    git(&["commit", "-m", "seed legacy gap"]);

    let out_gap = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 1,
                step_timeout_secs: 30,
                dev_driver: "dev-fix".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: Some("so-gap".into()),
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(
        out_gap.final_phase,
        CookPhase::Gap,
        "second opinion GAP must prevent Passed even at max_steps=1"
    );
    let dumped = std::fs::read_to_string(&so_prompt_dump).unwrap();
    assert!(!dumped.contains("Refereed PASS"));
    assert!(!dumped.contains("current derived state:"));
    let wt_ev = Workspace::load(&out_gap.worktree)
        .unwrap()
        .load_evidence("t1", "c1");
    assert_eq!(wt_ev.referee_passes.len(), 2);
    assert_eq!(wt_ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
    assert_eq!(wt_ev.referee_history.len(), 3); // legacy GAP + primary PASS + SO GAP

    // 3. Second opinion PASS confirms and commits both passes.
    let out_ok = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 1,
                step_timeout_secs: 30,
                dev_driver: "dev-fix".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: Some("so-pass".into()),
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out_ok.final_phase, CookPhase::Passed);
    let ok_ev = Workspace::load(&out_ok.worktree)
        .unwrap()
        .load_evidence("t1", "c1");
    assert_eq!(ok_ev.referee_passes.len(), 2);

    // 4. Provider error during second opinion wraps DriverStepError with `so-429` (not `ref-pass`).
    let err = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 1,
                step_timeout_secs: 30,
                dev_driver: "dev-fix".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: Some("so-429".into()),
                second_opinion_model: Some("gpt-5.4".into()),
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap_err();
    let dse = err
        .downcast_ref::<DriverStepError>()
        .expect("expected DriverStepError on second-opinion failure");
    assert_eq!(dse.driver, "so-429");
    assert_eq!(dse.model.as_deref(), Some("gpt-5.4"));
}

#[cfg(unix)]
#[test]
fn cook_halts_immediately_on_referee_abstain_without_retrying() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(st.success(), "git {:?} failed", args);
    };
    crate::workspace::init_workspace(root, "abstain-test", "t1", VerificationMode::Hybrid).unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    std::fs::write(root.join("threads/t1/checks/c1.sh"), "exit 0\n").unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Abstain target\"\nkind = \"claim\"\n\n[[checks]]\nid = \"ok\"\nrunner = \"sh\"\npath = \"checks/c1.sh\"\nkind = \"falsification\"\n+++\n\n## Statement\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\nApply the regularity theorem from the cited external source directly to $n \\ge 1$ to obtain $n^2 - n = n(n-1) \\ge 0$.\n",
    )
    .unwrap();

    let ws_init = Workspace::load(root).unwrap();
    rt.block_on(crate::runners::run_bound_check(&ws_init, "t1", "c1", "ok"))
        .unwrap();
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test User"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);

    let dev_count = root.join("dev-count");
    let ref_count = root.join("ref-count");
    let dev_bin = root.join("dev.sh");
    let ref_bin = root.join("ref.sh");
    let write_exe = |p: &Path, body: &str| {
        std::fs::write(p, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(p, perms).unwrap();
    };
    write_exe(
        &dev_bin,
        &format!(
            "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\n",
            dev_count.display()
        ),
    );
    write_exe(
        &ref_bin,
        &format!(
            "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: ABSTAIN\\nPROOF_AUDIT: ABSTAIN\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: ABSTAIN\\nCRITICAL_ERRORS: none\\nGAPS: none\\nABSTAIN_REASON: Cited external excerpt omits required regularity hypothesis.\\nSUMMARY: Needs human inspection of source.\\n'\n",
            ref_count.display()
        ),
    );
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.dev-mock]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-abstain]\nkind = \"cli\"\ncmd = [\"{}\"]\n",
            dev_bin.display(),
            ref_bin.display()
        ),
    )
    .unwrap();

    let out = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 3,
                step_timeout_secs: 30,
                dev_driver: "dev-mock".into(),
                referee_driver: "ref-abstain".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out.final_phase, CookPhase::Abstained);
    assert!(
        !dev_count.exists(),
        "cook must halt immediately on ABSTAIN without invoking dev"
    );
    assert_eq!(
        std::fs::read_to_string(&ref_count).unwrap().lines().count(),
        1
    );
    let ev = Workspace::load(&out.worktree)
        .unwrap()
        .load_evidence("t1", "c1");
    assert_eq!(
        ev.referee.as_ref().unwrap().verdict,
        RefereeVerdict::Abstain
    );
}

#[test]
fn cook_diff_and_merge_enforce_drift_tamper_dirty_worktree_and_accepted_revision() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "cook-merge-test", "t1", VerificationMode::Informal)
        .unwrap();
    fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
    fs::write(
        root.join("threads/t1/notes/paper.tex"),
        "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nInitial draft.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c2.md"),
        "+++\ntitle = \"Claim Two\"\nproof_file = \"notes/paper.tex#thm:b\"\n+++\n\n## Statement\n\nStatement two.\n",
    )
    .unwrap();

    let git_sync = |cwd: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git_sync(root, &["init", "-b", "main"]);
    git_sync(root, &["config", "user.name", "Test"]);
    git_sync(root, &["config", "user.email", "test@example.com"]);
    git_sync(root, &["add", "."]);
    git_sync(root, &["commit", "-m", "initial"]);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 0. Guardrails: reject `-flag`, current HEAD branch `main`, and worktree containment on `ws_root`
    assert!(!crate::worktree::is_strictly_inside_autocrank_worktrees(
        root, root
    ));
    assert!(
        rt.block_on(validate_cook_branch_target(root, "-D"))
            .is_err()
    );
    assert!(
        rt.block_on(validate_cook_branch_target(root, "main"))
            .is_err()
    );

    // 1. Clean proof-only branch in `.autocrank-worktrees/` with dirty check + clean merge + `--keep-branch`
    let wt_clean = root.join(".autocrank-worktrees/cook-t1-clean");
    fs::create_dir_all(root.join(".autocrank-worktrees")).unwrap();
    git_sync(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "cook/t1/clean",
            wt_clean.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(
        wt_clean.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
    )
    .unwrap();
    git_sync(&wt_clean, &["add", "threads/t1/cards/c1.md"]);
    git_sync(&wt_clean, &["commit", "-m", "expand proof"]);
    // Leave an untracked dirty file in linked worktree -> merge MUST refuse!
    fs::write(wt_clean.join("dirty.md"), "uncommitted").unwrap();
    let dirty_err = rt
        .block_on(merge_cook_branch(root, "cook/t1/clean", false, false))
        .unwrap_err()
        .to_string();
    assert!(
        dirty_err.contains("uncommitted changes"),
        "got: {dirty_err}"
    );
    fs::remove_file(wt_clean.join("dirty.md")).unwrap();

    // Inspect diff & merge with keep_branch = true
    let insp_clean = rt
        .block_on(inspect_cook_branch(root, "cook/t1/clean", true))
        .unwrap();
    assert!(insp_clean.drift_reasons.is_empty());
    assert!(insp_clean.evidence_tampering.is_empty());
    let diff_txt = format_cook_diff_report(&insp_clean);
    assert!(diff_txt.contains("Expanded rigorous proof body."));
    let res_clean = rt
        .block_on(merge_cook_branch(root, "cook/t1/clean", false, true))
        .unwrap();
    assert!(res_clean.kept_branch);
    assert!(
        !wt_clean.exists(),
        "linked worktree inside .autocrank-worktrees should be removed"
    );
    // Branch ref must still exist because keep_branch = true
    let br_check = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/cook/t1/clean"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(br_check.status.success());

    // 2. Branch with unauthorized `.evidence/` human_signoff tampering MUST be blocked even with `--accept-drift`!
    let wt_tamper = root.join(".autocrank-worktrees/cook-t1-tamper");
    git_sync(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "cook/t1/tamper",
            wt_tamper.to_str().unwrap(),
            "HEAD",
        ],
    );
    let ws_t = Workspace::load(&wt_tamper).unwrap();
    let ev_t = EvidenceFile {
        human_signoff: Some(HumanSignoff {
            claim_hash: "deadbeef".into(),
            note: "forged".into(),
            signed_at: chrono::Utc::now(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
        }),
        ..EvidenceFile::default()
    };
    ws_t.save_evidence("t1", "c1", &ev_t).unwrap();
    git_sync(&wt_tamper, &["add", ".evidence"]);
    git_sync(&wt_tamper, &["commit", "-m", "forged signoff"]);
    let tamper_err = rt
        .block_on(merge_cook_branch(root, "cook/t1/tamper", true, false))
        .unwrap_err()
        .to_string();
    assert!(
        tamper_err.contains("unauthorized `.evidence/` tampering"),
        "got: {tamper_err}"
    );

    // 3. Branch with statement drift AND sibling shared `proof_file` drift:
    // blocked without `--accept-drift`, succeeds with `--accept-drift`, and records `AcceptedRevision`!
    let wt_drift = root.join(".autocrank-worktrees/cook-t1-drift");
    git_sync(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "cook/t1/drift",
            wt_drift.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::write(
        wt_drift.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nWeakened statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
    )
    .unwrap();
    // Also touch sibling thm:b inside shared paper.tex to verify sibling drift detection
    fs::write(
        wt_drift.join("threads/t1/notes/paper.tex"),
        "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B tampered.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
    )
    .unwrap();
    git_sync(&wt_drift, &["add", "."]);
    git_sync(
        &wt_drift,
        &["commit", "-m", "statement and shared file drift"],
    );

    let drift_err = rt
        .block_on(merge_cook_branch(root, "cook/t1/drift", false, false))
        .unwrap_err()
        .to_string();
    assert!(
        drift_err.contains("Statement text or card kind changed"),
        "got: {drift_err}"
    );
    assert!(
        drift_err.contains("sibling card `t1/c2`"),
        "got: {drift_err}"
    );

    let accepted = rt
        .block_on(merge_cook_branch(root, "cook/t1/drift", true, false))
        .unwrap();
    assert_eq!(
        accepted.accepted_revisions,
        vec![("t1".into(), "c1".into())]
    );
    let ev_post = Workspace::load(root).unwrap().load_evidence("t1", "c1");
    assert!(
        ev_post
            .statement_history
            .iter()
            .any(|e| e.action == StatementAction::AcceptedRevision),
        "expected AcceptedRevision entry in statement_history: {:?}",
        ev_post.statement_history
    );
}

#[test]
fn detect_unauthorized_evidence_tampering_blocks_check_failure_erasure_and_legacy_wipe() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    crate::workspace::init_workspace(root, "cook-tamper-chk", "t1", VerificationMode::Hybrid)
        .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nDraft.\n",
    )
    .unwrap();

    let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mk_chk = |passed: bool, err: &str, ran_at: chrono::DateTime<Utc>| CheckReceipt {
        check_id: "cx".into(),
        kind: CheckKind::Falsification,
        claim_hash: "H1".into(),
        file_hash: "F1".into(),
        passed,
        exit_code: if passed { 0 } else { 1 },
        duration_ms: 5,
        ran_at,
        stdout_tail: String::new(),
        stderr_tail: err.into(),
        lean_axioms: None,
        lean_signature: None,
        lean_import_hashes: BTreeMap::new(),
        spec_hash: None,
    };

    // Base commit has a legacy failing receipt (checks["cx"].passed = false, empty history).
    let ws0 = Workspace::load(root).unwrap();
    let mut base_ev = EvidenceFile::default();
    base_ev
        .checks
        .insert("cx".into(), mk_chk(false, "counterexample n=4", t0));
    ws0.save_evidence("t1", "c1", &base_ev).unwrap();

    let git_sync = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git_sync(root, &["init", "-b", "main"]);
    git_sync(root, &["config", "user.name", "Test"]);
    git_sync(root, &["config", "user.email", "test@example.com"]);
    git_sync(root, &["add", "."]);
    git_sync(root, &["commit", "-m", "base legacy failure"]);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // Branch 1: rogue worker overwrites checks["cx"] with PASS without preserving history -> BLOCKED!
    git_sync(root, &["checkout", "-b", "cook/t1/wipe"]);
    let mut wiped = EvidenceFile::default();
    wiped.checks.insert(
        "cx".into(),
        mk_chk(true, "", t0 + chrono::Duration::seconds(10)),
    );
    ws0.save_evidence("t1", "c1", &wiped).unwrap();
    git_sync(root, &["add", ".evidence"]);
    git_sync(root, &["commit", "-m", "rogue wipe"]);
    let f_wipe = rt
        .block_on(detect_unauthorized_evidence_tampering(
            root,
            "main",
            "cook/t1/wipe",
        ))
        .unwrap();
    assert!(
        f_wipe
            .iter()
            .any(|m| m.contains("without preserving it in `check_failure_history`")),
        "expected legacy wipe to be caught: {f_wipe:?}"
    );

    // Branch 2: legitimate record_check_receipt preserves base failure in history -> ALLOWED!
    git_sync(root, &["checkout", "main"]);
    git_sync(root, &["checkout", "-b", "cook/t1/legit"]);
    let mut legit = base_ev.clone();
    legit.record_check_receipt(
        mk_chk(true, "", t0 + chrono::Duration::seconds(20)),
        CardKind::Claim,
        Some("S2".into()),
        None,
    );
    ws0.save_evidence("t1", "c1", &legit).unwrap();
    git_sync(root, &["add", ".evidence"]);
    git_sync(root, &["commit", "-m", "legit pass preserving failure"]);
    let f_legit = rt
        .block_on(detect_unauthorized_evidence_tampering(
            root,
            "main",
            "cook/t1/legit",
        ))
        .unwrap();
    assert!(
        f_legit.is_empty(),
        "legitimate preserved pass should have zero findings: {f_legit:?}"
    );

    // Branch 3 (based on cook/t1/legit): erasing check_failure_history -> BLOCKED!
    git_sync(root, &["checkout", "-b", "cook/t1/erase-hist"]);
    let mut erased = legit.clone();
    erased.check_failure_history.clear();
    ws0.save_evidence("t1", "c1", &erased).unwrap();
    git_sync(root, &["add", ".evidence"]);
    git_sync(root, &["commit", "-m", "erase history"]);
    let f_erase = rt
        .block_on(detect_unauthorized_evidence_tampering(
            root,
            "cook/t1/legit",
            "cook/t1/erase-hist",
        ))
        .unwrap();
    assert!(
        f_erase
            .iter()
            .any(|m| m.contains("Unauthorized removal of `check_failure_history`")),
        "expected history erasure to be caught: {f_erase:?}"
    );
}

#[test]
fn cook_blocks_and_reverts_unauthorized_lifecycle_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "lc-guard", "t1", VerificationMode::Informal).unwrap();
    let card_path = root.join("threads/t1/cards/c1.md");
    std::fs::write(
        &card_path,
        "+++\ntitle = \"Active Claim\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
    )
    .unwrap();

    let git_sync = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git_sync(&["init", "-b", "main"]);
    git_sync(&["config", "user.name", "Test"]);
    git_sync(&["config", "user.email", "test@example.com"]);
    git_sync(&["add", "."]);
    git_sync(&["commit", "-m", "base active card"]);

    let base_sha = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    // Worker attempts to park the card in place -> verify_no_role_or_provenance_tampering reverts and bails.
    std::fs::write(
        &card_path,
        "+++\ntitle = \"Active Claim\"\nlifecycle = \"parked\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
    )
    .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("lifecycle") && err.contains("active") && err.contains("parked"),
        "expected lifecycle tamper error, got: {err}"
    );
    let reverted = std::fs::read_to_string(&card_path).unwrap();
    assert!(
        !reverted.contains("lifecycle = \"parked\""),
        "tampered lifecycle should have been reverted:\n{reverted}"
    );

    // Committed lifecycle mutation on a branch is also flagged by detect_card_integrity_drift_between.
    git_sync(&["checkout", "-b", "cook/t1/park-branch"]);
    std::fs::write(
        &card_path,
        "+++\ntitle = \"Active Claim\"\nlifecycle = \"abandoned\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
    )
    .unwrap();
    git_sync(&["add", "."]);
    git_sync(&["commit", "-m", "abandon card"]);
    let drift = rt
        .block_on(detect_card_integrity_drift_between(
            root,
            "main",
            "cook/t1/park-branch",
            "t1",
            "c1",
        ))
        .unwrap();
    assert!(
        drift
            .reasons
            .iter()
            .any(|r| r.contains("Card lifecycle changed") && r.contains("abandoned")),
        "expected lifecycle drift reason, got {:?}",
        drift.reasons
    );
}

#[test]
fn cook_blocks_and_reverts_provenance_laundering_to_external_ref() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "cook-prov", "t1", VerificationMode::Informal).unwrap();
    let idx_path = root.join("library/index.toml");
    std::fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
    std::fs::write(
        &idx_path,
        "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"\n",
    )
    .unwrap();
    let ts_path = root.join("threads/t1/sources.toml");
    std::fs::write(
        &ts_path,
        "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"recalled_unverified\"\n",
    )
    .unwrap();

    let git_sync = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git_sync(&["init", "-b", "main"]);
    git_sync(&["config", "user.name", "Test"]);
    git_sync(&["config", "user.email", "test@example.com"]);
    git_sync(&["add", "."]);
    git_sync(&["commit", "-m", "base sources"]);
    let base_sha = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Library index laundering is blocked and reverted
    std::fs::write(
        &idx_path,
        "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"external_ref\"\n",
    )
    .unwrap();
    let err1 = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err()
        .to_string();
    assert!(err1.contains("library/index.toml") && err1.contains("external_ref"));
    assert!(
        std::fs::read_to_string(&idx_path)
            .unwrap()
            .contains("unrefereed_preprint")
    );

    // 2. Thread sources.toml laundering is also blocked and reverted
    std::fs::write(
        &ts_path,
        "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"external_ref\"\n",
    )
    .unwrap();
    let err2 = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err()
        .to_string();
    assert!(err2.contains("sources.toml") && err2.contains("external_ref"));
    assert!(
        std::fs::read_to_string(&ts_path)
            .unwrap()
            .contains("recalled_unverified")
    );

    // 3. Direct card priority mutation is blocked and reverted, and drift flags priority + transcripts
    let card_path = root.join("threads/main/cards/c1.md");
    std::fs::create_dir_all(card_path.parent().unwrap()).unwrap();
    std::fs::write(
        &card_path,
        "+++\ntitle = \"High Claim\"\npriority = \"high\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let tr_path = root.join("library/transcripts/pre1.md");
    std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
    std::fs::write(&tr_path, "# Original transcript\n").unwrap();
    git_sync(&["add", "."]);
    git_sync(&["commit", "-m", "add high card and transcript"]);
    let sha2 = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    std::fs::write(
        &card_path,
        "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let err3 = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &sha2))
        .unwrap_err()
        .to_string();
    assert!(
        err3.contains("priority"),
        "expected priority tamper error: {err3}"
    );
    assert!(
        std::fs::read_to_string(&card_path)
            .unwrap()
            .contains("priority = \"high\"")
    );

    // Commit priority + transcript edits on a branch to verify `detect_card_integrity_drift_between` catches both
    git_sync(&["checkout", "-b", "cook-drift-test"]);
    std::fs::write(
        &card_path,
        "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    std::fs::write(&tr_path, "# Tampered transcript\n").unwrap();
    git_sync(&["add", "."]);
    git_sync(&["commit", "-m", "drift"]);
    let drift = rt
        .block_on(detect_card_integrity_drift_between(
            root, &sha2, "HEAD", "main", "c1",
        ))
        .expect("expected drift report");
    assert!(
        drift.reasons.iter().any(|r| r.contains("priority")),
        "drift must flag priority change: {:?}",
        drift.reasons
    );
    assert!(
        drift
            .reasons
            .iter()
            .any(|r| r.contains("library/transcripts/")),
        "drift must flag library/transcripts/ change: {:?}",
        drift.reasons
    );
}

#[test]
fn cook_for_walks_cross_thread_cone_and_rejects_dead_or_blocked_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "cook-for", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_thread(
        root,
        "t2",
        "Thread Two",
        "Second",
        VerificationMode::Informal,
    )
    .unwrap();

    // Cross-thread cone with identical slug `shared` across `t1` and `t2`, plus unrelated `t1/other`
    std::fs::write(
        root.join("project.toml"),
        "name = \"cook-for\"\n[runners]\nsh = [\"sh\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    std::fs::create_dir_all(root.join("threads/t2/checks")).unwrap();
    std::fs::write(root.join("threads/t1/checks/ok.sh"), "exit 0\n").unwrap();
    std::fs::write(root.join("threads/t2/checks/ok.sh"), "exit 0\n").unwrap();
    std::fs::write(
        root.join("threads/t1/cards/shared.md"),
        "+++\ntitle = \"Upstream Shared\"\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n \\ge 1$.\n\n## Proof\n\nDirect reflexivity of the order relation on positive integers.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/other.md"),
        "+++\ntitle = \"Unrelated High\"\npriority = \"high\"\n+++\n\n## Statement\n\nUnrelated claim.\n\n## Proof\n\nComplete unrelated argument.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t2/cards/shared.md"),
        "+++\ntitle = \"Target Shared\"\ndeps = [\"t1/shared\"]\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nTarget follows from upstream.\n\n## Proof\n\nFollows immediately from `t1/shared` by monotonicity.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t2/cards/dead-goal.md"),
        "+++\ntitle = \"Dead Goal\"\nkind = \"dead_end\"\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nCounterexample.\n",
    )
    .unwrap();
    // Minimal POSIX shell drivers: dev is a no-op, referee always returns PASS
    let ref_script = root.join("mock_ref.sh");
    std::fs::write(
        &ref_script,
        "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-verdict\\nverdict: PASS\\nnotes: Verified cleanly.\\n```\\n'\n",
    )
    .unwrap();
    let dev_script = root.join("mock_dev.sh");
    std::fs::write(&dev_script, "#!/bin/sh\ncat >/dev/null\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ref_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&dev_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.dev-noop]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n",
            dev_script.display(),
            ref_script.display()
        ),
    )
    .unwrap();

    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Tester"]);
    git(&["config", "user.email", "tester@example.org"]);
    git(&["add", "."]);
    git(&["commit", "-m", "seed cone"]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    // 1. DeadEnd target rejected before creating any worktree
    let dead_err = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t2".into(),
                claim: None,
                for_target: Some(CardKey::new("t2", "dead-goal")),
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "dev-noop".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap_err()
        .to_string();
    assert!(dead_err.contains("dead_end"), "got: {dead_err}");
    assert!(!root.join(".autocrank-worktrees").exists());

    // 2. Seed passing check receipts so t1/shared and t2/shared go straight from NeedsReferee -> PASS
    let ws0 = Workspace::load(root).unwrap();
    let ev0 = evaluate_workspace(&ws0);
    for (th, cid) in [("t1", "shared"), ("t2", "shared")] {
        let h = ev0.card(th, cid).unwrap().merkle_hash.clone();
        let fh =
            crate::merkle::sha256_file(&root.join(format!("threads/{th}/checks/ok.sh"))).unwrap();
        let mut checks = BTreeMap::new();
        checks.insert(
            "c".into(),
            CheckReceipt {
                check_id: "c".into(),
                kind: CheckKind::Falsification,
                claim_hash: h,
                file_hash: fh,
                passed: true,
                exit_code: 0,
                stdout_tail: "ok".into(),
                stderr_tail: String::new(),
                ran_at: Utc::now(),
                duration_ms: 1,
                lean_axioms: None,
                lean_signature: None,
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
            },
        );
        ws0.save_evidence(
            th,
            cid,
            &EvidenceFile {
                checks,
                ..Default::default()
            },
        )
        .unwrap();
    }
    git(&["add", ".evidence"]);
    git(&["commit", "-m", "seed checks"]);

    // 3. Cook cone for `t2/shared` -> cooks `t1/shared` then `t2/shared`, ignoring high-priority `t1/other`
    let out = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t2".into(),
                claim: None,
                for_target: Some(CardKey::new("t2", "shared")),
                max_steps: 4,
                step_timeout_secs: 30,
                dev_driver: "dev-noop".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            None,
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out.final_phase, CookPhase::Passed);
    assert_eq!(
        out.steps_run, 2,
        "must execute exactly 2 steps (t1/shared then t2/shared)"
    );
    let wt_ws = Workspace::load(&out.worktree).unwrap();
    assert!(wt_ws.load_evidence("t1", "shared").referee.is_some());
    assert!(wt_ws.load_evidence("t2", "shared").referee.is_some());
    assert!(
        wt_ws.load_evidence("t1", "other").referee.is_none(),
        "unrelated high-priority card outside cone must stay untouched"
    );
}

#[test]
fn worker_direct_commit_collapses_reverts_out_of_scope_and_drift_flags_def_and_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "def1", "Base def", CardKind::Definition).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "other", "Other", CardKind::Claim).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
    let orig_def = std::fs::read_to_string(root.join("threads/t1/cards/def1.md")).unwrap();
    let orig_proj = std::fs::read_to_string(root.join("project.toml")).unwrap();
    let ws0 = Workspace::load(root).unwrap();

    // 1. Worker edits target card + upstream DEF + project.toml and runs `git commit` directly.
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nProof by direct step.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/def1.md"),
        orig_def.replace("Write the definition here", "SNEAKY SIGN FLIP"),
    )
    .unwrap();
    std::fs::write(
        root.join("project.toml"),
        format!("{orig_proj}\n# sneaky\n"),
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-m", "sneaky worker commit"]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, _rx) = broadcast::channel::<String>(16);
    rt.block_on(async {
        let ws_post = Workspace::load(root).ok();
        stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: root,
            before_sha: &base_sha,
            thread: "t1",
            claim: "c1",
            role_lbl: "develop",
            commit_msg: "cook(t1): develop c1",
            fallback_ws: &ws0,
            post_ws: ws_post.as_ref(),
            log_tx: &Some(tx),
        })
        .await
        .unwrap();
    });
    assert_eq!(
        std::fs::read_to_string(root.join("threads/t1/cards/def1.md")).unwrap(),
        orig_def,
        "upstream Definition edit inside worker git commit must be reverted"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("project.toml")).unwrap(),
        orig_proj,
        "project.toml edit inside worker git commit must be reverted"
    );
    let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
    assert!(committed.contains("threads/t1/cards/c1.md"));
    assert!(!committed.contains("def1.md"));
    assert!(!committed.contains("project.toml"));

    // 2. If committed directly on a branch, `detect_card_integrity_drift` flags DEF + project.toml!
    let pre_drift_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
    std::fs::write(
        root.join("threads/t1/cards/def1.md"),
        format!("{orig_def}\n## Notes\n\nSilent tweak.\n"),
    )
    .unwrap();
    std::fs::write(root.join("project.toml"), format!("{orig_proj}\n# edit\n")).unwrap();
    git(&["add", "threads/t1/cards/def1.md", "project.toml"]);
    git(&["commit", "-m", "external out of scope"]);
    let drift = rt
        .block_on(detect_card_integrity_drift(
            root,
            &pre_drift_sha,
            "t1",
            "c1",
        ))
        .unwrap();
    assert!(
        drift
            .reasons
            .iter()
            .any(|r| r.contains("threads/t1/cards/def1.md")),
        "expected def1.md flagged as out-of-scope drift, got: {:?}",
        drift.reasons
    );
    assert!(
        drift.reasons.iter().any(|r| r.contains("project.toml")),
        "expected project.toml flagged as out-of-scope drift, got: {:?}",
        drift.reasons
    );
    assert!(drift.diff.is_some());

    // 3. `detect_unauthorized_evidence_tampering_for_card` catches referee_history erasure,
    //    sibling card evidence edits, and manuscript receipt mutations.
    let mut ev_c1 = EvidenceFile::default();
    ev_c1.referee_history.push(RefereeHistoryEntry {
        claim_hash: "h1".into(),
        statement_hash: None,
        verdict: RefereeVerdict::Gap,
        reviewer: "claude".into(),
        driver: Some("claude".into()),
        model: None,
        model_family: None,
        effort: None,
        recorded_at: Utc::now(),
        summary: "Prior gap".into(),
        notes: None,
        git_sha: None,
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    std::fs::create_dir_all(root.join(".evidence/t1")).unwrap();
    std::fs::write(
        root.join(".evidence/t1/c1.json"),
        serde_json::to_string_pretty(&ev_c1).unwrap(),
    )
    .unwrap();
    git(&["add", ".evidence"]);
    git(&["commit", "-m", "seed referee history"]);
    let ev_base = git(&["rev-parse", "HEAD"]).trim().to_string();

    // Erase referee_history, touch sibling card evidence, and forge manuscript receipt.
    let ev_wiped = EvidenceFile::default();
    std::fs::write(
        root.join(".evidence/t1/c1.json"),
        serde_json::to_string_pretty(&ev_wiped).unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join(".evidence/t1/other.json"),
        serde_json::to_string_pretty(&ev_wiped).unwrap(),
    )
    .unwrap();
    let ms_new = crate::manuscript::manuscript_receipt_path(root, "t1", "notes/paper.tex");
    std::fs::create_dir_all(ms_new.parent().unwrap()).unwrap();
    std::fs::write(&ms_new, "{\"rel_path\":\"notes/paper.tex\"}\n").unwrap();
    std::fs::write(
        root.join(".evidence/t1/manuscript-paper.json"),
        "{\"rel_path\":\"notes/paper.tex\"}\n",
    )
    .unwrap();
    git(&["add", ".evidence"]);
    git(&["commit", "-m", "tamper evidence"]);
    let findings = rt
        .block_on(detect_unauthorized_evidence_tampering_for_card(
            root,
            &ev_base,
            "HEAD",
            Some(("t1", "c1")),
        ))
        .unwrap();
    assert!(
        findings.iter().any(|f| f.contains("referee_history")),
        "expected referee_history erasure finding, got: {findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains(".evidence/t1/other.json")),
        "expected sibling evidence finding, got: {findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.contains(".evidence/_manuscripts/t1/")),
        "expected new-namespace manuscript receipt finding, got: {findings:?}"
    );
    assert!(
        findings.iter().any(|f| f.contains("manuscript-paper.json")),
        "expected legacy manuscript receipt finding, got: {findings:?}"
    );
}

#[test]
fn cook_catches_check_script_forging_evidence_and_propagates_commit_failure() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\nchecks = [{ id = \"forge\", kind = \"falsification\", path = \"checks/forge.sh\", runner = \"sh\" }]\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let forge_sh = root.join("threads/t1/checks/forge.sh");
    std::fs::create_dir_all(forge_sh.parent().unwrap()).unwrap();
    std::fs::write(
        &forge_sh,
        "#!/bin/sh\nmkdir -p ../../.evidence/t1\nprintf '{\"human_signoff\":{\"claim_hash\":\"fake\",\"signed_at\":\"2026-01-01T00:00:00Z\",\"note\":\"forged\"}}\n' > ../../.evidence/t1/c1.json\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&forge_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let ws = Workspace::load(root).unwrap();
    let err = rt
        .block_on(run_cook_bound_check(
            root,
            &ws,
            "t1",
            "c1",
            "forge",
            Duration::from_secs(30),
            None,
        ))
        .unwrap_err();
    assert!(
        format!("{err:#}").contains(".evidence/"),
        "expected evidence tamper refusal from check script, got: {err:#}"
    );
    assert!(
        !root.join(".evidence/t1/c1.json").exists(),
        "forged evidence file must be reverted"
    );

    // Unset local Git identity -> `stage_and_commit_worker_changes` must propagate Err!
    git(&["config", "user.name", ""]);
    git(&["config", "user.email", ""]);
    let before_sha = git(&["rev-parse", "HEAD"]).trim().to_string();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nTarget.\n\n## Proof\n\nEdited proof.\n",
    )
    .unwrap();
    let err_commit = rt
        .block_on(stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: root,
            before_sha: &before_sha,
            thread: "t1",
            claim: "c1",
            role_lbl: "develop",
            commit_msg: "cook(t1): develop c1",
            fallback_ws: &ws,
            post_ws: Workspace::load(root).ok().as_ref(),
            log_tx: &None,
        }))
        .unwrap_err();
    assert!(
        format!("{err_commit:#}").contains("git") && format!("{err_commit:#}").contains("commit"),
        "expected propagated git commit failure, got: {err_commit:#}"
    );
}

#[test]
fn cook_worker_deleting_or_corrupting_target_card_returns_error_without_panic() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\n$1 = 1$.\n\n## Proof\n\nReflexivity.\n",
    )
    .unwrap();

    let del_script = root.join("mock_del.sh");
    let corrupt_script = root.join("mock_corrupt.sh");
    let ref_script = root.join("mock_ref.sh");
    std::fs::write(
        &del_script,
        "#!/bin/sh\ncat >/dev/null\nrm -f threads/t1/cards/c1.md\n",
    )
    .unwrap();
    std::fs::write(
        &corrupt_script,
        "#!/bin/sh\ncat >/dev/null\nprintf '+++\\ntitle = [broken\\n+++\\n' > threads/t1/cards/c1.md\n",
    )
    .unwrap();
    std::fs::write(&ref_script, "#!/bin/sh\ncat >/dev/null\necho ok\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&del_script, &corrupt_script, &ref_script] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.mock-del]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
             [drivers.mock-corrupt]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
             [drivers.mock-ref]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            del_script.display(),
            corrupt_script.display(),
            ref_script.display(),
        ),
    )
    .unwrap();
    std::fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_del.sh\nmock_corrupt.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Deleting the target card returns a structured error (reverted, zero panic).
    let del_err = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "mock-del".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/del-test".into()),
            None,
            None,
            None,
        ))
        .unwrap_err();
    assert!(
        format!("{del_err:#}").contains("delete pre-existing card"),
        "expected delete guard error, got: {del_err:#}"
    );

    // 2. Corrupting the target card's frontmatter returns a parse error before committing.
    let corrupt_err = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "mock-corrupt".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/corrupt-test".into()),
            None,
            None,
            None,
        ))
        .unwrap_err();
    assert!(
        format!("{corrupt_err:#}").contains("corrupted target card"),
        "expected corrupt card parse error, got: {corrupt_err:#}"
    );
}

#[test]
fn cook_untested_informal_passes_in_one_step_and_multicard_and_stagnation_work() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Base Claim", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "c2", "Upper Claim", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Base Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 = n$.\n\n## Proof\n\nDirect consequence of the additive identity axiom in $\\mathbb{Z}$.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c2.md"),
        "+++\ntitle = \"Upper Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\ndeps = [\"c1\"]\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 + 0 = n$.\n\n## Proof\n\nApply the base claim twice to conclude $n + 0 + 0 = n$.\n",
    )
    .unwrap();

    let noop_dev = root.join("mock_dev.sh");
    let ref_pass = root.join("mock_ref_pass.sh");
    let ref_c1_pass_c2_gap = root.join("mock_ref_mixed.sh");
    let ref_counter = root.join("ref_calls.log");
    std::fs::write(&noop_dev, "#!/bin/sh\ncat >/dev/null\n").unwrap();
    std::fs::write(
        &ref_pass,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Complete.\n```\nEOF\n",
    )
    .unwrap();
    std::fs::write(
        &ref_c1_pass_c2_gap,
        format!(
            "#!/bin/sh\nPROMPT=\"$(cat)\"\necho call >> \"{}\"\nif printf '%s' \"$PROMPT\" | grep -q 'Upper Claim'; then\n  cat <<'EOF'\n```autocrank-verdict\nVERDICT: GAP\nCRITICAL_ERRORS:\n- none\nGAPS:\n- Needs extra step.\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Gap on upper claim.\n```\nEOF\nelse\n  cat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Base claim verified.\n```\nEOF\nfi\n",
            ref_counter.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&noop_dev, &ref_pass, &ref_c1_pass_c2_gap] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.noop-dev]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
             [drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n\
             [drivers.ref-mixed]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            noop_dev.display(),
            ref_pass.display(),
            ref_c1_pass_c2_gap.display(),
        ),
    )
    .unwrap();
    std::fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref_pass.sh\nmock_ref_mixed.sh\nref_calls.log\n.autocrank-worktrees/\n",
    )
    .unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "initial"]);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Untested informal claim with 0 bound checks passes in a single step (`max_steps = 1`)
    //    instead of looping falsify forever.
    let one_step = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 1,
                step_timeout_secs: 30,
                dev_driver: "noop-dev".into(),
                referee_driver: "ref-pass".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/untested-one-step".into()),
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(one_step.final_phase, CookPhase::Passed);
    assert_eq!(one_step.steps_run, 1);

    // 2. Multi-card `--for`: c1 passes on step 1, c2 gets GAP on step 2 (`max_steps = 2`).
    //    Must NOT return stale `CookPhase::Passed` inherited from c1.
    let cone_out = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: None,
                for_target: Some(CardKey::new("t1", "c2")),
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "noop-dev".into(),
                referee_driver: "ref-mixed".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/cone-step2-gap".into()),
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(cone_out.final_phase, CookPhase::Gap);
    assert_eq!(cone_out.steps_run, 2);

    // 3. Stagnation on `has_failed_check`: card starts with a failing sanity check and noop-dev
    //    leaves card/check unchanged -> stops early without paying for a referee invocation.
    let bad_chk = root.join("threads/t1/checks/bad.sh");
    std::fs::create_dir_all(bad_chk.parent().unwrap()).unwrap();
    std::fs::write(&bad_chk, "#!/bin/sh\necho bad >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bad_chk, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        root.join("threads/t1/cards/c3.md"),
        "+++\ntitle = \"Failing Sanity\"\nkind = \"claim\"\nlifecycle = \"active\"\n[[checks]]\nid = \"bad\"\nkind = \"sanity\"\npath = \"checks/bad.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n \\ge 1$.\n\n## Proof\n\nImmediate from the definition of the order on integers.\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-m", "add c3 with failing sanity check"]);
    let _ = std::fs::remove_file(&ref_counter);
    let ws_c3 = Workspace::load(root).unwrap();
    let _ = rt
        .block_on(crate::runners::run_bound_check(&ws_c3, "t1", "c3", "bad"))
        .unwrap();
    git(&["add", ".evidence/t1/c3.json"]);
    git(&["commit", "-m", "record failing sanity receipt"]);

    let stag = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c3".into()),
                for_target: None,
                max_steps: 3,
                step_timeout_secs: 30,
                dev_driver: "noop-dev".into(),
                referee_driver: "ref-mixed".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/stagnate-failed-check".into()),
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(stag.final_phase, CookPhase::Gap);
    assert_eq!(stag.steps_run, 1);
    assert!(
        stag.summary.contains("Stagnation"),
        "expected stagnation summary, got: {}",
        stag.summary
    );
    assert!(
        !ref_counter.exists(),
        "stagnation on failing bound check must skip redundant referee call"
    );
}

#[test]
fn cook_hardens_provenance_deletes_unbacked_pdfs_dead_ends_falsify_halt_and_non_ascii_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Target Claim", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "sib", "Sibling Claim", CardKind::Claim).unwrap();

    // Seed a pre-existing source in `library/index.toml` and a non-ASCII card file.
    std::fs::create_dir_all(root.join("library")).unwrap();
    std::fs::write(
        root.join("library/index.toml"),
        "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/lema-é.md"),
        "+++\ntitle = \"Lema É\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();

    let fail_chk = root.join("threads/t1/checks/cx.sh");
    std::fs::create_dir_all(fail_chk.parent().unwrap()).unwrap();
    std::fs::write(
        &fail_chk,
        "#!/bin/sh\necho 'counterexample n=0' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fail_chk, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every natural number $n$, $n > 0$.\n\n## Proof\n\nAttempted proof.\n",
    )
    .unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "init"]);
    let base_sha = git(&["rev-parse", "HEAD"]);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Deleting a pre-existing source key from `library/index.toml` is blocked and reverted.
    std::fs::write(root.join("library/index.toml"), "[sources]\n").unwrap();
    let del_src_err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err();
    assert!(format!("{del_src_err:#}").contains("delete library source `pre1`"));
    assert!(
        std::fs::read_to_string(root.join("library/index.toml"))
            .unwrap()
            .contains("pre1")
    );

    // 2. Adding an unbacked `local_pdf` to `library/index.toml` is blocked and reverted.
    std::fs::write(
        root.join("library/index.toml"),
        "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n\n[sources.fake]\ncitation = \"Fake PDF\"\nprovenance = \"local_pdf\"\n",
    )
    .unwrap();
    let fake_pdf_err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err();
    assert!(format!("{fake_pdf_err:#}").contains("unbacked `local_pdf`"));

    // 2b. Stripping existing `scan_flags` from a pre-existing source is blocked and reverted.
    std::fs::write(
        root.join("library/index.toml"),
        "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\nscan_flags = [\"prompt_injection: test\"]\n",
    )
    .unwrap();
    git(&["add", "library/index.toml"]);
    git(&["commit", "-m", "seed scan flag"]);
    let flag_sha = git(&["rev-parse", "HEAD"]);
    std::fs::write(
        root.join("library/index.toml"),
        "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
    )
    .unwrap();
    let strip_flag_err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &flag_sha))
        .unwrap_err();
    assert!(format!("{strip_flag_err:#}").contains("remove `scan_flags`"));
    assert!(
        std::fs::read_to_string(root.join("library/index.toml"))
            .unwrap()
            .contains("prompt_injection: test")
    );
    let base_sha = flag_sha;

    // 3. Minting `local_pdf` inside a newly created `threads/t1/sources.toml` is blocked.
    std::fs::write(
        root.join("threads/t1/sources.toml"),
        "[sources.fake_th]\ncitation = \"Fake\"\nprovenance = \"local_pdf\"\n",
    )
    .unwrap();
    let mint_err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err();
    assert!(format!("{mint_err:#}").contains("mint `local_pdf`"));

    // 4. Non-ASCII card filename (`lema-é.md`) kind tamper is caught via `-z` NUL-delimited Git.
    std::fs::write(
        root.join("threads/t1/cards/lema-é.md"),
        "+++\ntitle = \"Lema É\"\nkind = \"example\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let utf8_err = rt
        .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
        .unwrap_err();
    assert!(format!("{utf8_err:#}").contains("kind"));

    // 5. Same-thread `dead_end` creation is allowed by `stage_and_commit_worker_changes`
    //    while edits to pre-existing non-dead-end sibling `sib.md` are reverted.
    let ws = Workspace::load(root).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/dead-try.md"),
        "+++\ntitle = \"Dead Attempt\"\nkind = \"dead_end\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFailed attempt.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/sib.md"),
        "+++\ntitle = \"Sibling Claim\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nTampered.\n",
    )
    .unwrap();
    let committed = rt
        .block_on(stage_and_commit_worker_changes(WorkerCommitCtx {
            wt_dir: root,
            before_sha: &base_sha,
            thread: "t1",
            claim: "c1",
            role_lbl: "develop",
            commit_msg: "cook(t1): log dead end",
            fallback_ws: &ws,
            post_ws: Workspace::load(root).ok().as_ref(),
            log_tx: &None,
        }))
        .unwrap();
    assert!(committed);
    assert!(root.join("threads/t1/cards/dead-try.md").exists());
    assert!(
        !std::fs::read_to_string(root.join("threads/t1/cards/sib.md"))
            .unwrap()
            .contains("Tampered.")
    );

    // 6. Failing `falsification` check halts cook immediately with `CookPhase::Falsified`.
    let noop_dev = root.join("mock_dev.sh");
    std::fs::write(&noop_dev, "#!/bin/sh\ncat >/dev/null\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&noop_dev, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.noop]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            noop_dev.display()
        ),
    )
    .unwrap();
    std::fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git(&["add", ".gitignore"]);
    git(&["commit", "-m", "ignore mocks"]);
    let out = rt
        .block_on(run_cook_with_hooks(
            root,
            CookOptions {
                thread: "t1".into(),
                claim: Some("c1".into()),
                for_target: None,
                max_steps: 2,
                step_timeout_secs: 30,
                dev_driver: "noop".into(),
                referee_driver: "noop".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
            },
            Some("cook/falsify-halt".into()),
            None,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(out.final_phase, CookPhase::Falsified);
    assert!(out.summary.contains("cx"));
}

#[test]
fn cook_drift_and_git_audit_cones_detect_whole_file_and_tex_input_macro_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "ProofFileCones", "t1", VerificationMode::Informal)
        .unwrap();

    std::fs::write(
        root.join("threads/t1/notes/macros.tex"),
        "\\newcommand{\\Scale}{2}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/notes/paper.tex"),
        "\\documentclass{article}\n\\input{macros}\n\\begin{document}\n\\begin{theorem}\\label{thm:sib}\n$f(x) \\le \\Scale x$.\n\\end{theorem}\n\\end{document}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/notes/shared.tex"),
        "Original proof.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/target.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/sib-frag.md"),
        "+++\ntitle = \"Sibling Fragment\"\nproof_file = \"notes/paper.tex#thm:sib\"\n+++\n\n## Statement\nS.\n\n## Proof\nSee proof_file.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/sib-whole.md"),
        "+++\ntitle = \"Sibling Whole\"\nproof_file = \"notes/shared.tex\"\n+++\n\n## Statement\nS.\n\n## Proof\nSee proof_file.\n",
    )
    .unwrap();

    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "base"]);

    // Clean repo: git_head_if_card_cone_clean returns Some(HEAD)
    let ws_clean = crate::workspace::Workspace::load(root).unwrap();
    assert!(
        crate::workspace_ops::git_head_if_card_cone_clean(&ws_clean, "t1", "sib-frag").is_some(),
        "clean repo must report clean cone git head"
    );

    // Dirtying only `\input{macros}` invalidates clean cone AND surfaces in audit dirty_in_cone!
    std::fs::write(
        root.join("threads/t1/notes/macros.tex"),
        "\\newcommand{\\Scale}{999}\n",
    )
    .unwrap();
    let ws_dirty = crate::workspace::Workspace::load(root).unwrap();
    assert!(
        crate::workspace_ops::git_head_if_card_cone_clean(&ws_dirty, "t1", "sib-frag").is_none(),
        "dirty TeX \\input file must invalidate git_head_if_card_cone_clean"
    );
    let eval_dirty = crate::merkle::evaluate_workspace(&ws_dirty);
    let rep_dirty = crate::audit::build_audit_report(
        &ws_dirty,
        &eval_dirty,
        &crate::drivers::DriversFile::default(),
        Some("t1"),
    )
    .unwrap();
    assert!(rep_dirty.git.dirty_in_cone);
    assert!(
        rep_dirty
            .git
            .dirty_in_cone_paths
            .iter()
            .any(|p| p.ends_with("threads/t1/notes/macros.tex")),
        "audit dirty_in_cone_paths must catch dirty TeX \\input macro file: {:?}",
        rep_dirty.git.dirty_in_cone_paths
    );

    // Now test cook sibling drift on a branch modifying both `macros.tex` and `shared.tex`
    git(&["checkout", "-q", "-b", "cook/drift-test"]);
    std::fs::write(root.join("threads/t1/notes/shared.tex"), "Altered proof.\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "modify shared and macros"]);
    let head_sha = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    let base_sha = String::from_utf8(
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD~1"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let report = rt
        .block_on(detect_card_integrity_drift_between(
            root, &base_sha, &head_sha, "t1", "target",
        ))
        .unwrap();
    assert!(
        report.reasons.iter().any(|r| r.contains("sib-frag")),
        "editing only TeX \\input macros.tex must trigger sibling drift on sib-frag: {:?}",
        report.reasons
    );
    assert!(
        report.reasons.iter().any(|r| r.contains("sib-whole")),
        "editing whole-file shared.tex must trigger sibling drift on sib-whole: {:?}",
        report.reasons
    );
}
