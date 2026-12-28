use super::http::*;
use super::state::*;
use super::types::*;
use super::*;
use crate::merkle::evaluate_workspace;
use crate::model::*;
use crate::workspace::{Workspace, create_card, init_workspace};
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;
use tower::ServiceExt;

pub(super) struct TestApp {
    pub(super) state: Arc<AppState>,
    pub(super) router: Router,
    pub(super) host: String,
}

impl TestApp {
    pub(super) fn new(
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

    pub(super) fn local_edit(root: &std::path::Path) -> Self {
        Self::new(
            root,
            AccessMode::LocalEdit,
            "test-csrf",
            vec!["127.0.0.1:8765".into()],
        )
    }

    pub(super) fn read_only(root: &std::path::Path) -> Self {
        Self::new(
            root,
            AccessMode::ReadOnly,
            "",
            vec!["127.0.0.1:8765".into()],
        )
    }

    pub(super) async fn body_text(resp: Response) -> String {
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

    pub(super) async fn get(&self, uri: &str) -> Response {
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

    pub(super) async fn get_status(&self, uri: &str) -> StatusCode {
        self.get(uri).await.status()
    }

    pub(super) async fn get_ok(&self, uri: &str) -> String {
        let resp = self.get(uri).await;
        assert_eq!(resp.status(), StatusCode::OK, "GET {uri} must return 200");
        Self::body_text(resp).await
    }

    pub(super) async fn post_form(&self, uri: &str, body: &str) -> Response {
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

    pub(super) async fn post_json(&self, uri: &str, body: &str) -> Response {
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

pub(super) fn materialize_route_path(pattern: &str) -> String {
    let uri = pattern
        .replace("{thread}", "t1")
        .replace("{claim}", "c1")
        .replace("{source}", "book-1990")
        .replace("{excerpt}", "theorem-1")
        .replace("{id}", "s1")
        .replace("{card}", "c1")
        .replace("{job_id}", "j1")
        .replace("{slug}", "paper-1")
        .replace("{mount}", "stacks");
    assert!(
        !uri.contains('{'),
        "unsubstituted path parameter in route pattern `{pattern}` -> `{uri}`"
    );
    uri
}

pub(super) fn sample_post_payload(pattern: &str, csrf: &str) -> (&'static str, String) {
    let form = "application/x-www-form-urlencoded";
    let json = "application/json";
    match pattern {
        "/threads/new" => (form, format!("csrf={csrf}&title=T&mode=hybrid")),
        "/t/{thread}/settle" | "/t/{thread}/reopen" | "/t/{thread}/park" => {
            (form, format!("csrf={csrf}"))
        }
        "/t/{thread}/exports" => (form, format!("csrf={csrf}&card=c1&action=add")),
        "/library/add-source"
        | "/library/{source}/edit"
        | "/library/{source}/e/{excerpt}/verify"
        | "/library/{source}/e/{excerpt}/audit"
        | "/t/{thread}/c/{claim}/lock-statement"
        | "/t/{thread}/c/{claim}/run-fidelity"
        | "/t/{thread}/c/{claim}/verify"
        | "/sync/check"
        | "/sync/commit"
        | "/sync/run"
        | "/sync/abort"
        | "/settings/local" => (form, format!("csrf={csrf}")),
        "/library/spools/add" => (
            form,
            format!("csrf={csrf}&target=sha256:{}", "0".repeat(64)),
        ),
        "/library/spools/upload" => ("application/octet-stream", "x".into()),
        "/library/spools/fetch" => (form, format!("csrf={csrf}&offline=1")),
        "/library/spools/{mount}/trust" => (form, format!("csrf={csrf}&trust=trusted")),
        "/library/spools/{mount}/remove" => (form, format!("csrf={csrf}&force=0")),
        "/library/spools/suspect" => (form, format!("csrf={csrf}&mount=stacks&id=01MB&suspect=1")),
        "/library/spools/adopt" => (form, format!("csrf={csrf}&thread=t1&mount=stacks&id=01MB")),
        "/t/{thread}/conventions/adopt-symbol" => {
            (json, r#"{"mount":"stacks","stem":"cO"}"#.into())
        }
        "/library/{source}/excerpts/new" | "/t/{thread}/cards/new" => {
            (form, format!("csrf={csrf}&title=T"))
        }
        "/library/{source}/clear-flags" | "/library/{source}/hydrate" => (json, "{}".into()),
        "/library/{source}/scope" => (
            json,
            r#"{"standing_assumptions":"Fix p","defaults_text":"frobenius = geometric"}"#.into(),
        ),
        "/library/{source}/e/{excerpt}/edit" => (
            json,
            r#"{"expected_sha256":"x","verbatim":"x","notes":"","conventions":[]}"#.into(),
        ),
        "/library/{source}/e/{excerpt}/accept-tex" => (
            json,
            r#"{"expected_sha256":"x","selector":"theorem-1"}"#.into(),
        ),
        "/api/library/verify/commit" => (json, r#"{"items":[]}"#.into()),
        "/api/library/remove" => (json, r#"{"targets":["nonexistent"],"dry_run":true}"#.into()),
        "/library/{source}/e/{excerpt}/suspect" => (form, format!("csrf={csrf}&suspect=1")),
        "/library/{source}/e/{excerpt}/erratum" => {
            (form, format!("csrf={csrf}&action=set&note=Sign+error"))
        }
        "/t/{thread}/notes/new" => (form, format!("csrf={csrf}&name=x.md")),
        "/t/{thread}/conventions/save" => {
            (form, format!("csrf={csrf}&key=k&symbol=s&definition=d"))
        }
        "/t/{thread}/conventions/scope" => (
            form,
            format!("csrf={csrf}&scope=thread&standing_assumptions=Fix+p&defaults_text=frobenius%3Dgeometric"),
        ),
        "/t/{thread}/conventions/delete" | "/t/{thread}/conventions/promote" => {
            (form, format!("csrf={csrf}&key=k"))
        }
        "/t/{thread}/c/{claim}/edit" => (
            json,
            r#"{"expected_sha256":"x","mode":"note_only","notes":"note"}"#.into(),
        ),
        "/t/{thread}/c/{claim}/lifecycle" => (form, format!("csrf={csrf}&lifecycle=active")),
        "/t/{thread}/c/{claim}/priority" => (form, format!("csrf={csrf}&priority=high")),
        "/t/{thread}/c/{claim}/kind" => (form, format!("csrf={csrf}&kind=claim")),
        "/t/{thread}/c/{claim}/run-check" => (form, format!("csrf={csrf}&check_id=c1")),
        "/t/{thread}/c/{claim}/run-referee" => (form, format!("csrf={csrf}&driver=claude")),
        "/t/{thread}/c/{claim}/referee" => {
            (form, format!("csrf={csrf}&verdict=PASS&reviewer=r&notes=n"))
        }
        "/t/{thread}/notes/save" => (
            form,
            format!("csrf={csrf}&file=scratch.md&expected_sha256=x&raw_text=x"),
        ),
        "/t/{thread}/notes/spawn-trail" => (
            json,
            r#"{"source_note":"scratch.md","title":"New trail","selected_text":"hi"}"#.into(),
        ),
        "/t/{thread}/notes/status" => (
            json,
            r#"{"file":"scratch.md","status":"active"}"#.into(),
        ),
        "/t/{thread}/notes/asset/revert" => (json, r#"{"rel":"plot.html"}"#.into()),
        "/t/{thread}/notes/asset/upload" => ("application/octet-stream", "<svg/>".into()),
        "/t/{thread}/notes/scripts/run" => (json, r#"{"rel":"probe.py"}"#.into()),
        "/t/{thread}/notes/crystallize/single" => (
            json,
            r#"{"trail_file":"scratch.md","slug":"c-new","title":"New","statement":"Stmt"}"#
                .into(),
        ),
        "/t/{thread}/notes/crystallize/apply" => (
            json,
            r#"{"plan":{"schema":1,"thread":"t1","trail_file":"scratch.md","trail_sha256":"x","rows":[]}}"#
                .into(),
        ),
        "/t/{thread}/notes/crystallize/dismiss" => {
            (json, r#"{"trail_file":"scratch.md"}"#.into())
        }
        "/t/{thread}/manuscript/verify" => {
            (form, format!("csrf={csrf}&file=paper.tex&driver=claude"))
        }
        "/t/{thread}/compile-pdf" => (form, "source=notes/paper.tex".into()),
        "/t/{thread}/api/preview" | "/t/{thread}/api/preview-md" => (form, "raw_text=hi".into()),
        "/api/swarm/start" => (
            json,
            r#"{"targets":[],"dev_driver":"claude","referee_driver":"claude"}"#.into(),
        ),
        "/api/jobs/{job_id}/cancel"
        | "/api/swarm/cooldowns/clear"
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
        "/settings/manuscript-format" => (form, format!("csrf={csrf}&scope=global&preset=amsart")),
        "/manuscript/new" => (form, format!("csrf={csrf}&title=Paper+One")),
        "/manuscript/{slug}/structure" => (json, r#"{"op":"add_section","title":"Intro"}"#.into()),
        "/manuscript/{slug}/undo" => (json, "{}".into()),
        "/manuscript/{slug}/redo" => (json, "{}".into()),
        "/manuscript/{slug}/preview-tex" => (json, r#"{"blocks":["Hello $x$"]}"#.into()),
        "/manuscript/{slug}/section/save" => (json, r#"{"sec_id":"sec-1","blocks":[]}"#.into()),
        "/manuscript/{slug}/meta" => (json, r#"{"title":"Paper One"}"#.into()),
        "/manuscript/{slug}/slot/edit" => {
            (json, r#"{"slot":"t1/c1:full","statement":"Hi"}"#.into())
        }
        "/manuscript/{slug}/slot/fidelity" => {
            (form, format!("csrf={csrf}&slot=t1/c1:full&driver=claude"))
        }
        "/manuscript/{slug}/slot/audit-proof" => {
            (form, format!("csrf={csrf}&slot=t1/c1:full&driver=claude"))
        }
        "/manuscript/{slug}/slot/splice-backing" => (json, r#"{"slot":"t1/c1:full"}"#.into()),
        "/manuscript/{slug}/prose/save" => (
            json,
            r#"{"prose_id":"prose-1","text":"Hello","expected_source_sha256":""}"#.into(),
        ),
        "/manuscript/{slug}/cards/sync" => (json, r#"{"action":"accept_all_clean"}"#.into()),
        "/manuscript/{slug}/format" => (form, format!("csrf={csrf}&preset=amsart")),
        "/manuscript/{slug}/source/save" => (json, r#"{"raw_text":"hello"}"#.into()),
        "/manuscript/{slug}/compile" => (json, "{}".into()),
        "/manuscript/{slug}/export-gerby" => (json, r#"{"verified_only":false}"#.into()),
        "/manuscript/{slug}/verify" => (form, format!("csrf={csrf}&driver=claude")),
        other => panic!("Add sample_post_payload entry for new LocalEdit POST route `{other}`"),
    }
}

impl TestApp {
    pub(super) fn local_edit_with_csrf(root: &std::path::Path, csrf: &str) -> Self {
        Self::new(
            root,
            AccessMode::LocalEdit,
            csrf,
            vec!["127.0.0.1:8765".into()],
        )
    }

    pub(super) async fn body_json(resp: Response) -> serde_json::Value {
        let txt = Self::body_text(resp).await;
        serde_json::from_str(&txt)
            .unwrap_or_else(|e| panic!("invalid JSON response: {e}\nbody={txt}"))
    }

    pub(super) async fn get_json(&self, uri: &str) -> serde_json::Value {
        let txt = self.get_ok(uri).await;
        serde_json::from_str(&txt)
            .unwrap_or_else(|e| panic!("GET {uri} invalid JSON: {e}\nbody={txt}"))
    }

    pub(super) async fn post_form_async(&self, uri: &str, body: &str) -> Response {
        self.router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, &self.host)
                    .header(header::ORIGIN, format!("http://{}", self.host))
                    .header("x-autocrank-csrf", &self.state.csrf_token)
                    .header("x-autocrank-async", "1")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    pub(super) async fn post_form_with_csrf(
        &self,
        uri: &str,
        body: &str,
        csrf: Option<&str>,
    ) -> Response {
        let mut req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, &self.host)
            .header(header::ORIGIN, format!("http://{}", self.host))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(tok) = csrf {
            req = req.header("x-autocrank-csrf", tok);
        }
        self.router
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap()
    }

    pub(super) async fn post_form_json(&self, uri: &str, body: &str) -> Response {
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
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

pub(super) fn git_init_and_commit(root: &std::path::Path) {
    crate::test_support::init_git_repo_and_commit(root, "init");
}

pub(super) async fn wait_for_file(path: &std::path::Path, timeout: std::time::Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if path.is_file() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn cross_page_url_builders_resolve_cleanly_against_router() {
    use crate::web::urls;

    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "urls", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    std::fs::write(root.join("threads/t1/notes/a+b#1.md"), "Notes.\n").unwrap();
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("serre"),
            kind: SourceKind::Book,
            citation: "Serre (1955)",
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
        "serre",
        "Thm 1",
        crate::library::CreateExcerptOpts {
            body: Some("Stmt."),
            ..Default::default()
        },
    )
    .unwrap();

    // Query encoding preserves `+` and `#` in note filenames, and static `None` omits `?t=`.
    let note_uri = urls::thread_notes_url("t1", Some("a+b#1.md"));
    assert_eq!(note_uri, "/t/t1/notes?file=a%2Bb%231.md");
    assert_eq!(urls::library_source_url("serre", None), "/library/serre");
    assert_eq!(
        urls::library_excerpt_url("serre", "thm-1", None),
        "/library/serre/e/thm-1"
    );

    let app = TestApp::local_edit(root);
    // Legacy card URLs return 307 redirects to Board with ?card= focus
    for (legacy_uri, expected_loc) in [
        (urls::card_url("t1", "c1"), "/t/t1/graph?card=c1"),
        (
            urls::card_url_with_query("t1", "c1", "msg", "Saved ok"),
            "/t/t1/graph?card=c1&msg=Saved%20ok",
        ),
    ] {
        let resp = app.get(&legacy_uri).await;
        assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some(expected_loc),
            "unexpected redirect for {legacy_uri}"
        );
    }
    for uri in [
        "/t/t1/c/c1/modal".to_string(),
        urls::thread_board_url("t1"),
        urls::thread_ledger_url("t1", None),
        note_uri,
        urls::library_source_url("serre", Some("t1")),
        urls::library_excerpt_url("serre", "thm-1", Some("t1")),
    ] {
        let html = app.get_ok(&uri).await;
        assert!(!html.is_empty(), "empty body for {uri}");
    }
}

mod board;
mod library;
mod manuscript;
mod notes_sync;
mod security;
mod settings_stats;
mod workbench;
