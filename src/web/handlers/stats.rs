use crate::audit::render_audit_markdown;
use crate::web::http::{load_ws_cached, require_default_thread_or_redirect, require_thread};
use crate::web::state::AppState;
use crate::web::views;
use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct StatsQuery {
    pub t: Option<String>,
    pub scope: Option<String>,
    pub detail: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct StatsAuditQuery {
    pub t: Option<String>,
    pub scope: Option<String>,
    pub format: Option<String>,
}

pub async fn stats_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<StatsQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let td = match q.t.as_deref() {
        Some(slug) if cw.ws.threads.contains_key(slug) => require_thread(&cw.ws, slug)?,
        _ => require_default_thread_or_redirect(&cw.ws)?,
    };
    let td_slug = td.slug.clone();
    let scope_thread_only = q
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("thread"));
    let detailed_view = q
        .detail
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("full") || d.eq_ignore_ascii_case("detailed"));
    let csrf = state.csrf_token.clone();
    let sync_ind = state.sync_indicator().await;
    let swarm_strip = state.swarm_strip_summary();

    let ws_eval = cw.eval().await;
    let thread_filter = scope_thread_only.then(|| td_slug.clone());
    let audit_report = cw.audit_report(thread_filter).await.ok();
    let html = tokio::task::spawn_blocking(move || {
        let ws = &cw.ws;
        let td = &ws.threads[&td_slug];
        views::render_stats_page(
            ws,
            td,
            &ws_eval,
            audit_report.as_deref(),
            scope_thread_only,
            detailed_view,
            crate::web::types::PageChrome::local_edit(&csrf, sync_ind)
                .with_swarm_strip(swarm_strip),
        )
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("stats task failed: {e}"),
        )
            .into_response()
    })?;

    Ok(Html(html).into_response())
}

/// `GET /api/stats/audit?format=md|json&t=<thread>&scope=all|thread`: lazy-serve the full
/// Merkle-bound audit report for the `/stats` Copy buttons so `/stats` HTML stays lightweight.
pub async fn stats_audit_export_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<StatsAuditQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let td = match q.t.as_deref() {
        Some(slug) if cw.ws.threads.contains_key(slug) => require_thread(&cw.ws, slug)?,
        _ => require_default_thread_or_redirect(&cw.ws)?,
    };
    let scope_thread_only = q
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("thread"));
    let thread_filter = scope_thread_only.then(|| td.slug.clone());
    let rep = cw.audit_report(thread_filter).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::web::http::internal_err_msg(&state, e, "Failed to build audit report"),
        )
            .into_response()
    })?;
    let fmt = q
        .format
        .as_deref()
        .map(str::trim)
        .unwrap_or("md")
        .to_ascii_lowercase();
    match fmt.as_str() {
        "json" => {
            let body = serde_json::to_string_pretty(rep.as_ref()).unwrap_or_else(|_| "{}".into());
            Ok((
                [
                    (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                body,
            )
                .into_response())
        }
        "md" | "markdown" => {
            let body = render_audit_markdown(rep.as_ref());
            Ok((
                [
                    (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                body,
            )
                .into_response())
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            "Unsupported format (expected md or json)",
        )
            .into_response()),
    }
}
