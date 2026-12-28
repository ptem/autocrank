use super::*;

#[tokio::test]
async fn csrf_and_readonly_boundaries_are_enforced() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    // 1. LocalEdit rejects POST without CSRF token
    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "secret-token-123".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&st));

    let req = Request::builder()
        .method("POST")
        .uri("/t/t1/cards/new")
        .header("host", "127.0.0.1:8765")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("csrf=wrong&slug=c2&title=Claim2"))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 2. Cross-origin POST is rejected even with valid CSRF token
    let req2 = Request::builder()
        .method("POST")
        .uri("/t/t1/cards/new")
        .header("host", "127.0.0.1:8765")
        .header("origin", "https://evil.example")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("csrf=secret-token-123&slug=c2&title=Claim2"))
        .unwrap();
    let resp2 = app.clone().oneshot(req2).await.unwrap();
    assert_eq!(resp2.status(), StatusCode::FORBIDDEN);

    // 3. ReadOnly mode omits mutating & runs routes completely
    let ro_st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec![],
    ));
    let ro_app = build_router(ro_st);
    let req3 = Request::builder()
        .method("GET")
        .uri("/sync?t=t1")
        .body(Body::empty())
        .unwrap();
    let resp3 = ro_app.clone().oneshot(req3).await.unwrap();
    assert_eq!(resp3.status(), StatusCode::NOT_FOUND);

    // Retired /runs route also returns 404 and read-only queue does not link to /runs
    let req3b = Request::builder()
        .method("GET")
        .uri("/t/t1/runs")
        .body(Body::empty())
        .unwrap();
    let resp3b = ro_app.clone().oneshot(req3b).await.unwrap();
    assert_eq!(resp3b.status(), StatusCode::NOT_FOUND);
    let req4 = Request::builder()
        .method("GET")
        .uri("/t/t1")
        .body(Body::empty())
        .unwrap();
    let resp4 = ro_app.clone().oneshot(req4).await.unwrap();
    assert_eq!(resp4.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        resp4
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/t/t1/graph")
    );
    let req4b = Request::builder()
        .method("GET")
        .uri("/t/t1/graph")
        .body(Body::empty())
        .unwrap();
    let resp4b = ro_app.clone().oneshot(req4b).await.unwrap();
    assert_eq!(resp4b.status(), StatusCode::OK);
    let body = resp4b.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains("Claim 1"));
    assert!(!html.contains("/runs"));

    // 4. Vendored offline assets & inline PDF route
    for (uri, expected_ct) in [
        ("/favicon.svg", "image/svg+xml"),
        ("/assets/favicon-32.png", "image/png"),
        ("/apple-touch-icon.png", "image/png"),
        ("/assets/katex.min.js", "application/javascript"),
        ("/assets/katex.min.css", "text/css"),
        ("/assets/fonts/KaTeX_Main-Regular.woff2", "font/woff2"),
    ] {
        let r = ro_app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "asset failed: {uri}");
        let ct = r
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.contains(expected_ct), "unexpected ct for {uri}: {ct}");
    }
    for (js_name, _) in crate::web::assets::APP_JS_FILES {
        let uri = format!("/assets/js/{js_name}");
        let r = ro_app
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "JS asset failed: {uri}");
        let ct = r
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            ct.contains("application/javascript"),
            "unexpected ct for {uri}: {ct}"
        );
    }

    fs::write(
        dir.path().join("threads/t1/notes/sample.pdf"),
        b"%PDF-1.4\n",
    )
    .unwrap();
    let pdf_resp = ro_app
        .oneshot(
            Request::builder()
                .uri("/t/t1/pdf/notes/sample.pdf")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    assert_eq!(
        pdf_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/pdf"
    );
    assert_eq!(
        pdf_resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
        "inline"
    );

    // 5. Async check execution redirects immediately with a job id and persists receipt
    fs::write(
        dir.path().join("threads/t1/checks/ok.sh"),
        "#!/bin/sh\necho ok\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim 1\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nTrue.\n",
    )
    .unwrap();
    let req5 = Request::builder()
        .method("POST")
        .uri("/t/t1/c/c1/run-check")
        .header("host", "127.0.0.1:8765")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("csrf=secret-token-123&check_id=ok"))
        .unwrap();
    let resp5 = app.oneshot(req5).await.unwrap();
    assert_eq!(resp5.status(), StatusCode::SEE_OTHER);
    let loc = resp5
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        loc.starts_with("/t/t1/c/c1?job=check-"),
        "unexpected redirect: {loc}"
    );
    // Wait for the spawned check task to persist `.evidence/t1/c1.json`
    assert!(
        wait_for_file(
            &dir.path().join(".evidence/t1/c1.json"),
            std::time::Duration::from_secs(5),
        )
        .await
    );
}
#[tokio::test]
async fn offline_contract_and_html_invariants_hold_across_pages() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(
        dir.path(),
        "t1",
        "c1",
        "Spectral gap claim",
        CardKind::Claim,
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/conventions.toml"),
        "[symbols.lap]\nsymbol = '$\\mathcal{L}_G$'\ndefinition = 'Normalized Laplacian'\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Spectral gap claim\"\nconventions = [\"lap\"]\n+++\n\n## Statement\n\n$\\lambda_1(\\mathcal{L}_G) > 0$.\n\n## Proof\n\nDirect bound.\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/notes/draft.tex"),
        "\\begin{document}\nUncompiled draft without a PDF file yet.\n\\end{document}\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("threads/t1/formal")).unwrap();
    fs::write(
        dir.path().join("threads/t1/formal/Proof.lean"),
        "theorem ok : True := trivial\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/cards/c-tex-uncompiled.md"),
        "+++\ntitle = \"Uncompiled TeX proof\"\nproof_file = \"notes/draft.tex\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nSee proof file.\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("threads/t1/cards/c-lean-proof.md"),
        "+++\ntitle = \"Lean proof file\"\nproof_file = \"formal/Proof.lean\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nSee Lean.\n",
    )
    .unwrap();
    let pdf_src = dir.path().join("book.pdf");
    fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
    crate::library::add_local_pdf(
        dir.path(),
        &pdf_src,
        Some("Book (1990)"),
        Some("book-1990"),
        false,
    )
    .await
    .unwrap();
    crate::library::create_excerpt(
        dir.path(),
        "book-1990",
        "Theorem 1",
        Some("1"),
        Some(1),
        ExcerptStatus::OcrUnverified,
    )
    .unwrap();

    // Embedded CSS must never pull external stylesheets or fonts
    let css_lower = assets::APP_CSS.to_ascii_lowercase();
    assert!(
        !css_lower.contains("http://") && !css_lower.contains("https://"),
        "assets/app.css must remain 100% offline (no external URLs)"
    );

    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    crate::workspace::create_dead_end_card(
        dir.path(),
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Dead Approach",
            approach: "Attempted direct bound.",
            obstruction: "Fails on boundary case.",
            revisit_when: Some("If stronger bound holds"),
            targets: vec!["c1".into()],
            explicit_slug: Some("dead-approach"),
            ..Default::default()
        },
    )
    .unwrap();

    let pages = [
        "/t/t1/graph",
        "/graph",
        "/t/t1/c/c1/modal",
        "/t/t1/c/c-tex-uncompiled/modal",
        "/t/t1/c/c-lean-proof/modal",
        "/t/t1/c/dead-approach/modal",
        "/t/t1/notes",
        "/t/t1/notes?file=draft.tex",
        "/t/t1/ledger",
        "/stats?t=t1",
        "/library",
        "/library/book-1990",
        "/library/book-1990/e/theorem-1",
        "/settings?t=t1",
        "/sync?t=t1",
    ];

    let mut saw_tex_uncompiled = false;
    let mut saw_lean_proof = false;
    for uri in pages {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "page failed: {uri}");
        let html = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        let lower = html.to_ascii_lowercase();

        // 1. Offline asset contract: zero external <script src="http..."> or <link href="http...">
        assert!(
            !lower.contains(r#"<script src="http"#)
                && !lower.contains(r#"<link rel="stylesheet" href="http"#),
            "external CDN asset leaked on {uri}"
        );

        // 1b. Strict inline-script invariant: zero executable inline <script> elements on any
        // rendered page; every <script> must either load a local asset via src="..." with an
        // empty body or carry type="application/json" data.
        if !uri.ends_with("/modal") {
            assert!(
                lower.contains(r#"<meta name="color-scheme""#),
                "missing <meta name=\"color-scheme\"> on {uri}"
            );
        }
        let mut s_pos = 0usize;
        while let Some(rel) = lower[s_pos..].find("<script") {
            let start = s_pos + rel;
            let after_name = lower.as_bytes().get(start + 7).copied();
            if !matches!(after_name, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
                s_pos = start + 7;
                continue;
            }
            let open_end = lower[start..]
                .find('>')
                .map(|o| start + o)
                .unwrap_or_else(|| panic!("unclosed <script> tag on {uri}"));
            let close_start = lower[open_end + 1..]
                .find("</script>")
                .map(|o| open_end + 1 + o)
                .unwrap_or_else(|| panic!("missing </script> closing tag on {uri}"));
            let close_end = close_start + "</script>".len();
            let full_elem = &html[start..close_end];
            let open_tag_lower = &lower[start..=open_end];
            let inner = &html[open_end + 1..close_start];
            let is_local_src = open_tag_lower.contains("src=")
                && inner.trim().is_empty()
                && !open_tag_lower.contains("http://")
                && !open_tag_lower.contains("https://");
            let is_json_data = open_tag_lower.contains(r#"type="application/json""#);
            assert!(
                is_local_src || is_json_data,
                "unexpected inline <script> on {uri}: {full_elem}"
            );
            s_pos = close_end;
        }

        // 2. Valid inline nesting: no <p> inside <summary class="conv-summary">
        for seg in html.split(r#"class="conv-summary""#).skip(1) {
            let sum_inner = seg.split("</summary>").next().unwrap_or("");
            assert!(
                !sum_inner.contains("<p>"),
                "invalid <p> inside .conv-summary on {uri}: {sum_inner}"
            );
        }

        // 2b. Landmark & navigation semantics: every full page has `<main>`, `<h1>`, and
        // `aria-current="page"` on the active topbar link, with decorative wordmark SVG hidden.
        if !uri.ends_with("/modal") {
            assert!(
                html.contains("<main ") && html.contains("</main>"),
                "missing <main> landmark on {uri}"
            );
            assert!(html.contains("<h1"), "missing <h1> heading on {uri}");
            assert_eq!(
                html.matches(r#"aria-current="page""#).count(),
                1,
                "expected exactly one aria-current=\"page\" active nav link on {uri}"
            );
            assert!(
                html.contains(r#"<svg class="brand-logo" aria-hidden="true""#),
                "brand wordmark SVG inside labeled <a> must be aria-hidden on {uri}"
            );
        }

        // 3. Every internal <iframe src="/..."> or data-pdf-src="/..." must resolve to HTTP 200
        let mut rest = html.as_str();
        while let Some(idx) = rest.find("<iframe ") {
            let tag_end = rest[idx..].find('>').map_or(rest.len(), |e| idx + e);
            let tag = &rest[idx..tag_end];
            for attr in [r#"src=""#, r#"data-pdf-src=""#] {
                if let Some(sidx) = tag.find(attr) {
                    let after = &tag[sidx + attr.len()..];
                    if let Some(qend) = after.find('"') {
                        let raw_src = &after[..qend];
                        let clean_src = raw_src.split('#').next().unwrap_or(raw_src);
                        if clean_src.starts_with('/') {
                            let ir = app
                                .clone()
                                .oneshot(
                                    Request::builder()
                                        .uri(clean_src)
                                        .header("host", "127.0.0.1:8765")
                                        .body(Body::empty())
                                        .unwrap(),
                                )
                                .await
                                .unwrap();
                            assert_eq!(
                                ir.status(),
                                StatusCode::OK,
                                "broken iframe `{raw_src}` on page `{uri}`"
                            );
                        }
                    }
                }
            }
            rest = &rest[tag_end..];
        }
        if uri == "/t/t1/c/c-tex-uncompiled/modal" {
            saw_tex_uncompiled = true;
            assert!(html.contains("class=\"pdf-drawer-empty"));
            assert!(!html.contains("<iframe "));
        }
        if uri == "/t/t1/c/c-lean-proof/modal" {
            saw_lean_proof = true;
            assert!(!html.contains("class=\"pdf-drawer"));
            assert!(!html.contains("<iframe "));
        }
    }
    assert!(
        saw_tex_uncompiled,
        "missing /t/t1/c/c-tex-uncompiled/modal check"
    );
    assert!(saw_lean_proof, "missing /t/t1/c/c-lean-proof/modal check");
}
#[test]
fn css_custom_properties_all_resolve() {
    let mut stripped = String::with_capacity(assets::APP_CSS.len());
    let mut rest = assets::APP_CSS;
    while let Some(start) = rest.find("/*") {
        stripped.push_str(&rest[..start]);
        rest = match rest[start + 2..].find("*/") {
            Some(end) => &rest[start + 2 + end + 2..],
            None => "",
        };
    }
    stripped.push_str(rest);

    let mut defined = std::collections::BTreeSet::new();
    let bytes = stripped.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'-' {
            let prev_ok =
                i == 0 || bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b'{' | b';');
            if prev_ok {
                let mut j = i + 2;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b'_')
                {
                    j += 1;
                }
                let mut k = j;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if j > i + 2 && k < bytes.len() && bytes[k] == b':' {
                    defined.insert(stripped[i..j].to_string());
                    i = k + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    assert!(
        defined.contains("--mono"),
        "expected --mono declared in :root"
    );
    assert!(
        !stripped.contains("var(--text)"),
        "var(--text) must be replaced with var(--fg)"
    );

    let js_runtime_vars: std::collections::BTreeSet<&str> =
        ["--crank-dur", "--crank-delay", "--crank-iters"]
            .into_iter()
            .collect();
    let mut undefined = std::collections::BTreeSet::new();
    let mut scan = stripped.as_str();
    while let Some(pos) = scan.find("var(--") {
        let after = &scan[pos + 4..];
        let name_len = after
            .bytes()
            .take_while(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            .count();
        let name = &after[..name_len];
        if !defined.contains(name) && !js_runtime_vars.contains(name) {
            undefined.insert(name.to_string());
        }
        scan = &after[name_len..];
    }
    assert!(
        undefined.is_empty(),
        "undefined CSS custom property reference(s) in assets/app.css: {undefined:?}"
    );
}
#[tokio::test]
async fn readonly_mode_strips_post_forms_and_rejects_every_mutating_route() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    crate::workspace::create_dead_end_card(
        dir.path(),
        "t1",
        crate::workspace::DeadEndCardSpec {
            title: "Dead Approach",
            approach: "Attempted direct bound.",
            obstruction: "Fails on boundary case.",
            targets: vec!["c1".into()],
            explicit_slug: Some("dead-approach"),
            ..Default::default()
        },
    )
    .unwrap();
    let pdf_src = dir.path().join("book.pdf");
    fs::write(&pdf_src, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n").unwrap();
    crate::library::add_local_pdf(
        dir.path(),
        &pdf_src,
        Some("Book (1990)"),
        Some("book-1990"),
        false,
    )
    .await
    .unwrap();
    crate::library::create_excerpt(
        dir.path(),
        "book-1990",
        "Theorem 1",
        Some("1"),
        Some(1),
        ExcerptStatus::OcrUnverified,
    )
    .unwrap();

    let ro_st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec![],
    ));
    let ro_app = build_router(ro_st);

    // 1. Zero `<form method="post"` or `hx-post=` rendered on any read-only page or fragment
    for uri in [
        "/t/t1/notes",
        "/t/t1/ledger",
        "/library",
        "/library/book-1990",
        "/library/book-1990/e/theorem-1",
        "/graph",
        "/t/t1/graph",
        "/signoff-modal",
        "/t/t1/signoff-modal",
        "/t/t1/c/c1/signoff-modal",
        "/t/t1/c/c1/preview-drawer",
        "/t/t1/c/c1/modal",
        "/t/t1/c/dead-approach/modal",
        "/library/book-1990/preview-drawer",
        "/library/book-1990/e/theorem-1/preview-drawer",
        "/t/t1/c/c1/diff",
        "/graph/map",
        "/t/t1/inspector-drawer",
        "/manuscript",
    ] {
        let resp = ro_app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "ro page failed: {uri}");
        let html = String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap()
        .to_ascii_lowercase();
        assert!(
            !html.contains(r#"method="post""#),
            "read-only page `{uri}` unexpectedly rendered a POST form"
        );
        assert!(
            !html.contains("hx-post="),
            "read-only page `{uri}` unexpectedly rendered an hx-post action"
        );
        assert!(
            !html.contains(r#"href="/settings"#),
            "read-only page `{uri}` unexpectedly rendered a Settings link"
        );
    }

    // ReadOnly smoke-checks for root redirect, /api/version, and static assets
    let r_root = ro_app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r_root.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        r_root
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/t/t1/graph")
    );
    // Zero-card thread lands in Lab (`/t/{slug}/notes`) instead of an empty Board
    let empty_dir = tempdir().unwrap();
    init_workspace(
        empty_dir.path(),
        "empty-lab",
        "t0",
        VerificationMode::Informal,
    )
    .unwrap();
    let empty_app = TestApp::local_edit(empty_dir.path());
    let r_empty_root = empty_app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header("host", "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_empty_root.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        r_empty_root
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/t/t0/notes")
    );
    let r_ver = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/version")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ver.status(), StatusCode::OK);
    let ver_body = TestApp::body_text(r_ver).await;
    assert_eq!(ver_body.len(), 16);
    assert!(ver_body.bytes().all(|b| b.is_ascii_hexdigit()));
    for asset_uri in ["/assets/app.css", "/assets/auto-render.min.js"] {
        let r_asset = ro_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(asset_uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_asset.status(),
            StatusCode::OK,
            "asset failed: {asset_uri}"
        );
        assert!(
            !r_asset
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty(),
            "asset `{asset_uri}` was empty"
        );
    }

    // 2. Every LocalEdit route (GET and POST) from the single-source table is unregistered in ReadOnly
    let specs = local_edit_route_specs();
    assert!(
        specs.len() >= 57,
        "expected full LocalEdit route table (got {} entries)",
        specs.len()
    );
    for (pattern, method) in specs {
        let uri = materialize_route_path(pattern);
        let mut req = Request::builder().method(method.clone()).uri(&uri);
        let body = if method == Method::POST {
            req = req.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            Body::from("csrf=")
        } else {
            Body::empty()
        };
        let resp = ro_app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        assert!(
            matches!(
                resp.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "LocalEdit route `{method} {pattern}` (`{uri}`) was mounted in ReadOnly mode (got {})",
            resp.status()
        );
    }
}
#[tokio::test]
async fn readonly_hardening_blocks_outbound_proxies_checks_hosts_and_sets_headers() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec!["127.0.0.1:8765".into(), "math.example.com".into()],
    ));
    let app = build_router(st);

    // 1. Disallowed Host rejected with 403
    let bad_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1")
                .header(header::HOST, "evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

    // 2. Allowed --allow-host succeeds and emits CSP + nosniff + SAMEORIGIN + same-origin Referrer-Policy
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library")
                .header(header::HOST, "math.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(
        ok_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        ok_resp
            .headers()
            .get(header::X_FRAME_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("SAMEORIGIN")
    );
    assert_eq!(
        ok_resp
            .headers()
            .get(header::REFERRER_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("same-origin")
    );
    let csp = ok_resp
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("frame-src 'self'"));
    let lib_html = String::from_utf8(
        ok_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!lib_html.contains("leansearch.net"));
    assert!(!lib_html.contains("data-lib-search-mode"));
    assert!(!lib_html.contains("arXiv theorem matches"));

    // 3. Outbound theorem-search / preview-arxiv endpoints are removed entirely (returns 404, no outbound proxy)
    let proxy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/preview-arxiv?id=2412.04241")
                .header(header::HOST, "math.example.com:443")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proxy_resp.status(), StatusCode::NOT_FOUND);
    let proxy_html = String::from_utf8(
        proxy_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!proxy_html.contains("arxiv.org/abs/2412.04241"));

    // LocalEdit /library also exposes local-only search (zero theorem search UI or ?thm= proxy)
    let local_app = build_router(Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    )));
    let local_resp = local_app
        .oneshot(
            Request::builder()
                .uri("/library?thm=cheeger")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(local_resp.status(), StatusCode::OK);
    let local_lib_html = String::from_utf8(
        local_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!local_lib_html.contains("leansearch.net"));
    assert!(!local_lib_html.contains("data-lib-search-mode"));
    assert!(!local_lib_html.contains("arXiv theorem matches"));

    // 4. /sync and /sync/run are omitted at the router boundary in ReadOnly mode
    let sync_get = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/sync")
                .header(header::HOST, "math.example.com:443")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sync_get.status(), StatusCode::NOT_FOUND);
    let sync_post = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/sync/run")
                .header(header::HOST, "math.example.com:443")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf="))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(
        sync_post.status(),
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
    ));
}
#[tokio::test]
async fn local_edit_refuses_non_loopback_and_views_block_xss_injections() {
    // 1. Non-loopback LocalEdit refused; ReadOnly and IPv6 loopback allowed.
    assert!(validate_serve_bind_policy("0.0.0.0", AccessMode::LocalEdit).is_err());
    assert!(validate_serve_bind_policy("::", AccessMode::LocalEdit).is_err());
    assert!(validate_serve_bind_policy("192.168.1.5", AccessMode::LocalEdit).is_err());
    assert!(validate_serve_bind_policy("0.0.0.0", AccessMode::ReadOnly).is_ok());
    assert!(validate_serve_bind_policy("::", AccessMode::ReadOnly).is_ok());
    assert!(validate_serve_bind_policy("127.0.0.1", AccessMode::LocalEdit).is_ok());
    assert!(validate_serve_bind_policy("::1", AccessMode::LocalEdit).is_ok());
    assert!(validate_serve_bind_policy("[::1]", AccessMode::LocalEdit).is_ok());
    assert!(validate_serve_bind_policy("localhost", AccessMode::LocalEdit).is_ok());
    assert!(is_host_allowed(&["[::1]:8765".into()], "[::1]:8765"));
    assert!(is_host_allowed(&["localhost:80".into()], "localhost"));
    assert!(is_host_allowed(
        &["math.example.com:443".into()],
        "math.example.com"
    ));

    // 2. /sync local-only view escapes hostile branch names into data-copy-cmd (no onclick).
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "xss-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    let ws = Workspace::load(root).unwrap();
    let td = &ws.threads["t1"];
    let hostile_status = crate::sync::SyncStatus {
        git_missing: false,
        is_git_repo: true,
        has_origin: false,
        branch: Some("feat'><img src=x onerror=alert(1)>".into()),
        default_branch: Some("main".into()),
        origin_url: None,
        origin_display: None,
        origin_transport: None,
        git_user_name: None,
        git_user_email: None,
        has_remote_branch: false,
        ahead_count: 0,
        behind_count: 0,
        default_behind_count: 0,
        unpushed_commits: Vec::new(),
        incoming_commits: Vec::new(),
        default_incoming_commits: Vec::new(),
        latest_remote_commit: None,
        overlap_paths: Vec::new(),
        last_fetch_unix: None,
        in_merge_conflict: false,
        paused_pull_only: false,
        conflicts: Vec::new(),
        dirty_paths: Vec::new(),
        skipped_paths: Vec::new(),
    };
    let eff = crate::settings::load_effective_settings(&ws);
    let sync_html = views::render_sync_page(
        Some((&ws, td)),
        "xss-demo",
        &eff,
        &hostile_status,
        &[],
        &[],
        None,
        None,
        None,
        false,
        "tok",
    );
    assert!(
        !sync_html.contains("onclick='copySyncCmd"),
        "sync view must not use single-quoted onclick JS interpolation"
    );
    assert!(
        !sync_html.contains("<img src=x onerror=alert(1)>"),
        "hostile branch name must be HTML-escaped in /sync"
    );
    assert!(sync_html.contains("data-copy-cmd="));

    // 3. ?job= with newline/quote payload is escaped in Notes, legacy /t/t1/c/c1 strips ?job=
    //    on redirect, and invalid Library slugs fail closed with 400 Bad Request.
    let state = Arc::new(AppState::new(
        root.to_path_buf(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(state);
    let legacy_job_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1?job=bad%22%0Aalert(1)//")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(legacy_job_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        legacy_job_resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/t/t1/graph?card=c1")
    );
    let notes_job_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes?file=scratch.md&job=bad%22%0Aalert(1)//")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(notes_job_resp.status(), StatusCode::OK);
    let notes_job_html = String::from_utf8(
        notes_job_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!notes_job_html.contains("\nalert(1)"));
    assert!(!notes_job_html.contains("<script>"));
    assert!(
        notes_job_html
            .contains(r#"data-job-stream-url="/api/jobs/bad%22%0Aalert%281%29%2F%2F/stream""#)
    );

    let bad_lib = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/bad'slug")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_lib.status(), StatusCode::BAD_REQUEST);
}
#[tokio::test]
async fn all_local_edit_post_routes_enforce_csrf_origin_referer_and_host_headers() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "sec", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);

    let post_specs: Vec<&'static str> = local_edit_route_specs()
        .into_iter()
        .filter_map(|(path, method)| (method == Method::POST).then_some(path))
        .collect();
    assert_eq!(
        post_specs.len(),
        94,
        "update sample_post_payload when adding or removing LocalEdit POST routes"
    );

    for pattern in &post_specs {
        let uri = materialize_route_path(pattern);

        // (a) Wrong CSRF token -> 403
        let (ct_bad, body_bad) = sample_post_payload(pattern, "wrong-csrf");
        let r_bad_csrf = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header(header::HOST, &app.host)
                    .header(header::ORIGIN, format!("http://{}", app.host))
                    .header("x-autocrank-csrf", "wrong-csrf")
                    .header(header::CONTENT_TYPE, ct_bad)
                    .body(Body::from(body_bad))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_bad_csrf.status(),
            StatusCode::FORBIDDEN,
            "POST {pattern} accepted wrong CSRF token"
        );

        // (b) Missing CSRF token -> 403
        let (ct_empty, body_empty) = sample_post_payload(pattern, "");
        let r_no_csrf = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header(header::HOST, &app.host)
                    .header(header::ORIGIN, format!("http://{}", app.host))
                    .header(header::CONTENT_TYPE, ct_empty)
                    .body(Body::from(body_empty))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_no_csrf.status(),
            StatusCode::FORBIDDEN,
            "POST {pattern} accepted missing CSRF token"
        );

        // (c) Cross-origin Origin -> 403 even with valid CSRF
        let (ct_ok, body_ok) = sample_post_payload(pattern, "test-csrf");
        let r_bad_origin = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header(header::HOST, &app.host)
                    .header(header::ORIGIN, "https://evil.example")
                    .header("x-autocrank-csrf", "test-csrf")
                    .header(header::CONTENT_TYPE, ct_ok)
                    .body(Body::from(body_ok.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_bad_origin.status(),
            StatusCode::FORBIDDEN,
            "POST {pattern} accepted cross-origin Origin"
        );

        // (d) Cross-origin Referer without Origin -> 403 even with valid CSRF
        let r_bad_ref = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header(header::HOST, &app.host)
                    .header(header::REFERER, "https://evil.example/csrf")
                    .header("x-autocrank-csrf", "test-csrf")
                    .header(header::CONTENT_TYPE, ct_ok)
                    .body(Body::from(body_ok))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_bad_ref.status(),
            StatusCode::FORBIDDEN,
            "POST {pattern} accepted cross-origin Referer"
        );
    }

    // Fail-closed Host / Origin / Referer edge cases: missing Host, Origin: null, non-ASCII headers.
    let r_no_host_get = app
        .router
        .clone()
        .oneshot(Request::builder().uri("/t/t1").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(r_no_host_get.status(), StatusCode::FORBIDDEN);

    let r_null_origin = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/dismiss")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, "null")
                .header("x-autocrank-csrf", "test-csrf")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_null_origin.status(), StatusCode::FORBIDDEN);

    let mut bad_host_hdrs = HeaderMap::new();
    bad_host_hdrs.insert(
        header::HOST,
        HeaderValue::from_bytes(b"127.0.0.1:\xff").unwrap(),
    );
    assert_eq!(
        validate_host_header(&app.state.allowed_hosts, &bad_host_hdrs)
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );

    let mut bad_origin_hdrs = HeaderMap::new();
    bad_origin_hdrs.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8765"));
    bad_origin_hdrs.insert(
        header::ORIGIN,
        HeaderValue::from_bytes(b"http://127.0.0.1:8765/\xff").unwrap(),
    );
    bad_origin_hdrs.insert("x-autocrank-csrf", HeaderValue::from_static("test-csrf"));
    assert_eq!(
        verify_mutation(&app.state, &bad_origin_hdrs, None)
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );

    let mut bad_ref_hdrs = HeaderMap::new();
    bad_ref_hdrs.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8765"));
    bad_ref_hdrs.insert(
        header::REFERER,
        HeaderValue::from_bytes(b"http://127.0.0.1:8765/\xff").unwrap(),
    );
    bad_ref_hdrs.insert("x-autocrank-csrf", HeaderValue::from_static("test-csrf"));
    assert_eq!(
        verify_mutation(&app.state, &bad_ref_hdrs, None)
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );

    let mut good_ref_hdrs = HeaderMap::new();
    good_ref_hdrs.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8765"));
    good_ref_hdrs.insert(
        header::REFERER,
        HeaderValue::from_static("http://127.0.0.1:8765/t/t1/c/c1"),
    );
    good_ref_hdrs.insert("x-autocrank-csrf", HeaderValue::from_static("test-csrf"));
    assert!(verify_mutation(&app.state, &good_ref_hdrs, None).is_ok());

    // Host/port matching edge cases: default ports, IPv6 bracketed hosts, mismatched ports.
    let bare_allowed = vec!["math.example.com".to_string()];
    assert!(is_host_allowed(&bare_allowed, "math.example.com"));
    assert!(is_host_allowed(&bare_allowed, "math.example.com:80"));
    assert!(is_host_allowed(&bare_allowed, "math.example.com:443"));
    assert!(!is_host_allowed(&bare_allowed, "math.example.com:8765"));

    let port80_allowed = vec!["math.example.com:80".to_string()];
    assert!(is_host_allowed(&port80_allowed, "math.example.com"));
    assert!(!is_host_allowed(&port80_allowed, "math.example.com:443"));

    let ipv6_allowed = vec!["[::1]:8765".to_string()];
    assert!(is_host_allowed(&ipv6_allowed, "[::1]:8765"));
    assert!(!is_host_allowed(&ipv6_allowed, "[::1]"));
    assert!(!is_host_allowed(&ipv6_allowed, "[::1]:9999"));
}
#[tokio::test]
async fn katex_diff_exclusions_ctrl_s_save_scoping_and_focus_rings() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ux-p127", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    fs::write(
        root.join("threads/t1/notes/draft.tex"),
        "\\documentclass{article}\n\\begin{document}Hi\\end{document}\n",
    )
    .unwrap();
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

    // 1. KaTeX auto-render excludes raw diff views; Ctrl/Cmd+S targets `data-save-form="1"` only.
    let board_html = app.get_ok("/t/t1/graph").await;
    let core_js = crate::web::assets::app_js("core.js").unwrap();
    assert!(board_html.contains(&format!(
        r#"src="{}""#,
        crate::web::assets::app_js_url("core.js", AccessMode::LocalEdit)
    )));
    assert!(core_js.contains(
        "ignoredClasses: [\"diff-view\", \"sync-diff-code\", \"lib-tex-diff\", \"ac-math-skip\", \"katex\"]"
    ));
    assert!(core_js.contains("form[data-save-form=\"1\"]"));
    let modal_html = app.get_ok("/t/t1/c/c1/modal").await;
    assert!(modal_html.contains("data-cm-card=\"t1/c1\""));
    assert!(!modal_html.contains("action=\"/t/t1/c/c1/lock-statement\" data-save-form=\"1\""));

    // 2. Notes, Library, Ledger, and Settings save forms carry `data-save-form="1"`,
    //    while destructive reset/remove forms do not.
    let notes_md = app.get_ok("/t/t1/notes?file=scratch.md").await;
    assert!(notes_md.contains("action=\"/t/t1/notes/save\""));
    assert!(notes_md.contains("data-save-form=\"1\""));
    let notes_tex = app.get_ok("/t/t1/notes?file=draft.tex").await;
    assert!(
        notes_tex
            .contains("action=\"/t/t1/notes/save\" class=\"ws-editor-col\" data-save-form=\"1\"")
    );

    let lib_ex = app.get_ok("/library/p1/e/theorem-1").await;
    assert!(lib_ex.contains(r#"data-lib-root="1""#));
    assert!(lib_ex.contains(r#"id="autocrank-library-data""#));
    let lib_reader_js = app.get_ok("/assets/js/library-reader.js").await;
    assert!(lib_reader_js.contains(r#"data-save-form="1""#));

    let ledger = app.get_ok("/t/t1/ledger").await;
    assert!(
        ledger
            .contains("id=\"conv-edit-form\" class=\"form-stack conv-form\" data-save-form=\"1\"")
    );
    assert!(
        ledger.contains("id=\"conv-new-form\" class=\"form-stack conv-form\" data-save-form=\"1\"")
    );

    let settings_local = app.get_ok("/settings?t=t1&section=local").await;
    assert!(settings_local.contains(
        "<form id=\"settings-local-form\" method=\"post\" action=\"/settings/local\" data-save-form=\"1\" data-no-dirty=\"1\""
    ));
    assert!(!settings_local.contains("action=\"/settings/driver\" data-save-form=\"1\""));
    let settings_ws = app.get_ok("/settings?t=t1&section=workspace").await;
    assert!(settings_ws.contains(
        "<form method=\"post\" action=\"/settings/workspace\" data-save-form=\"1\" data-shared-form=\"workspace\""
    ));
    let settings_thr = app.get_ok("/settings?t=t1&section=thread").await;
    assert!(settings_thr.contains(
        "<form method=\"post\" action=\"/settings/thread\" data-save-form=\"1\" data-shared-form=\"thread\""
    ));

    // 3. CSS defines `:focus-visible` rings (including `.settings-radio-opt`) without bare `:focus` outlines.
    let css = app.get_ok("/assets/app.css").await;
    assert!(css.contains(".settings-radio-opt input:focus-visible + span"));
    assert!(!css.contains("select:focus, input:focus, textarea:focus"));
}
#[tokio::test]
async fn hostile_fixture_html_escaping_json_ids_and_iframes_hold() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "hostile'\"<script>", "t1", VerificationMode::Hybrid).unwrap();
    create_card(
        root,
        "t1",
        "c1",
        "Title'\"\\<!-- <script>alert(1)</script>",
        CardKind::Claim,
    )
    .unwrap();
    let c1_path = root.join("threads/t1/cards/c1.md");
    let c1_orig = fs::read_to_string(&c1_path).unwrap();
    fs::write(
        &c1_path,
        format!(
            "{c1_orig}\n\n[bad](javascript:alert(1)) [ok](https://example.com/?q=[[c1]]) AUTOCRANK&#87;IKISLOT0END\n"
        ),
    )
    .unwrap();

    // Uncompiled .tex proof_file and .lean proof_file cards.
    fs::write(
        root.join("threads/t1/notes/draft.tex"),
        "\\begin{document}Uncompiled\\end{document}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
    fs::write(
        root.join("threads/t1/formal/Check.lean"),
        "theorem ok : True := trivial\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c-tex.md"),
        "+++\ntitle = \"TeX card\"\nproof_file = \"notes/draft.tex\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c-lean.md"),
        "+++\ntitle = \"Lean card\"\nproof_file = \"formal/Check.lean\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n",
    )
    .unwrap();

    // Shared convention + 2 sources citing it so Ledger exercises multi-paper JSON and escaping.
    crate::workspace::add_shared_convention(
        root,
        "lap",
        "$\\mathcal{L}$",
        "Ref [[c1]] and [x](javascript:alert(1)) <!-- <script>x</script>",
        Some(("\\cL".into(), "\\mathcal{L}".into())),
        Some("In Paper'\" <!-- <script>".into()),
    )
    .unwrap();
    for (sid, cit) in [("p1", "Paper 1'\" (2024)"), ("p2", "Paper 2 (2025)")] {
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some(sid),
                citation: cit,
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
        crate::library::create_excerpt_with_meta(
            root,
            sid,
            "Lemma 1",
            crate::library::CreateExcerptOpts {
                pages: Some("1"),
                page_start: Some(1),
                body: Some("Statement."),
                conventions: &["lap".to_string()],
                ..Default::default()
            },
        )
        .unwrap();
    }

    // Record a stale fidelity receipt on c1 (pointing to an older statement hash) to confirm
    // ReadOnly and StaticExport share tones and stale markers with LocalEdit.
    let ev = EvidenceFile {
        statement_history: vec![StatementHistoryEntry {
            from_statement_hash: Some("old-from".into()),
            to_statement_hash: "old-stale-hash".into(),
            recorded_at: chrono::Utc::now(),
            action: StatementAction::FidelityCheck,
            reason: Some("Dropped hypothesis".into()),
            fidelity: Some("weaker".into()),
            git_sha: None,
        }],
        ..EvidenceFile::default()
    };
    let ev_dir = root.join(".evidence/t1");
    fs::create_dir_all(&ev_dir).unwrap();
    fs::write(
        ev_dir.join("c1.json"),
        serde_json::to_string_pretty(&ev).unwrap(),
    )
    .unwrap();

    // Initialize a git repo with a hostile single-quoted branch name and no origin to test /sync.
    let git_init = std::process::Command::new("git")
        .args(["init", "-q", "-b", "a'><img/src=x/onerror=alert(1)>"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(git_init.success());

    // Seed a manuscript containing the hostile card & prose so Manuscript + JSON graph escaping are checked.
    {
        let ws_hostile = Workspace::load(root).unwrap();
        let eval_hostile = evaluate_workspace(&ws_hostile);
        crate::manuscript::create_manuscript_with_options(
            &ws_hostile,
            &eval_hostile,
            crate::manuscript::CreateManuscriptOptions {
                slug: "hostile-paper".into(),
                title: "Hostile'\"<script>alert(1)</script> Paper".into(),
                authors: vec!["A'\"<script>".into()],
                engine: crate::manuscript::ManuscriptEngine::Tex,
                preset: crate::manuscript::ManuscriptStartPreset::Paper,
                abstract_text: None,
                seed: Some(crate::manuscript::SeedTarget::Thread("t1".into())),
            },
        )
        .unwrap();
        crate::manuscript::update_prose_block_in_file(
            &ws_hostile,
            &eval_hostile,
            "hostile-paper",
            "prose-intro",
            "Intro </script><!-- <script>alert(1)</script> [bad](javascript:alert(1))",
            None,
        )
        .unwrap();
    }

    let app = TestApp::local_edit(root);
    let pages = [
        "/t/t1/c/c1/modal",
        "/t/t1/c/c-tex/modal",
        "/t/t1/c/c-lean/modal",
        "/t/t1/graph",
        "/t/t1/ledger",
        "/t/t1/notes?file=draft.tex",
        "/manuscript/hostile-paper",
        "/library",
        "/library/p1/e/lemma-1",
        "/settings?t=t1&section=local",
        "/sync?t=t1",
    ];

    fn html_unescape_basic(s: &str) -> String {
        s.replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    }

    for uri in pages {
        let html = app.get_ok(uri).await;
        let lower = html.to_ascii_lowercase();

        // 1. Zero javascript: URLs in href/src attributes.
        assert!(
            !lower.contains("href=\"javascript:")
                && !lower.contains("href='javascript:")
                && !lower.contains("src=\"javascript:")
                && !lower.contains("src='javascript:"),
            "javascript: URL leaked on {uri}"
        );
        // Zero single-quote onclick XSS on /sync.
        assert!(
            !html.contains("onclick='copySyncCmd"),
            "unsafe single-quoted copySyncCmd onclick on {uri}"
        );
        // Zero raw HTML5 double-escape payload inside <script> blocks.
        assert!(
            !html.contains("<!-- <script>alert(1)</script>"),
            "unescaped HTML5 script payload leaked on {uri}"
        );

        // 2. Every <script type="application/json"> parses cleanly as JSON.
        let mut srest = html.as_str();
        while let Some(idx) = srest.find("<script type=\"application/json\"") {
            let after_open = &srest[idx..];
            let gt = after_open.find('>').expect("unclosed script tag");
            let body_start = &after_open[gt + 1..];
            let end = body_start
                .find("</script>")
                .expect("missing </script> for JSON block");
            let json_text = &body_start[..end];
            serde_json::from_str::<serde_json::Value>(json_text)
                .unwrap_or_else(|e| panic!("invalid JSON script block on {uri}: {e}\n{json_text}"));
            srest = &body_start[end + "</script>".len()..];
        }

        // 3. Every hx-vals="..." decodes to valid JSON.
        let mut hrest = html.as_str();
        while let Some(idx) = hrest.find("hx-vals=\"") {
            let after = &hrest[idx + 9..];
            let end = after.find('"').expect("unclosed hx-vals");
            let decoded = html_unescape_basic(&after[..end]);
            serde_json::from_str::<serde_json::Value>(&decoded)
                .unwrap_or_else(|e| panic!("invalid hx-vals JSON on {uri}: {e}\n{decoded}"));
            hrest = &after[end + 1..];
        }

        // 4. Zero duplicate static id="..." attributes outside <script>/<style> blocks.
        let mut stripped = String::with_capacity(html.len());
        let mut rem = html.as_str();
        while !rem.is_empty() {
            let next_sc = rem.find("<script");
            let next_st = rem.find("<style");
            let next_tag = match (next_sc, next_st) {
                (Some(a), Some(b)) => Some((a.min(b), a <= b)),
                (Some(a), None) => Some((a, true)),
                (None, Some(b)) => Some((b, false)),
                (None, None) => None,
            };
            match next_tag {
                Some((pos, is_script)) => {
                    stripped.push_str(&rem[..pos]);
                    let close = if is_script { "</script>" } else { "</style>" };
                    rem = match rem[pos..].find(close) {
                        Some(end) => &rem[pos + end + close.len()..],
                        None => "",
                    };
                }
                None => {
                    stripped.push_str(rem);
                    break;
                }
            }
        }
        let mut seen_ids = std::collections::BTreeSet::new();
        let mut irest = stripped.as_str();
        while let Some(idx) = irest.find(" id=\"") {
            let after = &irest[idx + 5..];
            let Some(end) = after.find('"') else { break };
            let id_val = &after[..end];
            if !id_val.is_empty() {
                assert!(
                    seen_ids.insert(id_val.to_string()),
                    "duplicate DOM id `{id_val}` on {uri}"
                );
            }
            irest = &after[end + 1..];
        }

        // 5. Every internal <iframe> (src or data-pdf-src) resolves to HTTP 200.
        let mut frest = stripped.as_str();
        while let Some(idx) = frest.find("<iframe ") {
            let tag_end = frest[idx..].find('>').map_or(frest.len(), |e| idx + e);
            let tag = &frest[idx..tag_end];
            for attr in [r#"src=""#, r#"data-pdf-src=""#] {
                if let Some(sidx) = tag.find(attr) {
                    let after = &tag[sidx + attr.len()..];
                    if let Some(qend) = after.find('"') {
                        let clean = after[..qend].split('#').next().unwrap_or("");
                        if clean.starts_with('/') {
                            assert_eq!(
                                app.get_status(clean).await,
                                StatusCode::OK,
                                "broken iframe `{clean}` on {uri}"
                            );
                        }
                    }
                }
            }
            frest = &frest[tag_end..];
        }
    }

    // Verify ReadOnly and StaticExport fidelity rendering preserve tone (`t-err`) and stale marker.
    let ro_app = TestApp::read_only(root);
    let ro_c1 = ro_app.get_ok("/t/t1/c/c1/modal").await;
    assert!(ro_c1.contains("class=\"small t-err\">(weaker, prior)"));
    assert!(ro_c1.contains("(from an earlier statement revision)"));

    let out = tempdir().unwrap();
    crate::export::export_static_site(root, out.path(), false).unwrap();
    let exp_c1 = fs::read_to_string(out.path().join("t/t1/c/c1/index.html")).unwrap();
    assert!(exp_c1.contains("class=\"t-err\">weaker</code> (from an earlier statement revision)"));
}
#[tokio::test]
async fn invalid_path_slugs_return_400_and_host_origin_referer_fail_closed() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "slug-sec", "t1", VerificationMode::Informal).unwrap();

    let state = Arc::new(AppState::new(
        root.to_path_buf(),
        AccessMode::LocalEdit,
        "tok-sec".into(),
        vec!["127.0.0.1:8765".into(), "math.example.com:443".into()],
    ));
    let app = build_router(state);

    // 1. Invalid / non-ASCII slugs return 400 BAD_REQUEST before touching workspace files or Redirect::to.
    let bad_slug_posts: &[(&str, &str)] = &[
        ("/t/bad%20slug/c/c1/priority", "csrf=tok-sec&priority=high"),
        ("/t/t1/c/bad%20claim/kind", "csrf=tok-sec&kind=claim"),
        (
            "/t/bad%20slug/manuscript/verify",
            "csrf=tok-sec&file=paper.tex&driver=claude",
        ),
        (
            "/t/bad%20slug/conventions/save",
            "csrf=tok-sec&scope=shared&key=k&symbol=X&definition=D",
        ),
        (
            "/t/bad%20slug/conventions/delete",
            "csrf=tok-sec&scope=shared&key=k",
        ),
        ("/t/bad%20slug/conventions/promote", "csrf=tok-sec&key=k"),
        (
            "/t/bad%C3%A9/c/c1/lifecycle",
            "csrf=tok-sec&lifecycle=parked",
        ),
        (
            "/library/bad%C3%A9/excerpts/new",
            "csrf=tok-sec&title=T&body=B",
        ),
        ("/library/bad%C3%A9/e/thm/erratum", "csrf=tok-sec&note=x"),
        ("/t/bad%C3%A9/compile-pdf", "source=paper.tex"),
        ("/t/bad%C3%A9/api/preview", "raw_text=hi"),
        ("/t/bad%C3%A9/api/preview-md", "raw_text=hi"),
    ];
    for (uri, body) in bad_slug_posts {
        let req = Request::builder()
            .method(Method::POST)
            .uri(*uri)
            .header(header::HOST, "127.0.0.1:8765")
            .header(header::ORIGIN, "http://127.0.0.1:8765")
            .header("X-Autocrank-Csrf", "tok-sec")
            .header(header::ACCEPT, "text/html")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(*body))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "invalid slug POST {uri} must return 400"
        );
    }
    assert!(
        !root.join("conventions.toml").exists(),
        "rejected shared convention POST must have zero side effects"
    );

    // 2. Missing Host, non-ASCII Host, non-ASCII Origin, and cross-origin Referer all fail closed (403).
    let missing_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_host.status(), StatusCode::FORBIDDEN);

    let non_ascii_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(
                    header::HOST,
                    HeaderValue::from_bytes(b"127.0.0.1:\xff").unwrap(),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(non_ascii_host.status(), StatusCode::FORBIDDEN);

    let non_ascii_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/t/t1/conventions/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(
                    header::ORIGIN,
                    HeaderValue::from_bytes(b"http://127.0.0.1:\xff").unwrap(),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok-sec&key=k&symbol=X&definition=D"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(non_ascii_origin.status(), StatusCode::FORBIDDEN);

    let cross_referer = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/t/t1/conventions/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::REFERER, "https://evil.example/phish")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok-sec&key=k&symbol=X&definition=D"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_referer.status(), StatusCode::FORBIDDEN);

    // 3. Explicit `:443` in `allowed_hosts` accepts bare `Host: math.example.com` and `Origin: https://math.example.com`.
    let ok_443 = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(header::HOST, "math.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_443.status(), StatusCode::OK);
}

#[test]
fn app_js_files_match_assets_dir_and_stay_offline() {
    let js_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/js");
    let mut on_disk = std::collections::BTreeSet::new();
    for entry in fs::read_dir(&js_dir).expect("read assets/js") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("js") {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("utf-8 js filename")
                .to_string();
            on_disk.insert(name);
        }
    }

    let mut embedded = std::collections::BTreeSet::new();
    for (name, src) in assets::APP_JS_FILES {
        assert!(
            embedded.insert((*name).to_string()),
            "duplicate entry `{name}` in APP_JS_FILES"
        );
        let scrubbed = src
            .to_ascii_lowercase()
            .replace("http://www.w3.org/2000/svg", "");
        assert!(
            !scrubbed.contains("http://") && !scrubbed.contains("https://"),
            "external URL leaked in assets/js/{name}"
        );
    }

    assert_eq!(
        on_disk, embedded,
        "assets/js/ directory and APP_JS_FILES must stay in 1:1 parity"
    );
}

#[tokio::test]
async fn versioned_assets_return_immutable_cache_and_unversioned_return_no_cache() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    let css_ver = assets::app_css_version();
    let boot_ver = assets::app_js_version("boot.js").expect("boot.js registered");

    // Matching ?v=<sha16> gets immutable long-lived caching.
    for uri in [
        format!("/assets/app.css?v={css_ver}"),
        format!("/assets/js/boot.js?v={boot_ver}"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "failed {uri}");
        let cc = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            cc.contains("immutable"),
            "expected immutable for {uri}, got {cc}"
        );
    }

    // Bare or stale ?v= stays public, no-cache and honors ETag 304.
    for uri in [
        "/assets/app.css",
        "/assets/app.css?v=stale00000000000",
        "/assets/js/boot.js",
        "/assets/js/boot.js?v=stale00000000000",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("host", "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "failed {uri}");
        let cc = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(cc, "public, no-cache", "unexpected cache-control for {uri}");
        let etag = resp.headers().get(header::ETAG).unwrap().to_str().unwrap();
        let r304 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("host", "127.0.0.1:8765")
                    .header(header::IF_NONE_MATCH, etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r304.status(), StatusCode::NOT_MODIFIED);
    }

    // Static export stays bare (no ?v= query) so offline link rewriting works identically.
    assert_eq!(
        assets::app_css_url(AccessMode::StaticExport {
            include_pdfs: false,
            include_notes: false,
        }),
        "/assets/app.css"
    );
    assert_eq!(
        assets::app_js_url(
            "boot.js",
            AccessMode::StaticExport {
                include_pdfs: false,
                include_notes: false,
            }
        ),
        "/assets/js/boot.js"
    );
}

#[tokio::test]
async fn read_only_500_responses_redact_internal_host_paths() {
    let dir = tempdir().unwrap();
    init_workspace(dir.path(), "ro-500", "t1", VerificationMode::Hybrid).unwrap();
    // Corrupt `project.toml` so workspace loading fails with an error containing the host path.
    fs::write(dir.path().join("project.toml"), "[[[invalid toml").unwrap();
    let root_str = dir.path().canonicalize().unwrap().display().to_string();

    let ro_st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec![],
    ));
    let ro_app = build_router(ro_st);
    let resp = ro_app
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(body, "Internal server error");
    assert!(
        !body.contains(&root_str),
        "read-only 500 response must not leak host path `{root_str}`: {body}"
    );
}

#[tokio::test]
async fn spool_web_forms_reject_local_paths_and_http_urls() {
    let dir = tempdir().unwrap();
    init_workspace(
        dir.path(),
        "spool-web-guard",
        "t1",
        VerificationMode::Hybrid,
    )
    .unwrap();
    let app = TestApp::local_edit(dir.path());

    for bad_target in [
        "/etc/passwd",
        "../secret.spool",
        "local.spool",
        "http://example.com/pack.spool",
    ] {
        let resp = app
            .post_form(
                "/library/spools/add",
                &format!(
                    "csrf={}&target={}",
                    app.state.csrf_token,
                    crate::web::types::percent_encode_query(bad_target)
                ),
            )
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "POST /library/spools/add must reject `{bad_target}`"
        );
    }

    let resp_fetch = app
        .post_form(
            "/library/spools/fetch",
            &format!("csrf={}&from_dir=%2Ftmp", app.state.csrf_token),
        )
        .await;
    assert_eq!(
        resp_fetch.status(),
        StatusCode::BAD_REQUEST,
        "POST /library/spools/fetch must reject non-empty from_dir"
    );
}
