use super::library::{LibraryQuery, resolve_library_thread};
use crate::library::{
    SearchOptions, SearchTier, clear_source_scan_flags, hydrate_arxiv_source, hydrate_url_pdf,
    search_library_in_data_with_options,
};
use crate::web::http::{json_error, load_ws_api, load_ws_cached_api, verify_mutation};
use crate::web::state::AppState;
use crate::web::types::etag_matches;
use crate::workspace::is_valid_slug;
use axum::{
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct LibrarySearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `GET /api/library/state`: lightweight Library catalog snapshot with `ETag` caching so
/// unrelated card-proof edits return `304 Not Modified` on `/api/version` live-sync polls.
pub async fn library_state_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let cw = load_ws_cached_api(&state).await?;
    let td = resolve_library_thread(&cw.ws, q.t.as_deref(), false)?;
    let (etag, json_bytes) = cw
        .library_snapshot_json(&td.slug, state.mode)
        .await
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Thread not found"))?;

    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, v);
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| etag_matches(inm, &etag))
    {
        return Ok((StatusCode::NOT_MODIFIED, hdrs).into_response());
    }
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok((hdrs, json_bytes.to_vec()).into_response())
}

/// `GET /library/{source}/detail`: lazy per-source rich detail (pre-rendered KaTeX HTML for
/// excerpts, tracked transcript HTML, unpacked `.tex` theorem environments, and closest `.tex` diffs).
pub async fn library_source_detail_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
    headers: axum::http::HeaderMap,
) -> Result<Response, Response> {
    if source.starts_with('@') {
        return super::library_spools::library_spool_item_page_handler(
            State(state),
            AxPath((source, "detail".to_string())),
            Query(q),
            headers,
        )
        .await;
    }
    if !is_valid_slug(&source) {
        return Err(json_error(StatusCode::BAD_REQUEST, "Invalid source slug"));
    }
    let cw = load_ws_cached_api(&state).await?;
    if !cw.ws.library.index.sources.contains_key(&source) {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        ));
    }
    let td = resolve_library_thread(&cw.ws, q.t.as_deref(), false)?;
    let detail = cw.source_detail(&td.slug, &source, state.mode).await;
    let Some(detail) = detail else {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        ));
    };
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(detail.as_ref()),
    )
        .into_response())
}

/// `GET /api/library/search`: offline 5-tier search across metadata, excerpts, unpacked `.tex`,
/// tracked transcripts, and born-digital PDF page caches (with Unicode/LaTeX math normalization).
pub async fn library_search_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibrarySearchQuery>,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state).await?;
    let trimmed = q.q.trim().to_string();
    if trimmed.is_empty() {
        return Ok(axum::Json(crate::library::SearchReport::default()).into_response());
    }
    let tier = match q.tier.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match SearchTier::parse(raw) {
            Some(t) => Some(t),
            None => {
                return Err(json_error(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown search tier `{raw}`"),
                ));
            }
        },
        None => None,
    };
    let sources: Vec<String> = match q.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => {
            if !is_valid_slug(sid) {
                return Err(json_error(StatusCode::BAD_REQUEST, "Invalid source slug"));
            }
            vec![sid.to_string()]
        }
        None => Vec::new(),
    };
    let max_hits = q.limit.unwrap_or(50).clamp(1, 200);
    let root = state.root.clone();
    let lib = ws.library.clone();
    let report = tokio::task::spawn_blocking(move || {
        let opts = SearchOptions {
            sources,
            tier,
            per_source: None,
            offset: 0,
            max_hits,
        };
        search_library_in_data_with_options(&root, &lib, &trimmed, &opts)
    })
    .await
    .map_err(|e| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("search failed: {e}"),
        )
    })?;
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(report)).into_response())
}

/// `POST /library/{source}/clear-flags`: human-only LocalEdit gate clearing soft `scan_flags`.
pub async fn library_clear_flags_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&source) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid source slug");
    }
    let root = state.root.clone();
    let src_bg = source.clone();
    let res = tokio::task::spawn_blocking(move || clear_source_scan_flags(&root, &src_bg)).await;
    match res {
        Ok(Ok(cleared)) => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "cleared": cleared,
        }))
        .into_response(),
        Ok(Err(e)) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}

/// `POST /library/{source}/hydrate`: download a missing PDF/TeX blob strictly from the source's
/// registered `arxiv_id` or validated `pdf_url` in `library/index.toml` (never an open proxy).
pub async fn library_hydrate_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&source) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid source slug");
    }
    let ws = match load_ws_api(&state).await {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let Some(src) = ws.library.index.sources.get(&source).cloned() else {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        );
    };
    if src.arxiv_id.is_some() {
        match hydrate_arxiv_source(&state.root, &source, &src).await {
            Ok(()) => axum::Json(serde_json::json!({
                "ok": true,
                "source": source,
                "warning": serde_json::Value::Null,
            }))
            .into_response(),
            Err(e) => json_error(StatusCode::BAD_GATEWAY, e.to_string()),
        }
    } else if src.downloadable_pdf_url().is_some() {
        match hydrate_url_pdf(&state.root, &source, &src).await {
            Ok(warn) => axum::Json(serde_json::json!({
                "ok": true,
                "source": source,
                "warning": warn,
            }))
            .into_response(),
            Err(e) => json_error(StatusCode::BAD_GATEWAY, e.to_string()),
        }
    } else {
        json_error(
            StatusCode::BAD_REQUEST,
            format!(
                "Source `{source}` has no remote arXiv ID or PDF URL; attach a local file with `autocrank source attach {source} /path/to/file.pdf`."
            ),
        )
    }
}
