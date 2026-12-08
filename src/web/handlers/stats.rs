use crate::web::views;
use crate::web::{AppState, load_ws, require_default_thread, require_thread};
use axum::{
    extract::{Query, State},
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
        _ => require_default_thread(&ws)?,
    };
    let scope_thread_only = q
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("thread"));
    let detailed_view = q
        .detail
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case("full") || d.eq_ignore_ascii_case("detailed"));
    let html =
        views::render_stats_page(&ws, td, scope_thread_only, detailed_view, &state.csrf_token);
    Ok(Html(html).into_response())
}
