use crate::library::{
    CreateExcerptOpts, EditSourceOpts, ManualSourceOpts, SaveExcerptError, add_arxiv_source,
    add_doi_source, add_grouped_reference_excerpt, add_reference_source, add_url_pdf,
    create_excerpt_with_meta, edit_library_source, import_bibtex_str, normalize_arxiv_id,
    normalize_doi, parse_grouped_ref_target, parse_locator_input, save_excerpt_raw,
    search_library_in_data, set_excerpt_status, set_excerpt_suspect_with_reason,
    verify_all_source_excerpts,
};
use crate::model::{ExcerptStatus, SourceKind};
use crate::web::views;
use crate::web::{
    AppState, form_error_response, html_partial_vary, is_partial_request, json_error,
    json_partial_vary, load_ws, load_ws_api, percent_encode_query, require_default_thread,
    save_err_response, save_ok_response, serve_pdf_file, verify_mutation, wants_json,
};
use crate::workspace::{find_active_audit_cards, is_valid_slug, safe_join};
use axum::{
    Form,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct LibraryQuery {
    q: Option<String>,
    t: Option<String>,
    msg: Option<String>,
    err: Option<String>,
}

fn resolve_library_thread<'a>(
    ws: &'a crate::workspace::Workspace,
    t: Option<&str>,
) -> Result<&'a crate::workspace::ThreadData, Response> {
    if let Some(slug) = t.map(str::trim).filter(|s| !s.is_empty())
        && let Some(td) = ws.threads.get(slug)
    {
        return Ok(td);
    }
    require_default_thread(ws)
}

fn append_thread_param(url: &str, t: Option<&str>, root: &std::path::Path) -> String {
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

fn redirect_lib_err_t(msg: &str, t: Option<&str>, root: &std::path::Path) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    let url = append_thread_param(
        &format!("/library?err={}", percent_encode_query(&clipped)),
        t,
        root,
    );
    Redirect::to(&url).into_response()
}

fn redirect_source_err(
    source: &str,
    excerpt: Option<&str>,
    msg: &str,
    t: Option<&str>,
    root: &std::path::Path,
) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    let base = match excerpt {
        Some(ex) => format!(
            "/library/{source}/e/{ex}?err={}",
            percent_encode_query(&clipped)
        ),
        None => format!("/library/{source}?err={}", percent_encode_query(&clipped)),
    };
    let url = append_thread_param(&base, t, root);
    Redirect::to(&url).into_response()
}

fn format_bibtex_import_response(
    root: &std::path::Path,
    raw_bibtex: &str,
    unref: bool,
    t_opt: Option<&str>,
) -> Response {
    match import_bibtex_str(root, raw_bibtex, None, None, None, unref) {
        Ok(rep) => {
            if let Some((first_slug, _)) = rep.added.first() {
                let skip_part = if rep.skipped.is_empty() {
                    String::new()
                } else {
                    format!(" ({} skipped)", rep.skipped.len())
                };
                let msg = format!("Imported {} BibTeX source(s){skip_part}", rep.added.len());
                let url = append_thread_param(
                    &format!("/library/{first_slug}?msg={}", percent_encode_query(&msg)),
                    t_opt,
                    root,
                );
                Redirect::to(&url).into_response()
            } else {
                let reason = rep
                    .skipped
                    .first()
                    .map(|(k, r)| format!("Skipped `{k}` ({r})"))
                    .unwrap_or_else(|| "All BibTeX entries already exist.".to_string());
                redirect_lib_err_t(&reason, t_opt, root)
            }
        }
        Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, root),
    }
}

fn looks_like_bibtex(raw: &str) -> bool {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    for line in stripped.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('%') {
            continue;
        }
        let Some(rest) = t.strip_prefix('@') else {
            return false;
        };
        let rest = rest.trim_start();
        let ident_len = rest.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        if ident_len == 0 {
            return false;
        }
        let after = rest[ident_len..].trim_start();
        return after.starts_with('{') || after.starts_with('(');
    }
    false
}

pub async fn library_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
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
    let has_search = !q.q.as_deref().unwrap_or("").trim().is_empty();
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
            q.msg.as_deref(),
            q.err.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        first_src,
        None,
        q.q.as_deref(),
        search_report.as_ref(),
        q.msg.as_deref(),
        q.err.as_deref(),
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
    let ws = load_ws(&state)?;
    if !ws.library.index.sources.contains_key(&source) {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        )
            .into_response());
    }
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
    if is_partial_request(&headers) {
        let partial = views::render_library_partial(
            &ws,
            td,
            Some(&source),
            None,
            None,
            None,
            q.msg.as_deref(),
            q.err.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        Some(&source),
        None,
        None,
        None,
        q.msg.as_deref(),
        q.err.as_deref(),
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
    let ws = load_ws(&state)?;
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
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
    if is_partial_request(&headers) {
        let partial = views::render_library_partial(
            &ws,
            td,
            Some(&source),
            Some(&excerpt),
            None,
            None,
            q.msg.as_deref(),
            q.err.as_deref(),
            state.mode,
            &state.csrf_token,
        );
        return Ok(json_partial_vary(partial));
    }
    let chrome = state.page_chrome().await;
    Ok(html_partial_vary(views::render_library_page(
        &ws,
        td,
        Some(&source),
        Some(&excerpt),
        None,
        None,
        q.msg.as_deref(),
        q.err.as_deref(),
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

pub async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let ws = load_ws_api(&state)?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path, &headers, true))
}

async fn handle_quick_source_target(
    root: &std::path::Path,
    raw_target: &str,
    t_opt: Option<&str>,
) -> Response {
    let target = raw_target.trim();
    if target.is_empty() {
        return redirect_lib_err_t(
            "Enter an arXiv ID, DOI, Stacks/Kerodon/Mathlib reference, PDF URL, or BibTeX entry.",
            t_opt,
            root,
        );
    }
    if looks_like_bibtex(target) {
        return format_bibtex_import_response(root, target, false, t_opt);
    }
    if let Some(aid) = normalize_arxiv_id(target) {
        return match add_arxiv_source(root, &aid, None).await {
            Ok((slug, _)) => {
                if let Some(d) = normalize_doi(target) {
                    match crate::library::load_library_index_strict(root) {
                        Ok(mut idx) => {
                            if let Some(s) = idx.sources.get_mut(&slug) {
                                s.doi = Some(d);
                                if let Err(e) = crate::library::save_library_index(root, &idx) {
                                    return redirect_lib_err_t(&e.to_string(), t_opt, root);
                                }
                            }
                        }
                        Err(e) => return redirect_lib_err_t(&e.to_string(), t_opt, root),
                    }
                }
                let url = append_thread_param(
                    &format!("/library/{slug}?msg=Added%20arXiv%20source"),
                    t_opt,
                    root,
                );
                Redirect::to(&url).into_response()
            }
            Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, root),
        };
    }
    if let Some((grouped, label, loc)) = parse_grouped_ref_target(target) {
        return match add_grouped_reference_excerpt(root, &grouped, None, None, None) {
            Ok(out) => {
                let verb = if out.reused_excerpt {
                    "Opened"
                } else {
                    "Added"
                };
                let msg = format!("{verb} {label} {loc}");
                let base = if let Some(ex) = out.excerpt_slug {
                    format!(
                        "/library/{}/e/{ex}?msg={}",
                        out.source_id,
                        percent_encode_query(&msg)
                    )
                } else {
                    format!(
                        "/library/{}?msg={}",
                        out.source_id,
                        percent_encode_query(&msg)
                    )
                };
                let url = append_thread_param(&base, t_opt, root);
                Redirect::to(&url).into_response()
            }
            Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, root),
        };
    }
    if normalize_doi(target).is_some() {
        return match add_doi_source(root, target, None, None, None, false).await {
            Ok((slug, _)) => {
                let url = append_thread_param(
                    &format!("/library/{slug}?msg=Added%20DOI%20source"),
                    t_opt,
                    root,
                );
                Redirect::to(&url).into_response()
            }
            Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, root),
        };
    }
    if target.starts_with("https://") || target.starts_with("http://") {
        return match add_url_pdf(root, target, None, None).await {
            Ok((slug, _)) => {
                let url = append_thread_param(
                    &format!("/library/{slug}?msg=Added%20PDF%20source"),
                    t_opt,
                    root,
                );
                Redirect::to(&url).into_response()
            }
            Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, root),
        };
    }
    redirect_lib_err_t(
        "Unrecognized target. Enter an arXiv ID, DOI (`10.xxxx/...`), `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, direct PDF URL, or paste BibTeX (`@...`). For manual books or notes switch to Manual reference in `+ Add source`.",
        t_opt,
        root,
    )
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
    handle_quick_source_target(&state.root, &form.arxiv_id, None).await
}

#[derive(Deserialize, Default)]
pub struct AddSourceForm {
    csrf: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    citation: String,
    #[serde(default)]
    doi: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    ref_note: String,
    #[serde(default)]
    unrefereed: Option<String>,
    #[serde(default)]
    bibtex: String,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_add_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AddSourceForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let unref = matches!(
        form.unrefereed
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1" | "true" | "on" | "yes")
    );
    let t_opt = form.t.as_deref();
    match form.mode.trim() {
        "manual" => {
            let kind = SourceKind::parse(&form.kind).unwrap_or(SourceKind::Reference);
            fn opt_str(s: &str) -> Option<&str> {
                let t = s.trim();
                (!t.is_empty()).then_some(t)
            }
            match add_reference_source(
                &state.root,
                &ManualSourceOpts {
                    id: opt_str(&form.id),
                    kind,
                    citation: form.citation.trim(),
                    doi: opt_str(&form.doi),
                    url: opt_str(&form.url),
                    identifier: opt_str(&form.identifier),
                    ref_note: opt_str(&form.ref_note),
                    bibtex: None,
                    unrefereed: unref,
                    transcript: None,
                },
            ) {
                Ok((slug, _)) => {
                    let url = append_thread_param(
                        &format!("/library/{slug}?msg=Added%20reference%20source"),
                        t_opt,
                        &state.root,
                    );
                    Redirect::to(&url).into_response()
                }
                Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, &state.root),
            }
        }
        "bibtex" => format_bibtex_import_response(&state.root, &form.bibtex, unref, t_opt),
        _ => handle_quick_source_target(&state.root, &form.target, t_opt).await,
    }
}

#[derive(Deserialize, Default)]
pub struct EditSourceForm {
    csrf: String,
    #[serde(default)]
    citation: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    doi: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    ref_note: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    excerpt: Option<String>,
}

pub async fn library_edit_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<EditSourceForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) {
        return (StatusCode::BAD_REQUEST, "Invalid source slug").into_response();
    }
    let t_opt = form.t.as_deref();
    let valid_excerpt: Option<&str> = form.excerpt.as_deref().map(str::trim).filter(|ex| {
        !ex.is_empty()
            && is_valid_slug(ex)
            && safe_join(
                &state.root.join("library").join("excerpts"),
                &format!("{source}/{ex}.md"),
            )
            .is_ok_and(|p| p.is_file())
    });
    let parsed_kind = if form.kind.trim().is_empty() {
        None
    } else {
        match SourceKind::parse(&form.kind) {
            Some(k) => Some(k),
            None => {
                return redirect_source_err(
                    &source,
                    valid_excerpt,
                    &format!("Invalid source kind `{}`", form.kind.trim()),
                    t_opt,
                    &state.root,
                );
            }
        }
    };
    match edit_library_source(
        &state.root,
        &source,
        &EditSourceOpts {
            citation: Some(&form.citation),
            kind: parsed_kind,
            doi: Some(&form.doi),
            url: Some(&form.url),
            identifier: Some(&form.identifier),
            ref_note: Some(&form.ref_note),
        },
    ) {
        Ok((_, citation_changed)) => {
            let msg = if citation_changed {
                "Updated source metadata (citation changed; citing card hashes recomputed)"
            } else {
                "Updated source metadata"
            };
            let base = match valid_excerpt {
                Some(ex) => format!("/library/{source}/e/{ex}?msg={}", percent_encode_query(msg)),
                None => format!("/library/{source}?msg={}", percent_encode_query(msg)),
            };
            let url = append_thread_param(&base, t_opt, &state.root);
            Redirect::to(&url).into_response()
        }
        Err(e) => redirect_source_err(&source, valid_excerpt, &e.to_string(), t_opt, &state.root),
    }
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
    t: Option<String>,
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
    let _ev_guard = state.evidence_lock.lock().await;
    let lib = crate::library::load_library(&state.root);
    let src_entry = lib.index.sources.get(&source);
    let raw_loc = if !form.locator.trim().is_empty() {
        form.locator.trim()
    } else {
        form.page_start.trim()
    };
    let (pages, page_num, locator) = parse_locator_input(raw_loc, src_entry);
    match create_excerpt_with_meta(
        &state.root,
        &source,
        form.title.trim(),
        CreateExcerptOpts {
            pages: pages.as_deref(),
            page_start: page_num,
            locator: locator.as_deref(),
            initial_status: ExcerptStatus::Draft,
            ..CreateExcerptOpts::default()
        },
    ) {
        Ok((ex_slug, _)) => {
            let dest = append_thread_param(
                &format!("/library/{source}/e/{ex_slug}"),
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
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response();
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
        return (StatusCode::NOT_FOUND, "Excerpt not found").into_response();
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
        return form_error_response(
            &headers,
            &ex_base,
            StatusCode::BAD_REQUEST,
            "No threads exist yet; create a thread first",
        );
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
        let msg = if want_rewire {
            "Already%20audited%20by%20this%20card%20(rewire%20skipped)"
        } else {
            "Already%20audited%20by%20this%20card"
        };
        return Redirect::to(&format!("/t/{ot}/c/{oc}?msg={msg}")).into_response();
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
            let msg = if want_rewire && !out.rewired_citers.is_empty() {
                percent_encode_query(&format!(
                    "Created audit card (rewired {} citer(s))",
                    out.rewired_citers.len()
                ))
            } else {
                "Created%20audit%20card".to_string()
            };
            Redirect::to(&format!("/t/{target_thread}/c/{}?msg={msg}", out.slug)).into_response()
        }
        Err(e) => form_error_response(&headers, &ex_base, StatusCode::BAD_REQUEST, e.to_string()),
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
    match set_excerpt_suspect_with_reason(
        &state.root,
        &source,
        &excerpt,
        flag,
        form.reason.as_deref(),
    ) {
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

pub async fn excerpt_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let ws = load_ws_api(&state)?;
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
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
    let html = views::render_excerpt_preview_drawer(&ws, &td.slug, &source, &excerpt);
    Ok(Html(html).into_response())
}

pub async fn source_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source slug").into_response());
    }
    let ws = load_ws_api(&state)?;
    if !ws.library.index.sources.contains_key(&source) {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Library source `{source}` not found"),
        )
            .into_response());
    }
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
    let html = views::render_source_preview_drawer(&ws, &td.slug, &source);
    Ok(Html(html).into_response())
}
