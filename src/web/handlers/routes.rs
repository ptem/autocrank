use crate::web::http::{load_ws, require_thread};
use crate::web::state::AppState;
use axum::{
    extract::{Path as AxPath, State},
    response::{IntoResponse, Redirect, Response},
};
use std::sync::Arc;

/// Legacy `/t/{thread}/routes` URLs redirect cleanly to the thread Workbench, where pruned
/// approaches live as second-class `DEAD` cards.
pub async fn routes_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let _td = require_thread(&ws, &thread)?;
    Ok(Redirect::to(&format!("/t/{thread}")).into_response())
}
