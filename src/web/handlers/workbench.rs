use super::FlashQuery;
use crate::drivers::{
    DriverRole, InvokeOptions, PromptRole, compose_prompt, invoke_referee_with_retry_streaming,
    load_drivers, parse_referee_output,
};
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::merkle::{
    compute_next_frontier, current_check_file_hashes, evaluate_workspace, sha256_bytes,
};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::runners::run_bound_check;
use crate::web::views;
use crate::web::{
    ActiveJobInfo, AppState, append_job_line, html_partial_vary, is_partial_request,
    json_partial_vary, load_ws, register_job, require_default_thread, require_thread,
    snapshot_active_referee_details, snapshot_active_referees, verify_mutation,
};
use crate::workspace::{
    Workspace, create_card_from_title, create_thread, is_valid_slug, lock_card_statement,
    set_claim_lifecycle, slugify, split_frontmatter, unique_slug_in, update_claim_link,
};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::Utc;
use serde::Deserialize;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static REF_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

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
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(panes));
    }

    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        first_claim,
        filter,
        q.inactive.is_some(),
        None,
        None,
        state.mode,
        &state.csrf_token,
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
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Thread(&thread),
        live,
        state.mode,
        &state.csrf_token,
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
    let html = views::render_graph_page(
        &ws,
        td,
        &ws_eval,
        crate::graph::GraphScope::Workspace,
        live,
        state.mode,
        &state.csrf_token,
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
    let ws = load_ws(&state)?;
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
    let ws = load_ws(&state)?;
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
    let ws = load_ws(&state)?;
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
    let ws = load_ws(&state)?;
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
    let show_full = Workspace::load(&state.root)
        .map(|ws| crate::settings::load_effective_settings(&ws).show_full_model_slugs)
        .unwrap_or(false);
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
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            return Err(Redirect::temporary("/sync").into_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    if is_partial_request(&headers) && q.job.is_none() {
        let panes = views::render_claim_panes(
            &ws,
            td,
            &ws_eval,
            &drivers,
            &claim,
            q.msg.as_deref(),
            None,
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(panes));
    }
    let html = views::render_claim_workbench(
        &ws,
        td,
        &ws_eval,
        &drivers,
        Some(&claim),
        q.filter.as_deref().unwrap_or("all"),
        q.inactive.is_some(),
        q.msg.as_deref(),
        q.job.as_deref(),
        state.mode,
        &state.csrf_token,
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
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            return Err(Redirect::temporary("/sync").into_response());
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
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && state.root.join(".git/MERGE_HEAD").is_file() {
            return Err(Redirect::temporary("/sync").into_response());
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

    let git_out = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&state.root)
            .output()
    };

    let in_git = git_out(&["rev-parse", "--is-inside-work-tree"]).is_ok_and(|o| o.status.success());
    if !in_git {
        return Html(
            r#"<div class="diff-meta">Not a git repository yet. Initialize git (<code>git init</code>) to inspect claim diffs here.</div>"#
                .to_string(),
        )
        .into_response();
    }

    let (heading, raw_diff) = match git_out(&["diff", "HEAD", "--", &rel]) {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => (
            format!(
                "Uncommitted changes vs HEAD (<code>{}</code>)",
                escape_html(&rel)
            ),
            String::from_utf8_lossy(&o.stdout).to_string(),
        ),
        _ => match git_out(&["diff", "HEAD~1", "HEAD", "--", &rel]) {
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
    match lock_card_statement(&ws, &thread, &claim, unlock) {
        Ok(Some(_)) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20locked")).into_response(),
        ),
        Ok(None) => Ok(
            Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Statement%20unlocked"))
                .into_response(),
        ),
        Err(e) => Err((StatusCode::BAD_REQUEST, e.to_string()).into_response()),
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
    let Some(lc) = Lifecycle::parse(&form.lifecycle) else {
        return (
            StatusCode::BAD_REQUEST,
            format!("Invalid lifecycle `{}`", form.lifecycle.trim()),
        )
            .into_response();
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
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    let kind = if form.kind.trim().is_empty() {
        CardKind::Claim
    } else {
        match CardKind::parse(&form.kind) {
            Some(k) => k,
            None => return (StatusCode::BAD_REQUEST, "Invalid card kind").into_response(),
        }
    };
    match create_card_from_title(
        &state.root,
        &thread,
        form.title.trim(),
        kind,
        form.slug.as_deref(),
    ) {
        Ok((slug, _)) => Redirect::to(&format!("/t/{thread}/c/{slug}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    if wants_async && driver_name.is_empty() {
        return (StatusCode::BAD_REQUEST, "Missing referee driver").into_response();
    }
    let card_key = format!("{thread}/{claim}");
    let seq = REF_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    let new_job_id = format!("ref-{}-{seq}", Utc::now().timestamp_millis());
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
    let _tx = register_job(&state, job_id.clone());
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
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] workspace load: {e:#}"));
                return;
            }
        };
        let Some(td) = ws.threads.get(&thread_bg) else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown thread `{thread_bg}`"),
            );
            return;
        };
        let ws_eval_pre = evaluate_workspace(&ws);
        let eval_pre = &ws_eval_pre.threads[&thread_bg];
        let pre = run_referee_prechecks(&ws, td, eval_pre, &claim_bg);
        let check_hashes_pre = td
            .claims
            .get(&claim_bg)
            .map(|doc| current_check_file_hashes(td, doc))
            .unwrap_or_default();
        for w in &pre.warnings {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[precheck:warn:{}] {}", w.code, w.message),
            );
        }
        if pre.has_blockers() {
            let notes = pre.format_blocker_notes();
            for b in &pre.blockers {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[precheck:blocker:{}] {}", b.code, b.message),
                );
            }
            let _guard = state_bg.evidence_lock.lock().await;
            if let Some(st) = eval_pre.states.get(&claim_bg) {
                let mut ev = td.evidence.get(&claim_bg).cloned().unwrap_or_default();
                ev.record_referee_pass_with_legacy(
                    RefereeRecord {
                        verdict: RefereeVerdict::Gap,
                        claim_hash: st.merkle_hash.clone(),
                        reviewer: "precheck:deterministic".into(),
                        driver: None,
                        model: None,
                        effort: None,
                        notes,
                        recorded_at: Utc::now(),
                        check_file_hashes: check_hashes_pre,
                    },
                    st.legacy_merkle_hash.as_deref(),
                );
                if let Err(e) = ws.save_evidence(&thread_bg, &claim_bg, &ev) {
                    append_job_line(&state_bg, &jid_bg, format!("[error] save evidence: {e:#}"));
                    return;
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[done] verdict=GAP (blocked by pre-check on {})",
                        st.short_hash
                    ),
                );
            }
            return;
        }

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
        let Some(prompt_merkle_hash) = eval_pre
            .states
            .get(&claim_bg)
            .map(|st| st.merkle_hash.clone())
        else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown card `{thread_bg}/{claim_bg}`"),
            );
            return;
        };
        let prompt = match compose_prompt(&ws, &thread_bg, Some(&claim_bg), PromptRole::Referee) {
            Ok(p) => p,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] prompt build: {e:#}"));
                return;
            }
        };
        let eff_settings = crate::settings::load_effective_settings(&ws);
        let eff_level = effort_bg.unwrap_or(eff_settings.default_referee_effort);
        let invoke_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: model_bg.clone(),
            effort: Some(eff_level),
            no_session_persistence: true,
            cook_worker: true,
        };
        let (ref_tx, mut ref_rx) = tokio::sync::broadcast::channel::<String>(256);
        let state_stream = state_bg.clone();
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
        let ref_res = invoke_referee_with_retry_streaming(
            &drv,
            &prompt,
            &state_bg.root,
            &invoke_opts,
            Some(&ref_tx),
            None,
        )
        .await;
        drop(ref_tx);
        let _ = stream_pump.await;
        match ref_res {
            Ok((verdict, notes, inv)) => {
                for w in &inv.warnings {
                    append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                }
                let verdict_str = verdict.to_string();
                let ledger_entry = crate::ledger::build_ledger_entry(
                    "referee",
                    "referee",
                    &thread_bg,
                    Some(&claim_bg),
                    Some(&prompt_merkle_hash),
                    Some(&prompt_merkle_hash),
                    &driver_bg,
                    Some(eff_level.as_str()),
                    &verdict_str,
                    &inv,
                );
                crate::ledger::record_run_ledger_best_effort(&state_bg.root, &ledger_entry);
                let _guard = state_bg.evidence_lock.lock().await;
                let ws_now = match Workspace::load(&state_bg.root) {
                    Ok(w) => w,
                    Err(e) => {
                        append_job_line(&state_bg, &jid_bg, format!("[error] reload: {e:#}"));
                        return;
                    }
                };
                if let Some(td) = ws_now.threads.get(&thread_bg) {
                    let ws_eval_now = evaluate_workspace(&ws_now);
                    let eval = &ws_eval_now.threads[&thread_bg];
                    let changed_during_run = eval
                        .states
                        .get(&claim_bg)
                        .is_some_and(|st| st.merkle_hash != prompt_merkle_hash);
                    let legacy_now = eval
                        .states
                        .get(&claim_bg)
                        .and_then(|st| st.legacy_merkle_hash.as_deref());
                    let mut ev = td.evidence.get(&claim_bg).cloned().unwrap_or_default();
                    ev.record_referee_pass_with_legacy(
                        RefereeRecord {
                            verdict,
                            claim_hash: prompt_merkle_hash.clone(),
                            reviewer: format!("driver:{driver_bg}"),
                            driver: Some(driver_bg.clone()),
                            model: inv.model.clone().or_else(|| model_bg.clone()),
                            effort: Some(eff_level.as_str().to_string()),
                            notes: notes.clone(),
                            recorded_at: Utc::now(),
                            check_file_hashes: check_hashes_pre,
                        },
                        legacy_now,
                    );
                    if let Err(e) = ws_now.save_evidence(&thread_bg, &claim_bg, &ev) {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[error] save evidence: {e:#}"),
                        );
                        return;
                    }
                    let short = &prompt_merkle_hash[..7.min(prompt_merkle_hash.len())];
                    if changed_during_run {
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!(
                                "[warn] card changed while referee ran; recorded {verdict} against audited hash {short} (now Stale)"
                            ),
                        );
                    }
                    let gov = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
                    let pass_cnt = ev.all_referee_passes().len();
                    let pass_note = if pass_cnt > 1 {
                        format!(" (governing={gov} across {pass_cnt} passes)")
                    } else {
                        String::new()
                    };
                    append_job_line(
                        &state_bg,
                        &jid_bg,
                        format!(
                            "[referee] verdict={verdict} bound to {short}{pass_note} [effort={eff_level}, {}ms]",
                            inv.wall_ms
                        ),
                    );
                    for line in notes.lines().take(25) {
                        append_job_line(&state_bg, &jid_bg, format!("  {line}"));
                    }
                    append_job_line(&state_bg, &jid_bg, format!("[done] verdict={verdict}"));
                    return;
                }
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    "[error] claim disappeared before save".into(),
                );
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
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response();
    }
    // Validate frontmatter BEFORE writing to disk!
    if let Err(e) = split_frontmatter(&form.raw_text) {
        return (
            StatusCode::BAD_REQUEST,
            format!("Refusing to save invalid claim frontmatter: {e}"),
        )
            .into_response();
    }
    let path = state
        .root
        .join("threads")
        .join(&thread)
        .join("cards")
        .join(format!("{claim}.md"));
    if let Ok(existing) = fs::read(&path) {
        let cur_sha = sha256_bytes(&existing);
        if cur_sha != form.expected_sha256 {
            return (
                StatusCode::CONFLICT,
                "File changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.",
            )
                .into_response();
        }
    }
    if let Err(e) = fs::write(&path, form.raw_text.replace("\r\n", "\n")) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    Redirect::to(&format!("/t/{thread}/c/{claim}?msg=Saved")).into_response()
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
    let job_id = format!("check-{}", Utc::now().timestamp_millis());
    let _tx = register_job(&state, job_id.clone());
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
        let _guard = state_bg.evidence_lock.lock().await;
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
        match run_bound_check(&ws, &thread_bg, &claim_bg, &check_bg).await {
            Ok(rec) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!(
                        "[check] {} ({}) exit={} {}ms",
                        if rec.passed { "PASS" } else { "FAIL" },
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
    let Some(doc) = td.claims.get(&claim) else {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    };
    let (verdict, notes) = if form.verdict.eq_ignore_ascii_case("AUTO") {
        parse_referee_output(&form.notes)
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()).into_response())?
    } else {
        let Some(v) = RefereeVerdict::parse(&form.verdict) else {
            return Err((StatusCode::BAD_REQUEST, "Invalid verdict").into_response());
        };
        (v, form.notes.trim().to_string())
    };

    let ws_eval = evaluate_workspace(&ws);
    let eval = &ws_eval.threads[&thread];
    let claim_hash = eval.states[&claim].merkle_hash.clone();
    let check_file_hashes = current_check_file_hashes(td, doc);
    let mut ev = td.evidence.get(&claim).cloned().unwrap_or_default();
    ev.record_referee_pass_with_legacy(
        RefereeRecord {
            verdict,
            claim_hash,
            reviewer: form.reviewer.trim().to_string(),
            driver: None,
            model: None,
            effort: None,
            notes,
            recorded_at: Utc::now(),
            check_file_hashes,
        },
        eval.states[&claim].legacy_merkle_hash.as_deref(),
    );
    ws.save_evidence(&thread, &claim, &ev)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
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
    let td = require_thread(&ws, &thread)?;
    let Some(doc) = td.claims.get(&claim) else {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    };
    if doc.frontmatter.kind != CardKind::Claim {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Card `{thread}/{claim}` is `{}` — only `claim` cards can be human-verified.",
                doc.frontmatter.kind.label()
            ),
        )
            .into_response());
    }
    let ws_eval = evaluate_workspace(&ws);
    let eval = &ws_eval.threads[&thread];
    let Some(st) = eval.states.get(&claim) else {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    };
    let mut ev = td.evidence.get(&claim).cloned().unwrap_or_default();
    let waive_gap = form
        .waive_gap
        .as_deref()
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    let cur_ref = ev
        .referee
        .as_ref()
        .filter(|r| st.matches_receipt_hash(&r.claim_hash));
    let waived_referee_gap_hash = if waive_gap {
        match cur_ref {
            Some(r) if r.verdict == RefereeVerdict::Fail => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Cannot waive a FAIL referee verdict; fix the error first.",
                )
                    .into_response());
            }
            Some(r) if r.verdict == RefereeVerdict::Gap => {
                if form.note.trim().is_empty() {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "A written reason is required to waive an open referee gap.",
                    )
                        .into_response());
                }
                Some(r.finding_hash())
            }
            _ => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "No open referee GAP on the current revision to waive.",
                )
                    .into_response());
            }
        }
    } else {
        None
    };

    let mut warnings: Vec<String> = st
        .taints
        .iter()
        .filter(|t| !(waive_gap && *t == "open referee gap on current hash"))
        .cloned()
        .collect();
    if waive_gap {
        warnings.push("waived referee gap".into());
    }
    if !st.referee_current {
        warnings.push("no current referee pass".into());
    }
    if st.has_failed_check {
        warnings.push("failed check present".into());
    }
    ev.human_signoff = Some(HumanSignoff {
        claim_hash: st.merkle_hash.clone(),
        note: form.note.trim().to_string(),
        signed_at: Utc::now(),
        had_override_warnings: warnings,
        waived_referee_gap_hash,
    });
    ws.save_evidence(&thread, &claim, &ev)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let msg = if waive_gap {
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
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}
