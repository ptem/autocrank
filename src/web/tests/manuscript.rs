use super::*;
use crate::export::{assert_static_export_valid, export_static_site};
use crate::manuscript::{CardSyncState, inspect_manuscript, load_prose_stash};

fn seed_two_thread_ws(root: &std::path::Path) {
    init_workspace(root, "ms-test", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_thread(root, "t2", "Second thread", "", VerificationMode::Hybrid)
        .unwrap();
    create_card(root, "t1", "base-lemma", "Base Lemma", CardKind::Claim).unwrap();
    create_card(
        root,
        "t2",
        "cross-corollary",
        "Cross Corollary",
        CardKind::Claim,
    )
    .unwrap();
    // Wire cross-thread dependency t2/cross-corollary -> t1/base-lemma
    let p = root.join("threads/t2/cards/cross-corollary.md");
    let raw = std::fs::read_to_string(&p).unwrap();
    let updated = raw.replace("deps = []", r#"deps = ["t1/base-lemma"]"#);
    std::fs::write(&p, updated).unwrap();
}

#[tokio::test]
async fn manuscript_end_to_end_lifecycle_stash_sync_format_and_static_export() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_two_thread_ws(root);

    let app = TestApp::local_edit(root);

    // 1. Empty state renders create form in LocalEdit and read-only notice in ReadOnly.
    let empty_html = app.get_ok("/manuscript").await;
    assert!(empty_html.contains("Create first manuscript"));
    assert!(empty_html.contains(r#"action="/manuscript/new""#));

    let ro_app = TestApp::read_only(root);
    let ro_empty = ro_app.get_ok("/manuscript").await;
    assert!(!ro_empty.contains("method=\"post\""));
    assert!(ro_empty.contains("No manuscripts have been created"));

    // Static export with 0 manuscripts must still produce a valid /manuscript/index.html.
    let out_zero = dir.path().join("site-zero");
    export_static_site(root, &out_zero, false).unwrap();
    assert!(out_zero.join("manuscript/index.html").is_file());
    assert_static_export_valid(&out_zero);

    // 2. Create a new manuscript via POST /manuscript/new.
    let resp = app
        .post_form(
            "/manuscript/new",
            "csrf=test-csrf&title=Spectral+Bounds&slug=spectral-bounds&authors=A.+One%2CB.+Two&engine=tex",
        )
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/manuscript/spectral-bounds")
    );

    // Index now redirects to the first manuscript; detail page renders Calm Editorial UI.
    let idx_resp = app.get("/manuscript").await;
    assert_eq!(idx_resp.status(), StatusCode::SEE_OTHER);
    let page_html = app.get_ok("/manuscript/spectral-bounds").await;
    assert!(page_html.contains("Spectral Bounds"));
    assert!(page_html.contains(r#"id="ms-confirm-dialog""#));
    assert!(page_html.contains(r#"id="ms-compact-btn""#));

    // 3. Structure ops: add section, add subsection, place cross-thread cards, add & save prose,
    //    then delete prose with stash_prose=true and restore from stash.
    let r_sec = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"add_section","title":"Main Results"}"#,
        )
        .await;
    assert_eq!(r_sec.status(), StatusCode::OK);

    let r_sub = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"add_subsection","sec_id":"sec-2","title":"Proof Details"}"#,
        )
        .await;
    assert_eq!(r_sub.status(), StatusCode::OK);

    let r_c1 = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"place_card","container":"sec:sec-2","card_ref":"t1/base-lemma","mode":"full"}"#,
        )
        .await;
    assert_eq!(r_c1.status(), StatusCode::OK);

    let r_c2 = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"place_card","container":"sub:sec-2:sub-sec-2-1","card_ref":"t2/cross-corollary","mode":"full"}"#,
        )
        .await;
    assert_eq!(r_c2.status(), StatusCode::OK);

    // Save prose inline + verify 409 optimistic conflict guard.
    let r_prose_ok = app
        .post_json(
            "/manuscript/spectral-bounds/prose/save",
            r#"{"prose_id":"prose-intro","text":"We prove $x^2 \\ge 0$ for all $x \\in \\mathbb{R}$."}"#,
        )
        .await;
    assert_eq!(r_prose_ok.status(), StatusCode::OK);
    let prose_body: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_prose_ok).await).unwrap();
    assert_eq!(prose_body["ok"], true);
    let good_sha = prose_body["source_sha256"].as_str().unwrap().to_string();

    let r_prose_conflict = app
        .post_json(
            "/manuscript/spectral-bounds/prose/save",
            r#"{"prose_id":"prose-intro","text":"Stale write","expected_source_sha256":"000000000000"}"#,
        )
        .await;
    assert_eq!(r_prose_conflict.status(), StatusCode::CONFLICT);

    let r_prose_ok2 = app
        .post_json(
            "/manuscript/spectral-bounds/prose/save",
            &serde_json::json!({
                "prose_id": "prose-intro",
                "text": "Revised intro prose to stash later.",
                "expected_source_sha256": good_sha
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_prose_ok2.status(), StatusCode::OK);

    // Delete prose with stash_prose=true -> saved in stash.toml.
    let r_del_stash = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"delete_prose","container":"sec:sec-1","index":0,"stash_prose":true,"title":"Intro"}"#,
        )
        .await;
    assert_eq!(r_del_stash.status(), StatusCode::OK);
    let stash = load_prose_stash(root, "spectral-bounds").unwrap();
    assert_eq!(stash.entries.len(), 1);
    assert!(stash.entries[0].text.contains("Revised intro prose"));
    let stash_id = stash.entries[0].id.clone();

    // Restore from stash -> stash empties and prose reappears in paper.tex.
    let r_restore = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            &serde_json::json!({ "op": "restore_stash", "stash_id": stash_id }).to_string(),
        )
        .await;
    assert_eq!(r_restore.status(), StatusCode::OK);
    assert!(
        load_prose_stash(root, "spectral-bounds")
            .unwrap()
            .entries
            .is_empty()
    );
    let tex_after_restore =
        std::fs::read_to_string(root.join("manuscripts/spectral-bounds/paper.tex")).unwrap();
    assert!(tex_after_restore.contains("Revised intro prose"));

    // 4. Upstream card edit -> diff endpoint + clean sync + local conflict preservation.
    let card1 = root.join("threads/t1/cards/base-lemma.md");
    let c1_raw = std::fs::read_to_string(&card1).unwrap();
    std::fs::write(
        &card1,
        c1_raw.replace("## Proof", "Extra upstream statement detail.\n\n## Proof"),
    )
    .unwrap();

    let card2 = root.join("threads/t2/cards/cross-corollary.md");
    let c2_raw = std::fs::read_to_string(&card2).unwrap();
    std::fs::write(
        &card2,
        c2_raw.replace("## Proof", "Upstream corollary change.\n\n## Proof"),
    )
    .unwrap();

    // Edit card2 locally inside paper.tex so it becomes LocalConflict while card1 is CleanUpdate.
    let tex_path = root.join("manuscripts/spectral-bounds/paper.tex");
    let tex_raw = std::fs::read_to_string(&tex_path).unwrap();
    assert!(tex_raw.contains("\\begin{corollary}[Cross Corollary]"));
    let edited_tex = tex_raw.replace(
        "\\begin{corollary}[Cross Corollary]",
        "\\begin{corollary}[Cross Corollary Local Edit]",
    );
    std::fs::write(&tex_path, edited_tex).unwrap();

    let diff_html = app
        .get_ok("/manuscript/spectral-bounds/diff/t1/base-lemma?slot=t1%2Fbase-lemma%3Afull")
        .await;
    assert!(diff_html.contains("diff-view"));
    assert!(diff_html.contains("Accept upstream"));

    let r_sync_clean = app
        .post_json(
            "/manuscript/spectral-bounds/cards/sync",
            r#"{"action":"accept_all_clean"}"#,
        )
        .await;
    assert_eq!(r_sync_clean.status(), StatusCode::OK);
    let ws = Workspace::load(root).unwrap();
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, "spectral-bounds").unwrap();
    assert_eq!(
        insp.slots["t1/base-lemma:full"].state,
        CardSyncState::Synced
    );
    assert_eq!(
        insp.slots["t2/cross-corollary:full"].state,
        CardSyncState::LocalConflict
    );

    // 5. Formatting cascade: project setting + per-paper override.
    let r_proj_fmt = app
        .post_form(
            "/settings/manuscript-format",
            "csrf=test-csrf&scope=project&preset=article&font_size=12pt&eq_numbering=leqno&thm_numbering=global&bib_style=plain",
        )
        .await;
    assert_eq!(r_proj_fmt.status(), StatusCode::OK);
    let proj_toml = std::fs::read_to_string(root.join("project.toml")).unwrap();
    assert!(proj_toml.contains("[manuscript_format]"));
    assert!(proj_toml.contains("preset = \"article\""));

    let r_paper_fmt = app
        .post_form(
            "/manuscript/spectral-bounds/format",
            "csrf=test-csrf&preset=amsart&font_size=11pt&eq_numbering=reqno&thm_numbering=section&bib_style=amsalpha",
        )
        .await;
    assert_eq!(r_paper_fmt.status(), StatusCode::SEE_OTHER);
    let tex_after_fmt = std::fs::read_to_string(&tex_path).unwrap();
    assert!(tex_after_fmt.contains("\\documentclass[11pt,reqno]{amsart}"));

    // 6. Fake compiled PDF + ReadOnly check + static export (include_pdfs = false still copies paper.pdf).
    std::fs::write(
        root.join("manuscripts/spectral-bounds/paper.pdf"),
        b"%PDF-1.4\n% minimal\n%%EOF\n",
    )
    .unwrap();
    let pdf_resp = ro_app.get("/manuscript/spectral-bounds/pdf").await;
    assert_eq!(pdf_resp.status(), StatusCode::OK);

    let ro_page = ro_app.get_ok("/manuscript/spectral-bounds").await;
    assert!(!ro_page.contains("method=\"post\""));
    assert!(!ro_page.contains("data-ms-open-format"));
    assert!(!ro_page.contains("ms-confirm-dialog"));

    let out_one = dir.path().join("site-one");
    let stats = export_static_site(root, &out_one, false).unwrap();
    assert!(out_one.join("manuscript/index.html").is_file());
    assert!(
        out_one
            .join("manuscript/spectral-bounds/index.html")
            .is_file()
    );
    assert!(
        out_one
            .join("manuscript/spectral-bounds/paper.pdf")
            .is_file()
    );
    assert!(stats.pdfs >= 1);
    assert_static_export_valid(&out_one);
}
