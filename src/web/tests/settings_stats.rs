use super::*;

#[tokio::test]
async fn settings_routes_and_right_rail_tabs_work() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    create_card(root, "t1", "def1", "Setup Def", CardKind::Definition).unwrap();
    crate::workspace::add_shared_convention(
        root,
        "gamma_f",
        "\\Gamma_F",
        "Absolute Galois group",
        None,
        Some("G_F in kott5".to_string()),
    )
    .unwrap();
    crate::workspace::update_claim_link(
        root,
        "t1",
        "c1",
        crate::workspace::CardLinkField::Conventions,
        "gamma_f",
        true,
    )
    .unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. All 4 Settings sections render cleanly with zero /api/version poller
    for sec in ["local", "workspace", "thread", "env"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/settings?t=t1&section={sec}&scope=repo"))
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "settings section {sec}");
        let html = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains(r#""liveSync":false"#));
        assert!(!html.contains("/api/version"));
    }

    // 2. Save repo-scoped local overrides -> writes gitignored .autocrank/local.toml and reflects on workbench HTML
    let r_local = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&scope=repo&sync_auto_check_secs=0&theme=custom&custom_live=%2322d3ee&custom_error=%23ef4444&color_scheme=dark&editor_default=preview&preview_width=full&show_full_model_slugs=1&board_group_sources=0",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_local.status(), StatusCode::SEE_OTHER);
    assert!(root.join(".autocrank/local.toml").is_file());
    let local_saved = crate::settings::load_repo_settings(root);
    assert_eq!(local_saved.theme.as_deref(), Some("custom"));
    assert_eq!(local_saved.show_full_model_slugs, Some(true));
    assert_eq!(local_saved.board_group_sources, Some(false));
    assert_eq!(
        local_saved.effective_custom_dark().live.as_deref(),
        Some("#22d3ee")
    );
    assert_eq!(
        local_saved
            .custom_theme_dark
            .as_ref()
            .and_then(|c| c.live.as_deref()),
        Some("#22d3ee")
    );
    // Board shell renders custom hex style block safely
    let wb_custom = app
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
    assert_eq!(wb_custom.status(), StatusCode::OK);
    let wb_custom_html = String::from_utf8(
        wb_custom
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_custom_html.contains(r#"data-theme="custom""#));
    assert!(wb_custom_html.contains(r#"<style id="autocrank-custom-theme">"#));
    assert!(wb_custom_html.contains("--live: #22d3ee;"));
    assert!(wb_custom_html.contains(":root[data-theme=\"custom\"][data-color-scheme=\"dark\"]"));

    // Reject invalid CSS injection attempts in hex fields
    let r_bad_hex = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&scope=repo&theme=custom&custom_live=red%3Bbackground%3Aurl(x)",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_hex.status(), StatusCode::SEE_OTHER);
    let bad_loc = r_bad_hex
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(bad_loc.contains("err=Invalid"));

    // Restore balmer override for the rest of this test
    let r_balmer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&scope=repo&sync_auto_check_secs=0&theme=balmer&color_scheme=dark&editor_default=preview&preview_width=full",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_balmer.status(), StatusCode::SEE_OTHER);

    // 3. Save workspace runner and thread mode
    let r_run = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/runner")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&op=upsert&ext=jl&cmd=julia+--project=.",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_run.status(), StatusCode::SEE_OTHER);
    let ws_after = Workspace::load(root).unwrap();
    assert_eq!(
        ws_after.config.runners.get("jl").map(|v| v.as_slice()),
        Some(["julia".to_string(), "--project=.".to_string()].as_slice())
    );

    let r_th = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/thread")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&title=Updated+Title&question=Main+Q&mode=formal",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_th.status(), StatusCode::SEE_OTHER);
    let ws_after2 = Workspace::load(root).unwrap();
    assert_eq!(
        ws_after2.threads["t1"].config.mode,
        VerificationMode::Formal
    );
    assert_eq!(ws_after2.threads["t1"].config.title, "Updated Title");

    // 4. Reject raw API secret in api_key_env
    let r_sec = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/driver")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&thread=t1&scope=repo&op=upsert&name=bad&kind=openai_compat&base_url=http://127.0.0.1:11434/v1&model=m&api_key_env=sk-secret-key",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sec.status(), StatusCode::SEE_OTHER);
    assert!(!root.join("drivers.toml").exists());

    // 5. Shell reflects local overrides (balmer + dark + preview) and Card Studio Modal renders conventions
    let r_c1 = app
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
    assert_eq!(r_c1.status(), StatusCode::OK);
    let c1_html = String::from_utf8(
        r_c1.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(c1_html.contains(r#"data-theme="balmer""#));
    assert!(c1_html.contains(r#"data-color-scheme="dark""#));
    assert!(c1_html.contains(r#"data-editor-default="preview""#));
    assert!(c1_html.contains(r#"data-preview-width="full""#));

    let r_c1_modal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_c1_modal.status(), StatusCode::OK);
    let c1_modal_html = String::from_utf8(
        r_c1_modal
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(c1_modal_html.contains("gamma_f"));

    // 6. Definition card renders in Card Studio Modal without referee controls
    let r_def = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/def1/modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_def.status(), StatusCode::OK);
    let def_html = String::from_utf8(
        r_def
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(def_html.contains("DEF"));
    assert!(!def_html.contains("Run referee"));
}
#[tokio::test]
async fn stats_page_renders_workspace_progress_ledger_and_share_payloads() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "share-demo", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_thread(root, "t2", "Second Thread", "Q2", VerificationMode::Hybrid)
        .unwrap();
    create_card(root, "t1", "c1", "Clean Lemma", CardKind::Claim).unwrap();
    create_card(root, "t2", "c2", "Gap Theorem", CardKind::Claim).unwrap();

    // Mark t1/c1 PASS (clean green) and t2/c2 GAP
    let ws = Workspace::load(root).unwrap();
    let eval = evaluate_workspace(&ws);
    let h1 = eval.threads["t1"].states["c1"].merkle_hash.clone();
    let h2 = eval.threads["t2"].states["c2"].merkle_hash.clone();
    let mut ev1 = EvidenceFile::default();
    ev1.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h1,
        reviewer: "driver:claude-cli".into(),
        driver: Some("claude-cli".into()),
        model: Some("claude-opus-4-6".into()),
        model_family: None,
        effort: Some("high".into()),
        notes: "Verified.".into(),
        recorded_at: chrono::Utc::now(),
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    ws.save_evidence("t1", "c1", &ev1).unwrap();

    let mut ev2 = EvidenceFile::default();
    ev2.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Gap,
        claim_hash: h2,
        reviewer: "driver:codex-cli".into(),
        driver: Some("codex-cli".into()),
        model: Some("gpt-5.4".into()),
        model_family: None,
        effort: Some("high".into()),
        notes: "Missing edge case.".into(),
        recorded_at: chrono::Utc::now(),
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    ws.save_evidence("t2", "c2", &ev2).unwrap();

    // Seed two ledger runs across t1 and t2
    crate::ledger::write_run_ledger_entry(
        root,
        &crate::ledger::RunLedgerEntry {
            schema_version: crate::ledger::LEDGER_SCHEMA_VERSION,
            run_id: "run-t1-pass".into(),
            recorded_at: chrono::Utc::now(),
            task_type: "referee".into(),
            role: "referee".into(),
            thread: "t1".into(),
            card: Some("c1".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "claude-cli".into(),
            model: Some("claude-opus-4-6".into()),
            effort: Some("high".into()),
            harness: "claude-cli-locked".into(),
            wall_ms: 14_200,
            raw_outcome: "PASS".into(),
            policy_flags: vec!["no-cache".into()],
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 18_400,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 920,
            }],
        },
    )
    .unwrap();
    crate::ledger::write_run_ledger_entry(
        root,
        &crate::ledger::RunLedgerEntry {
            schema_version: crate::ledger::LEDGER_SCHEMA_VERSION,
            run_id: "run-t2-gap".into(),
            recorded_at: chrono::Utc::now(),
            task_type: "referee".into(),
            role: "referee".into(),
            thread: "t2".into(),
            card: Some("c2".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "codex-cli".into(),
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            harness: "codex-cli".into(),
            wall_ms: 22_000,
            raw_outcome: "GAP".into(),
            policy_flags: vec![],
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 4_500,
                cache_write_tokens: 0,
                cache_read_tokens: 12_000,
                output_tokens: 1_350,
            }],
        },
    )
    .unwrap();

    let canon = root.canonicalize().unwrap();
    let fp_before = workspace_fingerprint(&canon);
    // Writing another ledger entry changes workspace_fingerprint so live refresh triggers
    crate::ledger::write_run_ledger_entry(
        root,
        &crate::ledger::RunLedgerEntry {
            schema_version: crate::ledger::LEDGER_SCHEMA_VERSION,
            run_id: "run-t1-cook".into(),
            recorded_at: chrono::Utc::now(),
            task_type: "cook".into(),
            role: "develop".into(),
            thread: "t1".into(),
            card: Some("c1".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "claude-cli".into(),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("medium".into()),
            harness: "claude-cli".into(),
            wall_ms: 31_000,
            raw_outcome: "ok".into(),
            policy_flags: vec![],
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 2_100,
                cache_write_tokens: 6_400,
                cache_read_tokens: 42_000,
                output_tokens: 2_400,
            }],
        },
    )
    .unwrap();
    let fp_after = workspace_fingerprint(&canon);
    assert_ne!(fp_before, fp_after);

    let st = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // All-threads scope renders full progress, both models, copy payloads, and leaks zero local paths
    let r_all = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/stats?t=t1&scope=all")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_all.status(), StatusCode::OK);
    let html_all = String::from_utf8(
        r_all
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html_all.contains(r#"href="/stats?t=t1""#));
    assert!(html_all.contains("Copy Markdown"));
    assert!(html_all.contains("Copy JSON"));
    assert!(html_all.contains("Copy Audit Markdown"));
    assert!(html_all.contains("Copy Audit JSON"));
    assert!(html_all.contains(r#"id="stats-md-payload""#));
    assert!(html_all.contains(r#"id="stats-json-payload""#));
    assert!(html_all.contains(r#"id="stats-audit-md-payload""#));
    assert!(html_all.contains(r#"id="stats-audit-json-payload""#));
    assert!(html_all.contains("Hand-off audit"));
    assert!(html_all.contains("math_merkle_root"));
    assert!(html_all.contains("Epistemic progress"));
    assert!(html_all.contains("Driver &amp; token ledger"));
    assert!(html_all.contains("claude-opus-4-6"));
    assert!(html_all.contains("gpt-5.4"));
    assert!(html_all.contains("claude-sonnet-4-6"));
    assert!(html_all.contains("All threads (2)"));
    assert!(html_all.contains("Show Detailed view"));
    // Even in Summary view, embedded Copy Markdown and Copy JSON payloads always include advanced metrics
    assert!(html_all.contains("Task efficiency & latency"));
    assert!(html_all.contains("Top card hotspots"));
    assert!(html_all.contains(r#""card_hotspots""#));
    assert!(html_all.contains(r#""checks_by_kind""#));
    assert!(html_all.contains(r#""per_thread""#));
    assert!(!html_all.contains(&canon.display().to_string()));
    assert!(!html_all.contains(&root.display().to_string()));

    // Detailed view expands all advanced panels inside the share frame
    let r_det = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/stats?t=t1&scope=all&detail=full")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_det.status(), StatusCode::OK);
    let html_det = String::from_utf8(
        r_det
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html_det.contains("Verification rigor &amp; provenance"));
    assert!(html_det.contains("Per-thread breakdown"));
    assert!(html_det.contains("Task efficiency &amp; latency"));
    assert!(html_det.contains("Top card hotspots"));
    assert!(!html_det.contains("Show Detailed view"));

    // Thread-only scope filters out t2's gpt-5.4 run
    let r_th = app
        .oneshot(
            Request::builder()
                .uri("/stats?t=t1&scope=thread")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_th.status(), StatusCode::OK);
    let html_th = String::from_utf8(
        r_th.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html_th.contains("Thread: t1"));
    assert!(html_th.contains("claude-opus-4-6"));
    assert!(!html_th.contains("gpt-5.4"));

    // Read-only mode omits /stats route (404) and topbar link
    let st_ro = Arc::new(AppState::new(
        canon,
        AccessMode::ReadOnly,
        "tok".into(),
        vec![],
    ));
    let app_ro = build_router(st_ro);
    let r_ro_stats = app_ro
        .clone()
        .oneshot(
            Request::builder()
                .uri("/stats?t=t1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_stats.status(), StatusCode::NOT_FOUND);

    let r_ro_wb = app_ro
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_wb.status(), StatusCode::OK);
    let html_ro_wb = String::from_utf8(
        r_ro_wb
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!html_ro_wb.contains(r#"href="/stats?"#));
}
#[tokio::test]
async fn settings_driver_persists_model_family_preserves_fields_and_invalidates_catalog() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    // Seed a custom CLI driver with stdin_prompt = false so we can verify updates preserve it.
    fs::write(
        root.join("drivers.toml"),
        "[drivers.my-proxy]\nkind = \"cli\"\ncmd = [\"sh\", \"-c\", \"echo ok\"]\nstdin_prompt = false\n",
    )
    .unwrap();

    let canon = root.canonicalize().unwrap();
    let state = Arc::new(AppState::new(
        canon,
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));
    state.swarm.store_driver_catalog(Vec::new());
    assert!(
        state
            .swarm
            .cached_driver_catalog(std::time::Duration::from_secs(60))
            .is_some()
    );

    let body = format!(
        "csrf={}&thread=t1&scope=repo&op=upsert&name=my-proxy&kind=cli&cmd=sh+-c+true&model_family=deepseek",
        state.csrf_token
    );
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/driver")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // Catalog cache was invalidated on upsert.
    assert!(
        state
            .swarm
            .cached_driver_catalog(std::time::Duration::from_secs(60))
            .is_none()
    );

    // Driver config preserved stdin_prompt = false AND persisted model_family = "deepseek".
    let loaded = crate::drivers::load_drivers(root).unwrap();
    match &loaded.drivers["my-proxy"] {
        crate::drivers::DriverConfig::Cli {
            stdin_prompt,
            model_family,
            ..
        } => {
            assert!(!stdin_prompt, "same-kind update must preserve stdin_prompt");
            assert_eq!(model_family.as_deref(), Some("deepseek"));
        }
        other => panic!("expected Cli driver, got {other:?}"),
    }

    // /settings renders the resolved family and exposes the model_family input.
    let r_set = app
        .oneshot(
            Request::builder()
                .uri("/settings?t=t1&section=local&scope=repo")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html = String::from_utf8(
        r_set
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("(deepseek)"));
    assert!(html.contains(r#"name="model_family""#));
}
#[tokio::test]
async fn local_edit_editor_compile_preview_thread_and_settings_contracts() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "contracts", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    let thread_toml_path = root.join("threads/t1/thread.toml");
    let mut tc: crate::model::ThreadConfig =
        toml::from_str(&fs::read_to_string(&thread_toml_path).unwrap()).unwrap();
    tc.pdf_compiler = Some(vec![
        "sh".into(),
        "-c".into(),
        "printf '%s\\n' '%PDF-1.4' > \"${1%.tex}.pdf\"".into(),
        "--".into(),
    ]);
    fs::write(&thread_toml_path, toml::to_string_pretty(&tc).unwrap()).unwrap();
    fs::write(
        root.join("threads/t1/notes/paper.tex"),
        "\\documentclass{article}\n\\begin{document}Hi\\end{document}\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);

    // 1. POST /t/t1/c/c1/edit: valid save, invalid frontmatter (400), stale sha (409)
    let card_path = root.join("threads/t1/cards/c1.md");
    let orig_raw = fs::read_to_string(&card_path).unwrap();
    let orig_sha = crate::merkle::sha256_bytes(orig_raw.as_bytes());
    let bad_fm = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": orig_sha,
                "mode": "raw",
                "raw_text": "no frontmatter",
            })
            .to_string(),
        )
        .await;
    assert_eq!(bad_fm.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fs::read_to_string(&card_path).unwrap(), orig_raw);

    let updated_raw = format!("{orig_raw}\nExtra proof line.\n");
    let save_ok = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": orig_sha,
                "mode": "raw",
                "raw_text": updated_raw,
            })
            .to_string(),
        )
        .await;
    assert_eq!(save_ok.status(), StatusCode::OK);
    assert!(
        fs::read_to_string(&card_path)
            .unwrap()
            .contains("Extra proof line.")
    );

    let save_stale = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": orig_sha,
                "mode": "raw",
                "raw_text": updated_raw,
            })
            .to_string(),
        )
        .await;
    assert_eq!(save_stale.status(), StatusCode::CONFLICT);

    // 2. POST /t/t1/c/c1/referee: invalid verdict (400), empty-reason ABSTAIN (400), AUTO (303 + receipt)
    let bad_verdict = app
        .post_form(
            "/t/t1/c/c1/referee",
            "csrf=test-csrf&verdict=MAYBE&reviewer=alice&notes=ok",
        )
        .await;
    assert_eq!(bad_verdict.status(), StatusCode::BAD_REQUEST);

    let empty_abstain = app
        .post_form(
            "/t/t1/c/c1/referee",
            "csrf=test-csrf&verdict=ABSTAIN&reviewer=alice&notes=+++",
        )
        .await;
    assert_eq!(empty_abstain.status(), StatusCode::BAD_REQUEST);

    let auto_notes = "VERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: NA\nEXCERPT_COVERAGE: NA\nNOTES: Sound argument.";
    let rec_ok = app
        .post_form(
            "/t/t1/c/c1/referee",
            &format!(
                "csrf=test-csrf&verdict=AUTO&reviewer=blind-bot&notes={}",
                percent_encode_query(auto_notes)
            ),
        )
        .await;
    assert_eq!(rec_ok.status(), StatusCode::SEE_OTHER);
    let ev_raw = fs::read_to_string(root.join(".evidence/t1/c1.json")).unwrap();
    assert!(ev_raw.contains("blind-bot"));

    // 3. POST /t/t1/notes/new
    let new_note = app
        .post_form("/t/t1/notes/new", "csrf=test-csrf&name=ideas.md")
        .await;
    assert_eq!(new_note.status(), StatusCode::SEE_OTHER);
    assert!(root.join("threads/t1/notes/ideas.md").is_file());

    // 4. POST /t/t1/api/preview and /t/t1/api/preview-md
    let prev_card = app
        .post_form(
            "/t/t1/api/preview",
            &format!("raw_text={}", percent_encode_query(&updated_raw)),
        )
        .await;
    assert_eq!(prev_card.status(), StatusCode::OK);
    assert!(
        TestApp::body_text(prev_card)
            .await
            .contains("Extra proof line.")
    );

    let prev_md = app
        .post_form("/t/t1/api/preview-md", "raw_text=**Bold+preview**")
        .await;
    assert_eq!(prev_md.status(), StatusCode::OK);
    assert!(
        TestApp::body_text(prev_md)
            .await
            .contains("<strong>Bold preview</strong>")
    );

    // 5. POST /threads/new and POST /settings/workspace
    let new_thr = app
        .post_form(
            "/threads/new",
            "csrf=test-csrf&title=Second+Thread&mode=hybrid&question=Does+X+hold%3F",
        )
        .await;
    assert_eq!(new_thr.status(), StatusCode::SEE_OTHER);
    assert!(root.join("threads/second-thread/thread.toml").is_file());

    let save_ws = app
        .post_form(
            "/settings/workspace",
            "csrf=test-csrf&name=Renamed+Workspace&description=Updated+desc",
        )
        .await;
    assert_eq!(save_ws.status(), StatusCode::SEE_OTHER);
    let ws_toml = fs::read_to_string(root.join("project.toml")).unwrap();
    assert!(ws_toml.contains("Renamed Workspace"));

    // 6. POST /t/t1/compile-pdf (offline stub compiler)
    let compile = app
        .post_form("/t/t1/compile-pdf", "source=notes/paper.tex")
        .await;
    assert_eq!(compile.status(), StatusCode::OK);
    assert!(compile.headers().get("HX-Refresh").is_none());
    let trigger_raw = compile
        .headers()
        .get("HX-Trigger")
        .and_then(|v| v.to_str().ok())
        .expect("HX-Trigger header present after compile-pdf");
    let trigger_json: serde_json::Value = serde_json::from_str(trigger_raw).unwrap();
    assert_eq!(
        trigger_json["autocrank:pdf-compiled"]["pdfUrl"].as_str(),
        Some("/t/t1/pdf/notes/paper.pdf")
    );
    assert!(root.join("threads/t1/notes/paper.pdf").is_file());

    // 7. POST /t/t1/c/c1/run-fidelity (invalid mode -> inline error redirect)
    let bad_fid = app
        .post_form("/t/t1/c/c1/run-fidelity", "csrf=test-csrf&mode=bogus-mode")
        .await;
    assert_eq!(bad_fid.status(), StatusCode::SEE_OTHER);
    assert!(
        bad_fid
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("err=")
    );
}
#[tokio::test]
async fn stats_script_json_escapes_html5_comment_and_workbench_handles_non_ascii_hashes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(
        root,
        "Demo <!-- <script>alert(1)</script> -->",
        "t1",
        VerificationMode::Informal,
    )
    .unwrap();
    let cid = "c1";
    create_card(root, "t1", cid, "Card One", CardKind::Claim).unwrap();

    // Corrupt evidence hashes with multi-byte UTF-8 chars to verify char-boundary-safe slicing.
    let ev = crate::model::EvidenceFile {
        referee: Some(crate::model::RefereeRecord {
            verdict: crate::model::RefereeVerdict::Gap,
            claim_hash: "αβγδεζηθ".into(),
            reviewer: "blind".into(),
            driver: Some("claude".into()),
            model: None,
            model_family: None,
            effort: None,
            recorded_at: chrono::Utc::now(),
            notes: "gap".into(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            check_file_hashes: Default::default(),
        }),
        check_failure_history: vec![crate::model::CheckFailureEntry {
            check_id: "c1".into(),
            kind: crate::model::CheckKind::Falsification,
            claim_hash: "αβγδεζηθ".into(),
            statement_hash: Some("λμνξοπρσ".into()),
            git_sha: Some("φχψωαβγδ".into()),
            file_hash: "fh".into(),
            exit_code: 1,
            ran_at: chrono::Utc::now(),
            stdout_tail: String::new(),
            stderr_tail: "boom".into(),
            lean_axioms: None,
        }],
        ..Default::default()
    };
    fs::create_dir_all(root.join(".evidence/t1")).unwrap();
    fs::write(
        root.join(format!(".evidence/t1/{cid}.json")),
        serde_json::to_string_pretty(&ev).unwrap() + "\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let stats_html = app.get_ok("/stats?t=t1").await;
    // Extract every `<script type="application/json"...>...</script>` block and verify zero raw `<`.
    let mut rest = stats_html.as_str();
    let mut found_json_scripts = 0usize;
    while let Some(idx) = rest.find(r#"<script type="application/json""#) {
        let after_open = &rest[idx..];
        let gt = after_open.find('>').unwrap();
        let body_start = &after_open[gt + 1..];
        let end = body_start.find("</script>").unwrap();
        let body = &body_start[..end];
        assert!(
            !body.contains('<'),
            "raw `<` inside <script type=\"application/json\"> risks HTML5 double-escape break: {body}"
        );
        found_json_scripts += 1;
        rest = &body_start[end + 9..];
    }
    assert!(
        found_json_scripts >= 2,
        "expected share/audit JSON script islands on /stats, found {found_json_scripts}"
    );

    // Card Studio Modal must render multi-byte UTF-8 hashes cleanly without panicking on byte slice.
    let wb_html = app.get_ok(&format!("/t/t1/c/{cid}/modal")).await;
    assert!(wb_html.contains("αβγδεζη"));
    assert!(wb_html.contains("λμνξοπρ"));
    assert!(wb_html.contains("φχψωαβγ"));

    // Crank Board renders dedicated `#cb-swarm-drawer-err` alert strip inside `#cb-swarm-log-pane`.
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains(r#"id="cb-swarm-drawer-err""#));
    assert!(
        crate::web::assets::app_js("board.js")
            .unwrap()
            .contains("var signoffSeq = 0;")
    );
    assert!(
        crate::web::assets::app_js("board-swarm.js")
            .unwrap()
            .contains("var preflightSeq = 0;")
    );
}
#[tokio::test]
async fn sync_fallback_honors_repo_custom_theme_and_builtin_themes_clear_wcag_floors() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "sync-theme", "t1", VerificationMode::Informal).unwrap();
    // Save a repo-local custom theme, then simulate a conflict-corrupted `project.toml`.
    crate::settings::save_local_settings(
        root,
        crate::settings::SettingsScope::Repo,
        &crate::settings::LocalSettingsFile {
            theme: Some("custom".into()),
            color_scheme: Some(crate::settings::ColorScheme::Dark),
            custom_theme: Some(crate::settings::CustomThemeColors {
                live: Some("#77bbff".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    fs::write(
        root.join("project.toml"),
        "<<<<<<< HEAD\nname = \"a\"\n=======\nname = \"b\"\n>>>>>>> origin/main\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let sync_html = app.get_ok("/sync").await;
    assert!(sync_html.contains(r#"data-theme="custom""#));
    assert!(sync_html.contains(r#"data-color-scheme="dark""#));
    assert!(
        sync_html.contains(r#"<style id="autocrank-custom-theme">"#),
        "conflict fallback shell must inject custom theme CSS"
    );
    assert!(sync_html.contains("#77bbff"));

    // Built-in Light/Dark Default and Balmer token contrast ratios clear WCAG AA floors.
    let css = include_str!("../../../assets/app.css");
    let extract_block = |marker: &str| -> String {
        let start = css
            .find(marker)
            .unwrap_or_else(|| panic!("missing CSS block marker: {marker}"));
        let after = &css[start..];
        let open = after.find('{').unwrap() + 1;
        let mut depth = 1usize;
        let mut end = open;
        for (idx, b) in after[open..].bytes().enumerate() {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + idx;
                        break;
                    }
                }
                _ => {}
            }
        }
        after[open..end].to_string()
    };
    let token_val = |block: &str, name: &str| -> String {
        let needle = format!("{name}:");
        for line in block.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix(&needle) {
                return rest.trim().trim_end_matches(';').to_string();
            }
        }
        panic!("missing token `{name}` in block");
    };

    let def_light = extract_block(":root {");
    let def_dark = extract_block(":root[data-color-scheme=\"dark\"] {");
    let bal_light = extract_block(":root[data-theme=\"balmer\"] {");
    let bal_dark = extract_block(":root[data-theme=\"balmer\"][data-color-scheme=\"dark\"] {");

    for (label, blk) in [
        ("default-light", &def_light),
        ("default-dark", &def_dark),
        ("balmer-light", &bal_light),
        ("balmer-dark", &bal_dark),
    ] {
        let bg = token_val(blk, "--bg");
        let surface = token_val(blk, "--surface");
        let card = token_val(blk, "--card");
        for (tok, min_ratio) in [
            ("--fg", 7.0),
            ("--muted", 4.5),
            ("--subtle", 4.5),
            ("--primary", 4.5),
        ] {
            let fg = token_val(blk, tok);
            for (s_name, s_hex) in [("--bg", &bg), ("--surface", &surface), ("--card", &card)] {
                let ratio = crate::settings::wcag_contrast_ratio(&fg, s_hex)
                    .unwrap_or_else(|| panic!("non-hex {tok}={fg} / {s_name}={s_hex}"));
                assert!(
                    ratio >= min_ratio,
                    "{label}: {tok} ({fg}) on {s_name} ({s_hex}) contrast {ratio:.2}:1 < {min_ratio:.1}:1"
                );
            }
        }
    }
}
#[tokio::test]
async fn dual_custom_theme_palettes_and_wcag_warnings_work() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "dual-custom", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Card One", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);

    // Save dual dark + light palettes where light live hue (`#00efff`) fails 4.5:1 contrast on `#f7f8fa`.
    let resp = app
        .post_form(
            "/settings/local",
            "csrf=test-csrf&thread=t1&scope=repo&theme=custom&custom_dark_live=%2360a5fa&custom_light_live=%2300efff&color_scheme=system",
        )
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    let saved = crate::settings::load_repo_settings(root);
    assert_eq!(
        saved.effective_custom_dark().live.as_deref(),
        Some("#60a5fa")
    );
    assert_eq!(
        saved.effective_custom_light().live.as_deref(),
        Some("#00efff")
    );

    // Board shell emits both light and dark custom theme blocks for `System` mode.
    let wb = app.get_ok("/t/t1/graph").await;
    assert!(wb.contains(r#"data-theme="custom""#));
    assert!(wb.contains(r#"data-color-scheme="system""#));
    assert!(wb.contains("--live: #00efff;"));
    assert!(wb.contains("--live: #60a5fa;"));
    assert!(wb.contains(":root[data-theme=\"custom\"]:not([data-color-scheme=\"light\"])"));

    // Settings renders SSR non-blocking warning for the low-contrast light hue without blocking save.
    let settings_html = app.get_ok("/settings?t=t1&section=local&scope=repo").await;
    assert!(
        settings_html.contains("1.3:1 low") || settings_html.contains("1.4:1 low"),
        "low-contrast light hue must show exact ratio warning in SSR"
    );
    assert!(settings_html.contains("1 color(s) below 4.5:1 WCAG AA contrast"));

    // Saving WCAG-passing hues keeps contrast warnings quiet/hidden.
    let resp_ok = app
        .post_form(
            "/settings/local",
            "csrf=test-csrf&thread=t1&scope=repo&theme=custom&custom_dark_live=%2360a5fa&custom_light_live=%232563eb&color_scheme=system",
        )
        .await;
    assert_eq!(resp_ok.status(), StatusCode::SEE_OTHER);
    let clean_html = app.get_ok("/settings?t=t1&section=local&scope=repo").await;
    assert!(clean_html.contains(&format!(
        r#"src="{}""#,
        crate::web::assets::app_js_url("settings.js", AccessMode::LocalEdit)
    )));
    assert!(
        !clean_html.contains(":1 low"),
        "passing custom hues must stay quiet in rendered SSR markup"
    );
    assert!(
        clean_html.contains(
            r#"id="settings-contrast-summary" class="settings-contrast-summary small t-warn" role="status" hidden></div>"#
        ),
        "contrast summary must be hidden when all hues pass"
    );
}

#[tokio::test]
async fn settings_overlay_json_instant_apply_fail_closed_and_readonly_isolation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "overlay-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Card One", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);

    // 1. GET /settings/overlay returns no-store HTML fragment with all 5 panels, search, zero <main>
    let ov_resp = app
        .get("/settings/overlay?t=t1&section=local&scope=repo")
        .await;
    assert_eq!(ov_resp.status(), StatusCode::OK);
    assert_eq!(
        ov_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let ov_html = String::from_utf8(
        ov_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(ov_html.contains(r#"data-settings-mode="overlay""#));
    assert!(!ov_html.contains("<main "));
    for panel in ["appearance", "drivers", "workspace", "thread", "env"] {
        assert!(
            ov_html.contains(&format!(r#"data-settings-panel="{panel}""#)),
            "overlay missing panel {panel}"
        );
    }
    assert!(ov_html.contains(">Environment<"));
    assert!(!ov_html.contains("Environment &amp; Nix"));
    assert!(ov_html.contains(r#"data-settings-search="1""#));

    // Full-page /settings omits data-settings-trigger so topbar gear never stacks a duplicate dialog
    let page_html = app.get_ok("/settings?t=t1&section=appearance").await;
    assert!(!page_html.contains(r#"data-settings-trigger="1""#));
    assert!(page_html.contains(r#"<main class="settings-main""#));

    // Board shell emits #settings-dialog and data-settings-trigger in LocalEdit
    let wb_html = app.get_ok("/t/t1/graph").await;
    assert!(wb_html.contains(r#"id="settings-dialog""#));
    assert!(wb_html.contains(r#"data-settings-trigger="1""#));

    // 2. JSON POST /settings/local with header-only CSRF returns effective appearance & repo overrides
    let r_custom = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "thread=t1&scope=repo&section=appearance&theme=custom&custom_dark_live=%2360a5fa&preview_width=standard",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_custom.status(), StatusCode::OK);
    let custom_json: serde_json::Value =
        serde_json::from_slice(&r_custom.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(custom_json["ok"], true);
    assert_eq!(custom_json["effective"]["theme"], "custom");
    assert_eq!(custom_json["effective"]["preview_width"], "standard");
    assert!(custom_json["effective"]["custom_theme"].is_object());
    assert_eq!(custom_json["repo_override_count"], 3);

    // Switching to balmer returns custom_theme: null so appearance.js clears <style id="autocrank-custom-theme">
    let r_balmer = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "thread=t1&scope=repo&section=appearance&theme=balmer&color_scheme=dark",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_balmer.status(), StatusCode::OK);
    let balmer_json: serde_json::Value =
        serde_json::from_slice(&r_balmer.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(balmer_json["effective"]["theme"], "balmer");
    assert!(balmer_json["effective"]["custom_theme"].is_null());

    // 3. Fail-closed on malformed .autocrank/local.toml (refuses to overwrite)
    fs::write(root.join(".autocrank/local.toml"), "theme = [broken").unwrap();
    let r_malformed = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("thread=t1&scope=repo&theme=default"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_malformed.status(), StatusCode::CONFLICT);
    assert_eq!(
        fs::read_to_string(root.join(".autocrank/local.toml")).unwrap(),
        "theme = [broken"
    );
    fs::remove_file(root.join(".autocrank/local.toml")).unwrap();

    // 4. JSON POST /settings/workspace and /settings/thread persist and return JSON
    let r_ws = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/workspace")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "thread=t1&name=Updated+WS&description=Desc&theme=balmer&default_dev_effort=high&default_referee_effort=max",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ws.status(), StatusCode::OK);
    let ws_json: serde_json::Value =
        serde_json::from_slice(&r_ws.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ws_json["ok"], true);
    assert_eq!(ws_json["effective"]["theme"], "balmer");

    let r_th = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/thread")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("thread=t1&title=Renamed&question=Q&mode=formal"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_th.status(), StatusCode::OK);

    // 5. Fail-closed on Git-tracked .autocrank/local.toml (blocks both save and reset=1)
    assert!(
        std::process::Command::new("git")
            .args(["-C", root.to_str().unwrap(), "init", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    fs::create_dir_all(root.join(".autocrank")).unwrap();
    fs::write(root.join(".autocrank/local.toml"), "theme = \"balmer\"\n").unwrap();
    assert!(
        std::process::Command::new("git")
            .args([
                "-C",
                root.to_str().unwrap(),
                "add",
                "-f",
                ".autocrank/local.toml",
            ])
            .status()
            .unwrap()
            .success()
    );
    let r_tracked_reset = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/local")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("thread=t1&scope=repo&reset=1"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tracked_reset.status(), StatusCode::CONFLICT);
    assert!(root.join(".autocrank/local.toml").is_file());

    // 6. Merge conflict returns 409 Conflict on /settings/overlay (never 303 -> /sync HTML)
    fs::write(
        root.join(".git/MERGE_HEAD"),
        "0000000000000000000000000000000000000000\n",
    )
    .unwrap();
    fs::write(root.join("project.toml"), "<<<<<<< HEAD\nbroken\n").unwrap();
    let r_conflict = app.get("/settings/overlay?t=t1").await;
    assert_eq!(r_conflict.status(), StatusCode::CONFLICT);
    fs::remove_file(root.join(".git/MERGE_HEAD")).unwrap();
    fs::write(root.join("project.toml"), "name = \"overlay-demo\"\n").unwrap();

    // 7. ReadOnly mode hides /settings/overlay (404) and omits #settings-dialog + settings.js
    let ro = TestApp::read_only(root);
    let r_ro_ov = ro.get("/settings/overlay?t=t1").await;
    assert_eq!(r_ro_ov.status(), StatusCode::NOT_FOUND);
    let ro_wb = ro.get_ok("/t/t1/graph").await;
    assert!(!ro_wb.contains(r#"id="settings-dialog""#));
    assert!(!ro_wb.contains("settings.js"));
}

#[tokio::test]
async fn manuscript_char_cap_persists_in_local_and_workspace_settings_and_validates_input() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "cap-settings", "t1", VerificationMode::Informal).unwrap();
    let app = TestApp::local_edit(root);

    // 1. Settings UI renders the Seam Audit char cap control in Drivers & Sync and Workspace.
    let drv_html = app
        .get_ok("/settings?t=t1&section=drivers&scope=repo")
        .await;
    assert!(drv_html.contains(r#"name="manuscript_char_cap""#));
    assert!(drv_html.contains(r#"data-cap-preset="0""#));
    let ws_html = app.get_ok("/settings?t=t1&section=workspace").await;
    assert!(ws_html.contains(r#"name="manuscript_char_cap""#));

    // 2. Save 1.5M in repo-local settings -> stored as 1_500_000 and listed in overridden_keys.
    let post_local = |body: &'static str| {
        Request::builder()
            .method("POST")
            .uri("/settings/local")
            .header(header::HOST, "127.0.0.1:8765")
            .header(header::ORIGIN, "http://127.0.0.1:8765")
            .header("x-autocrank-csrf", "test-csrf")
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    let r1 = app
        .router
        .clone()
        .oneshot(post_local(
            "thread=t1&scope=repo&section=drivers&manuscript_char_cap=1.5M",
        ))
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let j1: serde_json::Value =
        serde_json::from_slice(&r1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(j1["ok"], true);
    assert!(
        j1["overridden_keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "manuscript_char_cap")
    );
    assert_eq!(
        crate::settings::load_repo_settings(root).manuscript_char_cap,
        Some(1_500_000)
    );

    // 3. Invalid cap rejects with 400 Bad Request and leaves previous value untouched.
    let r_bad = app
        .router
        .clone()
        .oneshot(post_local(
            "thread=t1&scope=repo&section=drivers&manuscript_char_cap=not-a-number",
        ))
        .await
        .unwrap();
    assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        crate::settings::load_repo_settings(root).manuscript_char_cap,
        Some(1_500_000)
    );

    // 4. Save shared fallback cap to project.toml via /settings/workspace (`0` = unlimited).
    let r_ws = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/settings/workspace")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "test-csrf")
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(
                    "thread=t1&name=cap-settings&description=&theme=default&default_dev_effort=high&default_referee_effort=high&manuscript_char_cap=0",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ws.status(), StatusCode::OK);
    let ws = Workspace::load(root).unwrap();
    assert_eq!(ws.config.manuscript_char_cap, Some(0));
}
