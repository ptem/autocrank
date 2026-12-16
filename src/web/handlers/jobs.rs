use crate::web::http::{json_error, verify_mutation_json};
use crate::web::state::{AppState, JobCancelOutcome, cancel_job, lock_jobs};
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_core::Stream;
use std::convert::Infallible;
use std::sync::Arc;
use tokio_stream::wrappers::ReceiverStream;

pub(crate) fn stream_broadcast_logs(
    history: Vec<String>,
    rx_opt: Option<tokio::sync::broadcast::Receiver<String>>,
    is_done: bool,
) -> Response {
    let (mpsc_tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(256);
    tokio::spawn(async move {
        for line in history {
            if mpsc_tx.send(Ok(Event::default().data(line))).await.is_err() {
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
                () = mpsc_tx.closed() => break,
                msg = rx.recv() => match msg {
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
    stream_broadcast_logs(history, rx_opt, is_done)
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
