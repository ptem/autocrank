use crate::library::{
    add_arxiv_source, add_url_pdf, create_excerpt, fetch_arxiv_preview, find_arxiv_theorems,
    normalize_arxiv_id, search_library, set_excerpt_status, split_excerpt_frontmatter,
};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::model::ExcerptStatus;
use crate::web::views;
use crate::web::{AppState, load_ws, require_default_thread, serve_pdf_file, verify_mutation};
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
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    let hits =
        q.q.as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| search_library(&state.root, s, None, 50))
            .unwrap_or_default();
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
    Ok(Html(views::render_library_page(
        &ws,
        td,
        first_src,
        None,
        q.q.as_deref(),
        &hits,
        thm_query,
        &thm_hits,
        thm_err.as_deref(),
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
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
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    Ok(Html(views::render_library_page(
        &ws,
        td,
        Some(&source),
        None,
        None,
        &[],
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

pub async fn library_excerpt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = require_default_thread(&ws)?;
    Ok(Html(views::render_library_page(
        &ws,
        td,
        Some(&source),
        Some(&excerpt),
        None,
        &[],
        None,
        &[],
        None,
        q.msg.as_deref(),
        state.mode,
        &state.csrf_token,
    ))
    .into_response())
}

pub async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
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
    Ok(serve_pdf_file(&path))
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
    if let Err(e) = split_excerpt_frontmatter(&form.raw_text) {
        return (
            StatusCode::BAD_REQUEST,
            format!("Invalid excerpt frontmatter: {e}"),
        )
            .into_response();
    }
    let path = state
        .root
        .join("library")
        .join("excerpts")
        .join(&source)
        .join(format!("{excerpt}.md"));
    if let Err(e) = fs::write(&path, form.raw_text.replace("\r\n", "\n")) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    Redirect::to(&format!("/library/{source}/e/{excerpt}?msg=Saved")).into_response()
}

#[derive(Deserialize)]
pub struct SimpleCsrfForm {
    csrf: String,
}

pub async fn library_verify_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Form(form): Form<SimpleCsrfForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    match set_excerpt_status(&state.root, &source, &excerpt, ExcerptStatus::Verified) {
        Ok(_) => Redirect::to(&format!(
            "/library/{source}/e/{excerpt}?msg=Excerpt%20verified"
        ))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}
