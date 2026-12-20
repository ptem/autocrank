use crate::web::http::{json_error, load_ws_cached_api, require_thread, verify_mutation_json};
use crate::web::state::{AppState, JobCancelOutcome, cancel_job, lock_jobs};
use crate::web::views::referee_report::build_referee_report_payload;
use crate::workspace::is_valid_slug;
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_core::Stream;
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::ReceiverStream;

async fn send_sse_line_or_shutdown(
    mpsc_tx: &tokio::sync::mpsc::Sender<Result<Event, Infallible>>,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
    line: String,
) -> bool {
    tokio::select! {
        biased;
        () = crate::subprocess::wait_for_cancel(shutdown_rx) => false,
        res = mpsc_tx.send(Ok(Event::default().data(line))) => res.is_ok(),
    }
}

pub(crate) fn stream_broadcast_logs(
    history: Vec<String>,
    rx_opt: Option<tokio::sync::broadcast::Receiver<String>>,
    is_done: bool,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Response {
    let (mpsc_tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        if *shutdown_rx.borrow() {
            return;
        }
        for line in history {
            if !send_sse_line_or_shutdown(&mpsc_tx, &mut shutdown_rx, line).await {
                return;
            }
        }
        let Some(mut rx) = rx_opt else {
            return;
        };
        if is_done {
            return;
        }
        loop {
            tokio::select! {
                biased;
                () = crate::subprocess::wait_for_cancel(&mut shutdown_rx) => break,
                () = mpsc_tx.closed() => break,
                msg = rx.recv() => match msg {
                    Ok(line) => {
                        if !send_sse_line_or_shutdown(&mpsc_tx, &mut shutdown_rx, line).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        let note = format!("[stream] ... skipped {skipped} log line(s) ...");
                        if !send_sse_line_or_shutdown(&mpsc_tx, &mut shutdown_rx, note).await {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });

    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        Box::pin(ReceiverStream::new(mpsc_rx));

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

pub async fn stream_job_handler(
    State(state): State<Arc<AppState>>,
    AxPath(job_id): AxPath<String>,
) -> Response {
    let (history, rx_opt) = {
        let guard = lock_jobs(&state);
        match guard.1.get(&job_id) {
            Some(rec) => (
                rec.lines.clone(),
                rec.tx
                    .as_ref()
                    .map(tokio::sync::broadcast::Sender::subscribe),
            ),
            None => return (StatusCode::NOT_FOUND, "Job not found").into_response(),
        }
    };
    let is_done = rx_opt.is_none();
    stream_broadcast_logs(history, rx_opt, is_done, state.shutdown_rx())
}

pub async fn cancel_job_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(job_id): AxPath<String>,
) -> Response {
    if let Err(resp) = verify_mutation_json(&state, &headers, None) {
        return resp;
    }
    match cancel_job(&state, &job_id) {
        JobCancelOutcome::Signalled => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "job_id": job_id,
                "cancelled": true,
            })),
        )
            .into_response(),
        JobCancelOutcome::AlreadyCancelled => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "job_id": job_id,
                "cancelled": true,
                "already_cancelled": true,
            })),
        )
            .into_response(),
        JobCancelOutcome::NotRunning => {
            json_error(StatusCode::CONFLICT, "Job has already finished")
        }
        JobCancelOutcome::NotCancellable => {
            json_error(StatusCode::BAD_REQUEST, "This job cannot be cancelled")
        }
        JobCancelOutcome::NotFound => json_error(StatusCode::NOT_FOUND, "Job not found"),
    }
}

/// Read-only-safe JSON endpoint returning current referee passes and chronological audit history
/// for a card (used by the Board inspector Reports modal).
pub async fn claim_referee_report_handler(
    State(state): State<Arc<AppState>>,
    AxPath((thread, claim)): AxPath<(String, String)>,
) -> Response {
    if !is_valid_slug(&thread) || !is_valid_slug(&claim) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid thread or claim slug");
    }
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let td = match require_thread(ws, &thread) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    if !td.claims.contains_key(&claim) {
        return json_error(StatusCode::NOT_FOUND, "Claim not found");
    }
    let ws_eval = cw.eval().await;
    let body = match build_referee_report_payload(td, &ws_eval, &claim) {
        Some(payload) => serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()),
        None => serde_json::json!({
            "card_title": td.claims[&claim].frontmatter.title,
            "card_ref": format!("{thread}/{claim}"),
            "governing_heading": "No referee reports yet",
            "governing_tone": "muted",
            "outdated_note": null,
            "passes": [],
            "history": [],
        })
        .to_string(),
    };
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}
