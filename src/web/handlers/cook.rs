use crate::cook::{CookOptions, run_cook};
use crate::drivers::load_drivers;
use crate::web::views;
use crate::web::{AppState, load_ws, lock_jobs, register_job, require_thread, verify_mutation};
use crate::workspace::is_valid_slug;
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        Html, IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use chrono::Utc;
use futures_core::Stream;
use serde::Deserialize;
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::ReceiverStream;

#[derive(Deserialize, Default)]
pub struct RunsQuery {
    job: Option<String>,
}

pub async fn runs_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<RunsQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    let drivers = load_drivers(&state.root).unwrap_or_default();
    Ok(Html(views::render_runs_page(
        &ws,
        td,
        &drivers,
        q.job.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct StartCookForm {
    csrf: String,
    claim: Option<String>,
    max_steps: usize,
    timeout_mins: u64,
    dev_driver: String,
    referee_driver: String,
}

pub async fn start_cook_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<StartCookForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let job_id = format!("cook-{}", Utc::now().timestamp_millis());
    let tx = register_job(&state, job_id.clone());

    let (dev_effort, referee_effort) = match crate::workspace::Workspace::load(&state.root) {
        Ok(ws) => {
            let eff = crate::settings::load_effective_settings(&ws);
            (eff.default_dev_effort, eff.default_referee_effort)
        }
        Err(_) => (
            crate::model::EffortLevel::High,
            crate::model::EffortLevel::High,
        ),
    };

    let opts = CookOptions {
        thread: thread.clone(),
        claim: form.claim.filter(|s| !s.trim().is_empty()),
        max_steps: form.max_steps.clamp(1, 12),
        step_timeout_secs: form.timeout_mins.clamp(1, 60) * 60,
        dev_driver: form.dev_driver,
        referee_driver: form.referee_driver,
        dev_model: None,
        referee_model: None,
        dev_effort,
        referee_effort,
    };

    let state_bg = state;
    let jid_bg = job_id.clone();
    tokio::spawn(async move {
        let mut rx_store = tx.subscribe();
        let state_log = state_bg.clone();
        let jid_log = jid_bg.clone();
        tokio::spawn(async move {
            loop {
                match rx_store.recv().await {
                    Ok(line) => {
                        if let Ok(mut guard) = state_log.jobs.lock()
                            && let Some((buf, _)) = guard.1.get_mut(&jid_log)
                        {
                            if buf.len() >= 500 {
                                let excess = buf.len() + 1 - 500;
                                buf.drain(0..excess);
                            }
                            buf.push(line);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        match run_cook(&state_bg.root, opts, Some(tx.clone())).await {
            Ok(branch) => {
                let _ = tx.send(format!("[done] branch={branch}"));
            }
            Err(e) => {
                let _ = tx.send(format!("[error] {e:#}"));
            }
        }
    });

    Redirect::to(&format!("/t/{thread}/runs?job={job_id}")).into_response()
}

pub async fn stream_job_handler(
    State(state): State<Arc<AppState>>,
    AxPath(job_id): AxPath<String>,
) -> Response {
    let (history, mut rx) = {
        let guard = lock_jobs(&state);
        match guard.1.get(&job_id) {
            Some((buf, tx)) => (buf.clone(), tx.subscribe()),
            None => return (StatusCode::NOT_FOUND, "Job not found").into_response(),
        }
    };

    let (mpsc_tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        for line in history {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
                return;
            }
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
