use super::FlashQuery;
use crate::drivers::load_drivers;
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::merkle::{compute_next_frontier, evaluate_workspace, sha256_bytes};
use crate::model::*;
use crate::referee::{
    FidelityTarget, PromptRole, compose_fidelity_prompt, compose_prompt, is_read_only_safe_git_ref,
};
use crate::web::views;
use crate::web::{
    AppState, form_error_response, html_partial_vary, is_job_running, is_partial_request,
    json_partial_vary, load_ws, load_ws_api, merge_conflict_api_response, require_default_thread,
    require_thread, save_err_response, save_ok_response, snapshot_active_referee_details,
    snapshot_active_referees, verify_mutation, wants_html,
};
use crate::workspace::{
    CardLinkField, DeadEndCardSpec, Workspace, create_card_with_seed, create_dead_end_card,
    create_thread, is_valid_slug, lock_card_statement, set_card_kind, set_claim_lifecycle,
    set_claim_priority, slugify, split_frontmatter, unique_slug_in, update_claim_link,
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

async fn render_graph_for_scope(
    state: &AppState,
    thread: Option<&str>,
) -> Result<Response, Response> {
    let ws = load_ws(state)?;
    let (td, scope) = match thread {
        Some(t) => (require_thread(&ws, t)?, crate::graph::GraphScope::Thread(t)),
        None => (
            require_default_thread(&ws)?,
            crate::graph::GraphScope::Workspace,
        ),
    };
    let ws_eval = evaluate_workspace(&ws);
    let (drivers, active_refs, active_details, swarm_snap) = if state.mode.is_read_only() {
        (None, None, None, None)
    } else {
        (
            Some(load_drivers(&state.root).unwrap_or_default()),
            Some(snapshot_active_referees(state)),
            Some(snapshot_active_referee_details(state)),
            state.swarm.snapshot(),
        )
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
    let html = views::render_graph_page(&ws, td, &ws_eval, scope, live, chrome);
    Ok(Html(html).into_response())
}

pub async fn thread_graph_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    render_graph_for_scope(&state, Some(&thread)).await
}

pub async fn workspace_graph_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Response, Response> {
    render_graph_for_scope(&state, None).await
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

fn render_card_prompt(
    state: &AppState,
    thread: &str,
    claim: &str,
    role: PromptRole,
) -> Result<Response, Response> {
    if !is_valid_slug(thread) || !is_valid_slug(claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(state)?;
    let td = require_thread(&ws, thread)?;
    if !td.claims.contains_key(claim) {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            return Err(merge_conflict_api_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    match compose_prompt(&ws, thread, Some(claim), role) {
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

pub async fn referee_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    render_card_prompt(&state, &thread, &claim, PromptRole::Referee)
}

pub async fn context_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    render_card_prompt(&state, &thread, &claim, PromptRole::Context)
}

#[derive(Deserialize, Default)]
pub struct FidelityPromptQuery {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub against: Option<String>,
}

pub(super) fn format_web_fidelity_error(msg: &str) -> String {
    msg.replace(
        "; pass `--against <git-ref>` instead",
        ". Choose \"Specific git ref\" instead.",
    )
    .replace(
        "; pass `--against <git-ref>`",
        ". Edit the statement first, or choose \"Specific git ref\" to compare against a git revision.",
    )
}

pub(super) fn parse_web_fidelity_target(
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
        return Html(views::render_claim_diff_fragment(
            r#"Not a git repository yet. Initialize git (<code>git init</code>) to inspect claim diffs here."#,
            "",
        ))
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

    Html(views::render_claim_diff_fragment(&heading, &raw_diff)).into_response()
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
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    let (field_raw, value) = match form.packed.as_deref().and_then(|p| p.split_once(':')) {
        Some((f, v)) => (f, v),
        None => (form.field.as_str(), form.value.as_str()),
    };
    let field = match CardLinkField::parse(field_raw) {
        Ok(f) => f,
        Err(e) => {
            return form_error_response(
                &headers,
                &format!("/t/{thread}/c/{claim}"),
                StatusCode::BAD_REQUEST,
                e.to_string(),
            );
        }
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
