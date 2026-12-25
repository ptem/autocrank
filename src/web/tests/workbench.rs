use super::*;

#[tokio::test]
async fn packed_premise_link_and_right_rail_blockers_render() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(
        dir.path(),
        "t1",
        "base-lemma",
        "Base Lemma",
        CardKind::Claim,
    )
    .unwrap();
    create_card(
        dir.path(),
        "t1",
        "main-thm",
        "Main Theorem",
        CardKind::Claim,
    )
    .unwrap();

    let pdf_src = dir.path().join("book.pdf");
    fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
    crate::library::add_local_pdf(
        dir.path(),
        &pdf_src,
        Some("Author (1990)"),
        Some("book-1990"),
        false,
    )
    .await
    .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt(
        dir.path(),
        "book-1990",
        "Proposition 2",
        Some("p. 12"),
        Some(12),
        ExcerptStatus::OcrUnverified,
    )
    .unwrap();
    assert_eq!(ex_slug, "proposition-2");

    let app = TestApp::local_edit_with_csrf(dir.path(), "tok");

    // Link upstream claim and library excerpt via POST /t/t1/c/main-thm/edit
    let main_raw = fs::read_to_string(dir.path().join("threads/t1/cards/main-thm.md")).unwrap();
    let main_sha = crate::merkle::sha256_bytes(main_raw.as_bytes());
    let link_body = serde_json::json!({
        "expected_sha256": main_sha,
        "mode": "sections",
        "deps": ["base-lemma"],
        "sources": ["book-1990#proposition-2"],
    })
    .to_string();
    let resp = app.post_json("/t/t1/c/main-thm/edit", &link_body).await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Render main-thm Card Studio Modal and verify blockers + premises + Library excerpt link appear
    let html = app.get_ok("/t/t1/c/main-thm/modal").await;
    assert!(html.contains("Blockers ("));
    assert!(html.contains(r#"href="/t/t1/c/base-lemma""#));
    assert!(html.contains(r#"data-card-modal="t1/base-lemma""#));
    assert!(
        html.contains(r#"href="/library/book-1990/e/proposition-2?t=t1&amp;from=t1%2Fmain-thm""#)
    );

    // Verify nested parens in upstream blocker reason (`stale (edited)`) stay balanced
    let ws_stale = Workspace::load(dir.path()).unwrap();
    ws_stale
        .save_evidence(
            "t1",
            "base-lemma",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: "old-hash".into(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: chrono::Utc::now(),
                    check_file_hashes: std::collections::BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let ws_stale = Workspace::load(dir.path()).unwrap();
    let ws_eval = evaluate_workspace(&ws_stale);
    let html_stale = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws: &ws_stale,
        td: &ws_stale.threads["t1"],
        ws_eval: &ws_eval,
        card_id: "main-thm",
        mode: AccessMode::LocalEdit,
        drivers: None,
        default_referee_driver: None,
        active_jobs: &crate::web::types::CardModalActiveJobs::default(),
        auto_fidelity_label: None,
        manuscript_slots: 0,
    });
    assert!(
        html_stale.contains("(stale (edited))"),
        "expected balanced `(stale (edited))` in upstream blocker"
    );
}
#[tokio::test]
async fn routes_board_and_deterministic_referee_precheck_work() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    let app = TestApp::local_edit_with_csrf(dir.path(), "tok");

    // 1. Log a DEAD card targeting c1 and confirm it renders both in its Card Studio modal
    //    and inside c1's Premises -> Pruned approaches, while legacy /t/t1/routes redirects cleanly.
    let (dead_slug, _) = crate::workspace::create_dead_end_card(
        dir.path(),
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Direct sieve",
            approach: "",
            obstruction: "Parity barrier",
            revisit_when: Some("If parity is broken"),
            deps: vec![],
            targets: vec!["c1".into()],
            explicit_slug: None,
            notes: None,
        },
    )
    .unwrap();
    assert_eq!(dead_slug, "direct-sieve");

    let dead_html = app.get_ok("/t/t1/c/direct-sieve/modal").await;
    assert!(dead_html.contains("Direct sieve"));
    assert!(dead_html.contains("Parity barrier"));
    assert!(dead_html.contains("If parity is broken"));
    assert!(dead_html.contains("Targets"));
    assert!(dead_html.contains("c1"));

    let c1_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(c1_html.contains("Dead ends (1)"));
    assert!(c1_html.contains("direct-sieve"));

    let legacy_routes_resp = app.get("/t/t1/routes").await;
    assert_eq!(legacy_routes_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        legacy_routes_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/t/t1/graph"
    );

    // 2. Trigger run-referee on placeholder claim c1 with a nonexistent driver:
    //    deterministic precheck must block BEFORE loading/invoking any driver and write GAP evidence.
    let ref_resp = app
        .post_form(
            "/t/t1/c/c1/run-referee",
            "csrf=tok&driver=nonexistent-driver",
        )
        .await;
    assert_eq!(ref_resp.status(), StatusCode::SEE_OTHER);

    let ev_path = dir.path().join(".evidence/t1/c1.json");
    assert!(
        wait_for_file(&ev_path, std::time::Duration::from_secs(5)).await,
        "precheck should have written GAP evidence receipt"
    );
    let ev: EvidenceFile = serde_json::from_str(&fs::read_to_string(&ev_path).unwrap()).unwrap();
    let rec = ev.referee.expect("referee record missing");
    assert_eq!(rec.verdict, RefereeVerdict::Gap);
    assert_eq!(rec.reviewer, crate::model::PRECHECK_REVIEWER_ID);
    assert!(rec.notes.contains("placeholder_proof"));

    // 3. Whole-manuscript seam verification endpoint blocks unfinished .tex before invoking driver
    fs::write(
        dir.path().join("threads/t1/notes/paper.tex"),
        "\\begin{document}\nThis draft has a TODO marker and enough text to pass the length threshold for testing manuscript verification.\n\\end{document}\n",
    )
    .unwrap();
    let ms_resp = app
        .post_form(
            "/t/t1/manuscript/verify",
            "csrf=tok&file=paper.tex&driver=nonexistent-driver",
        )
        .await;
    assert_eq!(ms_resp.status(), StatusCode::SEE_OTHER);

    let ms_ev = crate::manuscript::manuscript_receipt_path(dir.path(), "t1", "notes/paper.tex");
    assert!(
        wait_for_file(&ms_ev, std::time::Duration::from_secs(5)).await,
        "manuscript precheck should write receipt"
    );
    let nhtml = app.get_ok("/t/t1/notes?file=paper.tex").await;
    assert!(nhtml.contains("Manuscript audit"));
    assert!(nhtml.contains("NEEDS_REVISION"));
    assert!(nhtml.contains("unfinished_marker"));
}
#[tokio::test]
async fn claim_diff_and_workspace_fingerprint_detect_edits() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    let fp1 = workspace_fingerprint(root);
    let claim_path = root.join("threads/t1/cards/c1.md");
    let orig = fs::read_to_string(&claim_path).unwrap();

    let app = TestApp::read_only(root);

    // Non-git workspace reports gracefully
    let b0 = app.get_ok("/t/t1/c/c1/diff").await;
    assert!(b0.contains("Not a git repository"));

    // Initialize git, commit, then edit claim -> diff endpoint returns colorized +/- lines and fingerprint changes
    git_init_and_commit(root);

    fs::write(&claim_path, format!("{orig}\nAdded proof clarification.\n")).unwrap();
    let fp2 = workspace_fingerprint(root);
    assert_ne!(fp1, fp2);

    let b1 = app.get_ok("/t/t1/c/c1/diff").await;
    assert!(b1.contains("Uncommitted changes vs HEAD"));
    assert!(b1.contains("diff-add"));
    assert!(b1.contains("Added proof clarification."));
}
#[tokio::test]
async fn referee_prompt_endpoint_and_driver_aware_actions() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    let claim_path = root.join("threads/t1/cards/c1.md");
    let orig = fs::read_to_string(&claim_path).unwrap();
    fs::write(
        &claim_path,
        format!("{orig}\nPRIVATE_NOTE_NOT_FOR_REFEREE\n"),
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // Blind referee prompt endpoint returns text/plain without unhashed Notes
    let rp = app.get("/t/t1/c/c1/referee-prompt").await;
    assert_eq!(rp.status(), StatusCode::OK);
    assert_eq!(
        rp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let body = TestApp::body_text(rp).await;
    assert!(body.contains("## Statement"));
    assert!(body.contains("CRITICAL_ERRORS:"));
    assert!(!body.contains("PRIVATE_NOTE_NOT_FOR_REFEREE"));

    // Context prompt endpoint returns text/plain WITH unhashed Notes and zero CLI-agent instructions
    let cp = app.get("/t/t1/c/c1/context-prompt").await;
    assert_eq!(cp.status(), StatusCode::OK);
    assert_eq!(
        cp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let ctx_body = TestApp::body_text(cp).await;
    assert!(ctx_body.contains("# autocrank card context: `t1/c1`"));
    assert!(ctx_body.contains("PRIVATE_NOTE_NOT_FOR_REFEREE"));
    assert!(!ctx_body.contains("Next unblocked frontier"));
    assert!(!ctx_body.contains("CRITICAL_ERRORS:"));

    // Actions box with zero runnable drivers omits dead select dropdown and shows both copy buttons
    create_card(root, "t1", "d1", "Base Setup", CardKind::Definition).unwrap();
    let ws = Workspace::load(root).unwrap();
    let td = &ws.threads["t1"];
    let ws_eval = evaluate_workspace(&ws);
    let mut empty_drivers = crate::drivers::DriversFile {
        drivers: std::collections::BTreeMap::new(),
    };
    empty_drivers.drivers.insert(
        "missing-cli".into(),
        crate::drivers::DriverConfig::Cli {
            cmd: vec!["autocrank-no-such-bin-xyz".into()],
            stdin_prompt: true,
            model_family: None,
        },
    );
    let active_jobs = crate::web::types::CardModalActiveJobs::default();
    let html_none = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws: &ws,
        td,
        ws_eval: &ws_eval,
        card_id: "c1",
        mode: AccessMode::LocalEdit,
        drivers: Some(&empty_drivers),
        default_referee_driver: None,
        active_jobs: &active_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    });
    assert!(html_none.contains("Copy blind referee prompt"));
    assert!(html_none.contains("Copy card context"));
    assert!(html_none.contains("/t/t1/c/c1/context-prompt"));
    assert!(!html_none.contains("name=\"driver\""));
    assert!(!html_none.contains("missing-cli"));

    // Definition cards also render Copy card context (in LocalEdit and ReadOnly), omitted in StaticExport
    let html_def = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws: &ws,
        td,
        ws_eval: &ws_eval,
        card_id: "d1",
        mode: AccessMode::LocalEdit,
        drivers: Some(&empty_drivers),
        default_referee_driver: None,
        active_jobs: &active_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    });
    assert!(html_def.contains("Copy card context"));
    assert!(html_def.contains("/t/t1/c/d1/context-prompt"));
    assert!(!html_def.contains("/t/t1/c/d1/referee-prompt"));

    let html_ro_claim = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws: &ws,
        td,
        ws_eval: &ws_eval,
        card_id: "c1",
        mode: AccessMode::ReadOnly,
        drivers: Some(&empty_drivers),
        default_referee_driver: None,
        active_jobs: &active_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    });
    assert!(html_ro_claim.contains("Copy card context"));
    assert!(html_ro_claim.contains("Copy blind referee prompt"));
    assert!(
        !html_ro_claim
            .to_ascii_lowercase()
            .contains("method=\"post\"")
    );

    let html_static =
        views::render_static_card_page(&ws, td, &ws_eval, "c1", PageChrome::static_export(false));
    assert!(!html_static.contains("Copy card context"));
    assert!(!html_static.contains("Copy blind referee prompt"));

    // Actions box with a runnable driver renders the select dropdown with ONLY runnable drivers
    empty_drivers.drivers.insert(
        "local-sh".into(),
        crate::drivers::DriverConfig::Cli {
            cmd: vec!["sh".into()],
            stdin_prompt: true,
            model_family: None,
        },
    );
    let html_some = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws: &ws,
        td,
        ws_eval: &ws_eval,
        card_id: "c1",
        mode: AccessMode::LocalEdit,
        drivers: Some(&empty_drivers),
        default_referee_driver: None,
        active_jobs: &active_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    });
    assert!(html_some.contains("name=\"driver\""));
    assert!(html_some.contains("local-sh (CLI)"));
    assert!(!html_some.contains("missing-cli"));
    assert!(html_some.contains("Copy blind referee prompt"));
    assert!(html_some.contains("Copy card context"));
}
#[tokio::test]
async fn gap_lead_finding_precheck_distinction_and_action_cue_render() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "math-gap", "Math gap claim", CardKind::Claim).unwrap();
    create_card(
        root,
        "t1",
        "precheck-gap",
        "Precheck blocked claim",
        CardKind::Claim,
    )
    .unwrap();

    let ws = Workspace::load(root).unwrap();
    let eval = evaluate_workspace(&ws);
    let h_math = eval.threads["t1"].states["math-gap"].merkle_hash.clone();
    let h_pre = eval.threads["t1"].states["precheck-gap"]
        .merkle_hash
        .clone();

    ws.save_evidence(
        "t1",
        "math-gap",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: h_math,
                reviewer: "driver:claude-code".into(),
                driver: Some("claude-code".into()),
                model: None,
                model_family: None,
                effort: None,
                notes: "Summary line.\nGaps: (1) Descent modulo Delta_L is unproved.\nUnused hypotheses: none.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: std::collections::BTreeMap::new(),
                unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    ws.save_evidence(
        "t1",
        "precheck-gap",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: h_pre,
                reviewer: crate::model::PRECHECK_REVIEWER_ID.into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "Deterministic pre-check blocked referee run before invoking LLM:\n- [HANDWAVE_PHRASE] Proof uses \"by a standard argument\".".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: std::collections::BTreeMap::new(),
                unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Math GAP on Card Studio Modal: shows actual lead finding
    let math_html = app.get_ok("/t/t1/c/math-gap/modal").await;
    assert!(math_html.contains("Referee GAP: (1) Descent modulo Delta_L is unproved."));
    assert!(math_html.contains(r#"data-cm-tab="referee""#));

    // 2. Deterministic pre-check GAP on Card Studio Modal: clearly distinguished from LLM critique
    let pre_html = app.get_ok("/t/t1/c/precheck-gap/modal").await;
    assert!(pre_html.contains("Pre-check: [HANDWAVE_PHRASE]"));

    // 3. Crank Board surfaces both specific findings and unchangedRefBlocked flag
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains("Referee gap: (1) Descent modulo Delta_L is unproved."));
    assert!(board_html.contains("Pre-check blocked: [HANDWAVE_PHRASE]"));
    assert!(board_html.contains(r#""unchangedRefBlocked":true"#));

    // 4. Web human sign-off gap waiver flow:
    //    - checkbox renders on GAP card
    assert!(math_html.contains(r#"name="waive_gap""#));

    //    - empty note with waive_gap=1 is rejected (400)
    let r_empty = app
        .post_form("/t/t1/c/math-gap/verify", "csrf=tok&waive_gap=1&note=")
        .await;
    assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

    //    - valid reason waives the GAP cleanly and preserves the original GAP notes
    let r_waive = app
        .post_form(
            "/t/t1/c/math-gap/verify",
            "csrf=tok&waive_gap=1&note=Routine+descent+step+verified+by+hand",
        )
        .await;
    assert_eq!(r_waive.status(), StatusCode::SEE_OTHER);

    let after_html = app.get_ok("/t/t1/c/math-gap/modal").await;
    assert!(after_html.contains("Verified (human, gap waived)"));
    assert!(after_html.contains("Routine descent step verified by hand"));

    //    - FAIL referee verdict can never be waived via HTTP (400)
    create_card(root, "t1", "fail-card", "Failed claim", CardKind::Claim).unwrap();
    let ws_f = Workspace::load(root).unwrap();
    let h_fail = evaluate_workspace(&ws_f).threads["t1"].states["fail-card"]
        .merkle_hash
        .clone();
    ws_f.save_evidence(
        "t1",
        "fail-card",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Fail,
                claim_hash: h_fail,
                reviewer: "driver:claude-code".into(),
                driver: Some("claude-code".into()),
                model: None,
                model_family: None,
                effort: None,
                notes: "Critical errors: Counterexample at n=2.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: std::collections::BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let r_fail_waive = app
        .post_form(
            "/t/t1/c/fail-card/verify",
            "csrf=tok&waive_gap=1&note=Try+waive+fail",
        )
        .await;
    assert_eq!(r_fail_waive.status(), StatusCode::BAD_REQUEST);
}
#[tokio::test]
async fn wikilinks_render_across_workbench_notes_routes_and_live_preview() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "wiki", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim).unwrap();

    // Put wiki-links in card prose, notes/scratch.md, and routes.toml
    let thm_path = root.join("threads/t1/cards/main-thm.md");
    let orig = fs::read_to_string(&thm_path).unwrap();
    fs::write(
        &thm_path,
        format!(
            "{orig}\n\nFollows from [[base-lem]] and [[missing-lem]] over $\\mathbb{{Z}}_p[[T]]$.\n"
        ),
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/notes/scratch.md"),
        "Check [[base-lem|Base]] before [[main-thm]].\n",
    )
    .unwrap();
    crate::workspace::create_dead_end_card(
        root,
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Direct route dead end",
            approach: "Reduce via [[base-lem]].",
            obstruction: "Obstruction references [[base-lem]].",
            targets: vec!["main-thm".into()],
            explicit_slug: Some("dead-direct-route"),
            ..Default::default()
        },
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Card Studio Modal view
    let card_html = app.get_ok("/t/t1/c/main-thm/modal").await;
    assert!(card_html.contains(r#"class="wikilink wikilink-card" href="/t/t1/c/base-lem""#));
    assert!(card_html.contains(">Base Lemma</a>"));
    assert!(card_html.contains(r#"class="wikilink wikilink-broken""#));
    assert!(card_html.contains("$\\mathbb{Z}_p[[T]]$"));

    // 2. Notes view
    let notes_html = app.get_ok("/t/t1/notes?file=scratch.md").await;
    assert!(notes_html.contains(">Base</a>"));
    assert!(notes_html.contains(">Main Theorem</a>"));

    // 3. Dead-End card view renders wiki-links in Approach & Obstruction
    let dead_html = app.get_ok("/t/t1/c/dead-direct-route/modal").await;
    assert!(dead_html.contains(r#"href="/t/t1/c/base-lem""#));

    // 4. Live HTMX preview endpoint
    let r_prev = app
        .post_form("/t/t1/api/preview-md", "raw_text=See+%5B%5Bbase-lem%5D%5D.")
        .await;
    assert_eq!(r_prev.status(), StatusCode::OK);
    let prev_html = TestApp::body_text(r_prev).await;
    assert!(prev_html.contains(r#"href="/t/t1/c/base-lem""#));
    assert!(prev_html.contains(">Base Lemma</a>"));
}
#[tokio::test]
async fn second_opinion_multi_verdict_and_effort_settings_render() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "so-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Second opinion target", CardKind::Claim).unwrap();
    crate::test_support::write_repo_drivers(
        root,
        "[drivers.sh-a]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n\n[drivers.sh-b]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n",
    );

    let ws = Workspace::load(root).unwrap();
    let h = evaluate_workspace(&ws).threads["t1"].states["c1"]
        .merkle_hash
        .clone();
    let mut ev = EvidenceFile::default();
    let t0 = chrono::Utc::now();
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h.clone(),
        reviewer: "driver:sh-a".into(),
        driver: Some("sh-a".into()),
        model: Some("sonnet".into()),
        model_family: None,
        effort: Some("high".into()),
        notes: "Initial pass clean.".into(),
        recorded_at: t0,
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Gap,
        claim_hash: h,
        reviewer: "driver:sh-b".into(),
        driver: Some("sh-b".into()),
        model: Some("opus".into()),
        model_family: None,
        effort: Some("max".into()),
        notes: "Gaps: Boundary case p=2 omitted.".into(),
        recorded_at: t0 + chrono::Duration::seconds(5),
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws.save_evidence("t1", "c1", &ev).unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    let wb_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(wb_html.contains("Governing: GAP (2 passes)"));
    assert!(wb_html.contains("Pass #1: PASS"));
    assert!(wb_html.contains("Pass #2: GAP"));
    assert!(wb_html.contains("opus · effort=max"));

    let set_html = app.get_ok("/settings?t=t1&section=local&scope=repo").await;
    assert!(set_html.contains("Default blind referee effort"));
    assert!(set_html.contains(r#"name="default_referee_effort""#));
    assert!(set_html.contains(r#"name="default_dev_effort""#));
}
#[tokio::test]
async fn actionable_badges_signoff_filter_and_separated_source_caveats_render() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "flag-ui", "t1", VerificationMode::Hybrid).unwrap();

    // Register two library sources: one LocalPdf (with draft excerpt) and one AbstractOnly (caveat).
    fs::write(
        root.join("library/index.toml"),
        r#"[sources.p-pdf]
citation = "Paper A"
provenance = "local_pdf"

[sources.p-abs]
citation = "Paper B (abstract only)"
provenance = "abstract_only"
"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("library/excerpts/p-pdf")).unwrap();
    fs::write(
        root.join("library/excerpts/p-pdf/lem1.md"),
        "+++\ntitle = \"Lemma 1\"\npages = \"2\"\nstatus = \"draft\"\n+++\n\nStatement.\n",
    )
    .unwrap();

    // Root card cites BOTH the draft excerpt (HumanSignoff) and abstract_only source (Caveat).
    fs::write(
        root.join("threads/t1/cards/root-lem.md"),
        "+++\ntitle = \"Root Lemma\"\nsources = [\"p-pdf#lem1\", \"p-abs\"]\n+++\n\n## Statement\n$1=1$.\n\n## Proof\nTrivial.\n",
    )
    .unwrap();
    // Downstream card inherits both; should NOT appear in direct-root Sign-off sidebar filter.
    fs::write(
        root.join("threads/t1/cards/down-lem.md"),
        "+++\ntitle = \"Downstream Lemma\"\ndeps = [\"root-lem\"]\n+++\n\n## Statement\n$2=2$.\n\n## Proof\nBy root.\n",
    )
    .unwrap();

    // Pass blind referee on both so both render as locally-passing SRC? cards.
    let ws = Workspace::load(root).unwrap();
    let ev = crate::merkle::evaluate_workspace(&ws);
    for cid in ["root-lem", "down-lem"] {
        let h = ev.card("t1", cid).unwrap().merkle_hash.clone();
        ws.save_evidence(
            "t1",
            cid,
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h,
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: chrono::Utc::now(),
                    check_file_hashes: std::collections::BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    }

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Card Studio Modal on root-lem shows blockers without "Tainted:"
    let wb_html = app.get_ok("/t/t1/c/root-lem/modal").await;
    assert!(!wb_html.contains("Tainted:"));
    assert!(wb_html.contains("SRC?"));
    assert!(wb_html.contains("Blockers ("));

    // 2. Board uses SRC? badge and updated legend, never TAINT
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains("SRC?"));
    assert!(board_html.contains("Stale / Caveat / Adopt / Source"));
    assert!(!board_html.contains("Stale / Tainted"));

    // 3. Stats page renders Flagged instead of Tainted
    let stats_html = app.get_ok("/stats").await;
    assert!(stats_html.contains("2 flagged"));
    assert!(!stats_html.contains("2 tainted"));
}
#[tokio::test]
async fn workbench_audit_shows_attempt_count_family_independence_and_swarm_so_controls() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nDirect multiplication by positive $n$.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let h_cur = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    let t0 = chrono::Utc::now();

    // 1. Old-hash OpenAI GAP + current-hash Anthropic PASS -> MUST report `single-family (anthropic)`,
    // NEVER falsely claiming `cross-family` across hashes!
    let mut ev = EvidenceFile::default();
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Gap,
        claim_hash: "old-hash-1".into(),
        reviewer: "driver:codex-cli".into(),
        driver: Some("codex-cli".into()),
        model: Some("o3".into()),
        model_family: Some("openai".into()),
        effort: Some("high".into()),
        notes: "Gaps: old gap.".into(),
        recorded_at: t0,
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h_cur.clone(),
        reviewer: "driver:claude-code".into(),
        driver: Some("claude-code".into()),
        model: Some("claude-opus-4-6".into()),
        model_family: Some("anthropic".into()),
        effort: Some("high".into()),
        notes: "Clean.".into(),
        recorded_at: t0 + chrono::Duration::seconds(10),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    let html1 = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html1.contains("2 blind audits (1 prior GAP/FAIL)"));
    assert!(html1.contains("single-family (anthropic)"));
    assert!(!html1.contains("cross-family"));

    // 2. Add current-hash OpenAI PASS -> now renders `cross-family (anthropic, openai)`!
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h_cur.clone(),
        reviewer: "driver:codex-cli".into(),
        driver: Some("codex-cli".into()),
        model: Some("o3".into()),
        model_family: Some("openai".into()),
        effort: Some("high".into()),
        notes: "Confirmed.".into(),
        recorded_at: t0 + chrono::Duration::seconds(20),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let html2 = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html2.contains("3 blind audits (1 prior GAP/FAIL)"));
    assert!(html2.contains("cross-family (anthropic, openai)"));

    // 3. Two unknown custom drivers on current hash MUST render `family unknown`, NEVER `cross-family`!
    let mut ev_unk = EvidenceFile::default();
    ev_unk.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h_cur.clone(),
        reviewer: "driver:custom-a".into(),
        driver: Some("custom-a".into()),
        model: None,
        model_family: None,
        effort: None,
        notes: "Ok A.".into(),
        recorded_at: t0,
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ev_unk.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h_cur,
        reviewer: "driver:custom-b".into(),
        driver: Some("custom-b".into()),
        model: None,
        model_family: None,
        effort: None,
        notes: "Ok B.".into(),
        recorded_at: t0 + chrono::Duration::seconds(5),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws0.save_evidence("t1", "c1", &ev_unk).unwrap();
    let html3 = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html3.contains("family unknown"));
    assert!(!html3.contains("cross-family"));

    // 4. Swarm modal includes hidden-by-default second-opinion controls when frontier is non-empty
    //    (write a local runnable `sh` driver so the test does not depend on ambient CLIs in CI/Nix sandboxes).
    crate::test_support::write_repo_drivers(
        root,
        "[drivers.stub]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n",
    );
    fs::write(
        root.join("threads/t1/cards/c2.md"),
        "+++\ntitle = \"Open Frontier Claim\"\n+++\n\n## Statement\n\nFor all $k \\ge 1$, $k + 1 > k$.\n\n## Proof\n\nDraft proof pending referee.\n",
    )
    .unwrap();
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains(r#"id="cb-swarm-so""#));
    assert!(board_html.contains(r#"id="cb-swarm-so-extra""#));
}
#[tokio::test]
async fn verify_blocks_empty_note_on_abstain_and_surfaces_abstain_across_views() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Abstained Claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $P(n)$ holds.\n\n## Proof\n\nVerified by external table.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let h = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    let mut ev = EvidenceFile::default();
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Abstain,
        claim_hash: h,
        reviewer: "driver:claude-code".into(),
        driver: Some("claude-code".into()),
        model: None,
        model_family: Some("anthropic".into()),
        effort: None,
        notes: "Abstain reason: External table not inlined.".into(),
        recorded_at: chrono::Utc::now(),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Card Studio Modal renders Referee ABSTAIN blocker, preview drawer shows ABSTAIN.
    let wb_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(wb_html.contains("Referee ABSTAIN:"));
    assert!(wb_html.contains("External table not inlined."));

    let drawer_html = app.get_ok("/t/t1/c/c1/preview-drawer").await;
    assert!(drawer_html.contains("Referee ABSTAIN: External table not inlined."));
    assert!(!drawer_html.contains("Clean on current revision."));

    // 2. POST /verify with empty note on ABSTAIN MUST fail with 400!
    let r_empty = app
        .post_form(
            "/t/t1/c/c1/verify",
            &format!("csrf={}&note=", app.state.csrf_token),
        )
        .await;
    assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

    // 3. POST /verify with waive_gap=1 on ABSTAIN MUST fail with 400!
    let r_waive = app
        .post_form(
            "/t/t1/c/c1/verify",
            &format!("csrf={}&waive_gap=1&note=checked", app.state.csrf_token),
        )
        .await;
    assert_eq!(r_waive.status(), StatusCode::BAD_REQUEST);

    // 4. POST /verify with non-empty note succeeds and records override warning.
    let r_ok = app
        .post_form(
            "/t/t1/c/c1/verify",
            &format!("csrf={}&note=Checked+table+by+hand", app.state.csrf_token),
        )
        .await;
    assert_eq!(r_ok.status(), StatusCode::SEE_OTHER);
    let saved = Workspace::load(root).unwrap().load_evidence("t1", "c1");
    let hs = saved.human_signoff.as_ref().unwrap();
    assert!(
        hs.had_override_warnings
            .contains(&"referee abstained on current hash".to_string())
    );

    // 5. Workbench Audit tab surfaces subtle `unanchored quote` indicator when a pass lacked verified quotes.
    let mut ev_unanch = saved;
    if let Some(ref mut r) = ev_unanch.referee {
        r.verdict = RefereeVerdict::Gap;
        r.unanchored_quote = true;
    }
    ev_unanch.referee_passes.clear();
    Workspace::load(root)
        .unwrap()
        .save_evidence("t1", "c1", &ev_unanch)
        .unwrap();
    let unanch_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(unanch_html.contains("unanchored quote"));
}
#[tokio::test]
async fn card_set_kind_and_audited_excerpt_web_and_export() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Substantive Claim", CardKind::Claim).unwrap();

    // Give c1 a substantive proof + a prior referee record, then lock it.
    let card_path = root.join("threads/t1/cards/c1.md");
    std::fs::write(
        &card_path,
        "+++\nid = \"c1\"\ntitle = \"Substantive Claim\"\nkind = \"claim\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nBy elementary Peano arithmetic.\n\n## Notes\n\nKeep me.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let mut ev_rec = EvidenceFile::default();
    ev_rec.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Fail,
        claim_hash: "deadbeef".into(),
        reviewer: "driver:stub".into(),
        driver: Some("stub".into()),
        model: None,
        model_family: None,
        effort: None,
        notes: "old gap".into(),
        recorded_at: chrono::Utc::now(),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    });
    ws0.save_evidence("t1", "c1", &ev_rec).unwrap();
    crate::workspace_ops::lock_card_statement(&ws0, "t1", "c1", false).unwrap();

    let app = TestApp::local_edit_with_csrf(root, "csrf-kind");

    // 1. Locked card refuses kind change and redirects with ?err=...
    let r_locked = app
        .post_form("/t/t1/c/c1/kind", "csrf=csrf-kind&kind=definition")
        .await;
    assert_eq!(r_locked.status(), StatusCode::SEE_OTHER);
    let loc_locked = r_locked
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        loc_locked.contains("?err="),
        "expected ?err= redirect for locked card, got {loc_locked}"
    );
    assert!(
        loc_locked.contains("has%20a%20locked%20statement"),
        "expected locked error in redirect query, got {loc_locked}"
    );
    // Async JSON request for locked card returns 400 with structured error message
    let r_locked_json = app
        .post_form_json("/t/t1/c/c1/kind", "csrf=csrf-kind&kind=definition")
        .await;
    assert_eq!(r_locked_json.status(), StatusCode::BAD_REQUEST);
    let locked_body = TestApp::body_text(r_locked_json).await;
    assert!(locked_body.contains("has a locked statement"));

    // 2. Unlock, then try downgrade without force -> refuses because substantive proof exists
    let ws1 = Workspace::load(root).unwrap();
    crate::workspace_ops::lock_card_statement(&ws1, "t1", "c1", true).unwrap();
    let r_noforce = app
        .post_form("/t/t1/c/c1/kind", "csrf=csrf-kind&kind=definition")
        .await;
    assert_eq!(r_noforce.status(), StatusCode::SEE_OTHER);
    let loc_nf = r_noforce
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        loc_nf.contains("?err="),
        "expected ?err= without force, got {loc_nf}"
    );

    // 3. Downgrade with force=1 succeeds, preserves proof body, clears stale-referee badge,
    //    and moves prior referee record inside collapsed details.
    let r_force = app
        .post_form("/t/t1/c/c1/kind", "csrf=csrf-kind&kind=definition&force=1")
        .await;
    assert_eq!(r_force.status(), StatusCode::SEE_OTHER);
    let loc_ok = r_force
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        loc_ok.contains("?msg="),
        "expected ?msg= on force downgrade, got {loc_ok}"
    );
    let after_raw = std::fs::read_to_string(&card_path).unwrap();
    assert!(after_raw.contains("kind = \"definition\""));
    assert!(after_raw.contains("## Definition"));
    assert!(after_raw.contains("By elementary Peano arithmetic."));

    let def_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(
        !def_html.contains("dot-red"),
        "downgraded Definition must not show stale referee red dot"
    );
    assert!(
        !def_html.contains("dot-amber"),
        "downgraded Definition must not show stale referee amber dot"
    );
    assert!(def_html.contains("DEF"));

    // 4. Ingest-to-Audit bridge: create source + excerpt + card via create_card_from_excerpt,
    //    verify Workbench Premises link, Library "Audited by" row, exclusion from + Link picker,
    //    and clean static export (both valid and dangling audited_excerpt).
    let pdf = root.join("sample-book.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let (sid, _) = crate::library::add_local_pdf(root, &pdf, Some("Sample Book"), None, false)
        .await
        .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt_with_body(
        root,
        &sid,
        "Theorem 1",
        Some("p. 4"),
        Some(4),
        ExcerptStatus::Draft,
        Some("Every compact metric space is complete."),
    )
    .unwrap();
    let ex_ref = format!("{sid}#{ex_slug}");
    let created = crate::workspace_ops::create_card_from_excerpt(
        root,
        "t1",
        &ex_ref,
        crate::workspace_ops::FromExcerptOptions {
            explicit_slug: Some("audit-thm-1"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(created.slug, "audit-thm-1");

    // Card Studio Modal shows Audits excerpt link
    let audit_html = app.get_ok("/t/t1/c/audit-thm-1/modal").await;
    assert!(audit_html.contains("Audits excerpt"));
    assert!(audit_html.contains(&format!(r#"href="/library/{sid}/e/{ex_slug}?t=t1""#)));

    // Library excerpt view renders Audited by (1)
    let lib_html = app.get_ok(&format!("/library/{sid}/e/{ex_slug}")).await;
    assert!(lib_html.contains("Audited by (1)"));
    assert!(lib_html.contains("/t/t1/c/audit-thm-1"));

    // Add a card with a dangling audited_excerpt -> must render plain code (no broken <a>) so
    // static export succeeds with both valid and dangling audited_excerpt cards together.
    create_card(root, "t1", "dangling-ae", "Dangling Audit", CardKind::Claim).unwrap();
    let dangling_path = root.join("threads/t1/cards/dangling-ae.md");
    std::fs::write(
        &dangling_path,
        "+++\nid = \"dangling-ae\"\ntitle = \"Dangling Audit\"\nkind = \"claim\"\naudited_excerpt = \"ghost#missing\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let out = tempdir().unwrap();
    let rep = crate::export::export_static_site(root, out.path(), false).unwrap();
    assert!(rep.pages > 0);
    crate::export::assert_static_export_valid(out.path());
}
#[tokio::test]
async fn fidelity_prompt_readonly_guards_workbench_ui_and_static_export() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "fid-web", "t1", VerificationMode::Hybrid).unwrap();
    let pdf = root.join("p.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let (sid, _) = crate::library::add_local_pdf(root, &pdf, Some("Paper"), None, false)
        .await
        .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt_with_body(
        root,
        &sid,
        "Lemma 1",
        Some("2"),
        Some(2),
        ExcerptStatus::Verified,
        Some("For all $x \\in X$, $f(x) \\ge 0$."),
    )
    .unwrap();
    let ex_ref = format!("{sid}#{ex_slug}");
    crate::workspace_ops::create_card_from_excerpt(
        root,
        "t1",
        &ex_ref,
        crate::workspace_ops::FromExcerptOptions {
            explicit_slug: Some("c1"),
            ..Default::default()
        },
    )
    .unwrap();

    // Persist a FidelityCheck entry so Workbench renders its persisted summary across reloads
    let ws0 = Workspace::load(root).unwrap();
    let st0 = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .statement_hash
        .clone();
    let mut ev0 = EvidenceFile::default();
    ev0.append_statement_history(StatementHistoryEntry {
        from_statement_hash: Some(st0.clone()),
        to_statement_hash: st0.clone(),
        recorded_at: chrono::Utc::now(),
        action: StatementAction::FidelityCheck,
        reason: Some("[against excerpt via stub] Exact match.".into()),
        fidelity: Some("equivalent".into()),
        git_sha: None,
    });
    ws0.save_evidence("t1", "c1", &ev0).unwrap();

    let ro_app = TestApp::read_only(root);

    // 1. ReadOnly allows ?mode=excerpt fidelity-prompt, but rejects arbitrary git refs!
    let body_ex = ro_app
        .get_ok("/t/t1/c/c1/fidelity-prompt?mode=excerpt")
        .await;
    assert!(body_ex.contains("Statement Fidelity Audit"));
    assert!(body_ex.contains("[BEFORE:1]"));

    assert_eq!(
        ro_app
            .get_status("/t/t1/c/c1/fidelity-prompt?mode=git&against=swarm/secret")
            .await,
        StatusCode::BAD_REQUEST
    );

    // 2. ReadOnly Card Studio Modal shows Statement fidelity check & Last check, with zero POST forms
    let ro_wb = ro_app.get_ok("/t/t1/c/c1/modal").await;
    assert!(ro_wb.contains("Statement fidelity check"));
    assert!(ro_wb.contains("Copy blind fidelity prompt"));
    assert!(ro_wb.contains("Exact match."));
    assert!(ro_wb.contains(r#"data-has-auto="1""#));
    assert!(!ro_wb.to_ascii_lowercase().contains("method=\"post\""));

    // 2b. Plain card with no git history and no audited_excerpt disables fidelity controls and returns web-friendly error
    crate::workspace::create_card(root, "t1", "c2", "Plain claim", CardKind::Claim).unwrap();
    let live_app = TestApp::local_edit_with_csrf(root, "tok-fid");
    let live_c2 = live_app.get_ok("/t/t1/c/c2/modal").await;
    assert!(live_c2.contains("Auto (no baseline yet)"));
    assert!(live_c2.contains(r#"data-has-auto="0""#));
    assert!(
        live_c2.contains(r#"id="cm-fid-copy""#)
            && live_c2.contains("disabled>Copy blind fidelity prompt")
    );

    let r_nobase = live_app.get("/t/t1/c/c2/fidelity-prompt").await;
    assert_eq!(r_nobase.status(), StatusCode::BAD_REQUEST);
    let nobase_msg = TestApp::body_text(r_nobase).await;
    assert!(nobase_msg.contains("Specific git ref"));
    assert!(!nobase_msg.contains("--against"));

    // 3. StaticExport omits /fidelity-prompt and passes static export link check cleanly
    let out_dir = tempdir().unwrap();
    let stats = crate::export::export_static_site(root, out_dir.path(), false).unwrap();
    assert!(stats.pages > 0);
    crate::export::assert_static_export_valid(out_dir.path());
    let exported_card =
        std::fs::read_to_string(out_dir.path().join("t/t1/c/c1/index.html")).unwrap();
    assert!(!exported_card.contains("/fidelity-prompt"));
    assert!(exported_card.contains("Statement fidelity:"));
}
#[tokio::test]
async fn workbench_check_failure_memory_empty_output_readonly_export_and_dead_end_capture() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    init_workspace(root, "wb-cx", "t1", VerificationMode::Hybrid).unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    std::fs::write(root.join("threads/t1/checks/cx.sh"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Main Claim\"\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $P(n)$.\n\n## Proof\n\nDraft.\n",
    )
    .unwrap();

    // 1. Clean card (unrun, zero failure history): zero history drawer.
    let app = TestApp::local_edit_with_csrf(root, "cx-csrf-token");
    let html_clean = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(!html_clean.contains("cm-check-failure-history"));

    // 2. Failing check with EMPTY stdout/stderr still renders Output <details>.
    let ws1 = Workspace::load(root).unwrap();
    let r_empty = crate::runners::run_bound_check(&ws1, "t1", "c1", "cx")
        .await
        .unwrap();
    assert!(!r_empty.passed);
    let html_fail = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(
        html_fail.contains("(no stdout/stderr captured)"),
        "empty failing check must still render Output details"
    );
    // Active failing check must NOT be duplicated inside Prior check failures!
    assert!(
        !html_fail.contains("cm-check-failure-history"),
        "currently displayed failing check must not duplicate in Prior check failures"
    );

    // 3. Record a second failure containing triple backticks, then pass the check:
    // Prior check failures (2) renders collapsed.
    std::fs::write(
        root.join("threads/t1/checks/cx.sh"),
        "#!/bin/sh\nprintf '```\\n## Notes\\ncx $n=4$\\n```\\n' >&2\nexit 1\n",
    )
    .unwrap();
    let ws2 = Workspace::load(root).unwrap();
    let _ = crate::runners::run_bound_check(&ws2, "t1", "c1", "cx")
        .await
        .unwrap();
    std::fs::write(
        root.join("threads/t1/checks/cx.sh"),
        "#!/bin/sh\necho 'all ok'\nexit 0\n",
    )
    .unwrap();
    let ws3 = Workspace::load(root).unwrap();
    let r_pass = crate::runners::run_bound_check(&ws3, "t1", "c1", "cx")
        .await
        .unwrap();
    assert!(r_pass.passed);

    let html_pass = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html_pass.contains("id=\"cm-check-failure-history\""));
    assert!(html_pass.contains("Prior check failures (2)"));
    assert!(html_pass.contains("cx $n=4$"));

    // 4. Read-only mode and StaticExport show Prior check failures with ZERO POST forms!
    let ro_app = TestApp::read_only(root);
    let html_ro = ro_app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html_ro.contains("Prior check failures (2)"));
    assert!(!html_ro.contains("<form"));

    let export_dir = tmp.path().join("site");
    crate::export::export_static_site(root, &export_dir, false).unwrap();
    let exp_html = std::fs::read_to_string(export_dir.join("t/t1/c/c1/index.html")).unwrap();
    assert!(exp_html.contains("Prior check failures (2)"));
    assert!(!exp_html.contains("<form"));

    // 5. Creating a DEAD card with a dynamically fenced obstruction containing triple backticks + CRLF
    // produces clean section splitting and 0 KaTeX errors.
    let fenced_obs = format!(
        "Check `cx` failed (exit 1).\r\n\r\n{}",
        crate::model::fence_markdown_block("text", "```\r\n## Notes\r\ncx $unclosed_math\r\n```")
    );
    let (dead_slug, _) = crate::workspace::create_dead_end_card(
        root,
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Counterexample from cx",
            approach: "Tested",
            obstruction: &fenced_obs,
            revisit_when: None,
            deps: vec![],
            targets: vec!["c1".into()],
            explicit_slug: None,
            notes: None,
        },
    )
    .unwrap();
    assert_eq!(dead_slug, "counterexample-from-cx");

    let ws_after = Workspace::load(root).unwrap();
    let dead_doc = ws_after.card("t1", "counterexample-from-cx").unwrap();
    assert_eq!(dead_doc.frontmatter.kind, CardKind::DeadEnd);
    assert_eq!(dead_doc.frontmatter.targets, vec!["c1".to_string()]);
    assert!(dead_doc.proof_section.contains("````text"));
    assert!(
        !dead_doc.proof_section.contains('\r'),
        "CRLF must be normalized on disk"
    );
    assert!(
        dead_doc.proof_section.contains("## Notes") && dead_doc.raw_text.ends_with("## Notes\n\n"),
        "embedded `## Notes` inside fenced obstruction must stay inside fenced Obstruction, not hijack trailing Notes"
    );
    let lint_issues = crate::katex_lint::lint_katex_markdown(&dead_doc.proof_section);
    assert!(
        lint_issues.is_empty(),
        "fenced obstruction with unclosed `$` must not trigger KaTeX lint errors: {lint_issues:?}"
    );
}
#[tokio::test]
async fn signed_by_attribution_renders_in_details_panels_only_and_handles_unset_gracefully() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    init_workspace(root, "attr-test", "t1", VerificationMode::Informal).unwrap();

    // Configure repo-local git user.name so attribution is deterministic inside pure Nix sandboxes.
    crate::test_support::init_git_repo(root);
    crate::test_support::git_ok(root, &["config", "user.name", "Ada Lovelace"]);
    crate::test_support::git_ok(root, &["config", "user.email", "ada@example.com"]);

    // Register a paper source + excerpt and verify it as Ada.
    let pdf_src = tmp.path().join("paper.pdf");
    std::fs::write(&pdf_src, b"%PDF-1.4\n%%EOF\n").unwrap();
    let (sid, _) = crate::library::add_local_pdf(
        root,
        &pdf_src,
        Some("lovelace-1843"),
        Some("Lovelace (1843)"),
        false,
    )
    .await
    .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt(
        root,
        &sid,
        "Note G Theorem",
        Some("p. 700"),
        Some(700),
        ExcerptStatus::Draft,
    )
    .unwrap();
    crate::library::set_excerpt_status(root, &sid, &ex_slug, ExcerptStatus::Verified).unwrap();

    // Automatic OpenedTexExact receipt must NEVER stamp signed_by!
    let auto_rec = crate::library::write_excerpt_verify_receipt(
        root,
        &sid,
        "auto-ex",
        "Auto theorem.",
        ExcerptVerifyMethod::OpenedTexExact,
        Some("Ada Lovelace".into()),
    )
    .unwrap();
    assert_eq!(auto_rec.signed_by, None);
    crate::library::remove_excerpt_verify_receipt(root, &sid, "auto-ex");

    // Create a claim citing the verified excerpt and sign it off via Workbench POST /verify.
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        format!(
            "+++\ntitle = \"Bernoulli Claim\"\nsources = [\"{sid}#{ex_slug}\"]\n+++\n\n## Statement\n\n$B_n$ is rational.\n\n## Proof\n\nFollows from Note G.\n"
        ),
    )
    .unwrap();

    let csrf = "attr-csrf";
    let app = TestApp::local_edit_with_csrf(root, csrf);

    let verify_resp = app
        .post_form(
            "/t/t1/c/c1/verify",
            &format!("csrf={csrf}&note=Checked+line+by+line"),
        )
        .await;
    assert_eq!(verify_resp.status(), StatusCode::SEE_OTHER);

    // Check persisted receipts.
    let ws = Workspace::load(root).unwrap();
    let ev = ws.load_evidence("t1", "c1");
    assert_eq!(
        ev.human_signoff.as_ref().unwrap().signed_by.as_deref(),
        Some("Ada Lovelace")
    );
    let ex_rec = &ws.library.excerpt_receipts[&sid][&ex_slug];
    assert_eq!(ex_rec.signed_by.as_deref(), Some("Ada Lovelace"));

    // 1. Card Studio Modal shows `by Ada Lovelace`.
    let wb_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(wb_html.contains("by Ada Lovelace"));

    // 2. Board preview drawers show `by Ada Lovelace`, while Board page proper does NOT clutter card tiles!
    let card_drawer = app.get_ok("/t/t1/c/c1/preview-drawer").await;
    assert!(card_drawer.contains("Human sign-off:"));
    assert!(card_drawer.contains("by Ada Lovelace"));
    let ex_drawer = app
        .get_ok(&format!("/library/{sid}/e/{ex_slug}/preview-drawer"))
        .await;
    assert!(ex_drawer.contains("Verified (human) by Ada Lovelace"));
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(
        !board_html.contains("Ada Lovelace"),
        "Board proper must not display signed_by on card tiles"
    );

    // 3. Library excerpt header shows `by Ada Lovelace`.
    let lib_html = app.get_ok(&format!("/library/{sid}/e/{ex_slug}")).await;
    assert!(lib_html.contains("by Ada Lovelace"));

    // 4. Audit dossier includes `verified (human: Ada Lovelace)`.
    let eval = evaluate_workspace(&ws);
    let report = crate::audit::build_audit_report(
        &ws,
        &eval,
        &crate::drivers::DriversFile::default(),
        Some("t1"),
    )
    .unwrap();
    let md = crate::audit::render_audit_markdown(&report);
    assert!(md.contains("verified (human: Ada Lovelace)"));

    // 5. Clearing signed_by (simulating unset git user.name) renders cleanly without dangling `by `.
    let mut ev_anon = ev.clone();
    ev_anon.human_signoff.as_mut().unwrap().signed_by = None;
    ws.save_evidence("t1", "c1", &ev_anon).unwrap();
    let wb_anon = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(!wb_anon.contains("Ada Lovelace"));
    let signoff_start = wb_anon
        .find("Signed for revision")
        .expect("sign-off line must still render when signed_by is unset");
    let signoff_tail = &wb_anon[signoff_start..];
    let signoff_line = &signoff_tail[..signoff_tail.find("</div>").unwrap_or(signoff_tail.len())];
    let signoff_prefix = signoff_line
        .split("(Checked line by line)")
        .next()
        .unwrap_or(signoff_line);
    assert!(
        !signoff_prefix.contains(" by "),
        "sign-off attribution must not contain a dangling `by ` when signed_by is unset: {signoff_prefix}"
    );
}
#[tokio::test]
async fn workbench_lean_pane_readonly_export_and_changed_import_display() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    init_workspace(root, "wb-lean", "t1", VerificationMode::Formal).unwrap();
    let tdir = root.join("threads/t1");
    std::fs::write(
        tdir.join("lakefile.toml"),
        "name = \"demo\"\nsrcDir = \"formal\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(tdir.join("formal/Demo")).unwrap();
    std::fs::write(
        tdir.join("formal/Demo/Defs.lean"),
        "namespace Demo\ndef GapDef (n : Nat) : Nat := n + 1\nend Demo\n",
    )
    .unwrap();
    std::fs::write(
        tdir.join("formal/Demo/Thm.lean"),
        "import Demo.Defs\nnamespace Demo\ntheorem main_thm : GapDef 1 = 2 := by exact rfl -- uses $ op: id $ 1\nend Demo\n",
    )
    .unwrap();

    // Non-Lean card, Definition card with lean_file/lean_decls, and Claim with FormalProof check.
    std::fs::write(
        tdir.join("cards/plain.md"),
        "+++\ntitle = \"Plain Claim\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nInformal.\n",
    )
    .unwrap();
    std::fs::write(
        tdir.join("cards/def1.md"),
        "+++\ntitle = \"Gap Definition\"\nkind = \"definition\"\n+++\n\n## Definition\n\nGap.\n",
    )
    .unwrap();
    // Wire lean_file + lean_decls via update_claim_link (verifies path validation + decl validation!)
    crate::workspace::update_claim_link(
        root,
        "t1",
        "def1",
        crate::workspace::CardLinkField::LeanFile,
        "formal/Demo/Defs.lean",
        true,
    )
    .unwrap();
    crate::workspace::update_claim_link(
        root,
        "t1",
        "def1",
        crate::workspace::CardLinkField::LeanDecls,
        "Demo.GapDef",
        true,
    )
    .unwrap();
    assert!(
        crate::workspace::update_claim_link(
            root,
            "t1",
            "def1",
            crate::workspace::CardLinkField::LeanFile,
            "../escape.lean",
            true
        )
        .is_err()
    );

    std::fs::write(
        tdir.join("cards/c1.md"),
        "+++\ntitle = \"Formal Claim\"\ndeps = [\"def1\"]\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Demo/Thm.lean\"\ntarget = \"Demo.main_thm\"\nmodule = \"Demo.Thm\"\n+++\n\n## Statement\n\n$\\text{GapDef}(1) = 2$.\n\n## Proof\n\nSee Lean.\n",
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "lean-csrf");
    // 1. Non-Lean card has zero Lean companion tab.
    let plain_html = app.get_ok("/t/t1/c/plain/modal").await;
    assert!(!plain_html.contains("data-cm-tab=\"lean\""));
    assert!(!plain_html.contains("data-cm-panel=\"lean\""));

    // 2. Formal Claim renders read-only Lean companion tab, highlights target decl, and links dep `def1`.
    let c1_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(c1_html.contains("data-cm-tab=\"lean\""));
    assert!(c1_html.contains("data-cm-panel=\"lean\""));
    assert!(c1_html.contains("class=\"cm-lean-hl\""));
    assert!(c1_html.contains("href=\"/t/t1/c/def1\""));

    // 3. Definition card with lean_file also renders the Lean companion tab.
    let def_html = app.get_ok("/t/t1/c/def1/modal").await;
    assert!(def_html.contains("data-cm-tab=\"lean\""));
    assert!(def_html.contains("class=\"cm-lean-hl\""));

    // 4. Stale receipt after modifying imported Defs.lean surfaces Changed Lean import(s) in Audit panel.
    let ws0 = Workspace::load(root).unwrap();
    let eval0 = evaluate_workspace(&ws0);
    let st0 = eval0.card("t1", "c1").unwrap();
    let spec = &ws0.card("t1", "c1").unwrap().frontmatter.checks[0];
    let (h0, imps0) = crate::lean::compute_check_file_hash_and_imports(root, &tdir, spec).unwrap();
    let mut ev = EvidenceFile::default();
    ev.checks.insert(
        "lean1".into(),
        CheckReceipt {
            check_id: "lean1".into(),
            kind: CheckKind::FormalProof,
            claim_hash: st0.merkle_hash.clone(),
            file_hash: h0,
            passed: true,
            exit_code: 0,
            duration_ms: 10,
            ran_at: chrono::Utc::now(),
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            lean_axioms: Some(vec![]),
            lean_signature: Some("@Demo.main_thm : True".into()),
            lean_import_hashes: imps0,
            spec_hash: None,
            failure_kind: None,
        },
    );
    ws0.save_evidence("t1", "c1", &ev).unwrap();
    std::fs::write(
        tdir.join("formal/Demo/Defs.lean"),
        "namespace Demo\ndef GapDef (n : Nat) : Nat := n + 2\nend Demo\n",
    )
    .unwrap();
    let stale_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(
        stale_html.contains("Changed Lean import(s):")
            && stale_html.contains("threads/t1/formal/Demo/Defs.lean"),
        "expected changed import note in Audit panel"
    );

    // 5. ReadOnly mode and StaticExport BOTH render Lean companion tab with zero <form> tags and valid rewritten links!
    let ro_html = TestApp::read_only(root).get_ok("/t/t1/c/c1/modal").await;
    assert!(ro_html.contains("data-cm-tab=\"lean\""));
    assert!(ro_html.contains("data-cm-panel=\"lean\""));
    assert!(!ro_html.contains("<form"));

    let export_dir = tmp.path().join("site");
    crate::export::export_static_site(root, &export_dir, false).unwrap();
    let exp_html = std::fs::read_to_string(export_dir.join("t/t1/c/c1/index.html")).unwrap();
    assert!(exp_html.contains("data-cm-tab=\"lean\""));
    assert!(exp_html.contains("data-cm-panel=\"lean\""));
    assert!(!exp_html.contains("<form"));
    assert!(exp_html.contains("href=\"../../../../t/t1/c/def1/index.html\""));
    assert!(export_dir.join("t/t1/c/def1/index.html").is_file());
}
#[tokio::test]
async fn run_check_does_not_hold_evidence_lock_across_subprocess() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ev-lock", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Slow Check Claim", CardKind::Claim).unwrap();

    let flag_dir = tempdir().unwrap();
    let flag_root = flag_dir
        .path()
        .canonicalize()
        .unwrap_or_else(|_| flag_dir.path().to_path_buf());
    let started_flag = flag_root.join("check_started");
    let release_flag = flag_root.join("check_release");
    let script_path = root.join("threads/t1/checks/slow.sh");
    crate::test_support::write_exec_script(
        &script_path,
        &format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\necho ok\n",
            started_flag.display(),
            release_flag.display()
        ),
    );
    // Grant read/write access to the external flag directory so the check stays sandboxed
    // while signaling the test harness.
    crate::settings::save_local_settings(
        root,
        crate::settings::SettingsScope::Repo,
        &crate::settings::LocalSettingsFile {
            sandbox: Some(crate::sandbox::SandboxConfigFile {
                extra_rw_paths: Some(vec![flag_root.to_string_lossy().to_string()]),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();

    let card_path = root.join("threads/t1/cards/c1.md");
    let raw = fs::read_to_string(&card_path).unwrap();
    let (mut fm, body) = crate::workspace::split_frontmatter(&raw).unwrap();
    fm.checks.push(crate::model::CheckSpec {
        id: "slow".into(),
        kind: crate::model::CheckKind::Sanity,
        runner: Some("sh".into()),
        path: "checks/slow.sh".into(),
        description: String::new(),
        target: None,
        module: None,
        fresh_checker: false,
    });
    fs::write(
        &card_path,
        format!("+++\n{}+++\n{body}", toml::to_string_pretty(&fm).unwrap()),
    )
    .unwrap();

    let mut proj_cfg: crate::model::ProjectConfig =
        toml::from_str(&fs::read_to_string(root.join("project.toml")).unwrap()).unwrap();
    proj_cfg.runners.insert("sh".into(), vec!["sh".into()]);
    crate::settings::save_project_config(root, &proj_cfg).unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");
    let resp = app
        .post_form("/t/t1/c/c1/run-check", "csrf=tok&check_id=slow")
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // Wait until the check subprocess is actively running.
    assert!(
        wait_for_file(&started_flag, std::time::Duration::from_secs(5)).await,
        "slow check subprocess did not start"
    );

    // While the check subprocess is executing, `evidence_lock` MUST remain free!
    assert!(
        app.state.evidence_lock.try_lock().is_ok(),
        "evidence_lock must not be held across bound check subprocess execution"
    );

    // Release the subprocess and confirm the check receipt persists cleanly.
    fs::write(&release_flag, "go").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if Workspace::load(root)
            .ok()
            .and_then(|w| w.load_evidence_strict("t1", "c1").ok().flatten())
            .is_some_and(|ev| ev.checks.contains_key("slow"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let ev = Workspace::load(root)
        .unwrap()
        .load_evidence_strict("t1", "c1")
        .unwrap()
        .unwrap();
    assert!(ev.checks["slow"].passed);
}
#[tokio::test]
async fn verify_enforces_override_notes_on_gap_modified_checks_formal_and_blocks_fail() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    crate::workspace::init_workspace(root, "verify-guards", "t1", VerificationMode::Formal)
        .unwrap();
    std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    std::fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Guard Claim\"\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, $n(n-1) \\ge 0$.\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let ws0 = Workspace::load(root).unwrap();
    let h0 = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    let chk_h0 = crate::merkle::sha256_file(&root.join("threads/t1/checks/c1.sh")).unwrap();

    // 1. Current FAIL verdict: sign-off MUST fail unconditionally (even with a non-empty note)
    //    and Workbench UI must suppress the sign-off submit form.
    ws0.save_evidence(
        "t1",
        "c1",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Fail,
                claim_hash: h0.clone(),
                reviewer: "ref:test".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "Counterexample found.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: BTreeMap::from([("c1".into(), chk_h0.clone())]),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let fail_resp = app
        .post_form("/t/t1/c/c1/verify", "csrf=test-csrf&note=override")
        .await;
    assert_eq!(fail_resp.status(), StatusCode::BAD_REQUEST);
    let wb_fail_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(wb_fail_html.contains("Current referee verdict is FAIL"));
    assert!(!wb_fail_html.contains("data-cm-act=\"signoff\""));

    // 2. Current GAP verdict with waive_gap=false and empty note MUST be rejected (400),
    //    and non-empty note without waive_gap records `open referee gap on current hash`.
    ws0.save_evidence(
        "t1",
        "c1",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: h0.clone(),
                reviewer: "ref:test".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "Missing edge case.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: BTreeMap::from([("c1".into(), chk_h0)]),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let gap_empty = app
        .post_form("/t/t1/c/c1/verify", "csrf=test-csrf&note=")
        .await;
    assert_eq!(gap_empty.status(), StatusCode::BAD_REQUEST);
    let gap_noted = app
        .post_form("/t/t1/c/c1/verify", "csrf=test-csrf&note=Checked+gap")
        .await;
    assert_eq!(gap_noted.status(), StatusCode::SEE_OTHER);
    let ev_after_gap = Workspace::load(root)
        .unwrap()
        .load_evidence_strict("t1", "c1")
        .unwrap()
        .unwrap();
    let hs_gap = ev_after_gap.human_signoff.as_ref().unwrap();
    assert!(
        hs_gap
            .had_override_warnings
            .iter()
            .any(|w| w.contains("open referee gap")),
        "expected open referee gap warning: {:?}",
        hs_gap.had_override_warnings
    );

    // 3. Current PASS on a Formal thread without formal_proof AND with modified check script:
    //    empty note MUST be rejected (400), recording both warnings once noted.
    ws0.save_evidence(
        "t1",
        "c1",
        &EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Pass,
                claim_hash: h0,
                reviewer: "ref:test".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "Prose passes.".into(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: BTreeMap::from([("c1".into(), "stale_hash".into())]),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let formal_empty = app
        .post_form("/t/t1/c/c1/verify", "csrf=test-csrf&note=")
        .await;
    assert_eq!(formal_empty.status(), StatusCode::BAD_REQUEST);
    let formal_noted = app
        .post_form(
            "/t/t1/c/c1/verify",
            "csrf=test-csrf&note=Verified+by+hand+pending+Lean",
        )
        .await;
    assert_eq!(formal_noted.status(), StatusCode::SEE_OTHER);
    let ev_formal = Workspace::load(root)
        .unwrap()
        .load_evidence_strict("t1", "c1")
        .unwrap()
        .unwrap();
    let warns = &ev_formal
        .human_signoff
        .as_ref()
        .unwrap()
        .had_override_warnings;
    assert!(
        warns
            .iter()
            .any(|w| w.contains("check script modified since last referee pass")),
        "expected modified check warning: {warns:?}"
    );
    assert!(
        warns
            .iter()
            .any(|w| w.contains("formal thread missing passing formal_proof check")),
        "expected missing formal warning: {warns:?}"
    );
}
#[tokio::test]
async fn polling_symlink_cycle_ignore_dirs_and_readonly_job_suppression() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "poll-test", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);
    let ro = TestApp::read_only(root);

    // 1. ReadOnly suppresses `?job=` on both Card Studio Modal and Notes so no broken SSE `EventSource` mounts.
    let ro_wb = ro.get_ok("/t/t1/c/c1/modal?job=evil-job-1").await;
    assert!(
        !ro_wb.contains(r#"id="job-live-log""#)
            && !ro_wb.contains("EventSource")
            && !ro_wb.contains("/api/jobs/"),
        "ReadOnly card modal must ignore ?job="
    );
    let ro_notes = ro.get_ok("/t/t1/notes?job=evil-job-1").await;
    assert!(
        !ro_notes.contains(r#"id="job-live-log""#)
            && !ro_notes.contains("EventSource")
            && !ro_notes.contains("/api/jobs/"),
        "ReadOnly notes must ignore ?job="
    );

    // 2. `.lake/` and `__pycache__/` writes must not change `workspace_fingerprint`, while card edits do.
    let fp_before = workspace_fingerprint(root);
    fs::create_dir_all(root.join("formal/.lake/build")).unwrap();
    fs::write(root.join("formal/.lake/build/foo.olean"), b"bytes").unwrap();
    fs::create_dir_all(root.join("threads/t1/__pycache__")).unwrap();
    fs::write(root.join("threads/t1/__pycache__/check.pyc"), b"pyc").unwrap();
    assert_eq!(
        workspace_fingerprint(root),
        fp_before,
        "ignored cache/build directories must not churn /api/version"
    );
    let ver_resp = app.get_ok("/api/version").await;
    assert_eq!(ver_resp.len(), 16);

    // 3. Symlink cycle under `threads/` must not hang or stack-overflow `workspace_fingerprint`.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("threads"), root.join("threads/t1/cycle_link"))
            .unwrap();
        let _fp_with_cycle = workspace_fingerprint(root);
        let ver_after = app.get_ok("/api/version").await;
        assert_eq!(ver_after.len(), 16);
    }

    // 4. `/api/referee-status` skips `Workspace::load` completely (still 200 OK on corrupt `project.toml`).
    fs::write(root.join("project.toml"), "this is = [broken toml").unwrap();
    let parsed = app.get_json("/api/referee-status").await;
    assert_eq!(parsed["running"], serde_json::json!({}));
    assert_eq!(parsed["details"], serde_json::json!({}));
}
#[tokio::test]
async fn inline_saves_browser_form_error_redirects_and_dirty_lifecycle_guards() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "inline-save-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Card One", CardKind::Claim).unwrap();
    crate::workspace::create_note(root, "t1", "draft.tex").unwrap();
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

    let app = TestApp::local_edit(root);
    let post_with_accept = |uri: &'static str, body: String, accept: &'static str| {
        let router = app.router.clone();
        async move {
            router
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header(header::HOST, "127.0.0.1:8765")
                        .header(header::ORIGIN, "http://127.0.0.1:8765")
                        .header(header::ACCEPT, accept)
                        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap()
        }
    };

    // 1. Inline JSON edit/save contracts for cards, notes, and excerpts (400/409 keep edits; 200 succeeds).
    let card_path = root.join("threads/t1/cards/c1.md");
    let card_raw = fs::read_to_string(&card_path).unwrap();
    let card_sha = crate::merkle::sha256_bytes(card_raw.as_bytes());

    let bad_fm = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": card_sha,
                "mode": "raw",
                "raw_text": "no frontmatter",
            })
            .to_string(),
        )
        .await;
    assert_eq!(bad_fm.status(), StatusCode::BAD_REQUEST);
    let bad_fm_json = TestApp::body_json(bad_fm).await;
    assert_eq!(bad_fm_json["ok"].as_bool(), Some(false));
    assert!(
        bad_fm_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("frontmatter")
    );

    let stale_card = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": "deadbeef",
                "mode": "raw",
                "raw_text": card_raw,
            })
            .to_string(),
        )
        .await;
    assert_eq!(stale_card.status(), StatusCode::CONFLICT);
    let stale_json = TestApp::body_json(stale_card).await;
    assert_eq!(stale_json["ok"].as_bool(), Some(false));
    assert!(
        stale_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("changed on disk")
    );

    let ok_card = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": card_sha,
                "mode": "raw",
                "raw_text": format!("{card_raw}\n% edited\n"),
            })
            .to_string(),
        )
        .await;
    assert_eq!(ok_card.status(), StatusCode::OK);
    let ok_json = TestApp::body_json(ok_card).await;
    assert_eq!(ok_json["ok"].as_bool(), Some(true));
    assert!(ok_json["raw_sha256"].as_str().is_some());

    let note_path = root.join("threads/t1/notes/draft.tex");
    let note_raw = fs::read_to_string(&note_path).unwrap();
    let note_sha = crate::merkle::sha256_bytes(note_raw.as_bytes());
    let stale_note = app
        .post_form_json(
            "/t/t1/notes/save",
            "csrf=test-csrf&file=draft.tex&expected_sha256=stale&raw_text=x",
        )
        .await;
    assert_eq!(stale_note.status(), StatusCode::CONFLICT);
    let ok_note = app
        .post_form_json(
            "/t/t1/notes/save",
            &format!("csrf=test-csrf&file=draft.tex&expected_sha256={note_sha}&raw_text=hello"),
        )
        .await;
    assert_eq!(ok_note.status(), StatusCode::OK);
    let ok_note_json = TestApp::body_json(ok_note).await;
    assert_eq!(ok_note_json["ok"].as_bool(), Some(true));
    assert_eq!(
        ok_note_json["redirect"].as_str(),
        Some("/t/t1/notes?file=draft.tex&msg=Saved")
    );

    let ex_path = root.join("library/excerpts/p1/theorem-1.md");
    let ex_raw = fs::read_to_string(&ex_path).unwrap();
    let ex_sha = crate::merkle::sha256_bytes(ex_raw.as_bytes());
    let stale_ex = app
        .post_json(
            "/library/p1/e/theorem-1/edit",
            r#"{"expected_sha256":"stale","verbatim":"Every $n \\ge 0$ satisfies $n^2 \\ge 0$.","notes":"","conventions":[]}"#,
        )
        .await;
    assert_eq!(stale_ex.status(), StatusCode::CONFLICT);
    let ok_ex = app
        .post_json(
            "/library/p1/e/theorem-1/edit",
            &serde_json::json!({
                "expected_sha256": ex_sha,
                "verbatim": "Every $n \\ge 0$ satisfies $n^2 \\ge 0$.",
                "notes": "",
                "conventions": [],
            })
            .to_string(),
        )
        .await;
    assert_eq!(ok_ex.status(), StatusCode::OK);
    let ok_ex_json = TestApp::body_json(ok_ex).await;
    assert_eq!(ok_ex_json["ok"].as_bool(), Some(true));

    // 2. Browser form submits (`Accept: text/html`) redirect with `?err=` instead of tearing down shell,
    //    while programmatic submits without `Accept: text/html` preserve raw 400 status codes.
    let bad_conv_api = app
        .post_form(
            "/t/t1/conventions/save",
            "csrf=test-csrf&scope=shared&key=k1&symbol=G&definition=Graph&katex_macro=badmacro",
        )
        .await;
    assert_eq!(bad_conv_api.status(), StatusCode::BAD_REQUEST);

    let bad_conv_html = post_with_accept(
        "/t/t1/conventions/save",
        "csrf=test-csrf&scope=shared&key=k1&symbol=G&definition=Graph&katex_macro=badmacro".into(),
        "text/html,application/xhtml+xml",
    )
    .await;
    assert_eq!(bad_conv_html.status(), StatusCode::SEE_OTHER);
    let conv_loc = bad_conv_html
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(conv_loc.starts_with("/t/t1/ledger?err="));
    let ledger_err_html = app.get_ok(conv_loc).await;
    assert!(ledger_err_html.contains("class=\"conv-flash err\""));
    assert!(ledger_err_html.contains("Invalid KaTeX macro"));

    let bad_ref_html = post_with_accept(
        "/t/t1/c/c1/referee",
        "csrf=test-csrf&verdict=ABSTAIN&reviewer=tester&notes=".into(),
        "text/html",
    )
    .await;
    assert_eq!(bad_ref_html.status(), StatusCode::SEE_OTHER);
    assert!(
        bad_ref_html
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .starts_with("/t/t1/c/c1?err=")
    );

    // Record a real ABSTAIN verdict so human sign-off requires a non-empty rationale.
    let rec_abstain = app
        .post_form(
            "/t/t1/c/c1/referee",
            "csrf=test-csrf&verdict=ABSTAIN&reviewer=tester&notes=Missing+context",
        )
        .await;
    assert_eq!(rec_abstain.status(), StatusCode::SEE_OTHER);
    let bad_verify_api = app
        .post_form("/t/t1/c/c1/verify", "csrf=test-csrf&note=")
        .await;
    assert_eq!(bad_verify_api.status(), StatusCode::BAD_REQUEST);
    let bad_verify_html = post_with_accept(
        "/t/t1/c/c1/verify",
        "csrf=test-csrf&note=".into(),
        "text/html",
    )
    .await;
    assert_eq!(bad_verify_html.status(), StatusCode::SEE_OTHER);
    assert!(
        bad_verify_html
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .starts_with("/t/t1/c/c1?err=")
    );

    let empty_thr_title = app
        .post_form(
            "/settings/thread",
            "csrf=test-csrf&thread=t1&title=+++&mode=hybrid",
        )
        .await;
    assert_eq!(empty_thr_title.status(), StatusCode::SEE_OTHER);
    assert!(
        empty_thr_title
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("err=Thread%20title%20cannot%20be%20empty.")
    );

    // 3. Single shared `#sync-banner` in page_shell on Board/Notes/Library/Ledger, `beforeunload`,
    //    `data-no-dirty="1"` on quick-adds, and `hx-disabled-elt="this"`.
    for path in [
        "/t/t1/graph",
        "/t/t1/notes?file=draft.tex",
        "/library/p1/e/theorem-1",
        "/t/t1/ledger",
    ] {
        let html = app.get_ok(path).await;
        assert_eq!(
            html.matches("id=\"sync-banner\"").count(),
            1,
            "{path} should render exactly one #sync-banner"
        );
        assert!(html.contains(&format!(
            r#"src="{}""#,
            crate::web::assets::app_js_url("core.js", AccessMode::LocalEdit)
        )));
        assert!(
            crate::web::assets::app_js("core.js")
                .unwrap()
                .contains("addEventListener(\"beforeunload\"")
        );
        assert!(html.contains("action=\"/threads/new\" class=\"form-stack\" data-no-dirty=\"1\""));
    }
    let notes_html = app.get_ok("/t/t1/notes?file=draft.tex").await;
    assert!(notes_html.contains("data-compile-pdf-url=\"/t/t1/compile-pdf\""));
    assert!(notes_html.contains("data-compile-warn-dirty=\"1\""));
    assert!(notes_html.contains("id=\"note-pdf-wrap\""));
    let ledger_html = app.get_ok("/t/t1/ledger").await;
    assert!(ledger_html.contains(&format!(
        r#"src="{}""#,
        crate::web::assets::app_js_url("ledger.js", AccessMode::LocalEdit)
    )));
}

#[tokio::test]
async fn job_cancel_endpoint_cancels_running_referee_and_enforces_states() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Slow Claim", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Slow Claim\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();
    crate::test_support::write_repo_drivers(
        root,
        "[drivers.slow]\nkind = \"cli\"\ncmd = [\"sh\", \"-c\", \"sleep 30\"]\nstdin_prompt = true\n",
    );
    let app = TestApp::local_edit(root);

    // Unknown job -> 404
    let r_404 = app.post_json("/api/jobs/missing-job/cancel", "{}").await;
    assert_eq!(r_404.status(), StatusCode::NOT_FOUND);

    // Non-cancellable running job -> 400
    let non_cancel_guard = register_job(&app.state, "check-nc-1".to_string());
    let modal_nc = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(!modal_nc.contains("data-job-cancel-url=\"/api/jobs/check-nc-1/cancel\""));
    let r_400 = app.post_json("/api/jobs/check-nc-1/cancel", "{}").await;
    assert_eq!(r_400.status(), StatusCode::BAD_REQUEST);
    drop(non_cancel_guard);
    let r_409 = app.post_json("/api/jobs/check-nc-1/cancel", "{}").await;
    assert_eq!(r_409.status(), StatusCode::CONFLICT);

    // Launch live slow referee pass via async endpoint
    let start_resp = app
        .post_form_async("/t/t1/c/c1/run-referee", "csrf=test-csrf&driver=slow")
        .await;
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started = TestApp::body_json(start_resp).await;
    let job_id = started["job_id"].as_str().unwrap().to_string();

    // Card Studio Modal for this card must expose the Cancel button bound to this job
    let modal_live = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(
        modal_live.contains(&format!(
            r#"id="cm-job-cancel" class="btn xs danger" data-job-cancel-url="/api/jobs/{job_id}/cancel""#
        )),
        "live referee Card Studio Modal must render #cm-job-cancel"
    );

    // Cancel the running referee pass
    let cancel_resp = app
        .post_json(&format!("/api/jobs/{job_id}/cancel"), "{}")
        .await;
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    let cancel_json = TestApp::body_json(cancel_resp).await;
    assert_eq!(cancel_json["ok"], true);
    assert_eq!(cancel_json["cancelled"], true);

    // Wait briefly for the background task to observe cancellation and exit cleanly
    let mut finished = false;
    for _ in 0..80 {
        if !is_job_running(&app.state, &job_id) {
            finished = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(finished, "cancelled referee job should terminate promptly");
    assert!(
        snapshot_active_referee_details(&app.state).is_empty(),
        "active_referees should clear after cancellation"
    );
    let lines = {
        let guard = lock_jobs(&app.state);
        guard.1.get(&job_id).unwrap().lines.clone()
    };
    assert!(
        lines.iter().any(|l| l.contains("cancellation requested")),
        "job log should record cancellation request: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l == "[done] cancelled"),
        "job log should conclude with [done] cancelled: {lines:?}"
    );
}

#[tokio::test]
async fn workbench_referee_report_renders_markdown_subchecks_and_modal_safely() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Rich Report Claim", CardKind::Claim).unwrap();
    let ws = Workspace::load(root).unwrap();
    let eval = crate::merkle::evaluate_workspace(&ws);
    let cur_hash = eval.card("t1", "c1").unwrap().merkle_hash.clone();
    let rec = crate::model::RefereeRecord {
        verdict: crate::model::RefereeVerdict::Gap,
        claim_hash: cur_hash.clone(),
        reviewer: "claude-opus".into(),
        driver: Some("claude".into()),
        model: Some("claude-opus".into()),
        model_family: Some("anthropic".into()),
        effort: Some("high".into()),
        notes: "**Step 2 gap:** Need $\\lambda_1 > 0$ and <script>alert(1)</script>.\n\n- Check boundary $n=1$.".into(),
        recorded_at: chrono::Utc::now(),
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: Some(crate::model::SubcheckStatus::Fail),
        check_audit: Some(crate::model::SubcheckStatus::Pass),
        excerpt_coverage: Some(crate::model::SubcheckStatus::Na),
        eval_runs: vec![crate::model::RefereeEvalRun {
            lang: "python".into(),
            code: "print('<script>alert(2)</script>', 40*40 + 40 + 41)".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 35,
            stdout_tail: "<script>alert(2)</script> 1681\n".into(),
            stderr_tail: String::new(),
            sandbox: "bwrap".into(),
        }],
    };
    let hist_cur = crate::model::RefereeHistoryEntry::from_record(&rec, None, None);
    assert!(
        hist_cur
            .notes
            .as_deref()
            .is_some_and(|n| n.contains("Check boundary")),
        "new history entries must retain full notes text"
    );
    let legacy_prior = crate::model::RefereeHistoryEntry {
        claim_hash: "0000000legacy".into(),
        statement_hash: None,
        verdict: crate::model::RefereeVerdict::Fail,
        reviewer: "codex".into(),
        driver: Some("codex".into()),
        model: Some("gpt-5".into()),
        model_family: Some("openai".into()),
        effort: Some("high".into()),
        recorded_at: rec.recorded_at - chrono::Duration::hours(2),
        summary: "Legacy summary-only finding on prior revision.".into(),
        notes: None,
        git_sha: None,
        check_file_hashes: std::collections::BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
        eval_runs: Vec::new(),
    };
    let ev = crate::model::EvidenceFile {
        referee: Some(rec),
        referee_history: vec![legacy_prior, hist_cur],
        ..Default::default()
    };
    let ev_dir = root.join(".evidence/t1");
    std::fs::create_dir_all(&ev_dir).unwrap();
    std::fs::write(
        ev_dir.join("c1.json"),
        serde_json::to_string_pretty(&ev).unwrap(),
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(html.contains("<strong>Step 2 gap:</strong>"));
    assert!(html.contains("<li>Check boundary"));
    assert!(html.contains("PROOF <strong>FAIL</strong>"));
    assert!(html.contains("CHECK <strong>PASS</strong>"));
    assert!(html.contains("Legacy summary-only finding on prior revision."));
    assert!(!html.contains("<script>alert(1)</script>"));
    assert!(!html.contains("<script>alert(2)</script>"));
    assert!(html.contains(r#"<details class="cm-ref-evals">"#));
    assert!(html.contains("COMPUTATION LOG (1 run(s) &middot; bwrap)"));
    assert!(html.contains("1681"));

    // Board renders Reports button, report modal, and refereeReportCount metadata.
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains(r#"id="cb-insp-ref-reports""#));
    assert!(board_html.contains(r#"id="cb-ref-report-modal""#));
    assert!(board_html.contains(r#""refereeReportCount":2"#));

    // GET /t/{thread}/c/{claim}/referee-report works in both LocalEdit and ReadOnly modes.
    for test_app in [&app, &TestApp::read_only(root)] {
        let rep = test_app.get_json("/t/t1/c/c1/referee-report").await;
        assert_eq!(rep["passes"].as_array().unwrap().len(), 1);
        assert_eq!(rep["passes"][0]["eval_runs"].as_array().unwrap().len(), 1);
        assert_eq!(rep["passes"][0]["eval_runs"][0]["sandbox"], "bwrap");
        assert_eq!(rep["passes"][0]["eval_runs"][0]["status_label"], "exit 0");
        let hist = rep["history"].as_array().unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0]["summary_only"], false);
        assert_eq!(hist[0]["is_current_hash"], true);
        assert_eq!(hist[1]["summary_only"], true);
        assert_eq!(hist[1]["is_current_hash"], false);
        assert!(
            hist[1]["notes_md"]
                .as_str()
                .unwrap()
                .contains("Legacy summary-only finding")
        );
    }
}

#[tokio::test]
async fn preview_uses_edited_deps_referer_preserves_filter_and_zero_thread_workspace_recovers() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "wb-polish", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_thread(root, "t2", "T2", "Q", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Main Claim", CardKind::Claim).unwrap();
    create_card(root, "t2", "helper-lemma", "Helper Lemma", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);

    // 1. Live preview resolves bare [[helper-lemma]] using frontmatter deps from the edited buffer.
    let raw_buf = "+++\ntitle = \"Main Claim\"\ndeps = [\"t2/helper-lemma\"]\n+++\n\n## Statement\n\nSee [[helper-lemma]].\n";
    let pv_resp = app
        .post_form(
            "/t/t1/api/preview",
            &format!("raw_text={}", percent_encode_query(raw_buf)),
        )
        .await;
    assert_eq!(pv_resp.status(), StatusCode::OK);
    let pv_html = TestApp::body_text(pv_resp).await;
    assert!(pv_html.contains(r#"href="/t/t2/c/helper-lemma""#));
    assert!(pv_html.contains(r#"data-cross-thread="1""#));

    // 2. Card save via `/edit` (raw mode) returns JSON ok + raw_sha256.
    let orig = std::fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap();
    let sha = crate::merkle::sha256_bytes(orig.as_bytes());
    let save_resp = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": sha,
                "mode": "raw",
                "raw_text": orig,
            })
            .to_string(),
        )
        .await;
    assert_eq!(save_resp.status(), StatusCode::OK);
    let save_json = TestApp::body_json(save_resp).await;
    assert_eq!(save_json["ok"], true);
    assert!(save_json["raw_sha256"].as_str().is_some());

    // 3. Zero-thread workspace renders styled page on `/` and redirects secondary pages to `/`.
    let empty_dir = tempdir().unwrap();
    let empty_root = empty_dir.path();
    init_workspace(empty_root, "empty-ws", "tmp", VerificationMode::Informal).unwrap();
    std::fs::remove_dir_all(empty_root.join("threads/tmp")).unwrap();
    let empty_app = TestApp::local_edit(empty_root);
    let home_html = empty_app.get_ok("/").await;
    assert!(home_html.contains("action=\"/threads/new\""));
    for route in [
        "/graph",
        "/graph/map",
        "/library",
        "/manuscript",
        "/stats",
        "/settings",
    ] {
        let resp = empty_app.get(route).await;
        assert_eq!(
            resp.status(),
            StatusCode::SEE_OTHER,
            "{route} must redirect on 0-thread workspace"
        );
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/")
        );
    }
}

#[tokio::test]
async fn card_studio_structured_edit_conflict_lock_and_legacy_redirects() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "cm-edit", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Main Claim", CardKind::Claim).unwrap();
    create_card(root, "t1", "d1", "Helper Def", CardKind::Definition).unwrap();
    let app = TestApp::local_edit(root);

    // 1. Legacy GET routes validate slug/existence (400/404) and 307 redirect to Board.
    assert_eq!(
        app.get_status("/t/bad%20slug").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(app.get_status("/t/missing").await, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get_status("/t/t1/c/missing").await,
        StatusCode::NOT_FOUND
    );
    let r_t = app.get("/t/t1?msg=Hi").await;
    assert_eq!(r_t.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        r_t.headers().get(header::LOCATION).unwrap(),
        "/t/t1/graph?msg=Hi"
    );
    let r_c = app.get("/t/t1/c/c1?err=Oops").await;
    assert_eq!(r_c.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        r_c.headers().get(header::LOCATION).unwrap(),
        "/t/t1/graph?card=c1&err=Oops"
    );
    let r_r = app.get("/t/t1/routes").await;
    assert_eq!(r_r.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(r_r.headers().get(header::LOCATION).unwrap(), "/t/t1/graph");

    // 2. Sections mode saves title/statement/proof/deps and updates sha256; stale sha returns 409 + disk_raw.
    let card_path = root.join("threads/t1/cards/c1.md");
    let sha0 = crate::merkle::sha256_bytes(&fs::read(&card_path).unwrap());
    let r_ok = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": sha0,
                "mode": "sections",
                "title": "Renamed Claim",
                "statement": "Every $x$ works.",
                "proof": "Follows from [[d1]].",
                "notes": "Initial remark.",
                "deps": ["d1"]
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_ok.status(), StatusCode::OK);
    let j_ok = TestApp::body_json(r_ok).await;
    assert_eq!(j_ok["ok"], true);
    let sha1 = j_ok["raw_sha256"].as_str().unwrap().to_string();
    assert_ne!(sha1, sha0);
    assert_eq!(j_ok["hash_changed"], true);

    let r_conflict = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": sha0,
                "mode": "note_only",
                "notes": "Stale attempt"
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_conflict.status(), StatusCode::CONFLICT);
    let j_conf = TestApp::body_json(r_conflict).await;
    assert!(
        j_conf["disk_raw"]
            .as_str()
            .unwrap()
            .contains("Renamed Claim")
    );

    // 3. NoteOnly preserves Merkle hash exactly while updating ## Notes.
    let r_note = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": sha1,
                "mode": "note_only",
                "notes": "Updated unhashed remark."
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_note.status(), StatusCode::OK);
    let j_note = TestApp::body_json(r_note).await;
    assert_eq!(j_note["hash_changed"], false);
    assert_eq!(j_note["statement_changed"], false);
    let sha2 = j_note["raw_sha256"].as_str().unwrap().to_string();

    // 4. Locking statement blocks statement edits in Sections mode (409) while still permitting proof edits.
    let ws_lock = Workspace::load(root).unwrap();
    crate::workspace_ops::lock_card_statement(&ws_lock, "t1", "c1", false).unwrap();
    let r_locked = app
        .post_json(
            "/t/t1/c/c1/edit",
            &serde_json::json!({
                "expected_sha256": sha2,
                "mode": "sections",
                "title": "Renamed Claim",
                "statement": "Changed locked statement.",
                "proof": "Follows from [[d1]].",
                "notes": "Updated unhashed remark.",
                "deps": ["d1"]
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_locked.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn expanded_notation_merkle_locks_referee_manuscript_and_web_invariants() {
    use crate::workspace::{ConventionEntryInput, remove_convention, upsert_convention_entry};

    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "langlands", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Equivalence", CardKind::Claim).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Equivalence\"\nconventions = [\"cF\"]\n+++\n\n## Statement\n\nThere is a canonical functor $\\cF$.\n\n## Proof\n\nFollows directly from the definition of $\\cF$.\n",
    )
    .unwrap();

    // 1. Before any `expanded_tex`, topbar omits `#ac-notation-toggle`.
    let app = TestApp::local_edit(root);
    let initial_board = app.get_ok("/t/t1/graph").await;
    assert!(!initial_board.contains("id=\"ac-notation-toggle\""));

    // 2. Create nested shorthands: cL -> LocSys, cI -> IndCoh(\cL), cF -> Fun(\cI, Vect).
    upsert_convention_entry(
        root,
        None,
        "cL",
        ConventionEntryInput {
            symbol: "",
            definition: "Restricted local systems <script>alert(1)</script>",
            tex: Some("\\mathcal{L}".into()),
            expanded_tex: Some("\\mathrm{LocSys}_{\\check{G}}^{\\mathrm{restr}}(X)".into()),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_convention_entry(
        root,
        Some("t1"),
        "cI",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{I}".into()),
            expanded_tex: Some("\\mathrm{IndCoh}_{\\mathrm{Nilp}}(\\cL)".into()),
            ..Default::default()
        },
    )
    .unwrap();
    upsert_convention_entry(
        root,
        Some("t1"),
        "cF",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{F}".into()),
            expanded_tex: Some("\\mathrm{Fun}(\\cI, \\mathrm{Vect})".into()),
            ..Default::default()
        },
    )
    .unwrap();

    // 3. Reject circular macro expansion and arity mismatch.
    let cyc_err = upsert_convention_entry(
        root,
        None,
        "cL",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{L}".into()),
            expanded_tex: Some("\\mathrm{LocSys}(\\cF)".into()),
            ..Default::default()
        },
    );
    assert!(cyc_err.is_err(), "circular expanded_tex must be rejected");

    let arity_err = upsert_convention_entry(
        root,
        Some("t1"),
        "cBad",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{B}".into()),
            expanded_tex: Some("\\mathrm{Bad}(#1)".into()),
            ..Default::default()
        },
    );
    assert!(arity_err.is_err(), "arity mismatch must be rejected");

    // 4. Cannot delete `cI` while `cF.expanded_tex` references `\cI`.
    let ws_before = Workspace::load(root).unwrap();
    let hash_before = crate::merkle::compute_card_interface_hash(&ws_before, "t1", "c1");
    assert!(
        remove_convention(root, "t1", "cI").is_err(),
        "deleting cI referenced by cF.expanded_tex must fail"
    );

    // 5. Blind referee prompt includes `expanded_tex` and transitive nested macros (`\cI`, `\cL`).
    let (ref_prompt, _) =
        crate::referee::compose_referee_packet(&ws_before, "t1", "c1", None).unwrap();
    assert!(
        ref_prompt.contains("\\mathrm{Fun}(\\cI, \\mathrm{Vect})"),
        "referee prompt must include direct expanded_tex: {ref_prompt}"
    );
    assert!(
        ref_prompt.contains("\\mathrm{IndCoh}_{\\mathrm{Nilp}}(\\cL)"),
        "referee prompt must include transitive cI expansion: {ref_prompt}"
    );
    assert!(
        ref_prompt.contains("\\mathrm{LocSys}_{\\check{G}}^{\\mathrm{restr}}(X)"),
        "referee prompt must include transitive cL expansion: {ref_prompt}"
    );

    // 6. Lock `c1`, then verify editing transitive `cI.expanded_tex` is blocked by statement lock.
    crate::workspace_ops::lock_card_statement(&ws_before, "t1", "c1", false).unwrap();
    let lock_block = upsert_convention_entry(
        root,
        Some("t1"),
        "cI",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{I}".into()),
            expanded_tex: Some("\\mathrm{QCoh}(\\cL)".into()),
            ..Default::default()
        },
    );
    assert!(
        lock_block.is_err(),
        "editing transitive cI.expanded_tex must be blocked while c1 is locked"
    );
    crate::workspace_ops::lock_card_statement(&ws_before, "t1", "c1", true).unwrap();

    // 7. After unlocking, editing transitive `cI.expanded_tex` changes `c1`'s interface hash.
    upsert_convention_entry(
        root,
        Some("t1"),
        "cI",
        ConventionEntryInput {
            symbol: "",
            definition: "",
            tex: Some("\\mathcal{I}".into()),
            expanded_tex: Some("\\mathrm{QCoh}(\\cL)".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let ws_after = Workspace::load(root).unwrap();
    let hash_after = crate::merkle::compute_card_interface_hash(&ws_after, "t1", "c1");
    assert_ne!(
        hash_before, hash_after,
        "changing transitive cI.expanded_tex must change c1 interface hash"
    );

    // 8. Manuscript `notation = "compact"` vs `"expanded"` switches preamble macros & includes transitive `\cI`.
    let mut manifest = crate::manuscript::PaperManifest {
        title: "Langlands Notes".into(),
        authors: vec![],
        engine: crate::manuscript::ManuscriptEngine::Tex,
        format: None,
        notation: None,
        abstract_prose: None,
        sections: vec![crate::manuscript::PaperSection {
            id: "s1".into(),
            title: "Main".into(),
            level: 1,
            appendix: false,
            items: vec![crate::manuscript::PaperItem::Card {
                card: "t1/c1".into(),
                mode: crate::manuscript::CardRenderMode::Full,
                env: crate::manuscript::CardEnvKind::Auto,
                display_title: None,
                slot: None,
                backing: vec![],
                extra: std::collections::BTreeMap::new(),
            }],
            subsections: vec![],
            extra: std::collections::BTreeMap::new(),
        }],
        extra: std::collections::BTreeMap::new(),
    };
    let compact_macros = crate::manuscript::format::collect_manuscript_macros(&ws_after, &manifest);
    assert_eq!(
        compact_macros.macros.get("\\cF").map(String::as_str),
        Some("\\mathcal{F}")
    );
    assert_eq!(
        compact_macros.macros.get("\\cI").map(String::as_str),
        Some("\\mathcal{I}")
    );

    manifest.notation = Some(crate::manuscript::NotationStyle::Expanded);
    let exp_macros = crate::manuscript::format::collect_manuscript_macros(&ws_after, &manifest);
    assert_eq!(
        exp_macros.macros.get("\\cF").map(String::as_str),
        Some("\\mathrm{Fun}(\\cI, \\mathrm{Vect})")
    );
    assert_eq!(
        exp_macros.macros.get("\\cI").map(String::as_str),
        Some("\\mathrm{QCoh}(\\cL)")
    );

    // 9. Web shell shows `#ac-notation-toggle`, sanitizes `definition_html`, and card modal emits `data-cm-origins`.
    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains("id=\"ac-notation-toggle\""));
    assert!(!board_html.contains("<script>alert(1)</script>"));
    let modal_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(modal_html.contains("data-cm-origins=\"1\""));

    // 10. Ledger form saves shorthand-only `expanded_tex` cleanly without requiring `definition`.
    let save_resp = app
        .post_form(
            "/t/t1/conventions/save",
            "csrf=test-csrf&scope=thread&key=cD&symbol=&definition=&katex_macro=%5CcD%3D%5Cmathcal%7BD%7D&expanded_tex=%5Cmathrm%7BDMod%7D",
        )
        .await;
    assert_eq!(save_resp.status(), StatusCode::SEE_OTHER);
    let ws_saved = Workspace::load(root).unwrap();
    let cd = &ws_saved.threads["t1"].conventions.symbols["cD"];
    assert_eq!(cd.normalized_expanded_tex(), Some("\\mathrm{DMod}"));

    // 11. `acConventions` includes cosmetic-only TeX and Typst-only macros (without polluting
    // `symbolOrigins`), and `/api/spools/suggest?in_math=1` returns local conventions with 0 spools.
    std::fs::write(
        root.join("threads/t1/conventions.toml"),
        format!(
            "{}\n\n[symbols.cO]\ntex = \"\\\\mathcal{{O}}\"\n\n[symbols.my-op]\ntypst = \"op(\\\"MyOp\\\")\"\ndefinition = \"Typst-only operator\"\n\n[symbols.pair]\nkatex_macro = [\"\\\\pair\", \"\\\\langle #1, #2 \\\\rangle\"]\nexpanded_tex = \"\\\\mathrm{{Pair}}(#1, #2)\"\ndefinition = \"Bilinear pairing\"\n",
            std::fs::read_to_string(root.join("threads/t1/conventions.toml")).unwrap()
        ),
    )
    .unwrap();
    let board2 = app.get_ok("/t/t1/graph").await;
    assert!(board2.contains("\"acConventions\""));
    assert!(board2.contains("\"tex_cmd\":\"\\\\cO\""));
    assert!(board2.contains("\"typst_name\":\"my-op\""));
    assert!(board2.contains("\"arity\":2"));
    assert!(
        !board2.contains("\"\\\\cO\":{\"definition\""),
        "cosmetic-only shorthand must not pollute symbolOrigins"
    );
    let modal2 = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(modal2.contains("data-cm-ac-conventions=\"1\""));

    let suggest_math = app
        .get_ok("/api/spools/suggest?q=pair&thread=t1&in_math=1")
        .await;
    let sm_val: serde_json::Value = serde_json::from_str(&suggest_math).unwrap();
    let syms = sm_val["symbols"].as_array().unwrap();
    assert!(syms.iter().any(|s| {
        s["source"] == "local"
            && s["stem"] == "pair"
            && s["arity"] == 2
            && s["expanded_tex"] == "\\mathrm{Pair}(#1, #2)"
    }));
    let suggest_prose = app
        .get_ok("/api/spools/suggest?q=pair&thread=t1&in_math=0")
        .await;
    let sp_val: serde_json::Value = serde_json::from_str(&suggest_prose).unwrap();
    assert!(sp_val["items"].as_array().unwrap().is_empty());

    // 12. Ledger form saves Typst-only convention with definition and `expanded_typst` cleanly.
    let save_typ = app
        .post_form(
            "/t/t1/conventions/save",
            "csrf=test-csrf&scope=thread&key=typ_op&symbol=&definition=Typst+operator&typst=cal(T)&expanded_typst=op(TypstOp)",
        )
        .await;
    assert_eq!(save_typ.status(), StatusCode::SEE_OTHER);
    let ws_typ = Workspace::load(root).unwrap();
    let typ_cv = &ws_typ.threads["t1"].conventions.symbols["typ_op"];
    assert_eq!(typ_cv.typst.as_deref(), Some("cal(T)"));
    assert_eq!(typ_cv.expanded_typst.as_deref(), Some("op(TypstOp)"));
    let board3 = app.get_ok("/t/t1/graph").await;
    assert!(board3.contains("\"expanded_typst\":\"op(TypstOp)\""));
}
