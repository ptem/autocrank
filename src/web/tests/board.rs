use super::*;

#[tokio::test]
async fn board_live_referee_links_and_workbench_frontier_filter() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "leaf", "Leaf lemma", CardKind::Claim).unwrap();
    create_card(
        root,
        "t1",
        "downstream",
        "Downstream corollary",
        CardKind::Claim,
    )
    .unwrap();
    crate::workspace::update_claim_link(
        root,
        "t1",
        "downstream",
        crate::workspace::CardLinkField::Deps,
        "leaf",
        true,
    )
    .unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(Arc::clone(&st));

    // 1. Workbench left-rail Frontier filter shows only unblocked frontier leaf with rank #1
    let r_fr = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1?filter=frontier")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_fr.status(), StatusCode::OK);
    let fr_html = String::from_utf8(
        r_fr.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(fr_html.contains(r#"filter=frontier" class="active""#));
    assert!(fr_html.contains(r#"<span class="rail-frontier-rank">#1</span>"#));
    assert!(fr_html.contains("/t/t1/c/leaf?filter=frontier"));
    assert!(!fr_html.contains("/t/t1/c/downstream?filter=frontier"));

    // 2. Active referee status API + Board indicator light + async trigger deduplication
    {
        let mut active = st.active_referees.lock().unwrap();
        active.insert("t1/leaf".into(), "ref-active-1".into());
    }
    let r_stat = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/referee-status")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_stat.status(), StatusCode::OK);
    let stat_json: serde_json::Value =
        serde_json::from_slice(&r_stat.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(stat_json["running"]["t1/leaf"], "ref-active-1");

    let r_board = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_board.status(), StatusCode::OK);
    let board_html = String::from_utf8(
        r_board
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(board_html.contains("is-ref-running"));
    assert!(board_html.contains("cb-ref-light"));
    assert!(board_html.contains(r#"id="cb-insp-ref-wrap""#));
    assert!(board_html.contains(r#"<button type="button" id="cb-insp-ref-live""#));
    assert!(board_html.contains(r#"<dialog id="cb-ref-log-modal""#));
    assert!(board_html.contains(r#"<a id="cb-insp-title" class="cb-insp-title""#));
    assert!(board_html.contains(r#""liveRef":true"#));
    assert!(board_html.contains("Click card to inspect"));

    // Opening the Workbench for a card with an active referee auto-attaches the live log stream
    let r_wb_live = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/leaf")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb_live.status(), StatusCode::OK);
    let wb_live_html = String::from_utf8(
        r_wb_live
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_live_html.contains(r#"id="job-live-log""#));
    assert!(wb_live_html.contains("/api/jobs/ref-active-1/stream"));

    // Duplicate async POST while active returns existing job id without spawning a second run
    let r_dup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/leaf/run-referee")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .header("x-autocrank-async", "1")
                .body(Body::from("csrf=tok&driver=stub"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dup.status(), StatusCode::OK);
    let dup_json: serde_json::Value =
        serde_json::from_slice(&r_dup.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(dup_json["job_id"], "ref-active-1");
    assert_eq!(dup_json["already_running"], true);

    // Clearing active map lets async trigger spawn a fresh job and return JSON
    st.active_referees.lock().unwrap().clear();
    let r_fresh = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/leaf/run-referee")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .header("x-autocrank-async", "1")
                .body(Body::from("csrf=tok&driver=stub"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_fresh.status(), StatusCode::OK);
    let fresh_json: serde_json::Value =
        serde_json::from_slice(&r_fresh.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fresh_json["key"], "t1/leaf");
    assert_eq!(fresh_json["already_running"], false);
    assert!(
        fresh_json["job_id"]
            .as_str()
            .is_some_and(|s| s.starts_with("ref-"))
    );

    // 3. Read-only mode omits /api/referee-status and Board referee controls
    let ro_st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec![],
    ));
    let ro_app = build_router(ro_st);
    let r_ro_stat = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/referee-status")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_stat.status(), StatusCode::NOT_FOUND);

    let r_ro_board = ro_app
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_board.status(), StatusCode::OK);
    let ro_html = String::from_utf8(
        r_ro_board
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!ro_html.contains(r#"id="cb-insp-ref-wrap""#));
    assert!(ro_html.contains(r#""liveRef":false"#));
}
#[tokio::test]
async fn swarm_api_board_button_csrf_validation_and_readonly_isolation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-web", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "top-b", "Top B", CardKind::Claim).unwrap();
    crate::workspace::update_claim_link(
        root,
        "t1",
        "top-b",
        crate::workspace::CardLinkField::Deps,
        "leaf-a",
        true,
    )
    .unwrap();

    // Configure a runnable mock CLI driver
    let mock_sh = root.join("mock_cli.sh");
    fs::write(&mock_sh, "#!/bin/sh\necho ok\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.stub]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            mock_sh.display()
        ),
    )
    .unwrap();
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_cli.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_and_commit(root);

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // Board renders Swarm button & modal in LocalEdit
    let board_html = app.get_ok("/t/t1/graph").await;
    for needle in [
        r#"id="cb-swarm-btn""#,
        r#"id="cb-swarm-modal""#,
        r#"id="cb-swarm-preflight""#,
        r#"data-cook-pan="1""#,
        r#"id="cb-swarm-dev-model""#,
        r#"id="cb-swarm-ref-model""#,
        r#"id="cb-swarm-commit-ws""#,
        r#"id="cb-swarm-drawer""#,
        r#"src="/assets/js/nav.js?v="#,
    ] {
        assert!(board_html.contains(needle), "missing {needle}");
    }
    assert!(
        crate::web::assets::app_js("nav.js")
            .unwrap()
            .contains(r#"document.querySelector("dialog[open]")"#),
        "live workspace reload must defer while a <dialog open> modal is active"
    );

    // GET /api/swarm/preflight returns structured env + driver catalog
    let pf_json = app.get_json("/api/swarm/preflight").await;
    assert!(pf_json.get("env").is_some());
    assert_eq!(pf_json["git"]["is_git_repo"], true);
    assert_eq!(pf_json["git"]["has_head"], true);
    assert_eq!(pf_json["git"]["blockers"].as_array().unwrap().len(), 0);
    assert!(pf_json.get("drivers").and_then(|d| d.as_array()).is_some());

    // Create an uncommitted card -> preflight flags git_uncommitted_targets + can_one_click_commit
    crate::workspace::create_card(root, "t1", "uncomm-c", "Uncommitted C", CardKind::Claim)
        .unwrap();
    let pf_dirty = app.get_json("/api/swarm/preflight").await;
    assert_eq!(pf_dirty["git"]["can_one_click_commit"], true);
    assert!(
        pf_dirty["git"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["code"] == "git_uncommitted_targets")
    );

    // POST /api/swarm/commit-workspace enforces CSRF (403 without header)
    let r_cw_nocsrf = app
        .post_form_with_csrf("/api/swarm/commit-workspace", "", None)
        .await;
    assert_eq!(r_cw_nocsrf.status(), StatusCode::FORBIDDEN);

    // With valid CSRF, POST /api/swarm/commit-workspace commits uncomm-c and clears preflight blockers
    let r_cw_ok = app.post_form("/api/swarm/commit-workspace", "").await;
    assert_eq!(r_cw_ok.status(), StatusCode::OK);
    let cw_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_cw_ok).await).unwrap();
    assert_eq!(cw_json["committed"], true);
    let pf_clean = app.get_json("/api/swarm/preflight").await;
    assert_eq!(pf_clean["git"]["can_one_click_commit"], false);
    assert_eq!(pf_clean["git"]["blockers"].as_array().unwrap().len(), 0);

    // POST /api/swarm/cooldowns/clear enforces CSRF
    assert_eq!(
        app.post_form_with_csrf("/api/swarm/cooldowns/clear", "", None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post_form("/api/swarm/cooldowns/clear", "")
            .await
            .status(),
        StatusCode::OK
    );

    // Missing CSRF -> 403
    let r_nocsrf = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, &app.host)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"targets":[{"thread":"t1","card":"leaf-a"}],"dev_driver":"stub","referee_driver":"stub"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_nocsrf.status(), StatusCode::FORBIDDEN);

    // Same-wave ancestor + descendant (`top-b` depends on `leaf-a`) -> 400
    let r_pair = app
        .post_json(
            "/api/swarm/start",
            r#"{"targets":[{"thread":"t1","card":"leaf-a"},{"thread":"t1","card":"top-b"}],"dev_driver":"stub","referee_driver":"stub"}"#,
        )
        .await;
    assert_eq!(r_pair.status(), StatusCode::BAD_REQUEST);
    let pair_txt = TestApp::body_text(r_pair).await;
    assert!(
        pair_txt.contains("`top-b` depends on `leaf-a`: cannot run both in one wave"),
        "expected ancestor/descendant blocker message, got: {pair_txt}"
    );

    // Retired standalone Cook web route returns 404 even in LocalEdit mode
    assert_eq!(
        app.post_form("/t/t1/cook", "csrf=tok").await.status(),
        StatusCode::NOT_FOUND
    );

    // GET /api/swarm/status returns null run when idle
    let idle_json = app.get_json("/api/swarm/status").await;
    assert!(idle_json["run"].is_null());

    // Read-only mode hides Swarm button and omits all /api/swarm/* routes (404)
    let ro = TestApp::read_only(root);
    let ro_board_html = ro.get_ok("/t/t1/graph").await;
    assert!(!ro_board_html.contains(r#"id="cb-swarm-btn""#));
    assert_eq!(
        ro.get_status("/api/swarm/preflight").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ro.post_json("/api/swarm/start", "{}").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ro.post_form("/api/swarm/commit-workspace", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}
#[tokio::test]
async fn unattended_worker_consent_gates_swarm_cook_and_persists_in_repo_settings() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "consent-test", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    // Point `claude-code` at our POSIX demo shim so it is runnable offline
    let claude_shim =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli-shims/claude");
    fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.claude-code]\nkind = \"cli\"\ncmd = [\"{}\", \"-p\"]\nstdin_prompt = true\n",
            claude_shim.display()
        ),
    )
    .unwrap();

    let canon = root.canonicalize().unwrap();
    let st = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // 1. Preflight exposes `allow_unattended_workers: false` and exact driver `unattended_flag`
    let r_pf = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/swarm/preflight")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pf.status(), StatusCode::OK);
    let pf_json: serde_json::Value =
        serde_json::from_slice(&r_pf.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pf_json["allow_unattended_workers"], false);
    let claude_entry = pf_json["drivers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "claude-code")
        .unwrap();
    assert_eq!(
        claude_entry["unattended_flag"],
        "claude --dangerously-skip-permissions"
    );

    // 2. POST /api/swarm/start without `allow_unattended: true` -> 400
    let r_sw = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from(
                    r#"{"targets":[{"thread":"t1","card":"c1"}],"dev_driver":"claude-code","referee_driver":"claude-code"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sw.status(), StatusCode::BAD_REQUEST);
    let sw_txt = String::from_utf8(
        r_sw.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        sw_txt.contains("claude --dangerously-skip-permissions"),
        "expected exact permission flag in Swarm 400 error: {sw_txt}"
    );

    // 2b. Invalid POST /api/swarm/start with `allow_unattended: true` must NOT persist consent!
    let r_bad_consent = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from(
                    r#"{"targets":[],"dev_driver":"claude-code","referee_driver":"claude-code","allow_unattended":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_consent.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        crate::settings::load_repo_settings(&canon).allow_unattended_workers,
        None,
        "failed swarm start must not persist unattended worker consent"
    );

    // 3. Retired POST /t/t1/cook returns 404 Not Found
    let r_cook = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/cook")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&claim=c1&max_steps=1&timeout_mins=5&dev_driver=claude-code&referee_driver=claude-code",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cook.status(), StatusCode::NOT_FOUND);

    // 4. Enabling via /settings/local (scope=repo) persists to .autocrank/local.toml and flips preflight
    let r_save = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&scope=repo&allow_unattended_workers=1",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_save.status(), StatusCode::SEE_OTHER);
    assert!(crate::settings::load_repo_settings(&canon).allow_unattended_workers == Some(true));

    let r_pf2 = app
        .oneshot(
            Request::builder()
                .uri("/api/swarm/preflight")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pf_json2: serde_json::Value =
        serde_json::from_slice(&r_pf2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pf_json2["allow_unattended_workers"], true);
}
#[tokio::test]
async fn board_cook_non_frontier_toolbar_scope_and_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "cook-board", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_thread(root, "t2", "Other Thread", "", VerificationMode::Informal)
        .unwrap();

    // t2/ext-leaf is an active unblocked claim in another thread; t1/leaf-abst is ABSTAIN (not cookable);
    // t1/mid-parked is Parked; t1/top-nf depends on t1/leaf-abst and t2/ext-leaf (so t1 has 0 frontier
    // cookable claims and 1 non-frontier cookable claim); t1/grand-nf depends on t1/mid-parked -> t1/leaf-abst
    // and t1/top-nf (for inactive-intermediate ancestor/descendant test).
    fs::write(
        root.join("threads/t2/cards/ext-leaf.md"),
        "+++\ntitle = \"External Leaf\"\n+++\n\n## Statement\n\n$2 > 1$.\n\n## Proof\n\nObvious.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/leaf-abst.md"),
        "+++\ntitle = \"Abstained Leaf\"\n+++\n\n## Statement\n\n$1 = 1$.\n\n## Proof\n\nNeeds context.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/mid-parked.md"),
        "+++\ntitle = \"Parked Middle\"\nlifecycle = \"parked\"\ndeps = [\"top-nf\"]\n+++\n\n## Statement\n\nMiddle.\n\n## Proof\n\nParked.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/top-nf.md"),
        "+++\ntitle = \"Top Non-Frontier\"\ndeps = [\"leaf-abst\", \"t2/ext-leaf\"]\n+++\n\n## Statement\n\n$3 > 2$.\n\n## Proof\n\nFrom upstream.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/grand-nf.md"),
        "+++\ntitle = \"Grandchild Non-Frontier\"\ndeps = [\"mid-parked\"]\n+++\n\n## Statement\n\n$4 > 3$.\n\n## Proof\n\nFrom parked middle.\n",
    )
    .unwrap();

    // Record ABSTAIN on t1/leaf-abst so t1 has 0 frontier cookable claims
    let ws0 = Workspace::load(root).unwrap();
    let ev0 = crate::merkle::evaluate_workspace(&ws0);
    let abst_hash = ev0.card("t1", "leaf-abst").unwrap().merkle_hash.clone();
    let mut ev_abst = ws0.load_evidence("t1", "leaf-abst");
    ev_abst.referee = Some(crate::model::RefereeRecord {
        claim_hash: abst_hash,
        verdict: crate::model::RefereeVerdict::Abstain,
        reviewer: "manual".into(),
        driver: Some("manual".into()),
        model: None,
        model_family: None,
        effort: None,
        recorded_at: chrono::Utc::now(),
        notes: "ABSTAIN_REASON: Missing upstream definition".into(),
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    ws0.save_evidence("t1", "leaf-abst", &ev_abst).unwrap();

    // Configure runnable stub CLI driver and initialize git repo with clean commit
    fs::write(
        root.join("drivers.toml"),
        "[drivers.stub]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n",
    )
    .unwrap();
    let run_git = |args: &[&str]| {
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
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["add", "-A"]);
    run_git(&["commit", "-m", "init"]);

    // Make top-nf dirty on disk so preflight reports per-card dirty path for non-frontier top-nf
    fs::write(
        root.join("threads/t1/cards/top-nf.md"),
        "+++\ntitle = \"Top Non-Frontier\"\ndeps = [\"leaf-abst\", \"t2/ext-leaf\"]\n+++\n\n## Statement\n\n$3 > 2$.\n\n## Proof\n\nDirty draft.\n",
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Thread-scoped /t/t1/graph: 0 frontier cookable claims, 2 non-frontier claims (`top-nf`, `grand-nf`),
    //    `t2/ext-leaf` is external portal so excluded from /t/t1/graph cook scope -> secondary `Cook (2)`.
    let html_t1 = app.get_ok("/t/t1/graph").await;
    let swarm_btn_pos = html_t1
        .find(r#"id="cb-swarm-btn""#)
        .expect("missing #cb-swarm-btn on /t/t1/graph");
    let swarm_btn_tag_start = html_t1[..swarm_btn_pos].rfind('<').unwrap();
    let swarm_btn_tag_end = swarm_btn_pos + html_t1[swarm_btn_pos..].find('>').unwrap();
    let swarm_btn_tag = &html_t1[swarm_btn_tag_start..=swarm_btn_tag_end];
    assert!(
        swarm_btn_tag.contains(r#"data-toolbar-mode="non-frontier""#)
            && swarm_btn_tag.contains(r#"data-idle-label="Cook (2)""#),
        "expected secondary Cook (2) toolbar button in 0-frontier state: {swarm_btn_tag}"
    );
    assert!(
        !swarm_btn_tag.contains(r#"class="primary""#),
        "Cook (M) toolbar button must be secondary, not primary: {swarm_btn_tag}"
    );
    assert!(html_t1.contains(r#"id="cb-insp-cook-btn""#));
    assert!(html_t1.contains("Cook non-frontier claims"));
    assert!(html_t1.contains("Open upstream dependencies:") && html_t1.contains("DEPS"));
    assert!(html_t1.contains(r#"id="cb-swarm-timeout""#));
    assert!(
        !html_t1.contains(r#"value="t2/ext-leaf""#),
        "single-thread /t/t1/graph must restrict modal targets to current thread"
    );
    assert!(
        !html_t1.contains(r#"href="/t/t1/runs""#),
        "top nav must not link to retired /runs"
    );

    // 2. Workspace /graph includes t2/ext-leaf as frontier (Cook (1)) + non-frontier claims
    let html_all = app.get_ok("/graph").await;
    let all_btn_pos = html_all
        .find(r#"id="cb-swarm-btn""#)
        .expect("missing #cb-swarm-btn on /graph");
    let all_btn_start = html_all[..all_btn_pos].rfind('<').unwrap();
    let all_btn_end = all_btn_pos + html_all[all_btn_pos..].find('>').unwrap();
    let all_btn_tag = &html_all[all_btn_start..=all_btn_end];
    assert!(
        all_btn_tag.contains(r#"class="primary""#)
            && all_btn_tag.contains(r#"data-toolbar-mode="frontier""#)
            && all_btn_tag.contains(r#"data-idle-label="Cook (1)""#),
        "expected primary frontier Cook (1) button on /graph: {all_btn_tag}"
    );
    assert!(html_all.contains(r#"value="t2/ext-leaf""#));

    // 3. /api/swarm/preflight includes non-frontier `t1/top-nf` in `target_dirty_by_card`
    let pf_json = app.get_json("/api/swarm/preflight").await;
    let dirty_top = pf_json["git"]["target_dirty_by_card"]["t1/top-nf"]
        .as_array()
        .expect("expected per-card dirty paths for non-frontier t1/top-nf");
    assert!(
        dirty_top
            .iter()
            .any(|v| v.as_str() == Some("threads/t1/cards/top-nf.md"))
    );

    // 4. POST /api/swarm/start rejects inactive-intermediate ancestor/descendant (`top-nf` -> `mid-parked` -> `grand-nf`)
    let r_trans = app
        .post_json(
            "/api/swarm/start",
            r#"{"targets":[{"thread":"t1","card":"top-nf"},{"thread":"t1","card":"grand-nf"}],"dev_driver":"stub","referee_driver":"stub","step_timeout_mins":15}"#,
        )
        .await;
    assert_eq!(r_trans.status(), StatusCode::BAD_REQUEST);
    let trans_txt = TestApp::body_text(r_trans).await;
    assert!(
        trans_txt.contains("`grand-nf` depends on `top-nf`: cannot run both in one wave"),
        "inactive intermediate must not bypass ancestor/descendant check: {trans_txt}"
    );

    // 5. POST /api/swarm/start rejects ABSTAIN card `t1/leaf-abst` and inactive `t1/mid-parked`
    for bad_card in ["leaf-abst", "mid-parked"] {
        let r_bad = app
            .post_json(
                "/api/swarm/start",
                &format!(
                    r#"{{"targets":[{{"thread":"t1","card":"{bad_card}"}}],"dev_driver":"stub","referee_driver":"stub"}}"#
                ),
            )
            .await;
        assert_eq!(
            r_bad.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for uncookable card {bad_card}"
        );
    }
}
#[tokio::test]
async fn dead_end_cards_board_workbench_and_preview_render() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "dead-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim).unwrap();

    fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    fs::write(
        root.join("threads/t1/checks/cx_witness.sh"),
        "echo 'counterexample n=2'\nexit 1\n",
    )
    .unwrap();
    crate::workspace::create_dead_end_card(
        root,
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Branching Naive Bound",
            approach: "Branch off base-lem directly.",
            obstruction: "Counterexample at n=2.",
            revisit_when: Some("Only for abelian case"),
            deps: vec!["base-lem".into()],
            targets: vec!["main-thm".into()],
            explicit_slug: Some("dead-branch"),
            ..Default::default()
        },
    )
    .unwrap();
    let db_path = root.join("threads/t1/cards/dead-branch.md");
    let db_raw = fs::read_to_string(&db_path).unwrap();
    fs::write(
        &db_path,
        db_raw.replacen(
            "checks = []\n+++\n",
            "\n[[checks]]\nid = \"cx\"\nrunner = \"sh\"\npath = \"checks/cx_witness.sh\"\nkind = \"falsification\"\n+++\n",
            1,
        ),
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let _rec = crate::runners::run_bound_check(&ws0, "t1", "dead-branch", "cx")
        .await
        .unwrap();

    crate::workspace::create_dead_end_card(
        root,
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Thread-Wide Dead Idea",
            approach: "Try global Fourier inversion.",
            obstruction: "Non-abelian characters do not commute.",
            explicit_slug: Some("dead-global"),
            ..Default::default()
        },
    )
    .unwrap();

    let app = TestApp::local_edit(root);

    // 1. Board renders Dead ends toggle and dead-end overlay payload without placing DEAD cards as live nodes
    let graph_html = app.get_ok("/t/t1/graph").await;
    assert!(graph_html.contains(r#"id="cb-dead-btn""#));
    assert!(graph_html.contains(r#"data-show-dead="0""#));
    assert!(graph_html.contains("dead:t1/dead-branch"));
    assert!(graph_html.contains("dead:t1/dead-global"));
    assert!(!graph_html.contains(r#"data-card-key="t1/dead-branch""#));

    // 2. Workbench rendering of dead-branch shows CX WITNESS (not Stale/FAIL) and omits Statement fidelity check
    let wb_dead_html = app.get_ok("/t/t1/c/dead-branch").await;
    assert!(wb_dead_html.contains("CX WITNESS"));
    assert!(!wb_dead_html.contains("Statement fidelity check"));
    assert!(wb_dead_html.contains("Revive as CLAIM"));

    // 3. Preview drawer for DEAD card shows witness output and target jump chips
    let prev_html = app.get_ok("/t/t1/c/dead-branch/preview-drawer").await;
    assert!(prev_html.contains("DEAD END"));
    assert!(prev_html.contains("counterexample n=2"));
    assert!(prev_html.contains(r#"data-cb-jump="card:t1/main-thm""#));
    assert!(prev_html.contains(r#"data-cb-jump="card:t1/base-lem""#));
}
#[tokio::test]
async fn web_guards_block_empty_referee_driver_and_sync_during_active_swarm() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    // Configure an executable mock driver that stays running until cancelled so we can test
    // `/sync/*` 409 rejection during an active Swarm wave.
    let mock_sh = root.join("mock_hang.sh");
    fs::write(&mock_sh, "#!/bin/sh\nsleep 15\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.stub]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            mock_sh.display()
        ),
    )
    .unwrap();
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_hang.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test User"],
        vec!["add", "-A"],
        vec!["commit", "-m", "init"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    let canon = root.canonicalize().unwrap();
    let state = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));

    // 1. Non-async `POST /t/t1/c/c1/run-referee` with empty/blank driver returns 400
    //    WITHOUT creating a precheck `.evidence/` file!
    for drv_val in ["", "%20%20"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/c/c1/run-referee")
                    .header(header::HOST, "127.0.0.1:8765")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf=tok&driver={drv_val}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for driver `{drv_val}`"
        );
        assert!(
            !canon.join(".evidence/t1/c1.json").exists(),
            "invalid driver must not run precheck or write .evidence/"
        );
    }

    // 2. While a Swarm wave is active, `/sync/run`, `/sync/resolve`, and `/sync/abort` return 409.
    let start_body = serde_json::json!({
        "targets": [{ "thread": "t1", "card": "c1" }],
        "dev_driver": "stub",
        "referee_driver": "stub",
        "max_steps": 1,
        "concurrency": 1,
        "auto_land": false,
        "allow_unattended": true
    })
    .to_string();
    let start_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from(start_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    assert!(state.swarm.snapshot().is_some_and(|s| s.active));

    for (uri, body) in [
        ("/sync/run", "csrf=tok"),
        (
            "/sync/resolve",
            "csrf=tok&path=threads/t1/cards/c1.md&side=mine",
        ),
        ("/sync/abort", "csrf=tok"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:8765")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::CONFLICT,
            "expected 409 Conflict on {uri} during active Swarm wave"
        );
    }

    // Cleanly cancel wave and wait for exit so tempdir drops cleanly.
    let run_id = state.swarm.snapshot().unwrap().id;
    let _ = state.swarm.cancel(&run_id);
    let cancel_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < cancel_deadline {
        if state.swarm.snapshot().is_none_or(|s| !s.active) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(state.swarm.snapshot().is_none_or(|s| !s.active));
}
#[tokio::test]
async fn sse_streams_exit_promptly_on_disconnect_and_finished_jobs() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "sse-test", "t1", VerificationMode::Informal).unwrap();
    let state = Arc::new(AppState::new(
        dir.path().to_path_buf(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));

    // 1. Job SSE stream exits immediately when client drops the response body without needing
    //    another broadcast line, and finished jobs replay history and reach EOF cleanly.
    let job_guard = register_job(&state, "job-sse-1".into());
    append_job_line(&state, "job-sse-1", "line-one".into());

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/jobs/job-sse-1/stream")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // Give the spawned stream task a tick to enter `tokio::select!`, then drop the response body.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let receivers_while_open = {
        let g = lock_jobs(&state);
        g.1.get("job-sse-1")
            .and_then(|rec| {
                rec.tx
                    .as_ref()
                    .map(tokio::sync::broadcast::Sender::receiver_count)
            })
            .unwrap_or(0)
    };
    assert_eq!(receivers_while_open, 1);
    drop(resp);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut dropped_cleanly = false;
    while tokio::time::Instant::now() < deadline {
        let count = {
            let g = lock_jobs(&state);
            g.1.get("job-sse-1")
                .and_then(|rec| {
                    rec.tx
                        .as_ref()
                        .map(tokio::sync::broadcast::Sender::receiver_count)
                })
                .unwrap_or(0)
        };
        if count == 0 {
            dropped_cleanly = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(
        dropped_cleanly,
        "job SSE stream task must exit promptly when client disconnects"
    );

    // Dropping the finish guard marks the job finished so reconnects flush history and close.
    append_job_line(&state, "job-sse-1", "[done] ok".into());
    drop(job_guard);

    let finished_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/jobs/job-sse-1/stream")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(finished_resp.status(), StatusCode::OK);
    let body = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        axum::body::to_bytes(finished_resp.into_body(), 1024 * 64),
    )
    .await
    .expect("finished job SSE stream must terminate promptly")
    .unwrap();
    let txt = String::from_utf8_lossy(&body);
    assert!(txt.contains("line-one") && txt.contains("[done] ok"));
}
#[tokio::test]
async fn board_keyboard_access_live_chip_preservation_and_sync_lifecycle_invariants() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "board-sync-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    crate::workspace::create_note(root, "t1", "paper.tex").unwrap();
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("p1"),
            citation: "Paper 1 (2025)",
            kind: SourceKind::Book,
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
    crate::library::create_excerpt_with_body(
        root,
        "p1",
        "Theorem 1",
        Some("1"),
        None,
        ExcerptStatus::Draft,
        Some("Statement."),
    )
    .unwrap();
    // Link p1#theorem-1 so a source node renders on the Board alongside c1.
    crate::workspace::update_claim_link(
        root,
        "t1",
        "c1",
        crate::workspace::CardLinkField::Sources,
        "p1#theorem-1",
        true,
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    // Simulate an in-flight referee on t1/c1 so SSR emits `is-ref-running` + `data-static-chip`.
    app.state.active_referees.lock().unwrap().insert(
        "t1/c1".into(),
        ActiveJobInfo::new("ref-test".into(), "REF".into(), "claude".into()),
    );

    let board = app.get_ok("/t/t1/graph").await;
    assert!(board.contains("role=\"group\" data-id=\"card:t1/c1\""));
    assert!(board.contains("<button type=\"button\" class=\"cb-card-title slot-title-2\" aria-pressed=\"false\">Claim 1</button>"));
    assert!(board.contains("<button type=\"button\" class=\"cb-card-title slot-title-1\" aria-pressed=\"false\">Theorem 1</button>"));
    let board_js = crate::web::assets::app_js("board.js").unwrap();
    let board_layers_js = crate::web::assets::app_js("board-layers.js").unwrap();
    assert!(board.contains(r#"id="cb-board-data""#));
    assert!(board.contains(r#"src="/assets/js/board-layers.js?v="#));
    assert!(board.contains(r#"src="/assets/js/board-overlays.js?v="#));
    assert!(board.contains(r#"src="/assets/js/board.js?v="#));
    assert!(board.contains(r#"src="/assets/js/board-swarm-preflight.js?v="#));
    assert!(board.contains(r#"src="/assets/js/board-swarm.js?v="#));
    assert!(board.contains("data-static-chip=\""));
    assert!(
        board_layers_js
            .contains("button type=\"button\" class=\"cb-src-group-bar\" aria-expanded=\"true\"")
    );
    assert!(board_js.contains("setInterval(tickLiveElapsed, 1000)"));
    assert!(board_js.contains("function syncNodeAriaPressed()"));
    assert!(board_js.contains("function ensureNodeInView(el)"));

    let wb = app.get_ok("/t/t1/c/c1").await;
    let core_js = crate::web::assets::app_js("core.js").unwrap();
    let wb_js = crate::web::assets::app_js("workbench.js").unwrap();
    let swarm_strip_js = crate::web::assets::app_js("swarm-strip.js").unwrap();
    let nav_js = crate::web::assets::app_js("nav.js").unwrap();
    assert!(wb.contains("data-foot-left-err=\""));
    assert!(wb.contains(r#"data-live-rail="1""#));
    assert!(wb.contains(r#"src="/assets/js/workbench.js?v="#));
    assert!(wb.contains(r#"src="/assets/js/swarm-strip.js?v="#));
    assert!(core_js.contains("window.autocrankEnsureLiveChip = function (sw, stageCode)"));
    assert!(wb_js.contains("setInterval(tickRailElapsed, 1000)"));
    assert!(nav_js.contains("applyResponsiveViewMode(true)"));
    assert!(wb_js.contains("window.__autocrankJobRedirectTimer"));
    assert!(nav_js.contains("window.autocrankEnsureLiveSync"));
    assert!(nav_js.contains("function getJobLogEl()"));
    assert!(nav_js.contains("var lastPathSearch = location.pathname + location.search;"));
    assert!(swarm_strip_js.contains("var swarmPollGen = 0;"));

    let notes_job = app.get_ok("/t/t1/notes?file=paper.tex&job=j1").await;
    assert!(notes_job.contains(r#"src="/assets/js/workbench.js?v="#));
    assert!(notes_job.contains(r#"data-job-stream-url="/api/jobs/j1/stream""#));
    assert!(wb_js.contains("window.__autocrankJobES = es;"));
}

#[tokio::test]
async fn multi_thread_project_map_active_threads_lifecycle_and_premise_peek() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "mt-ui", "base", VerificationMode::Informal).unwrap();
    create_card(root, "base", "def1", "Base Setup", CardKind::Definition).unwrap();
    create_card(root, "base", "lem1", "Core Lemma", CardKind::Claim).unwrap();

    // 1. Single-thread workspace omits `#cb-scope-hud` completely.
    let app = TestApp::local_edit_with_csrf(root, "mt-csrf");
    let single_board = app.get_ok("/t/base/graph").await;
    assert!(!single_board.contains(r#"id="cb-scope-hud""#));

    // 2. Add downstream active thread + parked thread; wire cross-thread dep + wikilink.
    crate::workspace::create_thread_with_imports(
        root,
        "app",
        "Application",
        "Apply base lemma",
        VerificationMode::Informal,
        Vec::new(),
    )
    .unwrap();
    crate::workspace::create_thread_with_imports(
        root,
        "side",
        "Side branch",
        "Paused exploration",
        VerificationMode::Informal,
        vec!["base".into()],
    )
    .unwrap();
    create_card(root, "app", "thm1", "Main Theorem", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/app/cards/thm1.md"),
        "+++\ntitle = \"Main Theorem\"\ndeps = [\"base/lem1\"]\n+++\n\n## Statement\n\nResult.\n\n## Proof\n\nFollows from [[base/lem1]].\n",
    )
    .unwrap();

    // 3. Settle `base`, export `def1` while settled (allowed!), and park `side` via web POST endpoints.
    let r_settle = app
        .post_form_with_csrf(
            "/t/base/settle",
            "csrf=mt-csrf&allow_unrefereed=1",
            Some("mt-csrf"),
        )
        .await;
    assert_eq!(r_settle.status(), StatusCode::OK);
    let r_exp = app
        .post_form_with_csrf(
            "/t/base/exports",
            "csrf=mt-csrf&card=def1&action=add",
            Some("mt-csrf"),
        )
        .await;
    assert_eq!(r_exp.status(), StatusCode::OK);
    let r_park = app
        .post_form_with_csrf("/t/side/park", "csrf=mt-csrf&parked=1", Some("mt-csrf"))
        .await;
    assert_eq!(r_park.status(), StatusCode::OK);

    // 4. Multi-thread Board shows bottom-left scope HUD, grouped topbar optgroups, and `<thread> + upstream` filter.
    let active_html = app.get_ok("/graph").await;
    assert!(active_html.contains(r#"id="cb-scope-hud""#));
    assert!(active_html.contains("This thread"));
    assert!(active_html.contains("Active threads"));
    assert!(active_html.contains("Project map"));
    assert!(active_html.contains(r#"<optgroup label="Active">"#));
    assert!(active_html.contains(r#"<optgroup label="Settled foundations">"#));
    assert!(active_html.contains(r#"<optgroup label="Parked">"#));
    assert!(active_html.contains("app + upstream (2)"));
    assert!(active_html.contains(r#"src="/assets/js/board-multithread.js?v="#));

    // Filtered + user-collapsed `Active threads` view collapses `app` to a header-only lane.
    let collapsed_html = app.get_ok("/graph?filter=upstream:app&collapse=app").await;
    assert!(collapsed_html.contains(r#"data-lane-slug="app""#));
    assert!(collapsed_html.contains("is-header-only"));
    assert!(!collapsed_html.contains(r#"data-lane-slug="side""#));

    // 5. Project map (`/graph/map`) and Thread Inspector partial (`/t/base/inspector-drawer`).
    let map_html = app.get_ok("/graph/map").await;
    assert!(map_html.contains(r#"id="pm-map-data""#));
    assert!(map_html.contains(r#"data-pm-node="base""#));
    assert!(map_html.contains(r#"data-pm-node="app""#));
    assert!(map_html.contains(r#"class="pm-parked-tray""#));
    let insp = app.get_ok("/t/base/inspector-drawer").await;
    assert!(insp.contains("PUBLIC INTERFACE"));
    assert!(insp.contains("USED BY (2)"));
    assert!(insp.contains("Reopen"));

    // 6. Workbench cross-thread premise peek (right rail `<details>` + inline `data-cross-thread="1"` + partial).
    let wb_html = app.get_ok("/t/app/c/thm1").await;
    assert!(wb_html.contains(r#"class="premise-peek-details""#));
    assert!(wb_html.contains(r#"data-cross-thread="1""#));
    assert!(wb_html.contains(r#"src="/assets/js/premise-peek.js?v="#));
    let peek_html = app.get_ok("/t/base/c/lem1/premise-peek").await;
    assert!(peek_html.contains(r#"data-peek-key="base/lem1""#));
    assert!(peek_html.contains("Settled"));

    // 7. Reopen `base` via web POST endpoint.
    let r_reopen = app
        .post_form_with_csrf("/t/base/reopen", "csrf=mt-csrf", Some("mt-csrf"))
        .await;
    assert_eq!(r_reopen.status(), StatusCode::OK);
}
