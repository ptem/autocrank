use crate::conventions::detect_scope_default_conflicts;
use crate::identifiers::{is_valid_spool_item_id, is_valid_spool_mount, parse_spool_ref};
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::model::SpoolTrust;
use crate::spool::{
    open_mounted_spool, search_mounted_spools, search_mounted_spools_paged,
    suggest_mounted_spool_symbols,
};
use crate::web::handlers::library::{LibraryQuery, append_thread_param, resolve_library_thread};
use crate::web::http::{
    form_error_response, html_partial_vary, is_partial_request, json_error, json_partial_vary,
    load_ws_api, load_ws_cached, verify_mutation, verify_mutation_json, wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::urls;
use crate::web::views::{self, LibraryViewOpts};
use crate::workspace::is_valid_slug;
use crate::workspace_ops::{
    adopt_spool_item_into_thread, adopt_spool_symbol, find_spool_citers, set_spool_item_suspect,
    spool_add, spool_fetch, spool_remove, spool_set_trust,
};
use axum::{
    Form, Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;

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
    limit: Option<usize>,
    offset: Option<usize>,
}

pub async fn api_spools_search_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SpoolSearchQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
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
    let query = q.q.as_deref().unwrap_or("").trim().to_string();
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let offset = q.offset.unwrap_or(0).min(100_000);
    let cw_bg = Arc::clone(&cw);
    let spool_bg = spool_filter.clone();
    let query_bg = query.clone();
    let page = tokio::task::spawn_blocking(move || {
        search_mounted_spools_paged(
            &cw_bg.ws.spools,
            spool_bg.as_deref(),
            &query_bg,
            offset,
            limit,
        )
    })
    .await
    .map_err(|e| {
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        )
    })?;

    let ws = &cw.ws;
    let rows: Vec<serde_json::Value> = page
        .hits
        .into_iter()
        .map(|h| {
            let suspect = ws.spools.get_suspect(&h.mount, &h.id).is_some();
            serde_json::json!({
                "mount": h.mount,
                "id": h.id,
                "ref": format!("@{}/{}", h.mount, h.id),
                "kind": h.kind,
                "title": h.title,
                "locator": h.locator,
                "state": h.state,
                "snippet": h.snippet,
                "suspect": suspect,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({
        "query": query,
        "spool": spool_filter,
        "offset": offset,
        "limit": limit,
        "total": page.total,
        "has_more": page.has_more,
        "hits": rows,
    }))
    .into_response())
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
    let cw = load_ws_cached(&state).await?;
    let raw_q = q.q.as_deref().unwrap_or("").trim().to_string();
    let lim = q.limit.unwrap_or(12).clamp(1, 25);
    let in_math = matches!(q.in_math.as_deref(), Some("1" | "true"));
    let active_thread = q
        .thread
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && cw.ws.threads.contains_key(*s))
        .map(str::to_string);

    if cw.ws.spools.config.spools.is_empty() {
        return Ok(Json(serde_json::json!({ "items": [], "symbols": [] })).into_response());
    }

    let cw_bg = Arc::clone(&cw);
    let payload = tokio::task::spawn_blocking(move || {
        let ws = &cw_bg.ws;
        let (mount_filter, inner_q) = if let Some((m, rest)) = raw_q.split_once('/') {
            let m_clean = m.trim_start_matches('@');
            if is_valid_spool_mount(m_clean) && ws.spools.get_mount(m_clean).is_some() {
                (Some(m_clean), rest.trim())
            } else {
                (None, raw_q.trim_start_matches('@'))
            }
        } else {
            (None, raw_q.trim_start_matches('@'))
        };

        if in_math {
            let local_keys: std::collections::BTreeSet<String> = active_thread
                .as_deref()
                .map(|th| ws.effective_conventions(th).into_keys().collect())
                .unwrap_or_default();
            let spool_syms = suggest_mounted_spool_symbols(&ws.spools, inner_q, lim * 2);
            let mut symbols = Vec::new();
            for s in spool_syms {
                if let Some(mf) = mount_filter
                    && s.mount != mf
                {
                    continue;
                }
                let already_adopted = local_keys.contains(&s.stem);
                symbols.push(serde_json::json!({
                    "source": "spool",
                    "mount": s.mount,
                    "stem": s.stem,
                    "tex": s.tex,
                    "typst": s.typst,
                    "definition": s.definition,
                    "origin": format!("@{}/{}", s.mount, s.stem),
                    "already_adopted": already_adopted,
                }));
                if symbols.len() >= lim {
                    break;
                }
            }
            return serde_json::json!({ "items": [], "symbols": symbols });
        }

        let spool_hits = search_mounted_spools(&ws.spools, mount_filter, inner_q, lim);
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

    Ok(Json(payload).into_response())
}

#[derive(Deserialize, Default)]
pub struct SpoolItemQuery {
    #[serde(rename = "ref")]
    item_ref: Option<String>,
    t: Option<String>,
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
    let cw = load_ws_cached(&state).await?;
    let req_thread = q.t.clone();
    let cw_bg = Arc::clone(&cw);
    let result = tokio::task::spawn_blocking(move || {
        build_spool_item_json(&cw_bg.ws, &mount, &item_id, req_thread.as_deref())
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

fn build_spool_item_json(
    ws: &crate::workspace::Workspace,
    mount: &str,
    item_id: &str,
    req_thread: Option<&str>,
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
    let used_by: Vec<serde_json::Value> = find_spool_citers(ws, mount, Some(item_id))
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
        .collect();
    let suspect_rec = ws.spools.get_suspect(mount, item_id);

    match open_mounted_spool(&ws.spools, mount) {
        Ok(Some(reader)) => {
            let Some(item) = reader
                .get_item(item_id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            else {
                return Err((
                    StatusCode::NOT_FOUND,
                    format!("Unknown item `@{mount}/{item_id}`"),
                ));
            };
            let loc = reader.manifest().format_locator(&item);
            let url = reader.manifest().format_item_url(&item);
            let cite_key = reader.manifest().effective_cite_key();
            let scope = reader.get_scope(&item.scope_id).ok();
            let body = reader.get_body(item_id).ok().flatten();
            let deps: Vec<String> = reader
                .list_deps(item_id)
                .unwrap_or_default()
                .into_iter()
                .map(|d| format!("@{mount}/{}", d.to_id))
                .collect();
            let stmt_html = render_markdown_in_workspace(&item.statement, ws, thread_slug);
            let proof_text = body
                .as_ref()
                .map(|b| b.proof_or_prose.clone())
                .unwrap_or_default();
            let proof_html = if proof_text.trim().is_empty() {
                String::new()
            } else {
                render_markdown_in_workspace(&proof_text, ws, thread_slug)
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
                    &[(format!("@{mount}/{item_id}"), sc.to_ambient_scope())],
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
            let local_keys: std::collections::BTreeSet<String> = if !thread_slug.is_empty() {
                ws.effective_conventions(thread_slug).into_keys().collect()
            } else {
                std::collections::BTreeSet::new()
            };
            let scope_json = scope.map(|sc| {
                serde_json::json!({
                    "scope_id": sc.scope_id,
                    "standing_assumptions": sc.standing_assumptions,
                    "defaults": sc.defaults,
                    "symbols": sc.symbols.values().map(|s| serde_json::json!({
                        "stem": s.stem,
                        "tex": s.tex,
                        "typst": s.typst,
                        "definition": s.definition,
                        "already_adopted": local_keys.contains(&s.stem),
                    })).collect::<Vec<_>>(),
                })
            });
            Ok(serde_json::json!({
                "mount": mount,
                "id": item_id,
                "ref": format!("@{mount}/{item_id}"),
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
                "scope": scope_json,
                "conflicts": conflicts,
                "deps": deps,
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
                "used_by": used_by,
                "suspect": suspect_rec.is_some(),
                "suspect_reason": suspect_rec.map(|s| s.reason.clone()).unwrap_or_default(),
            }))
        }
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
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
    let m_bg = mount.clone();
    let id_bg = item_id.clone();
    let html = tokio::task::spawn_blocking(move || {
        render_spool_preview_drawer_html(&cw_bg.ws, &m_bg, &id_bg, req_thread.as_deref())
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

fn render_spool_preview_drawer_html(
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
    let open_href = if thread_slug.is_empty() {
        format!("/library/@{mount}/{item_id}")
    } else {
        format!(
            "/library/@{mount}/{item_id}?t={}",
            percent_encode_query(thread_slug)
        )
    };
    let (title, locator, stmt_html, setup_html) = match open_mounted_spool(&ws.spools, mount) {
        Ok(Some(reader)) => match reader.get_item(item_id).ok().flatten() {
            Some(item) => {
                let loc = reader.manifest().format_locator(&item);
                let stmt = render_markdown_in_workspace(&item.statement, ws, thread_slug);
                let setup = reader
                    .get_scope(&item.scope_id)
                    .ok()
                    .map(|sc| {
                        let mut parts = Vec::new();
                        if !sc.standing_assumptions.trim().is_empty() {
                            parts.push(format!(
                                r#"<div class="small muted">{}</div>"#,
                                render_markdown_in_workspace(
                                    sc.standing_assumptions.trim(),
                                    ws,
                                    thread_slug
                                )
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
                        parts.join("")
                    })
                    .unwrap_or_default();
                (item.title, loc, stmt, setup)
            }
            None => (
                ref_str.clone(),
                String::new(),
                r#"<p class="small muted">Item not found in mounted spool.</p>"#.to_string(),
                String::new(),
            ),
        },
        _ => {
            let pin = ws.spools.get_pin(mount, item_id);
            let t = pin
                .map(|p| p.title.clone())
                .unwrap_or_else(|| ref_str.clone());
            let loc = pin.map(|p| p.locator.clone()).unwrap_or_default();
            (
                t,
                loc,
                r#"<p class="small muted">Pack file is not downloaded on this machine yet. Open in Library to download it.</p>"#.to_string(),
                String::new(),
            )
        }
    };
    let citers = find_spool_citers(ws, mount, Some(item_id));
    let mut ctx_html = format!(
        r#"<div class="cb-prev-sec-lbl mono">SPOOL</div><div class="small muted" style="margin-bottom:8px"><code>@{m_e}</code> ({pk_e} v{v_e}, {tr_e})</div><div style="margin-bottom:10px"><a class="ctrl-xs" href="{href_e}">Open in Library</a></div>"#,
        m_e = escape_html(mount),
        pk_e = escape_html(&m.pack_name),
        v_e = escape_html(&m.version),
        tr_e = escape_html(m.trust.label()),
        href_e = escape_html(&open_href),
    );
    if !setup_html.is_empty() {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">STANDING SETUP</div>"#);
        ctx_html.push_str(&setup_html);
    }
    if !citers.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CITED BY ({})</div><div class="cb-prev-chips">"#,
            citers.len()
        ));
        for (th, cid, _) in &citers {
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{t_e}/{c_e}"><span>{t_e}/{c_e}</span></button>"#,
                t_e = escape_html(th),
                c_e = escape_html(cid),
            ));
        }
        ctx_html.push_str("</div>");
    }
    let loc_badge = if !locator.is_empty() && locator != title {
        format!(
            r#" <span class="mono muted small">{}</span>"#,
            escape_html(&locator)
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="cb-preview-math-col"><div class="cb-prev-title-row"><span class="mono small muted">{ref_e}</span>{loc_badge}</div><div class="cb-prev-title">{title_e}</div><div class="cb-prev-math math-render">{stmt_html}</div></div><div class="cb-preview-ctx-col">{ctx_html}</div>"#,
        ref_e = escape_html(&ref_str),
        title_e = escape_html(&title),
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
    let _g = state.evidence_lock.lock().await;
    match spool_add(&state.root, target, mount_as, note).await {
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
                "Hydrated {} local, {} remote ({} missing)",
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
            let msg = format!("Copied @{mount}/{id} to {thread}/{slug} (rewired {rewired})");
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
    let _g = state.evidence_lock.lock().await;
    match adopt_spool_symbol(
        &state.root,
        scope_thread,
        body.mount.trim(),
        body.stem.trim(),
        alias_opt,
    ) {
        Ok((key, tex, typst)) => Ok(Json(serde_json::json!({
            "ok": true,
            "key": key,
            "tex": tex,
            "typst": typst,
            "origin": format!("@{}/{}", body.mount.trim(), body.stem.trim()),
        }))
        .into_response()),
        Err(e) => Err(json_error(StatusCode::BAD_REQUEST, e.to_string())),
    }
}
