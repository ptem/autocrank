use crate::web::http::{load_ws_cached, require_thread};
use crate::web::state::AppState;
use crate::workspace::is_valid_slug;
use axum::{
    extract::{Path as AxPath, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use std::sync::Arc;

/// Legacy `/t/{thread}/routes` URLs redirect cleanly to the thread Board.
pub async fn routes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    if !is_valid_slug(&thread) {
        return Err((StatusCode::BAD_REQUEST, "Invalid thread slug").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let _td = require_thread(&cw.ws, &thread)?;
    Ok(Redirect::temporary(&format!("/t/{thread}/graph")).into_response())
}
