use super::FlashQuery;
use crate::web::views;
use crate::web::{AppState, load_ws, percent_encode_query, require_thread, verify_mutation};
use crate::workspace::{
    add_convention, add_shared_convention, promote_convention, remove_convention,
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
    let ws = load_ws(&state)?;
    let td = require_thread(&ws, &thread)?;
    Ok(Html(views::render_ledger_page(
        &ws,
        td,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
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
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let key = form.key.trim();
    let sym = form.symbol.trim();
    let def = form.definition.trim();
    if key.is_empty() || sym.is_empty() || def.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "Convention key, symbol, and definition are required",
        )
            .into_response();
    }
    let katex_macro = if form.katex_macro.trim().is_empty() {
        None
    } else if let Some((k, v)) = form.katex_macro.trim().split_once('=') {
        let kt = k.trim();
        let vt = v.trim();
        if kt.is_empty() || vt.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                "Invalid KaTeX macro (expected `\\macro=\\expansion`)",
            )
                .into_response();
        }
        Some((kt.to_string(), vt.to_string()))
    } else {
        return (
            StatusCode::BAD_REQUEST,
            "Invalid KaTeX macro (expected `\\macro=\\expansion`)",
        )
            .into_response();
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
        Ok(()) => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Saved%20convention#{anchor}",
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    let key = form.key.trim();
    if key.is_empty() {
        return (StatusCode::BAD_REQUEST, "Convention key is required").into_response();
    }
    let ws = match load_ws(&state) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    if let Err(resp) = require_thread(&ws, &thread) {
        return resp;
    }

    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let is_reverting_override = !is_shared && ws.conventions.symbols.contains_key(key);

    if !is_reverting_override {
        let mut card_refs = 0usize;
        if is_shared {
            for otd in ws.threads.values() {
                if otd.conventions.symbols.contains_key(key) {
                    continue;
                }
                for oc in otd.claims.values() {
                    if oc.frontmatter.conventions.iter().any(|k| k == key) {
                        card_refs += 1;
                    }
                }
            }
        } else if let Some(td) = ws.threads.get(&thread) {
            for oc in td.claims.values() {
                if oc.frontmatter.conventions.iter().any(|k| k == key) {
                    card_refs += 1;
                }
            }
        }
        let mut excerpt_refs = 0usize;
        if is_shared {
            for ex_map in ws.library.excerpts.values() {
                for ex_doc in ex_map.values() {
                    if ex_doc.frontmatter.conventions.iter().any(|k| k == key) {
                        excerpt_refs += 1;
                    }
                }
            }
        }
        if card_refs > 0 || excerpt_refs > 0 {
            return (
                StatusCode::BAD_REQUEST,
                format!(
                    "Cannot delete convention `{key}`: still referenced by {card_refs} card(s) and {excerpt_refs} excerpt(s)"
                ),
            )
                .into_response();
        }
    }

    let res = if is_shared {
        remove_shared_convention(&state.root, key)
    } else {
        remove_convention(&state.root, &thread, key)
    };
    match res {
        Ok(()) if is_reverting_override => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Reverted%20override%20to%20shared#shared-conv-{}",
            percent_encode_query(key)
        ))
        .into_response(),
        Ok(()) => {
            Redirect::to(&format!("/t/{thread}/ledger?msg=Removed%20convention")).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    let key = form.key.trim();
    if key.is_empty() {
        return (StatusCode::BAD_REQUEST, "Convention key is required").into_response();
    }
    match promote_convention(&state.root, &thread, key) {
        Ok(()) => Redirect::to(&format!(
            "/t/{thread}/ledger?msg=Promoted%20convention%20to%20shared#shared-conv-{}",
            percent_encode_query(key)
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}
