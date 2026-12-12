use super::FlashQuery;
use crate::drivers::load_drivers;
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::merkle::{compute_next_frontier, evaluate_workspace, sha256_bytes};
use crate::model::*;
use crate::referee::{
    FidelityExecOptions, FidelityExecResult, FidelityTarget, ManualRefereeSubchecks, PromptRole,
    RefereeExecOptions, RefereeExecResult, RefereePrep, compose_fidelity_prompt, compose_prompt,
    execute_fidelity_pass, execute_prepared_referee_pass, is_read_only_safe_git_ref,
    parse_referee_output_detailed, prepare_fidelity_pass, prepare_referee_pass,
    record_manual_referee_pass_with_subchecks,
};
use crate::runners::run_bound_check_with_lock;
use crate::web::views;
use crate::web::{
    ActiveJobInfo, AppState, append_job_line, form_error_response, html_partial_vary,
    is_job_running, is_partial_request, json_partial_vary, load_ws, load_ws_api,
    merge_conflict_api_response, next_job_id, register_job, require_default_thread, require_thread,
    save_err_response, save_ok_response, snapshot_active_referee_details, snapshot_active_referees,
    try_claim_active_job, verify_mutation, wants_html,
};
use crate::workspace::{
    DeadEndCardSpec, Workspace, create_card_with_seed, create_dead_end_card, create_thread,
    is_valid_slug, lock_card_statement, set_card_kind, set_claim_lifecycle, set_claim_priority,
    slugify, split_frontmatter, unique_slug_in, update_claim_link,
};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::sync::Arc;

struct ActiveRefGuard {
    state: Arc<AppState>,
    key: String,
    job_id: String,
}

impl Drop for ActiveRefGuard {
    fn drop(&mut self) {
        let mut guard = self
            .state
            .active_referees
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.get(&self.key).map(|j| j.job_id.as_str()) == Some(self.job_id.as_str()) {
            guard.remove(&self.key);
        }
    }
}

pub async fn index_redirect(State(state): State<Arc<AppState>>) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    if let Some(first) = ws.threads.keys().next() {
        Ok(Redirect::temporary(&format!("/t/{first}")).into_response())
    } else {
        Ok(Html("<h1>autocrank</h1><p>No threads found. Run <code>autocrank new-thread &lt;slug&gt;</code>.</p>").into_response())
    }
}

#[derive(Deserialize, Default)]
pub struct QueueQuery {
    filter: Option<String>,
    inactive: Option<String>,
    msg: Option<String>,
    err: Option<String>,
}

pub async fn thread_workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<QueueQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let filter = q.filter.as_deref().unwrap_or("all");
    let frontier_first = if filter == "frontier" {
        compute_next_frontier(&ws, &ws_eval, Some(&thread))
            .into_iter()
            .next()
            .map(|item| item.card)
    } else {
        None
    };
    let first_claim = frontier_first.as_deref().or_else(|| td.default_card_id());

    if is_partial_request(&headers)
        && let Some(cid) = first_claim.filter(|id| td.claims.contains_key(*id))
    {
        let panes = views::render_claim_panes(
            &ws,
            td,
            &ws_eval,
            &drivers,
            cid,
            None,
            None,
            None,
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(panes));
    }

    let chrome = state.page_chrome().await;
    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        first_claim,
        filter,
        q.inactive.is_some(),
        q.msg.as_deref(),
        q.err.as_deref(),
        None,
        chrome,
    );
    Ok(html_partial_vary(html))
}

pub async fn thread_graph_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = if state.mode.is_read_only() {
        None
    } else {
        Some(load_drivers(&state.root).unwrap_or_default())
    };
    let active_refs = if state.mode.is_read_only() {
        None
    } else {
        Some(snapshot_active_referees(&state))
    };
    let active_details = if state.mode.is_read_only() {
        None
    } else {
        Some(snapshot_active_referee_details(&state))
    };
    let swarm_snap = if state.mode.is_read_only() {
        None
    } else {
        state.swarm.snapshot()
    };
    let live = match (
        drivers.as_ref(),
        active_refs.as_ref(),
        active_details.as_ref(),
    ) {
        (Some(d), Some(r), Some(det)) => Some(views::GraphLiveControls {
            drivers: d,
            active_referees: r,
            active_details: det,
            swarm_snapshot: swarm_snap.as_ref(),
        }),
        _ => None,
    };
    let chrome = state.page_chrome().await;
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Thread(&thread),
        live,
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn workspace_graph_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = if state.mode.is_read_only() {
        None
    } else {
        Some(load_drivers(&state.root).unwrap_or_default())
    };
    let active_refs = if state.mode.is_read_only() {
        None
    } else {
        Some(snapshot_active_referees(&state))
    };
    let active_details = if state.mode.is_read_only() {
        None
    } else {
        Some(snapshot_active_referee_details(&state))
    };
    let swarm_snap = if state.mode.is_read_only() {
        None
    } else {
        state.swarm.snapshot()
    };
    let live = match (
        drivers.as_ref(),
        active_refs.as_ref(),
        active_details.as_ref(),
    ) {
        (Some(d), Some(r), Some(det)) => Some(views::GraphLiveControls {
            drivers: d,
            active_referees: r,
            active_details: det,
            swarm_snapshot: swarm_snap.as_ref(),
        }),
        _ => None,
    };
    let chrome = state.page_chrome().await;
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Workspace,
        live,
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn card_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_card_preview_drawer(&ws, td, &ws_eval, &claim);
    Ok(Html(html).into_response())
}

pub async fn card_signoff_modal_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_signoff_modal_fragment(
        &ws,
        &ws_eval,
        views::SignoffModalScope::Card {
            thread: &thread,
            card: &claim,
        },
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

pub async fn thread_signoff_modal_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let _td = require_thread(&ws, &thread)?;
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_signoff_modal_fragment(
        &ws,
        &ws_eval,
        views::SignoffModalScope::Thread(&thread),
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

pub async fn workspace_signoff_modal_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state)?;
    let ws_eval = evaluate_workspace(&ws);
    let html = views::render_signoff_modal_fragment(
        &ws,
        &ws_eval,
        views::SignoffModalScope::Workspace,
        state.mode,
        &state.csrf_token,
    );
    Ok(Html(html).into_response())
}

pub async fn referee_status_handler(State(state): State<Arc<AppState>>) -> Response {
    let running = snapshot_active_referees(&state);
    let raw_details = snapshot_active_referee_details(&state);
    let show_full = if raw_details.is_empty() {
        false
    } else {
        crate::settings::load_repo_settings(&state.root)
            .show_full_model_slugs
            .or_else(|| crate::settings::load_global_settings().show_full_model_slugs)
            .unwrap_or(false)
    };
    let details: std::collections::BTreeMap<String, serde_json::Value> = raw_details
        .into_iter()
        .map(|(k, info)| {
            let short_lbl = crate::settings::format_model_label(&info.model_raw, show_full);
            (
                k,
                serde_json::json!({
                    "job_id": info.job_id,
                    "stage_code": info.stage_code,
                    "label": short_lbl,
                    "full_label": info.model_raw,
                    "started_ms": info.started_ms,
                }),
            )
        })
        .collect();
    let body = serde_json::json!({ "running": running, "details": details }).to_string();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

pub async fn workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Query(q): Query<FlashQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            return Err(Redirect::to("/sync").into_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let active_job_id = if state.mode.is_read_only() {
        None
    } else {
        q.job.clone().or_else(|| {
            let key = format!("{thread}/{claim}");
            state
                .active_referees
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .map(|j| j.job_id.clone())
        })
    };
    if is_partial_request(&headers) && active_job_id.is_none() {
        let panes = views::render_claim_panes(
            &ws,
            td,
            &ws_eval,
            &drivers,
            &claim,
            q.msg.as_deref(),
            q.err.as_deref(),
            None,
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(panes));
    }
    let active_job = active_job_id
        .as_deref()
        .map(|jid| (jid, is_job_running(&state, jid)));
    let chrome = state.page_chrome().await;
    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        Some(&claim),
        q.filter.as_deref().unwrap_or("all"),
        q.inactive.is_some(),
        q.msg.as_deref(),
        q.err.as_deref(),
        active_job,
        chrome,
    );
    Ok(html_partial_vary(html))
}

pub async fn referee_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            return Err(merge_conflict_api_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    match compose_prompt(&ws, &thread, Some(&claim), PromptRole::Referee) {
        Ok(prompt) => Ok((
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            prompt,
        )
            .into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()),
    }
}

pub async fn context_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            return Err(merge_conflict_api_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    match compose_prompt(&ws, &thread, Some(&claim), PromptRole::Context) {
        Ok(prompt) => Ok((
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            prompt,
        )
            .into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()),
    }
}

#[derive(Deserialize, Default)]
pub struct FidelityPromptQuery {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub against: Option<String>,
}

fn format_web_fidelity_error(msg: &str) -> String {
    msg.replace(
        "; pass `--against <git-ref>` instead",
        ". Choose \"Specific git ref\" instead.",
    )
    .replace(
        "; pass `--against <git-ref>`",
        ". Edit the statement first, or choose \"Specific git ref\" to compare against a git revision.",
    )
}

fn parse_web_fidelity_target(
    mode: Option<&str>,
    against: Option<&str>,
    read_only: bool,
) -> Result<(FidelityTarget, usize), String> {
    let m = mode.unwrap_or("auto").trim().to_ascii_lowercase();
    let max_depth = if read_only { 10 } else { 50 };
    match m.as_str() {
        "" | "auto" => {
            if let Some(r) = against.map(str::trim).filter(|s| !s.is_empty()) {
                if read_only && !is_read_only_safe_git_ref(r) {
                    return Err(
                        "read-only mode allows only `HEAD` or `HEAD~1..=HEAD~10` for `against`"
                            .into(),
                    );
                }
                Ok((FidelityTarget::GitRef(r.to_string()), max_depth))
            } else {
                Ok((FidelityTarget::Auto, max_depth))
            }
        }
        "excerpt" => Ok((FidelityTarget::Excerpt, max_depth)),
        "git" => {
            let r = against
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "specify a git revision (e.g. HEAD~1 or commit SHA)".to_string())?;
            if read_only && !is_read_only_safe_git_ref(r) {
                return Err(
                    "read-only mode allows only `HEAD` or `HEAD~1..=HEAD~10` for `against`".into(),
                );
            }
            Ok((FidelityTarget::GitRef(r.to_string()), max_depth))
        }
        other => Err(format!(
            "invalid baseline mode `{other}` (expected auto | excerpt | git)"
        )),
    }
}

pub async fn fidelity_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Query(q): Query<FidelityPromptQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let (target, max_depth) = parse_web_fidelity_target(
        q.mode.as_deref(),
        q.against.as_deref(),
        state.mode.is_read_only(),
    )
    .map_err(|msg| (StatusCode::BAD_REQUEST, msg).into_response())?;

    let root = state.root.clone();
    let thread_s = thread.clone();
    let claim_s = claim.clone();
    let is_ro = state.mode.is_read_only();
    let res = tokio::task::spawn_blocking(move || -> Result<String, (StatusCode, String)> {
        let ws = Workspace::load(&root)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let Some(td) = ws.threads.get(&thread_s) else {
            return Err((
                StatusCode::NOT_FOUND,
                format!("Thread `{thread_s}` not found"),
            ));
        };
        if !td.claims.contains_key(&claim_s) {
            return Err((StatusCode::NOT_FOUND, "Card not found".into()));
        }
        compose_fidelity_prompt(&ws, &thread_s, &claim_s, &target, max_depth)
            .map(|(p, _)| p)
            .map_err(|e| {
                (
                    StatusCode::BAD_REQUEST,
                    format_web_fidelity_error(&e.to_string()),
                )
            })
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
            .into_response()
    })?;

    match res {
        Ok(prompt) => Ok((
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            prompt,
        )
            .into_response()),
        Err((StatusCode::NOT_FOUND | StatusCode::INTERNAL_SERVER_ERROR, _))
            if !is_ro && crate::git::is_git_merge_in_progress(&state.root) =>
        {
            Err(merge_conflict_api_response())
        }
        Err((code, msg)) => Err((code, msg).into_response()),
    }
}

pub async fn claim_diff_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Response {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let rel = format!("threads/{thread}/cards/{claim}.md");
    let claim_abs = state.root.join(&rel);
    if !claim_abs.is_file() {
        return (StatusCode::NOT_FOUND, "Claim file not found").into_response();
    }

    let run_git = |args: Vec<String>| {
        let root = state.root.clone();
        async move {
            tokio::process::Command::new("git")
                .args(&args)
                .current_dir(&root)
                .kill_on_drop(true)
                .output()
                .await
        }
    };

    let in_git = run_git(vec![
        "rev-parse".to_string(),
        "--is-inside-work-tree".to_string(),
    ])
    .await
    .is_ok_and(|o| o.status.success());
    if !in_git {
        return Html(
            r#"<div class="diff-meta">Not a git repository yet. Initialize git (<code>git init</code>) to inspect claim diffs here.</div>"#
                .to_string(),
        )
        .into_response();
    }

    let (heading, raw_diff) = match run_git(vec![
        "diff".to_string(),
        "HEAD".to_string(),
        "--".to_string(),
        rel.clone(),
    ])
    .await
    {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => (
            format!(
                "Uncommitted changes vs HEAD (<code>{}</code>)",
                escape_html(&rel)
            ),
            String::from_utf8_lossy(&o.stdout).to_string(),
        ),
        _ => match run_git(vec![
            "diff".to_string(),
            "HEAD~1".to_string(),
            "HEAD".to_string(),
            "--".to_string(),
            rel.clone(),
        ])
        .await
        {
            Ok(o) if o.status.success() && !o.stdout.is_empty() => (
                format!(
                    "Last commit diff (<code>HEAD~1..HEAD</code> on <code>{}</code>)",
                    escape_html(&rel)
                ),
                String::from_utf8_lossy(&o.stdout).to_string(),
            ),
            _ => (
                format!(
                    "No uncommitted or recent git changes on <code>{}</code>.",
                    escape_html(&rel)
                ),
                String::new(),
            ),
        },
    };

    if raw_diff.is_empty() {
        return Html(format!(r#"<div class="diff-meta">{heading}</div>"#)).into_response();
    }

    let mut lines_html = String::new();
    for line in raw_diff.lines() {
        let cls = if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            "diff-line muted"
        } else if line.starts_with("@@") {
            "diff-line diff-hunk"
        } else if line.starts_with('+') {
            "diff-line diff-add"
        } else if line.starts_with('-') {
            "diff-line diff-del"
        } else {
            "diff-line"
        };
        lines_html.push_str(&format!(
            r#"<div class="{cls}">{}</div>"#,
            escape_html(line)
        ));
    }

    Html(format!(
        r#"<div class="diff-meta">{heading}</div><div class="diff-view">{lines_html}</div>"#
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct LockStatementForm {
    csrf: String,
    #[serde(default)]
    op: String,
}

pub async fn lock_statement_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<LockStatementForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or card slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let unlock = form.op.trim().eq_ignore_ascii_case("unlock");
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let res = tokio::task::spawn_blocking(move || {
        lock_card_statement(&ws, &thread_bg, &claim_bg, unlock)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
            .into_response()
    })?;
    match res {
        Ok(Some(_)) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20locked")).into_response(),
        ),
        Ok(None) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20unlocked"))
                .into_response(),
        ),
        Err(e) => Err(form_error_response(
            &headers,
            &format!("/t/{thread}/c/{claim}"),
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct SetLifecycleForm {
    csrf: String,
    lifecycle: String,
}

pub async fn set_claim_lifecycle_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SetLifecycleForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let card_url = format!("/t/{thread}/c/{claim}");
    let Some(lc) = Lifecycle::parse(&form.lifecycle) else {
        return form_error_response(
            &headers,
            &card_url,
            StatusCode::BAD_REQUEST,
            format!("Invalid lifecycle `{}`", form.lifecycle.trim()),
        );
    };
    match set_claim_lifecycle(&state.root, &thread, &claim, lc) {
        Ok(()) => {
            let extra = if lc == Lifecycle::Active {
                ""
            } else {
                "&inactive=1"
            };
            Redirect::to(&format!(
                "/t/{thread}/c/{claim}?msg=Lifecycle%20updated{extra}"
            ))
            .into_response()
        }
        Err(e) => form_error_response(&headers, &card_url, StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SetPriorityForm {
    csrf: String,
    priority: String,
}

pub async fn set_priority_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SetPriorityForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let Some(prio) = CardPriority::parse(&form.priority) else {
        let err_enc = crate::web::percent_encode_query(&format!(
            "Invalid priority `{}`",
            form.priority.trim()
        ));
        return Redirect::to(&format!("/t/{thread}/c/{claim}?err={err_enc}")).into_response();
    };
    match set_claim_priority(&state.root, &thread, &claim, prio) {
        Ok(()) => {
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Priority%20updated")).into_response()
        }
        Err(e) => {
            let err_enc = crate::web::percent_encode_query(&e.to_string());
            Redirect::to(&format!("/t/{thread}/c/{claim}?err={err_enc}")).into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct SetCardKindForm {
    csrf: String,
    kind: String,
    #[serde(default)]
    force: Option<String>,
}

pub async fn set_card_kind_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SetCardKindForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let Some(new_kind) = CardKind::parse(&form.kind) else {
        let err_enc =
            crate::web::percent_encode_query(&format!("Invalid card kind `{}`", form.kind.trim()));
        return Redirect::to(&format!("/t/{thread}/c/{claim}?err={err_enc}")).into_response();
    };
    let force = form
        .force
        .as_deref()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "on" | "yes"));
    let _guard = state.evidence_lock.lock().await;
    match set_card_kind(&state.root, &thread, &claim, new_kind, force) {
        Ok(out) => {
            let mut msg = if out.changed {
                format!("Kind updated: {} -> {}", out.old_kind, out.new_kind)
            } else {
                format!("Kind unchanged ({})", out.new_kind)
            };
            if out.changed
                && out.new_kind == CardKind::DeadEnd
                && let Ok(ws_after) = Workspace::load(&state.root)
            {
                let dep_cnt = crate::graph::count_direct_card_uses(&ws_after, &thread, &claim);
                if dep_cnt > 0 {
                    msg.push_str(&format!(
                        " ({dep_cnt} active downstream card{} now blocked on this DEAD card)",
                        if dep_cnt == 1 { "" } else { "s" }
                    ));
                }
            }
            let msg_enc = crate::web::percent_encode_query(&msg);
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg={msg_enc}")).into_response()
        }
        Err(e) => {
            let err_enc = crate::web::percent_encode_query(&e.to_string());
            Redirect::to(&format!("/t/{thread}/c/{claim}?err={err_enc}")).into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct NewClaimForm {
    csrf: String,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    kind: String,
    title: String,
    #[serde(default)]
    seed_body: String,
    #[serde(default)]
    source_note: String,
}

pub async fn new_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<NewClaimForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let thread_url = format!("/t/{thread}");
    let kind = if form.kind.trim().is_empty() {
        CardKind::Claim
    } else {
        match CardKind::parse(&form.kind) {
            Some(k) => k,
            None => {
                return form_error_response(
                    &headers,
                    &thread_url,
                    StatusCode::BAD_REQUEST,
                    "Invalid card kind",
                );
            }
        }
    };
    let seed = (!form.seed_body.trim().is_empty()).then_some(form.seed_body.as_str());
    let src_note = (!form.source_note.trim().is_empty()).then_some(form.source_note.as_str());
    match create_card_with_seed(
        &state.root,
        &thread,
        form.title.trim(),
        kind,
        form.slug.as_deref(),
        seed,
        src_note,
    ) {
        Ok((slug, _)) => Redirect::to(&format!("/t/{thread}/c/{slug}")).into_response(),
        Err(e) => {
            if let Some(sn) = src_note {
                let err_clipped: String = e.to_string().chars().take(280).collect();
                let err_enc = crate::web::percent_encode_query(&err_clipped);
                let safe_note = !sn.contains('/')
                    && !sn.contains('\\')
                    && !sn.contains("..")
                    && !sn.contains('`')
                    && !sn.bytes().any(|b| b < 0x20 || b == 0x7f);
                let url = if safe_note {
                    format!(
                        "/t/{thread}/notes?file={}&err={err_enc}",
                        crate::web::percent_encode_query(sn)
                    )
                } else {
                    format!("/t/{thread}/notes?err={err_enc}")
                };
                return Redirect::to(&url).into_response();
            }
            form_error_response(
                &headers,
                &thread_url,
                StatusCode::BAD_REQUEST,
                e.to_string(),
            )
        }
    }
}

#[derive(Deserialize)]
pub struct NewDeadEndForm {
    csrf: String,
    title: String,
    #[serde(default)]
    source_card: String,
    #[serde(default)]
    relation: String,
    #[serde(default)]
    approach: String,
    #[serde(default)]
    obstruction: String,
    #[serde(default)]
    revisit_when: String,
}

pub async fn new_dead_end_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<NewDeadEndForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let src = form.source_card.trim();
    let back_url = if !src.is_empty() && is_valid_slug(src) {
        format!("/t/{thread}/c/{src}")
    } else {
        format!("/t/{thread}")
    };
    let title = form.title.trim();
    if title.is_empty() {
        return form_error_response(
            &headers,
            &back_url,
            StatusCode::BAD_REQUEST,
            "Dead-end title cannot be empty",
        );
    }
    let mut deps = Vec::new();
    let mut targets = Vec::new();
    if !src.is_empty() {
        if !is_valid_slug(src) {
            return form_error_response(
                &headers,
                &back_url,
                StatusCode::BAD_REQUEST,
                "Invalid source card slug",
            );
        }
        match form.relation.trim() {
            "dep" => deps.push(src.to_string()),
            "thread" => {}
            _ => targets.push(src.to_string()),
        }
    }
    let rev = form.revisit_when.trim();
    let revisit_opt = if rev.is_empty() { None } else { Some(rev) };
    match create_dead_end_card(
        &state.root,
        &thread,
        DeadEndCardSpec {
            title,
            approach: form.approach.trim(),
            obstruction: form.obstruction.trim(),
            revisit_when: revisit_opt,
            deps,
            targets,
            explicit_slug: None,
            notes: None,
        },
    ) {
        Ok((slug, _)) => {
            Redirect::to(&format!("/t/{thread}/c/{slug}?msg=Dead%20end%20logged")).into_response()
        }
        Err(e) => form_error_response(&headers, &back_url, StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct RunRefereeForm {
    csrf: String,
    driver: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    effort: String,
}

pub async fn run_referee_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RunRefereeForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let wants_async = headers
        .get("x-autocrank-async")
        .and_then(|v| v.to_str().ok())
        == Some("1");
    let driver_name = form.driver.trim().to_string();
    if driver_name.is_empty() {
        if wants_async {
            return (StatusCode::BAD_REQUEST, "Missing referee driver").into_response();
        }
        return form_error_response(
            &headers,
            &format!("/t/{thread}/c/{claim}"),
            StatusCode::BAD_REQUEST,
            "Missing referee driver",
        );
    }
    let card_key = format!("{thread}/{claim}");
    let new_job_id = next_job_id("ref");
    let model_override = form.model.trim();
    let model_raw = if !model_override.is_empty() {
        model_override.to_string()
    } else if !driver_name.is_empty() {
        driver_name.clone()
    } else {
        "referee".to_string()
    };
    let next_pass_num = Workspace::load(&state.root)
        .ok()
        .and_then(|ws| {
            let ws_eval = evaluate_workspace(&ws);
            let st = ws_eval.card(&thread, &claim)?;
            let td = ws.threads.get(&thread)?;
            let ev = td.evidence.get(&claim)?;
            let n = ev
                .all_referee_passes()
                .into_iter()
                .filter(|p| st.matches_receipt_hash(&p.claim_hash))
                .count();
            Some(n + 1)
        })
        .unwrap_or(1);
    let stage_code = if next_pass_num > 1 {
        format!("REF {next_pass_num}")
    } else {
        "REF".to_string()
    };
    let existing_job = {
        let mut active = state
            .active_referees
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = active.get(&card_key) {
            Some(existing.job_id.clone())
        } else {
            active.insert(
                card_key.clone(),
                ActiveJobInfo::new(new_job_id.clone(), stage_code, model_raw),
            );
            None
        }
    };
    if let Some(existing_job_id) = existing_job {
        if wants_async {
            let body = serde_json::json!({
                "job_id": existing_job_id,
                "key": card_key,
                "already_running": true,
            })
            .to_string();
            return ([(header::CONTENT_TYPE, "application/json")], body).into_response();
        }
        return Redirect::to(&format!("/t/{thread}/c/{claim}?job={existing_job_id}"))
            .into_response();
    }

    let job_id = new_job_id;
    let active_guard = ActiveRefGuard {
        state: Arc::clone(&state),
        key: card_key.clone(),
        job_id: job_id.clone(),
    };
    let job_guard = register_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[referee] starting fresh-context pass via `{driver_name}` on `{thread}/{claim}` ..."
        ),
    );

    let state_bg = state;
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let driver_bg = driver_name;
    let model_bg = {
        let m = form.model.trim();
        if m.is_empty() {
            None
        } else {
            Some(m.to_string())
        }
    };
    let effort_bg = EffortLevel::parse(&form.effort);
    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] workspace load: {e:#}"));
                return;
            }
        };
        let prepared = match prepare_referee_pass(
            &ws,
            &thread_bg,
            &claim_bg,
            false,
            Some(&state_bg.evidence_lock),
        )
        .await
        {
            Ok(RefereePrep::BlockedByPrecheck {
                snapshot, precheck, ..
            }) => {
                for w in &precheck.warnings {
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!("[precheck:warn:{}] {}", w.code, w.message),
                    );
                }
                for b in &precheck.blockers {
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!("[precheck:blocker:{}] {}", b.code, b.message),
                    );
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[done] verdict=GAP (blocked by pre-check on {})",
                        snapshot.short_hash
                    ),
                );
                return;
            }
            Ok(RefereePrep::Ready(p)) => {
                for w in &p.precheck.warnings {
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!("[precheck:warn:{}] {}", w.code, w.message),
                    );
                }
                p
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}"));
                return;
            }
        };

        let drivers = match load_drivers(&state_bg.root) {
            Ok(d) => d,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] drivers load: {e:#}"));
                return;
            }
        };
        let Some(drv) = drivers.drivers.get(&driver_bg).cloned() else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown driver `{driver_bg}`"),
            );
            return;
        };
        let eff_settings = crate::settings::load_effective_settings(&ws);
        let eff_level = effort_bg.unwrap_or(eff_settings.default_referee_effort);
        let (ref_tx, mut ref_rx) = tokio::sync::broadcast::channel::<String>(256);
        let state_stream = Arc::clone(&state_bg);
        let jid_stream = jid_bg.clone();
        let stream_pump = tokio::spawn(async move {
            loop {
                match ref_rx.recv().await {
                    Ok(line) => append_job_line(&state_stream, &jid_stream, line),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let exec_opts = RefereeExecOptions {
            ws_root: &state_bg.root,
            ledger_root: &state_bg.root,
            driver_name: &driver_bg,
            driver: &drv,
            model: model_bg,
            effort: eff_level,
            step_timeout: Some(std::time::Duration::from_secs(900)),
            log_tx: Some(&ref_tx),
            cancel_rx: None,
            evidence_lock: Some(&state_bg.evidence_lock),
        };
        let ref_res = execute_prepared_referee_pass(&prepared, &exec_opts).await;
        drop(ref_tx);
        let _ = stream_pump.await;
        match ref_res {
            Ok(RefereeExecResult::Completed(out)) => {
                for w in &out.invocation.warnings {
                    append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                }
                let short = &out.snapshot.short_hash;
                if out.skipped_clobber {
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!(
                            "[warn] card changed to a newer revision with existing referee receipt(s) while pass ran on {short}; preserved newer receipt(s) in .evidence/"
                        ),
                    );
                } else if out.changed_during_run {
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!(
                            "[warn] card changed while referee ran; recorded {} against audited hash {short} (now Stale)",
                            out.verdict
                        ),
                    );
                }
                let pass_note = if out.pass_count > 1 {
                    format!(
                        " (governing={} across {} passes)",
                        out.governing_verdict, out.pass_count
                    )
                } else {
                    String::new()
                };
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[referee] verdict={} bound to {short}{pass_note} [effort={eff_level}, {}ms]",
                        out.verdict, out.invocation.wall_ms
                    ),
                );
                for line in out.notes.lines().take(25) {
                    append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[done] verdict={}", out.verdict),
                );
            }
            Ok(RefereeExecResult::Cancelled) => {
                append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] driver failed: {e:#}"));
            }
        }
    });

    if wants_async {
        let body = serde_json::json!({
            "job_id": job_id,
            "key": card_key,
            "already_running": false,
        })
        .to_string();
        return ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    }
    Redirect::to(&format!("/t/{thread}/c/{claim}?job={job_id}")).into_response()
}

#[derive(Deserialize)]
pub struct RunFidelityForm {
    csrf: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    against: String,
    #[serde(default)]
    driver: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    effort: String,
}

pub async fn run_fidelity_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RunFidelityForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let (target, max_depth) =
        match parse_web_fidelity_target(Some(&form.mode), Some(&form.against), false) {
            Ok(v) => v,
            Err(msg) => {
                let encoded = crate::web::percent_encode_query(&msg);
                return Redirect::to(&format!("/t/{thread}/c/{claim}?err={encoded}"))
                    .into_response();
            }
        };

    let ws_init = match load_ws(&state) {
        Ok(w) => w,
        Err(e) => return e,
    };
    let td = match require_thread(&ws_init, &thread) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !td.claims.contains_key(&claim) {
        return (StatusCode::NOT_FOUND, "Card not found").into_response();
    }
    let eff_init = crate::settings::load_effective_settings(&ws_init);
    let driver_name = if form.driver.trim().is_empty() {
        eff_init
            .default_referee_driver
            .unwrap_or_else(|| "claude-code".into())
    } else {
        form.driver.trim().to_string()
    };
    let model_raw = if form.model.trim().is_empty() {
        None
    } else {
        Some(form.model.trim().to_string())
    };
    let effort_bg = EffortLevel::parse(&form.effort);

    let fid_key = format!("fidelity:{thread}/{claim}");
    let new_job_id = next_job_id("fid");
    let existing_job = {
        let mut active = state
            .active_referees
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = active.get(&fid_key) {
            Some(existing.job_id.clone())
        } else {
            active.insert(
                fid_key.clone(),
                ActiveJobInfo::new(
                    new_job_id.clone(),
                    "FID".into(),
                    model_raw.clone().unwrap_or_else(|| driver_name.clone()),
                ),
            );
            None
        }
    };
    if let Some(existing_job_id) = existing_job {
        return Redirect::to(&format!("/t/{thread}/c/{claim}?job={existing_job_id}"))
            .into_response();
    }

    let job_id = new_job_id;
    let active_guard = ActiveRefGuard {
        state: Arc::clone(&state),
        key: fid_key,
        job_id: job_id.clone(),
    };
    let job_guard = register_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[fidelity] starting blind statement-fidelity check via `{driver_name}` on `{thread}/{claim}` ..."
        ),
    );

    let state_bg = state;
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let driver_bg = driver_name;
    let model_bg = model_raw;
    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        let root_prep = state_bg.root.clone();
        let thread_prep = thread_bg.clone();
        let claim_prep = claim_bg.clone();
        let prepared = match tokio::task::spawn_blocking(move || {
            let ws = Workspace::load(&root_prep)?;
            prepare_fidelity_pass(&ws, &thread_prep, &claim_prep, &target, max_depth)
        })
        .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[error] {}", format_web_fidelity_error(&format!("{e:#}"))),
                );
                return;
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] prep task failed: {e}"));
                return;
            }
        };
        append_job_line(
            &state_bg,
            &jid_bg,
            format!(
                "[fidelity] comparing baseline `{}` ...",
                prepared.baseline.label
            ),
        );

        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] workspace load: {e:#}"));
                return;
            }
        };
        let drivers = match load_drivers(&state_bg.root) {
            Ok(d) => d,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] drivers.toml: {e:#}"));
                return;
            }
        };
        let Some(drv) = drivers.drivers.get(&driver_bg).cloned() else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown driver `{driver_bg}`"),
            );
            return;
        };
        let eff_settings = crate::settings::load_effective_settings(&ws);
        let eff_level = effort_bg.unwrap_or(eff_settings.default_referee_effort);
        let (fid_tx, mut fid_rx) = tokio::sync::broadcast::channel::<String>(256);
        let state_stream = Arc::clone(&state_bg);
        let jid_stream = jid_bg.clone();
        let stream_pump = tokio::spawn(async move {
            loop {
                match fid_rx.recv().await {
                    Ok(line) => append_job_line(&state_stream, &jid_stream, line),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let exec_opts = FidelityExecOptions {
            ws_root: &state_bg.root,
            ledger_root: &state_bg.root,
            driver_name: &driver_bg,
            driver: &drv,
            model: model_bg,
            effort: eff_level,
            step_timeout: Some(std::time::Duration::from_secs(300)),
            log_tx: Some(&fid_tx),
            cancel_rx: None,
            evidence_lock: Some(&state_bg.evidence_lock),
            persist_evidence: true,
        };
        let res = execute_fidelity_pass(&prepared, &exec_opts).await;
        drop(fid_tx);
        let _ = stream_pump.await;
        match res {
            Ok(FidelityExecResult::Completed(out)) => {
                for w in &out.invocation.warnings {
                    append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[fidelity] verdict={} against `{}` [effort={eff_level}, {}ms]",
                        out.verdict, out.baseline.label, out.invocation.wall_ms
                    ),
                );
                for line in out.notes.lines().take(25) {
                    append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[done] fidelity={}", out.verdict),
                );
            }
            Ok(FidelityExecResult::Cancelled) => {
                append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            }
            Err(e) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[error] fidelity check failed: {e:#}"),
                );
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/c/{claim}?job={job_id}")).into_response()
}

#[derive(Deserialize)]
pub struct SaveClaimForm {
    csrf: String,
    expected_sha256: String,
    raw_text: String,
}

pub async fn save_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<SaveClaimForm>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return save_err_response(&headers, code, msg);
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return save_err_response(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid thread or claim slug",
        );
    }
    // Validate frontmatter BEFORE writing to disk!
    if let Err(e) = split_frontmatter(&form.raw_text) {
        return save_err_response(
            &headers,
            StatusCode::BAD_REQUEST,
            format!("Refusing to save invalid claim frontmatter: {e}"),
        );
    }
    let path = state
        .root
        .join("threads")
        .join(&thread)
        .join("cards")
        .join(format!("{claim}.md"));
    if !path.is_file() {
        return save_err_response(
            &headers,
            StatusCode::NOT_FOUND,
            "Claim file not found (it may have been deleted or renamed).",
        );
    }
    let existing = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return save_err_response(&headers, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    };
    let cur_sha = sha256_bytes(&existing);
    if cur_sha != form.expected_sha256 {
        return save_err_response(
            &headers,
            StatusCode::CONFLICT,
            "File changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.",
        );
    }
    let normalized = form.raw_text.replace("\r\n", "\n");
    if let Err(e) = crate::workspace::atomic_write_bytes(&path, normalized.as_bytes()) {
        return save_err_response(&headers, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    save_ok_response(&headers, &format!("/t/{thread}/c/{claim}?msg=Saved"))
}

#[derive(Deserialize)]
pub struct PreviewForm {
    raw_text: String,
}

pub async fn preview_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<PreviewForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    let ws = Workspace::load(&state.root).ok();
    match split_frontmatter(&form.raw_text) {
        Ok((_, body)) => {
            let html = match ws.as_ref() {
                Some(w) => render_markdown_in_workspace(&body, w, &thread),
                None => render_markdown_with_math(&body),
            };
            Html(format!(r#"<div class="prose">{html}</div>"#)).into_response()
        }
        Err(e) => Html(format!(
            r#"<div class="alert error">Frontmatter parse error: {}</div>"#,
            escape_html(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn preview_md_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<PreviewForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    let html = match Workspace::load(&state.root) {
        Ok(w) => render_markdown_in_workspace(&form.raw_text, &w, &thread),
        Err(_) => render_markdown_with_math(&form.raw_text),
    };
    Html(html).into_response()
}

pub async fn preview_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<PreviewForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, None) {
        return e.into_response();
    }
    let ws = Workspace::load(&state.root).ok();
    match crate::library::split_excerpt_frontmatter(&form.raw_text) {
        Ok((_, body)) => {
            let html = match ws.as_ref() {
                Some(w) => render_markdown_in_workspace(&body, w, &thread),
                None => render_markdown_with_math(&body),
            };
            Html(html).into_response()
        }
        Err(e) => Html(format!(
            r#"<div class="alert error">Frontmatter parse error: {}</div>"#,
            escape_html(&e.to_string())
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct RunCheckForm {
    csrf: String,
    check_id: String,
}

pub async fn run_check_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RunCheckForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let job_id = next_job_id("check");
    let active_key = format!("check:{thread}/{claim}/{}", form.check_id);
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => {
            return Redirect::to(&format!("/t/{thread}/c/{claim}?job={existing_job_id}"))
                .into_response();
        }
    };
    let job_guard = register_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[check] starting `{}` on `{thread}/{claim}` ...",
            form.check_id
        ),
    );

    let state_bg = state;
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let check_bg = form.check_id;
    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[error] workspace load failed: {e:#}"),
                );
                return;
            }
        };
        let is_dead_end = ws
            .threads
            .get(&thread_bg)
            .and_then(|t| t.claims.get(&claim_bg))
            .is_some_and(|c| c.frontmatter.kind == CardKind::DeadEnd);
        match run_bound_check_with_lock(
            &ws,
            &thread_bg,
            &claim_bg,
            &check_bg,
            Some(&state_bg.evidence_lock),
        )
        .await
        {
            Ok(rec) => {
                let status_lbl = if is_dead_end && rec.kind == CheckKind::Falsification {
                    if !rec.passed { "CX WITNESS" } else { "NO CX" }
                } else if rec.passed {
                    "PASS"
                } else {
                    "FAIL"
                };
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[check] {status_lbl} ({}) exit={} {}ms",
                        rec.kind.label(),
                        rec.exit_code,
                        rec.duration_ms
                    ),
                );
                if let Some(ref ax) = rec.lean_axioms {
                    append_job_line(&state_bg, &jid_bg, format!("[lean] axioms: {ax:?}"));
                }
                if let Some(ref sig) = rec.lean_signature {
                    append_job_line(&state_bg, &jid_bg, format!("[lean] signature: {sig}"));
                }
                if !rec.stdout_tail.trim().is_empty() {
                    for line in rec.stdout_tail.trim().lines().take(25) {
                        append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                    }
                }
                if !rec.stderr_tail.trim().is_empty() {
                    for line in rec.stderr_tail.trim().lines().take(20) {
                        append_job_line(&state_bg, &jid_bg, format!("  [stderr] {line}"));
                    }
                }
                append_job_line(&state_bg, &jid_bg, format!("[done] passed={}", rec.passed));
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}"));
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/c/{claim}?job={job_id}")).into_response()
}

#[derive(Deserialize)]
pub struct RecordRefereeForm {
    csrf: String,
    verdict: String,
    reviewer: String,
    notes: String,
}

pub async fn record_referee_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<RecordRefereeForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let card_url = format!("/t/{thread}/c/{claim}");
    let (verdict, notes, proof_audit, check_audit, excerpt_coverage) =
        if form.verdict.eq_ignore_ascii_case("AUTO") {
            let p = parse_referee_output_detailed(&form.notes).map_err(|e| {
                form_error_response(&headers, &card_url, StatusCode::BAD_REQUEST, e.to_string())
            })?;
            (
                p.verdict,
                p.notes,
                p.proof_audit,
                p.check_audit,
                p.excerpt_coverage,
            )
        } else {
            let Some(v) = RefereeVerdict::parse(&form.verdict) else {
                return Err(form_error_response(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    "Invalid verdict",
                ));
            };
            let trimmed = form.notes.trim().to_string();
            if v == RefereeVerdict::Abstain && trimmed.is_empty() {
                return Err(form_error_response(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    "An ABSTAIN verdict requires a concrete written reason.",
                ));
            }
            (v, trimmed, None, None, None)
        };

    record_manual_referee_pass_with_subchecks(
        &ws,
        &thread,
        &claim,
        verdict,
        form.reviewer.trim().to_string(),
        notes,
        ManualRefereeSubchecks {
            proof_audit,
            check_audit,
            excerpt_coverage,
        },
    )
    .map_err(|e| {
        form_error_response(
            &headers,
            &card_url,
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        )
    })?;
    Ok(Redirect::to(&format!(
        "/t/{thread}/c/{claim}?msg=Referee%20verdict%20recorded"
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct VerifyForm {
    csrf: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    waive_gap: Option<String>,
}

pub async fn verify_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<VerifyForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let _guard = state.evidence_lock.lock().await;
    let ws = load_ws(&state)?;
    let waive_gap = form
        .waive_gap
        .as_deref()
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let note_bg = form.note;
    let card_url = format!("/t/{thread}/c/{claim}");
    let out = tokio::task::spawn_blocking(move || {
        crate::workspace::record_human_signoff(&ws, &thread_bg, &claim_bg, &note_bg, waive_gap)
    })
    .await
    .map_err(|e| {
        form_error_response(
            &headers,
            &card_url,
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
    })?
    .map_err(|err| match err {
        crate::workspace::HumanSignoffError::NotFound(m) => {
            (StatusCode::NOT_FOUND, m).into_response()
        }
        crate::workspace::HumanSignoffError::Validation(m) => {
            form_error_response(&headers, &card_url, StatusCode::BAD_REQUEST, m)
        }
        crate::workspace::HumanSignoffError::Conflict(m) => {
            form_error_response(&headers, &card_url, StatusCode::CONFLICT, m)
        }
        crate::workspace::HumanSignoffError::Internal(e) => form_error_response(
            &headers,
            &card_url,
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ),
    })?;
    let msg = if out.waived_gap {
        "Human%20sign-off%20recorded%20(referee%20gap%20waived)"
    } else {
        "Human%20sign-off%20recorded"
    };
    Ok(Redirect::to(&format!("/t/{thread}/c/{claim}?msg={msg}")).into_response())
}

#[derive(Deserialize)]
pub struct NewThreadForm {
    csrf: String,
    title: String,
    mode: String,
    #[serde(default)]
    question: String,
}

pub async fn new_thread_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewThreadForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let mode = VerificationMode::parse(&form.mode).unwrap_or(VerificationMode::Hybrid);
    let threads_dir = state.root.join("threads");
    let _ = fs::create_dir_all(&threads_dir);
    let slug = unique_slug_in(&threads_dir, &slugify(form.title.trim()), "");
    let q = if form.question.trim().is_empty() {
        "State the main research question for this thread."
    } else {
        form.question.trim()
    };
    match create_thread(&state.root, &slug, form.title.trim(), q, mode) {
        Ok(_) => Redirect::to(&format!("/t/{slug}")).into_response(),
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

#[derive(Deserialize)]
pub struct UpdateLinkForm {
    csrf: String,
    #[serde(default)]
    field: String,
    #[serde(default)]
    value: String,
    /// Optional unified `"<field>:<value>"` selector from the single `+ Link premise` picker.
    #[serde(default)]
    packed: Option<String>,
    op: String,
}

pub async fn update_claim_links_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Form(form): Form<UpdateLinkForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let (field, value) = match form.packed.as_deref().and_then(|p| p.split_once(':')) {
        Some((f, v)) => (f, v),
        None => (form.field.as_str(), form.value.as_str()),
    };
    let add = form.op != "remove";
    match update_claim_link(&state.root, &thread, &claim, field, value, add) {
        Ok(_) => Redirect::to(&format!("/t/{thread}/c/{claim}")).into_response(),
        Err(e) => form_error_response(
            &headers,
            &format!("/t/{thread}/c/{claim}"),
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ),
    }
}
