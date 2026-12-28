use crate::drivers::{apply_cooldowns_to_catalog, probe_driver_catalog};
use crate::frontier::check_card_cookable;
use crate::model::EffortLevel;
use crate::swarm::{
    SwarmConfig, SwarmTarget, commit_workspace_changes_with_message, inspect_git_preflight,
    inspect_targets_env_preflight,
};
use crate::web::http::{json_error, load_ws_cached_api, verify_mutation_json};
use crate::web::state::AppState;
use crate::workspace::is_valid_slug;
use axum::{
    Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;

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
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }

    let ws = match crate::web::http::load_ws_json(&state).await {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    let eff = crate::settings::load_effective_settings(&ws);
    let (def_dev_effort, def_ref_effort) = (eff.default_dev_effort, eff.default_referee_effort);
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
        .start_wave(
            state.root.clone(),
            Arc::clone(&state.sync_lock),
            Arc::clone(&state.evidence_lock),
            cfg,
            req.allow_unattended,
        )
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
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let mut cookable_targets: Vec<(String, String)> = Vec::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            if check_card_cookable(ws, &ws_eval, t_slug, c_id).is_ok() {
                cookable_targets.push((t_slug.clone(), c_id.clone()));
            }
        }
    }
    let env = inspect_targets_env_preflight(ws, &cookable_targets);
    let git = inspect_git_preflight(ws, &cookable_targets).await;

    let cooldowns = state.swarm.active_cooldowns_map();
    let cached_drivers = if !force_refresh {
        state
            .swarm
            .cached_driver_catalog(std::time::Duration::from_secs(60))
    } else {
        None
    };

    let eff = crate::settings::load_effective_settings(ws);
    let allow_api_billing = eff.effective_allow_api_billing(false);
    let drivers = if let Some(mut entries) = cached_drivers {
        apply_cooldowns_to_catalog(&mut entries, &cooldowns);
        entries
    } else {
        let drivers_cfg = cw.drivers().await;
        let ledger_entries = crate::ledger::load_run_ledger(&state.root, None);
        let probed = probe_driver_catalog(
            &state.root,
            &drivers_cfg,
            &cooldowns,
            &ledger_entries,
            allow_api_billing,
        )
        .await;
        state.swarm.store_driver_catalog(probed.clone());
        probed
    };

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
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    state.swarm.clear_cooldowns();
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

pub async fn swarm_commit_workspace_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    let state_bg = Arc::clone(&state);
    match state
        .run_detached(async move {
            commit_workspace_changes_with_message(
                &state_bg.root,
                &state_bg.sync_lock,
                Some(&state_bg.evidence_lock),
                &state_bg.swarm,
                None,
            )
            .await
        })
        .await
    {
        Ok(Ok(outcome)) => (StatusCode::OK, Json(outcome)).into_response(),
        Ok(Err(e)) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}

pub async fn swarm_cancel_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(run_id): AxPath<String>,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    match state.swarm.cancel(&run_id) {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn swarm_dismiss_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    match state.swarm.dismiss() {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn swarm_land_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid thread or card slug");
    }
    let state_bg = Arc::clone(&state);
    match state
        .run_detached(async move {
            state_bg
                .swarm
                .land_card(
                    &state_bg.root,
                    &state_bg.sync_lock,
                    &state_bg.evidence_lock,
                    &run_id,
                    &thread,
                    &card,
                )
                .await
        })
        .await
    {
        Ok(Ok(snap)) => (StatusCode::OK, Json(snap)).into_response(),
        Ok(Err(e)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": e.to_string(),
                "run": state.swarm.snapshot(),
            })),
        )
            .into_response(),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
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
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid thread or card slug");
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
            crate::swarm::FidelityOverride {
                driver: req.driver,
                model: req.model,
                effort,
            },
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
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid thread or card slug");
    }
    let state_bg = Arc::clone(&state);
    match state
        .run_detached(async move {
            state_bg
                .swarm
                .discard_card(&state_bg.root, &state_bg.sync_lock, &run_id, &thread, &card)
                .await
        })
        .await
    {
        Ok(Ok(snap)) => (StatusCode::OK, Json(snap)).into_response(),
        Ok(Err(e)) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}

pub async fn swarm_stream_handler(
    State(state): State<Arc<AppState>>,
    AxPath((run_id, thread, card)): AxPath<(String, String, String)>,
) -> Response {
    if !is_valid_slug(&thread) || !is_valid_slug(&card) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response();
    }
    let Some((history, rx_opt, is_done)) = state.swarm.subscribe_card_logs(&run_id, &thread, &card)
    else {
        return (StatusCode::NOT_FOUND, "Cook card stream not found").into_response();
    };
    super::jobs::stream_broadcast_logs(history, rx_opt, is_done, state.shutdown_rx())
}
