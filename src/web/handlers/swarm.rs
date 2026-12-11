use crate::drivers::{apply_cooldowns_to_catalog, load_drivers, probe_driver_catalog};
use crate::merkle::{check_card_cookable, evaluate_workspace};
use crate::model::EffortLevel;
use crate::swarm::{
    SwarmConfig, SwarmTarget, commit_workspace_changes_for_swarm, inspect_git_preflight,
    inspect_targets_env_preflight,
};
use crate::web::{AppState, verify_mutation};
use crate::workspace::{Workspace, is_valid_slug};
use axum::{
    Json,
    extract::{Path as AxPath, Query, State},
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
    pub second_opinion_driver: Option<String>,
    #[serde(default)]
    pub second_opinion_model: Option<String>,
    #[serde(default)]
    pub second_opinion_effort: Option<String>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub step_timeout_mins: Option<u64>,
    #[serde(default)]
    pub concurrency: Option<usize>,
    #[serde(default)]
    pub auto_land: Option<bool>,
    #[serde(default)]
    pub allow_unattended: bool,
}

pub async fn start_swarm_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StartSwarmRequest>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }

    let (def_dev_effort, def_ref_effort, mut allow_unattended_workers) =
        match crate::workspace::Workspace::load(&state.root) {
            Ok(ws) => {
                let eff = crate::settings::load_effective_settings(&ws);
                (
                    eff.default_dev_effort,
                    eff.default_referee_effort,
                    eff.allow_unattended_workers,
                )
            }
            Err(_) => (EffortLevel::High, EffortLevel::High, false),
        };
    if !allow_unattended_workers && req.allow_unattended {
        if let Err(e) = crate::settings::grant_repo_unattended_workers(&state.root) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(
                    serde_json::json!({ "error": format!("failed saving worker consent: {e:#}") }),
                ),
            )
                .into_response();
        }
        allow_unattended_workers = true;
    }
    if !allow_unattended_workers
        && let Ok(drivers_cfg) = load_drivers(&state.root)
        && let Some(dev_cfg) = drivers_cfg.drivers.get(&req.dev_driver)
        && let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_cfg)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!("Unattended worker permissions have not been granted for this workspace (`{flag_desc}`). Check the consent box in the Swarm dialog or enable it in Settings.")
            })),
        )
            .into_response();
    }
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
    let second_opinion_driver = req
        .second_opinion_driver
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let second_opinion_model = req
        .second_opinion_model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let second_opinion_effort = match req
        .second_opinion_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match EffortLevel::parse(raw) {
            Some(eff) => Some(eff),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!("Invalid second_opinion_effort `{raw}` (expected low | medium | high | max).")
                    })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    if second_opinion_driver.is_none()
        && (second_opinion_model.is_some() || second_opinion_effort.is_some())
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "second_opinion_model and second_opinion_effort require second_opinion_driver."
            })),
        )
            .into_response();
    }

    let cfg = SwarmConfig {
        targets: req.targets,
        dev_driver: req.dev_driver,
        referee_driver: req.referee_driver,
        dev_model: req
            .dev_model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        referee_model: req
            .referee_model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        dev_effort,
        referee_effort,
        second_opinion_driver,
        second_opinion_model,
        second_opinion_effort,
        max_steps_per_card: req.max_steps.unwrap_or(3).clamp(1, 12),
        step_timeout_secs: req.step_timeout_mins.unwrap_or(10).clamp(1, 60) * 60,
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

#[derive(Deserialize, Default)]
pub struct PreflightQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

pub async fn swarm_preflight_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreflightQuery>,
) -> Response {
    let force_refresh = matches!(q.refresh.as_deref(), Some("1" | "true" | "yes"));
    let ws = match Workspace::load(&state.root) {
        Ok(w) => w,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("workspace load failed: {e:#}") })),
            )
                .into_response();
        }
    };
    let ws_eval = evaluate_workspace(&ws);
    let mut cookable_targets: Vec<(String, String)> = Vec::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            if check_card_cookable(&ws, &ws_eval, t_slug, c_id).is_ok() {
                cookable_targets.push((t_slug.clone(), c_id.clone()));
            }
        }
    }
    let env = inspect_targets_env_preflight(&ws, &cookable_targets);
    let git = inspect_git_preflight(&ws, &cookable_targets).await;

    let cooldowns = state.swarm.active_cooldowns_map();
    let cached_drivers = if !force_refresh {
        state
            .swarm
            .cached_driver_catalog(std::time::Duration::from_secs(60))
    } else {
        None
    };

    let drivers = if let Some(mut entries) = cached_drivers {
        apply_cooldowns_to_catalog(&mut entries, &cooldowns);
        entries
    } else {
        let drivers_cfg = load_drivers(&state.root).unwrap_or_default();
        let probed = probe_driver_catalog(&state.root, &drivers_cfg, &cooldowns).await;
        state.swarm.store_driver_catalog(probed.clone());
        probed
    };

    let eff = crate::settings::load_effective_settings(&ws);
    let body = serde_json::json!({
        "env": env,
        "git": git,
        "drivers": drivers,
        "has_cooldowns": !cooldowns.is_empty(),
        "allow_unattended_workers": eff.allow_unattended_workers,
    })
    .to_string();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

pub async fn swarm_clear_cooldowns_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    state.swarm.clear_cooldowns();
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

pub async fn swarm_commit_workspace_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    match commit_workspace_changes_for_swarm(&state.root, &state.sync_lock, &state.swarm).await {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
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
        .land_card(
            &state.root,
            &state.sync_lock,
            &state.evidence_lock,
            &run_id,
            &thread,
            &card,
        )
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

#[derive(Deserialize, Default)]
pub struct SwarmFidelityReq {
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

pub async fn swarm_fidelity_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
    body: Option<Json<SwarmFidelityReq>>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response();
    }
    let req = body.map(|Json(v)| v).unwrap_or_default();
    let effort = match req
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match EffortLevel::parse(raw) {
            Some(e) => Some(e),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": format!("invalid effort `{raw}`") })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    match state
        .swarm
        .check_card_fidelity(
            &state.root,
            &run_id,
            &thread,
            &card,
            req.driver,
            req.model,
            effort,
        )
        .await
    {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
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
        loop {
            match rx.recv().await {
                Ok(line) => {
                    if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let note = format!("[stream] ... skipped {skipped} log line(s) ...");
                    if mpsc_tx.send(Ok(Event::default().data(note))).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(mpsc_rx));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}
