use crate::web::http::verify_mutation;
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views;
use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::Utc;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct SyncPageQuery {
    msg: Option<String>,
    t: Option<String>,
}

fn sync_redirect_url(thread: Option<&str>, msg: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(t) = thread.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("t={}", percent_encode_query(t)));
    }
    if let Some(m) = msg.filter(|s| !s.is_empty()) {
        parts.push(format!("msg={}", percent_encode_query(m)));
    }
    if parts.is_empty() {
        "/sync".to_string()
    } else {
        format!("/sync?{}", parts.join("&"))
    }
}

pub async fn sync_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SyncPageQuery>,
) -> Response {
    let status = crate::sync::get_sync_status(&state.root).await;
    let mut conflict_views = Vec::new();
    for c in &status.conflicts {
        let (ours_text, theirs_text) = if c.path.starts_with('(') {
            (None, None)
        } else {
            match crate::sync::read_conflict_versions(&state.root, &c.path).await {
                Ok((o, t, _)) => (o, t),
                Err(_) => (None, None),
            }
        };
        conflict_views.push(views::SyncConflictView {
            path: c.path.clone(),
            reason: c.reason.clone(),
            has_ours: c.has_ours,
            has_theirs: c.has_theirs,
            ours_text,
            theirs_text,
        });
    }
    let loaded_cw = state.cached_workspace().await.ok();
    let loaded_ws = loaded_cw.as_ref().map(|cw| cw.ws.as_ref());
    let broken_locks: Vec<String> = if let Some(ref cw) = loaded_cw {
        let eval = cw.eval().await;
        let mut out = Vec::new();
        for (t_slug, tev) in &eval.threads {
            for (c_id, ev) in &tev.states {
                if ev.statement_lock_broken {
                    out.push(format!("{t_slug}/{c_id}"));
                }
            }
        }
        out
    } else {
        Vec::new()
    };
    let active_thread = loaded_ws.as_ref().and_then(|ws| {
        q.t.as_deref()
            .and_then(|slug| ws.threads.get(slug))
            .or_else(|| ws.threads.values().next())
    });
    let (project_name, default_theme) = match loaded_ws.as_ref() {
        Some(ws) => (
            ws.config.name.clone(),
            ws.config.theme.clone().unwrap_or_else(|| "default".into()),
        ),
        None => (
            state
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workspace".into()),
            "default".into(),
        ),
    };
    let last_report = state
        .last_sync
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let last_probe = state
        .last_probe
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let fallback_eff = {
        let project = loaded_ws
            .as_ref()
            .map(|ws| ws.config.clone())
            .unwrap_or_else(|| crate::model::ProjectConfig {
                name: project_name.clone(),
                theme: Some(default_theme.clone()),
                ..Default::default()
            });
        let global = crate::settings::load_global_settings();
        let repo = crate::settings::load_repo_settings(&state.root);
        crate::settings::resolve_effective_settings(&project, &global, &repo)
    };
    let auto_check_secs = fallback_eff.sync_auto_check_secs;
    let now = Utc::now().timestamp();
    let auto_check_needed = if auto_check_secs == 0 {
        false
    } else {
        let cooldown = auto_check_secs as i64;
        let fetch_stale = status
            .last_fetch_unix
            .map(|ts| now - ts >= cooldown)
            .unwrap_or(true);
        let probe_stale = last_probe
            .as_ref()
            .map(|p| now - p.checked_unix >= cooldown)
            .unwrap_or(true);
        status.is_git_repo
            && status.has_origin
            && !status.in_merge_conflict
            && fetch_stale
            && probe_stale
    };

    Html(views::render_sync_page(
        loaded_ws.zip(active_thread),
        &project_name,
        &fallback_eff,
        &status,
        &conflict_views,
        &broken_locks,
        last_probe.as_ref(),
        last_report.as_ref(),
        q.msg.as_deref(),
        auto_check_needed,
        &state.csrf_token,
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct SyncCheckForm {
    #[serde(default)]
    csrf: Option<String>,
    #[serde(default)]
    t: Option<String>,
}

pub async fn sync_check_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncCheckForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, form.csrf.as_deref()) {
        return e.into_response();
    }
    let state_bg = Arc::clone(&state);
    let is_async = headers
        .get("x-autocrank-async")
        .and_then(|v| v.to_str().ok())
        == Some("1");
    if let Err(e) = state
        .run_detached(async move {
            let _guard = state_bg.sync_lock.lock().await;
            let probe = crate::sync::probe_upstream(&state_bg.root).await;
            *state_bg
                .last_probe
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(probe);
            if !is_async {
                let mut rep_guard = state_bg.last_sync.lock().unwrap_or_else(|e| e.into_inner());
                if rep_guard.as_ref().is_some_and(|r| r.ok) {
                    *rep_guard = None;
                }
            }
        })
        .await
    {
        return if is_async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
                .into_response()
        } else {
            Redirect::to(&sync_redirect_url(
                form.t.as_deref(),
                Some(&format!("Error: task failed: {e}")),
            ))
            .into_response()
        };
    }
    if is_async {
        (StatusCode::OK, "ok").into_response()
    } else {
        Redirect::to(&sync_redirect_url(form.t.as_deref(), None)).into_response()
    }
}

#[derive(Deserialize)]
pub struct SyncRunForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    pull_only: Option<String>,
    #[serde(default)]
    allow_broken_lock: Option<String>,
}

pub async fn sync_run_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncRunForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if state.swarm.snapshot().is_some_and(|s| s.active) {
        return (
            StatusCode::CONFLICT,
            "Cannot run Sync while a Swarm wave is active; wait for it to finish or cancel it first.",
        )
            .into_response();
    }
    let opts = crate::sync::SyncOptions {
        allow_broken_lock: form.allow_broken_lock.is_some(),
        pull_default_into_branch: true,
        pull_only: form.pull_only.is_some(),
        skip_source_fetch: false,
    };
    let state_bg = Arc::clone(&state);
    if let Err(e) = state
        .run_detached(async move {
            let _guard = state_bg.sync_lock.lock().await;
            let report = match crate::sync::run_sync_with_lock(
                &state_bg.root,
                &opts,
                Some(&state_bg.evidence_lock),
            )
            .await
            {
                Ok(crate::sync::SyncOutcome::Synced {
                    branch,
                    committed_message,
                    pushed,
                    auto_resolved,
                    skipped_files,
                    warnings,
                    changelog,
                }) => {
                    let st_now = crate::sync::get_sync_status(&state_bg.root).await;
                    if st_now.has_origin {
                        let tr = st_now.origin_transport.unwrap_or_else(|| "Remote".into());
                        *state_bg
                            .last_probe
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(crate::sync::UpstreamProbe {
                                ok: true,
                                transport: tr.clone(),
                                summary: format!("{tr} ready"),
                                detail: None,
                                hint: None,
                                checked_unix: Utc::now().timestamp(),
                            });
                    }
                    views::SyncWebReport {
                        ok: true,
                        paused_on_conflict: false,
                        headline: format!(
                            "Synced branch `{branch}` ({}).",
                            if pushed {
                                "pushed to origin"
                            } else {
                                "local merge only"
                            }
                        ),
                        committed_message,
                        auto_resolved,
                        warnings,
                        skipped_files,
                        changelog: *changelog,
                    }
                }
                Ok(crate::sync::SyncOutcome::Conflicts {
                    branch,
                    auto_resolved,
                    conflicts,
                    skipped_files,
                }) => {
                    let st_now = crate::sync::get_sync_status(&state_bg.root).await;
                    if st_now.has_origin {
                        let tr = st_now.origin_transport.unwrap_or_else(|| "Remote".into());
                        *state_bg
                            .last_probe
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(crate::sync::UpstreamProbe {
                                ok: true,
                                transport: tr.clone(),
                                summary: format!("{tr} ready"),
                                detail: None,
                                hint: None,
                                checked_unix: Utc::now().timestamp(),
                            });
                    }
                    views::SyncWebReport {
                        ok: false,
                        paused_on_conflict: true,
                        headline: format!(
                            "Sync paused on `{branch}`: {} conflict(s) need resolution below.",
                            conflicts.len()
                        ),
                        committed_message: None,
                        auto_resolved,
                        warnings: Vec::new(),
                        skipped_files,
                        changelog: crate::sync::SyncChangelog::default(),
                    }
                }
                Err(e) => views::SyncWebReport {
                    ok: false,
                    paused_on_conflict: false,
                    headline: e.to_string(),
                    committed_message: None,
                    auto_resolved: Vec::new(),
                    warnings: Vec::new(),
                    skipped_files: Vec::new(),
                    changelog: crate::sync::SyncChangelog::default(),
                },
            };
            *state_bg.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
        })
        .await
    {
        *state.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = Some(views::SyncWebReport {
            ok: false,
            paused_on_conflict: false,
            headline: format!("Sync task failed: {e}"),
            committed_message: None,
            auto_resolved: Vec::new(),
            warnings: Vec::new(),
            skipped_files: Vec::new(),
            changelog: crate::sync::SyncChangelog::default(),
        });
    }
    Redirect::to(&sync_redirect_url(form.t.as_deref(), None)).into_response()
}

#[derive(Deserialize)]
pub struct SyncCommitForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    message: String,
}

pub async fn sync_commit_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncCommitForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if state.swarm.snapshot().is_some_and(|s| s.active) {
        return (
            StatusCode::CONFLICT,
            "Cannot commit local changes while a Cook run is active; wait for it to finish or cancel it first.",
        )
            .into_response();
    }
    let custom_msg = form.message.replace("\r\n", "\n");
    let custom_opt = {
        let trimmed = custom_msg.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };
    let state_bg = Arc::clone(&state);
    if let Err(e) = state
        .run_detached(async move {
            let report = match crate::swarm::commit_workspace_changes_with_message(
                &state_bg.root,
                &state_bg.sync_lock,
                Some(&state_bg.evidence_lock),
                &state_bg.swarm,
                custom_opt.as_deref(),
            )
            .await
            {
                Ok(outcome) if outcome.committed => {
                    let sha_part = outcome
                        .commit_sha
                        .as_deref()
                        .map(|s| format!(" ({s})"))
                        .unwrap_or_default();
                    views::SyncWebReport {
                        ok: true,
                        paused_on_conflict: false,
                        headline: format!(
                            "Committed {} local file(s){sha_part}.",
                            outcome.files_committed.len()
                        ),
                        committed_message: outcome.commit_message,
                        auto_resolved: Vec::new(),
                        warnings: Vec::new(),
                        skipped_files: outcome.skipped_tracked,
                        changelog: crate::sync::SyncChangelog::default(),
                    }
                }
                Ok(outcome) => views::SyncWebReport {
                    ok: true,
                    paused_on_conflict: false,
                    headline: "Working tree is already clean; nothing to commit.".into(),
                    committed_message: None,
                    auto_resolved: Vec::new(),
                    warnings: Vec::new(),
                    skipped_files: outcome.skipped_tracked,
                    changelog: crate::sync::SyncChangelog::default(),
                },
                Err(e) => views::SyncWebReport {
                    ok: false,
                    paused_on_conflict: false,
                    headline: e.to_string(),
                    committed_message: None,
                    auto_resolved: Vec::new(),
                    warnings: Vec::new(),
                    skipped_files: Vec::new(),
                    changelog: crate::sync::SyncChangelog::default(),
                },
            };
            *state_bg.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
        })
        .await
    {
        *state.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = Some(views::SyncWebReport {
            ok: false,
            paused_on_conflict: false,
            headline: format!("Sync task failed: {e}"),
            committed_message: None,
            auto_resolved: Vec::new(),
            warnings: Vec::new(),
            skipped_files: Vec::new(),
            changelog: crate::sync::SyncChangelog::default(),
        });
    }
    Redirect::to(&sync_redirect_url(form.t.as_deref(), None)).into_response()
}

#[derive(Deserialize)]
pub struct SyncResolveForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
    path: String,
    side: String,
}

pub async fn sync_resolve_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncResolveForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if state.swarm.snapshot().is_some_and(|s| s.active) {
        return (
            StatusCode::CONFLICT,
            "Cannot resolve Sync conflicts while a Swarm wave is active; wait for it to finish or cancel it first.",
        )
            .into_response();
    }
    let side = match form.side.trim().to_ascii_lowercase().as_str() {
        "mine" | "ours" => crate::sync::ConflictSide::Mine,
        "theirs" | "remote" => crate::sync::ConflictSide::Theirs,
        _ => return (StatusCode::BAD_REQUEST, "Invalid side").into_response(),
    };
    let state_bg = Arc::clone(&state);
    let path_bg = form.path.trim().to_string();
    match state
        .run_detached(async move {
            let _guard = state_bg.sync_lock.lock().await;
            let _ev_guard = state_bg.evidence_lock.lock().await;
            crate::sync::resolve_sync_conflict(&state_bg.root, &path_bg, side).await
        })
        .await
    {
        Ok(Ok(msg)) => {
            Redirect::to(&sync_redirect_url(form.t.as_deref(), Some(&msg))).into_response()
        }
        Ok(Err(e)) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: {e}")),
        ))
        .into_response(),
        Err(e) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: task failed: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SyncAbortForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
}

pub async fn sync_abort_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SyncAbortForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if state.swarm.snapshot().is_some_and(|s| s.active) {
        return (
            StatusCode::CONFLICT,
            "Cannot abort Sync while a Swarm wave is active; wait for it to finish or cancel it first.",
        )
            .into_response();
    }
    let state_bg = Arc::clone(&state);
    match state
        .run_detached(async move {
            let _guard = state_bg.sync_lock.lock().await;
            let _ev_guard = state_bg.evidence_lock.lock().await;
            let res = crate::sync::abort_sync(&state_bg.root).await;
            if res.is_ok() {
                *state_bg.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            res
        })
        .await
    {
        Ok(Ok(msg)) => {
            Redirect::to(&sync_redirect_url(form.t.as_deref(), Some(&msg))).into_response()
        }
        Ok(Err(e)) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: {e}")),
        ))
        .into_response(),
        Err(e) => Redirect::to(&sync_redirect_url(
            form.t.as_deref(),
            Some(&format!("Error: task failed: {e}")),
        ))
        .into_response(),
    }
}
