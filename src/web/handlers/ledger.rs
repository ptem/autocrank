use crate::refactor::promote_convention;
use crate::web::http::{
    FlashQuery, form_error_response, load_ws, load_ws_cached, require_thread, save_err_response,
    save_ok_response, verify_mutation, verify_mutation_json, wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views;
use crate::workspace::{
    add_convention, add_shared_convention, is_valid_slug, remove_convention,
    remove_shared_convention,
};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

pub async fn ledger_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<FlashQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval().await;
    let chrome = state
        .page_chrome()
        .await
        .with_thread_board_attention(&td.slug, &ws_eval);
    Ok(Html(views::render_ledger_page(
        ws,
        td,
        q.msg.as_deref(),
        q.err.as_deref(),
        chrome,
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct SaveConventionForm {
    csrf: String,
    #[serde(default)]
    scope: String,
    key: String,
    symbol: String,
    definition: String,
    #[serde(default)]
    source_notation: String,
    #[serde(default)]
    katex_macro: String,
}

pub async fn save_convention_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<SaveConventionForm>,
) -> Response {
    if wants_json(&headers) {
        if let Err(resp) = verify_mutation_json(&state, &headers, Some(&form.csrf)) {
            return resp;
        }
    } else if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return save_err_response(&headers, StatusCode::BAD_REQUEST, "Invalid thread slug");
    }
    let ledger_url = format!("/t/{thread}/ledger");
    let conv_err = |msg: &str| {
        if wants_json(&headers) {
            save_err_response(&headers, StatusCode::BAD_REQUEST, msg)
        } else {
            form_error_response(&headers, &ledger_url, StatusCode::BAD_REQUEST, msg)
        }
    };
    let key = form.key.trim();
    let sym_owned = form.symbol.replace("\r\n", "\n");
    let sym = sym_owned.trim();
    let def = form.definition.trim();
    if key.is_empty() || sym.is_empty() || def.is_empty() {
        return conv_err("Convention key, symbol, and definition are required");
    }
    let katex_macro = if form.katex_macro.trim().is_empty() {
        None
    } else if let Some((k, v)) = form.katex_macro.trim().split_once('=') {
        let kt = k.trim();
        let vt = v.trim();
        if kt.is_empty() || vt.is_empty() {
            return conv_err("Invalid KaTeX macro (expected `\\macro=\\expansion`)");
        }
        Some((kt.to_string(), vt.to_string()))
    } else {
        return conv_err("Invalid KaTeX macro (expected `\\macro=\\expansion`)");
    };
    let src_note = if form.source_notation.trim().is_empty() {
        None
    } else {
        Some(form.source_notation.trim().to_string())
    };
    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let res = if is_shared {
        add_shared_convention(&state.root, key, sym, def, katex_macro, src_note)
    } else {
        add_convention(&state.root, &thread, key, sym, def, katex_macro, src_note)
    };
    let anchor = if is_shared {
        format!("shared-conv-{}", percent_encode_query(key))
    } else {
        format!("conv-{}", percent_encode_query(key))
    };
    match res {
        Ok(()) => save_ok_response(
            &headers,
            &format!("/t/{thread}/ledger?msg=Saved%20convention#{anchor}"),
        ),
        Err(e) => conv_err(&e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct DeleteConventionForm {
    csrf: String,
    #[serde(default)]
    scope: String,
    key: String,
}

pub async fn delete_convention_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<DeleteConventionForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let ledger_url = format!("/t/{thread}/ledger");
    let key = form.key.trim();
    if key.is_empty() {
        return form_error_response(
            &headers,
            &ledger_url,
            StatusCode::BAD_REQUEST,
            "Convention key is required",
        );
    }
    let ws = match load_ws(&state).await {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_thread(&ws, &thread) {
        return resp;
    }

    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let res = if is_shared {
        remove_shared_convention(&state.root, key)
    } else {
        remove_convention(&state.root, &thread, key)
    };
    match res {
        Ok(out) if out.reverted_override => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Reverted%20override%20to%20shared#shared-conv-{}",
            percent_encode_query(key)
        ))
        .into_response(),
        Ok(_) => {
            Redirect::to(&format!("/t/{thread}/ledger?msg=Removed%20convention")).into_response()
        }
        Err(e) => form_error_response(
            &headers,
            &ledger_url,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
pub struct PromoteConventionForm {
    csrf: String,
    key: String,
}

pub async fn promote_convention_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<PromoteConventionForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&thread) {
        return (StatusCode::BAD_REQUEST, "Invalid thread slug").into_response();
    }
    let ledger_url = format!("/t/{thread}/ledger");
    let key = form.key.trim();
    if key.is_empty() {
        return form_error_response(
            &headers,
            &ledger_url,
            StatusCode::BAD_REQUEST,
            "Convention key is required",
        );
    }
    match promote_convention(&state.root, &thread, key) {
        Ok(()) => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Promoted%20convention%20to%20shared#shared-conv-{}",
            percent_encode_query(key)
        ))
        .into_response(),
        Err(e) => form_error_response(
            &headers,
            &ledger_url,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ),
    }
}
