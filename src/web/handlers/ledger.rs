use crate::refactor::promote_convention;
use crate::web::http::{
    FlashQuery, form_error_response, load_ws, load_ws_api, load_ws_cached, require_thread,
    save_err_response, save_ok_response, verify_mutation, verify_mutation_json, wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views;
use crate::workspace::{
    ConventionEntryInput, is_valid_slug, remove_convention, remove_shared_convention,
    upsert_convention_entry,
};
use crate::workspace_ops::{AmbientScopePatch, AmbientScopeTarget, apply_ambient_scope_edit};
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
    #[serde(default)]
    symbol: String,
    #[serde(default)]
    definition: String,
    #[serde(default)]
    source_notation: String,
    #[serde(default)]
    katex_macro: String,
    #[serde(default)]
    tex: String,
    #[serde(default)]
    expanded_tex: String,
    #[serde(default)]
    typst: String,
    #[serde(default)]
    expanded_typst: String,
    #[serde(default)]
    origin: String,
}

#[derive(Deserialize)]
pub struct SaveAmbientScopeForm {
    csrf: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    standing_assumptions: String,
    #[serde(default)]
    replace_root_assumptions: Option<String>,
    #[serde(default)]
    defaults_text: String,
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
    let mut tex_opt = {
        let t = form.tex.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let typst_opt = {
        let t = form.typst.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let origin_opt = {
        let t = form.origin.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    if key.is_empty() {
        return conv_err("Convention key is required");
    }
    let mut katex_macro = if form.katex_macro.trim().is_empty() {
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
    // Keep `tex` in sync when editing a `tex`-backed (e.g. spool-adopted) convention via the
    // macro field (`\<key>=<exp>`), and clear `tex` if the user explicitly cleared or renamed it.
    if let Some((ref kt, ref vt)) = katex_macro {
        if tex_opt.is_some() {
            if kt == &format!("\\{key}") {
                tex_opt = Some(vt.clone());
                katex_macro = None;
            } else {
                tex_opt = None;
            }
        }
    } else if form.katex_macro.trim().is_empty() && tex_opt.is_some() {
        tex_opt = None;
    }
    if def.is_empty() && tex_opt.is_none() && typst_opt.is_none() && katex_macro.is_none() {
        return conv_err("Convention requires a symbol and definition, or a TeX/Typst macro");
    }
    let src_note = if form.source_notation.trim().is_empty() {
        None
    } else {
        Some(form.source_notation.trim().to_string())
    };
    let expanded_tex_opt = {
        let t = form.expanded_tex.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let expanded_typst_opt = {
        let t = form.expanded_typst.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let root_owned = state.root.clone();
    let thread_scope = (!is_shared).then(|| thread.clone());
    let key_owned = key.to_string();
    let sym_owned = sym.to_string();
    let def_owned = def.to_string();
    let res = tokio::task::spawn_blocking(move || {
        let input = ConventionEntryInput {
            symbol: &sym_owned,
            definition: &def_owned,
            katex_macro,
            source_notation: src_note,
            tex: tex_opt,
            expanded_tex: expanded_tex_opt,
            typst: typst_opt,
            expanded_typst: expanded_typst_opt,
            origin: origin_opt,
        };
        upsert_convention_entry(&root_owned, thread_scope.as_deref(), &key_owned, input)
    })
    .await
    .map_err(|e| anyhow::anyhow!("convention save task failed: {e}"))
    .and_then(|r| r);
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
        Err(e) => {
            let raw = e.to_string();
            let friendly = if raw.contains("sets `expanded_tex` without a base TeX macro") {
                "Expanded TeX requires a KaTeX macro (for example \\cI=\\mathcal{I}).".to_string()
            } else if raw.contains("sets `expanded_typst` without a base `typst` binding") {
                "Expanded Typst requires a base Typst binding (for example cal(I)).".to_string()
            } else if raw.contains("has arity mismatch:") {
                raw.replace("`tex`", "KaTeX macro")
                    .replace("`expanded_tex`", "Expanded TeX")
            } else if raw.contains("with `--def` also requires `--symbol`") {
                "Add a Symbol override, a KaTeX macro, or a Typst binding alongside the definition."
                    .to_string()
            } else {
                raw
            };
            conv_err(&friendly)
        }
    }
}

pub async fn save_ambient_scope_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Form(form): Form<SaveAmbientScopeForm>,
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
    let scope_err = |msg: &str| {
        if wants_json(&headers) {
            save_err_response(&headers, StatusCode::BAD_REQUEST, msg)
        } else {
            form_error_response(&headers, &ledger_url, StatusCode::BAD_REQUEST, msg)
        }
    };

    let defaults = match crate::conventions::parse_defaults_lines(&form.defaults_text) {
        Ok(m) => m,
        Err(msg) => return scope_err(&msg),
    };

    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let sa_clean = form.standing_assumptions.replace("\r\n", "\n");
    let sa_opt = (!sa_clean.trim().is_empty()).then(|| sa_clean.trim().to_string());
    let replace_root = if is_shared {
        None
    } else {
        Some(
            form.replace_root_assumptions
                .as_deref()
                .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")),
        )
    };
    let patch = AmbientScopePatch {
        standing_assumptions: Some(sa_opt),
        replace_root_assumptions: replace_root,
        replace_defaults: Some(defaults),
        set_default: None,
    };
    let target = if is_shared {
        AmbientScopeTarget::Shared
    } else {
        AmbientScopeTarget::Thread(&thread)
    };
    let _g = state.evidence_lock.lock().await;
    if let Ok(ws_loaded) = crate::workspace::Workspace::load(&state.root)
        && let Ok(prev) =
            crate::workspace_ops::preview_ambient_scope_edit(&ws_loaded, target, &patch)
        && prev.locked_cards > 0
    {
        let msg = if prev.locked_cards == 1 {
            format!(
                "Cannot modify standing setup while 1 card is statement-locked ({}); unlock it first.",
                prev.locked_samples.join(", ")
            )
        } else {
            format!(
                "Cannot modify standing setup while {} cards are statement-locked ({}); unlock them first.",
                prev.locked_cards,
                prev.locked_samples.join(", ")
            )
        };
        return scope_err(&msg);
    }
    match apply_ambient_scope_edit(&state.root, target, &patch) {
        Ok(impact) => {
            let msg = if impact.affected_cards > 0 {
                let card_w = if impact.affected_cards == 1 {
                    "card"
                } else {
                    "cards"
                };
                format!(
                    "Saved standing setup ({} {card_w} affected, {} stale, {} locked)",
                    impact.affected_cards, impact.stale_cards, impact.locked_cards
                )
            } else {
                "Saved standing setup".to_string()
            };
            save_ok_response(
                &headers,
                &format!("/t/{thread}/ledger?msg={}", percent_encode_query(&msg)),
            )
        }
        Err(e) => scope_err(&e.to_string()),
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
    let is_json = wants_json(&headers);
    let ws = if is_json {
        match load_ws_api(&state).await {
            Ok(ws) => ws,
            Err(resp) => return resp,
        }
    } else {
        match load_ws(&state).await {
            Ok(ws) => ws,
            Err(resp) => return resp,
        }
    };
    if let Err(resp) = require_thread(&ws, &thread) {
        return resp;
    }

    let is_shared = form.scope.trim().eq_ignore_ascii_case("shared");
    let root_owned = state.root.clone();
    let thread_owned = thread.clone();
    let key_owned = key.to_string();
    let res = tokio::task::spawn_blocking(move || {
        if is_shared {
            remove_shared_convention(&root_owned, &key_owned)
        } else {
            remove_convention(&root_owned, &thread_owned, &key_owned)
        }
    })
    .await
    .map_err(|e| anyhow::anyhow!("convention delete task failed: {e}"))
    .and_then(|r| r);
    match res {
        Ok(out) if is_json => axum::Json(serde_json::json!({
            "ok": true,
            "reverted_override": out.reverted_override,
        }))
        .into_response(),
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
