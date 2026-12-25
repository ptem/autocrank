use crate::conventions::detect_scope_default_conflicts;
use crate::identifiers::{
    is_valid_spool_item_id, is_valid_spool_mount, parse_spool_ref, suggest_spool_symbol_alias,
};
use crate::markdown::{escape_html, render_markdown_in_spool};
use crate::model::SpoolTrust;
use crate::spool::{
    SpoolEdgeStub, SpoolSearchFilters, list_cached_spools, search_spools_with,
    store::{MAX_SPOOL_DOWNLOAD_BYTES, spool_store_root},
    suggest_spool_symbols_with, suggest_spools_with,
};
use crate::web::handlers::library::{LibraryQuery, append_thread_param, resolve_library_thread};
use crate::web::http::{
    form_error_response, html_partial_vary, is_partial_request, json_error, json_partial_vary,
    load_ws_api, load_ws_cached, verify_mutation, verify_mutation_json, wants_json,
};
use crate::web::state::{AppState, RequestCancelToken};
use crate::web::types::percent_encode_query;
use crate::web::urls;
use crate::web::views::{self, LibraryViewOpts};
use crate::workspace::is_valid_slug;
use crate::workspace_ops::{
    adopt_spool_item_into_thread, adopt_spool_symbol, commit_prepared_spool_add, find_spool_citers,
    hydrate_spool_from_file, prepare_spool_add, set_spool_item_suspect, spool_fetch, spool_remove,
    spool_set_trust,
};
use axum::{
    Form, Json,
    body::Body,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_stream::StreamExt;

fn spool_form_err(headers: &HeaderMap, status: StatusCode, msg: impl AsRef<str>) -> Response {
    if wants_json(headers) {
        return json_error(status, msg.as_ref());
    }
    form_error_response(headers, "/library/spools", status, msg)
}

pub async fn library_spools_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    render_spools_library_page(state, q, None, headers).await
}

pub async fn library_spool_item_page_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, item)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let Some(mount) = source.strip_prefix('@') else {
        return Err((StatusCode::NOT_FOUND, "Not found").into_response());
    };
    if !is_valid_spool_mount(mount) || !is_valid_spool_item_id(&item) {
        return Err((StatusCode::BAD_REQUEST, "Invalid spool reference").into_response());
    }
    let ref_str = format!("@{mount}/{item}");
    render_spools_library_page(state, q, Some(ref_str), headers).await
}

async fn render_spools_library_page(
    state: Arc<AppState>,
    q: LibraryQuery,
    selected_spool_ref: Option<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let td = resolve_library_thread(ws, q.t.as_deref(), !is_partial_request(&headers))?;
    let snap = cw
        .library_snapshot(&td.slug, state.mode)
        .await
        .ok_or_else(|| (StatusCode::NOT_FOUND, "Thread not found").into_response())?;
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
            selected_spool_ref: selected_spool_ref.as_deref(),
            initial_spool_mount: q.mount.as_deref(),
            initial_tab: Some("spools"),
            from_card: q.from.as_deref(),
            initial_page: None,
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

#[derive(Deserialize, Default)]
pub struct SpoolSearchQuery {
    spool: Option<String>,
    q: Option<String>,
    kind: Option<String>,
    chapter: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

pub async fn api_spools_store_handler(
    State(state): State<Arc<AppState>>,
) -> Result<Response, Response> {
    let spools_state = state.cached_spools_state();
    let entries = tokio::task::spawn_blocking(list_cached_spools)
        .await
        .map_err(|e| {
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
        })?
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut mounted_by_sha: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (mount, m) in &spools_state.config.spools {
        mounted_by_sha
            .entry(m.file_sha256.to_ascii_lowercase())
            .or_default()
            .push(mount.clone());
    }
    let rows: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|e| {
            let mounted = mounted_by_sha
                .get(&e.file_sha256)
                .cloned()
                .unwrap_or_default();
            serde_json::json!({
                "file_sha256": e.file_sha256,
                "file_size": e.file_size,
                "pack_name": e.pack_name,
                "kind": e.kind,
                "version": e.version,
                "citation": e.citation,
                "item_count": e.item_count,
                "compatible": e.compatible,
                "error": e.error,
                "mounted_as": mounted,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "entries": rows })).into_response())
}

pub async fn api_spools_search_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SpoolSearchQuery>,
) -> Result<Response, Response> {
    let spools_state = state.cached_spools_state();
    let spool_filter = q
        .spool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref m) = spool_filter
        && !is_valid_spool_mount(m)
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Invalid spool mount name",
        ));
    }
    let query = q.q.as_deref().unwrap_or("").to_string();
    let query_trimmed = query.trim().to_string();
    let filters = SpoolSearchFilters {
        kind: q
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        chapter: q
            .chapter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let offset = q.offset.unwrap_or(0).min(100_000);
    let (cancel_tok, mut cancel_guard) = RequestCancelToken::new();

    // Fast path: single-spool search checks out a pooled reader asynchronously (respecting
    // connection permits and cancelling cleanly on drop before occupying a blocking thread).
    let page = if let Some(ref mount) = spool_filter {
        let state_p = Arc::clone(&state);
        let sp_p = Arc::clone(&spools_state);
        let m_p = mount.clone();
        let pool_opt = tokio::task::spawn_blocking(move || {
            state_p.spool_readers.pool_for_mounted(&sp_p, &m_p)
        })
        .await
        .map_err(|e| {
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
        })?
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if let Some(pool) = pool_opt {
            let reader = pool
                .checkout(false)
                .await
                .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let m_run = mount.clone();
            let q_run = query.clone();
            let f_run = filters.clone();
            let tok_run = cancel_tok.clone();
            let search_res = tokio::task::spawn_blocking(move || {
                let Some(_sql_guard) = tok_run.register(reader.interrupt_handle()) else {
                    return Err(anyhow::anyhow!("cancelled"));
                };
                reader.search_fts_filtered(&m_run, &q_run, &f_run, offset, limit)
            })
            .await
            .map_err(|e| {
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("task failed: {e}"),
                )
            })?;
            match search_res {
                Ok(p) => p,
                Err(e) if crate::spool::is_sqlite_interrupted(&e) || cancel_tok.is_cancelled() => {
                    return Err(json_error(StatusCode::REQUEST_TIMEOUT, "Search cancelled"));
                }
                Err(_) => crate::spool::SpoolSearchPage::default(),
            }
        } else {
            crate::spool::SpoolSearchPage::default()
        }
    } else {
        let sp_bg = Arc::clone(&spools_state);
        let state_bg = Arc::clone(&state);
        let query_bg = query.clone();
        let filters_bg = filters.clone();
        let tok_bg = cancel_tok.clone();
        tokio::task::spawn_blocking(move || {
            search_spools_with(
                &sp_bg,
                None,
                &query_bg,
                &filters_bg,
                offset,
                limit,
                |mount, _m, f| {
                    if tok_bg.is_cancelled() {
                        return;
                    }
                    if let Ok(Some(reader)) = state_bg.spool_readers.open_mounted(&sp_bg, mount)
                        && let Some(_sql_guard) = tok_bg.register(reader.interrupt_handle())
                    {
                        f(&reader);
                    }
                },
            )
        })
        .await
        .map_err(|e| {
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
        })?
    };
    cancel_guard.disarm();

    let rows: Vec<serde_json::Value> = page
        .hits
        .into_iter()
        .map(|h| {
            let suspect = spools_state.get_suspect(&h.mount, &h.id).is_some();
            serde_json::json!({
                "mount": h.mount,
                "id": h.id,
                "ref": format!("@{}/{}", h.mount, h.id),
                "kind": h.kind,
                "spool_kind": h.spool_kind,
                "title": h.title,
                "locator": h.locator,
                "state": h.state,
                "snippet": h.snippet,
                "in_degree": h.in_degree,
                "suspect": suspect,
            })
        })
        .collect();
    let inline_facets = page.facets_by_mount.map(merge_facets_json);
    let mut payload = serde_json::json!({
        "query": query_trimmed,
        "spool": spool_filter,
        "kind": filters.kind,
        "chapter": filters.chapter,
        "offset": offset,
        "limit": limit,
        "total": page.total,
        "capped_total": page.capped_total,
        "has_more": page.has_more,
        "hits": rows,
    });
    if let Some(f) = inline_facets
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("facets".to_string(), f);
    }
    Ok(Json(payload).into_response())
}

fn merge_facets_json(
    by_mount: std::collections::BTreeMap<String, crate::spool::SpoolFacets>,
) -> serde_json::Value {
    let mut kind_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut chap_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut chap_by_mount: std::collections::BTreeMap<String, Vec<(String, usize)>> =
        std::collections::BTreeMap::new();
    for (mount, f) in by_mount {
        for (k, c) in f.kinds {
            *kind_counts.entry(k).or_insert(0) += c;
        }
        let mut m_chaps = Vec::new();
        for (ch, c) in f.chapters {
            *chap_counts.entry(ch.clone()).or_insert(0) += c;
            m_chaps.push((ch, c));
        }
        if !m_chaps.is_empty() {
            m_chaps.sort_by_key(|a| a.0.to_ascii_lowercase());
            m_chaps.truncate(300);
            chap_by_mount.insert(mount, m_chaps);
        }
    }
    let mut kinds: Vec<(String, usize)> = kind_counts.into_iter().collect();
    kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut chapters: Vec<(String, usize)> = chap_counts.into_iter().collect();
    chapters.sort_by_key(|a| a.0.to_ascii_lowercase());
    chapters.truncate(500);
    serde_json::json!({
        "kinds": kinds,
        "chapters": chapters,
        "chapters_by_mount": chap_by_mount,
    })
}

#[derive(Deserialize, Default)]
pub struct SpoolFacetsQuery {
    spool: Option<String>,
    q: Option<String>,
    kind: Option<String>,
    chapter: Option<String>,
}

pub async fn api_spools_facets_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SpoolFacetsQuery>,
) -> Result<Response, Response> {
    let spools_state = state.cached_spools_state();
    let spool_filter = q
        .spool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref m) = spool_filter
        && !is_valid_spool_mount(m)
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Invalid spool mount name",
        ));
    }
    let query_bg =
        q.q.as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
    let kind_bg = q
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let chapter_bg = q
        .chapter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (cancel_tok, mut cancel_guard) = RequestCancelToken::new();

    let target_mounts: Vec<String> = spools_state
        .config
        .spools
        .keys()
        .filter(|m| spool_filter.as_deref().is_none_or(|f| f == m.as_str()))
        .cloned()
        .collect();

    let mut join_set = tokio::task::JoinSet::new();
    for mount in target_mounts {
        let state_m = Arc::clone(&state);
        let sp_m = Arc::clone(&spools_state);
        let q_m = query_bg.clone();
        let k_m = kind_bg.clone();
        let c_m = chapter_bg.clone();
        let tok_m = cancel_tok.clone();
        join_set.spawn(async move {
            let m_open = mount.clone();
            let sp_open = Arc::clone(&sp_m);
            let st_open = Arc::clone(&state_m);
            let Ok(Ok(Some(pool))) = tokio::task::spawn_blocking(move || {
                st_open.spool_readers.pool_for_mounted(&sp_open, &m_open)
            })
            .await
            else {
                return None;
            };
            let Ok(reader) = pool.checkout(true).await else {
                return None;
            };
            let res = tokio::task::spawn_blocking(move || {
                let _sql_guard = tok_m.register(reader.interrupt_handle())?;
                reader
                    .list_facets_filtered(q_m.as_deref(), k_m.as_deref(), c_m.as_deref())
                    .ok()
            })
            .await
            .ok()
            .flatten()?;
            Some((mount, res))
        });
    }

    let mut by_mount: std::collections::BTreeMap<String, crate::spool::SpoolFacets> =
        std::collections::BTreeMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some((mount, f))) = res {
            by_mount.insert(mount, f);
        }
    }
    cancel_guard.disarm();

    Ok(Json(merge_facets_json(by_mount)).into_response())
}

#[derive(Deserialize, Default)]
pub struct SpoolSuggestQuery {
    q: Option<String>,
    limit: Option<usize>,
    thread: Option<String>,
    in_math: Option<String>,
}

pub async fn api_spools_suggest_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SpoolSuggestQuery>,
) -> Result<Response, Response> {
    let raw_q = q.q.as_deref().unwrap_or("").trim().to_string();
    let lim = q.limit.unwrap_or(12).clamp(1, 25);
    let in_math = matches!(q.in_math.as_deref(), Some("1" | "true"));
    let (cancel_tok, mut cancel_guard) = RequestCancelToken::new();

    if !in_math {
        let spools_state = state.cached_spools_state();
        if spools_state.config.spools.is_empty() {
            cancel_guard.disarm();
            return Ok(Json(serde_json::json!({ "items": [], "symbols": [] })).into_response());
        }
        let sp_bg = Arc::clone(&spools_state);
        let state_bg = Arc::clone(&state);
        let tok_bg = cancel_tok.clone();
        let payload = tokio::task::spawn_blocking(move || {
            let with_cached =
                |mount: &str,
                 _m: &crate::model::SpoolMount,
                 f: &mut dyn FnMut(&crate::spool::SpoolReader)| {
                    if tok_bg.is_cancelled() {
                        return;
                    }
                    if let Ok(Some(reader)) = state_bg.spool_readers.open_mounted(&sp_bg, mount)
                        && let Some(_sql_guard) = tok_bg.register(reader.interrupt_handle())
                    {
                        f(&reader);
                    }
                };
            let (mount_filter, inner_q) = if let Some((m, rest)) = raw_q.split_once('/') {
                let m_clean = m.trim_start_matches('@');
                if is_valid_spool_mount(m_clean) && sp_bg.get_mount(m_clean).is_some() {
                    (Some(m_clean), rest.trim())
                } else {
                    (None, raw_q.trim_start_matches('@'))
                }
            } else {
                let clean = raw_q.trim_start_matches('@');
                if !clean.is_empty() && sp_bg.get_mount(clean).is_some() {
                    (Some(clean), "")
                } else {
                    (None, clean)
                }
            };
            let mut spool_hits =
                suggest_spools_with(&sp_bg, mount_filter, inner_q, lim, with_cached);
            if spool_hits.is_empty() && mount_filter.is_none() && inner_q.len() >= 2 {
                let lower = inner_q.to_ascii_lowercase();
                let mut prefix_matches = sp_bg
                    .config
                    .spools
                    .keys()
                    .filter(|k| k.to_ascii_lowercase().starts_with(&lower));
                if let Some(first) = prefix_matches.next()
                    && prefix_matches.next().is_none()
                {
                    spool_hits =
                        suggest_spools_with(&sp_bg, Some(first.as_str()), "", lim, with_cached);
                }
            }
            let items: Vec<serde_json::Value> = spool_hits
                .into_iter()
                .map(|h| {
                    serde_json::json!({
                        "source": "spool",
                        "mount": h.mount,
                        "id": h.id,
                        "ref": format!("@{}/{}", h.mount, h.id),
                        "label": h.title,
                        "kind": h.kind,
                        "spool_kind": h.spool_kind,
                        "locator": h.locator,
                        "chapter": h.chapter,
                        "state": h.state,
                        "cite_key": h.cite_key,
                    })
                })
                .collect();
            serde_json::json!({ "items": items, "symbols": [] })
        })
        .await
        .map_err(|e| {
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("task failed: {e}"),
            )
        })?;
        cancel_guard.disarm();
        return Ok(Json(payload).into_response());
    }

    let cw = load_ws_cached(&state).await?;
    let active_thread = q
        .thread
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && cw.ws.threads.contains_key(*s))
        .map(str::to_string);

    let cw_bg = Arc::clone(&cw);
    let state_bg = Arc::clone(&state);
    let tok_bg = cancel_tok.clone();
    let payload = tokio::task::spawn_blocking(move || {
        let ws = &cw_bg.ws;
        let eff_convs = active_thread
            .as_deref()
            .map(|th| ws.effective_conventions(th))
            .unwrap_or_default();
        let symbols =
            resolve_spool_math_suggest_symbols(ws, &state_bg, &tok_bg, &eff_convs, &raw_q, lim);
        serde_json::json!({ "items": [], "symbols": symbols })
    })
    .await
    .map_err(|e| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
    })?;
    cancel_guard.disarm();

    Ok(Json(payload).into_response())
}

fn collect_local_convention_suggest_symbols(
    eff_convs: &std::collections::BTreeMap<String, (&crate::model::Convention, bool, bool)>,
    inner_q: &str,
    lim: usize,
) -> (Vec<serde_json::Value>, std::collections::BTreeSet<String>) {
    let ql = inner_q.to_ascii_lowercase();
    let mut local_hits: Vec<(u8, String, serde_json::Value)> = Vec::new();
    for (key, (cv, _is_shared, _)) in eff_convs {
        let tex_pair = cv.effective_tex_macro(key);
        let typst_pair = cv.effective_typst_macro(key);
        if tex_pair.is_none() && typst_pair.is_none() {
            continue;
        }
        let (tex_cmd, tex_exp) = tex_pair.unwrap_or_default();
        let (typst_name, typst_exp) = typst_pair.unwrap_or_default();
        let stem = if !tex_cmd.is_empty() {
            tex_cmd.trim_start_matches('\\').to_string()
        } else {
            typst_name.clone()
        };
        let exp_tex = cv.normalized_expanded_tex().unwrap_or("");
        let exp_typst = cv.expanded_typst.as_deref().map(str::trim).unwrap_or("");
        let def_trim = cv.definition.trim();
        let rank = if ql.is_empty()
            || stem.to_ascii_lowercase().starts_with(&ql)
            || key.to_ascii_lowercase().starts_with(&ql)
        {
            0
        } else if stem.to_ascii_lowercase().contains(&ql) || key.to_ascii_lowercase().contains(&ql)
        {
            1
        } else if exp_tex.to_ascii_lowercase().contains(&ql)
            || exp_typst.to_ascii_lowercase().contains(&ql)
            || def_trim.to_ascii_lowercase().contains(&ql)
        {
            2
        } else {
            continue;
        };
        let arity = if tex_exp.is_empty() {
            0
        } else {
            crate::tex_scan::detect_tex_macro_arity(&tex_exp)
        };
        local_hits.push((
            rank,
            stem.clone(),
            serde_json::json!({
                "source": "local",
                "mount": "",
                "stem": stem,
                "key": key,
                "tex": tex_exp,
                "typst": typst_exp,
                "typst_name": typst_name,
                "expanded_tex": exp_tex,
                "expanded_typst": exp_typst,
                "definition": def_trim,
                "arity": arity,
                "origin": cv.origin.as_deref().unwrap_or(""),
                "already_adopted": true,
                "adoption_status": "matched",
            }),
        ));
    }
    local_hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut symbols = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (_, stem, val) in local_hits.into_iter().take(lim) {
        seen.insert(stem);
        symbols.push(val);
    }
    (symbols, seen)
}

fn resolve_spool_math_suggest_symbols(
    ws: &crate::workspace::Workspace,
    state_bg: &AppState,
    tok_bg: &RequestCancelToken,
    eff_convs: &std::collections::BTreeMap<String, (&crate::model::Convention, bool, bool)>,
    raw_q: &str,
    lim: usize,
) -> Vec<serde_json::Value> {
    let (mount_filter, inner_q) = if let Some((m, rest)) = raw_q.split_once('/') {
        let m_clean = m.trim_start_matches('@');
        if is_valid_spool_mount(m_clean) && ws.spools.get_mount(m_clean).is_some() {
            (Some(m_clean), rest.trim())
        } else {
            (None, raw_q.trim_start_matches('@'))
        }
    } else {
        let clean = raw_q.trim_start_matches('@');
        if !clean.is_empty() && ws.spools.get_mount(clean).is_some() {
            (Some(clean), "")
        } else {
            (None, clean)
        }
    };

    let (local_symbols, seen_local_stems) = if mount_filter.is_none() {
        collect_local_convention_suggest_symbols(eff_convs, inner_q, lim)
    } else {
        (Vec::new(), std::collections::BTreeSet::new())
    };

    if ws.spools.config.spools.is_empty() {
        return local_symbols;
    }

    let query_cached = |only_mount: Option<&str>, q_str: &str| {
        suggest_spool_symbols_with(&ws.spools, q_str, lim * 2, |mount, _m, f| {
            if tok_bg.is_cancelled() {
                return;
            }
            if let Some(mf) = only_mount
                && mount != mf
            {
                return;
            }
            if let Ok(Some(reader)) = state_bg.spool_readers.open_mounted(&ws.spools, mount)
                && let Some(_sql_guard) = tok_bg.register(reader.interrupt_handle())
            {
                f(&reader);
            }
        })
    };
    let mut spool_syms = query_cached(mount_filter, inner_q);
    let mut eff_mount_filter = mount_filter;
    if spool_syms.is_empty() && eff_mount_filter.is_none() && inner_q.len() >= 2 {
        let lower = inner_q.to_ascii_lowercase();
        let mut prefix_matches = ws
            .spools
            .config
            .spools
            .keys()
            .filter(|k| k.to_ascii_lowercase().starts_with(&lower));
        if let Some(first) = prefix_matches.next()
            && prefix_matches.next().is_none()
        {
            eff_mount_filter = Some(first.as_str());
            spool_syms = query_cached(eff_mount_filter, "");
        }
    }
    let mut spool_rows = Vec::new();
    for s in spool_syms {
        if let Some(mf) = eff_mount_filter
            && s.mount != mf
        {
            continue;
        }
        let cls = classify_symbol_adoption(
            eff_convs,
            &s.mount,
            &s.stem,
            &s.tex,
            &s.definition,
            &s.expanded_tex,
            &s.expanded_typst,
        );
        if matches!(cls.status, "matched") && seen_local_stems.contains(&s.stem) {
            continue;
        }
        let arity = if s.tex.is_empty() {
            0
        } else {
            crate::tex_scan::detect_tex_macro_arity(&s.tex)
        };
        spool_rows.push(serde_json::json!({
            "source": "spool",
            "mount": s.mount,
            "stem": s.stem,
            "tex": s.tex,
            "typst": s.typst,
            "expanded_tex": s.expanded_tex,
            "expanded_typst": s.expanded_typst,
            "definition": s.definition,
            "arity": arity,
            "origin": format!("@{}/{}", s.mount, s.stem),
            "already_adopted": matches!(cls.status, "matched" | "aliased"),
            "adoption_status": cls.status,
            "adopted_key": cls.adopted_key,
            "adopted_shared": cls.adopted_shared,
            "local_tex": cls.local_tex,
            "local_definition": cls.local_def,
            "local_expanded_tex": cls.local_expanded_tex,
            "local_expanded_typst": cls.local_expanded_typst,
            "suggested_alias": suggest_spool_symbol_alias(&s.mount, &s.stem),
        }));
        if spool_rows.len() >= lim {
            break;
        }
    }
    if spool_rows.is_empty() {
        return local_symbols;
    }
    // Keep mounted spool matches visible even in threads with many local conventions.
    let local_quota = if local_symbols.len() + spool_rows.len() <= lim {
        local_symbols.len()
    } else {
        let min_spool = (lim / 2).max(1).min(spool_rows.len());
        lim.saturating_sub(min_spool).min(local_symbols.len())
    };
    let mut symbols: Vec<serde_json::Value> = local_symbols.into_iter().take(local_quota).collect();
    let spool_take = lim.saturating_sub(symbols.len());
    symbols.extend(spool_rows.into_iter().take(spool_take));
    symbols
}

#[derive(Deserialize, Default)]
pub struct SpoolItemQuery {
    #[serde(rename = "ref")]
    item_ref: Option<String>,
    t: Option<String>,
    peek: Option<String>,
}

pub async fn api_spools_item_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SpoolItemQuery>,
) -> Result<Response, Response> {
    let raw = q.item_ref.as_deref().unwrap_or("").trim();
    let Some((mount_s, item_id_s)) = parse_spool_ref(raw) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Expected ref=@<mount>/<id>",
        ));
    };
    let mount = mount_s.to_string();
    let item_id = item_id_s.to_string();
    let is_peek = matches!(q.peek.as_deref(), Some("1" | "true"));
    let cw = load_ws_cached(&state).await?;
    let req_thread = q.t.clone();
    let cw_bg = Arc::clone(&cw);
    let state_bg = Arc::clone(&state);
    let result = tokio::task::spawn_blocking(move || {
        build_spool_item_json(
            &state_bg,
            &cw_bg.ws,
            &mount,
            &item_id,
            req_thread.as_deref(),
            is_peek,
        )
    })
    .await
    .map_err(|e| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
    })?;
    match result {
        Ok(val) => Ok(Json(val).into_response()),
        Err((status, msg)) => Err(json_error(status, msg)),
    }
}

struct SymbolAdoptionClass {
    status: &'static str,
    adopted_key: String,
    adopted_shared: bool,
    local_tex: String,
    local_def: String,
    local_expanded_tex: String,
    local_expanded_typst: String,
}

fn classify_symbol_adoption(
    eff_convs: &std::collections::BTreeMap<String, (&crate::model::Convention, bool, bool)>,
    mount: &str,
    stem: &str,
    spool_tex: &str,
    spool_def: &str,
    spool_expanded_tex: &str,
    spool_expanded_typst: &str,
) -> SymbolAdoptionClass {
    let expected_origin = format!("@{mount}/{stem}");
    if let Some((cv, is_shared, _)) = eff_convs.get(stem) {
        let local_tex = cv
            .effective_tex_macro(stem)
            .map(|(_, e)| e)
            .unwrap_or_else(|| cv.tex.clone().unwrap_or_default());
        let local_tex_t = local_tex.trim();
        let local_def = cv.definition.trim();
        let local_exp = cv.normalized_expanded_tex().unwrap_or("");
        let local_exp_typ = cv.expanded_typst.as_deref().map(str::trim).unwrap_or("");
        let same_tex = local_tex_t == spool_tex.trim();
        let same_def = local_def == spool_def.trim() || spool_def.trim().is_empty();
        let same_exp = local_exp == spool_expanded_tex.trim();
        let same_exp_typ = local_exp_typ == spool_expanded_typst.trim();
        if same_tex && same_def && same_exp && same_exp_typ {
            return SymbolAdoptionClass {
                status: "matched",
                adopted_key: stem.to_string(),
                adopted_shared: *is_shared,
                local_tex: local_tex_t.to_string(),
                local_def: local_def.to_string(),
                local_expanded_tex: local_exp.to_string(),
                local_expanded_typst: local_exp_typ.to_string(),
            };
        }
        // Check if already resolved via an alias carrying origin = "@<mount>/<stem>".
        if let Some((alias_k, (acv, a_shared, _))) = eff_convs
            .iter()
            .find(|(_, (c, _, _))| c.origin.as_deref() == Some(expected_origin.as_str()))
        {
            let a_tex = acv
                .effective_tex_macro(alias_k)
                .map(|(_, e)| e)
                .unwrap_or_else(|| acv.tex.clone().unwrap_or_default());
            return SymbolAdoptionClass {
                status: "aliased",
                adopted_key: alias_k.clone(),
                adopted_shared: *a_shared,
                local_tex: a_tex.trim().to_string(),
                local_def: acv.definition.trim().to_string(),
                local_expanded_tex: acv.normalized_expanded_tex().unwrap_or("").to_string(),
                local_expanded_typst: acv
                    .expanded_typst
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string(),
            };
        }
        return SymbolAdoptionClass {
            status: "conflict",
            adopted_key: stem.to_string(),
            adopted_shared: *is_shared,
            local_tex: local_tex_t.to_string(),
            local_def: local_def.to_string(),
            local_expanded_tex: local_exp.to_string(),
            local_expanded_typst: local_exp_typ.to_string(),
        };
    }
    if let Some((alias_k, (acv, a_shared, _))) = eff_convs
        .iter()
        .find(|(_, (c, _, _))| c.origin.as_deref() == Some(expected_origin.as_str()))
    {
        let a_tex = acv
            .effective_tex_macro(alias_k)
            .map(|(_, e)| e)
            .unwrap_or_else(|| acv.tex.clone().unwrap_or_default());
        return SymbolAdoptionClass {
            status: "aliased",
            adopted_key: alias_k.clone(),
            adopted_shared: *a_shared,
            local_tex: a_tex.trim().to_string(),
            local_def: acv.definition.trim().to_string(),
            local_expanded_tex: acv.normalized_expanded_tex().unwrap_or("").to_string(),
            local_expanded_typst: acv
                .expanded_typst
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_string(),
        };
    }
    SymbolAdoptionClass {
        status: "none",
        adopted_key: String::new(),
        adopted_shared: false,
        local_tex: String::new(),
        local_def: String::new(),
        local_expanded_tex: String::new(),
        local_expanded_typst: String::new(),
    }
}

fn edge_stub_to_json(mount: &str, stub: SpoolEdgeStub) -> serde_json::Value {
    serde_json::json!({
        "id": stub.id,
        "ref": format!("@{mount}/{}", stub.id),
        "kind": stub.kind,
        "title": stub.title,
        "locator": stub.locator,
        "relation": stub.relation,
    })
}

fn build_spool_item_json(
    state: &AppState,
    ws: &crate::workspace::Workspace,
    mount: &str,
    item_id: &str,
    req_thread: Option<&str>,
    is_peek: bool,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let Some(m) = ws.spools.get_mount(mount) else {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Spool `@{mount}` is not mounted"),
        ));
    };
    let thread_slug = req_thread
        .filter(|s| ws.threads.contains_key(*s))
        .or_else(|| ws.threads.keys().next().map(String::as_str))
        .unwrap_or("");
    let has_remote_url = m.sources.iter().any(|s| !s.trim().is_empty());
    let used_by: Vec<serde_json::Value> = if is_peek {
        Vec::new()
    } else {
        find_spool_citers(ws, mount, Some(item_id))
            .into_iter()
            .map(|(th, cid, _)| {
                let title = ws
                    .card(&th, &cid)
                    .map(|c| c.frontmatter.title.clone())
                    .unwrap_or_else(|| cid.clone());
                serde_json::json!({
                    "key": format!("{th}/{cid}"),
                    "thread": th,
                    "card": cid,
                    "title": title,
                    "href": urls::card_url(&th, &cid),
                })
            })
            .collect()
    };
    let suspect_rec = ws.spools.get_suspect(mount, item_id);

    match state.spool_readers.open_mounted(&ws.spools, mount) {
        Ok(Some(reader)) => {
            let Some(item) = reader
                .get_item_loose(item_id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            else {
                return Err((
                    StatusCode::NOT_FOUND,
                    format!("Unknown item `@{mount}/{item_id}`"),
                ));
            };
            let canonical_id = item.id.clone();
            let loc = reader.manifest().format_locator(&item);
            let url = reader.manifest().format_item_url(&item);
            let cite_key = reader.manifest().effective_cite_key();
            if is_peek {
                let macros = reader.list_scope_macros(&item.scope_id).unwrap_or_default();
                drop(reader);
                let stmt_html = render_markdown_in_spool(&item.statement, ws, thread_slug, mount);
                let sym_json: Vec<serde_json::Value> = macros
                    .into_iter()
                    .map(|(stem, tex)| serde_json::json!({ "stem": stem, "tex": tex }))
                    .collect();
                return Ok(serde_json::json!({
                    "mount": mount,
                    "id": canonical_id,
                    "ref": format!("@{mount}/{canonical_id}"),
                    "pack_name": m.pack_name,
                    "pack_kind": m.kind,
                    "version": m.version,
                    "trust": m.trust.label(),
                    "hydrated": true,
                    "kind": item.kind,
                    "state": item.state,
                    "title": item.title,
                    "locator": loc,
                    "url": url,
                    "cite_key": cite_key,
                    "statement": item.statement,
                    "statement_html": stmt_html,
                    "scope": { "scope_id": item.scope_id, "symbols": sym_json },
                    "suspect": suspect_rec.is_some(),
                    "suspect_reason": suspect_rec.map(|s| s.reason.clone()).unwrap_or_default(),
                }));
            }
            let scope = reader.get_scope(&item.scope_id).ok();
            let body = reader.get_body(&canonical_id).ok().flatten();
            let raw_deps = reader.list_hydrated_deps(&canonical_id).unwrap_or_default();
            let deps: Vec<serde_json::Value> = raw_deps
                .into_iter()
                .map(|d| edge_stub_to_json(mount, d))
                .collect();
            let (raw_links, links_total) = reader
                .list_hydrated_links_capped(&canonical_id, true, 30)
                .unwrap_or_default();
            let links: Vec<serde_json::Value> = raw_links
                .into_iter()
                .map(|l| edge_stub_to_json(mount, l))
                .collect();
            let (rev_stubs, reverse_total) = reader
                .list_hydrated_reverse_edges(&canonical_id, 30)
                .unwrap_or_default();
            let reverse_edges: Vec<serde_json::Value> = rev_stubs
                .into_iter()
                .map(|r| edge_stub_to_json(mount, r))
                .collect();
            drop(reader);

            let stmt_html = render_markdown_in_spool(&item.statement, ws, thread_slug, mount);
            let proof_text = body
                .as_ref()
                .map(|b| b.proof_or_prose.clone())
                .unwrap_or_default();
            let proof_html = if proof_text.trim().is_empty() {
                String::new()
            } else {
                render_markdown_in_spool(&proof_text, ws, thread_slug, mount)
            };
            let notes_text = body.as_ref().map(|b| b.notes.clone()).unwrap_or_default();
            let notes_html = if notes_text.trim().is_empty() {
                String::new()
            } else {
                render_markdown_in_spool(&notes_text, ws, thread_slug, mount)
            };
            let conflicts: Vec<serde_json::Value> = if let Some(ref sc) = scope
                && !sc.defaults.is_empty()
                && !thread_slug.is_empty()
            {
                let thread_eff = crate::conventions::resolve_thread_ambient_scope(
                    &ws.conventions,
                    ws.threads.get(thread_slug).map(|t| &t.conventions),
                );
                detect_scope_default_conflicts(
                    &format!("thread {thread_slug}"),
                    &thread_eff,
                    &[(format!("@{mount}/{canonical_id}"), sc.to_ambient_scope())],
                )
                .into_iter()
                .map(|c| {
                    serde_json::json!({
                        "key": c.key,
                        "thread_label": c.left_scope,
                        "thread_value": c.left_value,
                        "spool_value": c.right_value,
                    })
                })
                .collect()
            } else {
                Vec::new()
            };
            let eff_convs = if !thread_slug.is_empty() {
                ws.effective_conventions(thread_slug)
            } else {
                std::collections::BTreeMap::new()
            };
            let scope_json = scope.map(|sc| {
                let sa_html = if sc.standing_assumptions.trim().is_empty() {
                    String::new()
                } else {
                    render_markdown_in_spool(sc.standing_assumptions.trim(), ws, thread_slug, mount)
                };
                serde_json::json!({
                    "scope_id": sc.scope_id,
                    "standing_assumptions": sc.standing_assumptions,
                    "standing_assumptions_html": sa_html,
                    "defaults": sc.defaults,
                    "symbols": sc.symbols.values().map(|s| {
                        let cls = classify_symbol_adoption(
                            &eff_convs,
                            mount,
                            &s.stem,
                            &s.tex,
                            &s.definition,
                            &s.expanded_tex,
                            &s.expanded_typst,
                        );
                        serde_json::json!({
                            "stem": s.stem,
                            "tex": s.tex,
                            "typst": s.typst,
                            "expanded_tex": s.expanded_tex,
                            "expanded_typst": s.expanded_typst,
                            "definition": s.definition,
                            "already_adopted": matches!(cls.status, "matched" | "aliased"),
                            "adoption_status": cls.status,
                            "adopted_key": cls.adopted_key,
                            "adopted_shared": cls.adopted_shared,
                            "local_tex": cls.local_tex,
                            "local_definition": cls.local_def,
                            "local_expanded_tex": cls.local_expanded_tex,
                            "local_expanded_typst": cls.local_expanded_typst,
                            "suggested_alias": suggest_spool_symbol_alias(mount, &s.stem),
                        })
                    }).collect::<Vec<_>>(),
                })
            });
            Ok(serde_json::json!({
                "mount": mount,
                "id": canonical_id,
                "ref": format!("@{mount}/{canonical_id}"),
                "pack_name": m.pack_name,
                "pack_kind": m.kind,
                "version": m.version,
                "trust": m.trust.label(),
                "file_sha256": m.file_sha256,
                "hydrated": true,
                "has_remote_url": has_remote_url,
                "kind": item.kind,
                "state": item.state,
                "title": item.title,
                "locator": loc,
                "url": url,
                "cite_key": cite_key,
                "statement": item.statement,
                "statement_html": stmt_html,
                "proof_html": proof_html,
                "notes_html": notes_html,
                "scope": scope_json,
                "conflicts": conflicts,
                "deps": deps,
                "links": links,
                "links_total": links_total,
                "reverse_edges": reverse_edges,
                "reverse_total": reverse_total,
                "used_by": used_by,
                "suspect": suspect_rec.is_some(),
                "suspect_reason": suspect_rec.map(|s| s.reason.clone()).unwrap_or_default(),
            }))
        }
        Ok(None) => {
            let pin = ws.spools.get_pin(mount, item_id);
            Ok(serde_json::json!({
                "mount": mount,
                "id": item_id,
                "ref": format!("@{mount}/{item_id}"),
                "pack_name": m.pack_name,
                "pack_kind": m.kind,
                "version": m.version,
                "trust": m.trust.label(),
                "file_sha256": m.file_sha256,
                "hydrated": false,
                "has_remote_url": has_remote_url,
                "kind": pin.map(|p| p.kind.clone()).unwrap_or_else(|| "unknown".into()),
                "state": pin.map(|p| p.state.clone()).unwrap_or_else(|| "unhydrated".into()),
                "title": pin.map(|p| p.title.clone()).unwrap_or_else(|| format!("@{mount}/{item_id}")),
                "locator": pin.map(|p| p.locator.clone()).unwrap_or_default(),
                "statement": "",
                "statement_html": "",
                "proof_html": "",
                "conflicts": [],
                "deps": [],
                "links": [],
                "links_total": 0,
                "reverse_edges": [],
                "reverse_total": 0,
                "used_by": used_by,
                "suspect": suspect_rec.is_some(),
                "suspect_reason": suspect_rec.map(|s| s.reason.clone()).unwrap_or_default(),
            }))
        }
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

pub async fn library_spool_stack_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath(mount): AxPath<String>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    if !is_valid_spool_mount(&mount) {
        return Err((StatusCode::BAD_REQUEST, "Invalid spool mount").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let Some(m) = ws.spools.get_mount(&mount) else {
        return Ok(axum::response::Html(format!(
            r#"<div class="cb-preview-math-col small muted">Spool <code>@{}</code> is not mounted.</div><div class="cb-preview-ctx-col"></div>"#,
            escape_html(&mount)
        ))
        .into_response());
    };
    let scope_thread = q.t.as_deref().filter(|s| ws.threads.contains_key(*s));
    let thread_slug = scope_thread
        .or_else(|| ws.threads.keys().next().map(String::as_str))
        .unwrap_or("");
    let t_q = if thread_slug.is_empty() {
        String::new()
    } else {
        format!("?t={}", percent_encode_query(thread_slug))
    };
    let all_citers = find_spool_citers(ws, &mount, None);
    let citers: Vec<(String, String, bool)> = if let Some(th) = scope_thread {
        let scoped: Vec<_> = all_citers
            .iter()
            .filter(|(t, _, _)| t == th)
            .cloned()
            .collect();
        if scoped.is_empty() {
            all_citers
        } else {
            scoped
        }
    } else {
        all_citers
    };
    let mut thread_cited_ids: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for (th, cid, _) in &citers {
        if let Some(doc) = ws.card(th, cid) {
            for raw in doc
                .frontmatter
                .deps
                .iter()
                .chain(doc.frontmatter.sources.iter())
            {
                if let Some((rm, rid)) = parse_spool_ref(raw)
                    && rm == mount
                {
                    thread_cited_ids.insert(rid.to_string());
                }
            }
        }
    }
    let pins = ws.spools.pins.get(&mount);
    let mut item_rows = String::new();
    let mut shown_count = 0usize;
    if let Some(pf) = pins {
        for (item_id, pin) in &pf.pins {
            if !thread_cited_ids.is_empty() && !thread_cited_ids.contains(item_id) {
                continue;
            }
            shown_count += 1;
            let is_susp = pf.suspect.contains_key(item_id);
            let status_chip = if is_susp {
                r#"<span class="st-chip err">SUSPECT</span>"#
            } else {
                ""
            };
            let title = if pin.title.trim().is_empty() {
                item_id.as_str()
            } else {
                pin.title.trim()
            };
            let href = format!(
                "/library/@{}/{}{t_q}",
                percent_encode_query(&mount),
                percent_encode_query(item_id)
            );
            item_rows.push_str(&format!(
                r#"<div class="cb-stack-prev-row"><a href="{href}"><strong>{t_e}</strong> <span class="mono t-sub">@{m_e}/{id_e}</span></a>{status_chip}</div>"#,
                m_e = escape_html(&mount),
                id_e = escape_html(item_id),
                t_e = escape_html(title),
            ));
        }
    }
    if item_rows.is_empty() {
        item_rows = r#"<div class="small muted">No pinned items yet.</div>"#.to_string();
    }
    let mut ctx_html = format!(
        r#"<div class="cb-prev-sec-lbl mono">SPOOL</div><div class="small muted" style="margin-bottom:8px"><code>@{m_e}</code> ({pk_e} v{v_e}, {tr_e})</div><div style="margin-bottom:8px"><button type="button" class="btn ctrl-xs" data-cb-expand-stack="{m_e}">Expand stack</button></div>"#,
        m_e = escape_html(&mount),
        pk_e = escape_html(&m.pack_name),
        v_e = escape_html(&m.version),
        tr_e = escape_html(m.trust.label()),
    );
    if !citers.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:8px">CITED BY ({})</div><div class="cb-prev-chips">"#,
            citers.len()
        ));
        for (th, cid, _) in &citers {
            let lbl = ws
                .card(th, cid)
                .map(|c| c.frontmatter.title.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("{th}/{cid}"));
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{t_e}/{c_e}" title="{t_e}/{c_e}"><span>{l_e}</span></button>"#,
                t_e = escape_html(th),
                c_e = escape_html(cid),
                l_e = escape_html(&lbl),
            ));
        }
        ctx_html.push_str("</div>");
    }
    let html = format!(
        r#"<div class="cb-preview-math-col"><div class="cb-prev-sec-lbl mono">CITED ITEMS IN @{m_e} ({shown_count})</div><div class="cb-stack-prev-list">{item_rows}</div></div><div class="cb-preview-ctx-col">{ctx_html}</div>"#,
        m_e = escape_html(&mount),
    );
    Ok(axum::response::Html(html).into_response())
}

pub async fn library_spool_preview_drawer_handler(
    State(state): State<Arc<AppState>>,
    AxPath((mount, item_id)): AxPath<(String, String)>,
    Query(q): Query<LibraryQuery>,
) -> Result<Response, Response> {
    if !is_valid_spool_mount(&mount) || !is_valid_spool_item_id(&item_id) {
        return Err((StatusCode::BAD_REQUEST, "Invalid spool reference").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let req_thread = q.t.clone();
    let cw_bg = Arc::clone(&cw);
    let state_bg = Arc::clone(&state);
    let m_bg = mount.clone();
    let id_bg = item_id.clone();
    let html = tokio::task::spawn_blocking(move || {
        render_spool_preview_drawer_html(&state_bg, &cw_bg.ws, &m_bg, &id_bg, req_thread.as_deref())
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
            .into_response()
    })?;
    Ok(axum::response::Html(html).into_response())
}

struct SpoolDrawerDetails {
    title: String,
    locator: String,
    stmt_html: String,
    proof_html: String,
    setup_html: String,
    conflicts_html: String,
    upstream_url: Option<String>,
    prereq_count: usize,
    macros_json: String,
}

fn load_spool_drawer_details(
    state: &AppState,
    ws: &crate::workspace::Workspace,
    mount: &str,
    item_id: &str,
    thread_slug: &str,
) -> SpoolDrawerDetails {
    let ref_str = format!("@{mount}/{item_id}");
    if let Ok(Some(reader)) = state.spool_readers.open_mounted(&ws.spools, mount) {
        if let Some(item) = reader.get_item_loose(item_id).ok().flatten() {
            let loc = reader.manifest().format_locator(&item);
            let upstream_url = reader.manifest().format_item_url(&item);
            let sc_opt = reader.get_scope(&item.scope_id).ok();
            let body = reader.get_body(&item.id).ok().flatten();
            let prereq_count = reader.list_deps(&item.id).map(|v| v.len()).unwrap_or(0);
            drop(reader);
            let stmt_html = render_markdown_in_spool(&item.statement, ws, thread_slug, mount);
            let proof_html = body
                .as_ref()
                .map(|b| b.proof_or_prose.trim())
                .filter(|s| !s.is_empty())
                .map(|s| render_markdown_in_spool(s, ws, thread_slug, mount))
                .unwrap_or_default();
            let (setup_html, conflicts_html, macros_json) =
                render_drawer_scope_bits(ws, mount, &item.id, thread_slug, sc_opt.as_ref());
            return SpoolDrawerDetails {
                title: item.title,
                locator: loc,
                stmt_html,
                proof_html,
                setup_html,
                conflicts_html,
                upstream_url,
                prereq_count,
                macros_json,
            };
        }
        return SpoolDrawerDetails {
            title: ref_str,
            locator: String::new(),
            stmt_html: r#"<p class="small muted">Item not found in mounted spool.</p>"#.into(),
            proof_html: String::new(),
            setup_html: String::new(),
            conflicts_html: String::new(),
            upstream_url: None,
            prereq_count: 0,
            macros_json: String::new(),
        };
    }
    let pin = ws.spools.get_pin(mount, item_id);
    SpoolDrawerDetails {
        title: pin.map(|p| p.title.clone()).unwrap_or(ref_str),
        locator: pin.map(|p| p.locator.clone()).unwrap_or_default(),
        stmt_html: r#"<p class="small muted">Pack file is not downloaded on this machine yet. Open in Library to download it.</p>"#.into(),
        proof_html: String::new(),
        setup_html: String::new(),
        conflicts_html: String::new(),
        upstream_url: None,
        prereq_count: 0,
        macros_json: String::new(),
    }
}

fn render_drawer_scope_bits(
    ws: &crate::workspace::Workspace,
    mount: &str,
    canonical_id: &str,
    thread_slug: &str,
    sc_opt: Option<&crate::spool::SpoolScope>,
) -> (String, String, String) {
    let Some(sc) = sc_opt else {
        return (String::new(), String::new(), String::new());
    };
    let mut parts = Vec::new();
    if !sc.standing_assumptions.trim().is_empty() {
        parts.push(format!(
            r#"<div class="small muted">{}</div>"#,
            render_markdown_in_spool(sc.standing_assumptions.trim(), ws, thread_slug, mount)
        ));
    }
    if !sc.defaults.is_empty() {
        let chips: String = sc
            .defaults
            .iter()
            .map(|(k, v)| {
                format!(
                    r#"<span class="chip-hairline mono">{} = {}</span>"#,
                    escape_html(k),
                    escape_html(v)
                )
            })
            .collect();
        parts.push(format!(r#"<div class="cb-prev-chips">{chips}</div>"#));
    }
    let mut conflicts_html = String::new();
    let conf_href = if thread_slug.is_empty() {
        String::new()
    } else {
        format!(
            "/t/{}/ledger?tab=conflicts",
            percent_encode_query(thread_slug)
        )
    };
    if !sc.defaults.is_empty() && !thread_slug.is_empty() {
        let thread_eff = crate::conventions::resolve_thread_ambient_scope(
            &ws.conventions,
            ws.threads.get(thread_slug).map(|t| &t.conventions),
        );
        for c in detect_scope_default_conflicts(
            &format!("thread {thread_slug}"),
            &thread_eff,
            &[(format!("@{mount}/{canonical_id}"), sc.to_ambient_scope())],
        ) {
            conflicts_html.push_str(&format!(
                r#"<div class="lib-notice-bar warn" style="margin-bottom:6px"><span>Convention conflict on <code>{}</code>: {} uses <code>{}</code>, spool uses <code>{}</code>.</span><a class="ctrl-xs" href="{}">Review &rarr;</a></div>"#,
                escape_html(&c.key),
                escape_html(&c.left_scope),
                escape_html(&c.left_value),
                escape_html(&c.right_value),
                escape_html(&conf_href),
            ));
        }
    }
    if !sc.symbols.is_empty() && !thread_slug.is_empty() {
        let eff_convs = ws.effective_conventions(thread_slug);
        for sym in sc.symbols.values() {
            let cls = classify_symbol_adoption(
                &eff_convs,
                mount,
                &sym.stem,
                &sym.tex,
                &sym.definition,
                &sym.expanded_tex,
                &sym.expanded_typst,
            );
            if cls.status == "conflict" {
                conflicts_html.push_str(&format!(
                    r#"<div class="lib-notice-bar warn" style="margin-bottom:6px"><span>Notation conflict on <code>\{}</code>: local uses <code>{}</code>, @{} uses <code>{}</code>.</span><a class="ctrl-xs" href="{}">Resolve &rarr;</a></div>"#,
                    escape_html(&sym.stem),
                    escape_html(if cls.local_tex.is_empty() { &cls.local_def } else { &cls.local_tex }),
                    escape_html(mount),
                    escape_html(if sym.tex.trim().is_empty() { sym.definition.trim() } else { sym.tex.trim() }),
                    escape_html(&conf_href),
                ));
            }
        }
    }
    let mut macro_map = serde_json::Map::new();
    for sym in sc.symbols.values() {
        if !sym.stem.is_empty() && !sym.tex.is_empty() {
            macro_map.insert(
                format!("\\{}", sym.stem),
                serde_json::Value::String(sym.tex.clone()),
            );
        }
    }
    let macros_json = if macro_map.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&macro_map)
            .unwrap_or_default()
            .replace("</", "<\\/")
    };
    (parts.join(""), conflicts_html, macros_json)
}

fn render_spool_preview_drawer_html(
    state: &AppState,
    ws: &crate::workspace::Workspace,
    mount: &str,
    item_id: &str,
    req_thread: Option<&str>,
) -> String {
    let ref_str = format!("@{mount}/{item_id}");
    let Some(m) = ws.spools.get_mount(mount) else {
        return format!(
            r#"<div class="cb-preview-math-col small muted">Spool <code>{}</code> is not mounted.</div><div class="cb-preview-ctx-col"></div>"#,
            escape_html(&format!("@{mount}"))
        );
    };
    let thread_slug = req_thread
        .filter(|s| ws.threads.contains_key(*s))
        .or_else(|| ws.threads.keys().next().map(String::as_str))
        .unwrap_or("");
    let det = load_spool_drawer_details(state, ws, mount, item_id, thread_slug);
    let suspect_html = ws
        .spools
        .get_suspect(mount, item_id)
        .map(|s| {
            let suffix = if s.reason.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", escape_html(s.reason.trim()))
            };
            format!(
                r#"<div class="lib-notice-bar err" style="margin-bottom:6px"><span>Flagged suspect{suffix}</span></div>"#
            )
        })
        .unwrap_or_default();
    let citers = find_spool_citers(ws, mount, Some(item_id));
    let prereq_note = if det.prereq_count > 0 {
        format!(" &middot; {} prereqs", det.prereq_count)
    } else {
        String::new()
    };
    let upstream_btn = det
        .upstream_url
        .as_deref()
        .map(|u| {
            format!(
                r#"<div style="margin-bottom:10px"><a class="ctrl-xs" href="{}" target="_blank" rel="noopener noreferrer">Open upstream &rarr;</a></div>"#,
                escape_html(u)
            )
        })
        .unwrap_or_default();
    let mut ctx_html = format!(
        r#"<div class="cb-prev-sec-lbl mono">SPOOL</div><div class="small muted" style="margin-bottom:8px"><code>@{m_e}</code> ({pk_e} v{v_e}, {tr_e}{prereq_note})</div>{upstream_btn}"#,
        m_e = escape_html(mount),
        pk_e = escape_html(&m.pack_name),
        v_e = escape_html(&m.version),
        tr_e = escape_html(m.trust.label()),
    );
    if !det.setup_html.is_empty() {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">STANDING SETUP</div>"#);
        ctx_html.push_str(&det.setup_html);
    }
    if !citers.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CITED BY ({})</div><div class="cb-prev-chips">"#,
            citers.len()
        ));
        for (th, cid, _) in &citers {
            let lbl = ws
                .card(th, cid)
                .map(|c| c.frontmatter.title.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("{th}/{cid}"));
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{t_e}/{c_e}" title="{t_e}/{c_e}"><span>{l_e}</span></button>"#,
                t_e = escape_html(th),
                c_e = escape_html(cid),
                l_e = escape_html(&lbl),
            ));
        }
        ctx_html.push_str("</div>");
    }
    let clean_loc = det
        .locator
        .strip_prefix(&format!("{} \u{00b7} ", det.title))
        .or_else(|| det.locator.strip_prefix(&format!("{} · ", det.title)))
        .unwrap_or(&det.locator)
        .trim();
    let loc_badge = if !clean_loc.is_empty() && clean_loc != det.title {
        format!(
            r#" <span class="mono muted small">&middot; {}</span>"#,
            escape_html(clean_loc)
        )
    } else {
        String::new()
    };
    let proof_block = if det.proof_html.is_empty() {
        String::new()
    } else {
        format!(
            r#"<details class="lib-spool-proof" style="margin-top:8px"><summary>Proof / prose</summary><div class="prose-body">{}</div></details>"#,
            det.proof_html
        )
    };
    let macros_island = if det.macros_json.is_empty() {
        String::new()
    } else {
        format!(
            r#"<script type="application/json" data-spool-macros="1">{}</script>"#,
            det.macros_json
        )
    };
    format!(
        r#"{macros_island}<div class="cb-preview-math-col"><div class="cb-prev-title-row"><span class="mono small muted">{ref_e}</span>{loc_badge}</div>{suspect_html}{conflicts_html}<div class="cb-prev-math math-render">{stmt_html}</div>{proof_block}</div><div class="cb-preview-ctx-col">{ctx_html}</div>"#,
        ref_e = escape_html(&ref_str),
        conflicts_html = det.conflicts_html,
        stmt_html = det.stmt_html,
    )
}

#[derive(Deserialize)]
pub struct AddSpoolForm {
    csrf: String,
    target: String,
    #[serde(default)]
    mount_as: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    t: String,
}

pub async fn library_spools_add_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AddSpoolForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    let target = form.target.trim();
    if target.is_empty() {
        return Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            "Spool target is required",
        ));
    }
    let mount_as = (!form.mount_as.trim().is_empty()).then_some(form.mount_as.trim());
    let note = (!form.note.trim().is_empty()).then(|| form.note.trim().to_string());
    // Download, install, and verify the `.spool` BEFORE acquiring evidence_lock so slow network
    // fetches never block concurrent card edits or receipt writes in the workspace.
    let prep = match prepare_spool_add(target).await {
        Ok(p) => p,
        Err(e) => {
            return Err(spool_form_err(
                &headers,
                StatusCode::BAD_REQUEST,
                e.to_string(),
            ));
        }
    };
    let _g = state.evidence_lock.lock().await;
    match commit_prepared_spool_add(&state.root, prep, mount_as, note) {
        Ok(out) => {
            let msg = format!(
                "Added spool @{} ({} v{}, {} items)",
                out.mount, out.pack_name, out.version, out.item_count
            );
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({
                    "ok": true,
                    "mount": out.mount,
                    "message": msg,
                }))
                .into_response())
            } else {
                let dest = append_thread_param(
                    &format!("/library/spools?msg={}", percent_encode_query(&msg)),
                    Some(&form.t),
                    &state.root,
                );
                Ok(Redirect::to(&dest).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize, Default)]
pub struct UploadSpoolQuery {
    #[serde(default)]
    mount_as: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    hydrate_mount: String,
}

async fn stream_spool_upload_to_tmp(body: Body) -> Result<PathBuf, Response> {
    let store_root = spool_store_root()
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let tmp_dir = store_root.join("tmp");
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let tmp_path = tmp_dir.join(format!(
        "upload-{}-{}.spool.part",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut file = std::fs::File::create(&tmp_path)
        .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&tmp_path);
                return Err(json_error(
                    StatusCode::BAD_REQUEST,
                    format!("upload stream failed: {e}"),
                ));
            }
        };
        written = written.saturating_add(chunk.len() as u64);
        if written > MAX_SPOOL_DOWNLOAD_BYTES {
            drop(file);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Uploaded .spool file exceeds maximum size limit",
            ));
        }
        if let Err(e) = std::io::Write::write_all(&mut file, &chunk) {
            drop(file);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
    }
    drop(file);
    if written == 0 {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(json_error(StatusCode::BAD_REQUEST, "Empty .spool upload"));
    }
    Ok(tmp_path)
}

pub async fn library_spools_upload_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<UploadSpoolQuery>,
    body: Body,
) -> Result<Response, Response> {
    verify_mutation_json(&state, &headers, None).map_err(IntoResponse::into_response)?;
    let tmp_path = stream_spool_upload_to_tmp(body).await?;

    let hydrate_m = q.hydrate_mount.trim();
    if !hydrate_m.is_empty() {
        if !is_valid_spool_mount(hydrate_m) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Invalid spool mount name",
            ));
        }
        let res = hydrate_spool_from_file(&state.root, hydrate_m, &tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        return match res {
            Ok(_) => Ok(Json(serde_json::json!({
                "ok": true,
                "mount": hydrate_m,
                "message": format!("Loaded local file for @{hydrate_m}"),
            }))
            .into_response()),
            Err(e) => Err(json_error(StatusCode::BAD_REQUEST, e.to_string())),
        };
    }

    let target_str = tmp_path.to_string_lossy().to_string();
    let prep = prepare_spool_add(&target_str).await;
    let _ = std::fs::remove_file(&tmp_path);
    let prep = match prep {
        Ok(p) => p,
        Err(e) => return Err(json_error(StatusCode::BAD_REQUEST, e.to_string())),
    };
    let mount_as = (!q.mount_as.trim().is_empty()).then_some(q.mount_as.trim());
    let note = (!q.note.trim().is_empty()).then(|| q.note.trim().to_string());
    let _g = state.evidence_lock.lock().await;
    match commit_prepared_spool_add(&state.root, prep, mount_as, note) {
        Ok(out) => Ok(Json(serde_json::json!({
            "ok": true,
            "mount": out.mount,
            "message": format!(
                "Added spool @{} ({} v{}, {} items)",
                out.mount, out.pack_name, out.version, out.item_count
            ),
        }))
        .into_response()),
        Err(e) => Err(json_error(StatusCode::BAD_REQUEST, e.to_string())),
    }
}

#[derive(Deserialize)]
pub struct FetchSpoolsForm {
    csrf: String,
    #[serde(default)]
    mount: String,
    #[serde(default)]
    from_dir: String,
    #[serde(default)]
    offline: String,
    #[serde(default)]
    t: String,
}

pub async fn library_spools_fetch_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<FetchSpoolsForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    let mount_opt = (!form.mount.trim().is_empty()).then_some(form.mount.trim());
    let from_dirs: Vec<PathBuf> = if form.from_dir.trim().is_empty() {
        Vec::new()
    } else {
        vec![PathBuf::from(form.from_dir.trim())]
    };
    let offline = matches!(form.offline.trim(), "1" | "true");
    match spool_fetch(&state.root, mount_opt, &from_dirs, offline).await {
        Ok(rep) => {
            let msg = format!(
                "Downloaded {} local, {} remote ({} missing)",
                rep.hydrated_local.len(),
                rep.hydrated_remote.len(),
                rep.missing.len()
            );
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({
                    "ok": rep.missing.is_empty(),
                    "message": msg,
                    "missing": rep.missing.len(),
                }))
                .into_response())
            } else {
                let dest = append_thread_param(
                    &format!("/library/spools?msg={}", percent_encode_query(&msg)),
                    Some(&form.t),
                    &state.root,
                );
                Ok(Redirect::to(&dest).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct TrustSpoolForm {
    csrf: String,
    trust: String,
    #[serde(default)]
    t: String,
}

pub async fn library_spools_trust_handler(
    State(state): State<Arc<AppState>>,
    AxPath(mount): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<TrustSpoolForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_spool_mount(&mount) {
        return Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid spool mount",
        ));
    }
    let trust = match form.trust.trim().to_ascii_lowercase().as_str() {
        "trusted" => SpoolTrust::Trusted,
        "adopted" => SpoolTrust::Adopted,
        _ => {
            return Err(spool_form_err(
                &headers,
                StatusCode::BAD_REQUEST,
                "Invalid trust level (expected trusted or adopted)",
            ));
        }
    };
    let _g = state.evidence_lock.lock().await;
    match spool_set_trust(&state.root, &mount, trust) {
        Ok(sha) => {
            let msg = format!(
                "Set @{mount} trust to {} ({})",
                trust.label(),
                &sha[..12.min(sha.len())]
            );
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({ "ok": true, "message": msg })).into_response())
            } else {
                let dest = append_thread_param(
                    &format!("/library/spools?msg={}", percent_encode_query(&msg)),
                    Some(&form.t),
                    &state.root,
                );
                Ok(Redirect::to(&dest).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct RemoveSpoolForm {
    csrf: String,
    #[serde(default)]
    force: String,
    #[serde(default)]
    t: String,
}

pub async fn library_spools_remove_handler(
    State(state): State<Arc<AppState>>,
    AxPath(mount): AxPath<String>,
    headers: HeaderMap,
    Form(form): Form<RemoveSpoolForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_spool_mount(&mount) {
        return Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid spool mount",
        ));
    }
    let force = matches!(form.force.trim(), "1" | "true");
    let _g = state.evidence_lock.lock().await;
    match spool_remove(&state.root, &mount, force) {
        Ok(_) => {
            let msg = format!("Removed spool @{mount}");
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({ "ok": true, "message": msg })).into_response())
            } else {
                let dest = append_thread_param(
                    &format!("/library/spools?msg={}", percent_encode_query(&msg)),
                    Some(&form.t),
                    &state.root,
                );
                Ok(Redirect::to(&dest).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct SuspectSpoolForm {
    csrf: String,
    mount: String,
    id: String,
    suspect: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    t: String,
}

pub async fn library_spools_suspect_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SuspectSpoolForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    if !is_valid_spool_mount(form.mount.trim()) || !is_valid_spool_item_id(form.id.trim()) {
        return Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid spool reference",
        ));
    }
    let suspect = matches!(form.suspect.trim(), "1" | "true");
    let clear = !suspect;
    let _g = state.evidence_lock.lock().await;
    match set_spool_item_suspect(
        &state.root,
        form.mount.trim(),
        form.id.trim(),
        form.reason.trim(),
        clear,
    ) {
        Ok(()) => {
            let msg = if suspect {
                format!(
                    "Flagged @{}/{} as suspect",
                    form.mount.trim(),
                    form.id.trim()
                )
            } else {
                format!(
                    "Cleared suspect flag on @{}/{}",
                    form.mount.trim(),
                    form.id.trim()
                )
            };
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({ "ok": true, "message": msg })).into_response())
            } else {
                let dest = append_thread_param(
                    &format!("/library/spools?msg={}", percent_encode_query(&msg)),
                    Some(&form.t),
                    &state.root,
                );
                Ok(Redirect::to(&dest).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct AdoptSpoolForm {
    csrf: String,
    thread: String,
    mount: String,
    id: String,
    #[serde(default)]
    rewire: String,
}

pub async fn library_spools_adopt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AdoptSpoolForm>,
) -> Result<Response, Response> {
    verify_mutation(&state, &headers, Some(&form.csrf)).map_err(IntoResponse::into_response)?;
    let thread = form.thread.trim();
    let mount = form.mount.trim();
    let id = form.id.trim();
    if !is_valid_slug(thread) || !is_valid_spool_mount(mount) || !is_valid_spool_item_id(id) {
        return Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            "Invalid thread or spool reference",
        ));
    }
    let rewire = matches!(form.rewire.trim(), "1" | "true");
    let _g = state.evidence_lock.lock().await;
    match adopt_spool_item_into_thread(&state.root, thread, mount, id, rewire) {
        Ok((slug, _, rewired)) => {
            let href = urls::card_url(thread, &slug);
            let msg = if rewired == 0 {
                format!("Copied @{mount}/{id} to {thread}/{slug}")
            } else if rewired == 1 {
                format!("Copied @{mount}/{id} to {thread}/{slug} and updated 1 citing card")
            } else {
                format!(
                    "Copied @{mount}/{id} to {thread}/{slug} and updated {rewired} citing cards"
                )
            };
            if wants_json(&headers) {
                Ok(Json(serde_json::json!({
                    "ok": true,
                    "thread": thread,
                    "slug": slug,
                    "href": href,
                    "rewired": rewired,
                    "message": msg,
                }))
                .into_response())
            } else {
                Ok(Redirect::to(&href).into_response())
            }
        }
        Err(e) => Err(spool_form_err(
            &headers,
            StatusCode::BAD_REQUEST,
            e.to_string(),
        )),
    }
}

#[derive(Deserialize)]
pub struct AdoptSymbolPayload {
    mount: String,
    stem: String,
    #[serde(default)]
    alias: String,
    #[serde(default)]
    scope: String,
}

pub async fn adopt_spool_symbol_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    headers: HeaderMap,
    Json(body): Json<AdoptSymbolPayload>,
) -> Result<Response, Response> {
    verify_mutation_json(&state, &headers, None).map_err(IntoResponse::into_response)?;
    if !is_valid_slug(&thread) || !is_valid_spool_mount(body.mount.trim()) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Invalid thread or spool mount",
        ));
    }
    let ws = load_ws_api(&state).await?;
    if !ws.threads.contains_key(&thread) {
        return Err(json_error(StatusCode::NOT_FOUND, "Unknown thread"));
    }
    let scope_thread = if body.scope.trim().eq_ignore_ascii_case("shared") {
        None
    } else {
        Some(thread.as_str())
    };
    let alias_opt = (!body.alias.trim().is_empty()).then_some(body.alias.trim());
    let mount_t = body.mount.trim();
    let stem_t = body.stem.trim();
    let target_key = alias_opt.unwrap_or(stem_t);
    let eff_convs = ws.effective_conventions(&thread);
    if let Ok(Some(reader)) = state.spool_readers.open_mounted(&ws.spools, mount_t)
        && let Ok(hits) = reader.suggest_symbols(mount_t, stem_t, 20)
        && let Some(sym) = hits.into_iter().find(|s| s.stem == stem_t)
    {
        let cls = classify_symbol_adoption(
            &eff_convs,
            mount_t,
            target_key,
            &sym.tex,
            &sym.definition,
            &sym.expanded_tex,
            &sym.expanded_typst,
        );
        if cls.status == "conflict" {
            let suggested = suggest_spool_symbol_alias(mount_t, stem_t);
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "ok": false,
                    "conflict": true,
                    "error": format!("Convention `\\{target_key}` already exists with a different definition"),
                    "key": target_key,
                    "local_tex": cls.local_tex,
                    "local_definition": cls.local_def,
                    "local_expanded_tex": cls.local_expanded_tex,
                    "local_expanded_typst": cls.local_expanded_typst,
                    "spool_tex": sym.tex,
                    "spool_definition": sym.definition,
                    "spool_expanded_tex": sym.expanded_tex,
                    "spool_expanded_typst": sym.expanded_typst,
                    "suggested_alias": suggested,
                })),
            )
                .into_response());
        }
    }
    let _g = state.evidence_lock.lock().await;
    match adopt_spool_symbol(&state.root, scope_thread, mount_t, stem_t, alias_opt) {
        Ok((key, tex, typst, definition)) => Ok(Json(serde_json::json!({
            "ok": true,
            "key": key,
            "tex": tex,
            "typst": typst,
            "definition": definition,
            "origin": format!("@{mount_t}/{stem_t}"),
        }))
        .into_response()),
        Err(e) => Err(json_error(StatusCode::BAD_REQUEST, e.to_string())),
    }
}
