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

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. All 4 Settings sections render cleanly with zero /api/version poller
    for sec in ["local", "workspace", "thread", "env"] {
        let html = app
            .get_ok(&format!("/settings?t=t1&section={sec}&scope=repo"))
            .await;
        assert!(html.contains(r#""liveSync":false"#));
        assert!(!html.contains("/api/version"));
    }

    // 2. Save repo-scoped local overrides -> writes out-of-repo local.toml and reflects on workbench HTML
    let r_local = app
        .post_form(
            "/settings/local",
            "csrf=tok&thread=t1&scope=repo&sync_auto_check_secs=0&theme=custom&custom_dark_live=%2322d3ee&custom_dark_error=%23ef4444&color_scheme=dark&editor_default=preview&preview_width=full&show_full_model_slugs=1&board_group_sources=0",
        )
        .await;
    assert_eq!(r_local.status(), StatusCode::SEE_OTHER);
    let repo_local_path = crate::settings::repo_settings_path(root).unwrap();
    assert!(repo_local_path.is_file());
    assert!(!root.join(".autocrank/local.toml").exists());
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
    let wb_custom_html = app.get_ok("/t/t1/graph").await;
    assert!(wb_custom_html.contains(r#"data-theme="custom""#));
    assert!(wb_custom_html.contains(r#"<style id="autocrank-custom-theme">"#));
    assert!(wb_custom_html.contains("--live: #22d3ee;"));
    assert!(wb_custom_html.contains(":root[data-theme=\"custom\"][data-color-scheme=\"dark\"]"));

    // Reject invalid CSS injection attempts in hex fields
    let r_bad_hex = app
        .post_form(
            "/settings/local",
            "csrf=tok&thread=t1&scope=repo&theme=custom&custom_dark_live=red%3Bbackground%3Aurl(x)",
        )
        .await;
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
        .post_form(
            "/settings/local",
            "csrf=tok&thread=t1&scope=repo&sync_auto_check_secs=0&theme=balmer&color_scheme=dark&editor_default=preview&preview_width=full",
        )
        .await;
    assert_eq!(r_balmer.status(), StatusCode::SEE_OTHER);

    // 3. Save workspace runner and thread mode
    let r_run = app
        .post_form(
            "/settings/runner",
            "csrf=tok&thread=t1&op=upsert&ext=jl&cmd=julia+--project=.",
        )
        .await;
    assert_eq!(r_run.status(), StatusCode::SEE_OTHER);
    let ws_after = Workspace::load(root).unwrap();
    assert_eq!(
        ws_after.config.runners.get("jl").map(|v| v.as_slice()),
        Some(["julia".to_string(), "--project=.".to_string()].as_slice())
    );

    let r_th = app
        .post_form(
            "/settings/thread",
            "csrf=tok&thread=t1&title=Updated+Title&question=Main+Q&mode=formal",
        )
        .await;
    assert_eq!(r_th.status(), StatusCode::SEE_OTHER);
    let ws_after2 = Workspace::load(root).unwrap();
    assert_eq!(
        ws_after2.threads["t1"].config.mode,
        VerificationMode::Formal
    );
    assert_eq!(ws_after2.threads["t1"].config.title, "Updated Title");

    // 4. Reject raw API secret in api_key_env
    let r_sec = app
        .post_form(
            "/settings/driver",
            "csrf=tok&thread=t1&scope=repo&op=upsert&name=bad&kind=openai_compat&base_url=http://127.0.0.1:11434/v1&model=m&api_key_env=sk-secret-key",
        )
        .await;
    assert_eq!(r_sec.status(), StatusCode::SEE_OTHER);
    assert!(!root.join("drivers.toml").exists());

    // 5. Shell reflects local overrides (balmer + dark + preview) and Card Studio Modal renders conventions
    let c1_html = app.get_ok("/t/t1/graph").await;
    assert!(c1_html.contains(r#"data-theme="balmer""#));
    assert!(c1_html.contains(r#"data-color-scheme="dark""#));
    assert!(c1_html.contains(r#"data-editor-default="preview""#));
    assert!(c1_html.contains(r#"data-preview-width="full""#));

    let c1_modal_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(c1_modal_html.contains("gamma_f"));

    // 6. Definition card renders in Card Studio Modal without referee controls
    let def_html = app.get_ok("/t/t1/c/def1/modal").await;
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
        eval_runs: Vec::new(),
        provenance: None,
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
        eval_runs: Vec::new(),
        provenance: None,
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
            cook_run_id: None,
            step: None,
            stop_reason: None,
            estimated_cost_usd: None,
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 18_400,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 920,
                reasoning_tokens: 0,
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
            cook_run_id: None,
            step: None,
            stop_reason: None,
            estimated_cost_usd: None,
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 4_500,
                cache_write_tokens: 0,
                cache_read_tokens: 12_000,
                output_tokens: 1_350,
                reasoning_tokens: 0,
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
            cook_run_id: None,
            step: None,
            stop_reason: None,
            estimated_cost_usd: None,
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 2_100,
                cache_write_tokens: 6_400,
                cache_read_tokens: 42_000,
                output_tokens: 2_400,
                reasoning_tokens: 0,
            }],
        },
    )
    .unwrap();
    let fp_after = workspace_fingerprint(&canon);
    assert_ne!(fp_before, fp_after);

    let app = TestApp::local_edit_with_csrf(&canon, "tok");

    // All-threads scope renders full progress, both models, copy payloads, and leaks zero local paths
    let html_all = app.get_ok("/stats?t=t1&scope=all").await;
    assert!(html_all.contains(r#"href="/stats?t=t1""#));
    assert!(html_all.contains("Copy Markdown"));
    assert!(html_all.contains("Copy JSON"));
    assert!(html_all.contains("Copy Audit Markdown"));
    assert!(html_all.contains("Copy Audit JSON"));
    assert!(html_all.contains(r#"id="stats-md-payload""#));
    assert!(html_all.contains(r#"id="stats-json-payload""#));
    assert!(
        !html_all.contains(r#"id="stats-audit-md-payload""#),
        "audit Markdown blob must be lazy-fetched via /api/stats/audit instead of inlined"
    );
    assert!(
        !html_all.contains(r#"id="stats-audit-json-payload""#),
        "audit JSON blob must be lazy-fetched via /api/stats/audit instead of inlined"
    );
    assert!(
        html_all.contains(
            r#"data-copy-prompt-url="/api/stats/audit?format=md&amp;t=t1&amp;scope=all""#
        )
    );
    assert!(
        html_all.contains(
            r#"data-copy-prompt-url="/api/stats/audit?format=json&amp;t=t1&amp;scope=all""#
        )
    );
    assert!(html_all.contains("Audit report"));
    let audit_md = app
        .get_ok("/api/stats/audit?format=md&t=t1&scope=all")
        .await;
    assert!(audit_md.contains("# Audit"));
    assert!(!audit_md.contains(&canon.display().to_string()));
    let audit_json = app
        .get_ok("/api/stats/audit?format=json&t=t1&scope=all")
        .await;
    assert!(audit_json.contains("math_merkle_root"));
    assert!(!audit_json.contains(&canon.display().to_string()));
    assert!(html_all.contains("Verification progress"));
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
    let html_det = app.get_ok("/stats?t=t1&scope=all&detail=full").await;
    assert!(html_det.contains("Verification rigor &amp; provenance"));
    assert!(html_det.contains("Per-thread breakdown"));
    assert!(html_det.contains("Task efficiency &amp; latency"));
    assert!(html_det.contains("Top card hotspots"));
    assert!(!html_det.contains("Show Detailed view"));

    // Thread-only scope filters out t2's gpt-5.4 run
    let html_th = app.get_ok("/stats?t=t1&scope=thread").await;
    assert!(html_th.contains("Thread: t1"));
    assert!(html_th.contains("claude-opus-4-6"));
    assert!(!html_th.contains("gpt-5.4"));

    // Read-only mode omits /stats route (404) and topbar link
    let ro = TestApp::read_only(&canon);
    assert_eq!(ro.get_status("/stats?t=t1").await, StatusCode::NOT_FOUND);
    let html_ro_wb = ro.get_ok("/t/t1/graph").await;
    assert!(!html_ro_wb.contains(r#"href="/stats?"#));
}
#[tokio::test]
async fn settings_driver_persists_model_family_preserves_fields_and_invalidates_catalog() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    // Seed a custom CLI driver with stdin_prompt = false so we can verify updates preserve it.
    crate::test_support::write_repo_drivers(
        root,
        "[drivers.my-proxy]\nkind = \"cli\"\ncmd = [\"sh\", \"-c\", \"echo ok\"]\nstdin_prompt = false\n",
    );

    let app = TestApp::local_edit_with_csrf(root, "tok");
    app.state.swarm.store_driver_catalog(Vec::new());
    assert!(
        app.state
            .swarm
            .cached_driver_catalog(std::time::Duration::from_secs(60))
            .is_some()
    );

    let body = format!(
        "csrf={}&thread=t1&scope=repo&op=upsert&name=my-proxy&kind=cli&cmd=sh+-c+true&model_family=deepseek",
        app.state.csrf_token
    );
    let resp = app.post_form("/settings/driver", &body).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // Catalog cache was invalidated on upsert.
    assert!(
        app.state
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
    let html = app.get_ok("/settings?t=t1&section=local&scope=repo").await;
    assert!(html.contains("(deepseek)"));
    assert!(html.contains(r#"name="model_family""#));

    // OpenAiCompat update preserves advanced fields on same base_url and clears billing_exempt when base_url changes.
    crate::test_support::write_repo_drivers(
        root,
        r#"[drivers.lan-gpu]
kind = "openai_compat"
base_url = "http://10.0.0.5:8000/v1"
model = "qwen3-30b"
api_key_env = "LAN_KEY"
max_tokens = 32768
billing_exempt = true
stream = true
read_timeout_secs = 900
temperature = 0.1
seed = 7
reasoning_effort_mode = "openrouter"
max_tokens_param = "max_completion_tokens"

[drivers.lan-gpu.extra_body]
top_p = 0.95
"#,
    );

    // Same base_url: model update preserves billing_exempt and advanced fields.
    let same_url_body = format!(
        "csrf={}&thread=t1&scope=repo&op=upsert&name=lan-gpu&kind=openai_compat&base_url=http%3A%2F%2F10.0.0.5%3A8000%2Fv1&model=qwen3-235b&api_key_env=LAN_KEY&model_family=qwen",
        app.state.csrf_token
    );
    let r_same = app.post_form("/settings/driver", &same_url_body).await;
    assert_eq!(r_same.status(), StatusCode::SEE_OTHER);
    let after_same = crate::drivers::load_drivers(root).unwrap();
    match &after_same.drivers["lan-gpu"] {
        crate::drivers::DriverConfig::OpenAiCompat {
            model,
            max_tokens,
            billing_exempt,
            read_timeout_secs,
            seed,
            extra_body,
            ..
        } => {
            assert_eq!(model, "qwen3-235b");
            assert_eq!(*max_tokens, Some(32768));
            assert!(*billing_exempt);
            assert_eq!(*read_timeout_secs, Some(900));
            assert_eq!(*seed, Some(7));
            assert!(extra_body.as_ref().is_some_and(|m| m.contains_key("top_p")));
        }
        other => panic!("expected OpenAiCompat, got {other:?}"),
    }

    // Changed base_url: billing_exempt MUST clear to false.
    let cloud_url_body = format!(
        "csrf={}&thread=t1&scope=repo&op=upsert&name=lan-gpu&kind=openai_compat&base_url=https%3A%2F%2Fapi.openai.com%2Fv1&model=gpt-5&api_key_env=OPENAI_API_KEY",
        app.state.csrf_token
    );
    let r_cloud = app.post_form("/settings/driver", &cloud_url_body).await;
    assert_eq!(r_cloud.status(), StatusCode::SEE_OTHER);
    let after_cloud = crate::drivers::load_drivers(root).unwrap();
    match &after_cloud.drivers["lan-gpu"] {
        crate::drivers::DriverConfig::OpenAiCompat {
            base_url,
            billing_exempt,
            ..
        } => {
            assert_eq!(base_url, "https://api.openai.com/v1");
            assert!(
                !*billing_exempt,
                "changing base_url must clear billing_exempt"
            );
        }
        other => panic!("expected OpenAiCompat, got {other:?}"),
    }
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
    crate::test_support::approve_workspace_trust(root);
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

    let updated_raw = "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, the inequality $n^2 \\ge n$ holds.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$. Extra proof line.\n".to_string();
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

    let reserved_driver = app
        .post_form(
            "/t/t1/c/c1/referee",
            "csrf=test-csrf&verdict=PASS&reviewer=driver:claude-code&notes=Sound.",
        )
        .await;
    assert_eq!(reserved_driver.status(), StatusCode::BAD_REQUEST);

    let auto_notes = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: NA\nEXCERPT_COVERAGE: NA\nSUMMARY: Sound argument.\n```";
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
            eval_runs: Vec::new(),
            provenance: None,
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
    let ov_html = TestApp::body_text(ov_resp).await;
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
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=appearance&theme=custom&custom_dark_live=%2360a5fa&preview_width=standard",
        )
        .await;
    assert_eq!(r_custom.status(), StatusCode::OK);
    let custom_json = TestApp::body_json(r_custom).await;
    assert_eq!(custom_json["ok"], true);
    assert_eq!(custom_json["effective"]["theme"], "custom");
    assert_eq!(custom_json["effective"]["preview_width"], "standard");
    assert!(custom_json["effective"]["custom_theme"].is_object());
    assert_eq!(custom_json["repo_override_count"], 3);

    // Switching to balmer returns custom_theme: null so appearance.js clears <style id="autocrank-custom-theme">
    let r_balmer = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=appearance&theme=balmer&color_scheme=dark",
        )
        .await;
    assert_eq!(r_balmer.status(), StatusCode::OK);
    let balmer_json = TestApp::body_json(r_balmer).await;
    assert_eq!(balmer_json["effective"]["theme"], "balmer");
    assert!(balmer_json["effective"]["custom_theme"].is_null());

    // 3. Fail-closed on malformed out-of-repo local.toml (refuses to overwrite)
    let repo_local = crate::settings::repo_settings_path(root).unwrap();
    fs::create_dir_all(repo_local.parent().unwrap()).unwrap();
    fs::write(&repo_local, "theme = [broken").unwrap();
    let r_malformed = app
        .post_form_json("/settings/local", "thread=t1&scope=repo&theme=default")
        .await;
    assert_eq!(r_malformed.status(), StatusCode::CONFLICT);
    assert_eq!(fs::read_to_string(&repo_local).unwrap(), "theme = [broken");
    fs::remove_file(&repo_local).unwrap();

    // 4. JSON POST /settings/workspace and /settings/thread persist and return JSON.
    // Saving unrelated workspace settings must NOT auto-trust an untrusted committed `pdf_compiler`.
    let mut pre_proj = Workspace::load(root).unwrap().config;
    pre_proj.pdf_compiler = Some(vec!["sh".into(), "-c".into(), "echo untrusted".into()]);
    crate::settings::save_project_config(root, &pre_proj).unwrap();
    let r_ws = app
        .post_form_json(
            "/settings/workspace",
            "thread=t1&name=Updated+WS&description=Desc&theme=balmer&default_dev_effort=high&default_referee_effort=max&pdf_compiler=sh+-c+'echo+untrusted'",
        )
        .await;
    assert_eq!(r_ws.status(), StatusCode::OK);
    let ws_json = TestApp::body_json(r_ws).await;
    assert_eq!(ws_json["ok"], true);
    assert_eq!(ws_json["effective"]["theme"], "balmer");
    assert!(
        crate::settings::verify_or_require_pdf_compiler_trust(
            root,
            &["sh".into(), "-c".into(), "echo untrusted".into()],
            false,
        )
        .is_err(),
        "saving unrelated workspace settings must not auto-trust unchanged committed pdf_compiler"
    );
    let r_ws_bad_tex = app
        .post_form_json(
            "/settings/workspace",
            "thread=t1&name=Updated+WS&description=Desc&theme=balmer&default_dev_effort=high&default_referee_effort=max&pdf_compiler=pdflatex+-shell-e",
        )
        .await;
    assert_eq!(r_ws_bad_tex.status(), StatusCode::BAD_REQUEST);

    let r_th = app
        .post_form_json(
            "/settings/thread",
            "thread=t1&title=Renamed&question=Q&mode=formal",
        )
        .await;
    assert_eq!(r_th.status(), StatusCode::OK);

    // 5. Git-tracked in-repo `.autocrank/local.toml` is ignored and never mutated by repo settings saves
    crate::test_support::init_git_repo(root);
    fs::create_dir_all(root.join(".autocrank")).unwrap();
    fs::write(root.join(".autocrank/local.toml"), "theme = \"balmer\"\n").unwrap();
    crate::test_support::git_ok(root, &["add", "-f", ".autocrank/local.toml"]);
    let r_tracked_reset = app
        .post_form_json("/settings/local", "thread=t1&scope=repo&reset=1")
        .await;
    assert_eq!(r_tracked_reset.status(), StatusCode::OK);
    assert_eq!(
        fs::read_to_string(root.join(".autocrank/local.toml")).unwrap(),
        "theme = \"balmer\"\n"
    );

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
    let r1 = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=drivers&manuscript_char_cap=1.5M",
        )
        .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let j1 = TestApp::body_json(r1).await;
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
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=drivers&manuscript_char_cap=not-a-number",
        )
        .await;
    assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        crate::settings::load_repo_settings(root).manuscript_char_cap,
        Some(1_500_000)
    );

    // 4. Save shared fallback cap to project.toml via /settings/workspace (`0` = unlimited).
    let r_ws = app
        .post_form_json(
            "/settings/workspace",
            "thread=t1&name=cap-settings&description=&theme=default&default_dev_effort=high&default_referee_effort=high&manuscript_char_cap=0",
        )
        .await;
    assert_eq!(r_ws.status(), StatusCode::OK);
    let ws = Workspace::load(root).unwrap();
    assert_eq!(ws.config.manuscript_char_cap, Some(0));
}

#[tokio::test]
async fn settings_sandbox_tab_renders_validates_persists_and_clears_legacy_flag() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "trust-settings", "t1", VerificationMode::Informal).unwrap();

    // Seed a legacy `allow_unsandboxed_lab_scripts = true` override to verify saving Sandbox clears it.
    crate::settings::save_local_settings(
        root,
        crate::settings::SettingsScope::Repo,
        &crate::settings::LocalSettingsFile {
            allow_unsandboxed_lab_scripts: Some(true),
            ..Default::default()
        },
    )
    .unwrap();

    let app = TestApp::local_edit(root);

    // 1. Drivers & Sync no longer renders the standalone Unsandboxed Lab scripts toggle.
    let drv_html = app
        .get_ok("/settings?t=t1&section=drivers&scope=repo")
        .await;
    assert!(!drv_html.contains(r#"name="allow_unsandboxed_lab_scripts""#));

    // 2. Sandbox tab renders plain-English controls + collapsed Advanced details (zero double-escaping).
    let sb_html = app
        .get_ok("/settings?t=t1&section=sandbox&scope=repo")
        .await;
    assert!(sb_html.contains("Sandbox protection"));
    assert!(sb_html.contains("Extra readable folders"));
    assert!(sb_html.contains("Advanced: per-tool rules &amp; fallback"));
    assert!(sb_html.contains("Lab scripts (notes/scripts/)"));
    assert!(sb_html.contains("PDF &amp; manuscript builds (LaTeX / Typst)"));
    assert!(sb_html.contains("Verification checks (checks/)"));
    assert!(
        !sb_html.contains("&lt;code&gt;notes/scripts/&lt;/code&gt;")
            && !sb_html.contains("&amp;amp;"),
        "Sandbox titles must not double-escape HTML tags or entities"
    );
    assert!(sb_html.contains(r#"name="sandbox_backend""#));
    assert!(sb_html.contains(r#"name="sandbox_extra_ro_mode""#));
    assert!(sb_html.contains(r#"name="sandbox_checks""#));
    assert!(sb_html.contains(r#"name="sandbox_on_unavailable""#));

    // 2b. Saving Appearance with shared #settings-local-form fields must NOT clobber [sandbox] or legacy flag.
    let r_app_save = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=appearance&theme=balmer&sandbox_backend=auto&sandbox_checks=strict&sandbox_on_unavailable=default",
        )
        .await;
    assert_eq!(r_app_save.status(), StatusCode::OK);
    let after_app = crate::settings::load_repo_settings(root);
    assert_eq!(
        after_app.allow_unsandboxed_lab_scripts,
        Some(true),
        "saving Appearance must not clear legacy allow_unsandboxed_lab_scripts"
    );
    assert_eq!(
        after_app.sandbox, None,
        "saving Appearance must not synthesize [sandbox] settings"
    );

    // 3. System -> Environment surfaces host sandbox backend status row.
    let env_html = app.get_ok("/settings?t=t1&section=env&scope=repo").await;
    assert!(
        env_html.contains("Linux bubblewrap")
            || env_html.contains("macOS Seatbelt")
            || env_html.contains("Unavailable")
    );

    // 4. Relative extra path is rejected with 400 and does not corrupt settings.
    let r_bad = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=sandbox&sandbox_extra_ro_mode=custom&sandbox_extra_ro_paths=relative/path",
        )
        .await;
    assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST);

    // 5. Valid Sandbox overrides (including pinned backend + extra_rw_paths) persist cleanly and clear the legacy flag.
    let extra_dir = tempdir().unwrap();
    let extra_rw_dir = tempdir().unwrap();
    let extra_path = extra_dir.path().to_string_lossy().to_string();
    let extra_rw_path = extra_rw_dir.path().to_string_lossy().to_string();
    let r_save = app
        .post_form_json(
            "/settings/local",
            &format!(
                "thread=t1&scope=repo&section=sandbox&sandbox_backend=bwrap&sandbox_checks=network&sandbox_on_unavailable=fail_closed&sandbox_extra_ro_mode=custom&sandbox_extra_ro_paths={extra_path}&sandbox_extra_rw_mode=custom&sandbox_extra_rw_paths={extra_rw_path}"
            ),
        )
        .await;
    assert_eq!(r_save.status(), StatusCode::OK);
    let j_save = TestApp::body_json(r_save).await;
    let ov = j_save["overridden_keys"].as_array().unwrap();
    assert!(ov.iter().any(|v| v == "sandbox_backend"));
    assert!(ov.iter().any(|v| v == "sandbox_checks"));
    assert!(ov.iter().any(|v| v == "sandbox_extra_ro_paths"));
    assert!(ov.iter().any(|v| v == "sandbox_extra_rw_paths"));

    let saved = crate::settings::load_repo_settings(root);
    assert_eq!(
        saved.allow_unsandboxed_lab_scripts, None,
        "saving Sandbox settings must clear legacy allow_unsandboxed_lab_scripts"
    );
    let sb = saved.sandbox.expect("sandbox table should be saved");
    assert_eq!(
        sb.backend,
        Some(crate::sandbox::SandboxBackendChoice::Bwrap)
    );
    assert_eq!(
        sb.checks,
        Some(crate::sandbox::SandboxSurfacePolicy::Network)
    );
    assert_eq!(
        sb.on_unavailable,
        Some(crate::sandbox::SandboxUnavailablePolicy::FailClosed)
    );
    assert_eq!(sb.extra_ro_paths, Some(vec![extra_path]));
    assert_eq!(sb.extra_rw_paths, Some(vec![extra_rw_path]));

    // 5b. Re-rendering Sandbox tab preserves explicit `bwrap` pin on the On radio button.
    let sb_html_pinned = app
        .get_ok("/settings?t=t1&section=sandbox&scope=repo")
        .await;
    assert!(
        sb_html_pinned.contains(r#"value="bwrap""#),
        "On radio should preserve pinned bwrap backend"
    );
    assert!(
        sb_html_pinned.contains("(3 overridden)"),
        "Advanced summary should reflect overridden count"
    );

    // 6. Resetting every sandbox field back to inherit removes the [sandbox] table cleanly.
    let r_inh = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=sandbox&sandbox_backend=inherit&sandbox_checks=inherit&sandbox_on_unavailable=inherit&sandbox_extra_ro_mode=inherit&sandbox_extra_rw_mode=inherit",
        )
        .await;
    assert_eq!(r_inh.status(), StatusCode::OK);
    assert_eq!(crate::settings::load_repo_settings(root).sandbox, None);
}

#[tokio::test]
async fn settings_drivers_section_renders_and_persists_runner_billing() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "billing-ui", "t1", VerificationMode::Informal).unwrap();
    let app = TestApp::local_edit_with_csrf(root, "tok");

    // Drivers section renders API billing guard radio group with Subscriptions only default.
    let html = app
        .get_ok("/settings?t=t1&section=drivers&scope=repo")
        .await;
    assert!(
        html.contains("API billing guard"),
        "expected API billing guard label on Drivers & Sync settings page"
    );
    assert!(
        html.contains(r#"name="driver_billing""#),
        "expected driver_billing radio inputs"
    );
    assert!(html.contains("Subscriptions only"));
    assert!(html.contains("Allow API keys"));
    assert!(html.contains("blocked (subscriptions only)"));

    // Save allow_api_key override on repo scope via JSON form endpoint.
    let r_allow = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=drivers&driver_billing=allow_api_key",
        )
        .await;
    assert_eq!(r_allow.status(), StatusCode::OK);
    let j_allow = TestApp::body_json(r_allow).await;
    assert_eq!(j_allow["repo_override_count"], 1);
    assert!(
        j_allow["overridden_keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "driver_billing"),
        "overridden_keys must include driver_billing: {j_allow:?}"
    );
    assert_eq!(
        crate::settings::load_repo_settings(root).driver_billing,
        Some(crate::settings::DriverBillingMode::AllowApiKey)
    );

    // Saving an unrelated section (appearance) must not clobber driver_billing.
    let r_app = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=appearance&theme=balmer",
        )
        .await;
    assert_eq!(r_app.status(), StatusCode::OK);
    assert_eq!(
        crate::settings::load_repo_settings(root).driver_billing,
        Some(crate::settings::DriverBillingMode::AllowApiKey)
    );

    // Invalid non-empty driver_billing value must return HTTP 400 and preserve existing override.
    let r_bad = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=drivers&driver_billing=quota-only-typo",
        )
        .await;
    assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        crate::settings::load_repo_settings(root).driver_billing,
        Some(crate::settings::DriverBillingMode::AllowApiKey)
    );

    // Resetting driver_billing to inherit clears the repo override and removes it from overridden_keys.
    let r_inh = app
        .post_form_json(
            "/settings/local",
            "thread=t1&scope=repo&section=drivers&driver_billing=inherit",
        )
        .await;
    assert_eq!(r_inh.status(), StatusCode::OK);
    let j_inh = TestApp::body_json(r_inh).await;
    assert!(
        !j_inh["overridden_keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "driver_billing")
    );
    assert_eq!(
        crate::settings::load_repo_settings(root).driver_billing,
        None
    );
}

#[tokio::test]
async fn stats_audit_api_refreshes_git_dirty_state_even_when_workspace_fingerprint_is_unchanged() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    git(&["add", "-A"]);
    git(&["commit", "-m", "init"]);

    let app = TestApp::local_edit(root);
    let r1 = app
        .get_ok("/api/stats/audit?format=json&t=t1&scope=all")
        .await;
    let j1: serde_json::Value = serde_json::from_str(&r1).unwrap();
    assert_eq!(j1["git"]["dirty"], false);

    // Mutate a non-fingerprinted file at repo root so workspace_fingerprint stays identical.
    std::fs::write(root.join("README.md"), "dirty root file\n").unwrap();

    let r2 = app
        .get_ok("/api/stats/audit?format=json&t=t1&scope=all")
        .await;
    let j2: serde_json::Value = serde_json::from_str(&r2).unwrap();
    assert_eq!(
        j2["git"]["dirty"], true,
        "cached audit report must re-probe live Git dirty state"
    );
    assert!(
        j2["banner"].as_str().unwrap_or("").contains("dirty"),
        "banner must reflect refreshed Git dirty summary"
    );
}
