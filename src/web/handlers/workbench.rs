use crate::markdown::escape_html;
use crate::model::*;
use crate::referee::{
    FidelityTarget, PromptRole, compose_fidelity_prompt, compose_prompt, is_read_only_safe_git_ref,
};
use crate::web::http::{
    FlashQuery, card_action_err, card_action_ok, form_error_response, json_error, load_ws,
    load_ws_api, load_ws_cached, load_ws_cached_api, merge_conflict_api_response,
    require_default_thread_or_redirect, require_thread, verify_mutation, verify_mutation_json,
    wants_async_or_json,
};
use crate::web::state::{AppState, snapshot_active_referee_details};
use crate::web::types::percent_encode_query;
use crate::web::{urls, views};
use crate::workspace::{
    CardEditError, StructuredCardEdit, Workspace, create_card_with_seed, edit_card_structured,
    is_valid_slug, set_card_kind, set_claim_lifecycle, set_claim_priority,
};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

pub async fn index_redirect(State(state): State<Arc<AppState>>) -> Result<Response, Response> {
    let ws = load_ws(&state).await?;
    if let Some(first) = crate::workspace_ops::default_landing_thread_slug(&ws) {
        let has_cards = ws
            .threads
            .get(&first)
            .is_some_and(|td| !td.claims.is_empty());
        let dest = if has_cards {
            format!("/t/{first}/graph")
        } else {
            format!("/t/{first}/notes")
        };
        Ok(Redirect::temporary(&dest).into_response())
    } else {
        Ok(Html(views::render_empty_workspace_page(
            &ws,
            &state.csrf_token,
            state.mode,
        ))
        .into_response())
    }
}

fn append_flash_query(base: &str, msg: Option<&str>, err: Option<&str>) -> String {
    let mut extra = Vec::new();
    if let Some(m) = msg.filter(|s| !s.is_empty()) {
        extra.push(format!("msg={}", percent_encode_query(m)));
    }
    if let Some(e) = err.filter(|s| !s.is_empty()) {
        extra.push(format!("err={}", percent_encode_query(e)));
    }
    if extra.is_empty() {
        return base.to_string();
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{}", extra.join("&"))
}

pub async fn thread_workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let _td = require_thread(&cw.ws, &thread)?;
    let dest = append_flash_query(
        &format!("/t/{thread}/graph"),
        q.msg.as_deref(),
        q.err.as_deref(),
    );
    Ok(Redirect::temporary(&dest).into_response())
}

#[derive(Deserialize, Default)]
pub struct WorkspaceGraphQuery {
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub expand: Option<String>,
    #[serde(default)]
    pub collapse: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct ThreadGraphQuery {
    #[serde(default)]
    pub expand_external: Option<String>,
}

async fn render_graph_for_scope(
    state: &AppState,
    thread: Option<&str>,
    ws_opts: crate::graph::WorkspaceViewOpts,
) -> Result<Response, Response> {
    let cw = load_ws_cached(state).await?;
    let ws = &cw.ws;
    let (td, scope) = match thread {
        Some(t) => (require_thread(ws, t)?, crate::graph::GraphScope::Thread(t)),
        None => (
            require_default_thread_or_redirect(ws)?,
            crate::graph::GraphScope::Workspace,
        ),
    };
    let ws_eval = cw.eval().await;
    let ws_opts = if thread.is_none() {
        crate::graph::WorkspaceViewOpts {
            filter_spec: ws_opts.filter_spec.filter(|spec| {
                matches!(spec.as_str(), "all" | "active")
                    || spec
                        .strip_prefix("upstream:")
                        .is_some_and(|t| ws.threads.contains_key(t))
            }),
            expand_threads: ws_opts
                .expand_threads
                .into_iter()
                .filter(|t| ws.threads.contains_key(t))
                .collect(),
            collapse_threads: ws_opts
                .collapse_threads
                .into_iter()
                .filter(|t| ws.threads.contains_key(t))
                .collect(),
            expand_all: ws_opts.expand_all,
            expand_external: ws_opts.expand_external,
        }
    } else {
        ws_opts
    };
    let layout = cw.dag_layout(thread, &ws_opts).await;
    let (cached_open_up, cached_deps) = if state.mode.is_read_only() {
        (None, None)
    } else {
        (
            Some(cw.open_upstream_previews().await),
            Some(cw.card_direct_deps().await),
        )
    };
    let (drivers, active_refs, active_details, swarm_snap) = if state.mode.is_read_only() {
        (None, None, None, None)
    } else {
        let det = snapshot_active_referee_details(state);
        let refs: std::collections::BTreeMap<String, String> = det
            .iter()
            .map(|(k, v)| (k.clone(), v.job_id.clone()))
            .collect();
        (
            Some(cw.drivers().await),
            Some(refs),
            Some(det),
            state.swarm.snapshot(),
        )
    };
    let live = match (
        drivers.as_deref(),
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
    let html = views::render_graph_page_with_layout(
        &views::GraphRenderCtx {
            ws,
            active_thread: td,
            ws_eval: &ws_eval,
            cached_open_upstream: cached_open_up.as_deref(),
            cached_card_deps: cached_deps.as_deref(),
        },
        &layout,
        scope,
        &ws_opts,
        live,
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn thread_graph_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<ThreadGraphQuery>,
) -> Result<Response, Response> {
    let opts = crate::graph::WorkspaceViewOpts {
        expand_external: matches!(q.expand_external.as_deref(), Some("1" | "true" | "all")),
        ..Default::default()
    };
    render_graph_for_scope(&state, Some(&thread), opts).await
}

pub async fn workspace_graph_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<WorkspaceGraphQuery>,
) -> Result<Response, Response> {
    let expand_raw = q.expand.unwrap_or_default();
    let expand_all = expand_raw.trim().eq_ignore_ascii_case("all");
    let parse_csv = |s: &str| -> std::collections::BTreeSet<String> {
        s.split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty() && is_valid_slug(v))
            .map(str::to_string)
            .collect()
    };
    let opts = crate::graph::WorkspaceViewOpts {
        filter_spec: q.filter.filter(|s| !s.trim().is_empty()),
        expand_threads: if expand_all {
            Default::default()
        } else {
            parse_csv(&expand_raw)
        },
        collapse_threads: parse_csv(q.collapse.as_deref().unwrap_or("")),
        expand_all,
        expand_external: false,
    };
    render_graph_for_scope(&state, None, opts).await
}

pub async fn card_preview_drawer_handler(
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
    let html = views::render_card_preview_drawer(ws, td, &ws_eval, &claim);
    Ok(Html(html).into_response())
}

pub async fn card_signoff_modal_handler(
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
    let html = views::render_signoff_modal_fragment(
        ws,
        &ws_eval,
        views::SignoffModalScope::Card {
            thread: &thread,
            card: &claim,
        },
        state.mode,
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
    let cw = load_ws_cached_api(&state).await?;
    let ws = &cw.ws;
    let _td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval().await;
    let html = views::render_signoff_modal_fragment(
        ws,
        &ws_eval,
        views::SignoffModalScope::Thread(&thread),
        state.mode,
    );
    Ok(Html(html).into_response())
}

pub async fn workspace_signoff_modal_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Response, Response> {
    let cw = load_ws_cached_api(&state).await?;
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let html = views::render_signoff_modal_fragment(
        ws,
        &ws_eval,
        views::SignoffModalScope::Workspace,
        state.mode,
    );
    Ok(Html(html).into_response())
}

pub async fn workbench_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let td = require_thread(&cw.ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
            return Err(Redirect::to("/sync").into_response());
        }
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let base = format!("/t/{thread}/graph?card={}", percent_encode_query(&claim));
    let dest = append_flash_query(&base, q.msg.as_deref(), q.err.as_deref());
    Ok(Redirect::temporary(&dest).into_response())
}

async fn render_card_prompt(
    state: &AppState,
    thread: &str,
    claim: &str,
    role: PromptRole,
) -> Result<Response, Response> {
    if !is_valid_slug(thread) || !is_valid_slug(claim) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread or claim slug").into_response());
    }
    let ws = load_ws_api(state).await?;
    let td = require_thread(&ws, thread)?;
    if !td.claims.contains_key(claim) {
        if !state.mode.is_read_only()
            && crate::web::http::is_git_merge_in_progress_async(&state.root).await
        {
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
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::web::http::internal_err_msg(state, e, "Failed to compose prompt"),
        )
            .into_response()),
    }
}

pub async fn referee_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    render_card_prompt(&state, &thread, &claim, PromptRole::Referee).await
}

pub async fn context_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    render_card_prompt(&state, &thread, &claim, PromptRole::Context).await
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
        let ws = Workspace::load(&root).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                if is_ro {
                    "Internal server error".to_string()
                } else {
                    e.to_string()
                },
            )
        })?;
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
            crate::web::http::internal_err_msg(
                &state,
                format!("task failed: {e}"),
                "Internal server error",
            ),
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
            crate::git::git_readonly_tokio_cmd(&root)
                .args(&args)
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
        "--no-ext-diff".to_string(),
        "--no-textconv".to_string(),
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
            "--no-ext-diff".to_string(),
            "--no-textconv".to_string(),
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
    let unlock = form.op.trim().eq_ignore_ascii_case("unlock");
    let root_bg = state.root.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let res = state
        .run_evidence_blocking(move || {
            let ws =
                crate::workspace::Workspace::load(&root_bg).map_err(|e| (true, e.to_string()))?;
            crate::workspace_ops::lock_card_statement(&ws, &thread_bg, &claim_bg, unlock)
                .map_err(|e| (false, e.to_string()))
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
        Ok(opt) => {
            let locked = opt.is_some();
            let msg = if locked {
                "Statement locked"
            } else {
                "Statement unlocked"
            };
            let url = urls::card_url_with_query(&thread, &claim, "msg", msg);
            Ok(card_action_ok(
                &headers,
                &url,
                serde_json::json!({ "ok": true, "locked": locked, "message": msg }),
            ))
        }
        Err((true, msg)) => {
            if !state.mode.is_read_only() && crate::git::is_git_merge_in_progress(&state.root) {
                Err(Redirect::to("/sync").into_response())
            } else {
                Err((StatusCode::INTERNAL_SERVER_ERROR, msg).into_response())
            }
        }
        Err((false, msg)) => Err(card_action_err(
            &headers,
            &urls::card_url(&thread, &claim),
            StatusCode::BAD_REQUEST,
            msg,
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
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return (StatusCode::BAD_REQUEST, "invalid thread or card slug").into_response();
    }
    let card_url = format!("/t/{thread}/c/{claim}");
    let Some(lc) = Lifecycle::parse(&form.lifecycle) else {
        return card_action_err(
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
            card_action_ok(
                &headers,
                &format!("/t/{thread}/c/{claim}?msg=Lifecycle%20updated{extra}"),
                serde_json::json!({ "ok": true, "lifecycle": lc, "message": "Lifecycle updated" }),
            )
        }
        Err(e) => card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, e.to_string()),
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
    let card_url = format!("/t/{thread}/c/{claim}");
    let Some(prio) = CardPriority::parse(&form.priority) else {
        let msg = format!("Invalid priority `{}`", form.priority.trim());
        if wants_async_or_json(&headers) {
            return card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, msg);
        }
        let err_enc = percent_encode_query(&msg);
        return Redirect::to(&format!("{card_url}?err={err_enc}")).into_response();
    };
    match set_claim_priority(&state.root, &thread, &claim, prio) {
        Ok(()) => card_action_ok(
            &headers,
            &format!("{card_url}?msg=Priority%20updated"),
            serde_json::json!({ "ok": true, "priority": prio.label(), "message": "Priority updated" }),
        ),
        Err(e) => {
            if wants_async_or_json(&headers) {
                return card_action_err(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    e.to_string(),
                );
            }
            let err_enc = percent_encode_query(&e.to_string());
            Redirect::to(&format!("{card_url}?err={err_enc}")).into_response()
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
    let card_url = format!("/t/{thread}/c/{claim}");
    let Some(new_kind) = CardKind::parse(&form.kind) else {
        let msg = format!("Invalid card kind `{}`", form.kind.trim());
        if wants_async_or_json(&headers) {
            return card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, msg);
        }
        let err_enc = percent_encode_query(&msg);
        return Redirect::to(&format!("{card_url}?err={err_enc}")).into_response();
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
            let msg_enc = percent_encode_query(&msg);
            card_action_ok(
                &headers,
                &format!("{card_url}?msg={msg_enc}"),
                serde_json::json!({ "ok": true, "kind": out.new_kind.label(), "changed": out.changed, "message": msg }),
            )
        }
        Err(e) => {
            if wants_async_or_json(&headers) {
                return card_action_err(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    e.to_string(),
                );
            }
            let err_enc = percent_encode_query(&e.to_string());
            Redirect::to(&format!("{card_url}?err={err_enc}")).into_response()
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
    let seed = (!form.seed_body.trim().is_empty()).then(|| form.seed_body.clone());
    let src_note = (!form.source_note.trim().is_empty()).then(|| form.source_note.clone());
    let src_note_for_task = src_note.clone();
    let root_owned = state.root.clone();
    let thread_owned = thread.clone();
    let title_owned = form.title.trim().to_string();
    let slug_owned = form.slug.clone();
    let create_res = tokio::task::spawn_blocking(move || {
        create_card_with_seed(
            &root_owned,
            &thread_owned,
            &title_owned,
            kind,
            slug_owned.as_deref(),
            seed.as_deref(),
            src_note_for_task.as_deref(),
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("card create task failed: {e}"))
    .and_then(|r| r);
    match create_res {
        Ok((slug, _)) => card_action_ok(
            &headers,
            &format!("/t/{thread}/c/{slug}"),
            serde_json::json!({ "ok": true, "thread": thread, "card": slug, "kind": kind.label() }),
        ),
        Err(e) => {
            if wants_async_or_json(&headers) {
                return card_action_err(
                    &headers,
                    &thread_url,
                    StatusCode::BAD_REQUEST,
                    e.to_string(),
                );
            }
            if let Some(sn) = src_note {
                let err_clipped: String = e.to_string().chars().take(280).collect();
                let err_enc = percent_encode_query(&err_clipped);
                let safe_note = !sn.contains('/')
                    && !sn.contains('\\')
                    && !sn.contains("..")
                    && !sn.contains('`')
                    && !sn.bytes().any(|b| b < 0x20 || b == 0x7f);
                let url = if safe_note {
                    format!(
                        "/t/{thread}/notes?file={}&err={err_enc}",
                        percent_encode_query(&sn)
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

fn card_edit_error_response(err: CardEditError) -> Response {
    match err {
        CardEditError::Conflict { disk_raw } => (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({
                "ok": false,
                "conflict": true,
                "disk_raw": disk_raw,
                "error": "File changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.",
            })),
        )
            .into_response(),
        CardEditError::StatementLocked(msg) => (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({
                "ok": false,
                "statement_locked": true,
                "error": msg,
            })),
        )
            .into_response(),
        CardEditError::BadInput(msg) => (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response(),
        CardEditError::NotFound(msg) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response(),
        CardEditError::Io(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response(),
    }
}

pub async fn edit_claim_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((thread, claim)): AxPath<(String, String)>,
    axum::Json(payload): axum::Json<StructuredCardEdit>,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid thread or claim slug");
    }
    let root = state.root.clone();
    let t_bg = thread.clone();
    let c_bg = claim.clone();
    let res = state
        .run_evidence_blocking(move || {
            let mut out = edit_card_structured(&root, &t_bg, &c_bg, &payload)?;
            // Auto-wire body `[[@mount/id]]` citations and pin any `@mount/id` spool references.
            let mut auto_wired = false;
            if let Ok(ws) = Workspace::load(&root)
                && let Some(doc) = ws.card(&t_bg, &c_bg)
            {
                let mut existing: std::collections::BTreeSet<String> = doc
                    .frontmatter
                    .deps
                    .iter()
                    .chain(doc.frontmatter.sources.iter())
                    .cloned()
                    .collect();
                for raw in &existing {
                    if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw)
                        && ws.spools.get_pin(mount, item_id).is_none()
                    {
                        let _ =
                            crate::workspace_ops::pin_spool_item_for_link(&root, mount, item_id);
                    }
                }
                for (mount, item_id) in crate::workspace_ops::extract_body_spool_refs(
                    &doc.statement_section,
                    &doc.proof_section,
                ) {
                    let full_ref = format!("@{mount}/{item_id}");
                    if existing.contains(&full_ref) || ws.spools.get_mount(&mount).is_none() {
                        continue;
                    }
                    if crate::workspace_ops::pin_spool_item_for_link(&root, &mount, &item_id)
                        .is_ok()
                    {
                        let is_cards = ws
                            .spools
                            .get_mount(&mount)
                            .is_some_and(|m| m.kind == "cards");
                        let field = if is_cards {
                            crate::workspace::CardLinkField::Deps
                        } else {
                            crate::workspace::CardLinkField::Sources
                        };
                        if crate::workspace::update_claim_link(
                            &root, &t_bg, &c_bg, field, &full_ref, true,
                        )
                        .is_ok()
                        {
                            existing.insert(full_ref);
                            auto_wired = true;
                        }
                    }
                }
            }
            if auto_wired {
                let card_path = root
                    .join("threads")
                    .join(&t_bg)
                    .join("cards")
                    .join(format!("{c_bg}.md"));
                if let Ok(bytes) = std::fs::read(&card_path) {
                    out.raw_sha256 = crate::merkle::sha256_bytes(&bytes);
                }
                out.hash_changed = true;
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(Ok(out)) => axum::Json(serde_json::json!({
            "ok": true,
            "raw_sha256": out.raw_sha256,
            "hash_changed": out.hash_changed,
            "statement_changed": out.statement_changed,
        }))
        .into_response(),
        Ok(Err(err)) => card_edit_error_response(err),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}
