use super::*;
use crate::merkle::evaluate_workspace;
use crate::model::*;
use crate::web::views::PageChrome;
use crate::workspace::{create_card, init_workspace};
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use std::collections::BTreeMap;
use tempfile::tempdir;
use tower::ServiceExt;

struct TestApp {
    state: Arc<AppState>,
    router: Router,
    host: String,
}

impl TestApp {
    fn new(
        root: &std::path::Path,
        mode: AccessMode,
        csrf: &str,
        allowed_hosts: Vec<String>,
    ) -> Self {
        let host = allowed_hosts
            .first()
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:8765".into());
        let state = Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            csrf.into(),
            allowed_hosts,
        ));
        let router = build_router(Arc::clone(&state));
        Self {
            state,
            router,
            host,
        }
    }

    fn local_edit(root: &std::path::Path) -> Self {
        Self::new(
            root,
            AccessMode::LocalEdit,
            "test-csrf",
            vec!["127.0.0.1:8765".into()],
        )
    }

    fn read_only(root: &std::path::Path) -> Self {
        Self::new(
            root,
            AccessMode::ReadOnly,
            "",
            vec!["127.0.0.1:8765".into()],
        )
    }

    async fn body_text(resp: Response) -> String {
        String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap()
    }

    async fn get(&self, uri: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .header(header::HOST, &self.host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn get_status(&self, uri: &str) -> StatusCode {
        self.get(uri).await.status()
    }

    async fn get_ok(&self, uri: &str) -> String {
        let resp = self.get(uri).await;
        assert_eq!(resp.status(), StatusCode::OK, "GET {uri} must return 200");
        Self::body_text(resp).await
    }

    async fn post_form(&self, uri: &str, body: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, &self.host)
                    .header(header::ORIGIN, format!("http://{}", self.host))
                    .header("x-autocrank-csrf", &self.state.csrf_token)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn post_json(&self, uri: &str, body: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, &self.host)
                    .header(header::ORIGIN, format!("http://{}", self.host))
                    .header(header::ACCEPT, "application/json")
                    .header("x-autocrank-csrf", &self.state.csrf_token)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

fn materialize_route_path(pattern: &str) -> String {
    let uri = pattern
        .replace("{thread}", "t1")
        .replace("{claim}", "c1")
        .replace("{source}", "book-1990")
        .replace("{excerpt}", "theorem-1")
        .replace("{id}", "s1")
        .replace("{card}", "c1")
        .replace("{job_id}", "j1");
    assert!(
        !uri.contains('{'),
        "unsubstituted path parameter in route pattern `{pattern}` -> `{uri}`"
    );
    uri
}

fn sample_post_payload(pattern: &str, csrf: &str) -> (&'static str, String) {
    let form = "application/x-www-form-urlencoded";
    let json = "application/json";
    match pattern {
        "/threads/new" => (form, format!("csrf={csrf}&title=T&mode=hybrid")),
        "/library/add-source"
        | "/library/{source}/edit"
        | "/library/{source}/excerpts/verify-all"
        | "/library/{source}/e/{excerpt}/verify"
        | "/library/{source}/e/{excerpt}/audit"
        | "/t/{thread}/c/{claim}/lock-statement"
        | "/t/{thread}/c/{claim}/run-fidelity"
        | "/t/{thread}/c/{claim}/verify"
        | "/sync/check"
        | "/sync/run"
        | "/sync/abort"
        | "/settings/local" => (form, format!("csrf={csrf}")),
        "/library/{source}/excerpts/new"
        | "/t/{thread}/cards/new"
        | "/t/{thread}/cards/new-dead-end" => (form, format!("csrf={csrf}&title=T")),
        "/library/{source}/e/{excerpt}/save" | "/t/{thread}/c/{claim}/save" => {
            (form, format!("csrf={csrf}&expected_sha256=x&raw_text=x"))
        }
        "/library/{source}/e/{excerpt}/suspect" => (form, format!("csrf={csrf}&suspect=1")),
        "/t/{thread}/notes/new" => (form, format!("csrf={csrf}&name=x.md")),
        "/t/{thread}/conventions/save" => {
            (form, format!("csrf={csrf}&key=k&symbol=s&definition=d"))
        }
        "/t/{thread}/conventions/delete" | "/t/{thread}/conventions/promote" => {
            (form, format!("csrf={csrf}&key=k"))
        }
        "/t/{thread}/c/{claim}/lifecycle" => (form, format!("csrf={csrf}&lifecycle=active")),
        "/t/{thread}/c/{claim}/priority" => (form, format!("csrf={csrf}&priority=high")),
        "/t/{thread}/c/{claim}/kind" => (form, format!("csrf={csrf}&kind=claim")),
        "/t/{thread}/c/{claim}/links" => (form, format!("csrf={csrf}&op=add")),
        "/t/{thread}/c/{claim}/run-check" => (form, format!("csrf={csrf}&check_id=c1")),
        "/t/{thread}/c/{claim}/run-referee" => (form, format!("csrf={csrf}&driver=claude")),
        "/t/{thread}/c/{claim}/referee" => {
            (form, format!("csrf={csrf}&verdict=PASS&reviewer=r&notes=n"))
        }
        "/t/{thread}/notes/save" => (
            form,
            format!("csrf={csrf}&file=scratch.md&expected_sha256=x&raw_text=x"),
        ),
        "/t/{thread}/manuscript/verify" => {
            (form, format!("csrf={csrf}&file=paper.tex&driver=claude"))
        }
        "/t/{thread}/compile-pdf" => (form, "source=notes/paper.tex".into()),
        "/t/{thread}/api/preview"
        | "/t/{thread}/api/preview-md"
        | "/t/{thread}/api/preview-excerpt" => (form, "raw_text=hi".into()),
        "/api/swarm/start" => (
            json,
            r#"{"targets":[],"dev_driver":"claude","referee_driver":"claude"}"#.into(),
        ),
        "/api/swarm/cooldowns/clear"
        | "/api/swarm/commit-workspace"
        | "/api/swarm/dismiss"
        | "/api/swarm/{id}/cancel"
        | "/api/swarm/{id}/land/{thread}/{card}"
        | "/api/swarm/{id}/fidelity/{thread}/{card}"
        | "/api/swarm/{id}/discard/{thread}/{card}" => (json, "{}".into()),
        "/sync/resolve" => (form, format!("csrf={csrf}&path=x&side=mine")),
        "/settings/driver" => (form, format!("csrf={csrf}&name=claude")),
        "/settings/workspace" => (form, format!("csrf={csrf}&name=demo")),
        "/settings/runner" => (form, format!("csrf={csrf}&ext=py")),
        "/settings/thread" => (form, format!("csrf={csrf}&thread=t1&title=T&mode=hybrid")),
        other => panic!("Add sample_post_payload entry for new LocalEdit POST route `{other}`"),
    }
}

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
    assert_eq!(resp4.status(), StatusCode::OK);
    let body = resp4.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains("Claim 1"));
    assert!(!html.contains("/runs"));

    // 4. Vendored offline assets & inline PDF route
    for (uri, expected_ct) in [
        ("/favicon.svg", "image/svg+xml"),
        ("/assets/favicon-32.png", "image/png"),
        ("/apple-touch-icon.png", "image/png"),
        ("/assets/wordmark.svg", "image/svg+xml"),
        ("/assets/icon.svg", "image/svg+xml"),
        ("/assets/spinner.svg", "image/svg+xml"),
        ("/assets/spinner-compact.svg", "image/svg+xml"),
        ("/assets/swarm-icon.svg", "image/svg+xml"),
        ("/assets/htmx.min.js", "application/javascript"),
        ("/assets/katex.min.js", "application/javascript"),
        ("/assets/js/core.js", "application/javascript"),
        ("/assets/js/nav.js", "application/javascript"),
        ("/assets/js/cook-pan.js", "application/javascript"),
        ("/assets/js/board.js", "application/javascript"),
        ("/assets/js/board-swarm.js", "application/javascript"),
        ("/assets/js/ledger.js", "application/javascript"),
        ("/assets/js/library.js", "application/javascript"),
        ("/assets/js/notes.js", "application/javascript"),
        ("/assets/js/settings.js", "application/javascript"),
        ("/assets/js/sync.js", "application/javascript"),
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
    // Wait briefly for the spawned check task to persist `.evidence/t1/c1.json`
    for _ in 0..40 {
        if dir.path().join(".evidence/t1/c1.json").is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(dir.path().join(".evidence/t1/c1.json").is_file());
}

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

    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // Link upstream claim and library excerpt using unified `packed` selector
    for packed in ["deps:base-lemma", "sources:book-1990%23proposition-2"] {
        let req = Request::builder()
            .method("POST")
            .uri("/t/t1/c/main-thm/links")
            .header("host", "127.0.0.1:8765")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf=tok&op=add&packed={packed}")))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    }

    // Render main-thm workbench and verify blockers + human titles + inline excerpt appear
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/main-thm")
                .header("host", "127.0.0.1:8765")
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
    assert!(html.contains("<h2>Blockers</h2>"));
    assert!(html.contains(r#"href="/t/t1/c/base-lemma""#));
    assert!(html.contains("Base Lemma"));
    assert!(html.contains(r#"href="/library/book-1990/e/proposition-2?t=t1""#));
    assert!(html.contains("Read excerpt inline"));
    assert!(html.contains("Open side-by-side PDF verifier"));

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
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let ws_stale = Workspace::load(dir.path()).unwrap();
    let ws_eval = evaluate_workspace(&ws_stale);
    let html_stale = views::render_claim_workbench(
        &ws_stale,
        &ws_stale.threads["t1"],
        &ws_eval,
        &crate::drivers::DriversFile::default(),
        Some("main-thm"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::local_edit("tok", crate::sync::SyncNavIndicator::Clean),
    );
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

    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // 1. Log a DEAD card targeting c1 via POST /t/t1/cards/new-dead-end and confirm it renders
    //    both on its own Workbench card page and inside c1's Premises -> Pruned approaches, while
    //    legacy /t/t1/routes redirects cleanly to /t/t1.
    let add_req = Request::builder()
        .method("POST")
        .uri("/t/t1/cards/new-dead-end")
        .header("host", "127.0.0.1:8765")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "csrf=tok&title=Direct+sieve&source_card=c1&relation=target&obstruction=Parity+barrier&revisit_when=If+parity+is+broken",
        ))
        .unwrap();
    let add_resp = app.clone().oneshot(add_req).await.unwrap();
    assert_eq!(add_resp.status(), StatusCode::SEE_OTHER);
    let dead_loc = add_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(dead_loc.starts_with("/t/t1/c/direct-sieve"), "{dead_loc}");

    let dead_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(&dead_loc)
                .header("host", "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dead_resp.status(), StatusCode::OK);
    let dead_html = String::from_utf8(
        dead_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(dead_html.contains("Direct sieve"));
    assert!(dead_html.contains("Parity barrier"));
    assert!(dead_html.contains("If parity is broken"));
    assert!(dead_html.contains("Revive as CLAIM"));
    assert!(dead_html.contains("Claim 1"));

    let c1_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header("host", "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(c1_resp.status(), StatusCode::OK);
    let c1_html = String::from_utf8(
        c1_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(c1_html.contains("Pruned approaches"));
    assert!(c1_html.contains("Direct sieve"));
    assert!(c1_html.contains("Dead ends (1)"));

    let legacy_routes_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/routes")
                .header("host", "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(legacy_routes_resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        legacy_routes_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/t/t1"
    );

    // 2. Trigger run-referee on placeholder claim c1 with a nonexistent driver:
    //    deterministic precheck must block BEFORE loading/invoking any driver and write GAP evidence.
    let ref_req = Request::builder()
        .method("POST")
        .uri("/t/t1/c/c1/run-referee")
        .header("host", "127.0.0.1:8765")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("csrf=tok&driver=nonexistent-driver"))
        .unwrap();
    let ref_resp = app.clone().oneshot(ref_req).await.unwrap();
    assert_eq!(ref_resp.status(), StatusCode::SEE_OTHER);

    let ev_path = dir.path().join(".evidence/t1/c1.json");
    for _ in 0..40 {
        if ev_path.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        ev_path.is_file(),
        "precheck should have written GAP evidence receipt"
    );
    let ev: EvidenceFile = serde_json::from_str(&fs::read_to_string(&ev_path).unwrap()).unwrap();
    let rec = ev.referee.expect("referee record missing");
    assert_eq!(rec.verdict, RefereeVerdict::Gap);
    assert_eq!(rec.reviewer, "precheck:deterministic");
    assert!(rec.notes.contains("placeholder_proof"));

    // 3. Whole-manuscript seam verification endpoint blocks unfinished .tex before invoking driver
    fs::write(
        dir.path().join("threads/t1/notes/paper.tex"),
        "\\begin{document}\nThis draft has a TODO marker and enough text to pass the length threshold for testing manuscript verification.\n\\end{document}\n",
    )
    .unwrap();
    let ms_req = Request::builder()
        .method("POST")
        .uri("/t/t1/manuscript/verify")
        .header("host", "127.0.0.1:8765")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "csrf=tok&file=paper.tex&driver=nonexistent-driver",
        ))
        .unwrap();
    let ms_resp = app.clone().oneshot(ms_req).await.unwrap();
    assert_eq!(ms_resp.status(), StatusCode::SEE_OTHER);

    let ms_ev = crate::manuscript::manuscript_receipt_path(dir.path(), "t1", "notes/paper.tex");
    for _ in 0..40 {
        if ms_ev.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(ms_ev.is_file(), "manuscript precheck should write receipt");
    let notes_resp = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes?file=paper.tex")
                .header("host", "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(notes_resp.status(), StatusCode::OK);
    let nhtml = String::from_utf8(
        notes_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(nhtml.contains("Manuscript seam audit"));
    assert!(nhtml.contains("NEEDS_REVISION"));
    assert!(nhtml.contains("unfinished_marker"));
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
        "/t/t1",
        "/t/t1/graph",
        "/graph",
        "/t/t1/c/c1",
        "/t/t1/c/c-tex-uncompiled",
        "/t/t1/c/c-lean-proof",
        "/t/t1/c/dead-approach",
        "/t/t1/notes",
        "/t/t1/notes?file=draft.tex",
        "/t/t1/ledger",
        "/stats?t=t1",
        "/library",
        "/library/book-1990",
        "/library/book-1990/e/theorem-1",
    ];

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

        // 2. Valid inline nesting: no <p> inside <summary class="conv-summary">
        for seg in html.split(r#"class="conv-summary""#).skip(1) {
            let sum_inner = seg.split("</summary>").next().unwrap_or("");
            assert!(
                !sum_inner.contains("<p>"),
                "invalid <p> inside .conv-summary on {uri}: {sum_inner}"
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
        if uri == "/t/t1/c/c-tex-uncompiled" {
            assert!(html.contains("class=\"pdf-drawer-empty"));
            assert!(!html.contains("<iframe "));
        }
        if uri == "/t/t1/c/c-lean-proof" {
            assert!(!html.contains("class=\"pdf-drawer\""));
            assert!(!html.contains("<iframe "));
        }
    }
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
        "/t/t1",
        "/t/t1/c/c1",
        "/t/t1/c/dead-approach",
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
        "/library/book-1990/preview-drawer",
        "/library/book-1990/e/theorem-1/preview-drawer",
        "/t/t1/c/c1/diff",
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
        Some("/t/t1")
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
    for asset_uri in ["/assets/babel.jpg", "/assets/auto-render.min.js"] {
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
async fn claim_diff_and_workspace_fingerprint_detect_edits() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    let fp1 = workspace_fingerprint(root);
    let claim_path = root.join("threads/t1/cards/c1.md");
    let orig = fs::read_to_string(&claim_path).unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::ReadOnly,
        String::new(),
        vec![],
    ));
    let app = build_router(st);

    // Non-git workspace reports gracefully
    let r0 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/diff")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r0.status(), StatusCode::OK);
    let b0 =
        String::from_utf8(r0.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(b0.contains("Not a git repository"));

    // Initialize git, commit, then edit claim -> diff endpoint returns colorized +/- lines and fingerprint changes
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["add", "-A"]);
    run_git(&["commit", "-m", "init"]);

    fs::write(&claim_path, format!("{orig}\nAdded proof clarification.\n")).unwrap();
    let fp2 = workspace_fingerprint(root);
    assert_ne!(fp1, fp2);

    let r1 = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/diff")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let b1 =
        String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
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

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // Blind referee prompt endpoint returns text/plain without unhashed Notes
    let rp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/referee-prompt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rp.status(), StatusCode::OK);
    assert_eq!(
        rp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let body =
        String::from_utf8(rp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(body.contains("## Statement"));
    assert!(body.contains("CRITICAL_ERRORS:"));
    assert!(!body.contains("PRIVATE_NOTE_NOT_FOR_REFEREE"));

    // Context prompt endpoint returns text/plain WITH unhashed Notes and zero CLI-agent instructions
    let cp = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/context-prompt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cp.status(), StatusCode::OK);
    assert_eq!(
        cp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let ctx_body =
        String::from_utf8(cp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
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
    let html_none = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &empty_drivers,
        Some("c1"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::local_edit("tok", crate::sync::SyncNavIndicator::Clean),
    );
    assert!(html_none.contains("Copy blind referee prompt"));
    assert!(html_none.contains("Copy card context"));
    assert!(html_none.contains("/t/t1/c/c1/context-prompt"));
    assert!(!html_none.contains("name=\"driver\""));
    assert!(!html_none.contains("missing-cli"));

    // Definition cards also render Copy card context (in LocalEdit and ReadOnly), omitted in StaticExport
    let html_def = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &empty_drivers,
        Some("d1"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::local_edit("tok", crate::sync::SyncNavIndicator::Clean),
    );
    assert!(html_def.contains("Copy card context"));
    assert!(html_def.contains("/t/t1/c/d1/context-prompt"));
    assert!(!html_def.contains("/t/t1/c/d1/referee-prompt"));

    let html_ro_claim = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &empty_drivers,
        Some("c1"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::new(
            AccessMode::ReadOnly,
            "",
            crate::sync::SyncNavIndicator::Clean,
        ),
    );
    assert!(html_ro_claim.contains("Copy card context"));
    assert!(html_ro_claim.contains("Copy blind referee prompt"));
    assert!(
        !html_ro_claim
            .to_ascii_lowercase()
            .contains("method=\"post\"")
    );

    let html_static = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &empty_drivers,
        Some("c1"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::static_export(false),
    );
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
    let html_some = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &empty_drivers,
        Some("c1"),
        "all",
        false,
        None,
        None,
        None,
        PageChrome::local_edit("tok", crate::sync::SyncNavIndicator::Clean),
    );
    assert!(html_some.contains("name=\"driver\""));
    assert!(html_some.contains("local-sh (CLI)"));
    assert!(!html_some.contains("missing-cli"));
    assert!(html_some.contains("Copy blind referee prompt"));
    assert!(html_some.contains("Copy card context"));
}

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
    crate::workspace::update_claim_link(root, "t1", "c1", "conventions", "gamma_f", true).unwrap();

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
    // Workbench renders custom hex style block safely
    let wb_custom = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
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

    // 5. Claim workbench reflects local overrides (balmer + dark + preview) + tabbed right rail + Notation tab
    let r_c1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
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
    assert!(c1_html.contains(r#"data-default-tab="audit""#));
    assert!(c1_html.contains(r#"data-rr-panel="notation""#));
    assert!(c1_html.contains("gamma_f"));
    assert!(!c1_html.contains("id=\"theme-toggle\""));

    // 6. Definition card defaults right rail straight to Premises tab
    let r_def = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/def1")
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
    assert!(def_html.contains(r#"data-default-tab="premises""#));
    assert!(def_html.contains("Definition &middot; no proof required"));
}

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
    crate::workspace::update_claim_link(root, "t1", "downstream", "deps", "leaf", true).unwrap();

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
                reviewer: "precheck:deterministic".into(),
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
            }),
            ..Default::default()
        },
    )
    .unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. Math GAP on Workbench: shows actual lead finding, jump link, action cue, and de-emphasized CTA
    let r_math = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/math-gap")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_math.status(), StatusCode::OK);
    let math_html = String::from_utf8(
        r_math
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        math_html.contains("<strong>Referee gap:</strong> (1) Descent modulo Delta_L is unproved.")
    );
    assert!(math_html.contains("jumpToRefereeReport()"));
    assert!(math_html.contains("Expand <code>## Proof</code>"));
    assert!(math_html.contains(r#"id="rr-referee-section""#));
    assert!(!math_html.contains(r#"<button type="button" class="primary" data-copy-prompt-url="#));

    // 2. Deterministic pre-check GAP on Workbench: clearly distinguished from LLM critique
    let r_pre = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/precheck-gap")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pre.status(), StatusCode::OK);
    let pre_html = String::from_utf8(
        r_pre
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(pre_html.contains("<strong>Pre-check blocked:</strong> [HANDWAVE_PHRASE]"));
    assert!(pre_html.contains("Fix the pre-check issue in this card"));
    assert!(pre_html.contains("Pre-check blocked</span>"));

    // 3. Crank Board surfaces both specific findings and unchangedRefBlocked flag
    let r_board = app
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
    assert!(board_html.contains("Referee gap: (1) Descent modulo Delta_L is unproved."));
    assert!(board_html.contains("Pre-check blocked: [HANDWAVE_PHRASE]"));
    assert!(board_html.contains(r#""unchangedRefBlocked":true"#));

    // 4. Web human sign-off gap waiver flow:
    //    - checkbox renders on GAP card
    assert!(math_html.contains(r#"name="waive_gap""#));

    //    - empty note with waive_gap=1 is rejected (400)
    let st2 = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app2 = build_router(st2);
    let r_empty = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/math-gap/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&waive_gap=1&note="))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

    //    - valid reason waives the GAP cleanly and preserves the original GAP notes
    let r_waive = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/math-gap/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&waive_gap=1&note=Routine+descent+step+verified+by+hand",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_waive.status(), StatusCode::SEE_OTHER);

    let r_after = app2
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/math-gap")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_after.status(), StatusCode::OK);
    let after_html = String::from_utf8(
        r_after
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(after_html.contains("Verified (human, gap waived)"));
    assert!(after_html.contains("Verdict: GAP (waived)"));
    assert!(after_html.contains("waived referee gap"));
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
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let r_fail_waive = app2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/fail-card/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&waive_gap=1&note=Try+waive+fail"))
                .unwrap(),
        )
        .await
        .unwrap();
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

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. Workbench card view
    let r_card = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/main-thm")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_card.status(), StatusCode::OK);
    let card_html = String::from_utf8(
        r_card
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(card_html.contains(r#"class="wikilink wikilink-card" href="/t/t1/c/base-lem""#));
    assert!(card_html.contains(">Base Lemma</a>"));
    assert!(card_html.contains(r#"class="wikilink wikilink-broken""#));
    assert!(card_html.contains("$\\mathbb{Z}_p[[T]]$"));

    // 2. Notes view
    let r_notes = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes?file=scratch.md")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_notes.status(), StatusCode::OK);
    let notes_html = String::from_utf8(
        r_notes
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(notes_html.contains(">Base</a>"));
    assert!(notes_html.contains(">Main Theorem</a>"));

    // 3. Dead-End card view renders wiki-links in Approach & Obstruction
    let r_dead = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/dead-direct-route")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dead.status(), StatusCode::OK);
    let dead_html = String::from_utf8(
        r_dead
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(dead_html.contains(r#"href="/t/t1/c/base-lem""#));

    // 4. Live HTMX preview endpoint
    let r_prev = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/api/preview-md")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", "tok")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("raw_text=See+%5B%5Bbase-lem%5D%5D."))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_prev.status(), StatusCode::OK);
    let prev_html = String::from_utf8(
        r_prev
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(prev_html.contains(r#"href="/t/t1/c/base-lem""#));
    assert!(prev_html.contains(">Base Lemma</a>"));
}

#[tokio::test]
async fn second_opinion_multi_verdict_and_effort_settings_render() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "so-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Second opinion target", CardKind::Claim).unwrap();
    fs::write(
        root.join("drivers.toml"),
        "[drivers.sh-a]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n\n[drivers.sh-b]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n",
    )
    .unwrap();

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
    });
    ws.save_evidence("t1", "c1", &ev).unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    let r_wb = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb.status(), StatusCode::OK);
    let wb_html = String::from_utf8(
        r_wb.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_html.contains("Governing: GAP (2 passes)"));
    assert!(wb_html.contains("Pass #1: PASS"));
    assert!(wb_html.contains("Pass #2: GAP"));
    assert!(wb_html.contains("opus · effort=max"));
    assert!(wb_html.contains("Get second opinion"));
    assert!(wb_html.contains("Run second opinion"));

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
    assert_eq!(r_set.status(), StatusCode::OK);
    let set_html = String::from_utf8(
        r_set
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(set_html.contains("Default blind referee effort"));
    assert!(set_html.contains(r#"name="default_referee_effort""#));
    assert!(set_html.contains(r#"name="default_dev_effort""#));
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
                .uri("/t/t1/c/c1")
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
#[expect(
    clippy::too_many_lines,
    reason = "legacy web integration test; split into src/web/tests/ submodules in P2-25"
)]
async fn unified_src_excerpts_suspect_toggle_board_sources_and_signoff_modal_work() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "src-ui", "t1", VerificationMode::Hybrid).unwrap();
    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let (sid, _) = crate::library::add_local_pdf(root, &pdf, Some("Paper"), None, false)
        .await
        .unwrap();
    let (ex_slug, _) = crate::library::create_excerpt_with_body(
        root,
        &sid,
        "Theorem 1.1",
        Some("3"),
        Some(3),
        ExcerptStatus::Draft,
        Some("Every finite group has order $\\ge 1$.\n\n## Notes\n\nLocal note."),
    )
    .unwrap();
    let ex_ref = format!("{sid}#{ex_slug}");

    let canon = root.canonicalize().unwrap();
    let st = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // 1. Legacy `kind=reference` quick-add is rejected with 400
    let r_bad_ref = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/cards/new")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "csrf=tok&kind=reference&title=Adopted+Background+Theorem",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_ref.status(), StatusCode::BAD_REQUEST);

    // Attach draft SRC excerpt directly to a refereed claim (no REF wrapper card!)
    crate::workspace::create_card(root, "t1", "main-claim", "Main Claim", CardKind::Claim).unwrap();
    crate::workspace::update_claim_link(root, "t1", "main-claim", "sources", &ex_ref, true)
        .unwrap();
    let ws1 = Workspace::load(root).unwrap();
    let eval1 = evaluate_workspace(&ws1);
    let orig_hash = eval1.threads["t1"].states["main-claim"].merkle_hash.clone();
    let mut ev_rec = EvidenceFile::default();
    ev_rec.record_referee_pass(RefereeRecord {
        claim_hash: orig_hash.clone(),
        verdict: RefereeVerdict::Pass,
        reviewer: "blind-ref".into(),
        driver: Some("stub".into()),
        model: None,
        model_family: None,
        effort: None,
        recorded_at: chrono::Utc::now(),
        notes: "PASS".into(),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    fs::create_dir_all(root.join(".evidence/t1")).unwrap();
    fs::write(
        root.join(".evidence/t1/main-claim.json"),
        serde_json::to_string_pretty(&ev_rec).unwrap(),
    )
    .unwrap();

    // 2. Library excerpt page shows Used by reverse link, Flag as suspect, and Verify excerpt against PDF
    let r_ex_page = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/library/{sid}/e/{ex_slug}"))
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ex_page.status(), StatusCode::OK);
    let ex_html = String::from_utf8(
        r_ex_page
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(ex_html.contains("Used by (1)"));
    assert!(ex_html.contains("t1/main-claim"));
    assert!(ex_html.contains("Flag as suspect"));
    assert!(ex_html.contains("Verify excerpt against PDF"));

    // 3. Board renders Shift-peekable Sources, Sign-off button & modal, and zero Refs toolbar clutter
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
    assert!(board_html.contains(r#"data-show-sources="0""#));
    assert!(board_html.contains(r#"data-peek-sources="0""#));
    assert!(!board_html.contains(r#"id="cb-refs-btn""#));
    assert!(board_html.contains(r#"id="cb-canvas-hud""#));
    assert!(board_html.contains(r#"id="cb-sources-btn""#));
    assert!(board_html.contains(r#"id="cb-signoff-btn" class="btn-warn""#));
    assert!(board_html.contains(r#"id="cb-signoff-modal""#));
    assert!(board_html.contains(r#"id="cb-preview-btn" class="cb-footer-chev""#));
    assert!(!board_html.contains(r#"id="cb-insp-clear""#));
    assert!(board_html.contains(r#"id="cb-preview-drawer""#));
    assert!(board_html.contains("slot-foot-right mono t-warn"));
    assert!(board_html.contains("1 sgn"));
    assert!(board_html.contains("top-sweep"));
    assert!(board_html.contains("Hold Shift: peek sources"));
    assert!(board_html.contains("Hold Ctrl: peek frontier"));

    // 3b. Read-only Board preview-drawer fragments render for cards, excerpts, and paper stacks
    let r_card_prev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/main-claim/preview-drawer")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_card_prev.status(), StatusCode::OK);
    let card_prev_html = String::from_utf8(
        r_card_prev
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(card_prev_html.contains("cb-preview-math-col"));
    assert!(card_prev_html.contains("cb-preview-ctx-col"));
    assert!(card_prev_html.contains("CITED EXCERPTS (1)"));
    assert!(card_prev_html.contains("data-cb-jump=\"src:"));

    let r_ex_prev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/library/{sid}/e/{ex_slug}/preview-drawer"))
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ex_prev.status(), StatusCode::OK);
    let ex_prev_html = String::from_utf8(
        r_ex_prev
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(ex_prev_html.contains("VERBATIM EXCERPT"));
    assert!(ex_prev_html.contains("USED BY (1)"));
    assert!(ex_prev_html.contains("data-cb-jump=\"card:t1/main-claim\""));

    let r_src_prev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/library/{sid}/preview-drawer"))
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_src_prev.status(), StatusCode::OK);
    let src_prev_html = String::from_utf8(
        r_src_prev
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(src_prev_html.contains("SOURCE EXCERPTS (1)"));
    assert!(src_prev_html.contains("PAPER STACK"));

    // 4. Card & thread sign-off modal endpoints show primary PDF verifier link + secondary Mark verified
    let r_modal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/main-claim/signoff-modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_modal.status(), StatusCode::OK);
    let modal_html = String::from_utf8(
        r_modal
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(modal_html.contains("Cited directly by this card"));
    assert!(modal_html.contains("Open PDF verifier"));
    assert!(modal_html.contains("Mark verified"));
    assert!(modal_html.contains(&ex_ref));

    let r_tmodal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/signoff-modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tmodal.status(), StatusCode::OK);
    let tmodal_html = String::from_utf8(
        r_tmodal
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(tmodal_html.contains("1 root(s)"));
    assert!(tmodal_html.contains("Main Claim"));

    // 5. Inline JSON verify clears draft excerpt taint with zero hash churn AND writes `.evidence/_excerpts/` receipt
    let r_verify = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/verify"))
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ACCEPT, "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from("csrf=tok"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_verify.status(), StatusCode::OK);
    let v_json: serde_json::Value =
        serde_json::from_slice(&r_verify.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v_json["ok"], true);
    assert_eq!(v_json["status"], "verified");
    assert!(
        root.join(format!(".evidence/_excerpts/{sid}/{ex_slug}.json"))
            .is_file()
    );

    // Walking back verification via `status=draft` reverts frontmatter and removes receipt
    let r_undo = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/verify"))
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ACCEPT, "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from("csrf=tok&status=draft"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_undo.status(), StatusCode::OK);
    let undo_json: serde_json::Value =
        serde_json::from_slice(&r_undo.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(undo_json["ok"], true);
    assert_eq!(undo_json["status"], "draft");
    assert!(
        !root
            .join(format!(".evidence/_excerpts/{sid}/{ex_slug}.json"))
            .exists(),
        "reverting verification must remove the excerpt verify receipt"
    );

    // Re-verify to continue downstream checks
    let r_reverify = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/verify"))
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ACCEPT, "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from("csrf=tok&status=verified"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_reverify.status(), StatusCode::OK);
    assert!(
        root.join(format!(".evidence/_excerpts/{sid}/{ex_slug}.json"))
            .is_file()
    );

    let ws2 = Workspace::load(root).unwrap();
    let eval2 = evaluate_workspace(&ws2);
    let mc2 = &eval2.threads["t1"].states["main-claim"];
    assert_eq!(mc2.merkle_hash, orig_hash);
    assert!(mc2.taints.is_empty());
    assert_eq!(mc2.label, "Refereed pass");

    // 6. Excerpt suspect toggle POST (form + JSON) toggles suspect flag cleanly and surfaces in Sign-off modal
    let r_sus = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/suspect"))
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&suspect=1"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sus.status(), StatusCode::SEE_OTHER);
    let ws3 = Workspace::load(root).unwrap();
    assert!(ws3.library.excerpts[&sid][&ex_slug].frontmatter.suspect);

    let r_smodal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/signoff-modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let smodal_html = String::from_utf8(
        r_smodal
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(smodal_html.contains("Suspect source"));
    assert!(smodal_html.contains("Clear suspect"));
    assert!(smodal_html.contains(&format!("/library/{sid}/e/{ex_slug}/suspect")));

    let r_unsus = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/suspect"))
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ACCEPT, "application/json")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from("csrf=tok&suspect=0"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unsus.status(), StatusCode::OK);
    let u_json: serde_json::Value =
        serde_json::from_slice(&r_unsus.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(u_json["ok"], true);
    assert_eq!(u_json["suspect"], false);

    // 7. Read-only mode strips Mark verified from modal and rejects POST /suspect and /verify-all
    let st_ro = Arc::new(AppState::new(
        canon,
        AccessMode::ReadOnly,
        "tok".into(),
        vec![],
    ));
    let app_ro = build_router(st_ro);
    let r_ro_sus = app_ro
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/e/{ex_slug}/suspect"))
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&suspect=1"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_sus.status(), StatusCode::NOT_FOUND);

    let r_ro_va = app_ro
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/library/{sid}/excerpts/verify-all"))
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_va.status(), StatusCode::NOT_FOUND);

    let r_ro_modal = app_ro
        .oneshot(
            Request::builder()
                .uri("/signoff-modal")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_modal.status(), StatusCode::OK);
    let ro_modal_html = String::from_utf8(
        r_ro_modal
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!ro_modal_html.contains("Mark verified"));

    // 8. StaticExport mode omits live `/signoff-modal` buttons & dialog from Board HTML
    let ws_exp = Workspace::load(root).unwrap();
    let eval_exp = evaluate_workspace(&ws_exp);
    let static_board_html = crate::web::views::render_graph_page(
        &ws_exp,
        &ws_exp.threads["t1"],
        &eval_exp,
        crate::graph::GraphScope::Thread("t1"),
        None,
        PageChrome::static_export(false),
    );
    assert!(!static_board_html.contains(r#"<dialog id="cb-signoff-modal""#));
    assert!(!static_board_html.contains(r#"<button type="button" id="cb-insp-signoff-btn""#));
    assert!(!static_board_html.contains(r#"<button type="button" id="cb-signoff-all-btn""#));
    assert!(!static_board_html.contains(r#"<button type="button" id="cb-signoff-btn""#));
    assert!(!static_board_html.contains(r#"<button type="button" id="cb-preview-btn""#));
    assert!(!static_board_html.contains(r#"<div id="cb-preview-drawer""#));

    // 9. Clean RefereedPass claim has passed_tainted == 0 in WorkspaceProgressStats
    let ws_stats = crate::ledger::WorkspaceProgressStats::compute(&ws_exp, &eval_exp, None, &[]);
    assert_eq!(ws_stats.refereed_pass, 1);
    assert_eq!(
        ws_stats.passed_tainted, 0,
        "clean untainted RefereedPass must not be counted as passed_tainted"
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "legacy web integration test; split into src/web/tests/ submodules in P2-25"
)]
async fn swarm_api_board_button_csrf_validation_and_readonly_isolation() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-web", "t1", VerificationMode::Hybrid).unwrap();
    crate::workspace::create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
    crate::workspace::create_card(root, "t1", "top-b", "Top B", CardKind::Claim).unwrap();
    crate::workspace::update_claim_link(root, "t1", "top-b", "deps", "leaf-a", true).unwrap();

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

    // Initialize git repo so Swarm git check passes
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
    let st = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // Board renders Swarm button & modal in LocalEdit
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
    assert!(board_html.contains(r#"id="cb-swarm-btn""#));
    assert!(board_html.contains(r#"id="cb-swarm-modal""#));
    assert!(board_html.contains(r#"id="cb-swarm-preflight""#));
    assert!(board_html.contains(r#"data-cook-pan="1""#));
    assert!(board_html.contains(r#"id="cb-swarm-dev-model""#));
    assert!(board_html.contains(r#"id="cb-swarm-ref-model""#));
    assert!(board_html.contains(r#"id="cb-swarm-commit-ws""#));
    assert!(board_html.contains(r#"id="cb-swarm-drawer""#));
    assert!(board_html.contains(r#"src="/assets/js/nav.js""#));
    assert!(
        crate::web::assets::app_js("nav.js")
            .unwrap()
            .contains(r#"document.querySelector("dialog[open]")"#),
        "live workspace reload must defer while a <dialog open> modal is active"
    );

    // GET /api/swarm/preflight returns structured env + driver catalog
    let r_pf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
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
    assert!(pf_json.get("env").is_some());
    assert!(pf_json.get("git").is_some());
    assert_eq!(pf_json["git"]["is_git_repo"], true);
    assert_eq!(pf_json["git"]["has_head"], true);
    assert_eq!(pf_json["git"]["blockers"].as_array().unwrap().len(), 0);
    assert!(pf_json.get("drivers").and_then(|d| d.as_array()).is_some());

    // Create an uncommitted card -> preflight flags git_uncommitted_targets + can_one_click_commit
    crate::workspace::create_card(root, "t1", "uncomm-c", "Uncommitted C", CardKind::Claim)
        .unwrap();
    let r_pf_dirty = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/swarm/preflight")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pf_dirty: serde_json::Value =
        serde_json::from_slice(&r_pf_dirty.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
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
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/commit-workspace")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cw_nocsrf.status(), StatusCode::FORBIDDEN);

    // With valid CSRF, POST /api/swarm/commit-workspace commits uncomm-c and clears preflight blockers
    let r_cw_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/commit-workspace")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-csrf", "tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cw_ok.status(), StatusCode::OK);
    let cw_json: serde_json::Value =
        serde_json::from_slice(&r_cw_ok.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(cw_json["committed"], true);
    let r_pf_clean = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/swarm/preflight")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pf_clean: serde_json::Value =
        serde_json::from_slice(&r_pf_clean.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(pf_clean["git"]["can_one_click_commit"], false);
    assert_eq!(pf_clean["git"]["blockers"].as_array().unwrap().len(), 0);

    // POST /api/swarm/cooldowns/clear enforces CSRF
    let r_cd_nocsrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/cooldowns/clear")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cd_nocsrf.status(), StatusCode::FORBIDDEN);
    let r_cd_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/cooldowns/clear")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-csrf", "tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cd_ok.status(), StatusCode::OK);

    // Missing CSRF -> 403
    let r_nocsrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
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
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from(
                    r#"{"targets":[{"thread":"t1","card":"leaf-a"},{"thread":"t1","card":"top-b"}],"dev_driver":"stub","referee_driver":"stub"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pair.status(), StatusCode::BAD_REQUEST);
    let pair_txt = String::from_utf8(
        r_pair
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        pair_txt.contains("`top-b` depends on `leaf-a`: cannot run both in one wave"),
        "expected ancestor/descendant blocker message, got: {pair_txt}"
    );

    // Retired standalone Cook web routes return 404 even in LocalEdit mode
    let r_runs_404 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/runs")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_runs_404.status(), StatusCode::NOT_FOUND);
    let r_cook_404 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/cook")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cook_404.status(), StatusCode::NOT_FOUND);

    // GET /api/swarm/status returns null run when idle
    let r_idle = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/swarm/status")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_idle.status(), StatusCode::OK);
    let idle_json: serde_json::Value =
        serde_json::from_slice(&r_idle.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(idle_json["run"].is_null());

    // Read-only mode hides Swarm button and omits all /api/swarm/* routes (404)
    let st_ro = Arc::new(AppState::new(
        canon,
        AccessMode::ReadOnly,
        "tok".into(),
        vec![],
    ));
    let app_ro = build_router(st_ro);
    let r_ro_board = app_ro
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
    let ro_board_html = String::from_utf8(
        r_ro_board
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!ro_board_html.contains(r#"id="cb-swarm-btn""#));

    let r_ro_pf = app_ro
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/swarm/preflight")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_pf.status(), StatusCode::NOT_FOUND);

    let r_ro_start = app_ro
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_start.status(), StatusCode::NOT_FOUND);

    let r_ro_commit = app_ro
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/commit-workspace")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ro_commit.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn partial_navigation_and_http_caching_work_across_workbench_and_library() {
    let dir = tempfile::tempdir().unwrap();
    init_workspace(dir.path(), "softnav", "t1", VerificationMode::Hybrid).unwrap();
    let t1 = dir.path().join("threads/t1/cards");
    fs::write(
        t1.join("lem-a.md"),
        "+++\ntitle = \"Lemma A\"\n+++\n\n## Statement\n$a = 1$.\n\n## Proof\nDone.\n",
    )
    .unwrap();
    fs::write(
        t1.join("lem-b.md"),
        "+++\ntitle = \"Lemma B\"\ndeps = [\"lem-a\"]\n+++\n\n## Statement\n$b = 2$.\n\n## Proof\nBy [[lem-a]].\n",
    )
    .unwrap();

    // Add a real minimal PDF source + two excerpts
    let blobs = dir.path().join("library/blobs");
    fs::create_dir_all(&blobs).unwrap();
    fs::write(blobs.join("paper.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    fs::write(
        dir.path().join("library/index.toml"),
        "[sources.paper]\ncitation = \"Paper (2025)\"\nprovenance = \"local_pdf\"\npdf_blob = \"blobs/paper.pdf\"\n",
    )
    .unwrap();
    let ex_dir = dir.path().join("library/excerpts/paper");
    fs::create_dir_all(&ex_dir).unwrap();
    fs::write(
        ex_dir.join("thm-1.md"),
        "+++\ntitle = \"Theorem 1\"\npages = \"4\"\npage_start = 4\nstatus = \"verified\"\n+++\n\nLet $x > 0$.\n",
    )
    .unwrap();
    fs::write(
        ex_dir.join("thm-2.md"),
        "+++\ntitle = \"Theorem 2\"\npages = \"49-50\"\nstatus = \"draft\"\n+++\n\nThen $x^2 > 0$.\n",
    )
    .unwrap();

    let state = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(state);

    // 1. Vendored asset gets max-age cache; app.css gets ETag + 304 Not Modified
    let r_htmx = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/htmx.min.js")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_htmx.status(), StatusCode::OK);
    assert!(
        r_htmx
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("max-age=86400")
    );

    let r_css = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.css")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_css.status(), StatusCode::OK);
    let css_etag = r_css
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let r_css_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.css")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::IF_NONE_MATCH, &css_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_css_304.status(), StatusCode::NOT_MODIFIED);

    // 2. Library PDF blob gets private max-age + ETag + 304 Not Modified
    let r_pdf = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/pdf/paper")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pdf.status(), StatusCode::OK);
    let pdf_etag = r_pdf
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        r_pdf
            .headers()
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("max-age=3600")
    );
    let r_pdf_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/pdf/paper")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::IF_NONE_MATCH, &pdf_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_pdf_304.status(), StatusCode::NOT_MODIFIED);

    // 3. Workbench normal HTML sets Vary + no-store; partial header returns JSON panes
    let r_wb_html = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/lem-b")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb_html.status(), StatusCode::OK);
    assert_eq!(
        r_wb_html.headers().get(header::VARY).unwrap(),
        "X-Autocrank-Partial"
    );
    assert_eq!(
        r_wb_html.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let wb_html = String::from_utf8(
        r_wb_html
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_html.contains(r#"id="wb-center""#));
    assert!(wb_html.contains(r#"id="wb-right""#));

    let r_wb_part = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/lem-b")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-partial", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb_part.status(), StatusCode::OK);
    assert_eq!(
        r_wb_part.headers().get(header::VARY).unwrap(),
        "X-Autocrank-Partial"
    );
    let wb_json: serde_json::Value =
        serde_json::from_slice(&r_wb_part.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(wb_json["thread"], "t1");
    assert_eq!(wb_json["card_id"], "lem-b");
    assert!(wb_json["center_html"].as_str().unwrap().contains("Lemma B"));
    assert!(wb_json["right_html"].as_str().unwrap().contains("lem-a"));

    // 4. Library partial header returns typed JSON with PDF metadata & mode
    let r_lib_part = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/paper/e/thm-1")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-partial", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_lib_part.status(), StatusCode::OK);
    assert_eq!(
        r_lib_part.headers().get(header::VARY).unwrap(),
        "X-Autocrank-Partial"
    );
    let lib_json: serde_json::Value =
        serde_json::from_slice(&r_lib_part.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(lib_json["mode"], "excerpt");
    assert_eq!(lib_json["active_source"], "paper");
    assert_eq!(lib_json["active_excerpt"], "thm-1");
    assert_eq!(lib_json["pdf_source"], "paper");
    assert_eq!(lib_json["pdf_page"], 4);
    assert_eq!(
        lib_json["pdf_iframe_url"],
        "/library/pdf/paper#page=4&navpanes=0&pagemode=none"
    );

    // Excerpt with only `pages = "49-50"` (no explicit `page_start`) falls back to page 49.
    let r_lib_part2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/paper/e/thm-2")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-partial", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_lib_part2.status(), StatusCode::OK);
    let lib_json2: serde_json::Value =
        serde_json::from_slice(&r_lib_part2.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(lib_json2["pdf_page"], 49);
    assert_eq!(
        lib_json2["pdf_iframe_url"],
        "/library/pdf/paper#page=49&navpanes=0&pagemode=none"
    );

    let r_src_part = app
        .oneshot(
            Request::builder()
                .uri("/library/paper")
                .header(header::HOST, "127.0.0.1:8765")
                .header("x-autocrank-partial", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_src_part.status(), StatusCode::OK);
    let src_json: serde_json::Value =
        serde_json::from_slice(&r_src_part.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(src_json["mode"], "source");
    assert_eq!(src_json["pdf_source"], "paper");
    assert!(src_json["pdf_page"].is_null());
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
                }),
                ..Default::default()
            },
        )
        .unwrap();
    }

    let canon = root.canonicalize().unwrap();
    let st = Arc::new(AppState::new(
        canon,
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    // 1. Workbench card view on root-lem: separated panels + granular header breakdown, no "Tainted:"
    let r_wb = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/root-lem?filter=signoff")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb.status(), StatusCode::OK);
    let wb_html = String::from_utf8(
        r_wb.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_html.contains("1 sign-off · 1 source caveat"));
    assert!(!wb_html.contains("Tainted:"));
    assert!(wb_html.contains("<h2>Human sign-off</h2>"));
    assert!(wb_html.contains("<h2>Source caveats</h2>"));
    assert!(wb_html.contains(">Sign-off</a>"));
    // Direct-root Sign-off sidebar filter includes root-lem and excludes inherited-only down-lem.
    assert!(wb_html.contains(r#"data-card-key="t1/root-lem""#));
    assert!(!wb_html.contains(r#"data-card-key="t1/down-lem""#));

    // Legacy ?filter=stale alias maps cleanly to the same direct-root Sign-off filter.
    let r_legacy = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/root-lem?filter=stale")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let legacy_html = String::from_utf8(
        r_legacy
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(legacy_html.contains(r#"data-card-key="t1/root-lem""#));
    assert!(!legacy_html.contains(r#"data-card-key="t1/down-lem""#));

    // 2. Board uses SRC? badge and updated legend, never TAINT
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
    assert!(board_html.contains("SRC?"));
    assert!(board_html.contains("Stale / Deps / Source"));
    assert!(!board_html.contains("Stale / Tainted"));

    // 3. Stats page renders Flagged instead of Tainted
    let r_stats = app
        .oneshot(
            Request::builder()
                .uri("/stats")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let stats_html = String::from_utf8(
        r_stats
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(stats_html.contains("2 flagged"));
    assert!(!stats_html.contains("2 tainted"));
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
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let canon = root.canonicalize().unwrap();
    let state = Arc::new(AppState::new(
        canon,
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(state);

    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html1 =
        String::from_utf8(r1.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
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
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html2 =
        String::from_utf8(r2.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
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
    });
    ws0.save_evidence("t1", "c1", &ev_unk).unwrap();
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html3 =
        String::from_utf8(r3.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html3.contains("family unknown"));
    assert!(!html3.contains("cross-family"));

    // 4. Swarm modal includes hidden-by-default second-opinion controls when frontier is non-empty
    //    (write a local runnable `sh` driver so the test does not depend on ambient CLIs in CI/Nix sandboxes).
    fs::write(
        root.join("drivers.toml"),
        "[drivers.stub]\nkind = \"cli\"\ncmd = [\"sh\"]\nstdin_prompt = true\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c2.md"),
        "+++\ntitle = \"Open Frontier Claim\"\n+++\n\n## Statement\n\nFor all $k \\ge 1$, $k + 1 > k$.\n\n## Proof\n\nDraft proof pending referee.\n",
    )
    .unwrap();
    let r_board = app
        .oneshot(
            Request::builder()
                .uri("/t/t1/graph")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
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
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let canon = root.canonicalize().unwrap();
    let state = Arc::new(AppState::new(
        canon,
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));

    // 1. Workbench renders Referee ABSTAIN blocker, Sign-off tab includes c1, preview drawer shows ABSTAIN.
    let wb_html = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1?filter=signoff")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_html.contains("Referee ABSTAIN:"));
    assert!(wb_html.contains("External table not inlined."));
    assert!(wb_html.contains("referee abstained on current hash"));

    let drawer_html = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1/preview-drawer")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(drawer_html.contains("Referee ABSTAIN: External table not inlined."));
    assert!(!drawer_html.contains("Clean on current revision."));

    // 2. POST /verify with empty note on ABSTAIN MUST fail with 400!
    let r_empty = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={}&note=", state.csrf_token)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

    // 3. POST /verify with waive_gap=1 on ABSTAIN MUST fail with 400!
    let r_waive = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "csrf={}&waive_gap=1&note=checked",
                    state.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_waive.status(), StatusCode::BAD_REQUEST);

    // 4. POST /verify with non-empty note succeeds and records override warning.
    let r_ok = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "csrf={}&note=Checked+table+by+hand",
                    state.csrf_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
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
    let app2 = build_router(state);
    let unanch_html = String::from_utf8(
        app2.oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec(),
    )
    .unwrap();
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
    });
    ws0.save_evidence("t1", "c1", &ev_rec).unwrap();
    crate::workspace::lock_card_statement(&ws0, "t1", "c1", false).unwrap();

    let canon = root.canonicalize().unwrap();
    let state = Arc::new(AppState::new(
        canon,
        AccessMode::LocalEdit,
        "csrf-kind".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));

    // 1. Locked card refuses kind change and redirects with ?err=...
    let r_locked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/kind")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=csrf-kind&kind=definition"))
                .unwrap(),
        )
        .await
        .unwrap();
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
    // Rendering the redirected URL shows the error alert banner
    let locked_page = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(loc_locked)
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(locked_page.contains(r#"<div class="alert error">"#));
    assert!(locked_page.contains("has a locked statement"));

    // 2. Unlock, then try downgrade without force -> refuses because substantive proof exists
    let ws1 = Workspace::load(root).unwrap();
    crate::workspace::lock_card_statement(&ws1, "t1", "c1", true).unwrap();
    let r_noforce = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/kind")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=csrf-kind&kind=definition"))
                .unwrap(),
        )
        .await
        .unwrap();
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
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/kind")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=csrf-kind&kind=definition&force=1"))
                .unwrap(),
        )
        .await
        .unwrap();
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

    let def_html = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !def_html.contains("dot-red"),
        "downgraded Definition must not show stale referee red dot"
    );
    assert!(
        !def_html.contains("dot-amber"),
        "downgraded Definition must not show stale referee amber dot"
    );
    assert!(
        def_html.contains("Prior claim referee record"),
        "prior claim referee record should be kept quietly in collapsed details"
    );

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
    let created = crate::workspace::create_card_from_excerpt(
        root,
        "t1",
        &ex_ref,
        crate::workspace::FromExcerptOptions {
            explicit_slug: Some("audit-thm-1"),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(created.slug, "audit-thm-1");

    // Workbench shows Audited excerpt link and excludes it from + Link picker
    let audit_html = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/audit-thm-1")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(audit_html.contains("Audited excerpt"));
    assert!(audit_html.contains(&format!(r#"href="/library/{sid}/e/{ex_slug}?t=t1""#)));
    assert!(
        !audit_html.contains(&format!(r#"value="{ex_ref}""#)),
        "audited_excerpt must be filtered out of + Link premise/source picker"
    );

    // Library excerpt view renders Audited by (1)
    let lib_html = String::from_utf8(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/library/{sid}/e/{ex_slug}"))
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(lib_html.contains("Audited by (1)"));
    assert!(lib_html.contains("/t/t1/c/audit-thm-1"));

    // Static export succeeds with valid audited_excerpt AND also when audited_excerpt is dangling
    let out1 = tempdir().unwrap();
    let rep1 = crate::export::export_static_site(root, out1.path(), false).unwrap();
    assert!(rep1.pages > 0);
    crate::export::assert_static_export_valid(out1.path());

    // Add a card with a dangling audited_excerpt -> must render plain code (no broken <a>) so export passes
    create_card(root, "t1", "dangling-ae", "Dangling Audit", CardKind::Claim).unwrap();
    let dangling_path = root.join("threads/t1/cards/dangling-ae.md");
    std::fs::write(
        &dangling_path,
        "+++\nid = \"dangling-ae\"\ntitle = \"Dangling Audit\"\nkind = \"claim\"\naudited_excerpt = \"ghost#missing\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    let out2 = tempdir().unwrap();
    let rep2 = crate::export::export_static_site(root, out2.path(), false).unwrap();
    assert!(rep2.pages > 0);
    crate::export::assert_static_export_valid(out2.path());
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
    crate::workspace::create_card_from_excerpt(
        root,
        "t1",
        &ex_ref,
        crate::workspace::FromExcerptOptions {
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

    let canon = root.canonicalize().unwrap();
    let ro_state = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::ReadOnly,
        String::new(),
        vec!["127.0.0.1:8765".into()],
    ));
    let ro_app = build_router(ro_state);

    // 1. ReadOnly allows ?mode=excerpt fidelity-prompt, but rejects arbitrary git refs!
    let r_ex = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/fidelity-prompt?mode=excerpt")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ex.status(), StatusCode::OK);
    let body_ex = String::from_utf8(
        r_ex.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body_ex.contains("Statement Fidelity Audit"));
    assert!(body_ex.contains("[BEFORE:1]"));

    let r_bad_ref = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1/fidelity-prompt?mode=git&against=swarm/secret")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_ref.status(), StatusCode::BAD_REQUEST);

    // 2. ReadOnly Workbench shows collapsed Statement fidelity check & Last check, with zero POST forms
    let ro_wb = String::from_utf8(
        ro_app
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c1")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(ro_wb.contains("Statement fidelity check"));
    assert!(ro_wb.contains("Copy blind fidelity prompt"));
    assert!(ro_wb.contains("Exact match."));
    assert!(ro_wb.contains(r#"data-has-auto="1""#));
    assert!(!ro_wb.contains("is-fid-unavailable"));
    assert!(!ro_wb.to_ascii_lowercase().contains("method=\"post\""));

    // 2b. Plain card with no git history and no audited_excerpt dims fidelity controls and returns web-friendly error
    crate::workspace::create_card(root, "t1", "c2", "Plain claim", CardKind::Claim).unwrap();
    let live_state = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok-fid".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let live_app = build_router(live_state);
    let live_c2 = String::from_utf8(
        live_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/t/t1/c/c2")
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(live_c2.contains("is-fid-unavailable"));
    assert!(live_c2.contains("(no baseline)"));
    assert!(live_c2.contains(r#"data-has-auto="0""#));
    assert!(live_c2.contains(r#"id="wb-fid-copy" type="button" class="btn-link" disabled"#));

    let r_nobase = live_app
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c2/fidelity-prompt")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_nobase.status(), StatusCode::BAD_REQUEST);
    let nobase_msg = String::from_utf8(
        r_nobase
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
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
async fn css_hidden_rule_retired_runs_and_notes_job_refresh() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "test", "t1", VerificationMode::Informal).unwrap();
    std::fs::write(
        root.join("threads/t1/notes/draft.tex"),
        "\\documentclass{article}\n\\begin{document}\nHi\n\\end{document}\n",
    )
    .unwrap();

    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(Arc::clone(&st));

    // 1. Global [hidden] rule is present in /assets/app.css
    let r_css = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.css")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_css.status(), StatusCode::OK);
    let css = String::from_utf8(
        r_css
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(css.contains("[hidden] { display: none !important; }"));

    // 2. Retired /t/t1/runs returns 404 while /api/jobs/{id}/stream remains mounted
    let r_runs = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/runs")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_runs.status(), StatusCode::NOT_FOUND);
    let r_job = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/jobs/nonexistent/stream")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_job.status(), StatusCode::NOT_FOUND);
    let job_txt = String::from_utf8(
        r_job
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(job_txt, "Job not found");

    // 3. Notes live job stream preserves ?file=draft.tex on its Refresh link without ?job=
    let r_notes = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/notes?file=draft.tex&job=manuscript-42")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_notes.status(), StatusCode::OK);
    let notes_html = String::from_utf8(
        r_notes
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(notes_html.contains(r#"id="note-job-status""#));
    assert!(notes_html.contains(r#"id="note-job-refresh""#));
    assert!(notes_html.contains(r#"href="/t/t1/notes?file=draft.tex""#));
}

#[tokio::test]
async fn board_cook_non_frontier_option_a_toolbar_scope_and_preflight() {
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

    let canon = root.canonicalize().unwrap();
    let st = Arc::new(AppState::new(
        canon.clone(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. Thread-scoped /t/t1/graph: 0 frontier cookable claims, 2 non-frontier claims (`top-nf`, `grand-nf`),
    //    `t2/ext-leaf` is external portal so excluded from /t/t1/graph cook scope -> Option A secondary `Cook (2)`!
    let r_t1 = app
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
    assert_eq!(r_t1.status(), StatusCode::OK);
    let html_t1 = String::from_utf8(
        r_t1.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        html_t1.contains(
            r#"id="cb-swarm-btn" data-toolbar-mode="non-frontier" data-idle-label="Cook (2)""#
        ),
        "expected secondary Cook (2) toolbar button in 0-frontier state"
    );
    assert!(
        !html_t1.contains(r#"id="cb-swarm-btn" class="primary""#),
        "Cook (M) toolbar button must be secondary, not primary"
    );
    assert!(html_t1.contains(r#"id="cb-insp-cook-btn""#));
    assert!(html_t1.contains("Cook non-frontier claims"));
    assert!(html_t1.contains("Open upstream dependencies: passing cards remain DEPS until upstream settles; later upstream edits mark receipts Stale (proof text stays)."));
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
    let r_all = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/graph")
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
    assert!(html_all.contains(r#"id="cb-swarm-btn" class="primary" data-toolbar-mode="frontier" data-idle-label="Cook (1)""#));
    assert!(html_all.contains(r#"value="t2/ext-leaf""#));

    // 3. /api/swarm/preflight includes non-frontier `t1/top-nf` in `target_dirty_by_card`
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
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/swarm/start")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/json")
                .header("x-autocrank-csrf", "tok")
                .body(Body::from(
                    r#"{"targets":[{"thread":"t1","card":"top-nf"},{"thread":"t1","card":"grand-nf"}],"dev_driver":"stub","referee_driver":"stub","step_timeout_mins":15}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_trans.status(), StatusCode::BAD_REQUEST);
    let trans_txt = String::from_utf8(
        r_trans
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        trans_txt.contains("`grand-nf` depends on `top-nf`: cannot run both in one wave"),
        "inactive intermediate must not bypass ancestor/descendant check: {trans_txt}"
    );

    // 5. POST /api/swarm/start rejects ABSTAIN card `t1/leaf-abst` and inactive `t1/mid-parked`
    for bad_card in ["leaf-abst", "mid-parked"] {
        let r_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/swarm/start")
                    .header(header::HOST, "127.0.0.1:8765")
                    .header("content-type", "application/json")
                    .header("x-autocrank-csrf", "tok")
                    .body(Body::from(format!(
                        r#"{{"targets":[{{"thread":"t1","card":"{bad_card}"}}],"dev_driver":"stub","referee_driver":"stub"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_bad.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for uncookable card {bad_card}"
        );
    }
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
    crate::workspace::update_claim_link(dir.path(), "t1", "c1", "conventions", "laplacian", true)
        .unwrap();

    let st = Arc::new(AppState::new(
        dir.path().canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec![],
    ));
    let app = build_router(st);

    // 1. Ledger page renders the 2A shell, hides empty legacy sources, and includes shadowed override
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
#[expect(
    clippy::too_many_lines,
    reason = "legacy web integration test; split into src/web/tests/ submodules in P2-25"
)]
async fn dead_end_cards_morphing_migration_merkle_referee_board_and_stats() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "dead-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim).unwrap();

    // Give main-thm a real inline proof, then morph CLAIM -> DEAD -> CLAIM losslessly.
    let main_path = root.join("threads/t1/cards/main-thm.md");
    fs::write(
        &main_path,
        "+++\ntitle = \"Main Theorem\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nAttempted induction on $n$ using the naive inequality.\n\n## Notes\n\nOriginal note.\n",
    )
    .unwrap();

    // Refuses without force when proof exists
    assert!(
        crate::workspace::set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, false).is_err()
    );
    // Morph CLAIM -> DEAD with force=true archives proof draft under ## Notes and adds ## Obstruction
    let m1 =
        crate::workspace::set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, true).unwrap();
    assert!(m1.changed);
    let after_dead = fs::read_to_string(&main_path).unwrap();
    assert!(after_dead.contains("kind = \"dead_end\""));
    assert!(after_dead.contains("## Approach"));
    assert!(after_dead.contains("## Obstruction"));
    assert!(after_dead.contains("### Prior proof draft"));
    assert!(after_dead.contains("Attempted induction on $n$"));
    assert!(after_dead.contains("Original note."));

    // Fill in a concrete obstruction and revive DEAD -> CLAIM
    let with_obs = after_dead.replace(
        "Record the concrete obstruction or counterexample here.",
        "Counterexample at $n = 2$: $f(2) = -1$.",
    );
    fs::write(&main_path, with_obs).unwrap();
    let m2 =
        crate::workspace::set_card_kind(root, "t1", "main-thm", CardKind::Claim, false).unwrap();
    assert!(m2.changed);
    let after_revive = fs::read_to_string(&main_path).unwrap();
    assert!(after_revive.contains("## Statement"));
    assert!(after_revive.contains("## Proof"));
    assert!(after_revive.contains("### Prior obstruction"));
    assert!(after_revive.contains("Counterexample at $n = 2$"));
    assert!(after_revive.contains("### Prior proof draft"));

    // Test migrate_routes converting legacy routes.toml -> DEAD cards + scratch.md
    crate::workspace::add_route(
        root,
        "t1",
        Some("old-sieve"),
        RouteEntry {
            title: "Legacy Sieve Dead End".into(),
            status: RouteStatus::DeadEnd,
            summary: "Try Selberg sieve directly.".into(),
            obstacle: "Parity barrier blocks lower bound.".into(),
            revisit_when: "If bilinear estimate improves.".into(),
            claims: vec!["main-thm".into()],
            updated_at: None,
        },
    )
    .unwrap();
    crate::workspace::add_route(
        root,
        "t1",
        Some("active-plan"),
        RouteEntry {
            title: "Active Strategy Note".into(),
            status: RouteStatus::Active,
            summary: "Use spectral flattening.".into(),
            obstacle: String::new(),
            revisit_when: String::new(),
            claims: vec![],
            updated_at: None,
        },
    )
    .unwrap();
    let mig = crate::workspace::migrate_routes(root).unwrap();
    assert_eq!(mig.routes_files_removed, 1);
    assert_eq!(mig.dead_end_cards_created.len(), 1);
    assert_eq!(mig.scratch_notes_migrated, 1);
    assert!(!root.join("threads/t1/routes.toml").exists());
    let scratch = fs::read_to_string(root.join("threads/t1/notes/scratch.md")).unwrap();
    assert!(scratch.contains("Active Strategy Note"));

    // Create a second DEAD card branching from base-lem and targeting main-thm, plus a thread-wide DEAD card,
    // and attach a falsification counterexample check that exits non-zero (using built-in `sh` runner for portability).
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
    // Bind falsification check on dead-branch and run it (non-zero exit = cx witness!)
    let db_path = root.join("threads/t1/cards/dead-branch.md");
    let db_raw = fs::read_to_string(&db_path).unwrap();
    let db_with_chk = db_raw.replacen(
        "checks = []\n+++\n",
        "\n[[checks]]\nid = \"cx\"\nrunner = \"sh\"\npath = \"checks/cx_witness.sh\"\nkind = \"falsification\"\n+++\n",
        1,
    );
    fs::write(&db_path, db_with_chk).unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let _rec = crate::runners::run_bound_check(&ws0, "t1", "dead-branch", "cx")
        .await
        .unwrap();

    // Create an unattached thread-wide DEAD card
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

    // Record a run ledger entry on dead-branch to verify Stats preserves compute telemetry
    crate::ledger::write_run_ledger_entry(
        root,
        &crate::ledger::RunLedgerEntry {
            schema_version: crate::ledger::LEDGER_SCHEMA_VERSION,
            run_id: "run-dead-1".into(),
            recorded_at: chrono::Utc::now(),
            task_type: "referee".into(),
            role: "referee".into(),
            thread: "t1".into(),
            card: Some("dead-branch".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "mock".into(),
            model: Some("mock-m".into()),
            effort: None,
            harness: "mock".into(),
            wall_ms: 420,
            raw_outcome: "FAIL".into(),
            policy_flags: vec![],
            requests: vec![crate::drivers::TokenUsage {
                input_tokens: 1000,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 250,
            }],
        },
    )
    .unwrap();

    // Editing upstream live card `base-lem` must NOT stale `dead-branch`'s cx witness receipt!
    let base_path = root.join("threads/t1/cards/base-lem.md");
    let base_orig = fs::read_to_string(&base_path).unwrap();
    fs::write(&base_path, format!("{base_orig}\nExtra proof detail.\n")).unwrap();

    // Adding `targets` on a live Claim card is cleanly rejected
    assert!(
        crate::workspace::update_claim_link(root, "t1", "main-thm", "targets", "base-lem", true)
            .is_err()
    );

    let ws = Workspace::load(root).unwrap();
    let ws_eval = evaluate_workspace(&ws);

    // Merkle: DEAD card has EpistemicState::DeadEnd + "cx" witness glyph, has_failed_check == false,
    // stays current even after base-lem was edited, is excluded from Frontier,
    // and NOT counted in count_direct_card_uses of base-lem!
    let db_st = ws_eval.card("t1", "dead-branch").unwrap();
    assert_eq!(db_st.state, EpistemicState::DeadEnd);
    assert_eq!(db_st.label, "Dead end (cx witness)");
    assert!(!db_st.has_failed_check);
    assert_eq!(crate::graph::card_status_glyph(db_st).quiet_code, "cx");
    assert_eq!(
        crate::graph::count_direct_card_uses(&ws, "t1", "base-lem"),
        0
    );
    let frontier = crate::merkle::compute_next_frontier(&ws, &ws_eval, Some("t1"));
    assert!(
        frontier
            .iter()
            .all(|f| f.card != "dead-branch" && f.card != "dead-global")
    );
    assert!(crate::merkle::check_card_cookable(&ws, &ws_eval, "t1", "dead-branch").is_err());

    // Prompts: Develop prompt injects dead ends, blind Referee prompt strictly excludes them!
    let dev_prompt = crate::referee::compose_prompt(
        &ws,
        "t1",
        Some("main-thm"),
        crate::referee::PromptRole::Develop,
    )
    .unwrap();
    assert!(dev_prompt.contains("Pruned approaches & dead ends"));
    assert!(dev_prompt.contains("Branching Naive Bound"));
    assert!(dev_prompt.contains("Legacy Sieve Dead End"));

    let ref_prompt = crate::referee::compose_prompt(
        &ws,
        "t1",
        Some("main-thm"),
        crate::referee::PromptRole::Referee,
    )
    .unwrap();
    assert!(!ref_prompt.contains("Branching Naive Bound"));
    assert!(!ref_prompt.contains("Legacy Sieve Dead End"));
    assert!(!ref_prompt.contains("Thread-Wide Dead Idea"));

    // Manuscript precheck flags citations to DEAD card slugs
    let mpre = crate::manuscript::run_manuscript_prechecks_for_path(
        "\\section{Main}\nBy \\ref{dead-branch}, we conclude.",
        "notes/paper.tex",
        ws.threads.get("t1"),
    );
    assert!(mpre.warnings.iter().any(|w| w.code == "dead_end_ref"));

    // Stats excludes DEAD cards from active_cards/claims while surfacing dead_ends and preserving ledger telemetry
    let entries = crate::ledger::load_run_ledger(root, Some("t1"));
    let stats = crate::ledger::WorkspaceProgressStats::compute(&ws, &ws_eval, Some("t1"), &entries);
    assert_eq!(stats.claims, 2);
    assert_eq!(stats.active_cards, 2);
    assert_eq!(stats.dead_ends, 3);
    let summary = crate::ledger::summarize_ledger(&entries);
    assert_eq!(summary.total_runs, 1);
    assert_eq!(summary.total_input_tokens, 1000);

    // Board & Preview Drawer & Workbench rendering
    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);
    let r_graph = app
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
    assert_eq!(r_graph.status(), StatusCode::OK);
    let graph_html = String::from_utf8(
        r_graph
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(graph_html.contains(r#"id="cb-dead-btn""#));
    assert!(graph_html.contains(r#"data-show-dead="0""#));
    assert!(graph_html.contains("dead:t1/dead-branch"));
    assert!(graph_html.contains("dead:t1/dead-global"));
    assert!(!graph_html.contains(r#"data-card-key="t1/dead-branch""#));

    // Workbench rendering of dead-branch shows CX WITNESS (not Stale/FAIL) and omits Statement fidelity check
    let r_wb_dead = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/dead-branch")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wb_dead.status(), StatusCode::OK);
    let wb_dead_html = String::from_utf8(
        r_wb_dead
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(wb_dead_html.contains("CX WITNESS"));
    assert!(!wb_dead_html.contains("Statement fidelity check"));
    assert!(wb_dead_html.contains("Revive as CLAIM"));

    // Preview drawer for DEAD card shows witness output and target jump chips
    let r_prev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/dead-branch/preview-drawer")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_prev.status(), StatusCode::OK);
    let prev_html = String::from_utf8(
        r_prev
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(prev_html.contains("DEAD END"));
    assert!(prev_html.contains("counterexample n=2"));
    assert!(prev_html.contains("data-cb-jump=\"card:t1/main-thm\""));
    assert!(prev_html.contains("data-cb-jump=\"card:t1/base-lem\""));

    // Active card depending on a DEAD card immediately raises a Structural blocker and blocks cook!
    crate::workspace::update_claim_link(root, "t1", "main-thm", "deps", "dead-branch", true)
        .unwrap();
    let ws2 = Workspace::load(root).unwrap();
    let eval2 = evaluate_workspace(&ws2);
    let main_st = eval2.card("t1", "main-thm").unwrap();
    assert!(
        main_st
            .taint_entries
            .iter()
            .any(|t| t.message.contains("depends on DEAD card: dead-branch"))
    );
    assert!(crate::merkle::check_card_cookable(&ws2, &eval2, "t1", "main-thm").is_err());
    let fr2 = crate::merkle::compute_next_frontier(&ws2, &eval2, Some("t1"));
    assert!(
        fr2.iter()
            .any(|f| f.card == "main-thm" && f.reason == crate::merkle::FrontierReason::Broken)
    );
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

    let mk_router = |mode: AccessMode, csrf: &str| {
        let st = Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            csrf.into(),
            vec!["127.0.0.1:8765".into()],
        ));
        build_router(st)
    };
    let fetch_html = |router: axum::Router, uri: &'static str| async move {
        let resp = router
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap()
    };

    // 1. Clean card (unrun, zero failure history): zero history drawer and zero capture forms.
    let csrf = "cx-csrf-token";
    let app = mk_router(AccessMode::LocalEdit, csrf);
    let html_clean = fetch_html(app.clone(), "/t/t1/c/c1").await;
    assert!(!html_clean.contains("rr-check-failure-history"));
    assert!(!html_clean.contains("rr-cx-capture"));

    // 2. Failing check with EMPTY stdout/stderr still renders Output <details> + Log dead end form.
    let ws1 = Workspace::load(root).unwrap();
    let r_empty = crate::runners::run_bound_check(&ws1, "t1", "c1", "cx")
        .await
        .unwrap();
    assert!(!r_empty.passed);
    let html_fail = fetch_html(app.clone(), "/t/t1/c/c1").await;
    assert!(
        html_fail.contains("(no stdout/stderr captured)"),
        "empty failing check must still render Output details"
    );
    assert!(
        html_fail.contains("class=\"rr-cx-capture\""),
        "empty failing check must still render Log dead end capture form"
    );
    // Active failing check must NOT be duplicated inside Prior check failures!
    assert!(
        !html_fail.contains("rr-check-failure-history"),
        "currently displayed failing check must not duplicate in Prior check failures"
    );

    // 3. Record a second failure containing triple backticks, then pass the check:
    // Prior check failures (2) renders collapsed with capture form in mutable mode.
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

    let html_pass = fetch_html(app.clone(), "/t/t1/c/c1").await;
    assert!(html_pass.contains("id=\"rr-check-failure-history\""));
    assert!(html_pass.contains("Prior check failures (2)"));
    assert!(html_pass.contains("class=\"rr-cx-capture\""));
    assert!(html_pass.contains("cx $n=4$"));

    // 4. Read-only mode and StaticExport show Prior check failures with ZERO POST forms!
    let ro_app = mk_router(AccessMode::ReadOnly, "");
    let html_ro = fetch_html(ro_app, "/t/t1/c/c1").await;
    assert!(html_ro.contains("Prior check failures (2)"));
    assert!(!html_ro.contains("rr-cx-capture"));
    assert!(!html_ro.contains("<form"));

    let export_dir = tmp.path().join("site");
    crate::export::export_static_site(root, &export_dir, false).unwrap();
    let exp_html = std::fs::read_to_string(export_dir.join("t/t1/c/c1/index.html")).unwrap();
    assert!(exp_html.contains("Prior check failures (2)"));
    assert!(!exp_html.contains("<form"));

    // 5. Submitting a dynamically fenced obstruction containing triple backticks + CRLF to
    // POST /t/t1/cards/new-dead-end creates a valid DEAD card with clean section splitting and 0 KaTeX errors.
    let fenced_obs = format!(
        "Check `cx` failed (exit 1).\r\n\r\n{}",
        crate::model::fence_markdown_block("text", "```\r\n## Notes\r\ncx $unclosed_math\r\n```")
    );
    let pct_encode = |s: &str| -> String {
        let mut out = String::new();
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };
    let body_form = format!(
        "csrf={}&source_card=c1&relation=target&title=Counterexample+from+cx&approach=Tested&obstruction={}",
        pct_encode(csrf),
        pct_encode(&fenced_obs)
    );
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/cards/new-dead-end")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body_form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        loc.starts_with("/t/t1/c/counterexample-from-cx"),
        "loc={loc}"
    );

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
    let lint_issues = crate::markdown::lint_katex_markdown(&dead_doc.proof_section);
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
    git_sync(&["config", "user.name", "Ada Lovelace"]);
    git_sync(&["config", "user.email", "ada@example.com"]);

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
    let st = Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        csrf.into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(st);

    let verify_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&note=Checked+line+by+line")))
                .unwrap(),
        )
        .await
        .unwrap();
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

    let fetch = |uri: String| {
        let app_c = app.clone();
        async move {
            let r = app_c
                .oneshot(
                    Request::builder()
                        .uri(&uri)
                        .header(header::HOST, "127.0.0.1:8765")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::OK, "uri={uri}");
            String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
        }
    };

    // 1. Workbench right rail shows `by Ada Lovelace`.
    let wb_html = fetch("/t/t1/c/c1".into()).await;
    assert!(wb_html.contains("by Ada Lovelace"));

    // 2. Board preview drawers show `by Ada Lovelace`, while Board page proper does NOT clutter card tiles!
    let card_drawer = fetch("/t/t1/c/c1/preview-drawer".into()).await;
    assert!(card_drawer.contains("Human sign-off:"));
    assert!(card_drawer.contains("by Ada Lovelace"));
    let ex_drawer = fetch(format!("/library/{sid}/e/{ex_slug}/preview-drawer")).await;
    assert!(ex_drawer.contains("Verified (human) by Ada Lovelace"));
    let board_html = fetch("/t/t1/graph".into()).await;
    assert!(
        !board_html.contains("Ada Lovelace"),
        "Board proper must not display signed_by on card tiles"
    );

    // 3. Library excerpt header shows `by Ada Lovelace`.
    let lib_html = fetch(format!("/library/{sid}/e/{ex_slug}")).await;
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
    let wb_anon = fetch("/t/t1/c/c1".into()).await;
    assert!(!wb_anon.contains("Ada Lovelace"));
    assert!(!wb_anon.contains("</code> by "));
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
        "lean_file",
        "formal/Demo/Defs.lean",
        true,
    )
    .unwrap();
    crate::workspace::update_claim_link(root, "t1", "def1", "lean_decls", "Demo.GapDef", true)
        .unwrap();
    assert!(
        crate::workspace::update_claim_link(
            root,
            "t1",
            "def1",
            "lean_file",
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

    let mk_router = |mode: AccessMode| {
        let st = Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            "lean-csrf".into(),
            vec!["127.0.0.1:8765".into()],
        ));
        build_router(st)
    };
    let fetch = |router: axum::Router, uri: &'static str| async move {
        let r = router
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
    };

    let app = mk_router(AccessMode::LocalEdit);
    // 1. Non-Lean card has zero Lean button and zero .ws-lean-col.
    let plain_html = fetch(app.clone(), "/t/t1/c/plain").await;
    assert!(!plain_html.contains("data-mode-btn=\"lean\""));
    assert!(!plain_html.contains("class=\"ws-lean-col\""));

    // 2. Formal Claim renders side-by-side Lean pane outside <form>, highlights target line,
    // links imported owner card `t1/def1`, shields KaTeX via ignoredClasses, and shows Inspect Lean.
    let c1_html = fetch(app.clone(), "/t/t1/c/c1").await;
    assert!(c1_html.contains("data-mode-btn=\"lean\""));
    assert!(c1_html.contains("<div id=\"split-ws\" class=\"split-workspace\""));
    assert!(c1_html.contains(
        "<form method=\"post\" action=\"/t/t1/c/c1/save\" class=\"ws-editor-col\" data-save-form=\"1\" data-inline-save=\"1\">"
    ));
    assert!(c1_html.contains("class=\"ws-lean-col\""));
    assert!(c1_html.contains(r#"src="/assets/js/core.js""#));
    assert!(crate::web::assets::app_js("core.js").unwrap().contains(
        "ignoredClasses: [\"ws-lean-col\", \"ws-diff-col\", \"diff-view\", \"sync-diff-code\"]"
    ));
    assert!(c1_html.contains("class=\"lean-line is-target\" data-lean-line=\"3\""));
    assert!(c1_html.contains("Jump to target"));
    assert!(c1_html.contains("Inspect Lean"));
    assert!(c1_html.contains("Local imports (1)"));
    assert!(c1_html.contains("href=\"/t/t1/c/def1\""));

    // 3. Definition card with lean_file also renders the Lean pane.
    let def_html = fetch(app.clone(), "/t/t1/c/def1").await;
    assert!(def_html.contains("data-mode-btn=\"lean\""));
    assert!(def_html.contains("class=\"lean-line is-target\" data-lean-line=\"2\""));

    // 4. Stale receipt after modifying imported Defs.lean surfaces Changed Lean import(s) in right rail.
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
        },
    );
    ws0.save_evidence("t1", "c1", &ev).unwrap();
    std::fs::write(
        tdir.join("formal/Demo/Defs.lean"),
        "namespace Demo\ndef GapDef (n : Nat) : Nat := n + 2\nend Demo\n",
    )
    .unwrap();
    let stale_html = fetch(app.clone(), "/t/t1/c/c1").await;
    assert!(
        stale_html.contains("Changed Lean import(s):")
            && stale_html.contains("threads/t1/formal/Demo/Defs.lean"),
        "expected changed import note in right rail"
    );

    // 5. ReadOnly mode and StaticExport BOTH render Lean pane with zero <form> tags and valid rewritten links!
    let ro_html = fetch(mk_router(AccessMode::ReadOnly), "/t/t1/c/c1").await;
    assert!(ro_html.contains("data-mode-btn=\"lean\""));
    assert!(ro_html.contains("class=\"ws-lean-col\""));
    assert!(!ro_html.contains("<form"));

    let export_dir = tmp.path().join("site");
    crate::export::export_static_site(root, &export_dir, false).unwrap();
    let exp_html = std::fs::read_to_string(export_dir.join("t/t1/c/c1/index.html")).unwrap();
    assert!(exp_html.contains("data-mode-btn=\"lean\""));
    assert!(exp_html.contains("class=\"ws-lean-col\""));
    assert!(!exp_html.contains("<form"));
    assert!(exp_html.contains("href=\"../../../../t/t1/c/def1/index.html\""));
    assert!(export_dir.join("t/t1/c/def1/index.html").is_file());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "legacy web integration test; split into src/web/tests/ submodules in P2-25"
)]
async fn library_preview_save_verify_audit_and_workbench_premise_status_work() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    init_workspace(root, "lib-ux", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_thread(
        root,
        "t2",
        "Second Thread",
        "Q2",
        VerificationMode::Informal,
    )
    .unwrap();
    let pct_encode = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };

    let pdf = root.join("paper.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    crate::library::add_local_pdf(root, &pdf, Some("Paper (2025)"), Some("paper"), false)
        .await
        .unwrap();

    // Create 3 excerpts:
    // 1. ex-draft: draft verbatim body (for Save & Verify + Audit as claim + preview-excerpt)
    // 2. ex-susp: verified + suspect (Workbench Premises must show error + suspect, never success!)
    // 3. ex-mod: verified then edited on disk (stale receipt -> Workbench Premises must show warning + modified!)
    // 4. ex-stub: empty stub excerpt (Library must NOT offer Audit as claim)
    crate::library::create_excerpt_with_body(
        root,
        "paper",
        "Draft Theorem",
        Some("4"),
        Some(4),
        ExcerptStatus::Draft,
        Some("For every $x \\in \\mathbb{R}$, $x^2 \\ge 0$."),
    )
    .unwrap();
    crate::library::create_excerpt_with_body(
        root,
        "paper",
        "Suspect Lemma",
        Some("5"),
        Some(5),
        ExcerptStatus::Verified,
        Some("Suspicious statement."),
    )
    .unwrap();
    crate::library::set_excerpt_suspect(root, "paper", "suspect-lemma", true).unwrap();

    crate::library::create_excerpt_with_body(
        root,
        "paper",
        "Modified Prop",
        Some("6"),
        Some(6),
        ExcerptStatus::Verified,
        Some("Original verified text."),
    )
    .unwrap();
    crate::library::set_excerpt_status(root, "paper", "modified-prop", ExcerptStatus::Verified)
        .unwrap();
    let mod_path = root.join("library/excerpts/paper/modified-prop.md");
    let mod_raw = std::fs::read_to_string(&mod_path).unwrap();
    std::fs::write(&mod_path, format!("{mod_raw}\nPost-verify edit.\n")).unwrap();

    crate::library::create_excerpt(
        root,
        "paper",
        "Empty Stub",
        Some("7"),
        Some(7),
        ExcerptStatus::Draft,
    )
    .unwrap();

    // Card citing both suspect-lemma and modified-prop.
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Uses Excerpts\"\nsources = [\"paper#suspect-lemma\", \"paper#modified-prop\"]\n+++\n\n## Statement\n\nFollows from cited excerpts.\n",
    )
    .unwrap();

    let csrf = "test-csrf-token";
    let app = build_router(Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        csrf.into(),
        vec!["127.0.0.1:8765".into()],
    )));

    // 1. Workbench Premises renders accurate status dot + label for suspect and modified excerpts.
    let wb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wb_resp.status(), StatusCode::OK);
    let wb_html = String::from_utf8(
        wb_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        wb_html.contains(r#"<span class="rr-status-inline error"><span class="rr-dot error"></span>suspect</span>"#),
        "expected error/suspect premise badge"
    );
    assert!(
        wb_html.contains(r#"<span class="rr-status-inline warning"><span class="rr-dot warning"></span>modified</span>"#),
        "expected warning/modified premise badge"
    );

    // 2. POST /t/t1/api/preview-excerpt strips TOML frontmatter and returns bare HTML.
    let raw_ex =
        "+++\ntitle = \"Draft Theorem\"\nstatus = \"draft\"\n+++\n\nHello **math** world.\n";
    let form_body = format!("raw_text={}", pct_encode(raw_ex));
    let prev_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/api/preview-excerpt")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("x-autocrank-csrf", csrf)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(prev_resp.status(), StatusCode::OK);
    let prev_html = String::from_utf8(
        prev_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(prev_html.contains("<strong>math</strong>"));
    assert!(!prev_html.contains("+++"));
    assert!(!prev_html.contains("status ="));
    assert!(!prev_html.contains(r#"<div class="prose">"#));

    // 3. Library page shows Save & Verify + Audit as claim on draft-theorem, hides Audit as claim on empty-stub.
    let lib_draft = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/paper/e/draft-theorem")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let lib_draft_html = String::from_utf8(
        lib_draft
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(lib_draft_html.contains("Save &amp; Verify"));
    assert!(lib_draft_html.contains("Audit as claim"));
    assert!(lib_draft_html.contains(r#"hx-post="/t/t1/api/preview-excerpt""#));
    assert!(lib_draft_html.contains(r#"id="ex-audit-form""#));

    let lib_stub = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/paper/e/empty-stub")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let lib_stub_html = String::from_utf8(
        lib_stub
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!lib_stub_html.contains("Audit as claim"));

    // 4. Save & Verify updates frontmatter status = "verified", writes receipt, and redirects cleanly.
    let ex_path = root.join("library/excerpts/paper/draft-theorem.md");
    let sha_now = || crate::merkle::sha256_bytes(&fs::read(&ex_path).unwrap());
    let save_body = format!(
        "csrf={}&expected_sha256={}&verify=1&raw_text={}",
        pct_encode(csrf),
        sha_now(),
        pct_encode(
            "+++\ntitle = \"Draft Theorem\"\npages = \"4\"\npage = 4\nstatus = \"draft\"\n+++\n\nFor every $x \\in \\mathbb{R}$, $x^2 \\ge 0$.\n"
        )
    );
    let save_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(save_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        save_resp.headers().get(header::LOCATION).unwrap(),
        "/library/paper/e/draft-theorem?msg=Saved%20%26%20verified"
    );
    let lib_after = crate::library::load_library(root);
    assert!(lib_after.is_excerpt_verified("paper", "draft-theorem"));

    // Saving a notes-only edit on an OpenedTexExact excerpt MUST preserve OpenedTexExact!
    let (verbatim_now, _) =
        crate::library::split_excerpt_body(&lib_after.excerpts["paper"]["draft-theorem"].body);
    crate::library::write_excerpt_verify_receipt(
        root,
        "paper",
        "draft-theorem",
        &verbatim_now,
        ExcerptVerifyMethod::OpenedTexExact,
        None,
    )
    .unwrap();
    let notes_raw = "+++\ntitle = \"Draft Theorem\"\npages = \"4\"\npage = 4\nstatus = \"verified\"\n+++\n\nFor every $x \\in \\mathbb{R}$, $x^2 \\ge 0$.\n\n## Notes\n\nHelpful human remark.\n";
    let notes_save_body = format!(
        "csrf={}&expected_sha256={}&raw_text={}",
        pct_encode(csrf),
        sha_now(),
        pct_encode(notes_raw)
    );
    let notes_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(notes_save_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(notes_resp.status(), StatusCode::SEE_OTHER);
    let lib_notes = crate::library::load_library(root);
    assert_eq!(
        lib_notes.excerpt_receipts["paper"]["draft-theorem"].method,
        ExcerptVerifyMethod::OpenedTexExact
    );
    assert!(lib_notes.is_excerpt_verified("paper", "draft-theorem"));

    // Plain `Save` (without verify=1) that modifies verbatim_body MUST NOT silently mint a fresh
    // HumanVerified receipt; the existing receipt stays stale (`MOD`) until explicit Save & Verify.
    let tamper_save_body = format!(
        "csrf={}&expected_sha256={}&raw_text={}",
        pct_encode(csrf),
        sha_now(),
        pct_encode(
            "+++\ntitle = \"Draft Theorem\"\npages = \"4\"\npage = 4\nstatus = \"verified\"\n+++\n\nFor every $x \\in \\mathbb{R}$, $x^2 > 0$.\n\n## Notes\n\nHelpful human remark.\n"
        )
    );
    let tamper_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(tamper_save_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tamper_resp.status(), StatusCode::SEE_OTHER);
    let lib_tampered = crate::library::load_library(root);
    assert!(
        lib_tampered.is_excerpt_receipt_stale("paper", "draft-theorem"),
        "plain Save editing verbatim_body must leave receipt stale (MOD)"
    );
    assert!(
        !lib_tampered.is_excerpt_verified("paper", "draft-theorem"),
        "plain Save editing verbatim_body must not self-certify as verified"
    );
    assert_eq!(
        lib_tampered.excerpt_receipts["paper"]["draft-theorem"].method,
        ExcerptVerifyMethod::OpenedTexExact
    );

    // Deleting the receipt and hitting plain `Save` with `status = "verified"` MUST NOT forge a receipt.
    crate::library::remove_excerpt_verify_receipt(root, "paper", "draft-theorem");
    let forge_body = format!(
        "csrf={}&expected_sha256={}&raw_text={}",
        pct_encode(csrf),
        sha_now(),
        pct_encode(notes_raw)
    );
    let forge_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(forge_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forge_resp.status(), StatusCode::SEE_OTHER);
    let lib_forged = crate::library::load_library(root);
    assert!(lib_forged.has_missing_excerpt_receipt("paper", "draft-theorem"));
    assert!(!lib_forged.is_excerpt_verified("paper", "draft-theorem"));

    // Explicit `Save & Verify` restores a fresh HumanVerified receipt cleanly.
    let reverify_body = format!(
        "csrf={}&expected_sha256={}&raw_text={}&verify=1",
        pct_encode(csrf),
        sha_now(),
        pct_encode(notes_raw)
    );
    let reverify_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/save")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(reverify_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reverify_resp.status(), StatusCode::SEE_OTHER);
    let lib_reverified = crate::library::load_library(root);
    assert!(lib_reverified.is_excerpt_verified("paper", "draft-theorem"));
    assert_eq!(
        lib_reverified.excerpt_receipts["paper"]["draft-theorem"].method,
        ExcerptVerifyMethod::HumanVerified
    );

    // 5. POST /library/paper/e/draft-theorem/audit creates audit card in requested thread `t2` and redirects with ?msg=.
    let audit_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/audit")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&thread=t2")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(audit_resp.status(), StatusCode::SEE_OTHER);
    let loc1 = audit_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc1.starts_with("/t/t2/c/") && loc1.ends_with("?msg=Created%20audit%20card"),
        "unexpected audit redirect: {loc1}"
    );

    // Repeating POST /audit redirects to the existing active audit card instead of duplicating.
    let audit_resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/draft-theorem/audit")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&thread=t1")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(audit_resp2.status(), StatusCode::SEE_OTHER);
    let loc2 = audit_resp2
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc2.starts_with("/t/t2/c/") && loc2.ends_with("?msg=Already%20audited%20by%20this%20card"),
        "unexpected duplicate audit redirect: {loc2}"
    );

    // Library excerpt page now hides `Audit as claim` and shows `Audited by (1)`.
    let lib_audited = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/paper/e/draft-theorem")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let lib_audited_html = String::from_utf8(
        lib_audited
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!lib_audited_html.contains("Audit as claim"));
    assert!(!lib_audited_html.contains("Save &amp; Verify"));
    assert!(lib_audited_html.contains("Audited by (1)"));
}

#[tokio::test]
async fn library_non_arxiv_sources_dialog_transcript_locators_and_static_export() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "lib-nonarxiv", "t1", VerificationMode::Informal).unwrap();

    let csrf = "test-csrf-nonarxiv";
    let mk_router = |mode: AccessMode| {
        let st = Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            csrf.into(),
            vec!["127.0.0.1:8765".into()],
        ));
        build_router(st)
    };
    let app = mk_router(AccessMode::LocalEdit);

    let post_form = |router: axum::Router, uri: &'static str, body: String| async move {
        router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:8765")
                    .header(header::ORIGIN, "http://127.0.0.1:8765")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let get_html = |router: axum::Router, uri: String| async move {
        let resp = router
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(header::HOST, "127.0.0.1:8765")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "GET {uri} failed");
        String::from_utf8(
            resp.into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap()
    };

    // 1. Empty quick add redirects cleanly to /library?err=... and renders flash error banner
    let err_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!("csrf={csrf}&mode=quick&target="),
    )
    .await;
    assert_eq!(err_resp.status(), StatusCode::SEE_OTHER);
    let err_loc = err_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        err_loc.starts_with("/library?err="),
        "expected /library?err= redirect, got {err_loc}"
    );
    let err_html = get_html(app.clone(), err_loc).await;
    assert!(err_html.contains("alert error"));
    assert!(err_html.contains("id=\"lib-add-dialog\""));

    // 2a. Manual reference with javascript: URL is rejected at ingestion with /library?err=...
    let xss_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!(
            "csrf={csrf}&mode=manual&kind=book&id=hartshorne&citation=R.+Hartshorne&url=javascript%3Aalert(1)"
        ),
    )
    .await;
    assert_eq!(xss_resp.status(), StatusCode::SEE_OTHER);
    assert!(
        xss_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/library?err=")
    );

    // 2b. Valid manual book reference succeeds and redirects to /library/hartshorne
    let man_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!(
            "csrf={csrf}&mode=manual&kind=book&id=hartshorne&citation=R.+Hartshorne%2C+Algebraic+Geometry+(1977)&doi=10.1007%2F978-1-4757-3849-0&identifier=ISBN+0-387-90244-9"
        ),
    )
    .await;
    assert_eq!(man_resp.status(), StatusCode::SEE_OTHER);
    assert!(
        man_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/library/hartshorne")
    );

    // Defense in depth: even if a javascript: URL is hand-edited into index.toml, safe_web_url drops it at render time
    let idx_path = root.join("library/index.toml");
    let idx_raw = std::fs::read_to_string(&idx_path).unwrap();
    let patched = if idx_raw.contains("url = ") {
        idx_raw.replace(
            "url = \"https://doi.org/10.1007/978-1-4757-3849-0\"",
            "url = \"javascript:alert(1)\"",
        )
    } else {
        format!("{idx_raw}url = \"javascript:alert(1)\"\n")
    };
    std::fs::write(&idx_path, patched).unwrap();

    // 3. Create excerpt with composite locator (§II.5, p. 112)
    let ex_resp = post_form(
        app.clone(),
        "/library/hartshorne/excerpts/new",
        format!("csrf={csrf}&title=Theorem+II.5.1&locator=%C2%A7II.5%2C+p.+112"),
    )
    .await;
    assert_eq!(ex_resp.status(), StatusCode::SEE_OTHER);
    let ex_loc = ex_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let ex_html = get_html(app.clone(), ex_loc.clone()).await;
    assert!(ex_html.contains("§II.5, p. 112"));
    assert!(ex_html.contains("https://doi.org/10.1007/978-1-4757-3849-0"));
    assert!(!ex_html.contains("javascript:alert(1)"));
    assert!(ex_html.contains("Verify excerpt"));
    assert!(!ex_html.contains("Verify excerpt against PDF"));
    assert!(ex_html.contains("autocrank source attach hartshorne"));

    // 4. Quick add stacks:004Z redirects straight to /library/stacks-project/e/tag-004z
    let st_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!("csrf={csrf}&mode=quick&target=stacks%3A004Z"),
    )
    .await;
    assert_eq!(st_resp.status(), StatusCode::SEE_OTHER);
    assert!(
        st_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/library/stacks-project/e/tag-004z")
    );
    let st_html = get_html(app.clone(), "/library/stacks-project/e/tag-004z".into()).await;
    assert!(st_html.contains("Tag 004Z"));
    assert!(st_html.contains("https://stacks.math.columbia.edu/tag/004Z"));

    // 5. Quick add kerodon:0003 + mathlib:Mathlib.Data.Nat.Prime#Nat.prime_def_lt
    let ker_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!("csrf={csrf}&mode=quick&target=kerodon%3A0003"),
    )
    .await;
    assert_eq!(ker_resp.status(), StatusCode::SEE_OTHER);
    assert!(
        ker_resp
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/library/kerodon/e/tag-0003")
    );
    let ml_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!(
            "csrf={csrf}&mode=quick&target=mathlib%3AMathlib.Data.Nat.Prime%23Nat.prime_def_lt"
        ),
    )
    .await;
    assert_eq!(ml_resp.status(), StatusCode::SEE_OTHER);
    let ml_loc = ml_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(ml_loc.starts_with("/library/mathlib4/e/"));

    // 6. Paste BibTeX via dialog tab and verify collapsible BibTeX renders
    let bib_resp = post_form(
        app.clone(),
        "/library/add-source",
        format!(
            "csrf={csrf}&mode=bibtex&bibtex=%40article%7BSerre1955%2C+author+%3D+%7BSerre%2C+Jean-Pierre%7D%2C+title+%3D+%7BFAC%7D%2C+year+%3D+%7B1955%7D%7D"
        ),
    )
    .await;
    assert_eq!(bib_resp.status(), StatusCode::SEE_OTHER);
    let bib_loc = bib_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let bib_html = get_html(app.clone(), bib_loc).await;
    assert!(bib_html.contains("BibTeX"));
    assert!(bib_html.contains("Serre1955"));

    // 7. Attach tracked transcript with KaTeX math -> renders transcript view in right pane
    let tr_src = root.join("hartshorne_notes.md");
    std::fs::write(
        &tr_src,
        "=== SECTION II.5 ===\nFor affine $X = \\operatorname{Spec} A$, $H^1(X, \\mathcal{O}_X) = 0$.\n",
    )
    .unwrap();
    crate::library::attach_transcript(root, "hartshorne", &tr_src).unwrap();
    let tr_html = get_html(app.clone(), ex_loc.clone()).await;
    assert!(tr_html.contains("lib-transcript-body"));
    assert!(tr_html.contains("SECTION II.5"));

    // 8. Read-only mode strips <dialog id="lib-add-dialog"> and POST forms
    let ro_app = mk_router(AccessMode::ReadOnly);
    let ro_html = get_html(ro_app, ex_loc).await;
    assert!(!ro_html.contains("id=\"lib-add-dialog\""));
    assert!(!ro_html.to_ascii_lowercase().contains("method=\"post\""));

    // 9. Static export (include_pdfs=false) renders non-PDF reference & transcript cleanly WITHOUT omitted-PDF warning
    let export_dir = tempdir().unwrap();
    let rep = crate::export::export_static_site(root, export_dir.path(), false).unwrap();
    assert!(rep.pages > 0);
    let exp_stacks = std::fs::read_to_string(
        export_dir
            .path()
            .join("library/stacks-project/e/tag-004z/index.html"),
    )
    .unwrap();
    assert!(exp_stacks.contains("Tag 004Z"));
    assert!(!exp_stacks.contains("Source PDF blob was omitted"));
    assert!(!exp_stacks.contains("id=\"lib-add-dialog\""));
    assert!(!exp_stacks.to_ascii_lowercase().contains("method=\"post\""));

    let exp_hart =
        std::fs::read_to_string(export_dir.path().join("library/hartshorne/index.html")).unwrap();
    assert!(exp_hart.contains("lib-transcript-body"));
    assert!(!exp_hart.contains("Source PDF blob was omitted"));
}

#[tokio::test]
async fn library_copy_excerpt_thread_query_and_verify_next_workflow() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "lib-wf", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_thread(root, "t2", "Second Thread", "", VerificationMode::Informal)
        .unwrap();
    crate::workspace::add_shared_convention(
        root,
        "ring_a",
        "A",
        "Noetherian commutative ring",
        None,
        Some("Hartshorne II.5".into()),
    )
    .unwrap();
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("paper"),
            kind: crate::model::SourceKind::Book,
            citation: "R. Hartshorne, Algebraic Geometry (1977)",
            doi: Some("10.1007/978-1-4757-3849-0"),
            url: None,
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();
    std::fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
    std::fs::write(
        root.join("library/excerpts/paper/ex-a.md"),
        "+++\ntitle = \"First Lemma\"\nlocator = \"§II.5, p. 110\"\nconventions = [\"ring_a\"]\nstatus = \"draft\"\n+++\n\nStatement of first lemma.\n\n## Notes\n\nCheck [? verify boundary case].\n",
    )
    .unwrap();
    std::fs::write(
        root.join("library/excerpts/paper/ex-b.md"),
        "+++\ntitle = \"Second Lemma\"\nlocator = \"§II.5, p. 112\"\nstatus = \"draft\"\n+++\n\nStatement of second lemma.\n",
    )
    .unwrap();

    let csrf = "csrf-wf-4";
    let mk_router = |mode: AccessMode| {
        let st = Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            csrf.into(),
            vec!["127.0.0.1:8765".into()],
        ));
        build_router(st)
    };
    let app = mk_router(AccessMode::LocalEdit);
    let ro_app = mk_router(AccessMode::ReadOnly);

    let get_resp = |router: axum::Router, uri: &str| {
        let uri = uri.to_string();
        async move {
            let resp = router
                .oneshot(
                    Request::builder()
                        .uri(&uri)
                        .header(header::HOST, "127.0.0.1:8765")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let ctype = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body = String::from_utf8(
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap();
            (status, ctype, body)
        }
    };

    // 1. Server-side `?t=t2` sets active thread on Library, renders Copy excerpt + Verify & next
    let (st_a, _, html_a) = get_resp(app.clone(), "/library/paper/e/ex-a?t=t2").await;
    assert_eq!(st_a, StatusCode::OK);
    assert!(
        html_a.contains(r#"value="t2" selected>t2 (informal)</option>"#)
            || html_a
                .contains(r#"value="t2" data-mode="informal" selected>t2 (informal)</option>"#)
    );
    assert!(html_a.contains(r#"name="thread" class="js-active-thread" value="t2""#));
    assert!(html_a.contains("Copy excerpt"));
    assert!(html_a.contains("/library/paper/e/ex-a/context-prompt"));
    assert!(html_a.contains("Verify &amp; next"));

    // 2. Read-only mode exposes Copy excerpt + context-prompt endpoint; StaticExport omits Copy excerpt
    let (st_ro, _, html_ro) = get_resp(ro_app.clone(), "/library/paper/e/ex-a?t=t2").await;
    assert_eq!(st_ro, StatusCode::OK);
    assert!(html_ro.contains("Copy excerpt"));
    assert!(!html_ro.contains("Verify &amp; next"));

    let (st_cp, ct_cp, body_cp) = get_resp(ro_app, "/library/paper/e/ex-a/context-prompt").await;
    assert_eq!(st_cp, StatusCode::OK);
    assert!(ct_cp.starts_with("text/plain"));
    assert!(body_cp.contains("Statement of first lemma."));
    assert!(body_cp.contains("Hartshorne II.5"));
    assert!(body_cp.contains("verify boundary case"));

    let export_dir = tempdir().unwrap();
    crate::export::export_static_site(root, export_dir.path(), false).unwrap();
    let exp_a =
        std::fs::read_to_string(export_dir.path().join("library/paper/e/ex-a/index.html")).unwrap();
    assert!(!exp_a.contains("Copy excerpt"));
    assert!(!exp_a.contains("/context-prompt"));

    // 3. `Verify & next` verifies ex-a and jumps straight to ex-b while preserving `?t=t2`
    let v1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/ex-a/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&advance=1&t=t2")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v1.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        v1.headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/library/paper/e/ex-b?msg=Excerpt%20verified&t=t2"
    );

    // Now on ex-b (last unverified excerpt), Verify & next is omitted (only single Verify excerpt shown)
    let (_, _, html_b) = get_resp(app.clone(), "/library/paper/e/ex-b?t=t2").await;
    assert!(html_b.contains("Verify excerpt"));
    assert!(!html_b.contains("Verify &amp; next"));

    // Verifying ex-b with advance=1 reports All excerpts verified and keeps `&t=t2`
    let v2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/ex-b/verify")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&advance=1&t=t2")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v2.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        v2.headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/library/paper/e/ex-b?msg=All%20excerpts%20verified&t=t2"
    );

    // 4. Audit as claim in `t2` carries excerpt notes into the new card's `## Notes`
    let aud = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/paper/e/ex-a/audit")
                .header(header::HOST, "127.0.0.1:8765")
                .header(header::ORIGIN, "http://127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("csrf={csrf}&thread=t2")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(aud.status(), StatusCode::SEE_OTHER);
    let loc = aud
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc.starts_with("/t/t2/c/ex-a"),
        "unexpected audit redirect: {loc}"
    );
    let created_card = std::fs::read_to_string(root.join("threads/t2/cards/ex-a.md")).unwrap();
    assert!(created_card.contains("### Notes from excerpt"));
    assert!(created_card.contains("verify boundary case"));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "legacy web integration test; split into src/web/tests/ submodules in P2-25"
)]
async fn library_modals_edit_metadata_notes_seed_promotion_and_workbench_priority_ui() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(
        root,
        "ux-polish",
        "t1",
        crate::model::VerificationMode::Informal,
    )
    .unwrap();
    let csrf = "test-csrf";
    let mk_router = |mode: AccessMode| {
        build_router(Arc::new(AppState::new(
            root.canonicalize().unwrap(),
            mode,
            csrf.into(),
            vec!["127.0.0.1:8765".into()],
        )))
    };
    let app = mk_router(AccessMode::LocalEdit);
    let ro_app = mk_router(AccessMode::ReadOnly);

    let http_get = |router: &axum::Router, uri: &str| {
        let r = router.clone();
        let u = uri.to_string();
        async move {
            let resp = r
                .oneshot(
                    Request::builder()
                        .uri(&u)
                        .header(header::HOST, "127.0.0.1:8765")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let body = String::from_utf8(
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap();
            (status, body)
        }
    };
    let http_post_form = |router: &axum::Router, uri: &str, payload: &str| {
        let r = router.clone();
        let u = uri.to_string();
        let p = payload.to_string();
        async move {
            r.oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&u)
                    .header(header::HOST, "127.0.0.1:8765")
                    .header(header::ORIGIN, "http://127.0.0.1:8765")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(p))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    // 1. Empty Library landing shows header `+ Add source`, landing CTA, 3-tab dialog (`quick` default),
    // and ZERO `.lib-bottom-add` footer.
    let (st_empty, empty_html) = http_get(&app, "/library").await;
    assert_eq!(st_empty, StatusCode::OK);
    assert!(!empty_html.contains("lib-bottom-add"));
    assert!(empty_html.contains("data-lib-add-open=\"1\""));
    assert!(empty_html.contains("id=\"lib-add-dialog\""));
    assert!(empty_html.contains("id=\"lib-edit-dialog\""));
    assert!(empty_html.contains("data-lib-add-tab=\"quick\" role=\"tab\" aria-selected=\"true\""));
    assert!(empty_html.contains("data-lib-add-tab=\"manual\""));
    assert!(empty_html.contains("data-lib-add-tab=\"bibtex\""));

    // 2. Seed a reference source, a local PDF source, and a transcript-backed source + citing card
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("hartshorne"),
            kind: crate::model::SourceKind::Book,
            citation: "R. Hartshorne, Algebraic Geometry (1977)",
            doi: None,
            url: Some("https://example.org/hartshorne"),
            identifier: None,
            ref_note: Some("GTM 52"),
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();
    let pdf_path = root.join("paper.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4\nbody").unwrap();
    crate::library::add_local_pdf(
        root,
        &pdf_path,
        Some("Local Paper (2025)"),
        Some("local-p"),
        false,
    )
    .await
    .unwrap();
    let tr_src = root.join("lec.md");
    std::fs::write(&tr_src, "# Lecture 1\nNotes here.\n").unwrap();
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("lec1"),
            kind: crate::model::SourceKind::Notes,
            citation: "Sasha Lecture 1",
            doi: None,
            url: None,
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: Some(tr_src.as_path()),
        },
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target Claim\"\nsources = [\"hartshorne\"]\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/d1.md"),
        "+++\ntitle = \"Helper Def\"\nkind = \"definition\"\n+++\n\n## Definition\n\nSetup.\n",
    )
    .unwrap();

    // `Edit metadata` button appears in `#lib-head-slot` for Reference, PDF, AND Transcript sources!
    for sid in ["hartshorne", "local-p", "lec1"] {
        let (st, html) = http_get(&app, &format!("/library/{sid}?t=t1")).await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            html.contains(&format!("data-lib-edit-open=\"1\" data-src-id=\"{sid}\"")),
            "Edit metadata button missing on source `{sid}`"
        );
    }
    let (_, hart_html) = http_get(&app, "/library/hartshorne?t=t1").await;
    assert!(
        hart_html.contains("data-src-direct=\"1\" data-src-total=\"1\""),
        "citation blast radius attributes missing on hartshorne"
    );

    // 3. Valid `POST /library/hartshorne/edit` updates metadata and preserves `?t=t1`;
    // invalid URL redirects back to `/library/hartshorne?err=...&t=t1` (never `/library?err=...`)
    let resp_edit = http_post_form(
        &app,
        "/library/hartshorne/edit",
        "csrf=test-csrf&t=t1&citation=R.+Hartshorne%2C+Algebraic+Geometry+2nd+ed.&kind=book&doi=10.1007%2F978-1-4757-3849-0&url=https%3A%2F%2Fexample.org%2Fgtm52&identifier=ISBN-0-387-90244-9&ref_note=Classic+GTM+52",
    )
    .await;
    assert_eq!(resp_edit.status(), StatusCode::SEE_OTHER);
    let loc_ok = resp_edit
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc_ok.starts_with("/library/hartshorne?msg=") && loc_ok.contains("&t=t1"),
        "unexpected edit redirect: {loc_ok}"
    );
    let lib_after = crate::library::load_library(root);
    let h_src = &lib_after.index.sources["hartshorne"];
    assert_eq!(h_src.citation, "R. Hartshorne, Algebraic Geometry 2nd ed.");
    assert_eq!(h_src.doi.as_deref(), Some("10.1007/978-1-4757-3849-0"));
    assert_eq!(h_src.identifier.as_deref(), Some("ISBN-0-387-90244-9"));

    let resp_bad = http_post_form(
        &app,
        "/library/hartshorne/edit",
        "csrf=test-csrf&t=t1&citation=Still+Valid&kind=book&url=javascript%3Aalert(1)",
    )
    .await;
    assert_eq!(resp_bad.status(), StatusCode::SEE_OTHER);
    let loc_err = resp_bad
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc_err.starts_with("/library/hartshorne?err=") && loc_err.contains("&t=t1"),
        "edit error must stay on source page: {loc_err}"
    );

    // 4. Notes page exposes `dead_end` + selection seed promotion (`POST /t/t1/cards/new` with seed_body & source_note)
    let (st_notes, notes_html) = http_get(&app, "/t/t1/notes?file=scratch.md").await;
    assert_eq!(st_notes, StatusCode::OK);
    assert!(notes_html.contains("value=\"dead_end\""));
    assert!(notes_html.contains("id=\"note-promote-seed\""));
    assert!(notes_html.contains("data-no-dirty=\"1\""));

    let resp_seed = http_post_form(
        &app,
        "/t/t1/cards/new",
        "csrf=test-csrf&kind=dead_end&title=Scratch+Dead+End&source_note=scratch.md&seed_body=Direct+bound+fails.%0A%60%60%60python%0Ax+%3D+1",
    )
    .await;
    assert_eq!(resp_seed.status(), StatusCode::SEE_OTHER);
    let dead_raw =
        std::fs::read_to_string(root.join("threads/t1/cards/scratch-dead-end.md")).unwrap();
    let dead_doc = crate::workspace::parse_claim_file(&dead_raw).unwrap();
    let (_, _, dead_notes) = crate::workspace::split_body_sections(&dead_doc.body);
    assert_eq!(dead_doc.frontmatter.kind, crate::model::CardKind::DeadEnd);
    assert!(dead_doc.statement_section.contains("Direct bound fails."));
    assert!(dead_notes.contains("Promoted from `notes/scratch.md`."));

    // 5. Workbench priority UI + `POST /t/t1/c/c1/priority` (Claim only, hidden on Definition & read-only)
    let (st_c1, c1_html) = http_get(&app, "/t/t1/c/c1").await;
    assert_eq!(st_c1, StatusCode::OK);
    assert!(c1_html.contains("action=\"/t/t1/c/c1/priority\""));

    let (st_d1, d1_html) = http_get(&app, "/t/t1/c/d1").await;
    assert_eq!(st_d1, StatusCode::OK);
    assert!(
        !d1_html.contains("/priority\""),
        "Definition cards must not show Frontier priority selector"
    );

    let resp_prio =
        http_post_form(&app, "/t/t1/c/c1/priority", "csrf=test-csrf&priority=high").await;
    assert_eq!(resp_prio.status(), StatusCode::SEE_OTHER);
    let (_, c1_hi_html) = http_get(&app, "/t/t1/c/c1").await;
    assert!(c1_hi_html.contains("rail-prio is-high"));
    assert!(c1_hi_html.contains(">HIGH</span>"));

    // 6. Read-only mode & static export strip all add/edit dialogs and priority POST forms
    let (_, ro_lib) = http_get(&ro_app, "/library/hartshorne").await;
    assert!(!ro_lib.contains("id=\"lib-add-dialog\""));
    assert!(!ro_lib.contains("id=\"lib-edit-dialog\""));
    assert!(!ro_lib.contains("data-lib-add-open"));
    assert!(!ro_lib.contains("data-lib-edit-open"));
    let (_, ro_c1) = http_get(&ro_app, "/t/t1/c/c1").await;
    assert!(!ro_c1.contains("/priority\""));
    assert!(ro_c1.contains("rail-prio is-high"));

    let out_dir = tempfile::tempdir().unwrap();
    crate::export::export_static_site(root, out_dir.path(), false).unwrap();
    let exp_lib =
        std::fs::read_to_string(out_dir.path().join("library/hartshorne/index.html")).unwrap();
    assert!(!exp_lib.contains("id=\"lib-edit-dialog\""));
    assert!(!exp_lib.contains("data-lib-edit-open"));
    let exp_c1 = std::fs::read_to_string(out_dir.path().join("t/t1/c/c1/index.html")).unwrap();
    assert!(!exp_c1.contains("/priority\""));

    // 7. Regression checks:
    //    - Add/Edit dialogs + search + New excerpt + Verify all + excerpt Verify/Suspect carry `js-active-thread` and dirty guards
    //    - `NewExcerptForm` and `VerifyAllExcerptsForm` preserve `?t=t2`
    //    - Workbench left rail shows inherited `HIGH` on a `low` upstream leaf blocking a `high` card
    //    - Exported Board Inspector JS prefers rewritten DOM `a.cb-open-link` href before `info.href`
    crate::workspace::create_thread(
        root,
        "t2",
        "Thread Two",
        "Second thread",
        crate::model::VerificationMode::Informal,
    )
    .unwrap();
    let resp_new_ex = http_post_form(
        &app,
        "/library/hartshorne/excerpts/new",
        "csrf=test-csrf&title=Theorem+One&locator=p.+10&t=t2",
    )
    .await;
    assert_eq!(resp_new_ex.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp_new_ex
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap(),
        "/library/hartshorne/e/theorem-one?t=t2"
    );

    let (_, ex_html) = http_get(&app, "/library/hartshorne/e/theorem-one?t=t2").await;
    assert!(ex_html.contains("action=\"/library/hartshorne/e/theorem-one/verify\" style=\"display:inline\" data-lib-dirty-guard=\"1\""));
    assert!(ex_html.contains("data-lib-suspect-open=\"1\""));
    assert!(ex_html.contains("id=\"lib-suspect-form\" method=\"post\" action=\"\" class=\"form-stack\" data-no-dirty=\"1\" data-lib-dirty-guard=\"1\""));
    assert!(ex_html.contains(
        "data-lib-edit-open=\"1\" data-src-id=\"hartshorne\" data-src-excerpt=\"theorem-one\""
    ));
    assert!(ex_html.contains("id=\"lib-search-form\">\n    <input type=\"hidden\" name=\"t\" class=\"js-active-thread\" value=\"t2\" />"));
    assert!(ex_html.contains("<input type=\"hidden\" name=\"mode\" value=\"quick\" />\n      <input type=\"hidden\" name=\"t\" class=\"js-active-thread\" value=\"t2\" />"));
    assert!(ex_html.contains("id=\"lib-edit-form\" method=\"post\" action=\"\" class=\"form-stack\" data-no-dirty=\"1\" data-lib-dirty-guard=\"1\">\n      <input type=\"hidden\" name=\"csrf\" value=\"test-csrf\" />\n      <input type=\"hidden\" name=\"t\" class=\"js-active-thread\" value=\"t2\" />"));

    let resp_vall = http_post_form(
        &app,
        "/library/hartshorne/excerpts/verify-all",
        "csrf=test-csrf&t=t2",
    )
    .await;
    assert_eq!(resp_vall.status(), StatusCode::SEE_OTHER);
    let vall_loc = resp_vall
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        vall_loc.starts_with("/library/hartshorne?msg=Verified") && vall_loc.ends_with("&t=t2"),
        "verify-all must preserve &t=t2: {vall_loc}"
    );

    // Inherited High priority renders HIGH (not LOW) in Workbench left rail
    std::fs::write(
        root.join("threads/t2/cards/low-base.md"),
        "+++\ntitle = \"Low Base\"\npriority = \"low\"\n+++\n\n## Statement\n\nBase.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t2/cards/hi-top.md"),
        "+++\ntitle = \"High Top\"\npriority = \"high\"\ndeps = [\"low-base\"]\n+++\n\n## Statement\n\nTop.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    let (_, t2_wb) = http_get(&app, "/t/t2/c/low-base").await;
    assert!(
        t2_wb.contains("Inherited high frontier priority") && !t2_wb.contains(">LOW</span>"),
        "inherited-high frontier card must show HIGH rather than contradicting LOW"
    );

    // Board sign-off modal preserves `?t=t2` and exported Board prefers rewritten DOM `a.cb-open-link`
    let exp_dir2 = tempfile::tempdir().unwrap();
    crate::export::export_static_site(root, exp_dir2.path(), false).unwrap();
    let exp_graph = std::fs::read_to_string(exp_dir2.path().join("t/t2/graph/index.html")).unwrap();
    let exp_board_js = std::fs::read_to_string(exp_dir2.path().join("assets/js/board.js")).unwrap();
    assert!(exp_graph.contains(r#"src="../../../assets/js/board.js""#));
    assert!(!exp_graph.contains("board-swarm.js"));
    assert!(
        exp_board_js.contains("var href = domHref || info.href;"),
        "exported Board Inspector must prefer rewritten DOM href before raw info.href"
    );
}

#[tokio::test]
async fn workflow_polish_rewire_suspect_reason_live_tree_notes_bibtex_and_board_priority() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "wf-polish", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_thread(
        root,
        "t2",
        "Thread Two",
        "Second",
        VerificationMode::Informal,
    )
    .unwrap();
    // Deterministic POSIX stub driver so Swarm/Cook modal renders in pure Nix sandboxes too
    std::fs::write(
        root.join("drivers.toml"),
        "[drivers.sh-stub]\nkind = \"cli\"\ncmd = [\"sh\"]\n",
    )
    .unwrap();

    let app = build_router(Arc::new(AppState::new(
        root.canonicalize().unwrap(),
        AccessMode::LocalEdit,
        "test-csrf".into(),
        vec!["127.0.0.1:8765".into()],
    )));
    let http_get = |router: &axum::Router, uri: &str| {
        let r = router.clone();
        let u = uri.to_string();
        async move {
            let resp = r
                .oneshot(
                    Request::builder()
                        .uri(&u)
                        .header(header::HOST, "127.0.0.1:8765")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let body = String::from_utf8(
                resp.into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap();
            (status, body)
        }
    };
    let http_post_form = |router: &axum::Router, uri: &str, payload: &str| {
        let r = router.clone();
        let u = uri.to_string();
        let p = payload.to_string();
        async move {
            r.oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&u)
                    .header(header::HOST, "127.0.0.1:8765")
                    .header(header::ORIGIN, "http://127.0.0.1:8765")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(p))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    // 1. Quick import accepts BOM + `%`-prefixed BibTeX exports
    let bom_bib = "%EF%BB%BF%25+Encoding%3A+UTF-8%0A%25+user%40uni.edu+(2026)%0A%40book%7BSerre1979%2C+author+%3D+%7BJean-Pierre+Serre%7D%2C+title+%3D+%7BLocal+Fields%7D%2C+year+%3D+%7B1979%7D%7D";
    let resp_bib = http_post_form(
        &app,
        "/library/add-source",
        &format!("csrf=test-csrf&mode=quick&t=t2&target={bom_bib}"),
    )
    .await;
    assert_eq!(resp_bib.status(), StatusCode::SEE_OTHER);
    let bib_loc = resp_bib
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        bib_loc.starts_with("/library/serre1979?") && bib_loc.contains("t=t2"),
        "Quick import must accept %-prefixed BibTeX: {bib_loc}"
    );

    // Create excerpt with body and verify it, then flag suspect with reason via POST
    crate::library::create_excerpt_with_meta(
        root,
        "serre1979",
        "Ramification Bound",
        crate::library::CreateExcerptOpts {
            locator: Some("Ch. IV"),
            initial_status: ExcerptStatus::Verified,
            body: Some("For all $i \\ge 0$, $G_i$ is normal in $G_0$."),
            ..Default::default()
        },
    )
    .unwrap();

    // 2. Edit metadata from excerpt page redirects back to excerpt page (and rejects traversal)
    let resp_edit = http_post_form(
        &app,
        "/library/serre1979/edit",
        "csrf=test-csrf&t=t2&excerpt=ramification-bound&citation=J.-P.+Serre%2C+Local+Fields+(GTM+67)&kind=book",
    )
    .await;
    assert_eq!(resp_edit.status(), StatusCode::SEE_OTHER);
    let edit_loc = resp_edit
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        edit_loc.starts_with("/library/serre1979/e/ramification-bound?msg=")
            && edit_loc.ends_with("&t=t2"),
        "editing metadata from excerpt must return to excerpt page: {edit_loc}"
    );
    let resp_bad_ex = http_post_form(
        &app,
        "/library/serre1979/edit",
        "csrf=test-csrf&t=t2&excerpt=..%2Fevil&citation=J.-P.+Serre%2C+Local+Fields+(GTM+67)&kind=book",
    )
    .await;
    assert_eq!(resp_bad_ex.status(), StatusCode::SEE_OTHER);
    let bad_ex_loc = resp_bad_ex
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        bad_ex_loc.starts_with("/library/serre1979?msg="),
        "invalid excerpt param must safely fall back to source overview: {bad_ex_loc}"
    );

    // 3. Suspect with reason appends under ## Notes without breaking verification receipt, and Clear suspect renders inline form
    let resp_susp = http_post_form(
        &app,
        "/library/serre1979/e/ramification-bound/suspect",
        "csrf=test-csrf&t=t2&suspect=1&reason=missing+separable+residue+field+assumption",
    )
    .await;
    assert_eq!(resp_susp.status(), StatusCode::SEE_OTHER);
    let lib_after = crate::library::load_library(root);
    assert!(lib_after.is_excerpt_verified("serre1979", "ramification-bound"));
    assert!(
        lib_after.excerpts["serre1979"]["ramification-bound"]
            .notes_section
            .contains("missing separable residue field assumption")
    );
    let (_, susp_ex_html) = http_get(&app, "/library/serre1979/e/ramification-bound?t=t2").await;
    assert!(susp_ex_html.contains("Clear suspect"));
    assert!(susp_ex_html.contains("id=\"lib-tree-groups\""));

    // 4. Library partial JSON returns tree_html, source_count, excerpt_count
    let partial_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/library/serre1979/e/ramification-bound?t=t2")
                .header(header::HOST, "127.0.0.1:8765")
                .header("X-Autocrank-Partial", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(partial_resp.status(), StatusCode::OK);
    let p_bytes = partial_resp.into_body().collect().await.unwrap().to_bytes();
    let p_json: serde_json::Value = serde_json::from_slice(&p_bytes).unwrap();
    assert_eq!(p_json["source_count"], 1);
    assert_eq!(p_json["excerpt_count"], 1);
    assert!(
        p_json["tree_html"]
            .as_str()
            .unwrap()
            .contains("ramification-bound")
    );

    // 5. Audit as claim Rewire (1) excludes DeadEnd citers and rewires direct active citer on submit
    std::fs::write(
        root.join("threads/t2/cards/citer.md"),
        "+++\ntitle = \"Active Citer\"\nsources = [\"serre1979#ramification-bound\"]\n+++\n\n## Statement\n\nUses bound.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t2/cards/dead-citer.md"),
        "+++\ntitle = \"Dead Citer\"\nkind = \"dead_end\"\nsources = [\"serre1979#ramification-bound\"]\n+++\n\n## Approach\n\nNo.\n\n## Obstruction\n\nNo.\n",
    )
    .unwrap();
    let (_, ex_rewire_html) = http_get(&app, "/library/serre1979/e/ramification-bound?t=t2").await;
    assert!(
        ex_rewire_html.contains("name=\"rewire\" value=\"1\" data-no-dirty=\"1\" />Rewire (1)"),
        "expected Rewire (1) excluding DeadEnd citer"
    );
    let resp_audit = http_post_form(
        &app,
        "/library/serre1979/e/ramification-bound/audit",
        "csrf=test-csrf&thread=t2&rewire=1",
    )
    .await;
    assert_eq!(resp_audit.status(), StatusCode::SEE_OTHER);
    let audit_loc = resp_audit
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(audit_loc.contains("rewired%201%20citer"));
    let citer_doc = crate::workspace::parse_claim_file(
        &std::fs::read_to_string(root.join("threads/t2/cards/citer.md")).unwrap(),
    )
    .unwrap();
    assert_eq!(citer_doc.frontmatter.deps, vec!["ramification-bound"]);
    assert!(citer_doc.frontmatter.sources.is_empty());

    // 6. Notes page keeps editor visible (`data-keep-editor="1"`) and redirects >64KB seed cleanly to ?err=
    let (_, notes_html) = http_get(&app, "/t/t1/notes").await;
    assert!(notes_html.contains("data-keep-editor=\"1\""));
    let huge = "a".repeat(66_000);
    let resp_huge = http_post_form(
        &app,
        "/t/t1/cards/new",
        &format!("csrf=test-csrf&kind=claim&title=Huge&source_note=scratch.md&seed_body={huge}"),
    )
    .await;
    assert_eq!(resp_huge.status(), StatusCode::SEE_OTHER);
    let huge_loc = resp_huge
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        huge_loc.starts_with("/t/t1/notes?file=scratch.md&err="),
        "oversized seed from Notes must redirect with inline err: {huge_loc}"
    );
    let (_, notes_err_html) = http_get(&app, huge_loc).await;
    assert!(notes_err_html.contains(r#"class="alert error""#));

    // 7. Board renders HIGH/LOW priority and Swarm skips auto-check on low frontier + sorts non-frontier by priority
    std::fs::write(
        root.join("threads/t1/cards/f-low.md"),
        "+++\ntitle = \"Frontier Low\"\npriority = \"low\"\n+++\n\n## Statement\n\nLow.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/f-norm.md"),
        "+++\ntitle = \"Frontier Norm\"\n+++\n\n## Statement\n\nNorm.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/nf-a-low.md"),
        "+++\ntitle = \"NF A Low\"\npriority = \"low\"\ndeps = [\"f-norm\"]\n+++\n\n## Statement\n\nA.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("threads/t1/cards/nf-z-high.md"),
        "+++\ntitle = \"NF Z High\"\npriority = \"high\"\ndeps = [\"f-norm\"]\n+++\n\n## Statement\n\nZ.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();
    let (_, board_html) = http_get(&app, "/t/t1/graph").await;
    assert!(board_html.contains("id=\"cb-insp-prio\""));
    assert!(
        board_html.contains(
            r#"value="t1/f-low" data-frontier="1" data-formal="0" data-priority="low" />"#
        ),
        "low-priority frontier card must NOT be auto-checked in Swarm modal"
    );
    assert!(
        board_html.contains(
            r#"value="t1/f-norm" data-frontier="1" data-formal="0" data-priority="high" checked />"#
        ),
        "frontier card blocking high-priority dependent must inherit HIGH and stay checked"
    );
    let pos_nf_high = board_html.find(r#"value="t1/nf-z-high""#).unwrap();
    let pos_nf_low = board_html.find(r#"value="t1/nf-a-low""#).unwrap();
    assert!(
        pos_nf_high < pos_nf_low,
        "non-frontier Swarm claims must sort High before Low"
    );

    // 8. Live ledger links include `?t=t2` while static export omits `?t=`
    crate::workspace::add_shared_convention(root, "field-k", "K", "Complete field", None, None)
        .unwrap();
    let ex_path = root.join("library/excerpts/serre1979/ramification-bound.md");
    let raw_ex = std::fs::read_to_string(&ex_path).unwrap();
    let (mut ex_fm, ex_body) = crate::library::split_excerpt_frontmatter(&raw_ex).unwrap();
    ex_fm.conventions.push("field-k".into());
    std::fs::write(
        &ex_path,
        format!(
            "+++\n{}+++\n{ex_body}",
            toml::to_string_pretty(&ex_fm).unwrap()
        ),
    )
    .unwrap();
    let (_, t2_ledger) = http_get(&app, "/t/t2/ledger").await;
    assert!(
        t2_ledger.contains("/library/serre1979?t=t2")
            && t2_ledger.contains("/library/serre1979/e/ramification-bound?t=t2"),
        "live ledger JSON links must carry ?t=t2"
    );
    assert!(!t2_ledger.contains("?t=t2/index.html"));
    let exp_dir = tempfile::tempdir().unwrap();
    crate::export::export_static_site(root, exp_dir.path(), false).unwrap();
    let exp_ledger =
        std::fs::read_to_string(exp_dir.path().join("t/t2/ledger/index.html")).unwrap();
    assert!(!exp_ledger.contains("?t=t2"));
}

#[cfg(unix)]
#[tokio::test]
async fn run_check_does_not_hold_evidence_lock_across_subprocess() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ev-lock", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Slow Check Claim", CardKind::Claim).unwrap();

    let started_flag = root.join("check_started");
    let release_flag = root.join("check_release");
    let script_path = root.join("threads/t1/checks/slow.sh");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        format!(
            "#!/bin/sh\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\necho ok\n",
            started_flag.display(),
            release_flag.display()
        ),
    )
    .unwrap();
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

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

    let state = Arc::new(AppState::new(
        root.to_path_buf(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(Arc::clone(&state));
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/t/t1/c/c1/run-check")
                .header(header::HOST, "127.0.0.1:8765")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("csrf=tok&check_id=slow"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // Wait until the check subprocess is actively running.
    for _ in 0..100 {
        if started_flag.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(started_flag.exists(), "slow check subprocess did not start");

    // While the check subprocess is executing, `evidence_lock` MUST remain free!
    assert!(
        state.evidence_lock.try_lock().is_ok(),
        "evidence_lock must not be held across bound check subprocess execution"
    );

    // Release the subprocess and confirm the check receipt persists cleanly.
    fs::write(&release_flag, "go").unwrap();
    for _ in 0..100 {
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

    // 3. ?job= with newline/quote payload is JSON-escaped in Workbench & Notes, and invalid
    //    Library slugs fail closed with 400 Bad Request.
    let state = Arc::new(AppState::new(
        root.to_path_buf(),
        AccessMode::LocalEdit,
        "tok".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(state);
    let wb_resp = app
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
    assert_eq!(wb_resp.status(), StatusCode::OK);
    let wb_html = String::from_utf8(
        wb_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!wb_html.contains("\nalert(1)"));
    let script_part = wb_html.split("<script>").nth(1).unwrap_or("");
    assert!(!script_part.contains("\nalert(1)"));
    assert!(
        wb_html.contains(r#"data-job-stream-url="/api/jobs/bad%22%0Aalert%281%29%2F%2F/stream""#)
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
    for _ in 0..80 {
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

    let mut dropped_cleanly = false;
    for _ in 0..40 {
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

    let state = Arc::new(AppState::new(
        root.to_path_buf(),
        AccessMode::LocalEdit,
        "test-csrf".into(),
        vec!["127.0.0.1:8765".into()],
    ));
    let app = build_router(state);
    let post_verify = |body: &str| {
        let app = app.clone();
        let body = body.to_string();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/t/t1/c/c1/verify")
                    .header(header::HOST, "127.0.0.1:8765")
                    .header(header::ORIGIN, "http://127.0.0.1:8765")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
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
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let fail_resp = post_verify("csrf=test-csrf&note=override").await;
    assert_eq!(fail_resp.status(), StatusCode::BAD_REQUEST);
    let wb_fail_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/t/t1/c/c1")
                .header(header::HOST, "127.0.0.1:8765")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wb_fail_resp.status(), StatusCode::OK);
    let wb_fail_bytes = wb_fail_resp.into_body().collect().await.unwrap().to_bytes();
    let wb_fail_html = String::from_utf8_lossy(&wb_fail_bytes);
    assert!(wb_fail_html.contains("Current referee verdict is FAIL"));
    assert!(!wb_fail_html.contains("action=\"/t/t1/c/c1/verify\""));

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
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let gap_empty = post_verify("csrf=test-csrf&note=").await;
    assert_eq!(gap_empty.status(), StatusCode::BAD_REQUEST);
    let gap_noted = post_verify("csrf=test-csrf&note=Checked+gap").await;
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
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let formal_empty = post_verify("csrf=test-csrf&note=").await;
    assert_eq!(formal_empty.status(), StatusCode::BAD_REQUEST);
    let formal_noted = post_verify("csrf=test-csrf&note=Verified+by+hand+pending+Lean").await;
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
    let ctx = crate::workspace::render_thread_context(&ws, "t1", None).unwrap();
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
        // While running, Workbench renders `data-job-auto-refresh="1"` (even for fast <300ms jobs!).
        let running_html = app.get_ok(&format!("/t/t1/c/c1?job={cap_id}")).await;
        assert!(running_html.contains(r#"data-job-auto-refresh="1""#));
        assert!(!running_html.contains("Date.now() - openedAt >= 300"));
    }
    // After JobFinishGuard drops: buffer is capped, terminal `[done]` is preserved, and revisiting
    // the finished `?job=` URL renders `data-job-auto-refresh="0"` so it never reload-loops.
    {
        let guard = lock_jobs(&app.state);
        let rec = &guard.1[&cap_id];
        assert!(rec.truncated);
        assert!(rec.lines.len() <= crate::web::state::MAX_JOB_LOG_LINES + 2);
        assert_eq!(rec.lines.last().map(String::as_str), Some("[done] ok"));
    }
    let done_html = app.get_ok(&format!("/t/t1/c/c1?job={cap_id}")).await;
    assert!(done_html.contains(r#"data-job-auto-refresh="0""#));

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
async fn polling_symlink_cycle_ignore_dirs_and_readonly_job_suppression() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "poll-test", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    let app = TestApp::local_edit(root);
    let ro = TestApp::read_only(root);

    // 1. ReadOnly suppresses `?job=` on both Workbench and Notes so no broken SSE `EventSource` mounts.
    let ro_wb = ro.get_ok("/t/t1/c/c1?job=evil-job-1").await;
    assert!(
        !ro_wb.contains(r#"id="job-live-log""#)
            && !ro_wb.contains("EventSource")
            && !ro_wb.contains("/api/jobs/"),
        "ReadOnly workbench must ignore ?job="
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
    let ref_status = app.get_ok("/api/referee-status").await;
    let parsed: serde_json::Value = serde_json::from_str(&ref_status).unwrap();
    assert_eq!(parsed["running"], serde_json::json!({}));
    assert_eq!(parsed["details"], serde_json::json!({}));
}

#[tokio::test]
async fn htmx_json_errors_optimistic_locks_and_real_library_404s() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "p124", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    crate::workspace::create_note(root, "t1", "paper.tex").unwrap();
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("p1"),
            citation: "Paper One (2025)",
            kind: SourceKind::Paper,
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
        Some("p. 1"),
        Some(1),
        ExcerptStatus::Draft,
        Some("Every $n \\ge 0$ satisfies $n^2 \\ge 0$."),
    )
    .unwrap();
    let app = TestApp::local_edit(root);

    // 1. Rendered pages expose global `htmx:responseError` handler and `expected_sha256` on notes & excerpts.
    let wb_html = app.get_ok("/t/t1/c/c1").await;
    assert!(wb_html.contains(r#"src="/assets/js/core.js""#));
    assert!(
        crate::web::assets::app_js("core.js")
            .unwrap()
            .contains("htmx:responseError")
    );
    let notes_md_html = app.get_ok("/t/t1/notes?file=scratch.md").await;
    assert!(notes_md_html.contains(r#"name="expected_sha256""#));
    let notes_tex_html = app.get_ok("/t/t1/notes?file=paper.tex").await;
    assert!(notes_tex_html.contains(r#"name="expected_sha256""#));
    let ex_html = app.get_ok("/library/p1/e/theorem-1").await;
    assert!(ex_html.contains(r#"name="expected_sha256""#));

    // 2. `/api/swarm/*` returns JSON `{ "error": ... }` on 403 CSRF mismatch and 400 invalid slug.
    for (uri, body) in [
        ("/api/swarm/dismiss", "{}"),
        ("/api/swarm/commit-workspace", "{}"),
        ("/api/swarm/cooldowns/clear", "{}"),
        ("/api/swarm/r1/cancel", "{}"),
    ] {
        let resp = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, &app.host)
                    .header(header::ORIGIN, format!("http://{}", app.host))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-autocrank-csrf", "wrong-csrf")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "POST {uri}");
        let v: serde_json::Value = serde_json::from_str(&TestApp::body_text(resp).await).unwrap();
        assert!(
            v["error"].as_str().is_some(),
            "expected JSON error on {uri}"
        );
    }
    let bad_slug_land = app.post_json("/api/swarm/r1/land/bad%20t/c1", "{}").await;
    assert_eq!(bad_slug_land.status(), StatusCode::BAD_REQUEST);
    let land_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(bad_slug_land).await).unwrap();
    assert!(land_json["error"].as_str().unwrap().contains("Invalid"));

    // 3. Library verify/suspect return JSON `{ "error": ... }` on 403/400 when `Accept: application/json`.
    let bad_csrf_verify = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/p1/e/theorem-1/verify")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=wrong&status=verified"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_csrf_verify.status(), StatusCode::FORBIDDEN);
    let v_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(bad_csrf_verify).await).unwrap();
    assert!(v_json["error"].as_str().is_some());

    let bad_suspect_val = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/library/p1/e/theorem-1/suspect")
                .header(header::HOST, &app.host)
                .header(header::ORIGIN, format!("http://{}", app.host))
                .header(header::ACCEPT, "application/json")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("csrf=test-csrf&suspect=maybe"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_suspect_val.status(), StatusCode::BAD_REQUEST);
    let s_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(bad_suspect_val).await).unwrap();
    assert!(
        s_json["error"]
            .as_str()
            .unwrap()
            .contains("Invalid suspect")
    );

    // 4. Optimistic locking & non-resurrection on claim, note, and excerpt saves.
    let card_raw = fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap();
    let card_missing = app
        .post_form(
            "/t/t1/c/deleted-card/save",
            &format!(
                "csrf=test-csrf&expected_sha256=deadbeef&raw_text={}",
                percent_encode_query(&card_raw)
            ),
        )
        .await;
    assert_eq!(card_missing.status(), StatusCode::NOT_FOUND);
    assert!(!root.join("threads/t1/cards/deleted-card.md").exists());

    let note_path = root.join("threads/t1/notes/scratch.md");
    let note_sha = crate::merkle::sha256_bytes(&fs::read(&note_path).unwrap());
    let note_conflict = app
        .post_form(
            "/t/t1/notes/save",
            "csrf=test-csrf&file=scratch.md&expected_sha256=stale&raw_text=hi",
        )
        .await;
    assert_eq!(note_conflict.status(), StatusCode::CONFLICT);
    let note_missing = app
        .post_form(
            "/t/t1/notes/save",
            "csrf=test-csrf&file=nonexistent.md&expected_sha256=stale&raw_text=hi",
        )
        .await;
    assert_eq!(note_missing.status(), StatusCode::NOT_FOUND);
    let note_bad_ext = app
        .post_form(
            "/t/t1/notes/save",
            "csrf=test-csrf&file=evil.sh&expected_sha256=stale&raw_text=hi",
        )
        .await;
    assert_eq!(note_bad_ext.status(), StatusCode::BAD_REQUEST);
    let note_ok = app
        .post_form(
            "/t/t1/notes/save",
            &format!(
                "csrf=test-csrf&file=scratch.md&expected_sha256={note_sha}&raw_text=Updated+note"
            ),
        )
        .await;
    assert_eq!(note_ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(fs::read_to_string(&note_path).unwrap(), "Updated note");

    let ex_path = root.join("library/excerpts/p1/theorem-1.md");
    let ex_raw = fs::read_to_string(&ex_path).unwrap();
    let ex_conflict = app
        .post_form(
            "/library/p1/e/theorem-1/save",
            &format!(
                "csrf=test-csrf&expected_sha256=stale&raw_text={}",
                percent_encode_query(&ex_raw)
            ),
        )
        .await;
    assert_eq!(ex_conflict.status(), StatusCode::CONFLICT);
    let ex_missing = app
        .post_form(
            "/library/p1/e/missing-ex/save",
            &format!(
                "csrf=test-csrf&expected_sha256=stale&raw_text={}",
                percent_encode_query(&ex_raw)
            ),
        )
        .await;
    assert_eq!(ex_missing.status(), StatusCode::NOT_FOUND);

    // 5. Real 404 on missing Library source, excerpt, and preview drawers.
    for uri in [
        "/library/no-such-source",
        "/library/p1/e/no-such-excerpt",
        "/library/no-such-source/preview-drawer",
        "/library/p1/e/no-such-excerpt/preview-drawer",
    ] {
        assert_eq!(
            app.get_status(uri).await,
            StatusCode::NOT_FOUND,
            "GET {uri} must return 404 NOT_FOUND"
        );
    }

    // 6. `workspace::remove_convention` enforces card reference checks directly outside HTTP handlers.
    crate::workspace::add_convention(root, "t1", "alpha", "\\alpha", "test sym", None, None)
        .unwrap();
    crate::workspace::update_claim_link(root, "t1", "c1", "conventions", "alpha", true).unwrap();
    let rm_err = crate::workspace::remove_convention(root, "t1", "alpha")
        .unwrap_err()
        .to_string();
    assert!(rm_err.contains("still referenced by 1 card(s)"));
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
        49,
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
async fn local_edit_editor_compile_preview_thread_and_settings_contracts() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "contracts", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    let mut cfg = fs::read_to_string(root.join("project.toml")).unwrap();
    cfg.push_str(
        "\npdf_compiler = [\"sh\", \"-c\", \"printf '%PDF-1.4\\n' > \\\"${1%.tex}.pdf\\\"\", \"--\"]\n",
    );
    fs::write(root.join("project.toml"), cfg).unwrap();
    fs::write(
        root.join("threads/t1/notes/paper.tex"),
        "\\documentclass{article}\n\\begin{document}Hi\\end{document}\n",
    )
    .unwrap();

    let app = TestApp::local_edit(root);

    // 1. POST /t/t1/c/c1/save: valid save, invalid frontmatter (400), stale sha (409)
    let card_path = root.join("threads/t1/cards/c1.md");
    let orig_raw = fs::read_to_string(&card_path).unwrap();
    let orig_sha = crate::merkle::sha256_bytes(orig_raw.as_bytes());
    let bad_fm = app
        .post_form(
            "/t/t1/c/c1/save",
            &format!("csrf=test-csrf&expected_sha256={orig_sha}&raw_text=no+frontmatter"),
        )
        .await;
    assert_eq!(bad_fm.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fs::read_to_string(&card_path).unwrap(), orig_raw);

    let updated_raw = format!("{orig_raw}\nExtra proof line.\n");
    let save_ok = app
        .post_form(
            "/t/t1/c/c1/save",
            &format!(
                "csrf=test-csrf&expected_sha256={orig_sha}&raw_text={}",
                percent_encode_query(&updated_raw)
            ),
        )
        .await;
    assert_eq!(save_ok.status(), StatusCode::SEE_OTHER);
    assert!(
        fs::read_to_string(&card_path)
            .unwrap()
            .contains("Extra proof line.")
    );

    let save_stale = app
        .post_form(
            "/t/t1/c/c1/save",
            &format!(
                "csrf=test-csrf&expected_sha256={orig_sha}&raw_text={}",
                percent_encode_query(&updated_raw)
            ),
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
async fn katex_diff_exclusions_ctrl_s_save_scoping_focus_rings_and_rail_cap() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ux-p127", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    // Add an unresolved dependency so Workbench renders the pinned blockers stack.
    let c1_path = root.join("threads/t1/cards/c1.md");
    let c1_raw = fs::read_to_string(&c1_path).unwrap();
    fs::write(
        &c1_path,
        c1_raw.replace("deps = []", "deps = [\"missing-dep\"]"),
    )
    .unwrap();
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
    let wb_html = app.get_ok("/t/t1/c/c1").await;
    let core_js = crate::web::assets::app_js("core.js").unwrap();
    assert!(wb_html.contains(r#"src="/assets/js/core.js""#));
    assert!(core_js.contains(
        "ignoredClasses: [\"ws-lean-col\", \"ws-diff-col\", \"diff-view\", \"sync-diff-code\"]"
    ));
    assert!(core_js.contains("form[data-save-form=\"1\"]"));
    assert!(
        wb_html.contains("action=\"/t/t1/c/c1/save\" class=\"ws-editor-col\" data-save-form=\"1\"")
    );
    // Right-rail mutation forms must NOT carry `data-save-form="1"`.
    assert!(!wb_html.contains("action=\"/t/t1/c/c1/lock-statement\" data-save-form=\"1\""));
    assert!(wb_html.contains("<div class=\"rr-pinned-stack\">"));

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
    assert!(lib_ex.contains(
        "action=\"/library/p1/e/theorem-1/save\" class=\"ws-editor-col\" data-save-form=\"1\""
    ));

    let ledger = app.get_ok("/t/t1/ledger").await;
    assert!(
        ledger
            .contains("id=\"conv-edit-form\" class=\"form-stack conv-form\" data-save-form=\"1\"")
    );
    assert!(
        ledger.contains("id=\"conv-new-form\" class=\"form-stack conv-form\" data-save-form=\"1\"")
    );

    let settings_local = app.get_ok("/settings?t=t1&section=local").await;
    assert!(
        settings_local
            .contains("<form method=\"post\" action=\"/settings/local\" data-save-form=\"1\">")
    );
    assert!(!settings_local.contains("action=\"/settings/driver\" data-save-form=\"1\""));
    let settings_ws = app.get_ok("/settings?t=t1&section=workspace").await;
    assert!(
        settings_ws
            .contains("<form method=\"post\" action=\"/settings/workspace\" data-save-form=\"1\">")
    );
    let settings_thr = app.get_ok("/settings?t=t1&section=thread").await;
    assert!(
        settings_thr
            .contains("<form method=\"post\" action=\"/settings/thread\" data-save-form=\"1\">")
    );

    // 3. CSS defines `:focus-visible` rings (including `.settings-radio-opt`) and `.rr-pinned-stack` cap.
    let css = app.get_ok("/assets/app.css").await;
    assert!(css.contains(".settings-radio-opt input:focus-visible + span"));
    assert!(css.contains(".rr-pinned-stack {"));
    assert!(!css.contains("select:focus, input:focus, textarea:focus"));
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

    // 1. Inline JSON save contracts for cards, notes, and excerpts (400/409 keep edits; 200 redirects).
    let card_path = root.join("threads/t1/cards/c1.md");
    let card_raw = fs::read_to_string(&card_path).unwrap();
    let card_sha = crate::merkle::sha256_bytes(card_raw.as_bytes());

    let bad_fm = post_with_accept(
        "/t/t1/c/c1/save",
        format!("csrf=test-csrf&expected_sha256={card_sha}&raw_text=no+frontmatter"),
        "application/json",
    )
    .await;
    assert_eq!(bad_fm.status(), StatusCode::BAD_REQUEST);
    let bad_fm_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(bad_fm).await).unwrap();
    assert_eq!(bad_fm_json["ok"].as_bool(), Some(false));
    assert!(
        bad_fm_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("frontmatter")
    );

    let stale_card = post_with_accept(
        "/t/t1/c/c1/save",
        format!(
            "csrf=test-csrf&expected_sha256=deadbeef&raw_text={}",
            percent_encode_query(&card_raw)
        ),
        "application/json",
    )
    .await;
    assert_eq!(stale_card.status(), StatusCode::CONFLICT);
    let stale_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(stale_card).await).unwrap();
    assert_eq!(stale_json["ok"].as_bool(), Some(false));
    assert!(
        stale_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("changed on disk")
    );

    let ok_card = post_with_accept(
        "/t/t1/c/c1/save",
        format!(
            "csrf=test-csrf&expected_sha256={card_sha}&raw_text={}",
            percent_encode_query(&format!("{card_raw}\n% edited\n"))
        ),
        "application/json",
    )
    .await;
    assert_eq!(ok_card.status(), StatusCode::OK);
    let ok_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(ok_card).await).unwrap();
    assert_eq!(ok_json["ok"].as_bool(), Some(true));
    assert_eq!(ok_json["redirect"].as_str(), Some("/t/t1/c/c1?msg=Saved"));

    let note_path = root.join("threads/t1/notes/draft.tex");
    let note_raw = fs::read_to_string(&note_path).unwrap();
    let note_sha = crate::merkle::sha256_bytes(note_raw.as_bytes());
    let stale_note = post_with_accept(
        "/t/t1/notes/save",
        "csrf=test-csrf&file=draft.tex&expected_sha256=stale&raw_text=x".into(),
        "application/json",
    )
    .await;
    assert_eq!(stale_note.status(), StatusCode::CONFLICT);
    let ok_note = post_with_accept(
        "/t/t1/notes/save",
        format!("csrf=test-csrf&file=draft.tex&expected_sha256={note_sha}&raw_text=hello"),
        "application/json",
    )
    .await;
    assert_eq!(ok_note.status(), StatusCode::OK);
    let ok_note_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(ok_note).await).unwrap();
    assert_eq!(ok_note_json["ok"].as_bool(), Some(true));
    assert_eq!(
        ok_note_json["redirect"].as_str(),
        Some("/t/t1/notes?file=draft.tex&msg=Saved")
    );

    let ex_path = root.join("library/excerpts/p1/theorem-1.md");
    let ex_raw = fs::read_to_string(&ex_path).unwrap();
    let ex_sha = crate::merkle::sha256_bytes(ex_raw.as_bytes());
    let stale_ex = post_with_accept(
        "/library/p1/e/theorem-1/save",
        format!(
            "csrf=test-csrf&expected_sha256=stale&raw_text={}",
            percent_encode_query(&ex_raw)
        ),
        "application/json",
    )
    .await;
    assert_eq!(stale_ex.status(), StatusCode::CONFLICT);
    let ok_ex = post_with_accept(
        "/library/p1/e/theorem-1/save",
        format!(
            "csrf=test-csrf&expected_sha256={ex_sha}&verify=1&raw_text={}",
            percent_encode_query(&ex_raw)
        ),
        "application/json",
    )
    .await;
    assert_eq!(ok_ex.status(), StatusCode::OK);
    let ok_ex_json: serde_json::Value =
        serde_json::from_str(&TestApp::body_text(ok_ex).await).unwrap();
    assert_eq!(ok_ex_json["ok"].as_bool(), Some(true));
    assert!(
        ok_ex_json["redirect"]
            .as_str()
            .unwrap_or("")
            .contains("Saved%20%26%20verified")
    );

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

    // 3. Single shared `#sync-banner` in page_shell on Workbench/Notes/Library/Ledger, `beforeunload`,
    //    `data-inline-save="1"`, `data-no-dirty="1"` on quick-adds, and `hx-disabled-elt="this"`.
    for path in [
        "/t/t1/c/c1",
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
        assert!(html.contains(r#"src="/assets/js/core.js""#));
        assert!(
            crate::web::assets::app_js("core.js")
                .unwrap()
                .contains("addEventListener(\"beforeunload\"")
        );
        assert!(html.contains("action=\"/threads/new\" class=\"form-stack\" data-no-dirty=\"1\""));
    }
    let wb_html = app.get_ok("/t/t1/c/c1").await;
    assert!(wb_html.contains("data-inline-save=\"1\""));
    assert!(wb_html.contains("action=\"/t/t1/cards/new\" class=\"quick-add\" data-no-dirty=\"1\""));
    assert!(wb_html.contains("action=\"/t/t1/notes/new\" class=\"quick-add\" data-no-dirty=\"1\""));
    let notes_html = app.get_ok("/t/t1/notes?file=draft.tex").await;
    assert!(notes_html.contains("hx-disabled-elt=\"this\""));
    assert!(notes_html.contains("data-compile-warn-dirty=\"1\""));
    assert!(notes_html.contains("id=\"note-pdf-wrap\""));
    let ledger_html = app.get_ok("/t/t1/ledger").await;
    let ledger_js = crate::web::assets::app_js("ledger.js").unwrap();
    assert!(ledger_html.contains(r#"src="/assets/js/ledger.js""#));
    assert!(ledger_js.contains("confirmDiscardConvEdits"));
    assert!(ledger_js.contains("dbtn.textContent = \"Confirm delete\""));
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
    crate::workspace::update_claim_link(root, "t1", "c1", "sources", "p1#theorem-1", true).unwrap();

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
    assert!(board.contains(r#"id="cb-board-data""#));
    assert!(board.contains(r#"src="/assets/js/board.js""#));
    assert!(board.contains(r#"src="/assets/js/board-swarm.js""#));
    assert!(board.contains("data-static-chip=\""));
    assert!(
        board_js
            .contains("button type=\"button\" class=\"cb-src-group-bar\" aria-expanded=\"true\"")
    );
    assert!(board_js.contains("function ensureLiveChip(sw, stageCode)"));
    assert!(board_js.contains("setInterval(tickLiveElapsed, 1000)"));
    assert!(board_js.contains("function syncNodeAriaPressed()"));
    assert!(board_js.contains("function ensureNodeInView(el)"));

    let wb = app.get_ok("/t/t1/c/c1").await;
    let core_js = crate::web::assets::app_js("core.js").unwrap();
    let nav_js = crate::web::assets::app_js("nav.js").unwrap();
    assert!(wb.contains("data-foot-left-err=\""));
    assert!(wb.contains(r#"data-live-rail="1""#));
    assert!(core_js.contains("function ensureRailLiveChip(sw, code)"));
    assert!(core_js.contains("setInterval(tickRailElapsed, 1000)"));
    assert!(nav_js.contains("applyResponsiveViewMode(true)"));
    assert!(core_js.contains("window.__autocrankJobRedirectTimer"));
    assert!(nav_js.contains("window.autocrankEnsureLiveSync"));
    assert!(nav_js.contains("function getJobLogEl()"));
    assert!(nav_js.contains("var lastPathSearch = location.pathname + location.search;"));
    assert!(core_js.contains("var swarmPollGen = 0;"));

    let notes_job = app.get_ok("/t/t1/notes?file=paper.tex&job=j1").await;
    assert!(notes_job.contains(r#"data-job-stream-url="/api/jobs/j1/stream""#));
    assert!(core_js.contains("window.__autocrankJobES = es;"));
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

    let app = TestApp::local_edit(root);
    let pages = [
        "/t/t1/c/c1",
        "/t/t1/c/c1?job=foo%0Abar",
        "/t/t1/c/c-tex",
        "/t/t1/c/c-lean",
        "/t/t1/graph",
        "/t/t1/ledger",
        "/t/t1/notes?file=draft.tex",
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
    let ro_c1 = ro_app.get_ok("/t/t1/c/c1").await;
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
    ];
    for (uri, body) in bad_slug_posts {
        let req = Request::builder()
            .method(Method::POST)
            .uri(*uri)
            .header(header::HOST, "127.0.0.1:8765")
            .header(header::ORIGIN, "http://127.0.0.1:8765")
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

    // Workbench must render multi-byte UTF-8 hashes cleanly without panicking on byte slice.
    let wb_html = app.get_ok(&format!("/t/t1/c/{cid}")).await;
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
    let css = include_str!("../../assets/app.css");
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

    // Workbench emits both light and dark custom theme blocks for `System` mode.
    let wb = app.get_ok("/t/t1/c/c1").await;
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
    assert!(clean_html.contains(r#"src="/assets/js/settings.js""#));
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
