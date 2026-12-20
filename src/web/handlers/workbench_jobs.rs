use super::workbench::{format_web_fidelity_error, parse_web_fidelity_target};
use crate::drivers::load_drivers;
use crate::markdown::{escape_html, render_markdown_with_deps, render_markdown_with_math};
use crate::model::*;
use crate::referee::{
    FidelityExecOptions, FidelityExecResult, ManualRefereeSubchecks, RefereeExecOptions,
    RefereeExecResult, RefereePrep, execute_fidelity_pass, execute_prepared_referee_pass,
    parse_referee_output_detailed, prepare_fidelity_pass, prepare_referee_pass,
    record_manual_referee_pass_with_subchecks,
};
use crate::runners::{BoundCheckOptions, BoundCheckOutcome, run_bound_check_with_options};
use crate::web::http::{
    card_action_err, card_action_ok, form_error_response, load_ws, require_thread, verify_mutation,
    wants_async_or_json,
};
use crate::web::state::{
    AppState, append_job_line, next_job_id, register_cancellable_job, register_job,
    snapshot_active_referee_details, spawn_job_stream_pump, try_claim_active_job,
};
use crate::web::types::{ActiveJobInfo, percent_encode_query};
use crate::workspace::{Workspace, is_valid_slug, split_frontmatter};
use axum::{
    Form,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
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

pub async fn referee_status_handler(State(state): State<Arc<AppState>>) -> Response {
    let raw_details = snapshot_active_referee_details(&state);
    let running: std::collections::BTreeMap<String, String> = raw_details
        .iter()
        .map(|(k, v)| (k.clone(), v.job_id.clone()))
        .collect();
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
    } else {
        driver_name.clone()
    };
    let next_pass_num = if let Ok(cw) = crate::web::http::load_ws_cached_api(&state).await {
        let ws_eval = cw.eval().await;
        ws_eval
            .card(&thread, &claim)
            .and_then(|st| {
                let td = cw.ws.threads.get(&thread)?;
                let ev = td.evidence.get(&claim)?;
                let n = ev
                    .all_referee_passes()
                    .into_iter()
                    .filter(|p| st.matches_receipt_hash(&p.claim_hash))
                    .count();
                Some(n + 1)
            })
            .unwrap_or(1)
    } else {
        1
    };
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
        return axum::response::Redirect::to(&format!(
            "/t/{thread}/c/{claim}?job={existing_job_id}"
        ))
        .into_response();
    }

    let job_id = new_job_id;
    let active_guard = ActiveRefGuard {
        state: Arc::clone(&state),
        key: card_key.clone(),
        job_id: job_id.clone(),
    };
    let (job_guard, cancel_rx) = register_cancellable_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[referee] starting fresh-context pass via `{driver_name}` on `{thread}/{claim}` ..."
        ),
    );

    let state_bg = Arc::clone(&state);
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
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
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
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
        let eff_settings = crate::settings::load_effective_settings(&ws);
        let eff_level = effort_bg.unwrap_or(eff_settings.default_referee_effort);
        let (ref_tx, stream_pump) = spawn_job_stream_pump(Arc::clone(&state_bg), jid_bg.clone());
        let exec_opts = RefereeExecOptions {
            ws_root: &state_bg.root,
            ledger_root: &state_bg.root,
            driver_name: &driver_bg,
            driver: &drv,
            model: model_bg,
            effort: eff_level,
            step_timeout: Some(std::time::Duration::from_secs(900)),
            log_tx: Some(&ref_tx),
            cancel_rx: Some(cancel_rx),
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
    card_action_ok(
        &headers,
        &format!("/t/{thread}/c/{claim}?job={job_id}"),
        serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "stream_url": format!("/api/jobs/{job_id}/stream"),
            "already_running": false,
        }),
    )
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
    let card_url = format!("/t/{thread}/c/{claim}");
    let (target, max_depth) =
        match parse_web_fidelity_target(Some(&form.mode), Some(&form.against), false) {
            Ok(v) => v,
            Err(msg) => {
                if wants_async_or_json(&headers) {
                    return card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, msg);
                }
                let encoded = percent_encode_query(&msg);
                return axum::response::Redirect::to(&format!("{card_url}?err={encoded}"))
                    .into_response();
            }
        };

    let ws_init = match load_ws(&state).await {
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
    let eff_level = EffortLevel::parse(&form.effort).unwrap_or(eff_init.default_referee_effort);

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
        return card_action_ok(
            &headers,
            &format!("/t/{thread}/c/{claim}?job={existing_job_id}"),
            serde_json::json!({
                "ok": true,
                "job_id": existing_job_id,
                "stream_url": format!("/api/jobs/{existing_job_id}/stream"),
                "already_running": true,
            }),
        );
    }

    let job_id = new_job_id;
    let active_guard = ActiveRefGuard {
        state: Arc::clone(&state),
        key: fid_key,
        job_id: job_id.clone(),
    };
    let (job_guard, cancel_rx) = register_cancellable_job(&state, job_id.clone());
    append_job_line(
        &state,
        &job_id,
        format!(
            "[fidelity] starting blind statement-fidelity check via `{driver_name}` on `{thread}/{claim}` ..."
        ),
    );

    let state_bg = Arc::clone(&state);
    let jid_bg = job_id.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let driver_bg = driver_name;
    let model_bg = model_raw;
    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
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
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
        let (fid_tx, stream_pump) = spawn_job_stream_pump(Arc::clone(&state_bg), jid_bg.clone());
        let exec_opts = FidelityExecOptions {
            ws_root: &state_bg.root,
            ledger_root: &state_bg.root,
            driver_name: &driver_bg,
            driver: &drv,
            model: model_bg,
            effort: eff_level,
            step_timeout: Some(std::time::Duration::from_secs(300)),
            log_tx: Some(&fid_tx),
            cancel_rx: Some(cancel_rx),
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

    card_action_ok(
        &headers,
        &format!("/t/{thread}/c/{claim}?job={job_id}"),
        serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "stream_url": format!("/api/jobs/{job_id}/stream"),
            "already_running": false,
        }),
    )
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
            return card_action_ok(
                &headers,
                &format!("/t/{thread}/c/{claim}?job={existing_job_id}"),
                serde_json::json!({
                    "ok": true,
                    "job_id": existing_job_id,
                    "stream_url": format!("/api/jobs/{existing_job_id}/stream"),
                    "already_running": true,
                }),
            );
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

    let state_bg = Arc::clone(&state);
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
        match run_bound_check_with_options(
            &ws,
            &thread_bg,
            &claim_bg,
            &check_bg,
            BoundCheckOptions {
                cancel_rx: Some(state_bg.shutdown_rx()),
                ..BoundCheckOptions::default()
            },
            Some(&state_bg.evidence_lock),
        )
        .await
        {
            Ok(BoundCheckOutcome::Completed(rec)) => {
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
            Ok(BoundCheckOutcome::Cancelled) => {
                append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            }
            Ok(BoundCheckOutcome::TimedOut(dur)) => {
                append_job_line(
                    &state_bg,
                    &jid_bg,
                    format!("[error] check timed out after {}s", dur.as_secs()),
                );
            }
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}"));
            }
        }
    });

    card_action_ok(
        &headers,
        &format!("/t/{thread}/c/{claim}?job={job_id}"),
        serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "stream_url": format!("/api/jobs/{job_id}/stream"),
            "already_running": false,
        }),
    )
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
    let ws = load_ws(&state).await?;
    let td = require_thread(&ws, &thread)?;
    if !td.claims.contains_key(&claim) {
        return Err((StatusCode::NOT_FOUND, "Claim not found").into_response());
    }
    let card_url = format!("/t/{thread}/c/{claim}");
    let (verdict, notes, proof_audit, check_audit, excerpt_coverage) =
        if form.verdict.eq_ignore_ascii_case("AUTO") {
            let p = parse_referee_output_detailed(&form.notes).map_err(|e| {
                card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, e.to_string())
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
                return Err(card_action_err(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    "Invalid verdict",
                ));
            };
            let trimmed = form.notes.trim().to_string();
            if v == RefereeVerdict::Abstain && trimmed.is_empty() {
                return Err(card_action_err(
                    &headers,
                    &card_url,
                    StatusCode::BAD_REQUEST,
                    "An ABSTAIN verdict requires a concrete written reason.",
                ));
            }
            (v, trimmed, None, None, None)
        };

    let reviewer_trimmed = form.reviewer.trim().to_string();
    if let Err(e) = crate::referee::validate_manual_referee_input(
        &ws,
        &thread,
        &claim,
        verdict,
        &reviewer_trimmed,
    ) {
        return Err(card_action_err(
            &headers,
            &card_url,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ));
    }

    record_manual_referee_pass_with_subchecks(
        &ws,
        &thread,
        &claim,
        verdict,
        reviewer_trimmed,
        notes,
        ManualRefereeSubchecks {
            proof_audit,
            check_audit,
            excerpt_coverage,
        },
    )
    .map_err(|e| {
        card_action_err(
            &headers,
            &card_url,
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        )
    })?;
    Ok(card_action_ok(
        &headers,
        &format!("/t/{thread}/c/{claim}?msg=Referee%20verdict%20recorded"),
        serde_json::json!({ "ok": true, "verdict": verdict.to_string(), "message": "Referee verdict recorded" }),
    ))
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
    let waive_gap = form
        .waive_gap
        .as_deref()
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"));
    let root_bg = state.root.clone();
    let thread_bg = thread.clone();
    let claim_bg = claim.clone();
    let note_bg = form.note;
    let card_url = format!("/t/{thread}/c/{claim}");
    let out = state
        .run_evidence_blocking(move || {
            let ws = Workspace::load(&root_bg)
                .map_err(|e| (true, crate::workspace_ops::HumanSignoffError::Internal(e)))?;
            crate::workspace_ops::record_human_signoff(
                &ws, &thread_bg, &claim_bg, &note_bg, waive_gap,
            )
            .map_err(|err| (false, err))
        })
        .await
        .map_err(|e| {
            card_action_err(
                &headers,
                &card_url,
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
        })?
        .map_err(|(ws_load_err, err)| {
            if ws_load_err
                && !state.mode.is_read_only()
                && crate::git::is_git_merge_in_progress(&state.root)
            {
                return axum::response::Redirect::to("/sync").into_response();
            }
            match err {
                crate::workspace_ops::HumanSignoffError::NotFound(m) => {
                    card_action_err(&headers, &card_url, StatusCode::NOT_FOUND, m)
                }
                crate::workspace_ops::HumanSignoffError::Validation(m) => {
                    card_action_err(&headers, &card_url, StatusCode::BAD_REQUEST, m)
                }
                crate::workspace_ops::HumanSignoffError::Conflict(m) => {
                    card_action_err(&headers, &card_url, StatusCode::CONFLICT, m)
                }
                crate::workspace_ops::HumanSignoffError::Internal(e) => card_action_err(
                    &headers,
                    &card_url,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    e.to_string(),
                ),
            }
        })?;
    let (msg_enc, msg_plain) = if out.waived_gap {
        (
            "Human%20sign-off%20recorded%20(referee%20gap%20waived)",
            "Human sign-off recorded (referee gap waived)",
        )
    } else {
        ("Human%20sign-off%20recorded", "Human sign-off recorded")
    };
    Ok(card_action_ok(
        &headers,
        &format!("/t/{thread}/c/{claim}?msg={msg_enc}"),
        serde_json::json!({ "ok": true, "waived_gap": out.waived_gap, "message": msg_plain }),
    ))
}

#[derive(Deserialize)]
pub struct PreviewForm {
    raw_text: String,
    /// Optional JSON-encoded `Vec<String>` of staged `deps` for frontmatter-less Sections preview.
    #[serde(default)]
    deps: Option<String>,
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
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "invalid thread slug").into_response();
    }
    let ws = crate::web::http::load_ws_api(&state).await.ok();
    if let Some(ref deps_json) = form.deps {
        let deps: Vec<String> = match serde_json::from_str(deps_json) {
            Ok(d) => d,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, format!("invalid deps JSON: {e}"))
                    .into_response();
            }
        };
        let html = match ws.as_deref() {
            Some(w) => render_markdown_with_deps(&form.raw_text, w, &thread, &deps),
            None => render_markdown_with_math(&form.raw_text),
        };
        return Html(format!(r#"<div class="prose">{html}</div>"#)).into_response();
    }
    match split_frontmatter(&form.raw_text) {
        Ok((fm, body)) => {
            let html = match ws.as_deref() {
                Some(w) => render_markdown_with_deps(&body, w, &thread, &fm.deps),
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

fn escape_non_ascii_json(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch as u32 <= 0x7e && ch >= ' ' {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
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
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "invalid thread slug").into_response();
    }
    let html = match crate::web::http::load_ws_cached(&state).await {
        Ok(cw) => {
            let eval = cw.eval().await;
            let runnable = cw
                .ws
                .threads
                .get(&thread)
                .map(|td| crate::web::views::collect_runnable_scripts_set(&cw.ws, td));
            crate::markdown::render_note_markdown_with_opts(
                &form.raw_text,
                &cw.ws,
                &thread,
                crate::markdown::NoteRenderOpts {
                    eval: Some(&eval),
                    mode: crate::markdown::NoteRenderMode::LocalEdit,
                    runnable_scripts: runnable.as_ref(),
                },
            )
        }
        Err(_) => render_markdown_with_math(&form.raw_text),
    };
    let lint_issues: Vec<serde_json::Value> =
        crate::markdown::lint_card_markdown_file(&form.raw_text)
            .into_iter()
            .filter(|w| w.code == "unclosed_math_delimiter")
            .take(5)
            .map(|w| {
                serde_json::json!({
                    "line": w.line,
                    "message": w.message,
                })
            })
            .collect();
    let trigger_raw = serde_json::json!({ "lab-math-warn": lint_issues }).to_string();
    let trigger_ascii = escape_non_ascii_json(&trigger_raw);
    let mut resp_hdrs = HeaderMap::new();
    if let Ok(val) = axum::http::HeaderValue::from_str(&trigger_ascii) {
        resp_hdrs.insert("hx-trigger", val);
    }
    (resp_hdrs, Html(html)).into_response()
}
