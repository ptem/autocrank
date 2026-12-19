use crate::web::state::{AccessMode, AppState, CachedWorkspace, percent_encode_query};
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
    pub job: Option<String>,
    pub filter: Option<String>,
    pub inactive: Option<String>,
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

    let hdr_tok = headers
        .get("x-autocrank-csrf")
        .and_then(|v| v.to_str().ok());
    let matched =
        hdr_tok == Some(state.csrf_token.as_str()) || form_csrf == Some(state.csrf_token.as_str());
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
        axum::Json(serde_json::json!({ "error": msg.into() })),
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

/// Full-page GET and HTML form POST workspace loader (fingerprint-cached in `AppState`):
/// redirects with `303 See Other` to `/sync` while an active Git merge conflict (`MERGE_HEAD`)
/// breaks workspace TOML/card parsing.
pub(crate) fn load_ws_cached(state: &AppState) -> Result<Arc<CachedWorkspace>, Response> {
    state.cached_workspace().map_err(|e| {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            Redirect::to("/sync").into_response()
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    })
}

pub(crate) fn load_ws(state: &AppState) -> Result<Arc<Workspace>, Response> {
    load_ws_cached(state).map(|cw| Arc::clone(&cw.ws))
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
pub(crate) fn load_ws_cached_api(state: &AppState) -> Result<Arc<CachedWorkspace>, Response> {
    state.cached_workspace().map_err(|e| {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            merge_conflict_api_response()
        } else {
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    })
}

pub(crate) fn load_ws_api(state: &AppState) -> Result<Arc<Workspace>, Response> {
    load_ws_cached_api(state).map(|cw| Arc::clone(&cw.ws))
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

const ALLOWED_WB_FILTERS: &[&str] = &[
    "all",
    "frontier",
    "attention",
    "verified",
    "signoff",
    "stale",
];

pub(crate) fn extract_referer_wb_view(
    allowed_hosts: &[String],
    headers: &HeaderMap,
) -> (Option<String>, bool) {
    let Some(raw) = headers.get(header::REFERER).and_then(|v| v.to_str().ok()) else {
        return (None, false);
    };
    if !url_host_port_allowed(allowed_hosts, raw) {
        return (None, false);
    }
    let Ok(u) = Url::parse(raw) else {
        return (None, false);
    };
    let mut filter = None;
    let mut inactive = false;
    for (k, v) in u.query_pairs() {
        if k == "filter" && v != "all" && ALLOWED_WB_FILTERS.contains(&v.as_ref()) {
            filter = Some(v.into_owned());
        } else if k == "inactive" && !v.is_empty() && v != "0" {
            inactive = true;
        }
    }
    (filter, inactive)
}

pub(crate) fn append_wb_view_from_referer(
    base_url: &str,
    allowed_hosts: &[String],
    headers: &HeaderMap,
) -> String {
    let (filter, inactive) = extract_referer_wb_view(allowed_hosts, headers);
    crate::web::urls::with_wb_view_query(base_url, filter.as_deref(), inactive)
}

pub(crate) fn wb_redirect(state: &AppState, headers: &HeaderMap, base_url: &str) -> Response {
    Redirect::to(&append_wb_view_from_referer(
        base_url,
        &state.allowed_hosts,
        headers,
    ))
    .into_response()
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

pub(crate) fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    fn norm(s: &str) -> &str {
        let t = s.trim();
        t.strip_prefix("W/").unwrap_or(t)
    }
    let target = norm(etag);
    if_none_match
        .split(',')
        .any(|part| part.trim() == "*" || norm(part) == target)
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

pub(crate) fn serve_pdf_file(
    path: &std::path::Path,
    req_headers: &HeaderMap,
    immutable_blob: bool,
) -> Response {
    let cache_ctrl = if immutable_blob {
        HeaderValue::from_static("private, max-age=3600")
    } else {
        HeaderValue::from_static("private, no-cache")
    };
    let etag = fs::metadata(path).ok().map(|md| {
        let (secs, nanos) = md
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        format!("W/\"{}-{}-{}\"", md.len(), secs, nanos)
    });
    if let Some(ref tag) = etag
        && req_headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|inm| etag_matches(inm, tag))
    {
        let mut hdrs = HeaderMap::new();
        hdrs.insert(header::CACHE_CONTROL, cache_ctrl);
        if let Ok(v) = HeaderValue::from_str(tag) {
            hdrs.insert(header::ETAG, v);
        }
        return (StatusCode::NOT_MODIFIED, hdrs).into_response();
    }
    match fs::read(path) {
        Ok(bytes) => {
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
            if let Some(ref tag) = etag
                && let Ok(v) = HeaderValue::from_str(tag)
            {
                hdrs.insert(header::ETAG, v);
            }
            (hdrs, bytes).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
