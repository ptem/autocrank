use super::library::{LibraryQuery, append_thread_param, resolve_library_thread};
use crate::library::set_excerpt_erratum;
use crate::web::http::{form_error_response, json_error, load_ws_api, verify_mutation, wants_json};
use crate::web::state::AppState;
use crate::web::views;
use crate::workspace::is_valid_slug;
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct SetExcerptErratumForm {
    csrf: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    superseded_by: Option<String>,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_erratum_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SetExcerptErratumForm>,
) -> Response {
    let json_mode = wants_json(&headers);
    let ex_base = append_thread_param(
        &format!("/library/{source}/e/{excerpt}"),
        form.t.as_deref(),
        &state.root,
    );
    let err_resp = |code: StatusCode, msg: String| {
        if json_mode {
            json_error(code, msg)
        } else if code == StatusCode::FORBIDDEN {
            (code, msg).into_response()
        } else {
            form_error_response(&headers, &ex_base, code, msg)
        }
    };
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return err_resp(code, msg);
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return if json_mode {
            json_error(StatusCode::BAD_REQUEST, "Invalid source or excerpt slug")
        } else {
            (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response()
        };
    }
    let clear = matches!(
        form.action.trim().to_ascii_lowercase().as_str(),
        "clear" | "0" | "false"
    );
    let note_opt = if clear {
        None
    } else {
        let trimmed = form.note.as_deref().map(str::trim).unwrap_or("");
        if trimmed.is_empty() {
            return err_resp(
                StatusCode::BAD_REQUEST,
                "Erratum note cannot be empty".into(),
            );
        }
        Some(trimmed)
    };
    let sup_opt = if clear {
        None
    } else {
        form.superseded_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let root_bg = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let note_bg = note_opt.map(str::to_string);
    let sup_bg = sup_opt.map(str::to_string);
    let res = state
        .run_evidence_blocking(move || {
            set_excerpt_erratum(
                &root_bg,
                &src_bg,
                &ex_bg,
                note_bg.as_deref(),
                sup_bg.as_deref(),
            )
        })
        .await;
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            return err_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            );
        }
    };
    match res {
        Ok(()) if json_mode => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "excerpt": excerpt,
            "erratum": note_opt,
            "superseded_by": sup_opt,
        }))
        .into_response(),
        Ok(()) => {
            let msg = if clear {
                "Erratum%20cleared"
            } else {
                "Erratum%20recorded"
            };
            let dest = append_thread_param(
                &format!("/library/{source}/e/{excerpt}?msg={msg}"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn excerpt_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let ws = load_ws_api(&state).await?;
    if !ws
        .library
        .excerpts
        .get(&source)
        .is_some_and(|m| m.contains_key(&excerpt))
    {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Library excerpt `{source}#{excerpt}` not found"),
        )
            .into_response());
    }
    let td = resolve_library_thread(&ws, q.t.as_deref(), false)?;
    let html = views::render_excerpt_preview_drawer(&ws, &td.slug, &source, &excerpt);
    Ok(Html(html).into_response())
}

pub async fn source_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if source.starts_with('@') {
        return super::library_spools::library_spool_item_page_handler(
            State(state),
            AxPath((source, "preview-drawer".to_string())),
            Query(q),
            headers,
        )
        .await;
    }
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source slug").into_response());
    }
    let ws = load_ws_api(&state).await?;
    if !ws.library.index.sources.contains_key(&source) {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        )
            .into_response());
    }
    let td = resolve_library_thread(&ws, q.t.as_deref(), false)?;
    let html = views::render_source_preview_drawer(&ws, &td.slug, &source);
    Ok(Html(html).into_response())
}
