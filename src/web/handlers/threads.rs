use crate::model::VerificationMode;
use crate::refactor::{reopen_thread, set_thread_parked, settle_thread, update_thread_exports};
use crate::web::http::{
    form_error_response, load_ws_cached, load_ws_cached_api, require_default_thread_or_redirect,
    require_thread, verify_mutation, wants_html,
};
use crate::web::state::AppState;
use crate::web::views;
use crate::workspace::{
    Workspace, create_thread_with_imports, is_valid_slug, slugify, unique_slug_in,
};
use axum::{
    Json,
    extract::{Form, Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct ProjectMapQuery {
    #[serde(default)]
    pub thread: Option<String>,
}

/// Full-page Project Map (`GET /graph/map`): headerless left-to-right thread dependency graph
/// with settled vs. active upstream edge styling and unified bottom Thread Inspector drawer.
pub async fn project_map_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProjectMapQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let td = match q.thread.as_deref().filter(|s| ws.threads.contains_key(*s)) {
        Some(t) => require_thread(ws, t)?,
        None => require_default_thread_or_redirect(ws)?,
    };
    let ws_eval = cw.eval().await;
    let chrome = state.page_chrome().await;
    let html = views::render_project_map_page(ws, td, &ws_eval, chrome);
    Ok(Html(html).into_response())
}

/// Read-only Thread Inspector bottom-drawer partial (`GET /t/{thread}/inspector-drawer`).
pub async fn thread_inspector_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let cw = load_ws_cached_api(&state).await?;
    let ws = &cw.ws;
    let _td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval().await;
    let html =
        views::render_thread_inspector_drawer(ws, &ws_eval, &thread, state.mode, &state.csrf_token);
    Ok(Html(html).into_response())
}

fn count_manuscript_slots_for_card(
    ws_root: &std::path::Path,
    thread: &str,
    card_id: &str,
) -> usize {
    let full_key = format!("{thread}/{card_id}");
    let Ok(list) = crate::manuscript::list_manuscripts(ws_root) else {
        return 0;
    };
    let mut count = 0usize;
    for summary in list {
        if let Ok(manifest) = crate::manuscript::load_paper_manifest(ws_root, &summary.slug) {
            for (_, card_key, _, _) in manifest.placed_cards() {
                if card_key == full_key {
                    count += 1;
                }
            }
        }
    }
    count
}

/// Card Studio Modal fragment (`GET /t/{thread}/c/{claim}/modal`).
pub async fn card_modal_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let cw = load_ws_cached_api(&state).await?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = cw.eval().await;
    let drivers = if state.mode.is_read_only() {
        None
    } else {
        crate::drivers::load_drivers(&state.root).ok()
    };
    let mut active_jobs = crate::web::types::CardModalActiveJobs::default();
    if !state.mode.is_read_only() {
        let ref_key = format!("{thread}/{claim}");
        let fid_key = format!("fidelity:{thread}/{claim}");
        let chk_prefix = format!("check:{thread}/{claim}/");
        if let Ok(active_refs) = state.active_referees.lock() {
            if let Some(info) = active_refs.get(&ref_key) {
                active_jobs.referee = Some(crate::web::types::ActiveCardJob {
                    cancellable: crate::web::state::is_job_cancellable(&state, &info.job_id),
                    job_id: info.job_id.clone(),
                    label: info.stage_code.clone(),
                });
            }
            if let Some(info) = active_refs.get(&fid_key) {
                active_jobs.fidelity = Some(crate::web::types::ActiveCardJob {
                    cancellable: crate::web::state::is_job_cancellable(&state, &info.job_id),
                    job_id: info.job_id.clone(),
                    label: info.stage_code.clone(),
                });
            }
        }
        if let Some(doc) = td.claims.get(&claim)
            && let Ok(active_map) = state.active_jobs.lock()
        {
            for ch in &doc.frontmatter.checks {
                let k = format!("{chk_prefix}{}", ch.id);
                if let Some(jid) = active_map.get(&k) {
                    active_jobs.checks.insert(ch.id.clone(), jid.clone());
                }
            }
        }
    }
    let auto_fid = cw.fidelity_auto_label(&thread, &claim).await;
    let default_referee_driver = if state.mode.is_read_only() {
        None
    } else {
        crate::settings::load_effective_settings(ws).default_referee_driver
    };
    let manuscript_slots = if state.mode.is_read_only() {
        0
    } else {
        count_manuscript_slots_for_card(&ws.root, &thread, &claim)
    };
    let html = views::render_card_modal_fragment(&views::CardModalRenderReq {
        ws,
        td,
        ws_eval: &ws_eval,
        card_id: &claim,
        mode: state.mode,
        drivers: drivers.as_ref(),
        default_referee_driver: default_referee_driver.as_deref(),
        active_jobs: &active_jobs,
        auto_fidelity_label: auto_fid.as_deref(),
        manuscript_slots,
    });
    Ok(Html(html).into_response())
}

#[derive(Deserialize)]
pub struct SettleThreadForm {
    csrf: String,
    #[serde(default)]
    allow_unrefereed: Option<String>,
}

pub async fn settle_thread_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<SettleThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let allow_unrefereed = matches!(
        form.allow_unrefereed.as_deref(),
        Some("1" | "true" | "on" | "yes")
    );
    let root = state.root.clone();
    let thread_for_job = thread.clone();
    let outcome = state
        .run_evidence_blocking(move || settle_thread(&root, &thread_for_job, allow_unrefereed))
        .await;
    state.invalidate_workspace_cache();
    match outcome {
        Ok(Ok(rep)) => {
            let msg = if rep.already_settled {
                format!("Thread `{thread}` is already settled.")
            } else {
                format!(
                    "Settled `{thread}` (locked {} statement(s)).",
                    rep.newly_locked
                )
            };
            Json(serde_json::json!({ "ok": true, "message": msg, "report": rep })).into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("settle task failed: {e}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ReopenThreadForm {
    csrf: String,
    #[serde(default)]
    unlock_statements: Option<String>,
}

pub async fn reopen_thread_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<ReopenThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let unlock = matches!(
        form.unlock_statements.as_deref(),
        Some("1" | "true" | "on" | "yes")
    );
    let root = state.root.clone();
    let thread_for_job = thread.clone();
    let outcome = state
        .run_evidence_blocking(move || reopen_thread(&root, &thread_for_job, unlock))
        .await;
    state.invalidate_workspace_cache();
    match outcome {
        Ok(Ok(rep)) => Json(serde_json::json!({
            "ok": true,
            "message": format!("Reopened `{thread}`."),
            "report": rep
        }))
        .into_response(),
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("reopen task failed: {e}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ParkThreadForm {
    csrf: String,
    #[serde(default)]
    parked: Option<String>,
}

pub async fn park_thread_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<ParkThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let parked = matches!(
        form.parked.as_deref(),
        Some("1" | "true" | "on" | "yes") | None
    );
    let root = state.root.clone();
    let thread_for_job = thread.clone();
    let outcome = state
        .run_evidence_blocking(move || set_thread_parked(&root, &thread_for_job, parked))
        .await;
    state.invalidate_workspace_cache();
    match outcome {
        Ok(Ok(())) => {
            let verb = if parked { "Parked" } else { "Unparked" };
            Json(serde_json::json!({ "ok": true, "message": format!("{verb} `{thread}`.") }))
                .into_response()
        }
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("park task failed: {e}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ToggleExportForm {
    csrf: String,
    card: String,
    #[serde(default)]
    action: String,
}

pub async fn toggle_thread_export_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<ToggleExportForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let remove = form.action.eq_ignore_ascii_case("remove");
    let root = state.root.clone();
    let thread_for_job = thread.clone();
    let card = form.card.clone();
    let outcome = state
        .run_evidence_blocking(move || {
            update_thread_exports(&root, &thread_for_job, std::slice::from_ref(&card), remove)
        })
        .await;
    state.invalidate_workspace_cache();
    match outcome {
        Ok(Ok(exports)) => Json(serde_json::json!({
            "ok": true,
            "exports": exports,
            "exported": !remove,
        }))
        .into_response(),
        Ok(Err(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": format!("export task failed: {e}") })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct NewThreadForm {
    csrf: String,
    title: String,
    mode: String,
    #[serde(default)]
    question: String,
    #[serde(default)]
    import_thread: String,
}

pub async fn new_thread_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let mode = VerificationMode::parse(&form.mode).unwrap_or(VerificationMode::Informal);
    let threads_dir = state.root.join("threads");
    let _ = fs::create_dir_all(&threads_dir);
    let slug = unique_slug_in(&threads_dir, &slugify(form.title.trim()), "");
    let q = if form.question.trim().is_empty() {
        "State the main research question for this thread."
    } else {
        form.question.trim()
    };
    let imports: Vec<String> = if form.import_thread.trim().is_empty() {
        Vec::new()
    } else {
        vec![form.import_thread.trim().to_string()]
    };
    match create_thread_with_imports(&state.root, &slug, form.title.trim(), q, mode, imports) {
        Ok(_) => Redirect::to(&format!("/t/{slug}/notes")).into_response(),
        Err(e) => {
            if wants_html(&headers)
                && let Ok(ws) = Workspace::load(&state.root)
                && let Some(first) = ws.threads.keys().next()
            {
                return form_error_response(
                    &headers,
                    &format!("/t/{first}"),
                    StatusCode::BAD_REQUEST,
                    e.to_string(),
                );
            }
            (StatusCode::BAD_REQUEST, e.to_string()).into_response()
        }
    }
}
