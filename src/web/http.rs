use crate::web::state::{AppState, CachedWorkspace};
use crate::web::types::{AccessMode, etag_matches, percent_encode_query};
use crate::workspace::Workspace;
use anyhow::Result;
use axum::{
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::sync::Arc;
use url::Url;

#[derive(Deserialize, Default)]
pub struct FlashQuery {
    pub msg: Option<String>,
    pub err: Option<String>,
}

pub(crate) fn split_host_port(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix('[') {
        if let Some(close) = after_open.find(']') {
            let host = &trimmed[..close + 2];
            let port = after_open[close + 1..].strip_prefix(':');
            return (host, port);
        }
        return (trimmed, None);
    }
    if let Some((h, p)) = trimmed.rsplit_once(':')
        && !h.contains(':')
        && !p.is_empty()
        && p.bytes().all(|b| b.is_ascii_digit())
    {
        return (h, Some(p));
    }
    (trimmed, None)
}

pub(crate) fn is_host_allowed(allowed_hosts: &[String], host: &str) -> bool {
    if allowed_hosts.is_empty() {
        return true;
    }
    let (inc_host, inc_port) = split_host_port(host);
    allowed_hosts.iter().any(|a| {
        if a.eq_ignore_ascii_case(host) {
            return true;
        }
        let (al_host, al_port) = split_host_port(a);
        if !al_host.eq_ignore_ascii_case(inc_host) {
            return false;
        }
        match (al_port, inc_port) {
            (None, Some("80" | "443")) | (Some("80" | "443"), None) => true,
            (Some(ap), Some(ip)) => ap == ip,
            (None, None) => true,
            _ => false,
        }
    })
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn validate_serve_bind_policy(host: &str, mode: AccessMode) -> Result<()> {
    if !mode.is_read_only() && !is_loopback_host(host) {
        anyhow::bail!(
            "refusing to bind LocalEdit server on non-loopback host `{host}` (LAN callers would have unauthenticated access to local commands). Bind a loopback address (`127.0.0.1`, `::1`, or `localhost`, with SSH port forwarding for remote editing) or pass `--read-only` for shared hosting."
        );
    }
    Ok(())
}

fn url_host_port_allowed(allowed_hosts: &[String], raw_url: &str) -> bool {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| {
            let h = u.host_str()?;
            let hp = match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_string(),
            };
            Some(is_host_allowed(allowed_hosts, &hp))
        })
        .unwrap_or(false)
}

pub(crate) fn validate_host_header(
    allowed_hosts: &[String],
    headers: &HeaderMap,
) -> Result<(), (StatusCode, String)> {
    if allowed_hosts.is_empty() {
        return Ok(());
    }
    let Some(raw) = headers.get(header::HOST) else {
        return Err((StatusCode::FORBIDDEN, "Missing Host header".into()));
    };
    let Ok(host) = raw.to_str() else {
        return Err((StatusCode::FORBIDDEN, "Invalid Host header".into()));
    };
    if !is_host_allowed(allowed_hosts, host) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Disallowed Host header: {host}"),
        ));
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strict localhost security check:
/// 1. Rejects all POSTs in ReadOnly mode (403).
/// 2. Validates `Host` header against bound host:port (and any `--allow-host` values).
/// 3. Validates `Origin` (or `Referer` if present) matches allowed host.
/// 4. Verifies per-launch CSRF token via `X-Autocrank-Csrf` header OR form field.
pub(crate) fn verify_mutation(
    state: &AppState,
    headers: &HeaderMap,
    form_csrf: Option<&str>,
) -> Result<(), (StatusCode, String)> {
    if state.mode.is_read_only() {
        return Err((
            StatusCode::FORBIDDEN,
            "Server is running in --read-only mode".into(),
        ));
    }

    validate_host_header(&state.allowed_hosts, headers)?;

    if let Some(raw_origin) = headers.get(header::ORIGIN) {
        let Ok(origin) = raw_origin.to_str() else {
            return Err((
                StatusCode::FORBIDDEN,
                "Invalid non-ASCII Origin header".into(),
            ));
        };
        if !url_host_port_allowed(&state.allowed_hosts, origin) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Cross-origin POST rejected: {origin}"),
            ));
        }
    } else if let Some(raw_referer) = headers.get(header::REFERER) {
        let Ok(referer) = raw_referer.to_str() else {
            return Err((
                StatusCode::FORBIDDEN,
                "Invalid non-ASCII Referer header".into(),
            ));
        };
        if !url_host_port_allowed(&state.allowed_hosts, referer) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Cross-origin Referer rejected: {referer}"),
            ));
        }
    }

    let expected = state.csrf_token.as_bytes();
    let hdr_tok = headers
        .get("x-autocrank-csrf")
        .and_then(|v| v.to_str().ok());
    let matched = hdr_tok.is_some_and(|t| constant_time_eq(t.as_bytes(), expected))
        || form_csrf.is_some_and(|t| constant_time_eq(t.as_bytes(), expected));
    if !matched {
        return Err((
            StatusCode::FORBIDDEN,
            "Missing or invalid CSRF token".into(),
        ));
    }

    Ok(())
}

pub(crate) fn wants_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("application/json"))
}

pub(crate) fn wants_async_job(headers: &HeaderMap) -> bool {
    headers
        .get("x-autocrank-async")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

pub(crate) fn wants_async_or_json(headers: &HeaderMap) -> bool {
    wants_json(headers) || wants_async_job(headers)
}

pub(crate) fn job_launch_response(
    headers: &HeaderMap,
    redirect_url: &str,
    job_id: &str,
    already_running: bool,
    accept_json: bool,
    extra: &[(&str, serde_json::Value)],
) -> Response {
    let is_async = if accept_json {
        wants_async_or_json(headers)
    } else {
        wants_async_job(headers)
    };
    if is_async {
        let mut obj = serde_json::Map::new();
        obj.insert("ok".into(), serde_json::Value::Bool(true));
        obj.insert("job_id".into(), serde_json::Value::String(job_id.into()));
        obj.insert(
            "stream_url".into(),
            serde_json::Value::String(format!("/api/jobs/{job_id}/stream")),
        );
        obj.insert(
            "already_running".into(),
            serde_json::Value::Bool(already_running),
        );
        for (k, v) in extra {
            obj.insert((*k).into(), v.clone());
        }
        axum::Json(serde_json::Value::Object(obj)).into_response()
    } else {
        Redirect::to(redirect_url).into_response()
    }
}

pub(crate) fn card_action_ok(
    headers: &HeaderMap,
    redirect_url: &str,
    payload: serde_json::Value,
) -> Response {
    if wants_async_or_json(headers) {
        axum::Json(payload).into_response()
    } else {
        Redirect::to(redirect_url).into_response()
    }
}

pub(crate) fn card_action_err(
    headers: &HeaderMap,
    redirect_base: &str,
    status: StatusCode,
    msg: impl Into<String>,
) -> Response {
    let msg = msg.into();
    if wants_async_or_json(headers) {
        (
            status,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response()
    } else {
        form_error_response(headers, redirect_base, status, msg)
    }
}

pub(crate) fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("text/html"))
}

pub(crate) fn form_error_response(
    headers: &HeaderMap,
    redirect_base: &str,
    status: StatusCode,
    msg: impl AsRef<str>,
) -> Response {
    let msg = msg.as_ref();
    if wants_html(headers) {
        let clipped: String = msg.chars().take(280).collect();
        let sep = if redirect_base.contains('?') {
            '&'
        } else {
            '?'
        };
        let url = format!("{redirect_base}{sep}err={}", percent_encode_query(&clipped));
        Redirect::to(&url).into_response()
    } else {
        (status, msg.to_string()).into_response()
    }
}

pub(crate) fn save_ok_response(headers: &HeaderMap, redirect_url: &str) -> Response {
    if wants_json(headers) {
        axum::Json(serde_json::json!({ "ok": true, "redirect": redirect_url })).into_response()
    } else {
        Redirect::to(redirect_url).into_response()
    }
}

pub(crate) fn save_err_response(
    headers: &HeaderMap,
    status: StatusCode,
    msg: impl Into<String>,
) -> Response {
    let msg = msg.into();
    if wants_json(headers) {
        (
            status,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response()
    } else {
        (status, msg).into_response()
    }
}

pub(crate) fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (
        status,
        axum::Json(serde_json::json!({ "ok": false, "error": msg.into() })),
    )
        .into_response()
}

pub(crate) fn verify_mutation_json(
    state: &AppState,
    headers: &HeaderMap,
    form_csrf: Option<&str>,
) -> Result<(), Response> {
    verify_mutation(state, headers, form_csrf).map_err(|(code, msg)| json_error(code, msg))
}

pub(crate) fn internal_err_msg(
    state: &AppState,
    err: impl std::fmt::Display,
    generic: &str,
) -> String {
    if state.mode.is_read_only() {
        generic.to_string()
    } else {
        err.to_string()
    }
}

pub(crate) async fn is_git_merge_in_progress_async(root: &std::path::Path) -> bool {
    let root_owned = root.to_path_buf();
    tokio::task::spawn_blocking(move || crate::git::is_git_merge_in_progress(&root_owned))
        .await
        .unwrap_or(false)
}

async fn load_ws_cached_with_conflict<F>(
    state: &AppState,
    on_conflict: F,
) -> Result<Arc<CachedWorkspace>, Response>
where
    F: FnOnce() -> Response,
{
    match state.cached_workspace().await {
        Ok(cw) => Ok(cw),
        Err(e) => {
            if !state.mode.is_read_only() && is_git_merge_in_progress_async(&state.root).await {
                Err(on_conflict())
            } else {
                Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    internal_err_msg(state, e, "Internal server error"),
                )
                    .into_response())
            }
        }
    }
}

/// Full-page GET and HTML form POST workspace loader (fingerprint-cached in `AppState`):
/// redirects with `303 See Other` to `/sync` while an active Git merge conflict (`MERGE_HEAD`)
/// breaks workspace TOML/card parsing.
pub(crate) async fn load_ws_cached(state: &AppState) -> Result<Arc<CachedWorkspace>, Response> {
    load_ws_cached_with_conflict(state, || Redirect::to("/sync").into_response()).await
}

pub(crate) async fn load_ws(state: &AppState) -> Result<Arc<Workspace>, Response> {
    load_ws_cached(state).await.map(|cw| Arc::clone(&cw.ws))
}

pub(crate) fn merge_conflict_api_response() -> Response {
    (
        StatusCode::CONFLICT,
        "Workspace has an unresolved Git merge conflict. Open /sync to resolve.",
    )
        .into_response()
}

/// Non-page API, prompt, drawer, modal, PDF, and HTMX workspace loader (fingerprint-cached in
/// `AppState`): returns `409 Conflict` instead of redirecting to `/sync` HTML when `MERGE_HEAD`
/// breaks workspace parsing.
pub(crate) async fn load_ws_cached_api(state: &AppState) -> Result<Arc<CachedWorkspace>, Response> {
    load_ws_cached_with_conflict(state, merge_conflict_api_response).await
}

pub(crate) async fn load_ws_api(state: &AppState) -> Result<Arc<Workspace>, Response> {
    load_ws_cached_api(state).await.map(|cw| Arc::clone(&cw.ws))
}

/// Fresh (uncached) workspace loader for JSON mutation handlers: returns `409 Conflict` JSON
/// when an active Git merge conflict (`MERGE_HEAD`) breaks workspace parsing.
pub(crate) async fn load_ws_json(state: &AppState) -> Result<Workspace, Response> {
    let root = state.root.clone();
    let loaded = tokio::task::spawn_blocking(move || Workspace::load(&root))
        .await
        .map_err(|e| anyhow::anyhow!("workspace load task failed: {e}"))
        .and_then(|r| r);
    match loaded {
        Ok(ws) => Ok(ws),
        Err(e) => {
            if !state.mode.is_read_only() && is_git_merge_in_progress_async(&state.root).await {
                Err(json_error(
                    StatusCode::CONFLICT,
                    "Workspace has an unresolved Git merge conflict. Open /sync to resolve.",
                ))
            } else {
                Err(json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    if state.mode.is_read_only() {
                        "Internal server error".to_string()
                    } else {
                        format!("workspace load failed: {e:#}")
                    },
                ))
            }
        }
    }
}

pub(crate) fn require_thread<'a>(
    ws: &'a Workspace,
    thread: &str,
) -> Result<&'a crate::workspace::ThreadData, Response> {
    ws.threads.get(thread).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            format!("Thread `{thread}` not found"),
        )
            .into_response()
    })
}

pub(crate) fn require_default_thread(
    ws: &Workspace,
) -> Result<&crate::workspace::ThreadData, Response> {
    ws.threads
        .values()
        .next()
        .ok_or_else(|| (StatusCode::NOT_FOUND, "No threads initialized").into_response())
}

pub(crate) fn require_default_thread_or_redirect(
    ws: &Workspace,
) -> Result<&crate::workspace::ThreadData, Response> {
    ws.threads
        .values()
        .next()
        .ok_or_else(|| Redirect::to("/").into_response())
}

pub(crate) fn is_partial_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-autocrank-partial")
        .and_then(|v| v.to_str().ok())
        == Some("1")
}

pub(crate) fn html_partial_vary(html: String) -> Response {
    (
        [
            (
                header::VARY,
                HeaderValue::from_static("X-Autocrank-Partial"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        axum::response::Html(html),
    )
        .into_response()
}

pub(crate) fn json_partial_vary<T: serde::Serialize>(payload: T) -> Response {
    (
        [
            (
                header::VARY,
                HeaderValue::from_static("X-Autocrank-Partial"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        axum::Json(payload),
    )
        .into_response()
}

struct FileChunkStream {
    file: tokio::fs::File,
    buf: Vec<u8>,
    remaining: u64,
}

impl futures_core::Stream for FileChunkStream {
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use tokio::io::AsyncRead;
        let this = self.get_mut();
        if this.remaining == 0 {
            return std::task::Poll::Ready(None);
        }
        let max_len = (this.buf.len() as u64).min(this.remaining) as usize;
        let mut read_buf = tokio::io::ReadBuf::new(&mut this.buf[..max_len]);
        match std::pin::Pin::new(&mut this.file).poll_read(cx, &mut read_buf) {
            std::task::Poll::Pending => std::task::Poll::Pending,
            std::task::Poll::Ready(Err(e)) => {
                this.remaining = 0;
                std::task::Poll::Ready(Some(Err(e)))
            }
            std::task::Poll::Ready(Ok(())) => {
                let filled = read_buf.filled();
                if filled.is_empty() {
                    this.remaining = 0;
                    std::task::Poll::Ready(None)
                } else {
                    let bytes = axum::body::Bytes::copy_from_slice(filled);
                    this.remaining = this.remaining.saturating_sub(bytes.len() as u64);
                    std::task::Poll::Ready(Some(Ok(bytes)))
                }
            }
        }
    }
}

pub(crate) async fn serve_pdf_file(
    path: &std::path::Path,
    req_headers: &HeaderMap,
    immutable_blob: bool,
) -> Response {
    let cache_ctrl = if immutable_blob {
        HeaderValue::from_static("private, max-age=3600")
    } else {
        HeaderValue::from_static("private, no-cache")
    };
    let Ok(link_md) = fs::symlink_metadata(path) else {
        return (StatusCode::NOT_FOUND, "PDF not found").into_response();
    };
    if link_md.file_type().is_symlink() || !link_md.is_file() {
        return (StatusCode::FORBIDDEN, "Refusing to serve non-regular PDF").into_response();
    }
    let file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read PDF").into_response(),
    };
    let md = match file.metadata().await {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            return (StatusCode::FORBIDDEN, "Refusing to serve non-regular PDF").into_response();
        }
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read PDF").into_response(),
    };
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    #[cfg(unix)]
    let tag = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "W/\"{}-{}-{}-{}-{}-{}\"",
            md.len(),
            secs,
            nanos,
            md.ino(),
            md.ctime(),
            md.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let tag = format!("W/\"{}-{}-{}\"", md.len(), secs, nanos);
    if req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| etag_matches(inm, &tag))
    {
        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::CACHE_CONTROL, cache_ctrl);
        if let Ok(v) = HeaderValue::from_str(&tag) {
            hdrs.insert(header::ETAG, v);
        }
        return (StatusCode::NOT_MODIFIED, hdrs).into_response();
    }
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    hdrs.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    hdrs.insert(header::CACHE_CONTROL, cache_ctrl);
    if let Ok(v) = HeaderValue::from_str(&md.len().to_string()) {
        hdrs.insert(header::CONTENT_LENGTH, v);
    }
    if let Ok(v) = HeaderValue::from_str(&tag) {
        hdrs.insert(header::ETAG, v);
    }
    let stream = FileChunkStream {
        file,
        buf: vec![0u8; 64 * 1024],
        remaining: md.len(),
    };
    (hdrs, axum::body::Body::from_stream(stream)).into_response()
}
