use crate::library::{
    EditSourceOpts, GroupedRefTarget, ManualSourceOpts, add_arxiv_source, add_doi_source,
    add_grouped_reference_excerpt, add_reference_source, add_url_pdf, create_excerpt_with_meta,
    edit_library_source, excerpt_matches_source_tex, import_bibtex_str, normalize_arxiv_id,
    normalize_doi, parse_kerodon_tag, parse_locator_input, parse_mathlib_ref, parse_stacks_tag,
    remove_excerpt_verify_receipt, search_library_in_data, set_excerpt_status,
    set_excerpt_suspect_with_reason, split_excerpt_body, split_excerpt_frontmatter,
    verify_all_source_excerpts, write_excerpt_verify_receipt,
};
use crate::merkle::{evaluate_workspace, restamp_legacy_receipts};
use crate::model::{ExcerptStatus, ExcerptVerifyMethod, SourceKind};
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
    format!("{url}{sep}t={}", encode_query_val(slug))
}

fn encode_query_val(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn redirect_lib_err(msg: &str) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    Redirect::to(&format!("/library?err={}", encode_query_val(&clipped))).into_response()
}

fn redirect_lib_err_t(msg: &str, t: Option<&str>, root: &std::path::Path) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    let url = append_thread_param(
        &format!("/library?err={}", encode_query_val(&clipped)),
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
            encode_query_val(&clipped)
        ),
        None => format!("/library/{source}?err={}", encode_query_val(&clipped)),
    };
    let url = append_thread_param(&base, t, root);
    Redirect::to(&url).into_response()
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
    Ok(html_partial_vary(views::render_library_page(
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
    Ok(html_partial_vary(views::render_library_page(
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
    Ok(html_partial_vary(views::render_library_page(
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
    )))
}

pub async fn library_excerpt_context_prompt_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, excerpt)): AxPath<(String, String)>,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response());
    }
    let ws = load_ws(&state)?;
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
    let ws = load_ws(&state)?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path, &headers, true))
}

async fn handle_quick_source_target(root: &std::path::Path, raw_target: &str) -> Response {
    let target = raw_target.trim();
    if target.is_empty() {
        return redirect_lib_err(
            "Enter an arXiv ID, DOI, Stacks/Kerodon/Mathlib reference, PDF URL, or BibTeX entry.",
        );
    }
    if looks_like_bibtex(target) {
        return match import_bibtex_str(root, target, None, None, None, false) {
            Ok(rep) => {
                if let Some((first_slug, _)) = rep.added.first() {
                    let msg = format!("Imported {} BibTeX source(s)", rep.added.len());
                    Redirect::to(&format!(
                        "/library/{first_slug}?msg={}",
                        encode_query_val(&msg)
                    ))
                    .into_response()
                } else {
                    let reason = rep
                        .skipped
                        .first()
                        .map(|(k, r)| format!("Skipped `{k}` ({r})"))
                        .unwrap_or_else(|| "All BibTeX entries already exist.".to_string());
                    redirect_lib_err(&reason)
                }
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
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
                                    return redirect_lib_err(&e.to_string());
                                }
                            }
                        }
                        Err(e) => return redirect_lib_err(&e.to_string()),
                    }
                }
                Redirect::to(&format!("/library/{slug}?msg=Added%20arXiv%20source")).into_response()
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    if let Some(tag) = parse_stacks_tag(target) {
        return match add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks { tag: tag.clone() },
            None,
            None,
            None,
        ) {
            Ok(out) => {
                let verb = if out.reused_excerpt {
                    "Opened"
                } else {
                    "Added"
                };
                let msg = format!("{verb} Stacks Project Tag {tag}");
                if let Some(ex) = out.excerpt_slug {
                    Redirect::to(&format!(
                        "/library/{}/e/{ex}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                } else {
                    Redirect::to(&format!(
                        "/library/{}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                }
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    if let Some(tag) = parse_kerodon_tag(target) {
        return match add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Kerodon { tag: tag.clone() },
            None,
            None,
            None,
        ) {
            Ok(out) => {
                let verb = if out.reused_excerpt {
                    "Opened"
                } else {
                    "Added"
                };
                let msg = format!("{verb} Kerodon Tag {tag}");
                if let Some(ex) = out.excerpt_slug {
                    Redirect::to(&format!(
                        "/library/{}/e/{ex}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                } else {
                    Redirect::to(&format!(
                        "/library/{}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                }
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    if let Some((module, decl)) = parse_mathlib_ref(target) {
        return match add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Mathlib {
                module,
                decl: decl.clone(),
            },
            None,
            None,
            None,
        ) {
            Ok(out) => {
                let verb = if out.reused_excerpt {
                    "Opened"
                } else {
                    "Added"
                };
                let msg = format!("{verb} Mathlib {decl}");
                if let Some(ex) = out.excerpt_slug {
                    Redirect::to(&format!(
                        "/library/{}/e/{ex}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                } else {
                    Redirect::to(&format!(
                        "/library/{}?msg={}",
                        out.source_id,
                        encode_query_val(&msg)
                    ))
                    .into_response()
                }
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    if normalize_doi(target).is_some() {
        return match add_doi_source(root, target, None, None, None, false).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20DOI%20source")).into_response()
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    if target.starts_with("https://") || target.starts_with("http://") {
        return match add_url_pdf(root, target, None, None).await {
            Ok((slug, _)) => {
                Redirect::to(&format!("/library/{slug}?msg=Added%20PDF%20source")).into_response()
            }
            Err(e) => redirect_lib_err(&e.to_string()),
        };
    }
    redirect_lib_err(
        "Unrecognized target. Enter an arXiv ID, DOI (`10.xxxx/...`), `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, direct PDF URL, or paste BibTeX (`@...`). For manual books or notes switch to Manual reference in `+ Add source`.",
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
    handle_quick_source_target(&state.root, &form.arxiv_id).await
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
        "bibtex" => match import_bibtex_str(&state.root, &form.bibtex, None, None, None, unref) {
            Ok(rep) => {
                if let Some((first_slug, _)) = rep.added.first() {
                    let skip_part = if rep.skipped.is_empty() {
                        String::new()
                    } else {
                        format!(" ({} skipped)", rep.skipped.len())
                    };
                    let msg = format!("Imported {} BibTeX source(s){skip_part}", rep.added.len());
                    let url = append_thread_param(
                        &format!("/library/{first_slug}?msg={}", encode_query_val(&msg)),
                        t_opt,
                        &state.root,
                    );
                    Redirect::to(&url).into_response()
                } else {
                    let reason = rep
                        .skipped
                        .first()
                        .map(|(k, r)| format!("Skipped `{k}` ({r})"))
                        .unwrap_or_else(|| "No new BibTeX entries imported.".to_string());
                    redirect_lib_err_t(&reason, t_opt, &state.root)
                }
            }
            Err(e) => redirect_lib_err_t(&e.to_string(), t_opt, &state.root),
        },
        _ => {
            let mut resp = handle_quick_source_target(&state.root, &form.target).await;
            if let Some(t_val) = t_opt
                && let Some(loc) = resp
                    .headers()
                    .get(axum::http::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            {
                let with_t = append_thread_param(&loc, Some(t_val), &state.root);
                if let Ok(hv) = axum::http::HeaderValue::from_str(&with_t) {
                    resp.headers_mut().insert(axum::http::header::LOCATION, hv);
                }
            }
            resp
        }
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
                Some(ex) => format!("/library/{source}/e/{ex}?msg={}", encode_query_val(msg)),
                None => format!("/library/{source}?msg={}", encode_query_val(msg)),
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
        pages.as_deref(),
        page_num,
        locator.as_deref(),
        ExcerptStatus::Draft,
        None,
        &[],
        &[],
    ) {
        Ok((ex_slug, _)) => {
            let dest = append_thread_param(
                &format!("/library/{source}/e/{ex_slug}"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveExcerptForm {
    csrf: String,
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
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return (StatusCode::BAD_REQUEST, "Invalid source or excerpt slug").into_response();
    }
    let _ev_guard = state.evidence_lock.lock().await;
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
    let matches_tex = excerpt_matches_source_tex(&state.root, &source, &body);
    let want_verify = form.verify.as_deref() == Some("1");
    let auto_verified = fm.status != ExcerptStatus::Verified && matches_tex;
    let need_rewrite_fm = auto_verified || (want_verify && fm.status != ExcerptStatus::Verified);
    let to_write = if need_rewrite_fm {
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
        let new_hash = crate::library::excerpt_body_hash(&verbatim);
        let existing = crate::library::load_library(&state.root)
            .excerpt_receipts
            .get(&source)
            .and_then(|m| m.get(&excerpt))
            .cloned();
        if matches_tex {
            if let Err(e) = write_excerpt_verify_receipt(
                &state.root,
                &source,
                &excerpt,
                &verbatim,
                ExcerptVerifyMethod::OpenedTexExact,
                None,
            ) {
                return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
            }
        } else if want_verify {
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
            if let Err(e) = write_excerpt_verify_receipt(
                &state.root,
                &source,
                &excerpt,
                &verbatim,
                ExcerptVerifyMethod::HumanVerified,
                signer,
            ) {
                return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
            }
        }
        // Plain `Save` without `want_verify` and without an exact OpenedTex match intentionally
        // leaves `.evidence/_excerpts/` untouched: `## Notes`-only edits preserve the existing
        // receipt (`OpenedTexExact` or original `HumanVerified` attribution), while edits to
        // `verbatim_body` or forged `status = "verified"` frontmatter surface cleanly as `MOD`
        // or missing-receipt until explicitly re-verified.
    } else {
        remove_excerpt_verify_receipt(&state.root, &source, &excerpt);
    }
    if let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(&state.root)
    {
        let post = evaluate_workspace(&ws_after);
        let _ = restamp_legacy_receipts(&ws_after, &pre, &post);
    }
    let msg = if want_verify || auto_verified {
        "Saved%20%26%20verified"
    } else {
        "Saved"
    };
    let dest = append_thread_param(
        &format!("/library/{source}/e/{excerpt}?msg={msg}"),
        form.t.as_deref(),
        &state.root,
    );
    Redirect::to(&dest).into_response()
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
    let Some(target_thread) = target_thread else {
        return (
            StatusCode::BAD_REQUEST,
            "No threads exist yet; create a thread first",
        )
            .into_response();
    };
    let mut existing_active: Option<(String, String)> = None;
    for (t_slug, td) in &ws.threads {
        for (c_id, cdoc) in &td.claims {
            if cdoc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                continue;
            }
            let audits_this = cdoc
                .frontmatter
                .audited_excerpt
                .as_deref()
                .is_some_and(|raw| {
                    let (s, e) = crate::library::parse_source_ref(raw);
                    s == source && e == Some(excerpt.as_str())
                });
            if audits_this
                && (existing_active.is_none() || t_slug.as_str() == target_thread.as_str())
            {
                existing_active = Some((t_slug.clone(), c_id.clone()));
            }
        }
    }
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
    match crate::workspace::create_card_from_excerpt_with_rewire(
        &state.root,
        &target_thread,
        &ex_ref,
        None,
        None,
        false,
        false,
        want_rewire,
    ) {
        Ok(out) => {
            let msg = if want_rewire && !out.rewired_citers.is_empty() {
                encode_query_val(&format!(
                    "Created audit card (rewired {} citer(s))",
                    out.rewired_citers.len()
                ))
            } else {
                "Created%20audit%20card".to_string()
            };
            Redirect::to(&format!("/t/{target_thread}/c/{}?msg={msg}", out.slug)).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    match set_excerpt_suspect_with_reason(
        &state.root,
        &source,
        &excerpt,
        flag,
        form.reason.as_deref(),
    ) {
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
            let dest = append_thread_param(
                &format!("/library/{source}/e/{excerpt}?msg={msg}"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    let _ev_guard = state.evidence_lock.lock().await;
    match set_excerpt_status(&state.root, &source, &excerpt, target_status) {
        Ok(_) if wants_json => axum::Json(serde_json::json!({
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
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    match verify_all_source_excerpts(&state.root, &source) {
        Ok((n_ex, _)) => {
            let dest = append_thread_param(
                &format!("/library/{source}?msg=Verified%20{n_ex}%20excerpt(s)"),
                form.t.as_deref(),
                &state.root,
            );
            Redirect::to(&dest).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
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
    let ws = load_ws(&state)?;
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
    let ws = load_ws(&state)?;
    let td = resolve_library_thread(&ws, q.t.as_deref())?;
    let html = views::render_source_preview_drawer(&ws, &td.slug, &source);
    Ok(Html(html).into_response())
}
