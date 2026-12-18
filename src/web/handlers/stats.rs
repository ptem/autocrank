use crate::audit::build_audit_report;
use crate::drivers::load_drivers;
use crate::merkle::evaluate_workspace;
use crate::web::http::{load_ws, require_default_thread_or_redirect, require_thread};
use crate::web::state::AppState;
use crate::web::views;
use axum::{
    extract::{Query, State},
    http::StatusCode,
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

pub async fn stats_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<StatsQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = match q.t.as_deref() {
        Some(slug) if ws.threads.contains_key(slug) => require_thread(&ws, slug)?,
        _ => require_default_thread_or_redirect(&ws)?,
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

    let html = tokio::task::spawn_blocking(move || {
        let ws_eval = evaluate_workspace(&ws);
        let drivers = load_drivers(&ws.root).unwrap_or_default();
        let thread_filter = if scope_thread_only {
            Some(td_slug.as_str())
        } else {
            None
        };
        let audit_report = build_audit_report(&ws, &ws_eval, &drivers, thread_filter).ok();
        let td = &ws.threads[&td_slug];
        views::render_stats_page(
            &ws,
            td,
            &ws_eval,
            audit_report.as_ref(),
            scope_thread_only,
            detailed_view,
            crate::web::state::PageChrome::local_edit(&csrf, sync_ind)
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
