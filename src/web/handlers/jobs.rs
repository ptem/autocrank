use crate::web::state::{AppState, lock_jobs};
use axum::{
    extract::{Path as AxPath, State},
    http::StatusCode,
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
