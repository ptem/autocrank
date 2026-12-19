use crate::library::{
    CreateExcerptOpts, SaveExcerptError, create_excerpt_with_meta, parse_locator_input,
    save_excerpt_raw, set_excerpt_status, set_excerpt_suspect_with_reason,
    verify_all_source_excerpts,
};
use crate::model::ExcerptStatus;
use crate::web::http::{
    form_error_response, html_partial_vary, is_partial_request, json_error, json_partial_vary,
    load_ws, load_ws_api, load_ws_cached, require_default_thread,
    require_default_thread_or_redirect, save_err_response, save_ok_response, verify_mutation,
    wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views::{self, LibraryViewOpts};
use crate::workspace::{find_active_audit_cards, is_valid_slug};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct LibraryQuery {
    q: Option<String>,
    pub(super) t: Option<String>,
    tab: Option<String>,
    from: Option<String>,
    page: Option<String>,
    msg: Option<String>,
    err: Option<String>,
}

fn parse_optional_page(raw: Option<&str>) -> Option<u32> {
    raw.and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&p| p > 0 && p <= 5000)
}

pub(super) fn resolve_library_thread<'a>(
    ws: &'a crate::workspace::Workspace,
    t: Option<&str>,
    redir: bool,
) -> Result<&'a crate::workspace::ThreadData, Response> {
    if let Some(slug) = t.map(str::trim).filter(|s| !s.is_empty())
        && let Some(td) = ws.threads.get(slug)
    {
        return Ok(td);
    }
    if redir {
        require_default_thread_or_redirect(ws)
    } else {
        require_default_thread(ws)
    }
}

pub(super) fn append_thread_param(url: &str, t: Option<&str>, root: &std::path::Path) -> String {
    let Some(slug) = t
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_valid_slug(s))
    else {
        return url.to_string();
    };
    if !root.join("threads").join(slug).is_dir() {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}t={}", percent_encode_query(slug))
}

pub async fn library_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    let td = resolve_library_thread(ws, q.t.as_deref(), !is_partial_request(&headers))?;
    let snap = cw.library_snapshot(td, state.mode);
    if is_partial_request(&headers) {
        return Ok(json_partial_vary(snap.as_ref()));
    }
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page_cached(
        ws,
        td,
        LibraryViewOpts {
            selected_source: None,
            selected_excerpt: None,
            initial_tab: q.tab.as_deref(),
            from_card: q.from.as_deref(),
            initial_page: parse_optional_page(q.page.as_deref()),
            search_query: q.q.as_deref(),
            flash: q.msg.as_deref(),
            flash_err: q.err.as_deref(),
            static_depth: 0,
        },
        (*snap).clone(),
        None,
        chrome,
    )))
}

pub async fn library_source_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    if !ws.library.index.sources.contains_key(&source) {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        )
            .into_response());
    }
    let td = resolve_library_thread(ws, q.t.as_deref(), !is_partial_request(&headers))?;
    let snap = cw.library_snapshot(td, state.mode);
    if is_partial_request(&headers) {
        return Ok(json_partial_vary(snap.as_ref()));
    }
    let detail = cw
        .source_detail(td, &source, state.mode)
        .map(|d| (*d).clone());
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page_cached(
        ws,
        td,
        LibraryViewOpts {
            selected_source: Some(&source),
            selected_excerpt: None,
            initial_tab: q.tab.as_deref(),
            from_card: q.from.as_deref(),
            initial_page: parse_optional_page(q.page.as_deref()),
            search_query: q.q.as_deref(),
            flash: q.msg.as_deref(),
            flash_err: q.err.as_deref(),
            static_depth: 0,
        },
        (*snap).clone(),
        detail,
        chrome,
    )))
}

pub async fn library_excerpt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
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
    let td = resolve_library_thread(ws, q.t.as_deref(), !is_partial_request(&headers))?;
    let snap = cw.library_snapshot(td, state.mode);
    if is_partial_request(&headers) {
        return Ok(json_partial_vary(snap.as_ref()));
    }
    let detail = cw
        .source_detail(td, &source, state.mode)
        .map(|d| (*d).clone());
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page_cached(
        ws,
        td,
        LibraryViewOpts {
            selected_source: Some(&source),
            selected_excerpt: Some(&excerpt),
            initial_tab: q.tab.as_deref(),
            from_card: q.from.as_deref(),
            initial_page: parse_optional_page(q.page.as_deref()),
            search_query: q.q.as_deref(),
            flash: q.msg.as_deref(),
            flash_err: q.err.as_deref(),
            static_depth: 0,
        },
        (*snap).clone(),
        detail,
        chrome,
    )))
}

pub async fn library_excerpt_context_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    let Some(prompt) = crate::workspace::build_excerpt_context_prompt(&ws, &source, &excerpt)
    else {
        return Err((StatusCode::NOT_FOUND, "Excerpt not found").into_response());
    };
    Ok((
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )],
        prompt,
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct NewExcerptForm {
    csrf: String,
    title: String,
    #[serde(default)]
    locator: String,
    #[serde(default)]
    page_start: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_new_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<NewExcerptForm>,
) -> Response {
    let json_mode = wants_json(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if json_mode {
            json_error(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    if !is_valid_slug(&source) {
        return if json_mode {
            json_error(StatusCode::BAD_REQUEST, "Invalid source slug")
        } else {
            (StatusCode::BAD_REQUEST, "Invalid source slug").into_response()
        };
    }
    let _ev_guard = state.evidence_lock.lock().await;
    let lib = crate::library::load_library(&state.root);
    let src_entry = lib.index.sources.get(&source);
    let raw_loc = if !form.locator.trim().is_empty() {
        form.locator.trim()
    } else {
        form.page_start.trim()
    };
    let (pages, page_num, locator) = parse_locator_input(raw_loc, src_entry);
    let body_opt = (!form.body.trim().is_empty()).then_some(form.body.trim());
    let note_opt = (!form.note.trim().is_empty()).then_some(form.note.trim());
    match create_excerpt_with_meta(
        &state.root,
        &source,
        form.title.trim(),
        CreateExcerptOpts {
            pages: pages.as_deref(),
            page_start: page_num,
            locator: locator.as_deref(),
            initial_status: ExcerptStatus::Draft,
            body: body_opt,
            note: note_opt,
            ..CreateExcerptOpts::default()
        },
    ) {
        Ok((ex_slug, _)) => {
            if json_mode {
                return axum::Json(serde_json::json!({
                    "ok": true,
                    "source": source,
                    "excerpt": ex_slug,
                }))
                .into_response();
            }
            let dest = append_thread_param(
                &format!("/library/{source}/e/{ex_slug}"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => {
            if json_mode {
                return json_error(StatusCode::BAD_REQUEST, e.to_string());
            }
            let base = append_thread_param(
                &format!("/library/{source}"),
                form.t.as_deref(),
                &state.root,
            );
            form_error_response(&headers, &base, StatusCode::BAD_REQUEST, e.to_string())
        }
    }
}

#[derive(Deserialize)]
pub struct SaveExcerptForm {
    csrf: String,
    expected_sha256: String,
    raw_text: String,
    #[serde(default)]
    verify: Option<String>,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_save_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SaveExcerptForm>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return save_err_response(&headers, code, msg);
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return save_err_response(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid source or excerpt slug",
        );
    }
    let _ev_guard = state.evidence_lock.lock().await;
    let want_verify = form.verify.as_deref() == Some("1");
    let root_bg = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let raw_bg = form.raw_text;
    let sha_bg = form.expected_sha256;
    let res = tokio::task::spawn_blocking(move || {
        save_excerpt_raw(&root_bg, &src_bg, &ex_bg, &raw_bg, &sha_bg, want_verify)
    })
    .await;
    let outcome = match res {
        Ok(Ok(out)) => out,
        Ok(Err(SaveExcerptError::BadInput(m))) => {
            return save_err_response(&headers, StatusCode::BAD_REQUEST, m);
        }
        Ok(Err(SaveExcerptError::NotFound(m))) => {
            return save_err_response(&headers, StatusCode::NOT_FOUND, m);
        }
        Ok(Err(SaveExcerptError::Conflict(m))) => {
            return save_err_response(&headers, StatusCode::CONFLICT, m);
        }
        Ok(Err(SaveExcerptError::Internal(e))) => {
            return save_err_response(&headers, StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        Err(e) => {
            return save_err_response(
                &headers,
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            );
        }
    };
    let msg = if outcome.verified {
        "Saved%20%26%20verified"
    } else {
        "Saved"
    };
    let dest = append_thread_param(
        &format!("/library/{source}/e/{excerpt}?msg={msg}"),
        form.t.as_deref(),
        &state.root,
    );
    save_ok_response(&headers, &dest)
}

#[derive(Deserialize)]
pub struct AuditExcerptForm {
    csrf: String,
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    rewire: Option<String>,
}

pub async fn library_audit_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<AuditExcerptForm>,
) -> Response {
    let json_mode = wants_json(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if json_mode {
            json_error(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return if json_mode {
            json_error(StatusCode::BAD_REQUEST, "Invalid source or excerpt slug")
        } else {
            (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response()
        };
    }
    let ws = match load_ws(&state) {
        Ok(ws) => ws,
        Err(resp) => return resp,
    };
    if !ws
        .library
        .excerpts
        .get(&source)
        .is_some_and(|m| m.contains_key(&excerpt))
    {
        return if json_mode {
            json_error(StatusCode::NOT_FOUND, "Excerpt not found")
        } else {
            (StatusCode::NOT_FOUND, "Excerpt not found").into_response()
        };
    }
    let target_thread = form
        .thread
        .as_deref()
        .map(str::trim)
        .filter(|t| is_valid_slug(t) && ws.threads.contains_key(*t))
        .map(str::to_string)
        .or_else(|| require_default_thread(&ws).ok().map(|td| td.slug.clone()));
    let ex_base = format!("/library/{source}/e/{excerpt}");
    let Some(target_thread) = target_thread else {
        return if json_mode {
            json_error(
                StatusCode::BAD_REQUEST,
                "No threads exist yet; create a thread first",
            )
        } else {
            form_error_response(
                &headers,
                &ex_base,
                StatusCode::BAD_REQUEST,
                "No threads exist yet; create a thread first",
            )
        };
    };
    let active_audits = find_active_audit_cards(&ws, &source, &excerpt);
    let existing_active = active_audits
        .iter()
        .find(|(t, _)| t == &target_thread)
        .or_else(|| active_audits.first())
        .cloned();
    let want_rewire = matches!(
        form.rewire
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1" | "true" | "on" | "yes")
    );
    if let Some((ot, oc)) = existing_active {
        if json_mode {
            return axum::Json(serde_json::json!({
                "ok": true,
                "thread": ot,
                "card": oc,
                "already_exists": true,
                "rewired": 0,
                "url": format!("/t/{ot}/graph?card={oc}"),
            }))
            .into_response();
        }
        let msg = if want_rewire {
            "Already%20audited%20by%20this%20card%20(rewire%20skipped)"
        } else {
            "Already%20audited%20by%20this%20card"
        };
        return Redirect::to(&format!("/t/{ot}/graph?card={oc}&msg={msg}")).into_response();
    }
    let ex_ref = format!("{source}#{excerpt}");
    match crate::workspace::create_card_from_excerpt(
        &state.root,
        &target_thread,
        &ex_ref,
        crate::workspace::FromExcerptOptions {
            rewire: want_rewire,
            ..Default::default()
        },
    ) {
        Ok(out) => {
            if json_mode {
                return axum::Json(serde_json::json!({
                    "ok": true,
                    "thread": target_thread,
                    "card": out.slug,
                    "already_exists": false,
                    "rewired": out.rewired_citers.len(),
                    "url": format!("/t/{target_thread}/graph?card={}", out.slug),
                }))
                .into_response();
            }
            let msg = if want_rewire && !out.rewired_citers.is_empty() {
                percent_encode_query(&format!(
                    "Created audit card (rewired {} citer(s))",
                    out.rewired_citers.len()
                ))
            } else {
                "Created%20audit%20card".to_string()
            };
            Redirect::to(&format!(
                "/t/{target_thread}/graph?card={}&msg={msg}",
                out.slug
            ))
            .into_response()
        }
        Err(e) => {
            if json_mode {
                json_error(StatusCode::BAD_REQUEST, e.to_string())
            } else {
                form_error_response(&headers, &ex_base, StatusCode::BAD_REQUEST, e.to_string())
            }
        }
    }
}

#[derive(Deserialize)]
pub struct SetExcerptSuspectForm {
    csrf: String,
    suspect: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

pub async fn library_suspect_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SetExcerptSuspectForm>,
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
    let flag = match form.suspect.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        other => {
            return err_resp(
                StatusCode::BAD_REQUEST,
                format!("Invalid suspect value `{other}`"),
            );
        }
    };
    let _ev_guard = state.evidence_lock.lock().await;
    let root_bg = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let reason_bg = form.reason.clone();
    let res = tokio::task::spawn_blocking(move || {
        set_excerpt_suspect_with_reason(&root_bg, &src_bg, &ex_bg, flag, reason_bg.as_deref())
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
            "suspect": flag,
        }))
        .into_response(),
        Ok(()) => {
            let msg = if flag {
                "Excerpt%20flagged%20as%20suspect"
            } else {
                "Suspect%20flag%20cleared"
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

#[derive(Deserialize)]
pub struct VerifyExcerptForm {
    csrf: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    advance: Option<String>,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_verify_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<VerifyExcerptForm>,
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
    let target_status = match form.status.as_deref().map(str::trim) {
        None | Some("") | Some("verified") => ExcerptStatus::Verified,
        Some("draft") => ExcerptStatus::Draft,
        Some("ocr_unverified") => ExcerptStatus::OcrUnverified,
        Some(other) => {
            return err_resp(
                StatusCode::BAD_REQUEST,
                format!(
                    "Invalid excerpt status `{other}` (expected verified, draft, or ocr_unverified)"
                ),
            );
        }
    };
    let _ev_guard = state.evidence_lock.lock().await;
    let root_bg = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let res = tokio::task::spawn_blocking(move || {
        set_excerpt_status(&root_bg, &src_bg, &ex_bg, target_status)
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
        Ok(_) if json_mode => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "excerpt": excerpt,
            "status": target_status.label()
        }))
        .into_response(),
        Ok(_) => {
            let want_advance =
                target_status == ExcerptStatus::Verified && form.advance.as_deref() == Some("1");
            if want_advance {
                let lib_after = crate::library::load_library(&state.root);
                if let Some((next_sid, next_ex)) =
                    lib_after.next_unverified_excerpt(&source, &excerpt)
                {
                    let dest = append_thread_param(
                        &format!("/library/{next_sid}/e/{next_ex}?msg=Excerpt%20verified"),
                        form.t.as_deref(),
                        &state.root,
                    );
                    return Redirect::to(&dest).into_response();
                }
                let dest = append_thread_param(
                    &format!("/library/{source}/e/{excerpt}?msg=All%20excerpts%20verified"),
                    form.t.as_deref(),
                    &state.root,
                );
                return Redirect::to(&dest).into_response();
            }
            let msg = if target_status == ExcerptStatus::Verified {
                "Excerpt%20verified"
            } else {
                "Excerpt%20verification%20reverted"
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

#[derive(Deserialize)]
pub struct VerifyAllExcerptsForm {
    csrf: String,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_verify_all_excerpts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<VerifyAllExcerptsForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) {
        return (StatusCode::BAD_REQUEST, "Invalid source slug").into_response();
    }
    let _ev_guard = state.evidence_lock.lock().await;
    let root_bg = state.root.clone();
    let src_bg = source.clone();
    let res =
        tokio::task::spawn_blocking(move || verify_all_source_excerpts(&root_bg, &src_bg)).await;
    let res = match res {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
                .into_response();
        }
    };
    match res {
        Ok((n_ex, _)) => {
            let dest = append_thread_param(
                &format!("/library/{source}?msg=Verified%20{n_ex}%20excerpt(s)"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => {
            let base = append_thread_param(
                &format!("/library/{source}"),
                form.t.as_deref(),
                &state.root,
            );
            form_error_response(&headers, &base, StatusCode::BAD_REQUEST, e.to_string())
        }
    }
}
