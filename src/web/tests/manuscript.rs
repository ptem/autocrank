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
    assert!(page_html.contains(r#"id="ms-raw-card-dialog""#));
    assert!(page_html.contains(r#"id="ms-density-seg""#));
    assert!(page_html.contains("ms-grip-svg"));
    assert!(!page_html.contains("&#8942;"));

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

    // Drag-reorder sections (move sec-2 + its child sub-sec-2-1 above sec-1, then back) and verify order in paper.toml.
    let r_drag_sec = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"drag_move_section","index":1,"target_index":0}"#,
        )
        .await;
    assert_eq!(r_drag_sec.status(), StatusCode::OK);
    let m_swapped = crate::manuscript::load_paper_manifest(root, "spectral-bounds").unwrap();
    assert_eq!(m_swapped.sections[0].id, "sec-2");
    assert_eq!(m_swapped.sections[0].level, 1);
    assert_eq!(m_swapped.sections[1].id, "sub-sec-2-1");
    assert_eq!(m_swapped.sections[1].level, 2);
    assert_eq!(m_swapped.sections[2].id, "sec-1");
    let r_drag_sec_back = app
        .post_json(
            "/manuscript/spectral-bounds/structure",
            r#"{"op":"drag_move_section","index":0,"target_index":3}"#,
        )
        .await;
    assert_eq!(r_drag_sec_back.status(), StatusCode::OK);
    let m_restored = crate::manuscript::load_paper_manifest(root, "spectral-bounds").unwrap();
    assert_eq!(m_restored.sections[0].id, "sec-1");
    assert_eq!(m_restored.sections[1].id, "sec-2");
    assert_eq!(m_restored.sections[2].id, "sub-sec-2-1");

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

    // 5b. Raw TeX edit inside a synced card block requires explicit confirmation modal before saving,
    //     and once acknowledged records LocalOverride without mutating threads/ card files.
    let card1_before = std::fs::read_to_string(&card1).unwrap();
    let tweaked_raw = tex_after_fmt.replace(
        "Extra upstream statement detail.",
        "Polished local paper phrasing.",
    );
    assert_ne!(tweaked_raw, tex_after_fmt);
    let r_raw_warn = app
        .post_json(
            "/manuscript/spectral-bounds/source/save",
            &serde_json::json!({ "raw_text": tweaked_raw }).to_string(),
        )
        .await;
    assert_eq!(r_raw_warn.status(), StatusCode::OK);
    let warn_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_raw_warn).await).unwrap();
    assert_eq!(warn_json["ok"], false);
    assert_eq!(warn_json["needs_confirmation"], true);
    assert_eq!(warn_json["modified_cards"][0]["card_ref"], "t1/base-lemma");
    // File on disk must remain untouched until user confirms.
    assert_eq!(std::fs::read_to_string(&tex_path).unwrap(), tex_after_fmt);

    let r_raw_ack = app
        .post_json(
            "/manuscript/spectral-bounds/source/save",
            &serde_json::json!({ "raw_text": tweaked_raw, "acknowledge_card_edits": true })
                .to_string(),
        )
        .await;
    assert_eq!(r_raw_ack.status(), StatusCode::OK);
    let ack_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_raw_ack).await).unwrap();
    assert_eq!(ack_json["ok"], true);
    assert_eq!(std::fs::read_to_string(&card1).unwrap(), card1_before);
    let ws_after_raw = Workspace::load(root).unwrap();
    let ws_eval_raw = evaluate_workspace(&ws_after_raw);
    let insp_raw = inspect_manuscript(&ws_after_raw, &ws_eval_raw, "spectral-bounds").unwrap();
    assert_eq!(
        insp_raw.slots["t1/base-lemma:full"].state,
        CardSyncState::LocalOverride
    );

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

#[tokio::test]
async fn manuscript_three_level_headings_split_promote_demote_and_legacy_migration() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_two_thread_ws(root);
    let app = TestApp::local_edit(root);

    let resp = app
        .post_form(
            "/manuscript/new",
            "csrf=test-csrf&title=Hierarchy+Test&slug=hier-paper&engine=tex",
        )
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // Place 2 cards into sec-1 (after prose-intro), then split_heading at index 2 -> trailing card moves into new level-2 subsection.
    let _ = app
        .post_json(
            "/manuscript/hier-paper/structure",
            r#"{"op":"place_card","container":"sec:sec-1","card_ref":"t1/base-lemma","mode":"full"}"#,
        )
        .await;
    let _ = app
        .post_json(
            "/manuscript/hier-paper/structure",
            r#"{"op":"place_card","container":"sec:sec-1","card_ref":"t2/cross-corollary","mode":"full"}"#,
        )
        .await;

    let r_split = app
        .post_json(
            "/manuscript/hier-paper/structure",
            r#"{"op":"split_heading","container":"sec:sec-1","index":2,"level":2,"title":"Split Subsection"}"#,
        )
        .await;
    assert_eq!(r_split.status(), StatusCode::OK);
    let split_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_split).await).unwrap();
    let sub_id = split_json["focus_sec_id"].as_str().unwrap().to_string();

    let m1 = crate::manuscript::load_paper_manifest(root, "hier-paper").unwrap();
    assert_eq!(m1.sections.len(), 2);
    assert_eq!(m1.sections[0].items.len(), 2);
    assert_eq!(m1.sections[1].id, sub_id);
    assert_eq!(m1.sections[1].level, 2);
    assert_eq!(m1.sections[1].items.len(), 1);

    // Add a level-3 child subsubsection under the subsection and verify \subsubsection in paper.tex.
    let r_child = app
        .post_json(
            "/manuscript/hier-paper/structure",
            &serde_json::json!({
                "op": "add_child_heading",
                "sec_id": sub_id,
                "level": 3,
                "title": "Deep Detail"
            })
            .to_string(),
        )
        .await;
    assert_eq!(r_child.status(), StatusCode::OK);
    let child_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_child).await).unwrap();
    let subsub_id = child_json["focus_sec_id"].as_str().unwrap().to_string();

    let tex1 = std::fs::read_to_string(root.join("manuscripts/hier-paper/paper.tex")).unwrap();
    assert!(tex1.contains("\\subsection{Split Subsection}"));
    assert!(tex1.contains("\\subsubsection{Deep Detail}"));

    // Promote the level-2 subsection -> becomes level 1, cascading its level-3 child to level 2.
    let r_prom = app
        .post_json(
            "/manuscript/hier-paper/structure",
            &serde_json::json!({ "op": "promote_heading", "sec_id": sub_id }).to_string(),
        )
        .await;
    assert_eq!(r_prom.status(), StatusCode::OK);
    let m2 = crate::manuscript::load_paper_manifest(root, "hier-paper").unwrap();
    assert_eq!(m2.sections[1].level, 1);
    assert_eq!(m2.sections[2].id, subsub_id);
    assert_eq!(m2.sections[2].level, 2);

    // Demote it back -> becomes level 2, cascading its level-2 child back to level 3.
    let r_dem = app
        .post_json(
            "/manuscript/hier-paper/structure",
            &serde_json::json!({ "op": "demote_heading", "sec_id": sub_id }).to_string(),
        )
        .await;
    assert_eq!(r_dem.status(), StatusCode::OK);
    let m3 = crate::manuscript::load_paper_manifest(root, "hier-paper").unwrap();
    assert_eq!(m3.sections[1].level, 2);
    assert_eq!(m3.sections[2].level, 3);
    // Max depth is 3, so demoting sec[1] again is blocked cleanly.
    let metas = m3.heading_metas();
    assert!(!metas[1].can_demote);
    assert_eq!(metas[2].number, "1.1.1");

    // Verify legacy [[sections.subsections]] TOML loads and flattens transparently.
    let legacy_toml = r#"
title = "Legacy Paper"
engine = "tex"

[[sections]]
id = "sec-1"
title = "Intro"

[[sections.subsections]]
id = "sub-1"
title = "Old Sub"
"#;
    let mut legacy: crate::manuscript::PaperManifest = toml::from_str(legacy_toml).unwrap();
    legacy.normalize_headings();
    assert_eq!(legacy.sections.len(), 2);
    assert_eq!(legacy.sections[0].level, 1);
    assert_eq!(legacy.sections[1].id, "sub-1");
    assert_eq!(legacy.sections[1].level, 2);
    assert!(legacy.sections[0].subsections.is_empty());
}

#[tokio::test]
async fn manuscript_and_workspace_gerby_export_preserves_append_only_tags_and_verified_only() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_two_thread_ws(root);
    create_card(
        root,
        "t1",
        "setup-def",
        "Setup Definition",
        CardKind::Definition,
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let resp = app
        .post_form(
            "/manuscript/new",
            "csrf=test-csrf&title=Gerby+Paper&slug=gerby-paper&authors=A.+One&engine=tex",
        )
        .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    for card_ref in ["t1/setup-def", "t1/base-lemma"] {
        let r = app
            .post_json(
                "/manuscript/gerby-paper/structure",
                &serde_json::json!({
                    "op": "place_card",
                    "container": "sec:sec-1",
                    "card_ref": card_ref,
                    "mode": "full"
                })
                .to_string(),
            )
            .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    // 1. Export via POST /manuscript/gerby-paper/export-gerby
    let r_exp = app
        .post_json(
            "/manuscript/gerby-paper/export-gerby",
            r#"{"verified_only":false}"#,
        )
        .await;
    assert_eq!(r_exp.status(), StatusCode::OK);
    let exp_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_exp).await).unwrap();
    assert_eq!(exp_json["ok"], true);
    assert_eq!(exp_json["stats"]["cards_exported"], 2);
    assert_eq!(exp_json["stats"]["newly_minted_tags"], 3); // chapter + 2 cards

    let gerby_dir = root.join("manuscripts/gerby-paper/gerby");
    assert!(gerby_dir.join("document.tex").is_file());
    assert!(gerby_dir.join("preamble.tex").is_file());
    assert!(gerby_dir.join("tags/tags").is_file());
    let chap1 = std::fs::read_to_string(gerby_dir.join("chapters/01-sec-1.tex")).unwrap();
    assert!(!chap1.contains("% autocrank:"));
    assert!(chap1.contains(r"\label{definition-t1-setup-def}"));
    assert!(chap1.contains(r"\label{lemma-t1-base-lemma}"));

    let tags_v1 = std::fs::read_to_string(gerby_dir.join("tags/tags")).unwrap();
    assert!(tags_v1.contains("0000,chapter-sec-1\n"));
    assert!(tags_v1.contains("0001,definition-t1-setup-def\n"));
    assert!(tags_v1.contains("0002,lemma-t1-base-lemma\n"));

    // 2. Add another card and re-export: existing 4-char tags stay identical and only the new card mints 0003.
    let _ = app
        .post_json(
            "/manuscript/gerby-paper/structure",
            r#"{"op":"place_card","container":"sec:sec-1","card_ref":"t2/cross-corollary","mode":"full"}"#,
        )
        .await;
    let r_exp2 = app
        .post_json(
            "/manuscript/gerby-paper/export-gerby",
            r#"{"verified_only":false}"#,
        )
        .await;
    assert_eq!(r_exp2.status(), StatusCode::OK);
    let exp2_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_exp2).await).unwrap();
    assert_eq!(exp2_json["stats"]["newly_minted_tags"], 1);
    assert_eq!(exp2_json["stats"]["total_tags"], 4);
    let tags_v2 = std::fs::read_to_string(gerby_dir.join("tags/tags")).unwrap();
    assert!(tags_v2.starts_with(&tags_v1));
    assert!(tags_v2.contains("0003,corollary-t2-cross-corollary\n"));

    // 3. Re-export with verified_only=true skips unverified claims, keeps definitions, and never deletes minted tags.
    let r_exp3 = app
        .post_json(
            "/manuscript/gerby-paper/export-gerby",
            r#"{"verified_only":true}"#,
        )
        .await;
    assert_eq!(r_exp3.status(), StatusCode::OK);
    let exp3_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(r_exp3).await).unwrap();
    assert_eq!(exp3_json["stats"]["cards_exported"], 1);
    assert_eq!(exp3_json["stats"]["cards_skipped_unverified"], 2);
    assert_eq!(exp3_json["stats"]["total_tags"], 4);
    assert_eq!(
        std::fs::read_to_string(gerby_dir.join("tags/tags")).unwrap(),
        tags_v2
    );

    // 4. Whole-workspace Gerby export orders threads topologically (t1 before t2).
    let ws_out = dir.path().join("gerby-ws");
    let ws = Workspace::load(root).unwrap();
    let ws_eval = evaluate_workspace(&ws);
    let ws_stats =
        crate::manuscript::export_workspace_to_gerby(&ws, &ws_eval, &ws_out, false).unwrap();
    assert_eq!(ws_stats.chapters, 2);
    assert_eq!(ws_stats.cards_exported, 3);
    let ws_doc = std::fs::read_to_string(ws_out.join("document.tex")).unwrap();
    let pos_t1 = ws_doc.find(r"\input{chapters/01-t1}").unwrap();
    let pos_t2 = ws_doc.find(r"\input{chapters/02-t2}").unwrap();
    assert!(pos_t1 < pos_t2);
}

#[tokio::test]
async fn manuscript_slot_audits_modal_and_async_streaming() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_two_thread_ws(root);

    // Register POSIX stub drivers in local drivers.toml so tests run cleanly in pure Nix sandboxes.
    std::fs::write(
        root.join("drivers.toml"),
        r#"[drivers.stub-fid]
kind = "cli"
cmd = ["sh", "-c", "cat >/dev/null; printf '```autocrank-fidelity\nVERDICT: EQUIVALENT\nCHANGES: none\nABSTAIN_REASON: none\nSUMMARY: Equivalent statement.\n```\n'"]
stdin_prompt = true

[drivers.stub-proof]
kind = "cli"
cmd = ["sh", "-c", "cat >/dev/null; printf '```autocrank-slot-proof\nVERDICT: PASS\nFINDINGS: none\nABSTAIN_REASON: none\nSUMMARY: Sound proof.\n```\n'"]
stdin_prompt = true
"#,
    )
    .unwrap();

    let app = TestApp::local_edit(root);
    let ro_app = TestApp::read_only(root);

    // 1. Create manuscript via Notes preset seeded with thread `t1`.
    let r_new = app
        .post_form(
            "/manuscript/new",
            "csrf=test-csrf&title=Audit+Paper&slug=audit-paper&engine=tex&preset=notes&seed_thread=t1",
        )
        .await;
    assert_eq!(r_new.status(), StatusCode::SEE_OTHER);

    // Quiet-when-clean: verbatim Synced slabs must NOT render `.ms-slot-audit-bar`.
    let clean_html = app.get_ok("/manuscript/audit-paper").await;
    assert!(!clean_html.contains("ms-slot-audit-bar"));
    assert!(clean_html.contains("ms-ref-report-modal"));
    assert!(clean_html.contains(r#"name="model""#));
    assert!(clean_html.contains(r#"name="effort""#));

    // ReadOnly keeps #ms-ref-report-modal; StaticExport omits it cleanly.
    let ro_html = ro_app.get_ok("/manuscript/audit-paper").await;
    assert!(ro_html.contains("ms-ref-report-modal"));
    let static_dir = dir.path().join("static-audit-export");
    export_static_site(root, &static_dir, false).unwrap();
    let static_html =
        std::fs::read_to_string(static_dir.join("manuscript/audit-paper/index.html")).unwrap();
    assert!(!static_html.contains("ms-ref-report-modal"));

    // 2. Lazy slot editor fragment loads on demand in LocalEdit and is unregistered in ReadOnly.
    let ed_html = app
        .get_ok("/manuscript/audit-paper/slot/editor?slot=t1%2Fbase-lemma%3Afull")
        .await;
    assert!(ed_html.contains("ms-slab-editor"));
    assert!(ed_html.contains(r#"data-ms-slot-stmt="t1/base-lemma:full""#));
    assert_eq!(
        ro_app
            .get("/manuscript/audit-paper/slot/editor?slot=t1%2Fbase-lemma%3Afull")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // 3. Edit a slot's local wording + env + display_title + backing atomically in one POST ->
    //    `.ms-slot-audit-bar` appears with Check statement + Audit proof and no false LocalConflict!
    let r_edit = app
        .post_json(
            "/manuscript/audit-paper/slot/edit",
            r#"{"slot":"t1/base-lemma:full","statement":"Adapted base lemma statement.","proof":"Adapted base lemma proof.","env":"proposition","display_title":"Adapted Base","backing":["t2/main-theorem"]}"#,
        )
        .await;
    assert_eq!(r_edit.status(), StatusCode::OK);
    let m_after_edit = crate::manuscript::load_paper_manifest(root, "audit-paper").unwrap();
    let placed_item = m_after_edit
        .sections
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|it| it.effective_slot_id().as_deref() == Some("t1/base-lemma:full"))
        .expect("slot present in manifest");
    match placed_item {
        crate::manuscript::PaperItem::Card {
            env,
            display_title,
            backing,
            ..
        } => {
            assert_eq!(*env, crate::manuscript::CardEnvKind::Proposition);
            assert_eq!(display_title.as_deref(), Some("Adapted Base"));
            assert_eq!(backing, &vec!["t2/main-theorem".to_string()]);
        }
        _ => panic!("expected card item"),
    }
    let ws_after = crate::workspace::Workspace::load(root).unwrap();
    let ev_after = crate::merkle::evaluate_workspace(&ws_after);
    let insp_after = inspect_manuscript(&ws_after, &ev_after, "audit-paper").unwrap();
    assert_eq!(
        insp_after.slots["t1/base-lemma:full"].state,
        CardSyncState::LocalOverride,
        "combined wording + env/title edit on a synced slot should stay LocalOverride, not LocalConflict"
    );

    let mod_html = app.get_ok("/manuscript/audit-paper").await;
    assert!(mod_html.contains("ms-slot-audit-bar"));
    assert!(mod_html.contains(r#"data-ms-slot-fidelity="t1/base-lemma:full""#));
    assert!(mod_html.contains(r#"data-ms-slot-proof="t1/base-lemma:full""#));

    // 3. Launch async Statement Fidelity & Proof Audit via stub drivers and verify persisted receipts + modal API!
    let req_fid = axum::http::Request::builder()
        .method("POST")
        .uri("/manuscript/audit-paper/slot/fidelity")
        .header(axum::http::header::HOST, &app.host)
        .header(axum::http::header::ORIGIN, format!("http://{}", app.host))
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header("x-autocrank-csrf", "test-csrf")
        .header("x-autocrank-async", "1")
        .body(axum::body::Body::from(
            "csrf=test-csrf&slot=t1/base-lemma:full&driver=stub-fid&effort=low",
        ))
        .unwrap();
    let resp_fid = app.router.clone().oneshot(req_fid).await.unwrap();
    assert_eq!(resp_fid.status(), StatusCode::OK);
    let fid_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(resp_fid).await).unwrap();
    assert_eq!(fid_json["ok"], true);
    assert!(
        fid_json["job_id"]
            .as_str()
            .unwrap()
            .starts_with("ms-fidelity-")
    );

    let req_prf = axum::http::Request::builder()
        .method("POST")
        .uri("/manuscript/audit-paper/slot/audit-proof")
        .header(axum::http::header::HOST, &app.host)
        .header(axum::http::header::ORIGIN, format!("http://{}", app.host))
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header("x-autocrank-csrf", "test-csrf")
        .header("x-autocrank-async", "1")
        .body(axum::body::Body::from(
            "csrf=test-csrf&slot=t1/base-lemma:full&driver=stub-proof&effort=low",
        ))
        .unwrap();
    let resp_prf = app.router.clone().oneshot(req_prf).await.unwrap();
    assert_eq!(resp_prf.status(), StatusCode::OK);

    // Wait briefly for both background POSIX stub jobs to write `.evidence/_manuscripts/_slots/audit-paper.json`.
    let mut both_done = false;
    for _ in 0..40 {
        let recs = crate::manuscript::load_manuscript_slot_receipts(root, "audit-paper");
        if let Some(ev) = recs.slots.get("t1/base-lemma:full")
            && ev.statement_fidelity.is_some()
            && ev.proof_audit.is_some()
        {
            both_done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        both_done,
        "slot fidelity and proof audit jobs should finish and write receipts"
    );

    // 4. ReadOnly audit-report endpoint serves modal-ready JSON for fidelity, proof, and seam!
    let rep_fid = ro_app
        .get_json("/manuscript/audit-paper/audit-report?kind=fidelity&slot=t1/base-lemma:full")
        .await;
    assert_eq!(rep_fid["passes"][0]["verdict"], "EQUIVALENT");
    assert!(
        rep_fid["modal_title"]
            .as_str()
            .unwrap()
            .contains("Statement fidelity")
    );

    let rep_prf = ro_app
        .get_json("/manuscript/audit-paper/audit-report?kind=proof&slot=t1/base-lemma:full")
        .await;
    assert_eq!(rep_prf["passes"][0]["verdict"], "PASS");
    assert!(
        rep_prf["modal_title"]
            .as_str()
            .unwrap()
            .contains("Proof audit")
    );

    let rep_seam = ro_app
        .get_json("/manuscript/audit-paper/audit-report?kind=seam")
        .await;
    assert_eq!(rep_seam["governing_heading"], "NOT RUN");
}

#[tokio::test]
async fn oversized_manuscript_gates_seam_audit_tab_only_and_clears_via_settings() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "cap-ui", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "base-lemma", "Base lemma", CardKind::Claim).unwrap();
    let card_path = root.join("threads/t1/cards/base-lemma.md");
    let raw_card = std::fs::read_to_string(&card_path).unwrap();
    let expanded_card = raw_card.replace(
        "## Statement",
        &format!(
            "## Statement\n\n{}\n\n## Proof\n\n{}\n\n%% original",
            "Let $X$ be a compact Hausdorff space with continuous map $f : X \\to X$. ".repeat(4),
            "By compactness and continuity of $f$, the image $f(X)$ is compact and closed. "
                .repeat(4),
        ),
    );
    std::fs::write(&card_path, expanded_card).unwrap();

    // Configure a low workspace cap so this manuscript exceeds it.
    let mut ws = Workspace::load(root).unwrap();
    ws.config.manuscript_char_cap = Some(120);
    crate::settings::save_project_config(root, &ws.config).unwrap();

    let app = TestApp::local_edit(root);
    let create_resp = app
        .post_form(
            "/manuscript/new",
            "csrf=test-csrf&title=Big+Paper&slug=big-paper&authors=Author&engine=tex&seed_thread=t1",
        )
        .await;
    assert_eq!(create_resp.status(), StatusCode::SEE_OTHER);

    let html = app.get_ok("/manuscript/big-paper").await;

    // Extract the Checks panel and Seam Audit panel separately.
    let checks_start = html.find(r#"data-ms-rpanel="checks""#).unwrap();
    let seam_start = html.find(r#"data-ms-rpanel="seam""#).unwrap();
    let export_start = html.find(r#"data-ms-rpanel="export""#).unwrap();
    let checks_panel = &html[checks_start..seam_start];
    let seam_panel = &html[seam_start..export_start];

    assert!(
        !checks_panel.contains("oversized_manuscript"),
        "Checks tab must not show oversized_manuscript as an offline precheck blocker"
    );
    assert!(
        seam_panel.contains("SEAM GATE") && seam_panel.contains("oversized_manuscript"),
        "Seam Audit tab must surface oversized_manuscript gate"
    );
    assert!(
        seam_panel.contains(r#"data-settings-open="drivers""#),
        "Seam Audit gate should offer one-click link to Settings -> Drivers & Sync"
    );
    assert!(
        seam_panel.contains(r#"<button type="submit" class="btn" disabled"#),
        "Run seam audit button should be disabled while over the configured cap"
    );

    // Setting repo-local cap to `0` (unlimited) via Settings clears the gate on reload.
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/settings/local")
        .header(axum::http::header::HOST, &app.host)
        .header(axum::http::header::ORIGIN, format!("http://{}", app.host))
        .header("x-autocrank-csrf", "test-csrf")
        .header(axum::http::header::ACCEPT, "application/json")
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from(
            "thread=t1&scope=repo&section=drivers&manuscript_char_cap=0",
        ))
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let html_unlim = app.get_ok("/manuscript/big-paper").await;
    let seam_start2 = html_unlim.find(r#"data-ms-rpanel="seam""#).unwrap();
    let export_start2 = html_unlim.find(r#"data-ms-rpanel="export""#).unwrap();
    let seam_panel2 = &html_unlim[seam_start2..export_start2];
    assert!(
        !seam_panel2.contains("oversized_manuscript"),
        "Unlimited cap should clear the Seam Audit gate"
    );
    assert!(
        seam_panel2.contains("unlimited"),
        "Seam Audit pane should show unlimited cap state"
    );
    assert!(
        seam_panel2.contains(r#"<button type="submit" class="btn">Run seam audit</button>"#),
        "Run seam audit button should be enabled when unlimited"
    );
}
