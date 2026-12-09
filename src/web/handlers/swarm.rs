use crate::model::EffortLevel;
use crate::swarm::{SwarmConfig, SwarmTarget};
use crate::web::{AppState, verify_mutation};
use crate::workspace::is_valid_slug;
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_core::Stream;
use serde::Deserialize;
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::ReceiverStream;

#[derive(Deserialize)]
pub struct StartSwarmRequest {
    pub targets: Vec<SwarmTarget>,
    pub dev_driver: String,
    pub referee_driver: String,
    #[serde(default)]
    pub dev_model: Option<String>,
    #[serde(default)]
    pub referee_model: Option<String>,
    #[serde(default)]
    pub dev_effort: Option<String>,
    #[serde(default)]
    pub referee_effort: Option<String>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub concurrency: Option<usize>,
    #[serde(default)]
    pub auto_land: Option<bool>,
}

pub async fn start_swarm_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartSwarmRequest>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }

    let (def_dev_effort, def_ref_effort) = match crate::workspace::Workspace::load(&state.root) {
        Ok(ws) => {
            let eff = crate::settings::load_effective_settings(&ws);
            (eff.default_dev_effort, eff.default_referee_effort)
        }
        Err(_) => (EffortLevel::High, EffortLevel::High),
    };
    let dev_effort = req
        .dev_effort
        .as_deref()
        .and_then(EffortLevel::parse)
        .unwrap_or(def_dev_effort);
    let referee_effort = req
        .referee_effort
        .as_deref()
        .and_then(EffortLevel::parse)
        .unwrap_or(def_ref_effort);

    let cfg = SwarmConfig {
        targets: req.targets,
        dev_driver: req.dev_driver,
        referee_driver: req.referee_driver,
        dev_model: req.dev_model.filter(|s| !s.trim().is_empty()),
        referee_model: req.referee_model.filter(|s| !s.trim().is_empty()),
        dev_effort,
        referee_effort,
        max_steps_per_card: req.max_steps.unwrap_or(3).clamp(1, 12),
        step_timeout_secs: 600,
        concurrency: req.concurrency.unwrap_or(3).clamp(1, 4),
        auto_land: req.auto_land.unwrap_or(true),
    };

    match state
        .swarm
        .start_wave(state.root.clone(), Arc::clone(&state.sync_lock), cfg)
        .await
    {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn swarm_status_handler(State(state): State<Arc<AppState>>) -> Response {
    let body = serde_json::json!({ "run": state.swarm.snapshot() }).to_string();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

pub async fn swarm_cancel_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(run_id): AxPath<String>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    match state.swarm.cancel(&run_id) {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn swarm_dismiss_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    match state.swarm.dismiss() {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn swarm_land_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response();
    }
    match state
        .swarm
        .land_card(&state.root, &state.sync_lock, &run_id, &thread, &card)
        .await
    {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": e.to_string(),
                "run": state.swarm.snapshot(),
            })),
        )
            .into_response(),
    }
}

pub async fn swarm_discard_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response();
    }
    match state
        .swarm
        .discard_card(&state.root, &state.sync_lock, &run_id, &thread, &card)
        .await
    {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn swarm_stream_handler(
    State(state): State<Arc<AppState>>,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
) -> Response {
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response();
    }
    let Some((history, mut rx, is_done)) = state.swarm.subscribe_card_logs(&run_id, &thread, &card)
    else {
        return (StatusCode::NOT_FOUND, "Swarm card stream not found").into_response();
    };

    let (mpsc_tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        for line in history {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                return;
            }
        }
        if is_done {
            return;
        }
        while let Ok(line) = rx.recv().await {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                break;
            }
        }
    });

    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(mpsc_rx));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}
