use crate::model::{RouteEntry, RouteStatus};
use crate::web::views;
use crate::web::{AppState, load_ws, require_thread, verify_mutation};
use crate::workspace::{add_route, update_route};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct RoutesQuery {
    msg: Option<String>,
}

pub async fn routes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<RoutesQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    Ok(Html(views::render_routes_page(
        &ws,
        td,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct AddRouteForm {
    csrf: String,
    title: String,
    status: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    obstacle: String,
    #[serde(default)]
    revisit_when: String,
    #[serde(default)]
    claims: String,
}

pub async fn add_route_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<AddRouteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let Some(status) = RouteStatus::from_str(&form.status) else {
        return (StatusCode::BAD_REQUEST, "Invalid route status").into_response();
    };
    let claims: Vec<String> = form
        .claims
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let entry = RouteEntry {
        title: form.title.trim().to_string(),
        status,
        summary: form.summary.trim().to_string(),
        obstacle: form.obstacle.trim().to_string(),
        revisit_when: form.revisit_when.trim().to_string(),
        claims,
        updated_at: None,
    };
    match add_route(&state.root, &thread, None, entry) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/routes?msg=Route%20added")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct UpdateRouteForm {
    csrf: String,
    route_id: String,
    status: String,
    #[serde(default)]
    obstacle: String,
    #[serde(default)]
    revisit_when: String,
}

pub async fn update_route_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<UpdateRouteForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let Some(status) = RouteStatus::from_str(&form.status) else {
        return (StatusCode::BAD_REQUEST, "Invalid route status").into_response();
    };
    match update_route(
        &state.root,
        &thread,
        &form.route_id,
        status,
        None,
        Some(&form.obstacle),
        Some(&form.revisit_when),
    ) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/routes?msg=Route%20updated")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}
