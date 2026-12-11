use crate::library::{
    add_arxiv_source, add_url_pdf, create_excerpt, excerpt_matches_source_tex, fetch_arxiv_preview,
    find_arxiv_theorems, normalize_arxiv_id, remove_excerpt_verify_receipt, search_library_in_data,
    set_excerpt_status, set_excerpt_suspect, split_excerpt_body, split_excerpt_frontmatter,
    verify_all_source_excerpts, write_excerpt_verify_receipt,
};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::{evaluate_workspace, restamp_legacy_receipts};
use crate::model::{ExcerptStatus, ExcerptVerifyMethod};
use crate::web::views;
use crate::web::{
    AppState, html_partial_vary, is_partial_request, json_partial_vary, load_ws,
    require_default_thread, serve_pdf_file, verify_mutation,
};
use crate::workspace::{is_valid_slug, safe_join};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::fs;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct LibraryQuery {
    q: Option<String>,
    thm: Option<String>,
    msg: Option<String>,
}

pub async fn library_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let search_report = match q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(query_str) => {
            let root = state.root.clone();
            let lib = ws.library.clone();
            let query_owned = query_str.to_string();
            match tokio::task::spawn_blocking(move || {
                search_library_in_data(&root, &lib, &query_owned, None, 50)
            })
            .await
            {
                Ok(rep) => Some(rep),
                Err(_) => Some(search_library_in_data(
                    &state.root,
                    &ws.library,
                    query_str,
                    None,
                    50,
                )),
            }
        }
        None => None,
    };
    let (thm_query, thm_hits, thm_err) = if state.mode.is_read_only() {
        (None, Vec::new(), None)
    } else {
        match q.thm.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(tq) => match find_arxiv_theorems(tq, 8).await {
                Ok(list) => (Some(tq), list, None),
                Err(e) => (Some(tq), Vec::new(), Some(e.to_string())),
            },
            None => (None, Vec::new(), None),
        }
    };
    let has_search = !q.q.as_deref().unwrap_or("").trim().is_empty() || thm_query.is_some();
    let first_src = if !has_search {
        ws.library.index.sources.keys().next().map(|s| s.as_str())
    } else {
        None
    };
    if is_partial_request(&headers) {
        let partial = views::render_library_partial(
            &ws,
            td,
            first_src,
            None,
            q.q.as_deref(),
            search_report.as_ref(),
            thm_query,
            &thm_hits,
            thm_err.as_deref(),
            q.msg.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        first_src,
        None,
        q.q.as_deref(),
        search_report.as_ref(),
        thm_query,
        &thm_hits,
        thm_err.as_deref(),
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    )))
}

#[derive(Deserialize)]
pub struct PreviewArxivQuery {
    id: String,
}

pub async fn library_preview_arxiv_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PreviewArxivQuery>,
) -> Response {
    if state.mode.is_read_only() {
        return (
            StatusCode::FORBIDDEN,
            "Outbound arXiv preview is disabled in --read-only mode",
        )
            .into_response();
    }
    match fetch_arxiv_preview(&q.id).await {
        Ok(p) => {
            let authors = if p.authors.is_empty() {
                "Unknown authors".to_string()
            } else {
                p.authors.join(", ")
            };
            let aid_esc = escape_html(&p.arxiv_id);
            let abs_rendered = render_markdown_with_math(&p.summary);
            Html(format!(
                r#"<div class="excerpt-inline" style="margin-top:8px">
  <div class="small muted" style="margin-bottom:6px"><strong>{authors}</strong>{date} &middot; <a href="https://arxiv.org/abs/{aid_esc}" target="_blank" rel="noopener">arXiv abs &nearr;</a> &middot; <a href="https://arxiv.org/pdf/{aid_esc}.pdf" target="_blank" rel="noopener">Open PDF &nearr;</a></div>
  <div class="prose" style="font-size:13.5px">{abs_rendered}</div>
</div>"#,
                authors = escape_html(&authors),
                date = if p.published.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", escape_html(&p.published))
                },
            ))
            .into_response()
        }
        Err(e) => Html(format!(
            r#"<div class="alert inline error" style="margin-top:8px">{}</div>"#,
            escape_html(&e.to_string())
        ))
        .into_response(),
    }
}

pub async fn library_source_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    if is_partial_request(&headers) {
        let partial = views::render_library_partial(
            &ws,
            td,
            Some(&source),
            None,
            None,
            None,
            None,
            &[],
            None,
            q.msg.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        Some(&source),
        None,
        None,
        None,
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    )))
}

pub async fn library_excerpt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    if is_partial_request(&headers) {
        let partial = views::render_library_partial(
            &ws,
            td,
            Some(&source),
            Some(&excerpt),
            None,
            None,
            None,
            &[],
            None,
            q.msg.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        Some(&source),
        Some(&excerpt),
        None,
        None,
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    )))
}

pub async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let ws = load_ws(&state)?;
    let Some(rel) = ws
        .library
        .index
        .sources
        .get(&source)
        .and_then(|s| s.pdf_blob.as_deref())
    else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let lib_dir = state.root.join("library");
    let path = match safe_join(&lib_dir, rel) {
        Ok(p) if p.is_file() => p,
        _ => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path, &headers, true))
}

#[derive(Deserialize)]
pub struct AddArxivForm {
    csrf: String,
    arxiv_id: String,
}

pub async fn library_add_arxiv_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AddArxivForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let target = form.arxiv_id.trim();
    if let Some(aid) = normalize_arxiv_id(target) {
        match add_arxiv_source(&state.root, &aid, None).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20arXiv%20source")).into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    } else if target.starts_with("https://") || target.starts_with("http://") {
        match add_url_pdf(&state.root, target, None, None).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20PDF%20source")).into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        }
    } else {
        (
            StatusCode::BAD_REQUEST,
            "Expected an arXiv ID (e.g. 2412.04241) or direct http(s):// PDF URL",
        )
            .into_response()
    }
}

#[derive(Deserialize)]
pub struct NewExcerptForm {
    csrf: String,
    title: String,
    #[serde(default)]
    page_start: String,
}

pub async fn library_new_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<NewExcerptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let page_num = form.page_start.trim().parse::<u32>().ok();
    let pages_str = page_num.map(|p| p.to_string());
    match create_excerpt(
        &state.root,
        &source,
        form.title.trim(),
        pages_str.as_deref(),
        page_num,
        ExcerptStatus::Draft,
    ) {
        Ok((ex_slug, _)) => Redirect::to(&format!("/library/{source}/e/{ex_slug}")).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveExcerptForm {
    csrf: String,
    raw_text: String,
}

pub async fn library_save_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SaveExcerptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response();
    }
    let (mut fm, body) = match split_excerpt_frontmatter(&form.raw_text) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Invalid excerpt frontmatter: {e}"),
            )
                .into_response();
        }
    };
    let pre_eval = crate::workspace::Workspace::load(&state.root)
        .ok()
        .map(|w| evaluate_workspace(&w));
    let path = state
        .root
        .join("library")
        .join("excerpts")
        .join(&source)
        .join(format!("{excerpt}.md"));
    let auto_verified = fm.status != ExcerptStatus::Verified
        && excerpt_matches_source_tex(&state.root, &source, &body);
    let to_write = if auto_verified {
        fm.status = ExcerptStatus::Verified;
        match toml::to_string_pretty(&fm) {
            Ok(fm_str) => format!("+++\n{fm_str}+++\n{body}"),
            Err(_) => form.raw_text.replace("\r\n", "\n"),
        }
    } else {
        form.raw_text.replace("\r\n", "\n")
    };
    if let Err(e) = fs::write(&path, to_write) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    if fm.status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&body);
        let (method, signed_by) = if auto_verified {
            (ExcerptVerifyMethod::OpenedTexExact, None)
        } else {
            let new_hash = crate::library::excerpt_body_hash(&verbatim);
            let existing = crate::library::load_library(&state.root)
                .excerpt_receipts
                .get(&source)
                .and_then(|m| m.get(&excerpt))
                .cloned();
            let signer = match existing {
                Some(ref prev)
                    if prev.method == ExcerptVerifyMethod::HumanVerified
                        && prev.body_hash == new_hash =>
                {
                    prev.signed_by
                        .clone()
                        .or_else(|| crate::workspace::resolve_git_user_name(&state.root))
                }
                _ => crate::workspace::resolve_git_user_name(&state.root),
            };
            (ExcerptVerifyMethod::HumanVerified, signer)
        };
        let _ = write_excerpt_verify_receipt(
            &state.root,
            &source,
            &excerpt,
            &verbatim,
            method,
            signed_by,
        );
    } else {
        remove_excerpt_verify_receipt(&state.root, &source, &excerpt);
    }
    if let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(&state.root)
    {
        let post = evaluate_workspace(&ws_after);
        let _ = restamp_legacy_receipts(&ws_after, &pre, &post);
    }
    Redirect::to(&format!("/library/{source}/e/{excerpt}?msg=Saved")).into_response()
}

#[derive(Deserialize)]
pub struct SetExcerptSuspectForm {
    csrf: String,
    suspect: String,
}

pub async fn library_suspect_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SetExcerptSuspectForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response();
    }
    let flag = match form.suspect.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        other => {
            return (
                StatusCode::BAD_REQUEST,
                format!("Invalid suspect value `{other}`"),
            )
                .into_response();
        }
    };
    let wants_json = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("application/json"));
    match set_excerpt_suspect(&state.root, &source, &excerpt, flag) {
        Ok(()) if wants_json => axum::Json(serde_json::json!({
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
            Redirect::to(&format!("/library/{source}/e/{excerpt}?msg={msg}")).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SimpleCsrfForm {
    csrf: String,
}

#[derive(Deserialize)]
pub struct VerifyExcerptForm {
    csrf: String,
    #[serde(default)]
    status: Option<String>,
}

pub async fn library_verify_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<VerifyExcerptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let target_status = match form.status.as_deref().map(str::trim) {
        None | Some("") | Some("verified") => ExcerptStatus::Verified,
        Some("draft") => ExcerptStatus::Draft,
        Some("ocr_unverified") => ExcerptStatus::OcrUnverified,
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                format!(
                    "Invalid excerpt status `{other}` (expected verified, draft, or ocr_unverified)"
                ),
            )
                .into_response();
        }
    };
    let wants_json = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("application/json"));
    match set_excerpt_status(&state.root, &source, &excerpt, target_status) {
        Ok(_) if wants_json => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "excerpt": excerpt,
            "status": target_status.label()
        }))
        .into_response(),
        Ok(_) => {
            let msg = if target_status == ExcerptStatus::Verified {
                "Excerpt%20verified"
            } else {
                "Excerpt%20verification%20reverted"
            };
            Redirect::to(&format!("/library/{source}/e/{excerpt}?msg={msg}")).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

pub async fn library_verify_all_excerpts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<SimpleCsrfForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    match verify_all_source_excerpts(&state.root, &source) {
        Ok((n_ex, _)) => Redirect::to(&format!(
            "/library/{source}?msg=Verified%20{n_ex}%20excerpt(s)"
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

pub async fn excerpt_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let html = views::render_excerpt_preview_drawer(&ws, &td.slug, &source, &excerpt);
    Ok(Html(html).into_response())
}

pub async fn source_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source slug").into_response());
    }
    let ws = load_ws(&state)?;
    let html = views::render_source_preview_drawer(&ws, &source);
    Ok(Html(html).into_response())
}
