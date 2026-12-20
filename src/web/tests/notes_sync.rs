use super::*;

#[tokio::test]
async fn browser_conventions_editor_and_claim_lifecycle_handlers() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // Save convention via browser POST
    let r_conv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/save")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&key=split_field&symbol=%24L%24&definition=Splitting+field&source_notation=D+in+kott5&katex_macro=%5CcL%3D%5Cmathcal%7BL%7D",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_conv.status(), StatusCode::SEE_OTHER);

    // Save shared workspace convention via browser POST
    let r_shared = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/save")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&scope=shared&key=g_grp&symbol=%24G%24&definition=Reductive+group",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_shared.status(), StatusCode::SEE_OTHER);

    // Create a definition card via browser POST
    let r_def = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/cards/new")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&kind=definition&title=Ambient+Setup"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_def.status(), StatusCode::SEE_OTHER);

    // Lock statement via browser POST
    let r_lock = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/lock-statement")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&op=lock"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_lock.status(), StatusCode::SEE_OTHER);

    // Update claim lifecycle via browser POST
    let r_lc = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/lifecycle")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&lifecycle=parked"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_lc.status(), StatusCode::SEE_OTHER);

    let ws = Workspace::load(root).unwrap();
    let cv = &ws.threads["t1"].conventions.symbols["split_field"];
    assert_eq!(cv.symbol, "$L$");
    assert_eq!(cv.definition, "Splitting field");
    assert_eq!(cv.source_notation.as_deref(), Some("D in kott5"));
    assert_eq!(
        cv.katex_macro.as_ref(),
        Some(&("\\cL".to_string(), "\\mathcal{L}".to_string()))
    );
    assert_eq!(ws.conventions.symbols["g_grp"].symbol, "$G$");
    assert_eq!(
        ws.threads["t1"].claims["ambient-setup"].frontmatter.kind,
        CardKind::Definition
    );
    assert!(
        ws.threads["t1"].evidence["c1"]
            .locked_statement_hash
            .is_some()
    );
    assert_eq!(
        ws.threads["t1"].claims["c1"].frontmatter.lifecycle,
        Lifecycle::Parked
    );
}
#[tokio::test]
async fn sync_page_survives_broken_thread_toml_conflict_and_redirects_from_workbench() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "conflict-ui", "t1", VerificationMode::Hybrid).unwrap();
    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // Healthy workspace /sync keeps the full topbar (thread selector + Routes/Conventions/Cook)
    // with live-reload polling disabled (`if (false && ...)`).
    let r_healthy = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/sync?t=t1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_healthy.status(), StatusCode::OK);
    let healthy_html = String::from_utf8(
        r_healthy
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(healthy_html.contains("Board"));
    assert!(healthy_html.contains("Conventions"));
    assert!(healthy_html.contains("Library"));
    assert!(!healthy_html.contains("/t/t1/routes"));
    assert!(healthy_html.contains("Select thread"));
    assert!(healthy_html.contains(r#""liveSync":false"#));
    assert!(!healthy_html.contains("/api/version"));

    // Simulate MERGE_HEAD with corrupted thread.toml (would otherwise HTTP 500 `load_ws`).
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    fs::write(dir.path().join(".git/MERGE_HEAD"), "0123456789abcdef\n").unwrap();
    fs::write(
        dir.path().join("threads/t1/thread.toml"),
        "<<<<<<< HEAD\ntitle = \"A\"\n=======\ntitle = \"B\"\n>>>>>>> origin/main\n",
    )
    .unwrap();

    // Workbench route redirects cleanly to /sync instead of returning plain-text 500!
    let r_wb = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        r_wb.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/sync")
    );

    // /sync itself renders HTTP 200 with no /api/version poller!
    let r_sync = app
        .oneshot(
            Request::builder()
                .uri("/sync")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sync.status(), StatusCode::OK);
    let html = String::from_utf8(
        r_sync
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains("Sync —"));
    assert!(!html.contains("/api/version"));
}
#[tokio::test]
async fn css_hidden_rule_retired_runs_and_notes_job_refresh() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Informal).unwrap();
    std::fs::write(
        root.join("threads/t1/notes/draft.tex"),
        "\\documentclass{article}\n\\begin{document}\nHi\n\\end{document}\n",
    )
    .unwrap();

    let app = TestApp::local_edit_with_csrf(root, "tok");

    // 1. Global [hidden] rule is present in /assets/app.css
    let css = app.get_ok("/assets/app.css").await;
    assert!(css.contains("[hidden] { display: none !important; }"));

    // 2. /api/jobs/{id}/stream returns 404 for unknown jobs
    let r_job = app.get("/api/jobs/nonexistent/stream").await;
    assert_eq!(r_job.status(), StatusCode::NOT_FOUND);
    assert_eq!(TestApp::body_text(r_job).await, "Job not found");

    // 3. Notes live job stream preserves ?file=draft.tex on its Refresh link without ?job=
    let notes_html = app
        .get_ok("/t/t1/notes?file=draft.tex&job=manuscript-42")
        .await;
    assert!(notes_html.contains(r#"id="note-job-status""#));
    assert!(notes_html.contains(r#"id="note-job-refresh""#));
    assert!(notes_html.contains(r#"href="/t/t1/notes?file=draft.tex""#));
}
#[tokio::test]
async fn conventions_ledger_renders_index_rosetta_and_handles_promote_revert_delete() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    crate::workspace::add_shared_convention(
        dir.path(),
        "laplacian",
        "$\\mathcal{L}_G$",
        "Normalized Laplacian",
        Some(("\\cL".into(), "\\mathcal{L}".into())),
        Some("$I - T_G$ in BG08".into()),
    )
    .unwrap();
    crate::workspace::add_convention(
        dir.path(),
        "t1",
        "laplacian",
        "$\\mathcal{L}_G$",
        "Thread-overridden lazy Laplacian",
        None,
        None,
    )
    .unwrap();
    crate::workspace::add_convention(
        dir.path(),
        "t1",
        "local_only",
        "$\\varepsilon$",
        "Unused local symbol",
        None,
        None,
    )
    .unwrap();
    crate::workspace::update_claim_link(
        dir.path(),
        "t1",
        "c1",
        crate::workspace::CardLinkField::Conventions,
        "laplacian",
        true,
    )
    .unwrap();

    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. Ledger page renders the split shell, hides empty legacy sources, and includes shadowed override
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/ledger")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let html = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html.contains(r#"id="conv-shell""#));
    assert!(html.contains(r#"id="conv-ledger-data""#));
    assert!(html.contains("Thread-overridden lazy Laplacian"));
    assert!(html.contains("Normalized Laplacian"));
    assert!(
        !html.contains("conv-legacy-wrap"),
        "empty threads/t1/sources.toml must remain hidden"
    );

    // 2. Deleting a referenced shared convention is rejected (400)
    let r_ref_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/delete")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&scope=shared&key=laplacian"))
                .unwrap(),
        )
        .await
        .unwrap();
    // Note: t1 overrides laplacian, so shared laplacian has 0 non-overridden card refs right now;
    // first revert the thread override, THEN test rejecting deletion of referenced shared laplacian!
    assert_eq!(r_ref_del.status(), StatusCode::SEE_OTHER);

    // Re-add shared laplacian so we can test reverting a referenced thread override cleanly
    crate::workspace::add_shared_convention(
        dir.path(),
        "laplacian",
        "$\\mathcal{L}_G$",
        "Normalized Laplacian",
        None,
        None,
    )
    .unwrap();

    // 3. Reverting thread override while referenced succeeds (shared definition still resolves it)
    let r_rev = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/delete")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&scope=thread&key=laplacian"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_rev.status(), StatusCode::SEE_OTHER);

    // 4. Now deleting the referenced shared convention MUST fail with 400
    let r_block = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/delete")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&scope=shared&key=laplacian"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_block.status(), StatusCode::BAD_REQUEST);

    // 5. Promoting `local_only` moves it to workspace-root conventions.toml
    let r_prom = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/promote")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&key=local_only"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_prom.status(), StatusCode::SEE_OTHER);
    let ws = Workspace::load(dir.path()).unwrap();
    assert!(ws.conventions.symbols.contains_key("local_only"));
    assert!(
        !ws.threads["t1"]
            .conventions
            .symbols
            .contains_key("local_only")
    );

    // 6. Deleting unused promoted shared convention succeeds
    let r_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/conventions/delete")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&scope=shared&key=local_only"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del.status(), StatusCode::SEE_OTHER);
    let ws2 = Workspace::load(dir.path()).unwrap();
    assert!(!ws2.conventions.symbols.contains_key("local_only"));

    // 7. Non-empty legacy `threads/t1/sources.toml` renders the quiet disclosure
    fs::write(
        dir.path().join("threads/t1/sources.toml"),
        "[sources.legacy-paper]\ncitation = \"Legacy Paper (1999)\"\nprovenance = \"local_pdf\"\nref_note = \"Thm 1\"\n",
    )
    .unwrap();
    let resp_leg = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/ledger")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html_leg = String::from_utf8(
        resp_leg
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(html_leg.contains("conv-legacy-wrap"));
    assert!(html_leg.contains("Legacy Paper (1999)"));
}
#[tokio::test]
async fn typst_notes_render_and_left_rail_percent_encodes_special_filenames() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "typst-demo", "t1", VerificationMode::Informal).unwrap();
    let (typ_name, typ_path) = crate::workspace::create_note(root, "t1", "paper.typ").unwrap();
    assert_eq!(typ_name, "paper.typ");
    assert!(typ_path.is_file());
    std::fs::write(
        root.join("threads/t1/notes/a+b#1.md"),
        "# Special\n\nBody.\n",
    )
    .unwrap();

    // Typst `#` code lines must not leak into Markdown context headings or open questions.
    std::fs::write(&typ_path, "= Main Paper\n#let x = 1\n// [? ignore]\n").unwrap();
    let ws = Workspace::load(root).unwrap();
    assert!(
        ws.threads["t1"]
            .notes
            .iter()
            .any(|n| n.slug == "paper.typ" && n.is_typ())
    );
    let ctx = crate::workspace_ops::render_thread_context(&ws, "t1", None).unwrap();
    assert!(!ctx.contains("#let x = 1"));

    let app = TestApp::local_edit(root);
    let html = app.get_ok("/t/t1/notes?file=paper.typ").await;
    assert!(
        html.contains("Compile Typst"),
        "missing Compile Typst button"
    );
    assert!(html.contains("Save .typ"), "missing Save .typ button");
    assert!(
        !html.contains(r#"data-mode-btn="split""#),
        "Typst manuscript must not render Markdown split toggle"
    );
    assert!(
        html.contains("/t/t1/notes?file=a%2Bb%231.md"),
        "left rail must percent-encode `+` and `#` in note query links"
    );
}
#[tokio::test]
async fn merge_head_returns_303_on_post_409_on_api_and_jobs_have_unique_ids_caps_and_auto_refresh()
{
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "p122", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);

    // 1. Monotonic `next_job_id` never collides even in a tight loop.
    let mut ids = std::collections::BTreeSet::new();
    for _ in 0..32 {
        assert!(ids.insert(next_job_id("check")));
    }

    // 2. Bounded job log buffer caps runaway lines while always preserving terminal `[done]`.
    let cap_id = next_job_id("cap");
    {
        let _guard = register_job(&app.state, cap_id.clone());
        for i in 0..(crate::web::state::MAX_JOB_LOG_LINES + 50) {
            append_job_line(&app.state, &cap_id, format!("line {i}"));
        }
        append_job_line(&app.state, &cap_id, "[done] ok".into());
        // While running, Lab manuscript view attaches the SSE job stream URL.
        let running_html = app
            .get_ok(&format!("/t/t1/notes?file=paper.tex&job={cap_id}"))
            .await;
        assert!(running_html.contains(&format!(
            r#"data-job-stream-url="/api/jobs/{cap_id}/stream""#
        )));
        assert!(!running_html.contains("Date.now() - openedAt >= 300"));
        assert!(is_job_running(&app.state, &cap_id));
    }
    // After JobFinishGuard drops: buffer is capped, terminal `[done]` is preserved, and job is no longer running.
    {
        let guard = lock_jobs(&app.state);
        let rec = &guard.1[&cap_id];
        assert!(rec.truncated);
        assert!(rec.lines.len() <= crate::web::state::MAX_JOB_LOG_LINES + 2);
        assert_eq!(rec.lines.last().map(String::as_str), Some("[done] ok"));
    }
    assert!(!is_job_running(&app.state, &cap_id));

    // 3. Invalid `{thread}` on `/t/{thread}/manuscript/verify` returns `400 Bad Request`.
    let bad_ms = app
        .post_form(
            "/t/bad%20thread/manuscript/verify",
            "csrf=test-csrf&file=paper.tex&driver=claude",
        )
        .await;
    assert_eq!(bad_ms.status(), StatusCode::BAD_REQUEST);

    // 4. Active job dedup redirects back to the existing `job_id`.
    let dedup_guard = try_claim_active_job(
        &app.state,
        "manuscript:t1/notes/paper.tex".into(),
        "manuscript-existing-1",
    )
    .unwrap();
    let dup_ms = app
        .post_form(
            "/t/t1/manuscript/verify",
            "csrf=test-csrf&file=paper.tex&driver=claude",
        )
        .await;
    assert_eq!(dup_ms.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        dup_ms
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/t/t1/notes?file=paper.tex&job=manuscript-existing-1")
    );
    drop(dedup_guard);

    // 5. During `MERGE_HEAD` with broken TOML:
    //    - Page GET and HTML form POST return `303 See Other` -> `/sync` (never `307` -> `405`).
    //    - Non-page prompt/drawer/modal/PDF/HTMX endpoints return `409 Conflict` (never `/sync` HTML).
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/MERGE_HEAD"), "0123456789abcdef\n").unwrap();
    fs::write(
        root.join("threads/t1/thread.toml"),
        "<<<<<<< HEAD\ntitle = \"A\"\n=======\ntitle = \"B\"\n>>>>>>> origin/main\n",
    )
    .unwrap();

    let post_lock = app
        .post_form("/t/t1/c/c1/lock-statement", "csrf=test-csrf&op=lock")
        .await;
    assert_eq!(post_lock.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        post_lock
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/sync")
    );

    for api_uri in [
        "/t/t1/c/c1/referee-prompt",
        "/t/t1/c/c1/context-prompt",
        "/t/t1/c/c1/fidelity-prompt",
        "/t/t1/c/c1/preview-drawer",
        "/t/t1/c/c1/signoff-modal",
        "/t/t1/signoff-modal",
        "/signoff-modal",
        "/t/t1/pdf/notes/paper.pdf",
        "/library/pdf/src1",
        "/library/src1/e/ex1/context-prompt",
        "/library/src1/e/ex1/preview-drawer",
        "/library/src1/preview-drawer",
    ] {
        assert_eq!(
            app.get_status(api_uri).await,
            StatusCode::CONFLICT,
            "GET {api_uri} during MERGE_HEAD must return 409 Conflict"
        );
    }
    let compile_resp = app
        .post_form("/t/t1/compile-pdf", "source=notes/paper.tex")
        .await;
    assert_eq!(compile_resp.status(), StatusCode::CONFLICT);
}
#[tokio::test]
async fn local_edit_sync_and_swarm_route_contracts() {
    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let tmp = tempdir().unwrap();
    let bare = tmp.path().join("remote.git");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    fs::create_dir_all(&bare).unwrap();
    fs::create_dir_all(&repo_a).unwrap();
    run_git(&bare, &["init", "--bare", "-b", "main"]);
    run_git(&repo_a, &["init", "-b", "main"]);
    run_git(&repo_a, &["config", "user.name", "Alice"]);
    run_git(&repo_a, &["config", "user.email", "alice@example.test"]);
    init_workspace(&repo_a, "sync-test", "t1", VerificationMode::Informal).unwrap();
    create_card(&repo_a, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    run_git(&repo_a, &["add", "."]);
    run_git(&repo_a, &["commit", "-m", "init"]);
    run_git(
        &repo_a,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    run_git(&repo_a, &["push", "-u", "origin", "main"]);

    run_git(
        tmp.path(),
        &["clone", bare.to_str().unwrap(), repo_b.to_str().unwrap()],
    );
    run_git(&repo_b, &["config", "user.name", "Bob"]);
    run_git(&repo_b, &["config", "user.email", "bob@example.test"]);

    let app_a = TestApp::local_edit(&repo_a);
    let ro_a = TestApp::read_only(&repo_a);
    assert_eq!(ro_a.get_status("/sync").await, StatusCode::NOT_FOUND);
    assert!(app_a.get_ok("/sync").await.contains("Sync"));

    // 1. POST /sync/check and clean POST /sync/run
    let chk = app_a.post_form("/sync/check", "csrf=test-csrf").await;
    assert_eq!(chk.status(), StatusCode::SEE_OTHER);
    let run_ok = app_a.post_form("/sync/run", "csrf=test-csrf").await;
    assert_eq!(run_ok.status(), StatusCode::SEE_OTHER);

    // 2. Divergent edits to notes/scratch.md -> conflict pause -> POST /sync/resolve
    fs::write(repo_b.join("threads/t1/notes/scratch.md"), "Remote line\n").unwrap();
    run_git(&repo_b, &["add", "threads/t1/notes/scratch.md"]);
    run_git(&repo_b, &["commit", "-m", "remote edit"]);
    run_git(&repo_b, &["push"]);

    fs::write(repo_a.join("threads/t1/notes/scratch.md"), "Local line\n").unwrap();
    run_git(&repo_a, &["add", "threads/t1/notes/scratch.md"]);
    run_git(&repo_a, &["commit", "-m", "local edit"]);

    let run_conflict = app_a.post_form("/sync/run", "csrf=test-csrf").await;
    assert_eq!(run_conflict.status(), StatusCode::SEE_OTHER);
    assert!(repo_a.join(".git/MERGE_HEAD").exists());

    let bad_side = app_a
        .post_form(
            "/sync/resolve",
            "csrf=test-csrf&path=threads/t1/notes/scratch.md&side=bogus",
        )
        .await;
    assert_eq!(bad_side.status(), StatusCode::BAD_REQUEST);

    let resolve_mine = app_a
        .post_form(
            "/sync/resolve",
            "csrf=test-csrf&path=threads/t1/notes/scratch.md&side=mine",
        )
        .await;
    assert_eq!(resolve_mine.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        fs::read_to_string(repo_a.join("threads/t1/notes/scratch.md")).unwrap(),
        "Local line\n"
    );

    // 3. POST /sync/abort clears MERGE_HEAD cleanly
    let abort = app_a.post_form("/sync/abort", "csrf=test-csrf").await;
    assert_eq!(abort.status(), StatusCode::SEE_OTHER);
    assert!(!repo_a.join(".git/MERGE_HEAD").exists());

    // 4. Swarm LocalEdit API contracts: dismiss, cancel, land, fidelity, discard, stream
    let dismiss = app_a.post_json("/api/swarm/dismiss", "{}").await;
    assert_eq!(dismiss.status(), StatusCode::OK);
    let dismiss_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(dismiss).await).unwrap();
    assert_eq!(dismiss_json["ok"], true);

    let cancel = app_a.post_json("/api/swarm/s1/cancel", "{}").await;
    assert_eq!(cancel.status(), StatusCode::BAD_REQUEST);
    let cancel_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(cancel).await).unwrap();
    assert!(cancel_json["error"].as_str().is_some());

    let land = app_a.post_json("/api/swarm/s1/land/t1/c1", "{}").await;
    assert_eq!(land.status(), StatusCode::CONFLICT);
    let land_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(land).await).unwrap();
    assert!(land_json["error"].as_str().is_some());

    let fid_bad_effort = app_a
        .post_json("/api/swarm/s1/fidelity/t1/c1", r#"{"effort":"extreme"}"#)
        .await;
    assert_eq!(fid_bad_effort.status(), StatusCode::BAD_REQUEST);
    let fid_missing = app_a.post_json("/api/swarm/s1/fidelity/t1/c1", "{}").await;
    assert_eq!(fid_missing.status(), StatusCode::BAD_REQUEST);

    let discard = app_a.post_json("/api/swarm/s1/discard/t1/c1", "{}").await;
    assert_eq!(discard.status(), StatusCode::BAD_REQUEST);
    let discard_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(discard).await).unwrap();
    assert!(discard_json["error"].as_str().is_some());

    assert_eq!(
        app_a.get_status("/api/swarm/s1/stream/t1/c1").await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app_a.get_status("/api/swarm/s1/stream/bad..slug/c1").await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn local_only_sync_commit_supports_default_and_custom_messages() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "local-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "First Claim", CardKind::Claim).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    for (k, v) in [("user.name", "Test User"), ("user.email", "t@example.com")] {
        assert!(
            std::process::Command::new("git")
                .args(["config", k, v])
                .current_dir(root)
                .status()
                .unwrap()
                .success()
        );
    }
    let app = TestApp::local_edit(root);

    // Local-only dirty repo shows enabled Commit local changes form with optional message input.
    let sync_dirty = app.get_ok("/sync?t=t1").await;
    assert!(sync_dirty.contains(r#"action="/sync/commit""#));
    assert!(sync_dirty.contains(r#"name="message""#));
    assert!(
        sync_dirty
            .contains(r#"<button type="submit" class="primary">Commit local changes</button>"#)
    );

    // Auto-generated commit message path (blank message).
    let r1 = app.post_form("/sync/commit", "csrf=test-csrf&t=t1").await;
    assert_eq!(r1.status(), StatusCode::SEE_OTHER);
    let log1 = std::process::Command::new("git")
        .args(["log", "-1", "--pretty=%s"])
        .current_dir(root)
        .output()
        .unwrap();
    let subj1 = String::from_utf8_lossy(&log1.stdout).trim().to_string();
    assert!(
        subj1.starts_with("init:"),
        "expected initial auto-generated commit message, got: {subj1:?}"
    );

    // Clean tree disables the button.
    let sync_clean = app.get_ok("/sync?t=t1").await;
    assert!(sync_clean.contains(
        r#"<button type="submit" class="primary" disabled>Commit local changes</button>"#
    ));
    assert!(sync_clean.contains("Committed"));

    // Custom commit message path.
    create_card(root, "t1", "c2", "Second Claim", CardKind::Claim).unwrap();
    let r2 = app
        .post_form(
            "/sync/commit",
            "csrf=test-csrf&t=t1&message=Record+second+claim+snapshot",
        )
        .await;
    assert_eq!(r2.status(), StatusCode::SEE_OTHER);
    let log2 = std::process::Command::new("git")
        .args(["log", "-1", "--pretty=%s"])
        .current_dir(root)
        .output()
        .unwrap();
    let subj2 = String::from_utf8_lossy(&log2.stdout).trim().to_string();
    assert_eq!(subj2, "Record second claim snapshot");
}

#[tokio::test]
async fn lab_asset_csp_cdn_revert_and_note_markdown() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "lab-sec", "t1", VerificationMode::Hybrid).unwrap();
    let figs = root.join("threads/t1/notes/figures");
    fs::create_dir_all(&figs).unwrap();
    let html_v1 =
        "<!doctype html><html><body><p>v1 https://arxiv.org/abs/2401.00001</p></body></html>";
    let html_v2 = "<!doctype html><html><body><p>v2</p></body></html>";
    let html_cdn = "<!doctype html><html><head>\n<script src=\"https://cdn.plot.ly/plotly.min.js\"></script>\n</head><body></body></html>";
    let svg_raw =
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"10\" height=\"10\"/></svg>";
    fs::write(figs.join("plot.html"), html_v1).unwrap();
    fs::write(figs.join("cdn.html"), html_cdn).unwrap();
    fs::write(figs.join("chart.svg"), svg_raw).unwrap();

    let app = TestApp::local_edit(root);

    // 1. Direct `.html` figure preserves strict sandbox CSP (not clobbered by middleware) and allows literal arXiv caption URLs.
    let r_html = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes/asset/plot.html")
                .header(header::HOST, &app.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_html.status(), StatusCode::OK);
    let csp_html = r_html
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp_html.contains("sandbox allow-scripts; default-src 'none'"));
    let body_html = String::from_utf8(
        r_html
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body_html.contains("v1 https://arxiv.org/abs/2401.00001"));

    // 2. Overwrite `plot.html` -> snapshot v2 -> revert restores v1.
    fs::write(figs.join("plot.html"), html_v2).unwrap();
    let _ = app.get_ok("/t/t1/notes/asset/plot.html").await;
    let r_rev = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/asset/revert")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"rel":"plot.html"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_rev.status(), StatusCode::OK);
    assert_eq!(fs::read_to_string(figs.join("plot.html")).unwrap(), html_v1);

    // 3. Blocked CDN resource renders diagnostic banner with exact line number & URL.
    let cdn_body = app.get_ok("/t/t1/notes/asset/cdn.html").await;
    assert!(cdn_body.contains("Offline CSP blocked external resource"));
    assert!(cdn_body.contains("Line 2:"));
    assert!(cdn_body.contains("https://cdn.plot.ly/plotly.min.js"));

    // 4. `.svg` figure enforces script-free sandbox CSP (no `allow-scripts`).
    let r_svg = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes/asset/chart.svg")
                .header(header::HOST, &app.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_svg.status(), StatusCode::OK);
    let csp_svg = r_svg
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp_svg.starts_with("sandbox; default-src 'none'"));
    assert!(!csp_svg.contains("allow-scripts"));

    // 5. Path traversal outside `notes/figures/` is rejected.
    let r_trav = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes/asset/..%2F..%2Fproject.toml")
                .header(header::HOST, &app.host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(
        r_trav.status(),
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
    ));

    // 6. Note Markdown renderer strips `+++` frontmatter, rewrites existing `.html` figure to
    //    sandboxed iframe, and emits non-iframe fallback for missing figures.
    let ws = Workspace::load(root).unwrap();
    let md = "+++\ntitle = \"T\"\nstatus = \"active\"\n+++\n\n![Good](figures/plot.html)\n\n![Missing](figures/nope.html)\n";
    let rendered = crate::markdown::render_note_markdown_in_workspace(md, &ws, "t1");
    assert!(!rendered.contains("status = \"active\""));
    assert!(rendered.contains(r#"<iframe sandbox="allow-scripts" referrerpolicy="no-referrer""#));
    assert!(rendered.contains("/t/t1/notes/asset/plot.html"));
    assert!(rendered.contains("Figure not found:"));
    assert!(!rendered.contains("/t/t1/notes/asset/nope.html"));

    // 7. CDN preflight avoids SVG XMLNS false positives and catches multi-line / ES-module loaders.
    assert!(
        crate::web::handlers::notes::find_blocked_external_resource(
            r#"<!doctype html><html><body><svg xmlns="http://www.w3.org/2000/svg"></svg><script>const src=[1,2];</script></body></html>"#
        )
        .is_none(),
        "inline SVG namespace + variable named src must not false-positive"
    );
    assert!(
        crate::web::handlers::notes::find_blocked_external_resource(
            "<script\n src=\"https://cdn.example/x.js\"></script>"
        )
        .is_some()
    );
    assert!(
        crate::web::handlers::notes::find_blocked_external_resource(
            r#"<script type="module">import * as d3 from "https://esm.sh/d3";</script>"#
        )
        .is_some()
    );
    assert!(
        crate::web::handlers::notes::find_blocked_external_resource(
            r#"<script src="//cdn.example/lib.js"></script>"#
        )
        .is_some()
    );

    // 8. `POST /t/{thread}/notes/status` rejects `.tex` notes and `..` thread traversal;
    //    `POST /t/t1/notes/save` with `Accept: application/json` returns `"sha256"`.
    let r_tex_st = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/status")
                .header(header::HOST, &app.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(r#"{"file":"paper.tex","status":"pruned"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tex_st.status(), StatusCode::BAD_REQUEST);

    let r_trav_st = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/%2e%2e/notes/status")
                .header(header::HOST, &app.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(r#"{"file":"scratch.md","status":"pruned"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_trav_st.status(), StatusCode::BAD_REQUEST);

    let scratch_sha =
        crate::merkle::sha256_bytes(&fs::read(root.join("threads/t1/notes/scratch.md")).unwrap());
    let r_save_json = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/save")
                .header(header::HOST, &app.host)
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(format!(
                    "csrf={}&file=scratch.md&expected_sha256={scratch_sha}&raw_text=Updated+scratch",
                    app.state.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_save_json.status(), StatusCode::OK);
    let save_body: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_save_json).await).unwrap();
    assert_eq!(
        save_body["sha256"].as_str(),
        Some(crate::merkle::sha256_bytes(b"Updated scratch").as_str())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn lab_script_run_sentinel_dedup_semaphore_and_board_cards_drawer() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "slice2", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c-active", "Active Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "c-old", "Archived Lemma", CardKind::Claim).unwrap();
    let old_path = root.join("threads/t1/cards/c-old.md");
    let old_raw = fs::read_to_string(&old_path).unwrap();
    fs::write(
        &old_path,
        old_raw.replace("lifecycle = \"active\"", "lifecycle = \"parked\""),
    )
    .unwrap();

    let scripts = root.join("threads/t1/notes/scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("spoof.sh"),
        "#!/bin/sh\necho '[done] fake stdout'\necho '[error] fake stderr' >&2\necho 'after spoof'\n",
    )
    .unwrap();
    fs::write(scripts.join("slow1.sh"), "#!/bin/sh\nsleep 4\n").unwrap();
    fs::write(scripts.join("slow2.sh"), "#!/bin/sh\nsleep 4\n").unwrap();
    fs::write(scripts.join("slow3.sh"), "#!/bin/sh\nsleep 4\n").unwrap();

    // 1. ReadOnly omits run button and returns 404 on POST /notes/scripts/run
    let ro = TestApp::read_only(root);
    let ro_notes = ro.get_ok("/t/t1/notes").await;
    assert!(!ro_notes.contains("id=\"lab-script-run-btn\""));
    let ro_post = ro
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/scripts/run")
                .header(header::HOST, &ro.host)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"rel":"spoof.sh"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_post.status(), StatusCode::NOT_FOUND);

    // 2. LocalEdit renders run button, Board Cards drawer, archivedCards, and ← Board breadcrumb
    let app = TestApp::local_edit(root);
    let notes_html = app.get_ok("/t/t1/notes").await;
    assert!(notes_html.contains("id=\"lab-script-run-btn\""));

    let board_html = app.get_ok("/t/t1/graph").await;
    assert!(board_html.contains("id=\"cb-cards-toggle\""));
    assert!(board_html.contains("id=\"cb-cards-drawer\""));
    assert!(board_html.contains("\"archivedCards\""));
    assert!(board_html.contains("c-old"));
    assert!(board_html.contains("\"isTodo\""));
    assert!(board_html.contains("\"isClean\""));
    assert!(board_html.contains("\"isSignoff\""));
    assert!(board_html.contains("\"isExternal\""));

    let card_html = app.get_ok("/t/t1/c/c-active/modal").await;
    assert!(card_html.contains(r#"href="/t/t1/graph?select=c-active""#));

    // 3. Static export emits relative archivedCards hrefs (no root-absolute `/t/...`)
    let ws = Workspace::load(root).unwrap();
    let eval = evaluate_workspace(&ws);
    let static_board = crate::web::views::render_graph_page(
        &ws,
        &ws.threads["t1"],
        &eval,
        crate::graph::GraphScope::Thread("t1"),
        None,
        crate::web::views::PageChrome::new(
            AccessMode::StaticExport {
                include_pdfs: false,
                include_notes: false,
            },
            "",
            crate::sync::SyncNavIndicator::Clean,
        ),
    );
    assert!(static_board.contains("../../../t/t1/c/c-old/index.html"));

    // 4. Child lines starting with `[done]`/`[error]` are prefixed so they never spoof SSE termination
    let r_spoof = app
        .post_json("/t/t1/notes/scripts/run", r#"{"rel":"spoof.sh"}"#)
        .await;
    assert_eq!(r_spoof.status(), StatusCode::ACCEPTED);
    let body_spoof: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_spoof).await).unwrap();
    let stream_url = body_spoof["stream_url"].as_str().unwrap().to_string();
    let mut sse_text = String::new();
    for _ in 0..40 {
        let resp = app.get(&stream_url).await;
        sse_text = TestApp::body_text(resp).await;
        if sse_text.contains("data: [done] exit=0") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        sse_text.contains("data:   [done] fake stdout"),
        "expected prefixed stdout line, got: {sse_text}"
    );
    assert!(
        sse_text.contains("data: [stderr] [error] fake stderr"),
        "expected prefixed stderr line, got: {sse_text}"
    );
    assert!(
        sse_text.contains("data:   after spoof"),
        "expected output after spoofed sentinel, got: {sse_text}"
    );
    assert!(sse_text.contains("data: [done] exit=0"));

    // 5. Dedup (409 on normalized `./slow1.sh`) + Semaphore(2) cap (429 on third concurrent script) + cancel
    let r1 = app
        .post_json("/t/t1/notes/scripts/run", r#"{"rel":"slow1.sh"}"#)
        .await;
    assert_eq!(r1.status(), StatusCode::ACCEPTED);
    let j1: serde_json::Value = serde_json::from_str(&TestApp::body_text(r1).await).unwrap();

    let r_dup = app
        .post_json("/t/t1/notes/scripts/run", r#"{"rel":"./slow1.sh"}"#)
        .await;
    assert_eq!(r_dup.status(), StatusCode::CONFLICT);

    let r2 = app
        .post_json("/t/t1/notes/scripts/run", r#"{"rel":"slow2.sh"}"#)
        .await;
    assert_eq!(r2.status(), StatusCode::ACCEPTED);
    let j2: serde_json::Value = serde_json::from_str(&TestApp::body_text(r2).await).unwrap();

    let r3 = app
        .post_json("/t/t1/notes/scripts/run", r#"{"rel":"slow3.sh"}"#)
        .await;
    assert_eq!(r3.status(), StatusCode::TOO_MANY_REQUESTS);

    let _ = app
        .post_json(j1["cancel_url"].as_str().unwrap(), "{}")
        .await;
    let _ = app
        .post_json(j2["cancel_url"].as_str().unwrap(), "{}")
        .await;
}

#[tokio::test]
async fn calm_lab_upload_ac_index_trail_meta_and_closure_brief() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "calm-lab", "t1", VerificationMode::Hybrid).unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Spectral bound\"\nkind = \"claim\"\n+++\n\n## Statement\n\n$\\lambda_2 > 0$.\n",
    )
    .unwrap();
    let trail_path = root.join("threads/t1/notes/explore-calm.md");
    let initial_trail = "+++\ntitle = \"Calm Trail\"\nstatus = \"active\"\nhunch = \"Initial hunch\"\ncustom_tag = \"keep-me\"\n+++\n\n## Setup\n\nSee [[c1]] and [probe](scripts/probe.py).\n\n## Open questions\n\n- [?] Does spectral gap persist?\n";
    fs::write(&trail_path, initial_trail).unwrap();
    fs::create_dir_all(root.join("threads/t1/notes/scripts")).unwrap();
    fs::write(
        root.join("threads/t1/notes/scripts/probe.py"),
        "print('ok')\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);

    // 1. Upload valid SVG (replace=0 creates diagram.svg, second upload creates diagram-2.svg).
    let svg_v1 = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"5\"/></svg>";
    let svg_v2 =
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"8\" height=\"8\"/></svg>";
    let up1 = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/asset/upload?name=diagram.svg")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(svg_v1.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up1.status(), StatusCode::OK);
    let up1_json: serde_json::Value = serde_json::from_str(&TestApp::body_text(up1).await).unwrap();
    assert_eq!(up1_json["ok"], true);
    assert_eq!(up1_json["rel"], "diagram.svg");

    let up2 = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/asset/upload?name=diagram.svg")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(svg_v2.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up2.status(), StatusCode::OK);
    let up2_json: serde_json::Value = serde_json::from_str(&TestApp::body_text(up2).await).unwrap();
    assert_eq!(up2_json["rel"], "diagram-2.svg");

    // 2. replace=1 snapshots previous revision before overwrite, so revert restores svg_v1.
    let up_rep = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/asset/upload?name=diagram.svg&replace=1")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(svg_v2.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up_rep.status(), StatusCode::OK);
    assert_eq!(
        fs::read(root.join("threads/t1/notes/figures/diagram.svg")).unwrap(),
        svg_v2
    );
    let rev = app
        .post_json("/t/t1/notes/asset/revert", r#"{"rel":"diagram.svg"}"#)
        .await;
    assert_eq!(rev.status(), StatusCode::OK);
    assert_eq!(
        fs::read(root.join("threads/t1/notes/figures/diagram.svg")).unwrap(),
        svg_v1
    );

    // 3. Upload rejects HTML referencing external CDN scripts.
    let bad_html = b"<html><script src=\"https://cdn.example/x.js\"></script></html>";
    let up_bad = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/notes/asset/upload?name=bad.html")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header("x-autocrank-csrf", &app.state.csrf_token)
                .body(Body::from(bad_html.as_slice()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up_bad.status(), StatusCode::BAD_REQUEST);

    // 4. Autocomplete index returns cards, figures, and scripts.
    let ac_txt = app.get_ok("/t/t1/notes/ac-index").await;
    let ac_json: serde_json::Value = serde_json::from_str(&ac_txt).unwrap();
    assert!(
        ac_json["cards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["slug"] == "c1")
    );
    assert!(
        ac_json["figures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rel"] == "diagram.svg")
    );
    assert!(
        ac_json["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["rel"] == "probe.py")
    );

    // 5. Trail meta update patches `hunch` while preserving unknown TOML key `custom_tag`.
    let sha = crate::merkle::sha256_bytes(initial_trail.as_bytes());
    let patch_body = serde_json::json!({
        "file": "explore-calm.md",
        "hunch": "Updated hunch",
        "expected_sha256": sha,
    })
    .to_string();
    let r_meta = app.post_json("/t/t1/notes/status", &patch_body).await;
    assert_eq!(r_meta.status(), StatusCode::OK);
    let updated = fs::read_to_string(&trail_path).unwrap();
    assert!(updated.contains("Updated hunch"));
    assert!(updated.contains("custom_tag = \"keep-me\""));

    // 6. Brief closure and questions modes return expected sections.
    let closure = app
        .get_ok("/t/t1/notes/brief?file=explore-calm.md&mode=closure")
        .await;
    assert!(closure.contains("Referenced Board cards:"));
    assert!(closure.contains("t1/c1"));
    let qs = app
        .get_ok("/t/t1/notes/brief?file=explore-calm.md&mode=questions")
        .await;
    assert!(qs.contains("Does spectral gap persist?"));
}
